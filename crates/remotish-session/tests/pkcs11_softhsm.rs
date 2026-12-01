//! PKCS #11 (leverantörens DLL) mot SoftHSM2 för Windows och OpenSSH i Docker:
//! en token initieras i en tillfällig katalog, nyckelpar skapas på token (RSA 2048, ECDSA P-256 och
//! P-384 och Ed25519 om SoftHSM-bygget har EdDSA; den privata nyckeln lämnar aldrig token), de
//! publika nycklarna läggs i `authorized_keys` och sessionen loggar in med en vald nyckel i taget
//! ("select a specific certificate") – med PIN:en som lösenfras och via PIN-dialogen. Fel PIN och en
//! väljare utan träff ger begripliga fel.
//!
//! Kräver `REMOTISH_TEST_PKCS11` (sökväg till `softhsm2-x64.dll`, se scripts/verify.ps1) och
//! `REMOTISH_TEST_SSH`. Testet är ensamt i sin testbinär eftersom `SOFTHSM2_CONF` sätts för processen.

use cryptoki::context::{CInitializeArgs, CInitializeFlags, Pkcs11};
use cryptoki::mechanism::Mechanism;
use cryptoki::object::{Attribute, AttributeType};
use cryptoki::session::{Session, UserType};
use cryptoki::types::AuthPin;
use remotish_core::{ConnectionSettings, Protocol};
use remotish_session::{ConnectParams, Prompt, PromptAnswer, Prompter, SessionEvent, SessionHandle, SessionHooks, spawn};
use russh::keys::ssh_key::public::{EcdsaPublicKey, Ed25519PublicKey, KeyData, RsaPublicKey};
use russh::keys::ssh_key::{Mpint, PublicKey};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const PIN: &str = "4711";
const P256: &[u8] = &[0x06, 0x08, 0x2A, 0x86, 0x48, 0xCE, 0x3D, 0x03, 0x01, 0x07];
const P384: &[u8] = &[0x06, 0x05, 0x2B, 0x81, 0x04, 0x00, 0x22];
const ED25519: &[u8] = &[0x06, 0x03, 0x2B, 0x65, 0x70];

fn env(name: &str) -> Option<String> {
    match std::env::var(name) {
        Ok(v) => Some(v),
        Err(_) => {
            assert!(std::env::var_os("REMOTISH_REQUIRE_INTEGRATION").is_none(), "integrationstestet krävs men {name} är inte satt");
            eprintln!("hoppar över: {name} är inte satt");
            None
        }
    }
}

fn point(session: &Session, h: cryptoki::object::ObjectHandle) -> Vec<u8> {
    let p = session.get_attributes(h, &[AttributeType::EcPoint]).unwrap().into_iter().find_map(|a| if let Attribute::EcPoint(v) = a { Some(v) } else { None }).unwrap();
    // DER OCTET STRING runt punkten.
    if p[0] == 0x04 && p[1] as usize == p.len() - 2 { p[2..].to_vec() } else { p }
}

