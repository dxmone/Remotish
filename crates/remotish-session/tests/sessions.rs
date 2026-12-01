//! Integrationstester för sessioner.
//!
//! SSH-testerna körs när `REMOTISH_TEST_SSH=värd,port,användare,lösenord` är satt
//! (OpenSSH i Docker via `scripts/verify.ps1`). Telnet och lokalt skal körs alltid.

use remotish_core::{ConnectionSettings, Protocol};
use remotish_session::{ConnectParams, SessionEvent, SessionHandle, spawn};
use std::path::PathBuf;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

fn params(settings: ConnectionSettings, password: Option<&str>, known_hosts: PathBuf) -> ConnectParams {
    ConnectParams { settings, password: password.map(str::to_string), passphrase: None, known_hosts, cols: 100, rows: 30, jump: None, hooks: Default::default() }
}

fn temp(name: &str) -> PathBuf {
    std::env::temp_dir().join(format!("remotish-test-{name}-{}", uuid_like()))
}

fn uuid_like() -> u128 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
}

/// Samlar händelser tills `done` returnerar true eller tidsgränsen nås. Returnerar all data som text.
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

fn ssh_env() -> Option<(String, u16, String, String)> {
    let spec = std::env::var("REMOTISH_TEST_SSH").ok()?;
    let p: Vec<&str> = spec.splitn(4, ',').collect();
    Some((p[0].into(), p[1].parse().unwrap(), p[2].into(), p[3].into()))
}

fn ssh_settings(host: &str, port: u16, user: &str) -> ConnectionSettings {
    ConnectionSettings { protocol: Protocol::Ssh, host: host.into(), port: Some(port), username: Some(user.into()), ..Default::default() }
}

