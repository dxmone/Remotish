//! Anslutningsdialoger och protokoll:
//! keyboard-interactive med en dialog per fråga (engångskod via PAM i Docker), värdnyckeldialogen
//! ("Accept once" / "Accept & save" / avbryt) och varningen för ändrad nyckel, portforwardens
//! lyssnaradress, filter och program, Telnet/TLS med certifikatkontroll, Rlogin-fönsterstorlek på
//! serverns brådskande 0x80, protokollspårning och sessionsinformation.
//!
//! Servrar: `REMOTISH_TEST_SSH` (OpenSSH), `REMOTISH_TEST_SSH_OTP` och `REMOTISH_TEST_TELNET_TLS`
//! (containern tests/docker/securecrt, se scripts/verify.ps1). Rlogin använder en falsk rlogind här.

use remotish_core::settings::{ForwardApplication, PortForward};
use remotish_core::{ConnectionSettings, Protocol};
use remotish_session::{ConnectParams, Prompt, PromptAnswer, Prompter, SessionCommand, SessionEvent, SessionHandle, SessionHooks, SpecialCommand, spawn};
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

fn env(name: &str) -> Option<Vec<String>> {
    let Ok(spec) = std::env::var(name) else {
        assert!(std::env::var_os("REMOTISH_REQUIRE_INTEGRATION").is_none(), "integrationstestet krävs men {name} är inte satt");
        eprintln!("hoppar över: {name} är inte satt");
        return None;
    };
    Some(spec.split(',').map(str::to_string).collect())
}

fn temp(name: &str) -> PathBuf {
    std::env::temp_dir().join(format!("remotish-dlg-{name}-{}-{}", std::process::id(), std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()))
}

/// En "dialog" som svarar med `answers` i tur och ordning och sparar frågorna.
fn scripted(answers: Vec<PromptAnswer>) -> (Prompter, Arc<Mutex<Vec<Prompt>>>) {
    let asked = Arc::new(Mutex::new(Vec::new()));
    let queue = Arc::new(Mutex::new(answers));
    let log = asked.clone();
    let prompter: Prompter = Arc::new(move |p: Prompt| {
        let (tx, rx) = tokio::sync::oneshot::channel();
        log.lock().unwrap().push(p);
        let mut q = queue.lock().unwrap();
        let a = if q.is_empty() { PromptAnswer::Cancel } else { q.remove(0) };
        let _ = tx.send(a);
        rx
    });
    (prompter, asked)
}

fn params(settings: ConnectionSettings, password: Option<&str>, known_hosts: PathBuf, hooks: SessionHooks) -> ConnectParams {
    ConnectParams { settings, password: password.map(str::to_string), passphrase: None, known_hosts, cols: 100, rows: 30, jump: None, hooks }
}