/// Initierar en token i en tom katalog och skapar nyckelpar på den. Returnerar (etikett, publik
/// nyckel i OpenSSH-format, väntad signaturalgoritm).
fn make_token(dll: &str, dir: &std::path::Path) -> Vec<(String, String, &'static str)> {
    let conf = dir.join("softhsm2.conf");
    std::fs::create_dir_all(dir.join("tokens")).unwrap();
    std::fs::write(&conf, format!("directories.tokendir = {}\nobjectstore.backend = file\nlog.level = ERROR\n", dir.join("tokens").display())).unwrap();
    // SAFETY: testet är ensamt i testbinären och sätter variabeln innan något bibliotek läser den.
    unsafe { std::env::set_var("SOFTHSM2_CONF", &conf) };
    let ctx = Pkcs11::new(dll).unwrap();
    ctx.initialize(CInitializeArgs::new(CInitializeFlags::OS_LOCKING_OK)).unwrap();
    let slot = ctx.get_slots_with_token().unwrap()[0];
    let so = AuthPin::from("12345678".to_string());
    ctx.init_token(slot, &so, "remotish-test").unwrap();
    let slot = ctx.get_slots_with_token().unwrap().into_iter().find(|s| ctx.get_token_info(*s).map(|i| i.label().trim() == "remotish-test").unwrap_or(false)).unwrap();
    let session = ctx.open_rw_session(slot).unwrap();
    session.login(UserType::So, Some(&so)).unwrap();
    session.init_pin(&AuthPin::from(PIN.to_string())).unwrap();
    session.logout().unwrap();
    session.login(UserType::User, Some(&AuthPin::from(PIN.to_string()))).unwrap();
    let private = |label: &str, id: u8| vec![Attribute::Token(true), Attribute::Private(true), Attribute::Sensitive(true), Attribute::Extractable(false), Attribute::Sign(true), Attribute::Label(label.as_bytes().to_vec()), Attribute::Id(vec![id])];
    let mut out = Vec::new();

    let (public, _) = session
        .generate_key_pair(
            &Mechanism::RsaPkcsKeyPairGen,
            &[Attribute::Token(true), Attribute::Verify(true), Attribute::ModulusBits(2048.into()), Attribute::PublicExponent(vec![1, 0, 1]), Attribute::Label(b"rsa-nyckel".to_vec()), Attribute::Id(vec![1])],
            &private("rsa-nyckel", 1),
        )
        .unwrap();
    let attrs = session.get_attributes(public, &[AttributeType::Modulus, AttributeType::PublicExponent]).unwrap();
    let (mut n, mut e) = (Vec::new(), Vec::new());
    for a in attrs {
        match a {
            Attribute::Modulus(v) => n = v,
            Attribute::PublicExponent(v) => e = v,
            _ => {}
        }
    }
    let key = PublicKey::from(RsaPublicKey::new(Mpint::from_positive_bytes(&e), Mpint::from_positive_bytes(&n)).unwrap());
    out.push(("rsa-nyckel".to_string(), key.to_openssh().unwrap(), "rsa-sha2-"));

    for (label, id, oid, alg) in [("p256-nyckel", 2u8, P256, "ecdsa-sha2-nistp256"), ("p384-nyckel", 3, P384, "ecdsa-sha2-nistp384")] {
        let (public, _) = session
            .generate_key_pair(&Mechanism::EccKeyPairGen, &[Attribute::Token(true), Attribute::Verify(true), Attribute::EcParams(oid.to_vec()), Attribute::Label(label.as_bytes().to_vec()), Attribute::Id(vec![id])], &private(label, id))
            .unwrap();
        let key = PublicKey::from(KeyData::from(EcdsaPublicKey::from_sec1_bytes(&point(&session, public)).unwrap()));
        out.push((label.to_string(), key.to_openssh().unwrap(), alg));
    }
    // Ed25519 kräver ett SoftHSM-bygge med EdDSA (OpenSSL 1.1.1 eller senare).
    match session.generate_key_pair(
        &Mechanism::EccEdwardsKeyPairGen,
        &[Attribute::Token(true), Attribute::Verify(true), Attribute::EcParams(ED25519.to_vec()), Attribute::Label(b"ed25519-nyckel".to_vec()), Attribute::Id(vec![4])],
        &private("ed25519-nyckel", 4),
    ) {
        Ok((public, _)) => {
            let p = point(&session, public);
            let key = PublicKey::from(KeyData::from(Ed25519PublicKey(p.as_slice().try_into().unwrap())));
            out.push(("ed25519-nyckel".to_string(), key.to_openssh().unwrap(), "ssh-ed25519"));
        }
        Err(e) => eprintln!("SoftHSM-bygget saknar Ed25519 ({e}); Ed25519 provas inte"),
    }
    out
}

async fn collect_until(h: &mut SessionHandle, secs: u64, mut done: impl FnMut(&str, &SessionEvent) -> bool) -> (String, Vec<SessionEvent>) {
    let mut text = String::new();
    let mut events = Vec::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(secs);
    while let Ok(Some(ev)) = tokio::time::timeout_at(deadline, h.events.recv()).await {
        if let SessionEvent::Data(d) = &ev {
            text.push_str(&String::from_utf8_lossy(d));
        }
        let stop = done(&text, &ev);
        events.push(ev);
        if stop {
            break;
        }
    }
    (text, events)
}

