//! Windows personliga certifikatarkiv (certifikat ur det personliga CAPI-arkivet,
//! `capi::rawkey::my`) mot OpenSSH i Docker: två tillfälliga självsignerade certifikat (RSA 2048 och
//! ECDSA P-256, icke-exporterbara nycklar i Microsoft Software Key Storage Provider) skapas i
//! `CurrentUser\My`, deras publika nycklar läggs i `authorized_keys`, sessionen loggar in med det valda
//! certifikatet (tumavtryck eller del av ämnesnamnet) och certifikaten tas bort efteråt (även om
//! testet fallerar). Kräver `REMOTISH_TEST_SSH`.
#![cfg(windows)]

use remotish_core::{ConnectionSettings, Protocol};
use remotish_session::capi::CapiStore;
use remotish_session::{ConnectParams, SessionEvent, SessionHandle, SessionHooks, spawn};
use std::os::windows::process::CommandExt;
use std::time::Duration;

fn powershell(script: &str) -> String {
    let out = std::process::Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-Command", script])
        .creation_flags(0x0800_0000) // CREATE_NO_WINDOW
        .output()
        .expect("powershell");
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

/// Tar bort de tillfälliga certifikaten (och nycklarna) när testet är klart.
struct Certs(Vec<String>);
impl Drop for Certs {
    fn drop(&mut self) {
        for t in &self.0 {
            powershell(&format!("Remove-Item -Path Cert:\\CurrentUser\\My\\{t} -DeleteKey -ErrorAction SilentlyContinue"));
        }
    }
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

#[tokio::test(flavor = "multi_thread")]
async fn ssh_login_with_certificate_in_current_user_store() {
    let Ok(spec) = std::env::var("REMOTISH_TEST_SSH") else {
        assert!(std::env::var_os("REMOTISH_REQUIRE_INTEGRATION").is_none(), "REMOTISH_TEST_SSH saknas");
        return;
    };
    let v: Vec<&str> = spec.splitn(4, ',').collect();
    let (host, port, user, password) = (v[0].to_string(), v[1].parse::<u16>().unwrap(), v[2].to_string(), v[3].to_string());
    let tag = format!("{}-{}", std::process::id(), std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis());
    let mk = |alg: &str, extra: &str| {
        powershell(&format!(
            "(New-SelfSignedCertificate -Subject 'CN=Remotish CAPI {alg} {tag}' -CertStoreLocation Cert:\\CurrentUser\\My -KeyExportPolicy NonExportable -KeyUsage DigitalSignature -Provider 'Microsoft Software Key Storage Provider' {extra} -NotAfter (Get-Date).AddDays(1)).Thumbprint"
        ))
    };
    let rsa = mk("RSA", "-KeyAlgorithm RSA -KeyLength 2048");
    let ec = mk("P256", "-KeyAlgorithm ECDSA_nistP256");
    let _cleanup = Certs(vec![rsa.clone(), ec.clone()]);

    // Arkivet läses utan dialog; väljaren hittar rätt certifikat.
    let rsa_key = CapiStore::open(Some(&rsa)).unwrap();
    assert_eq!(rsa_key.keys.len(), 1);
    assert_eq!(rsa_key.keys[0].thumbprint, rsa);
    assert_eq!(rsa_key.keys[0].public.algorithm().as_str(), "ssh-rsa");
    let ec_key = CapiStore::open(Some(&format!("P256 {tag}"))).unwrap();
    assert_eq!(ec_key.keys.len(), 1);
    assert_eq!(ec_key.keys[0].public.algorithm().as_str(), "ecdsa-sha2-nistp256");
    assert!(CapiStore::open(Some("finns-inte-alls")).err().unwrap().contains("matchar finns-inte-alls"));
    let publics = [rsa_key.keys[0].public.to_openssh().unwrap(), ec_key.keys[0].public.to_openssh().unwrap()];
    drop((rsa_key, ec_key));

    let kh = std::env::temp_dir().join(format!("remotish-capi-kh-{tag}"));
    let params = |s: ConnectionSettings, password: Option<String>| ConnectParams { settings: s, password, passphrase: None, known_hosts: kh.clone(), cols: 100, rows: 30, jump: None, hooks: SessionHooks::default() };
    let base = ConnectionSettings { protocol: Protocol::Ssh, host: host.clone(), port: Some(port), username: Some(user.clone()), ..Default::default() };
    let mut h = spawn(&tokio::runtime::Handle::current(), params(base.clone(), Some(password))).unwrap();
    let (_, ev) = collect_until(&mut h, 30, |_, e| matches!(e, SessionEvent::Connected | SessionEvent::Closed(_))).await;
    assert!(ev.contains(&SessionEvent::Connected), "{ev:?}");
    h.send(format!("mkdir -p ~/.ssh && printf '{}\\n{}\\n' >> ~/.ssh/authorized_keys && chmod 600 ~/.ssh/authorized_keys && echo CAPI_KEY_$((1+1))\n", publics[0], publics[1]).into_bytes());
    let (text, _) = collect_until(&mut h, 20, |t, _| t.contains("CAPI_KEY_2")).await;
    assert!(text.contains("CAPI_KEY_2"), "{text}");
    h.close();

    for (selector, subject) in [(rsa.as_str(), "RSA"), (&*format!("P256 {tag}"), "P256")] {
        let mut s = base.clone();
        s.ssh.capi_store = true;
        s.ssh.key_selector = Some(selector.to_string());
        let hooks = SessionHooks::default();
        let stats = hooks.stats.clone();
        let mut h = spawn(&tokio::runtime::Handle::current(), ConnectParams { hooks, ..params(s, None) }).unwrap();
        let (_, ev) = collect_until(&mut h, 30, |_, e| matches!(e, SessionEvent::Connected | SessionEvent::Closed(_))).await;
        assert!(ev.contains(&SessionEvent::Connected), "{subject}: {ev:?}");
        assert!(ev.iter().any(|e| matches!(e, SessionEvent::Status(m) if m.starts_with(&format!("Autentiserad med certifikatet Remotish CAPI {subject}")))), "{ev:?}");
        assert_eq!(stats.snapshot().0.auth_method.as_deref(), Some("publickey (CAPI)"));
        h.send(b"echo CAPI_$((40+2))\n".to_vec());
        let (text, _) = collect_until(&mut h, 20, |t, _| t.contains("CAPI_42")).await;
        assert!(text.contains("CAPI_42"));
        h.close();
    }
    let _ = std::fs::remove_file(kh);
}