async fn collect_until(h: &mut SessionHandle, secs: u64, mut done: impl FnMut(&str, &SessionEvent) -> bool) -> (String, Vec<SessionEvent>) {
    let mut text = String::new();
    let mut events = Vec::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(secs);
    loop {
        let ev = match tokio::time::timeout_at(deadline, h.events.recv()).await {
            Ok(Some(ev)) => ev,
            Ok(None) | Err(_) => break,
        };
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

async fn connect(p: ConnectParams) -> (SessionHandle, String, Vec<SessionEvent>) {
    let mut h = spawn(&tokio::runtime::Handle::current(), p).unwrap();
    let (text, ev) = collect_until(&mut h, 40, |_, e| matches!(e, SessionEvent::Connected | SessionEvent::Closed(_))).await;
    (h, text, ev)
}

fn ssh_settings(host: &str, port: u16, user: &str) -> ConnectionSettings {
    ConnectionSettings { protocol: Protocol::Ssh, host: host.into(), port: Some(port), username: Some(user.into()), ..Default::default() }
}

/// TOTP (RFC 6238, SHA-1, 30 s, 6 siffror) som pam_oath i testcontainern.
fn totp(secret_hex: &str, step_offset: i64) -> String {
    let secret: Vec<u8> = (0..secret_hex.len()).step_by(2).map(|i| u8::from_str_radix(&secret_hex[i..i + 2], 16).unwrap()).collect();
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as i64;
    let counter = ((now / 30) + step_offset) as u64;
    let key = ring::hmac::Key::new(ring::hmac::HMAC_SHA1_FOR_LEGACY_USE_ONLY, &secret);
    let tag = ring::hmac::sign(&key, &counter.to_be_bytes());
    let h = tag.as_ref();
    let o = (h[19] & 0x0f) as usize;
    let code = (u32::from(h[o] & 0x7f) << 24) | (u32::from(h[o + 1]) << 16) | (u32::from(h[o + 2]) << 8) | u32::from(h[o + 3]);
    format!("{:06}", code % 1_000_000)
}

#[test]
fn totp_matches_rfc6238_vector() {
    // RFC 6238 bilaga B: T = 59 s → 94287082 (8 siffror) → 287082 med 6 siffror.
    let secret = "3132333435363738393031323334353637383930";
    let key = ring::hmac::Key::new(ring::hmac::HMAC_SHA1_FOR_LEGACY_USE_ONLY, &(0..secret.len()).step_by(2).map(|i| u8::from_str_radix(&secret[i..i + 2], 16).unwrap()).collect::<Vec<_>>());
    let h = ring::hmac::sign(&key, &1u64.to_be_bytes());
    let h = h.as_ref();
    let o = (h[19] & 0x0f) as usize;
    let code = (u32::from(h[o] & 0x7f) << 24) | (u32::from(h[o + 1]) << 16) | (u32::from(h[o + 2]) << 8) | u32::from(h[o + 3]);
    assert_eq!(code % 1_000_000, 287082);
    assert_eq!(totp(secret, 0).len(), 6);
}

/// Testerna som loggar in med engångskod körs efter varandra (samma kod får inte användas två gånger).
static OTP_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn docker(args: &[&str]) {
    let out = std::process::Command::new("docker").args(args).output().expect("docker");
    assert!(out.status.success(), "docker {args:?}: {}", String::from_utf8_lossy(&out.stderr));
}

/// Keyboard-interactive: lösenordsfrågan besvaras med det sparade lösenordet, PAM:s
/// fråga om engångskod visas i dialogen (namn, instruktion och frågetext) och svaret skickas.
/// Avbryts dialogen avbryts inloggningen; ett fel svar ger "Autentiseringen misslyckades".
#[tokio::test(flavor = "multi_thread")]
async fn keyboard_interactive_dialog_per_prompt_with_otp() {
    let Some(v) = env("REMOTISH_TEST_SSH_OTP") else { return };
    let (host, port, user, password, secret, container) = (&v[0], v[1].parse().unwrap(), &v[2], &v[3], &v[4], &v[5]);
    let _otp = OTP_LOCK.lock().await;
    docker(&["exec", container, "reset-otp"]);
    let kh = temp("kh-otp");

    // Rätt kod: frågan visas, svaret godtas.
    let code = totp(secret, 0);
    let (prompter, asked) = scripted(vec![PromptAnswer::AcceptAndSave, PromptAnswer::Responses(vec![code])]);
    let hooks = SessionHooks { prompter: Some(prompter), ..Default::default() };
    let stats = hooks.stats.clone();
    let (h, _, ev) = connect(params(ssh_settings(host, port, user), Some(password), kh.clone(), hooks)).await;
    assert!(ev.contains(&SessionEvent::Connected), "{ev:?}");
    let asked = asked.lock().unwrap().clone();
    assert!(matches!(&asked[0], Prompt::HostKey { changed: false, .. }), "{asked:?}");
    match &asked[1] {
        Prompt::KeyboardInteractive { prompts, user: u, .. } => {
            assert_eq!(u, user);
            assert_eq!(prompts.len(), 1);
            assert!(prompts[0].0.contains("One-time password"), "{prompts:?}");
            assert!(!prompts[0].1, "koden visas inte (eko av)");
        }
        other => panic!("väntade keyboard-interactive: {other:?}"),
    }
    assert_eq!(asked.len(), 2, "lösenordsfrågan besvarades automatiskt: {asked:?}");
    assert_eq!(stats.snapshot().0.auth_method.as_deref(), Some("keyboard-interactive"));
    h.close();

    // Avbruten dialog: inloggningen avbryts.
    let (prompter, _) = scripted(vec![PromptAnswer::Cancel]);
    let (_, _, ev) = connect(params(ssh_settings(host, port, user), Some(password), kh.clone(), SessionHooks { prompter: Some(prompter), ..Default::default() })).await;
    assert!(ev.iter().any(|e| matches!(e, SessionEvent::Closed(Some(m)) if m.contains("avbröts"))), "{ev:?}");

    // Fel kod: servern nekar.
    let (prompter, _) = scripted(vec![PromptAnswer::Responses(vec!["000000".into()])]);
    let (_, _, ev) = connect(params(ssh_settings(host, port, user), Some(password), kh.clone(), SessionHooks { prompter: Some(prompter), ..Default::default() })).await;
    assert!(ev.iter().any(|e| matches!(e, SessionEvent::Closed(Some(_)))), "{ev:?}");
    let _ = std::fs::remove_file(kh);
}

/// SSH_BREAK/MENU_SEND_BREAK: kanalbegäran "break" (RFC 4335) genom den vendrade russh.
/// OpenSSH i testcontainern loggar på DEBUG-nivå; loggen visar att begäran kom fram till sessionen.
#[tokio::test(flavor = "multi_thread")]
async fn ssh_break_request_reaches_openssh() {
    let Some(v) = env("REMOTISH_TEST_SSH_OTP") else { return };
    let (host, port, user, password, secret, container) = (&v[0], v[1].parse().unwrap(), &v[2], &v[3], &v[4], &v[5]);
    let _otp = OTP_LOCK.lock().await;
    docker(&["exec", container, "reset-otp"]);
    docker(&["exec", container, "sh", "-c", ": > /var/log/sshd.log"]);
    let (prompter, _) = scripted(vec![PromptAnswer::AcceptOnce, PromptAnswer::Responses(vec![totp(secret, 0)])]);
    let hooks = SessionHooks { prompter: Some(prompter), trace: Some(Arc::new(AtomicBool::new(true))), ..Default::default() };
    let (mut h, _, ev) = connect(params(ssh_settings(host, port, user), Some(password), temp("kh-break"), hooks)).await;
    assert!(ev.contains(&SessionEvent::Connected), "{ev:?}");
    h.commands.send(SessionCommand::Special(SpecialCommand::Break)).unwrap();
    let (text, _) = collect_until(&mut h, 10, |t, _| t.contains("Kanal: break 500 ms")).await;
    assert!(text.contains("[spårning] Kanal: break 500 ms"), "{text}");
    let mut log = String::new();
    for _ in 0..30 {
        let out = std::process::Command::new("docker").args(["exec", container, "cat", "/var/log/sshd.log"]).output().unwrap();
        log = String::from_utf8_lossy(&out.stdout).into_owned();
        if log.contains("req break") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    assert!(log.contains("request break") && log.contains("req break"), "sshd:s logg visar inte break-begäran:
{log}");
    h.close();
}

/// Värdnyckeln vid första anslutningen: "Accept once" sparar inget (frågan kommer igen), "Accept &
/// save" sparar (ingen fråga nästa gång), avbryt nekar. En ändrad nyckel ger varningen med båda
/// fingeravtrycken; avbryt nekar, "Accept & save" ersätter den sparade nyckeln.
#[tokio::test(flavor = "multi_thread")]
async fn host_key_dialog_accept_once_save_and_changed_key() {
    let Some(v) = env("REMOTISH_TEST_SSH") else { return };
    let (host, port, user, password) = (&v[0], v[1].parse::<u16>().unwrap(), &v[2], v[3..].join(","));
    let kh = temp("kh-dialog");
    let run = |answers: Vec<PromptAnswer>| {
        let kh = kh.clone();
        let s = ssh_settings(host, port, user);
        let password = password.clone();
        async move {
            let (prompter, asked) = scripted(answers);
            let (h, _, ev) = connect(params(s, Some(&password), kh, SessionHooks { prompter: Some(prompter), ..Default::default() })).await;
            h.close();
            let asked = asked.lock().unwrap().clone();
            (ev, asked)
        }
    };
    let (ev, asked) = run(vec![PromptAnswer::Cancel]).await;
    assert!(ev.iter().any(|e| matches!(e, SessionEvent::Closed(Some(m)) if m.contains("godtogs inte"))), "{ev:?}");
    let fingerprint = match &asked[0] {
        Prompt::HostKey { fingerprint, changed: false, host: h, port: p, .. } => {
            assert_eq!((h.as_str(), *p), (host.as_str(), port));
            fingerprint.clone()
        }
        other => panic!("{other:?}"),
    };
    assert!(fingerprint.starts_with("SHA256:"));

    let (ev, asked) = run(vec![PromptAnswer::AcceptOnce]).await;
    assert!(ev.contains(&SessionEvent::Connected), "{ev:?}");
    assert_eq!(asked.len(), 1);
    assert!(remotish_session::known_hosts::list(&kh).map(|l| l.is_empty()).unwrap_or(true), "Accept once sparar inget");

    let (ev, asked) = run(vec![PromptAnswer::AcceptAndSave]).await;
    assert!(ev.contains(&SessionEvent::Connected) && asked.len() == 1, "{ev:?} {asked:?}");
    let saved = remotish_session::known_hosts::list(&kh).unwrap();
    assert_eq!(saved.len(), 1);
    assert_eq!(saved[0].fingerprint(), fingerprint);

    let (ev, asked) = run(vec![]).await;
    assert!(ev.contains(&SessionEvent::Connected) && asked.is_empty(), "sparad nyckel: ingen fråga {asked:?}");

    // Ändrad nyckel (en annan nyckel av samma typ sparad).
    let other = "AAAAC3NzaC1lZDI1NTE5AAAAIOMqqnkVzrm0SdG6UOoqKLsabgH5C9okWi0dh2l9GKJl";
    std::fs::write(&kh, format!("{}:{port} {} {other}\n", host.to_ascii_lowercase(), saved[0].key_type)).unwrap();
    if saved[0].key_type == "ssh-ed25519" {
        let (ev, asked) = run(vec![PromptAnswer::Cancel]).await;
        assert!(ev.iter().any(|e| matches!(e, SessionEvent::Closed(Some(m)) if m.contains("har ändrats"))), "{ev:?}");
        match &asked[0] {
            Prompt::HostKey { changed: true, saved_fingerprint: Some(old), fingerprint: new, .. } => {
                assert_ne!(old, new);
                assert_eq!(new, &fingerprint);
            }
            other => panic!("{other:?}"),
        }
        let (ev, _) = run(vec![PromptAnswer::AcceptAndSave]).await;
        assert!(ev.contains(&SessionEvent::Connected), "{ev:?}");
        assert_eq!(remotish_session::known_hosts::list(&kh).unwrap()[0].fingerprint(), fingerprint, "den nya nyckeln ersatte den gamla");
    }
    let _ = std::fs::remove_file(kh);
}

/// Sessionsinformationen (#76) och protokollspårningen (#63) för SSH: serverns version, nyckelutbyte,
/// värdnyckel, chiffer, MAC, autentisering och bytes; spårningsraderna visas i terminalen.
#[tokio::test(flavor = "multi_thread")]
async fn ssh_session_info_and_trace() {
    let Some(v) = env("REMOTISH_TEST_SSH") else { return };
    let (host, port, user, password) = (&v[0], v[1].parse::<u16>().unwrap(), &v[2], v[3..].join(","));
    let hooks = SessionHooks { trace: Some(Arc::new(AtomicBool::new(true))), ..Default::default() };
    let stats = hooks.stats.clone();
    let mut s = ssh_settings(host, port, user);
    s.ssh.ciphers = vec!["aes256-ctr".into()];
    s.ssh.macs = vec!["hmac-sha2-256".into()];
    let (mut h, text, ev) = connect(params(s, Some(&password), temp("kh-info"), hooks)).await;
    assert!(ev.contains(&SessionEvent::Connected), "{ev:?}");
    for want in ["[spårning] Ansluter till", "[spårning] Serverns version: SSH-2.0-OpenSSH", "[spårning] Nyckelutbyte:", "[spårning] Chiffer: aes256-ctr", "[spårning] Autentiserad (password)", "[spårning] Kanal: shell"] {
        assert!(text.contains(want), "{want} saknas i spårningen:\n{text}");
    }
    h.send(b"echo INFO_$((6*7))\n".to_vec());
    let _ = collect_until(&mut h, 15, |t, _| t.contains("INFO_42")).await;
    let (info, sent, received) = stats.snapshot();
    assert_eq!(info.protocol, "SSH2");
    assert!(info.server_ident.as_deref().is_some_and(|s| s.starts_with("SSH-2.0-OpenSSH")), "{info:?}");
    assert_eq!(info.cipher.as_deref(), Some("aes256-ctr"));
    assert_eq!(info.mac_client.as_deref(), Some("hmac-sha2-256"));
    assert!(info.kex.is_some() && info.host_key_algorithm.is_some() && info.host_key_fingerprint.as_deref().is_some_and(|f| f.starts_with("SHA256:")), "{info:?}");
    assert_eq!(info.auth_method.as_deref(), Some("password"));
    assert!(info.connected_at.is_some());
    assert!(sent > 500 && received > 500, "bytes {sent}/{received}");
    h.close();
}

/// Lokal forward med lyssnaradress (anslutningar från andra värdar/lokal IP),
/// portforward-filter och program som startas med forwarden. Målet är sshd i containern själv, så
/// en lyckad tunnel ger dess version.
#[tokio::test(flavor = "multi_thread")]
async fn forward_bind_address_filter_and_application() {
    let Some(v) = env("REMOTISH_TEST_SSH") else { return };
    let (host, port, user, password) = (&v[0], v[1].parse::<u16>().unwrap(), &v[2], v[3..].join(","));
    let free = || std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let (p1, p2) = (free(), free());
    let marker = temp("forward-app.txt");
    let mut s = ssh_settings(host, port, user);
    s.ssh.no_shell = true;
    // Lyssna bara på 127.0.0.2: 127.0.0.1 nås inte.
    s.ssh.forward_bind_address = Some("127.0.0.2".into());
    s.port_forwards = vec![PortForward::Local { bind_port: p1, host: "127.0.0.1".into(), port: 2222 }];
    s.ssh.forward_applications = vec![ForwardApplication { port: p1, application: "cmd.exe".into(), arguments: Some(format!("/d /c echo forward %PORT% %REMOTISH_FORWARD_PORT%> \"{}\"", marker.display())) }];
    let (h, _, ev) = connect(params(s, Some(&password), temp("kh-fwd"), SessionHooks::default())).await;
    assert!(ev.contains(&SessionEvent::Connected), "{ev:?}");
    assert!(ev.iter().any(|e| matches!(e, SessionEvent::Status(m) if m == &format!("Portforward 127.0.0.2:{p1} → 127.0.0.1:2222"))), "{ev:?}");
    let banner = |addr: String, from: Option<&'static str>| async move {
        let sock = tokio::net::TcpSocket::new_v4().unwrap();
        if let Some(f) = from {
            sock.bind(format!("{f}:0").parse().unwrap()).unwrap();
        }
        let Ok(Ok(mut c)) = tokio::time::timeout(Duration::from_secs(5), sock.connect(addr.parse().unwrap())).await else { return String::from("(ingen anslutning)") };
        let mut b = vec![0u8; 64];
        match tokio::time::timeout(Duration::from_secs(5), c.read(&mut b)).await {
            Ok(Ok(n)) => String::from_utf8_lossy(&b[..n]).into_owned(),
            _ => String::new(),
        }
    };
    assert!(banner(format!("127.0.0.2:{p1}"), None).await.starts_with("SSH-2.0-"), "via 127.0.0.2");
    assert_eq!(banner(format!("127.0.0.1:{p1}"), None).await, "(ingen anslutning)", "127.0.0.1 lyssnar inte");
    // Programmet startades med forwardens port.
    let mut text = String::new();
    for _ in 0..50 {
        text = std::fs::read_to_string(&marker).unwrap_or_default();
        if text.contains("forward") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(text.trim(), format!("forward {p1} {p1}"));
    h.close();

    // Filter: bara 127.0.0.3 släpps in. Lyssnar på loopback (inte 0.0.0.0) så att Windows
    // brandvägg inte visar någon fråga under testerna.
    let mut s = ssh_settings(host, port, user);
    s.ssh.no_shell = true;
    s.ssh.forward_bind_address = Some("127.0.0.1".into());
    s.ssh.forward_filter = Some("allow,127.0.0.3,0 deny,0.0.0.0/0.0.0.0,0".into());
    s.port_forwards = vec![PortForward::Local { bind_port: p2, host: "127.0.0.1".into(), port: 2222 }];
    let (mut h, _, ev) = connect(params(s, Some(&password), temp("kh-fwd2"), SessionHooks::default())).await;
    assert!(ev.contains(&SessionEvent::Connected), "{ev:?}");
    assert!(banner(format!("127.0.0.1:{p2}"), Some("127.0.0.3")).await.starts_with("SSH-2.0-"), "127.0.0.3 tillåts");
    assert_eq!(banner(format!("127.0.0.1:{p2}"), Some("127.0.0.4")).await, "", "127.0.0.4 nekas (stängs utan data)");
    let (_, ev) = collect_until(&mut h, 5, |_, e| matches!(e, SessionEvent::Status(m) if m.contains("nekades av filtret"))).await;
    assert!(ev.iter().any(|e| matches!(e, SessionEvent::Status(m) if m.contains("127.0.0.4 nekades av filtret"))), "{ev:?}");
    h.close();
    let _ = std::fs::remove_file(marker);
}

/// Fjärrforward med fjärrforward-filter: en anslutning från serverns localhost
/// nekas när filtret säger det och släpps igenom annars.
#[tokio::test(flavor = "multi_thread")]
async fn reverse_forward_filter() {
    let Some(v) = env("REMOTISH_TEST_SSH") else { return };
    let (host, port, user, password) = (&v[0], v[1].parse::<u16>().unwrap(), &v[2], v[3..].join(","));
    let container = std::env::var("REMOTISH_TEST_SSH_CONTAINER").unwrap_or_else(|_| "remotish-ssh".into());
    let local = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let local_port = local.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((mut c, _)) = local.accept().await {
            let _ = c.write_all(b"LOKAL-TJANST\n").await;
        }
    });
    for (filter, allowed) in [("deny,127.0.0.1 allow,0.0.0.0/0", false), ("allow,127.0.0.0/8 deny,0.0.0.0/0", true)] {
        let remote_port = 20000 + (std::process::id() % 5000) as u16 + if allowed { 1 } else { 0 };
        let mut s = ssh_settings(host, port, user);
        s.ssh.no_shell = true;
        s.ssh.reverse_forward_filter = Some(filter.into());
        s.port_forwards = vec![PortForward::Remote { bind_port: remote_port, host: "127.0.0.1".into(), port: local_port }];
        let (mut h, _, ev) = connect(params(s, Some(&password), temp("kh-rev"), SessionHooks::default())).await;
        assert!(ev.contains(&SessionEvent::Connected), "{ev:?}");
        let out = std::process::Command::new("docker")
            .args(["exec", &container, "sh", "-c", &format!("nc -w 3 127.0.0.1 {remote_port} </dev/null")])
            .output()
            .expect("docker exec");
        let got = String::from_utf8_lossy(&out.stdout).to_string();
        if allowed {
            assert!(got.contains("LOKAL-TJANST"), "filter {filter}: {got:?} {}", String::from_utf8_lossy(&out.stderr));
        } else {
            assert!(!got.contains("LOKAL-TJANST"), "filter {filter}: {got:?}");
            let (_, ev) = collect_until(&mut h, 5, |_, e| matches!(e, SessionEvent::Status(m) if m.contains("nekades av filtret"))).await;
            assert!(ev.iter().any(|e| matches!(e, SessionEvent::Status(m) if m.contains("Fjärrforward: anslutning från 127.0.0.1 nekades"))), "{ev:?}");
        }
        h.close();
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
}

/// Telnet/TLS mot telnetd bakom TLS (självsignerat certifikat, CN=localhost): standardkontrollen
/// nekar, "disabled" ansluter, "manual" frågar ("Accept & save" sparar certifikatet, nästa gång
/// ingen fråga). Inloggningen går hela vägen till ett skal och sessionsinformationen visar TLS.
#[tokio::test(flavor = "multi_thread")]
async fn telnet_tls_with_certificate_validation() {
    let Some(v) = env("REMOTISH_TEST_TELNET_TLS") else { return };
    let (host, port, user, password) = (&v[0], v[1].parse::<u16>().unwrap(), v[2].clone(), v[3].clone());
    let settings = |validation: Option<&str>| ConnectionSettings { protocol: Protocol::TelnetTls, host: host.clone(), port: Some(port), tls_validation: validation.map(str::to_string), ..Default::default() };
    let kh = temp("kh-tls");

    let (_, _, ev) = connect(params(settings(None), None, kh.clone(), SessionHooks::default())).await;
    assert!(ev.iter().any(|e| matches!(e, SessionEvent::Closed(Some(m)) if m.contains("Certifikatet godkändes inte") && m.contains("utfärdaren"))), "{ev:?}");

    let hooks = SessionHooks { trace: Some(Arc::new(AtomicBool::new(true))), ..Default::default() };
    let stats = hooks.stats.clone();
    let (mut h, before, ev) = connect(params(settings(Some("disabled")), None, kh.clone(), hooks)).await;
    assert!(ev.contains(&SessionEvent::Connected), "{ev:?}");
    assert!(ev.iter().any(|e| matches!(e, SessionEvent::Status(m) if m.contains("kontrolleras inte"))), "{ev:?}");
    let (text, _) = collect_until(&mut h, 20, |t, _| t.contains("login:")).await;
    let text = before + &text;
    assert!(text.contains("[spårning] TLS: TLS 1."), "spårningen visar TLS: {text}");
    assert!(text.contains("[spårning] RCVD DO TTYPE") || text.contains("[spårning] RCVD DO"), "Telnet-förhandlingen spåras: {text}");
    // "Will LFLOW" (RFC 1372): telnetd ber om lokal flödeskontroll och slår på den.
    assert!(text.contains("[spårning] RCVD DO LFLOW") && text.contains("[spårning] SENT WILL LFLOW"), "LFLOW: {text}");
    h.send(format!("{user}\r").into_bytes());
    let _ = collect_until(&mut h, 20, |t, _| t.contains("assword")).await;
    h.send(format!("{password}\r").into_bytes());
    let _ = collect_until(&mut h, 20, |t, _| t.contains('$')).await;
    h.send(b"echo TLS_$((40+2))\r".to_vec());
    let (text, _) = collect_until(&mut h, 20, |t, _| t.contains("TLS_42")).await;
    assert!(text.contains("TLS_42"), "{text}");
    let (info, sent, received) = stats.snapshot();
    assert_eq!(info.protocol, "Telnet/TLS");
    assert!(info.tls_version.as_deref().is_some_and(|v| v.starts_with("TLS 1.")) && info.certificate_fingerprint.as_deref().is_some_and(|f| f.len() == 95), "{info:?}");
    assert!(sent > 100 && received > 100);
    h.close();

    for (round, expect_prompt) in [(0, true), (1, false)] {
        let (prompter, asked) = scripted(vec![PromptAnswer::AcceptAndSave]);
        let (mut h, _, ev) = connect(params(settings(Some("manual")), None, kh.clone(), SessionHooks { prompter: Some(prompter), ..Default::default() })).await;
        assert!(ev.contains(&SessionEvent::Connected), "omgång {round}: {ev:?}");
        let asked = asked.lock().unwrap().clone();
        assert_eq!(!asked.is_empty(), expect_prompt, "omgång {round}: {asked:?}");
        if let Some(Prompt::Certificate { problem, fingerprint, .. }) = asked.first() {
            assert!(problem.contains("utfärdaren") && fingerprint.contains(':'), "{problem} {fingerprint}");
        }
        let (text, _) = collect_until(&mut h, 20, |t, _| t.contains("login:")).await;
        assert!(text.contains("login:"));
        h.close();
    }
    // Avbryts frågan stängs anslutningen.
    let (prompter, _) = scripted(vec![PromptAnswer::Cancel]);
    let (_, _, ev) = connect(params(settings(Some("manual")), None, temp("kh-tls2"), SessionHooks { prompter: Some(prompter), ..Default::default() })).await;
    assert!(ev.iter().any(|e| matches!(e, SessionEvent::Closed(Some(m)) if m.contains("godtogs inte"))), "{ev:?}");
    let _ = std::fs::remove_file(kh);
}

/// Rlogin: en falsk rlogind skickar den brådskande byten 0x80 (RFC 1282) och får fönsterstorleken
/// (12 bytes `FF FF s s` rader kolumner …), och sedan en ny vid varje storleksändring. Före
/// begäran skickas ingen storlek.
#[tokio::test(flavor = "multi_thread")]
async fn rlogin_sends_window_size_after_urgent_request() {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let (tx, rx) = std::sync::mpsc::channel::<Vec<u8>>();
    let server = std::thread::spawn(move || {
        let (mut c, _) = listener.accept().unwrap();
        c.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        let mut hello = Vec::new();
        let mut b = [0u8; 1];
        while hello.iter().filter(|&&x| x == 0).count() < 4 {
            c.read_exact(&mut b).unwrap();
            hello.push(b[0]);
        }
        c.write_all(b"\0").unwrap();
        c.write_all(b"rlogind> ").unwrap();
        // Ingen storlek före begäran: klienten ändrar storlek, inget ska komma.
        std::thread::sleep(Duration::from_millis(600));
        c.set_nonblocking(true).unwrap();
        let mut early = [0u8; 32];
        let before = c.read(&mut early).unwrap_or(0);
        c.set_nonblocking(false).unwrap();
        tx.send(early[..before].to_vec()).unwrap();
        socket2::SockRef::from(&c).send_out_of_band(&[0x80]).unwrap();
        let mut msg = [0u8; 12];
        c.read_exact(&mut msg).unwrap();
        tx.send(msg.to_vec()).unwrap();
        c.write_all(b"storlek mottagen\r\n").unwrap();
        c.read_exact(&mut msg).unwrap();
        tx.send(msg.to_vec()).unwrap();
        std::thread::sleep(Duration::from_millis(300));
    });
    let s = ConnectionSettings { protocol: Protocol::Rlogin, host: "127.0.0.1".into(), port: Some(port), username: Some("admin".into()), ..Default::default() };
    let hooks = SessionHooks { trace: Some(Arc::new(AtomicBool::new(true))), ..Default::default() };
    let (mut h, _, ev) = connect(params(s, None, temp("kh-rl"), hooks)).await;
    assert!(ev.contains(&SessionEvent::Connected), "{ev:?}");
    h.resize(90, 20);
    let recv = |rx: &std::sync::mpsc::Receiver<Vec<u8>>| rx.recv_timeout(Duration::from_secs(10)).unwrap();
    let early = tokio::task::block_in_place(|| recv(&rx));
    assert!(early.is_empty(), "ingen storlek före serverns begäran: {early:?}");
    let first = tokio::task::block_in_place(|| recv(&rx));
    assert_eq!(first, [0xFF, 0xFF, b's', b's', 0, 20, 0, 90, 0, 0, 0, 0], "storleken efter begäran");
    let (text, _) = collect_until(&mut h, 10, |t, _| t.contains("storlek mottagen")).await;
    assert!(text.contains("[spårning] Kontrollbyte 0x80") && text.contains("[spårning] Skickar fönsterstorlek 90x20"), "{text}");
    h.resize(132, 43);
    let second = tokio::task::block_in_place(|| recv(&rx));
    assert_eq!(second, [0xFF, 0xFF, b's', b's', 0, 43, 0, 132, 0, 0, 0, 0], "ny storlek vid ändring");
    h.close();
    server.join().unwrap();
}
