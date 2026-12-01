//! SSH1 (protokoll 1.5) mot OpenSSH 6.7p1 med "Protocol 1" (Debian 8 i tests/docker/ssh1):
//! värdnyckeldialogen, 3DES och Blowfish, lösenord, RSA-nyckel (utmaning/svar), fel lösenord,
//! pseudoterminal och fönsterstorlek. Kräver `REMOTISH_TEST_SSH1` ("värd,port,användare,lösenord,container").

use remotish_core::{ConnectionSettings, Protocol};
use remotish_session::{ConnectParams, Prompt, PromptAnswer, Prompter, SessionEvent, SessionHandle, SessionHooks, spawn};
use std::sync::{Arc, Mutex};
use std::time::Duration;

fn env() -> Option<Vec<String>> {
    let Ok(spec) = std::env::var("REMOTISH_TEST_SSH1") else {
        assert!(std::env::var_os("REMOTISH_REQUIRE_INTEGRATION").is_none(), "integrationstestet krävs men REMOTISH_TEST_SSH1 är inte satt");
        eprintln!("hoppar över: REMOTISH_TEST_SSH1 är inte satt");
        return None;
    };
    Some(spec.split(',').map(str::to_string).collect())
}

fn temp(name: &str) -> std::path::PathBuf {
    std::env::temp_dir().join(format!("remotish-ssh1-{name}-{}-{}", std::process::id(), std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()))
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

fn docker(args: &[&str]) -> String {
    let out = std::process::Command::new("docker").args(args).output().expect("docker");
    assert!(out.status.success(), "docker {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).into_owned()
}

#[tokio::test(flavor = "multi_thread")]
async fn ssh1_password_rsa_ciphers_and_pty() {
    let Some(v) = env() else { return };
    let (host, port, user, password, container) = (v[0].clone(), v[1].parse::<u16>().unwrap(), v[2].clone(), v[3].clone(), v[4].clone());
    let kh = temp("kh");
    let settings = |ciphers: &[&str]| {
        let mut s = ConnectionSettings { protocol: Protocol::Ssh1, host: host.clone(), port: Some(port), username: Some(user.clone()), ..Default::default() };
        s.ssh.ciphers = ciphers.iter().map(|c| c.to_string()).collect();
        s
    };
    let open = |s: ConnectionSettings, password: Option<String>, prompter: Option<Prompter>| {
        let kh = kh.clone();
        async move {
            let hooks = SessionHooks { prompter, trace: Some(Arc::new(std::sync::atomic::AtomicBool::new(true))), ..Default::default() };
            let stats = hooks.stats.clone();
            let mut h = spawn(&tokio::runtime::Handle::current(), ConnectParams { settings: s, password, passphrase: None, known_hosts: kh, cols: 100, rows: 30, jump: None, hooks }).unwrap();
            let (text, ev) = collect_until(&mut h, 40, |_, e| matches!(e, SessionEvent::Connected | SessionEvent::Closed(_))).await;
            (h, text, ev, stats)
        }
    };

    // Värdnyckeldialogen (RSA1) och lösenord med 3DES.
    let asked = Arc::new(Mutex::new(Vec::new()));
    let log = asked.clone();
    let prompter: Prompter = Arc::new(move |p: Prompt| {
        let (tx, rx) = tokio::sync::oneshot::channel();
        log.lock().unwrap().push(p);
        let _ = tx.send(PromptAnswer::AcceptAndSave);
        rx
    });
    let (mut h, text, ev, stats) = open(settings(&["3des"]), Some(password.clone()), Some(prompter.clone())).await;
    assert!(ev.contains(&SessionEvent::Connected), "{ev:?}\n{text}");
    assert!(text.contains("SSH1 är osäkert"), "varningen visas: {text}");
    assert!(text.contains("[spårning] Chiffer: 3des"), "{text}");
    match asked.lock().unwrap().first() {
        Some(Prompt::HostKey { key_type, fingerprint, changed: false, .. }) => assert!(key_type.contains("SSH1") && fingerprint.starts_with("MD5:"), "{key_type} {fingerprint}"),
        other => panic!("väntade värdnyckeldialog: {other:?}"),
    }
    h.send(b"stty size; echo SSH1_$((40+2))\n".to_vec());
    let (out, _) = collect_until(&mut h, 20, |t, _| t.contains("SSH1_42")).await;
    assert!(out.contains("30 100"), "pty-storleken: {out}");
    h.resize(120, 40);
    h.send(b"stty size; echo RESIZED_$((1+1))\n".to_vec());
    let (out, _) = collect_until(&mut h, 20, |t, _| t.contains("RESIZED_2")).await;
    assert!(out.contains("40 120"), "fönsterstorleken efter ändring: {out}");
    let (info, sent, received) = stats.snapshot();
    assert_eq!((info.protocol.as_str(), info.cipher.as_deref(), info.auth_method.as_deref()), ("SSH1", Some("3des"), Some("password")));
    assert!(sent > 200 && received > 200);
    h.close();

    // Blowfish; den sparade värdnyckeln frågas inte igen.
    asked.lock().unwrap().clear();
    let (mut h, text, ev, _) = open(settings(&["blowfish"]), Some(password.clone()), Some(prompter.clone())).await;
    assert!(ev.contains(&SessionEvent::Connected), "{ev:?}\n{text}");
    assert!(text.contains("[spårning] Chiffer: blowfish"), "{text}");
    assert!(asked.lock().unwrap().is_empty(), "sparad värdnyckel");
    h.send(b"echo BF_$((40+2))\n".to_vec());
    let (out, _) = collect_until(&mut h, 20, |t, _| t.contains("BF_42")).await;
    assert!(out.contains("BF_42"));
    h.close();

    // Fel lösenord.
    let (_, _, ev, _) = open(settings(&[]), Some("fel".into()), None).await;
    assert!(ev.iter().any(|e| matches!(e, SessionEvent::Closed(Some(m)) if m.contains("Autentiseringen misslyckades"))), "{ev:?}");

    // RSA-nyckel: nyckelparet skapas i containern, den publika delen läggs i SSH1-format i authorized_keys.
    let pem = docker(&["exec", &container, "sh", "-c", "rm -f /tmp/k /tmp/k.pub; ssh-keygen -q -t rsa -b 2048 -N '' -f /tmp/k && cat /tmp/k"]);
    let keyfile = temp("id_rsa");
    std::fs::write(&keyfile, pem).unwrap();
    let key = russh::keys::load_secret_key(&keyfile, None).unwrap();
    let rsa = key.key_data().rsa().unwrap();
    let line = remotish_session::ssh1::authorized_keys_line(rsa.public().e().as_positive_bytes().unwrap(), rsa.public().n().as_positive_bytes().unwrap(), "remotish-test");
    docker(&["exec", &container, "sh", "-c", &format!("echo '{line}' > /home/{user}/.ssh/authorized_keys && chown {user} /home/{user}/.ssh/authorized_keys && chmod 600 /home/{user}/.ssh/authorized_keys")]);
    let mut s = settings(&[]);
    s.identity_file = Some(keyfile.display().to_string());
    let (mut h, text, ev, stats) = open(s, None, None).await;
    assert!(ev.contains(&SessionEvent::Connected), "RSA: {ev:?}\n{text}");
    assert_eq!(stats.snapshot().0.auth_method.as_deref(), Some("rsa"));
    h.send(b"echo RSA1_$((40+2))\n".to_vec());
    let (out, _) = collect_until(&mut h, 20, |t, _| t.contains("RSA1_42")).await;
    assert!(out.contains("RSA1_42"));
    h.close();
    let _ = std::fs::remove_file(keyfile);
    let _ = std::fs::remove_file(kh);
}