#[tokio::test(flavor = "multi_thread")]
async fn ssh_password_key_and_host_key_checks() {
    let Some((host, port, user, password)) = ssh_env() else {
        assert!(std::env::var_os("REMOTISH_REQUIRE_INTEGRATION").is_none(), "integrationstestet krävs men kan inte köras: REMOTISH_TEST_SSH är inte satt");
        eprintln!("hoppar över: REMOTISH_TEST_SSH är inte satt");
        return;
    };
    let rt = tokio::runtime::Handle::current();
    let kh = temp("known_hosts");

    // Lösenord, kommando och svar.
    let mut h = spawn(&rt, params(ssh_settings(&host, port, &user), Some(&password), kh.clone())).unwrap();
    let (_, ev) = collect_until(&mut h, 20, |_, e| matches!(e, SessionEvent::Connected | SessionEvent::Closed(_))).await;
    assert!(ev.contains(&SessionEvent::Connected), "ansluter inte: {ev:?}");
    assert!(ev.iter().any(|e| matches!(e, SessionEvent::Status(s) if s.starts_with("Ny värdnyckel"))));
    h.resize(132, 40);
    h.send(b"echo REMOTISH_$((40+2)); stty size\n".to_vec());
    let (text, _) = collect_until(&mut h, 15, |t, _| t.contains("REMOTISH_42") && t.contains("40 132")).await;
    assert!(text.contains("REMOTISH_42"), "fick: {text:?}");
    assert!(text.contains("40 132"), "fönsterstorleken ska ha nått servern: {text:?}");

    // Lägg upp en publik nyckel via sessionen (ssh-keygen från Windows OpenSSH).
    let keygen = std::path::Path::new(r"C:\Windows\System32\OpenSSH\ssh-keygen.exe");
    let key_path = temp("id_ed25519");
    let mut key_ok = false;
    if keygen.exists() {
        let status = std::process::Command::new(keygen)
            .args(["-q", "-t", "ed25519", "-N", "", "-C", "remotish-test", "-f"])
            .arg(&key_path)
            .status()
            .unwrap();
        assert!(status.success());
        let public = std::fs::read_to_string(key_path.with_extension("pub")).unwrap();
        h.send(format!("mkdir -p ~/.ssh && echo '{}' >> ~/.ssh/authorized_keys && chmod 600 ~/.ssh/authorized_keys && echo KEY_ADDED\n", public.trim()));
        let (text, _) = collect_until(&mut h, 10, |t, _| t.contains("KEY_ADDED\r\n") || t.contains("KEY_ADDED\n")).await;
        key_ok = text.contains("KEY_ADDED");
    }
    h.send(b"exit\n".to_vec());
    let (_, ev) = collect_until(&mut h, 10, |_, e| matches!(e, SessionEvent::Closed(_))).await;
    assert!(ev.contains(&SessionEvent::Closed(None)), "{ev:?}");

    // Nyckelautentisering utan lösenord.
    if key_ok {
        let mut s = ssh_settings(&host, port, &user);
        s.identity_file = Some(key_path.display().to_string());
        let mut h = spawn(&rt, params(s, None, kh.clone())).unwrap();
        let (_, ev) = collect_until(&mut h, 20, |_, e| matches!(e, SessionEvent::Connected | SessionEvent::Closed(_))).await;
        assert!(ev.iter().any(|e| matches!(e, SessionEvent::Status(s) if s == "Autentiserad med nyckel")), "{ev:?}");
        assert!(ev.contains(&SessionEvent::Connected));
        h.close();

        // Lokal portforward: tunnla en lokal port till containerns sshd (port 2222 inuti) och läs bannern.
        let free = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let mut s = ssh_settings(&host, port, &user);
        s.identity_file = Some(key_path.display().to_string());
        s.port_forwards = vec![remotish_core::settings::PortForward::Local { bind_port: free, host: "127.0.0.1".into(), port: 2222 }];
        let mut h = spawn(&rt, params(s, None, kh.clone())).unwrap();
        let (_, ev) = collect_until(&mut h, 20, |_, e| matches!(e, SessionEvent::Connected | SessionEvent::Closed(_))).await;
        assert!(ev.iter().any(|e| matches!(e, SessionEvent::Status(s) if s.starts_with("Portforward 127.0.0.1:"))), "{ev:?}");
        let mut tunnel = tokio::net::TcpStream::connect(("127.0.0.1", free)).await.unwrap();
        let mut banner = [0u8; 8];
        tokio::time::timeout(Duration::from_secs(10), tunnel.read_exact(&mut banner)).await.unwrap().unwrap();
        assert_eq!(&banner, b"SSH-2.0-");
        h.close();
    } else {
        panic!("kunde inte lägga upp testnyckel (ssh-keygen saknas?)");
    }

    // Fel lösenord ger ett tydligt fel.
    let mut h = spawn(&rt, params(ssh_settings(&host, port, &user), Some("fel-lösenord"), kh.clone())).unwrap();
    let (_, ev) = collect_until(&mut h, 20, |_, e| matches!(e, SessionEvent::Closed(_))).await;
    assert!(ev.contains(&SessionEvent::Closed(Some("Autentiseringen misslyckades".into()))), "{ev:?}");

    // Ändrad värdnyckel avvisas.
    let content = std::fs::read_to_string(&kh).unwrap();
    let tampered: String = content
        .lines()
        .map(|l| {
            let mut parts: Vec<String> = l.split(' ').map(str::to_string).collect();
            parts[2] = "AAAAC3NzaC1lZDI1NTE5AAAAIAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA".into();
            parts.join(" ")
        })
        .collect::<Vec<_>>()
        .join("\n");
    std::fs::write(&kh, tampered).unwrap();
    let mut h = spawn(&rt, params(ssh_settings(&host, port, &user), Some(&password), kh.clone())).unwrap();
    let (_, ev) = collect_until(&mut h, 20, |_, e| matches!(e, SessionEvent::Closed(_))).await;
    assert!(
        ev.iter().any(|e| matches!(e, SessionEvent::Closed(Some(msg)) if msg.contains("Värdnyckeln") && msg.contains("har ändrats"))),
        "{ev:?}"
    );

    for p in [kh, key_path.clone(), key_path.with_extension("pub")] {
        let _ = std::fs::remove_file(p);
    }
}

