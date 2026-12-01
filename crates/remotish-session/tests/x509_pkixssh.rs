//! X.509-inloggning (RFC 6187 och `x509v3-sign-rsa`, certifikatet används inte som
//! rå SSH2-nyckel) mot PKIX-SSH (Roumen Petrovs OpenSSH med X.509, byggd från källkod i
//! tests/docker/pkixssh). Testet skapar allt själv:
//! - en test-CA (OpenSSL i containern) och nyckelpar på en SoftHSM2-token (RSA 2048 ×2, ECDSA P-256 och
//!   P-384); CA:n utfärdar användarcertifikat för token-nycklarna och de läggs på token (samma CKA_ID);
//! - en CA och ett ECDSA P-256-användarcertifikat i Windows `CurrentUser\My` (tas bort efteråt);
//! - CA-filen i sshd (SIGHUP) och `authorized_keys` med ämnesnamnen ("Distinguished Name"-formatet).
//!
//! Kräver `REMOTISH_TEST_PKIXSSH` ("värd,port,användare,container") och `REMOTISH_TEST_PKCS11`.
//! Ensamt i sin testbinär eftersom `SOFTHSM2_CONF` sätts för processen.
#![cfg(windows)]

use cryptoki::context::{CInitializeArgs, CInitializeFlags, Pkcs11};
use cryptoki::mechanism::Mechanism;
use cryptoki::object::{Attribute, AttributeType, CertificateType, ObjectClass};
use cryptoki::session::{Session, UserType};
use cryptoki::types::AuthPin;
use remotish_core::{ConnectionSettings, Protocol};
use remotish_session::{ConnectParams, SessionEvent, SessionHandle, SessionHooks, spawn};
use russh::keys::ssh_key::public::{EcdsaPublicKey, KeyData, RsaPublicKey};
use russh::keys::ssh_key::{Mpint, PublicKey};
use std::os::windows::process::CommandExt;
use std::time::Duration;

const PIN: &str = "4711";

/// Testerna ändrar serverns inställningar (CA-fil, värdnycklar) och körs därför efter varandra.
static SERVER: std::sync::Mutex<()> = std::sync::Mutex::new(());
const P256: &[u8] = &[0x06, 0x08, 0x2A, 0x86, 0x48, 0xCE, 0x3D, 0x03, 0x01, 0x07];
const P384: &[u8] = &[0x06, 0x05, 0x2B, 0x81, 0x04, 0x00, 0x22];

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