#[test]
fn ssh_login_with_keys_on_softhsm_token() {
    let Some(dll) = env("REMOTISH_TEST_PKCS11") else { return };
    let Some(spec) = env("REMOTISH_TEST_SSH") else { return };
    let v: Vec<&str> = spec.splitn(4, ',').collect();
    let (host, port, user, password) = (v[0].to_string(), v[1].parse::<u16>().unwrap(), v[2].to_string(), v[3].to_string());
    let dir = std::env::temp_dir().join(format!("remotish-softhsm-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let keys = make_token(&dll, &dir);
    assert!(keys.len() >= 3, "{keys:?}");
    let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap();
    rt.block_on(async {
        let kh = dir.join("known_hosts");
        let settings = |pkcs11: Option<&str>, selector: Option<&str>| ConnectionSettings {
            protocol: Protocol::Ssh,
            host: host.clone(),
            port: Some(port),
            username: Some(user.clone()),
            ssh: remotish_core::settings::SshSettings { pkcs11_provider: pkcs11.map(str::to_string), key_selector: selector.map(str::to_string), ..Default::default() },
            ..Default::default()
        };
        let params = |s, password: Option<String>, passphrase: Option<String>, hooks| ConnectParams { settings: s, password, passphrase, known_hosts: kh.clone(), cols: 100, rows: 30, jump: None, hooks };

        // De publika nycklarna från token läggs i authorized_keys (inloggning med lösenord).
        let mut h = spawn(&tokio::runtime::Handle::current(), params(settings(None, None), Some(password.clone()), None, SessionHooks::default())).unwrap();
        let (_, ev) = collect_until(&mut h, 30, |_, e| matches!(e, SessionEvent::Connected | SessionEvent::Closed(_))).await;
        assert!(ev.contains(&SessionEvent::Connected), "{ev:?}");
        let lines: String = keys.iter().map(|(_, k, _)| format!("{k}\\n")).collect();
        h.send(format!("mkdir -p ~/.ssh && printf '{lines}' >> ~/.ssh/authorized_keys && chmod 600 ~/.ssh/authorized_keys && echo TOKEN_KEY_$((1+1))\n").into_bytes());
        let (text, _) = collect_until(&mut h, 20, |t, _| t.contains("TOKEN_KEY_2")).await;
        assert!(text.contains("TOKEN_KEY_2"), "{text}");
        h.close();

        // Varje nyckel för sig (väljaren = etiketten), PIN som lösenfras, inget lösenord.
        for (label, _, alg) in &keys {
            let hooks = SessionHooks { trace: Some(Arc::new(std::sync::atomic::AtomicBool::new(true))), ..Default::default() };
            let stats = hooks.stats.clone();
            let mut h = spawn(&tokio::runtime::Handle::current(), params(settings(Some(&dll), Some(label)), None, Some(PIN.into()), hooks)).unwrap();
            let (text, ev) = collect_until(&mut h, 30, |_, e| matches!(e, SessionEvent::Connected | SessionEvent::Closed(_))).await;
            assert!(ev.contains(&SessionEvent::Connected), "{label}: {ev:?}");
            assert!(ev.iter().any(|e| matches!(e, SessionEvent::Status(m) if m == &format!("Autentiserad med nyckeln {label} på token"))), "{ev:?}");
            assert!(text.contains("token remotish-test med 1 nyckel"), "väljaren ger en nyckel: {text}");
            assert!(text.contains(&format!("publickey {}", if alg.starts_with("rsa") { "ssh-rsa" } else { alg })), "{text}");
            assert_eq!(stats.snapshot().0.auth_method.as_deref(), Some("publickey (PKCS #11)"));
            h.send(b"echo HSM_$((40+2))\n".to_vec());
            let (text, _) = collect_until(&mut h, 20, |t, _| t.contains("HSM_42")).await;
            assert!(text.contains("HSM_42"));
            h.close();
        }

        // PIN-dialogen (frågar efter PIN): frågan visar token-etiketten; alla nycklar provas.
        let asked = Arc::new(Mutex::new(Vec::new()));
        let log = asked.clone();
        let prompter: Prompter = Arc::new(move |p: Prompt| {
            let (tx, rx) = tokio::sync::oneshot::channel();
            log.lock().unwrap().push(p.clone());
            let _ = tx.send(match p {
                Prompt::HostKey { .. } => PromptAnswer::AcceptAndSave,
                _ => PromptAnswer::Responses(vec![PIN.into()]),
            });
            rx
        });
        let mut h = spawn(&tokio::runtime::Handle::current(), params(settings(Some(&dll), None), None, None, SessionHooks { prompter: Some(prompter), ..Default::default() })).unwrap();
        let (_, ev) = collect_until(&mut h, 30, |_, e| matches!(e, SessionEvent::Connected | SessionEvent::Closed(_))).await;
        assert!(ev.contains(&SessionEvent::Connected), "{ev:?}");
        assert!(asked.lock().unwrap().iter().any(|p| matches!(p, Prompt::KeyboardInteractive { name, instructions, .. } if name == "PKCS #11" && instructions.contains("remotish-test"))), "{:?}", asked.lock().unwrap());
        h.close();

        // Fel PIN och en väljare utan träff.
        let mut h = spawn(&tokio::runtime::Handle::current(), params(settings(Some(&dll), None), None, Some("0000".into()), SessionHooks::default())).unwrap();
        let (_, ev) = collect_until(&mut h, 30, |_, e| matches!(e, SessionEvent::Closed(_))).await;
        assert!(ev.iter().any(|e| matches!(e, SessionEvent::Closed(Some(m)) if m.contains("inloggningen på token remotish-test misslyckades"))), "{ev:?}");
        let mut h = spawn(&tokio::runtime::Handle::current(), params(settings(Some(&dll), Some("finns-inte")), None, Some(PIN.into()), SessionHooks::default())).unwrap();
        let (_, ev) = collect_until(&mut h, 30, |_, e| matches!(e, SessionEvent::Closed(_))).await;
        assert!(ev.iter().any(|e| matches!(e, SessionEvent::Closed(Some(m)) if m.contains("ingen nyckel på token remotish-test matchar finns-inte"))), "{ev:?}");
    });
    let _ = std::fs::remove_dir_all(&dir);
}