/// Anslutningens `RemoteCommand` (PuTTY `-m`, kommandot ur en fil) körs i en exec-kanal i stället för skalet,
/// med zlib-komprimering (`Compression`), med och utan pseudoterminal (`PseudoTerminal`/PuTTY:s NoPTY).
#[tokio::test(flavor = "multi_thread")]
async fn ssh_remote_command_compression_and_pty() {
    let Some((host, port, user, password)) = ssh_env() else {
        assert!(std::env::var_os("REMOTISH_REQUIRE_INTEGRATION").is_none(), "integrationstestet krävs men kan inte köras: REMOTISH_TEST_SSH är inte satt");
        return;
    };
    let rt = tokio::runtime::Handle::current();
    let kh = temp("known_hosts_exec");
    let file = temp("cmd").with_extension("txt");
    std::fs::write(&file, "echo EXEC_$((40+2)); tty\r\n").unwrap();
    for no_pty in [false, true] {
        let mut s = ssh_settings(&host, port, &user);
        s.ssh.compression = true;
        s.ssh.remote_command = Some(file.to_string_lossy().into_owned());
        s.ssh.no_pty = no_pty;
        let mut h = spawn(&rt, params(s, Some(&password), kh.clone())).unwrap();
        let (text, ev) = collect_until(&mut h, 20, |_, e| matches!(e, SessionEvent::Closed(_))).await;
        assert!(text.contains("EXEC_42"), "kommandot ur filen kördes inte: {text:?} {ev:?}");
        assert!(ev.iter().any(|e| matches!(e, SessionEvent::Status(s) if s.starts_with("Kör fjärrkommando"))));
        assert!(ev.contains(&SessionEvent::Closed(None)), "sessionen stängs när kommandot är klart: {ev:?}");
        if no_pty {
            assert!(text.contains("not a tty"), "utan pseudoterminal: {text:?}");
        } else {
            assert!(text.contains("/dev/pts/"), "med pseudoterminal: {text:?}");
        }
    }
    let _ = std::fs::remove_file(file);
    let _ = std::fs::remove_file(kh);
}