fn run(program: &str, args: &[&str]) -> String {
    let out = std::process::Command::new(program).args(args).creation_flags(0x0800_0000).output().expect(program);
    assert!(out.status.success(), "{program} {args:?}: {}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn sh(container: &str, script: &str) -> String {
    run("docker", &["exec", container, "sh", "-c", script])
}

fn powershell(script: &str) -> String {
    run("powershell.exe", &["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-Command", script])
}

fn b64decode(s: &str) -> Vec<u8> {
    let t: Vec<u8> = s.bytes().filter(|c| !c.is_ascii_whitespace()).collect();
    let val = |c: u8| match c {
        b'A'..=b'Z' => c - b'A',
        b'a'..=b'z' => c - b'a' + 26,
        b'0'..=b'9' => c - b'0' + 52,
        b'+' => 62,
        _ => 63,
    };
    let mut out = Vec::new();
    for ch in t.chunks(4) {
        let n = ch.iter().take_while(|c| **c != b'=').count();
        let mut acc = 0u32;
        for (i, c) in ch.iter().enumerate() {
            acc |= u32::from(if *c == b'=' { 0 } else { val(*c) }) << (18 - 6 * i);
        }
        out.extend_from_slice(&acc.to_be_bytes()[1..n]);
    }
    out
}

/// Tar bort certifikaten i CurrentUser\My när testet är klart (även vid fel).
struct Certs(Vec<String>);
impl Drop for Certs {
    fn drop(&mut self) {
        for t in &self.0 {
            let _ = std::process::Command::new("powershell.exe")
                .args(["-NoProfile", "-NonInteractive", "-Command", &format!("Remove-Item -Path Cert:\\CurrentUser\\My\\{t} -DeleteKey -ErrorAction SilentlyContinue")])
                .creation_flags(0x0800_0000)
                .output();
        }
    }
}

fn point(session: &Session, h: cryptoki::object::ObjectHandle) -> Vec<u8> {
    let p = session.get_attributes(h, &[AttributeType::EcPoint]).unwrap().into_iter().find_map(|a| if let Attribute::EcPoint(v) = a { Some(v) } else { None }).unwrap();
    if p[0] == 0x04 && p[1] as usize == p.len() - 2 { p[2..].to_vec() } else { p }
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
fn x509_login_against_pkixssh_with_token_and_capi_certificates() {
    let _server = SERVER.lock().unwrap_or_else(|e| e.into_inner());
    let Some(spec) = env("REMOTISH_TEST_PKIXSSH") else { return };
    let Some(dll) = env("REMOTISH_TEST_PKCS11") else { return };
    let v: Vec<&str> = spec.split(',').collect();
    let (host, port, user, container) = (v[0].to_string(), v[1].parse::<u16>().unwrap(), v[2].to_string(), v[3].to_string());
    let tag = format!("{}-{}", std::process::id(), std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis());
    let dir = std::env::temp_dir().join(format!("remotish-x509-{tag}"));
    std::fs::create_dir_all(dir.join("tokens")).unwrap();
    let conf = dir.join("softhsm2.conf");
    std::fs::write(&conf, format!("directories.tokendir = {}\nobjectstore.backend = file\nlog.level = ERROR\n", dir.join("tokens").display())).unwrap();
    // SAFETY: testet är ensamt i testbinären och sätter variabeln innan biblioteket läser den.
    unsafe { std::env::set_var("SOFTHSM2_CONF", &conf) };

    // Test-CA i containern.
    let t = format!("/tmp/x509-{tag}");
    sh(&container, &format!(
        "mkdir -p {t} && cd {t} && openssl req -x509 -newkey rsa:2048 -nodes -keyout ca.key -out ca.crt -days 2 -subj '/CN=Remotish Test CA {tag}' -addext 'basicConstraints=critical,CA:TRUE' -addext 'keyUsage=critical,keyCertSign,cRLSign' 2>/dev/null \
         && printf 'basicConstraints=CA:FALSE\\nkeyUsage=critical,digitalSignature\\nextendedKeyUsage=clientAuth\\n' > ext"
    ));

    // Token med nyckelpar; CA:n utfärdar certifikat för de publika nycklarna och de läggs på token.
    let ctx = Pkcs11::new(&dll).unwrap();
    ctx.initialize(CInitializeArgs::new(CInitializeFlags::OS_LOCKING_OK)).unwrap();
    let slot = ctx.get_slots_with_token().unwrap()[0];
    let so = AuthPin::from("12345678".to_string());
    ctx.init_token(slot, &so, "remotish-x509").unwrap();
    let slot = ctx.get_slots_with_token().unwrap().into_iter().find(|s| ctx.get_token_info(*s).map(|i| i.label().trim() == "remotish-x509").unwrap_or(false)).unwrap();
    let session = ctx.open_rw_session(slot).unwrap();
    session.login(UserType::So, Some(&so)).unwrap();
    session.init_pin(&AuthPin::from(PIN.to_string())).unwrap();
    session.logout().unwrap();
    session.login(UserType::User, Some(&AuthPin::from(PIN.to_string()))).unwrap();
    let private = |label: &str, id: u8| vec![Attribute::Token(true), Attribute::Private(true), Attribute::Sensitive(true), Attribute::Sign(true), Attribute::Label(label.as_bytes().to_vec()), Attribute::Id(vec![id])];
    // (etikett, id, väntad algoritm, authorized_keys-typer)
    let specs: [(&str, u8, &str, &[&str]); 4] = [
        ("rsa", 1, "x509v3-rsa2048-sha256", &["x509v3-rsa2048-sha256"]),
        ("rsa-legacy", 2, "x509v3-sign-rsa", &["x509v3-sign-rsa"]),
        ("p256", 3, "x509v3-ecdsa-sha2-nistp256", &["x509v3-ecdsa-sha2-nistp256"]),
        ("p384", 4, "x509v3-ecdsa-sha2-nistp384", &["x509v3-ecdsa-sha2-nistp384"]),
    ];
    let mut authorized = String::new();
    for (label, id, _, types) in &specs {
        let public = if label.starts_with("rsa") {
            let (p, _) = session
                .generate_key_pair(&Mechanism::RsaPkcsKeyPairGen, &[Attribute::Token(true), Attribute::Verify(true), Attribute::ModulusBits(2048.into()), Attribute::PublicExponent(vec![1, 0, 1]), Attribute::Id(vec![*id])], &private(label, *id))
                .unwrap();
            let attrs = session.get_attributes(p, &[AttributeType::Modulus, AttributeType::PublicExponent]).unwrap();
            let get = |t| attrs.iter().find_map(|a| match (a, t) {
                (Attribute::Modulus(v), 0) | (Attribute::PublicExponent(v), 1) => Some(v.clone()),
                _ => None,
            }).unwrap();
            PublicKey::from(RsaPublicKey::new(Mpint::from_positive_bytes(&get(1)), Mpint::from_positive_bytes(&get(0))).unwrap())
        } else {
            let oid = if *label == "p256" { P256 } else { P384 };
            let (p, _) = session.generate_key_pair(&Mechanism::EccKeyPairGen, &[Attribute::Token(true), Attribute::Verify(true), Attribute::EcParams(oid.to_vec()), Attribute::Id(vec![*id])], &private(label, *id)).unwrap();
            PublicKey::from(KeyData::from(EcdsaPublicKey::from_sec1_bytes(&point(&session, p)).unwrap()))
        };
        let cn = format!("{user} token {label} {tag}");
        let der = b64decode(&sh(&container, &format!(
            "cd {t} && echo '{}' > {label}.pub && /opt/pkixssh/bin/ssh-keygen -e -m PKCS8 -f {label}.pub > {label}.pem \
             && openssl x509 -new -subj '/CN={cn}' -force_pubkey {label}.pem -CA ca.crt -CAkey ca.key -days 2 -extfile ext -out {label}.crt 2>/dev/null \
             && openssl x509 -in {label}.crt -outform DER | base64 -w0",
            public.to_openssh().unwrap()
        )));
        let subject = remotish_session::x509::subject_der(&der).expect("ämne");
        session
            .create_object(&[Attribute::Class(ObjectClass::CERTIFICATE), Attribute::CertificateType(CertificateType::X_509), Attribute::Token(true), Attribute::Value(der), Attribute::Subject(subject), Attribute::Id(vec![*id]), Attribute::Label(label.as_bytes().to_vec())])
            .unwrap();
        for ty in *types {
            authorized.push_str(&format!("{ty} Subject: CN={cn}\n"));
        }
    }
    drop(session);
    drop(ctx);

    // CA och användarcertifikat (ECDSA P-256) i CurrentUser\My.
    let ca = powershell(&format!(
        "(New-SelfSignedCertificate -Subject 'CN=Remotish CAPI CA {tag}' -CertStoreLocation Cert:\\CurrentUser\\My -KeyUsage CertSign,CRLSign,DigitalSignature -TextExtension @('2.5.29.19={{critical}}{{text}}ca=1&pathlength=0') -NotAfter (Get-Date).AddDays(2)).Thumbprint"
    ));
    let mut cleanup = Certs(vec![ca.clone()]);
    let capi_cn = format!("{user} capi p256 {tag}");
    let leaf = powershell(&format!(
        "$ca = Get-Item Cert:\\CurrentUser\\My\\{ca}; (New-SelfSignedCertificate -Subject 'CN={capi_cn}' -Signer $ca -CertStoreLocation Cert:\\CurrentUser\\My -KeyAlgorithm ECDSA_nistP256 -Provider 'Microsoft Software Key Storage Provider' -KeyExportPolicy NonExportable -KeyUsage DigitalSignature -TextExtension @('2.5.29.37={{text}}1.3.6.1.5.5.7.3.2','2.5.29.19={{text}}ca=0') -NotAfter (Get-Date).AddDays(1)).Thumbprint"
    ));
    cleanup.0.push(leaf.clone());
    let ca_der = powershell(&format!("[Convert]::ToBase64String((Get-Item Cert:\\CurrentUser\\My\\{ca}).RawData)"));
    authorized.push_str(&format!("x509v3-ecdsa-sha2-nistp256 Subject: CN={capi_cn}\n"));

    // CA-filen och authorized_keys i servern; sshd läser om inställningarna (SIGHUP).
    sh(&container, &format!(
        "cd {t} && echo '{ca_der}' | base64 -d | openssl x509 -inform DER -out capi-ca.crt && cat ca.crt capi-ca.crt > /etc/pkixssh/ca/ca-bundle.crt \
         && printf '{}' > /home/{user}/.ssh/authorized_keys && chown {user} /home/{user}/.ssh/authorized_keys && chmod 600 /home/{user}/.ssh/authorized_keys \
         && kill -HUP 1",
        authorized.replace('\n', "\\n")
    ));
    std::thread::sleep(Duration::from_secs(2));

    let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap();
    rt.block_on(async {
        let kh = dir.join("known_hosts");
        let base = ConnectionSettings { protocol: Protocol::Ssh, host: host.clone(), port: Some(port), username: Some(user.clone()), ..Default::default() };
        // Egen known_hosts per inloggning: serverns värdnyckeltyp växlar när X509KeyAlgorithm ändras.
        let login = |s: ConnectionSettings, passphrase: Option<String>| {
            let kh = kh.with_extension(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos().to_string());
            async move {
                let hooks = SessionHooks { trace: Some(std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true))), ..Default::default() };
                let stats = hooks.stats.clone();
                let mut h = spawn(&tokio::runtime::Handle::current(), ConnectParams { settings: s, password: None, passphrase, known_hosts: kh, cols: 100, rows: 30, jump: None, hooks }).unwrap();
                let (text, ev) = collect_until(&mut h, 40, |_, e| matches!(e, SessionEvent::Connected | SessionEvent::Closed(_))).await;
                let ok = ev.contains(&SessionEvent::Connected);
                if ok {
                    h.send(b"echo X509_$((40+2))\n".to_vec());
                    let (out, _) = collect_until(&mut h, 20, |t, _| t.contains("X509_42")).await;
                    assert!(out.contains("X509_42"), "{out}");
                }
                h.close();
                (ok, text, ev, stats.snapshot().0.auth_method)
            }
        };

        // Token: varje certifikat för sig (väljaren = etiketten). rsa-legacy provas nedan.
        for (label, _, alg, _) in specs.iter().filter(|s| s.0 != "rsa-legacy") {
            let mut s = base.clone();
            s.ssh.pkcs11_provider = Some(dll.clone());
            s.ssh.key_selector = Some(label.to_string());
            s.ssh.x509 = true;
            let (ok, text, ev, method) = login(s, Some(PIN.into())).await;
            assert!(ok, "{label}: {ev:?}\n{text}");
            assert!(ev.iter().any(|e| matches!(e, SessionEvent::Status(m) if m.contains(&format!("[{alg}]")))), "{label} med {alg}: {ev:?}\n{text}");
            assert_eq!(method.as_deref(), Some("x509v3 (PKCS #11)"));
        }
        // x509v3-sign-rsa (det äldre formatet): servern tar för stunden bara emot det
        // (X509KeyAlgorithm), så RFC 6187-försöket nekas och klienten går vidare.
        sh(&container, "grep -q '^X509KeyAlgorithm' /etc/pkixssh/sshd_config || echo 'X509KeyAlgorithm x509v3-sign-rsa,rsa-sha1' >> /etc/pkixssh/sshd_config; kill -HUP 1");
        tokio::time::sleep(Duration::from_secs(2)).await;
        let mut s = base.clone();
        s.ssh.pkcs11_provider = Some(dll.clone());
        s.ssh.key_selector = Some("rsa-legacy".into());
        s.ssh.x509 = true;
        let (ok, text, ev, _) = login(s, Some(PIN.into())).await;
        sh(&container, "sed -i '/^X509KeyAlgorithm/d' /etc/pkixssh/sshd_config; kill -HUP 1");
        tokio::time::sleep(Duration::from_secs(2)).await;
        assert!(ok, "x509v3-sign-rsa: {ev:?}
{text}");
        assert!(ev.iter().any(|e| matches!(e, SessionEvent::Status(m) if m.contains("[x509v3-sign-rsa]"))), "{ev:?}
{text}");

        // Utan X.509 (rå nyckel) nekar servern: nyckeln står inte i authorized_keys.
        let mut s = base.clone();
        s.ssh.pkcs11_provider = Some(dll.clone());
        s.ssh.key_selector = Some("p256".into());
        let (ok, _, ev, _) = login(s, Some(PIN.into())).await;
        assert!(!ok && ev.iter().any(|e| matches!(e, SessionEvent::Closed(Some(m)) if m.contains("Autentiseringen misslyckades"))), "{ev:?}");

        // Windows certifikatarkiv.
        let mut s = base.clone();
        s.ssh.capi_store = true;
        s.ssh.key_selector = Some(leaf.clone());
        s.ssh.x509 = true;
        let (ok, text, ev, method) = login(s, None).await;
        assert!(ok, "CAPI: {ev:?}\n{text}");
        assert!(ev.iter().any(|e| matches!(e, SessionEvent::Status(m) if m.contains("[x509v3-ecdsa-sha2-nistp256]"))), "{ev:?}");
        assert_eq!(method.as_deref(), Some("x509v3 (CAPI)"));
    });
    drop(cleanup);
    sh(&container, &format!("rm -rf {t}"));
    let _ = std::fs::remove_dir_all(&dir);
}

/// X.509-värdcertifikat (RFC 6187 som värdnyckel): PKIX-SSH får RSA- och ECDSA-värdnycklar med
/// certifikat från en test-CA. Med CA:n godkänns kedjan och värdnamnet (127.0.0.1 i SAN); med en annan
/// CA nekas anslutningen; utan CA gäller certifikatets nyckel som vanlig värdnyckel (dialogen).
#[test]
fn x509_host_certificates_from_pkixssh() {
    let _server = SERVER.lock().unwrap_or_else(|e| e.into_inner());
    let Some(spec) = env("REMOTISH_TEST_PKIXSSH") else { return };
    let v: Vec<&str> = spec.split(',').collect();
    let (host, port, user, container) = (v[0].to_string(), v[1].parse::<u16>().unwrap(), v[2].to_string(), v[3].to_string());
    let tag = format!("{}-{}", std::process::id(), std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis());
    let t = format!("/tmp/hostx509-{tag}");
    sh(&container, &format!(
        "mkdir -p {t} && cd {t} \
         && for ca in ca other; do openssl req -x509 -newkey rsa:2048 -nodes -keyout $ca.key -out $ca.crt -days 2 -subj \"/CN=Remotish Host CA $ca {tag}\" -addext 'basicConstraints=critical,CA:TRUE' -addext 'keyUsage=critical,keyCertSign' 2>/dev/null; done \
         && printf 'basicConstraints=CA:FALSE\nkeyUsage=critical,digitalSignature\nextendedKeyUsage=serverAuth\nsubjectAltName=IP:127.0.0.1,DNS:localhost\n' > hext \
         && openssl req -newkey rsa:2048 -nodes -keyout rsa.key -subj '/CN=localhost' -out rsa.csr 2>/dev/null \
         && openssl req -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes -keyout ec.key -subj '/CN=localhost' -out ec.csr 2>/dev/null \
         && for k in rsa ec; do openssl x509 -req -in $k.csr -CA ca.crt -CAkey ca.key -CAcreateserial -days 2 -extfile hext -out $k.crt 2>/dev/null && cat $k.key $k.crt > /etc/pkixssh/ssh_host_x509_$k && chmod 600 /etc/pkixssh/ssh_host_x509_$k; done \
         && sed -i '/^HostKey /d' /etc/pkixssh/sshd_config \
         && printf 'HostKey /etc/pkixssh/ssh_host_ed25519_key\nHostKey /etc/pkixssh/ssh_host_x509_rsa\nHostKey /etc/pkixssh/ssh_host_x509_ec\n' >> /etc/pkixssh/sshd_config && kill -HUP 1"
    ));
    std::thread::sleep(Duration::from_secs(2));
    let dir = std::env::temp_dir().join(format!("remotish-hostx509-{tag}"));
    std::fs::create_dir_all(&dir).unwrap();
    for ca in ["ca", "other"] {
        std::fs::write(dir.join(format!("{ca}.pem")), sh(&container, &format!("cat {t}/{ca}.crt"))).unwrap();
    }
    let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap();
    rt.block_on(async {
        let connect = |alg: &str, ca: Option<&str>, prompter: Option<remotish_session::Prompter>| {
            let mut s = ConnectionSettings { protocol: Protocol::Ssh, host: host.clone(), port: Some(port), username: Some(user.clone()), ..Default::default() };
            s.ssh.host_key_algorithms = vec![alg.to_string(), "ssh-ed25519".into()];
            s.ssh.x509 = true;
            s.ssh.host_ca_file = ca.map(|c| dir.join(format!("{c}.pem")).display().to_string());
            let kh = dir.join(format!("kh-{alg}-{}", ca.unwrap_or("none")));
            async move {
                let hooks = SessionHooks { prompter, trace: Some(std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true))), ..Default::default() };
                let stats = hooks.stats.clone();
                let mut h = spawn(&tokio::runtime::Handle::current(), ConnectParams { settings: s, password: None, passphrase: None, known_hosts: kh, cols: 80, rows: 24, jump: None, hooks }).unwrap();
                let (text, ev) = collect_until(&mut h, 30, |_, e| matches!(e, SessionEvent::Connected | SessionEvent::Closed(_))).await;
                (text, ev, stats.snapshot().0)
            }
        };
        // Rätt CA: värdcertifikatet godkänns; inloggningen (utan nyckel) misslyckas sedan, som väntat.
        for alg in ["x509v3-rsa2048-sha256", "x509v3-ecdsa-sha2-nistp256"] {
            let (text, ev, info) = connect(alg, Some("ca"), None).await;
            assert!(ev.iter().any(|e| matches!(e, SessionEvent::Status(m) if m.starts_with("Värdcertifikatet för") && m.contains("godkändes ("))), "{alg}: {ev:?}\n{text}");
            assert!(ev.iter().any(|e| matches!(e, SessionEvent::Closed(Some(m)) if m.contains("Autentiseringen misslyckades"))), "{alg}: {ev:?}");
            assert_eq!(info.host_key_algorithm.as_deref(), Some(alg));
            assert!(info.certificate_fingerprint.is_some());
            assert!(text.contains("[spårning] Nyckelutbyte:") && text.contains(&format!("värdnyckel: {alg}")), "{text}");
        }
        // Fel CA: anslutningen nekas.
        let (_, ev, _) = connect("x509v3-rsa2048-sha256", Some("other"), None).await;
        assert!(ev.iter().any(|e| matches!(e, SessionEvent::Closed(Some(m)) if m.contains("Värdcertifikatet för") && m.contains("godkändes inte"))), "{ev:?}");
        // Utan CA: certifikatets nyckel som vanlig värdnyckel (dialogen).
        let asked = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let log = asked.clone();
        let prompter: remotish_session::Prompter = std::sync::Arc::new(move |p: remotish_session::Prompt| {
            let (tx, rx) = tokio::sync::oneshot::channel();
            log.lock().unwrap().push(p);
            let _ = tx.send(remotish_session::PromptAnswer::AcceptOnce);
            rx
        });
        let (_, ev, _) = connect("x509v3-ecdsa-sha2-nistp256", None, Some(prompter)).await;
        assert!(ev.iter().any(|e| matches!(e, SessionEvent::Closed(Some(m)) if m.contains("Autentiseringen misslyckades"))), "{ev:?}");
        assert!(matches!(asked.lock().unwrap().first(), Some(remotish_session::Prompt::HostKey { key_type, .. }) if key_type == "ecdsa-sha2-nistp256"), "{:?}", asked.lock().unwrap());
    });
    sh(&container, &format!("rm -rf {t}"));
    let _ = std::fs::remove_dir_all(&dir);
}