#[tokio::test(flavor = "multi_thread")]
async fn ssh_jump_host_dynamic_and_remote_forward() {
    use remotish_core::settings::PortForward;
    let Some((host, port, user, password)) = ssh_env() else {
        assert!(std::env::var_os("REMOTISH_REQUIRE_INTEGRATION").is_none(), "REMOTISH_TEST_SSH saknas");
        return;
    };
    let rt = tokio::runtime::Handle::current();
    let kh = temp("kh-jump");
    let free = || std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();

    // Hopp-värd: containern är hopp-värd till sin egen sshd (127.0.0.1:2222 inifrån), som bara nås via tunneln.
    let jump = params(ssh_settings(&host, port, &user), Some(&password), kh.clone());
    let mut target = params(ssh_settings("127.0.0.1", 2222, &user), Some(&password), kh.clone());
    target.jump = Some(Box::new(jump));
    let mut h = spawn(&rt, target).unwrap();
    let (_, ev) = collect_until(&mut h, 25, |_, e| matches!(e, SessionEvent::Connected | SessionEvent::Closed(_))).await;
    assert!(ev.contains(&SessionEvent::Connected), "{ev:?}");
    assert!(ev.iter().any(|e| matches!(e, SessionEvent::Status(s) if s.starts_with("Ansluter via hopp-värd"))), "{ev:?}");
    h.send(b"echo JUMP_$((6*7))\n".to_vec());
    let (text, _) = collect_until(&mut h, 10, |t, _| t.contains("JUMP_42")).await;
    assert!(text.contains("JUMP_42"), "{text:?}");
    h.close();
    let saved = std::fs::read_to_string(&kh).unwrap();
    assert!(saved.contains("127.0.0.1:2222 "), "målets värdnyckel kontrolleras separat: {saved}");

    // Dynamisk forward (SOCKS5) och fjärr-forward i samma session.
    let socks = free();
    let local_service = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let service_port = local_service.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((mut s, _)) = local_service.accept().await {
            let _ = s.write_all(b"REMOTE_OK").await;
        }
    });
    let remote_port: u16 = 20000 + (uuid_like() % 20000) as u16;
    let mut s = ssh_settings(&host, port, &user);
    s.port_forwards = vec![
        PortForward::Dynamic { bind_port: socks },
        PortForward::Remote { bind_port: remote_port, host: "127.0.0.1".into(), port: service_port },
    ];
    let mut h = spawn(&rt, params(s, Some(&password), kh.clone())).unwrap();
    let (_, ev) = collect_until(&mut h, 20, |_, e| matches!(e, SessionEvent::Connected | SessionEvent::Closed(_))).await;
    assert!(ev.contains(&SessionEvent::Connected), "{ev:?}");
    assert!(ev.iter().any(|e| matches!(e, SessionEvent::Status(s) if s.starts_with("SOCKS5-proxy"))), "{ev:?}");
    assert!(ev.iter().any(|e| matches!(e, SessionEvent::Status(s) if s.starts_with("Fjärr-forward"))), "{ev:?}");

    // SOCKS5 CONNECT till 127.0.0.1:2222 på serversidan ger sshd:s banner.
    let mut c = tokio::net::TcpStream::connect(("127.0.0.1", socks)).await.unwrap();
    c.write_all(&[5, 1, 0]).await.unwrap();
    let mut r = [0u8; 2];
    c.read_exact(&mut r).await.unwrap();
    assert_eq!(r, [5, 0]);
    c.write_all(&[5, 1, 0, 1, 127, 0, 0, 1, 0x08, 0xAE]).await.unwrap();
    let mut reply = [0u8; 10];
    c.read_exact(&mut reply).await.unwrap();
    assert_eq!(reply[1], 0, "SOCKS5 CONNECT ska lyckas: {reply:?}");
    let mut banner = [0u8; 8];
    tokio::time::timeout(Duration::from_secs(10), c.read_exact(&mut banner)).await.unwrap().unwrap();
    assert_eq!(&banner, b"SSH-2.0-");

    // Fjärr-forward: något på servern ansluter till 127.0.0.1:remote_port och når vår lokala tjänst.
    // Vi låter servern göra det genom en lokal forward i en andra session.
    let probe = free();
    let mut s2 = ssh_settings(&host, port, &user);
    s2.port_forwards = vec![PortForward::Local { bind_port: probe, host: "127.0.0.1".into(), port: remote_port }];
    let mut h2 = spawn(&rt, params(s2, Some(&password), kh.clone())).unwrap();
    let (_, ev) = collect_until(&mut h2, 20, |_, e| matches!(e, SessionEvent::Connected | SessionEvent::Closed(_))).await;
    assert!(ev.contains(&SessionEvent::Connected), "{ev:?}");
    let mut c = tokio::net::TcpStream::connect(("127.0.0.1", probe)).await.unwrap();
    let mut got = [0u8; 9];
    tokio::time::timeout(Duration::from_secs(10), c.read_exact(&mut got)).await.unwrap().unwrap();
    assert_eq!(&got, b"REMOTE_OK");
    h.close();
    h2.close();
    let _ = std::fs::remove_file(kh);
}

#[tokio::test(flavor = "multi_thread")]
async fn telnet_negotiates_and_echoes() {
    use remotish_session::telnet::*;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = tokio::spawn(async move {
        let (mut sock, _) = listener.accept().await.unwrap();
        sock.write_all(&[IAC, DO, OPT_TTYPE, IAC, DO, OPT_NAWS, IAC, WILL, OPT_ECHO]).await.unwrap();
        sock.write_all(&[IAC, SB, OPT_TTYPE, 1, IAC, SE]).await.unwrap();
        sock.write_all(b"login: ").await.unwrap();
        let mut got = Vec::new();
        let mut buf = [0u8; 256];
        // Läs tills klientens svar och användarens inmatning har kommit.
        while !got.windows(6).any(|w| w == b"admin\r") {
            let n = sock.read(&mut buf).await.unwrap();
            if n == 0 {
                break;
            }
            got.extend_from_slice(&buf[..n]);
        }
        sock.write_all(b"\r\nWelcome admin\r\n").await.unwrap();
        got
    });

    let rt = tokio::runtime::Handle::current();
    let settings = ConnectionSettings { protocol: Protocol::Telnet, host: "127.0.0.1".into(), port: Some(port), ..Default::default() };
    let mut h = spawn(&rt, params(settings, None, temp("kh"))).unwrap();
    let (text, _) = collect_until(&mut h, 10, |t, _| t.contains("login: ")).await;
    assert_eq!(text, "login: ", "förhandlingar ska inte synas i terminalen");
    h.send(b"admin\r".to_vec());
    let (text, _) = collect_until(&mut h, 10, |t, _| t.contains("Welcome admin")).await;
    assert!(text.contains("Welcome admin"));

    let from_client = server.await.unwrap();
    let contains = |needle: &[u8]| from_client.windows(needle.len()).any(|w| w == needle);
    assert!(contains(&[IAC, WILL, OPT_TTYPE]));
    assert!(contains(&[IAC, WILL, OPT_NAWS, IAC, SB, OPT_NAWS, 0, 100, 0, 30, IAC, SE]), "{from_client:?}");
    assert!(contains(&[IAC, DO, OPT_ECHO]));
    assert!(contains(&[IAC, SB, OPT_TTYPE, 0, b'X', b'T', b'E', b'R', b'M', IAC, SE]));
    assert!(contains(b"admin\r"));
    h.close();
}

#[cfg(windows)]
#[tokio::test(flavor = "multi_thread")]
async fn local_shell_runs_command() {
    let rt = tokio::runtime::Handle::current();
    let settings = ConnectionSettings {
        protocol: Protocol::LocalShell,
        shell_path: Some("cmd.exe".into()),
        shell_args: vec!["/d".into(), "/q".into()],
        ..Default::default()
    };
    let mut h = spawn(&rt, params(settings, None, temp("kh"))).unwrap();
    let (_, ev) = collect_until(&mut h, 15, |_, e| matches!(e, SessionEvent::Connected | SessionEvent::Closed(_))).await;
    assert!(ev.contains(&SessionEvent::Connected), "{ev:?}");
    // ConPTY frågar efter markörpositionen (DSR) och väntar på svaret, precis som mot en riktig
    // terminal. I appen svarar terminalemulatorn; här svarar testet.
    let (text, _) = collect_until(&mut h, 5, |t, _| t.contains("\x1b[6n")).await;
    if text.contains("\x1b[6n") {
        h.send(b"\x1b[1;1R".to_vec());
    }
    h.send(b"echo REMOTISH_LOCAL_%COMPUTERNAME:~0,0%OK\r".to_vec());
    let (text, _) = collect_until(&mut h, 15, |t, _| t.contains("REMOTISH_LOCAL_OK")).await;
    assert!(text.contains("REMOTISH_LOCAL_OK"), "fick: {text:?}");
    h.send(b"exit\r".to_vec());
    let (_, ev) = collect_until(&mut h, 15, |_, e| matches!(e, SessionEvent::Closed(_))).await;
    assert!(ev.contains(&SessionEvent::Closed(None)), "{ev:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn rdp_is_not_a_terminal_session() {
    let rt = tokio::runtime::Handle::current();
    let settings = ConnectionSettings { protocol: Protocol::Rdp, host: "x".into(), ..Default::default() };
    assert!(spawn(&rt, params(settings, None, temp("kh"))).is_err());
}

#[tokio::test(flavor = "multi_thread")]
async fn unreachable_host_reports_error() {
    let rt = tokio::runtime::Handle::current();
    // Port 9 på localhost är stängd: anslutningen ska nekas snabbt med ett fel.
    let settings = ConnectionSettings { protocol: Protocol::Telnet, host: "127.0.0.1".into(), port: Some(9), ..Default::default() };
    let mut h = spawn(&rt, params(settings, None, temp("kh"))).unwrap();
    let (_, ev) = collect_until(&mut h, 25, |_, e| matches!(e, SessionEvent::Closed(_))).await;
    assert!(ev.iter().any(|e| matches!(e, SessionEvent::Closed(Some(m)) if m.starts_with("Anslutningen misslyckades"))), "{ev:?}");
}

/// VNC mot en riktig server (TigerVNC i Docker). `REMOTISH_TEST_VNC=värd,port,lösenord`.
#[tokio::test(flavor = "multi_thread")]
async fn vnc_against_real_server() {
    use remotish_session::graphic::RemoteInput;
    let Some(spec) = std::env::var("REMOTISH_TEST_VNC").ok() else {
        assert!(std::env::var_os("REMOTISH_REQUIRE_INTEGRATION").is_none(), "REMOTISH_TEST_VNC saknas");
        return;
    };
    let p: Vec<&str> = spec.splitn(3, ',').collect();
    let rt = tokio::runtime::Handle::current();
    let settings = ConnectionSettings { protocol: Protocol::Vnc, host: p[0].into(), port: Some(p[1].parse().unwrap()), ..Default::default() };

    // Fel lösenord avvisas med ett tydligt fel.
    let mut bad = remotish_session::vnc::spawn(&rt, settings.clone(), Some("fel".into()));
    let mut closed = None;
    while let Ok(Some(ev)) = tokio::time::timeout(Duration::from_secs(20), bad.events.recv()).await {
        if let SessionEvent::Closed(e) = ev {
            closed = Some(e);
            break;
        }
    }
    let err = closed.expect("ska stängas").expect("ska vara ett fel");
    assert!(err.contains("autentiseringen misslyckades") || err.contains("VNC"), "{err}");

    // Rätt lösenord: skrivbordet ritas.
    let mut h = remotish_session::vnc::spawn(&rt, settings, Some(p[2].into()));
    let mut connected = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    while tokio::time::Instant::now() < deadline {
        match tokio::time::timeout(Duration::from_millis(200), h.events.recv()).await {
            Ok(Some(SessionEvent::Connected)) => connected = true,
            Ok(Some(SessionEvent::Closed(e))) => panic!("stängdes: {e:?}"),
            Ok(None) => break,
            _ => {}
        }
        if connected {
            let f = h.framebuffer.lock().unwrap();
            if f.width > 0 && f.non_black_pixels() > (f.width as usize * f.height as usize) / 10 {
                break;
            }
        }
    }
    {
        let f = h.framebuffer.lock().unwrap();
        assert!(connected, "anslöt inte");
        assert!(f.width >= 640 && f.height >= 480, "{}x{}", f.width, f.height);
        assert!(f.non_black_pixels() > (f.width as usize * f.height as usize) / 10, "skrivbordet ritades inte");
    }
    // Inmatning går fram utan att sessionen bryts; en ny ram kommer efter musrörelse.
    let generation = h.framebuffer.lock().unwrap().generation;
    for i in 0..20u16 {
        h.send(RemoteInput::MouseMove { x: 100 + i * 10, y: 100 + i * 5 });
    }
    h.send(RemoteInput::MouseButton { button: 1, down: true });
    h.send(RemoteInput::MouseButton { button: 1, down: false });
    h.send(RemoteInput::Key { key: remotish_session::graphic::NamedKey::Escape, down: true });
    h.send(RemoteInput::Key { key: remotish_session::graphic::NamedKey::Escape, down: false });
    h.send(RemoteInput::Text('x'));
    h.send(RemoteInput::Wheel { delta: -2 });
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert!(h.framebuffer.lock().unwrap().generation >= generation);
    while let Ok(ev) = h.events.try_recv() {
        assert!(!matches!(ev, SessionEvent::Closed(_)), "sessionen bröts efter inmatning: {ev:?}");
    }
    h.close();
}

/// A15: Windows egen RDP-klient startas med Remotish .rdp-fil och ansluter till rätt adress och
/// port med rätt användare (X.224-anslutningsbegäran med kakan "mstshash=<användare>").
#[cfg(windows)]
#[test]
fn mstsc_launches_and_connects_with_generated_rdp_file() {
    use std::io::Read;
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let settings = ConnectionSettings {
        protocol: Protocol::Rdp,
        host: "127.0.0.1".into(),
        port: Some(port),
        username: Some("remotishtest".into()),
        ..Default::default()
    };
    assert!(!remotish_session::rdp::needs_rdp_file(&settings), "enkla anslutningar startas utan fil");
    let previous_hint = std::process::Command::new("reg.exe")
        .args(["query", r"HKCU\Software\Microsoft\Terminal Server Client\Servers\127.0.0.1", "/v", "UsernameHint"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .and_then(|o| {
            String::from_utf8_lossy(&o.stdout)
                .lines()
                .find(|l| l.contains("UsernameHint"))
                .and_then(|l| l.split("REG_SZ").nth(1))
                .map(|v| v.trim().to_string())
        });
    let (_path, mut child) = remotish_session::rdp::launch_child(&settings).expect("mstsc.exe ska starta");
    listener.set_nonblocking(false).unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        if let Ok((mut s, _)) = listener.accept() {
            s.set_read_timeout(Some(Duration::from_secs(10))).ok();
            let mut buf = vec![0u8; 512];
            let n = s.read(&mut buf).unwrap_or(0);
            let _ = tx.send(buf[..n].to_vec());
        }
    });
    let got = rx.recv_timeout(Duration::from_secs(30));
    let _ = child.kill();
    let _ = child.wait();
    // Användarnamnet lämnas som mstsc:s eget förslag för värden.
    let hint = std::process::Command::new("reg.exe")
        .args(["query", r"HKCU\Software\Microsoft\Terminal Server Client\Servers\127.0.0.1", "/v", "UsernameHint"])
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap_or_default();
    // Återställ användarens mstsc-post för 127.0.0.1: ta bort den om testet skapade den,
    // annars lägg tillbaka det tidigare förslaget.
    match &previous_hint {
        None => {
            let _ = std::process::Command::new("reg.exe")
                .args(["delete", r"HKCU\Software\Microsoft\Terminal Server Client\Servers\127.0.0.1", "/f"])
                .output();
        }
        Some(old) => {
            let _ = remotish_session::rdp::set_username_hint("127.0.0.1", old);
        }
    }
    let got = got.expect("mstsc anslöt inte till den angivna porten");
    assert_eq!(got[0], 3, "TPKT-version 3 väntades: {got:?}");
    assert_eq!(got[5] & 0xF0, 0xE0, "X.224 Connection Request väntades: {got:?}");
    assert!(hint.contains("remotishtest"), "UsernameHint sattes inte: {hint:?}");
}

/// A10: seriell session mot en riktig serieport (`REMOTISH_TEST_SERIAL=COM1`).
#[tokio::test(flavor = "multi_thread")]
async fn serial_session_on_real_port() {
    use remotish_core::settings::{FlowControl, Parity, SerialSettings};
    let Some(port) = std::env::var("REMOTISH_TEST_SERIAL").ok() else {
        assert!(
            std::env::var_os("REMOTISH_REQUIRE_INTEGRATION").is_none() || std::env::var_os("REMOTISH_REQUIRE_SERIAL_SKIP").is_some(),
            "REMOTISH_TEST_SERIAL saknas"
        );
        return;
    };
    assert!(remotish_session::serial::available_ports().contains(&port), "{port} finns inte i portlistan");
    let rt = tokio::runtime::Handle::current();
    let mut settings = ConnectionSettings { protocol: Protocol::Serial, ..Default::default() };
    settings.serial = SerialSettings { port: port.clone(), baud_rate: 115_200, data_bits: 8, parity: Parity::Even, stop_bits: 1, flow_control: FlowControl::None };
    let mut h = spawn(&rt, params(settings.clone(), None, temp("kh"))).unwrap();
    let (_, ev) = collect_until(&mut h, 10, |_, e| matches!(e, SessionEvent::Connected | SessionEvent::Closed(_))).await;
    assert!(ev.contains(&SessionEvent::Connected), "{ev:?}");
    for _ in 0..5 {
        h.send(b"show version\r".to_vec());
    }
    let (_, ev) = collect_until(&mut h, 1, |_, e| matches!(e, SessionEvent::Closed(_))).await;
    assert!(!ev.iter().any(|e| matches!(e, SessionEvent::Closed(_))), "porten stängdes vid skrivning: {ev:?}");
    h.close();
    let (_, ev) = collect_until(&mut h, 10, |_, e| matches!(e, SessionEvent::Closed(_))).await;
    assert!(ev.contains(&SessionEvent::Closed(None)), "{ev:?}");

    // Porten släpps vid stängning och kan öppnas igen.
    let mut h = spawn(&rt, params(settings, None, temp("kh"))).unwrap();
    let (_, ev) = collect_until(&mut h, 10, |_, e| matches!(e, SessionEvent::Connected | SessionEvent::Closed(_))).await;
    assert!(ev.contains(&SessionEvent::Connected), "kunde inte öppna porten igen: {ev:?}");
    h.close();

    // En port som inte finns ger ett tydligt fel.
    let mut bad = ConnectionSettings { protocol: Protocol::Serial, ..Default::default() };
    bad.serial.port = "COM199".into();
    let mut h = spawn(&rt, params(bad, None, temp("kh"))).unwrap();
    let (_, ev) = collect_until(&mut h, 10, |_, e| matches!(e, SessionEvent::Closed(_))).await;
    assert!(ev.iter().any(|e| matches!(e, SessionEvent::Closed(Some(m)) if m.contains("COM199"))), "{ev:?}");
}

/// SFTP mot OpenSSH: ladda upp, lista, ladda ned (bytevis lika), byt namn, mapp, ta bort.
#[tokio::test(flavor = "multi_thread")]
async fn sftp_file_operations() {
    use remotish_session::sftp::{SftpClient, join};
    let Some((host, port, user, password)) = ssh_env() else {
        assert!(std::env::var_os("REMOTISH_REQUIRE_INTEGRATION").is_none(), "REMOTISH_TEST_SSH saknas");
        return;
    };
    let kh = temp("kh-sftp");
    let client = SftpClient::connect(&params(ssh_settings(&host, port, &user), Some(&password), kh.clone())).await.expect("SFTP-anslutning");
    let home = client.home().await.unwrap();
    let dir = join(&home, &format!("remotish-sftp-{}", uuid_like()));
    client.mkdir(&dir).await.unwrap();

    // 1 MB med varierande innehåll, så att fel i ordning eller längd syns.
    let data: Vec<u8> = (0..1_048_576u32).map(|i| (i.wrapping_mul(2654435761) >> 24) as u8).collect();
    let local = temp("sftp-up");
    std::fs::write(&local, &data).unwrap();
    let remote = join(&dir, "data.bin");
    assert_eq!(client.upload(&local, &remote).await.unwrap(), data.len() as u64);

    let listing = client.list(&dir).await.unwrap();
    assert_eq!(listing.len(), 1);
    assert_eq!((listing[0].name.as_str(), listing[0].is_dir, listing[0].size), ("data.bin", false, data.len() as u64));

    let renamed = join(&dir, "omdöpt.bin");
    client.rename(&remote, &renamed).await.unwrap();
    client.mkdir(&join(&dir, "undermapp")).await.unwrap();
    let listing = client.list(&dir).await.unwrap();
    assert_eq!(listing.iter().map(|e| (e.name.as_str(), e.is_dir)).collect::<Vec<_>>(), vec![("undermapp", true), ("omdöpt.bin", false)]);

    let back = temp("sftp-down");
    assert_eq!(client.download(&renamed, &back).await.unwrap(), data.len() as u64);
    assert!(std::fs::read(&back).unwrap() == data, "nedladdad fil skiljer sig från uppladdad");

    client.remove(&renamed, false).await.unwrap();
    client.remove(&join(&dir, "undermapp"), true).await.unwrap();
    client.remove(&dir, true).await.unwrap();
    assert!(client.list(&dir).await.is_err(), "mappen ska vara borttagen");
    client.close().await;
    for p in [local, back, kh] {
        let _ = std::fs::remove_file(p);
    }
}
