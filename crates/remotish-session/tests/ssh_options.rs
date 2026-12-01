//! SSH2-alternativ mot OpenSSH i Docker (`REMOTISH_TEST_SSH`): algoritmval
//! (SSH2/Advanced), proxy (Firewall: SOCKS4/SOCKS5/HTTP CONNECT), dynamisk portforward med SOCKS4a,
//! X11-vidarebefordran, inloggning med SSH-agenten och agentvidarebefordran, "Do not request a shell".

use remotish_core::settings::{PortForward, ProxySettings};
use remotish_core::{ConnectionSettings, Protocol};
use remotish_session::{ConnectParams, SessionEvent, SessionHandle, spawn};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

fn ssh_env() -> Option<(String, u16, String, String)> {
    let Ok(spec) = std::env::var("REMOTISH_TEST_SSH") else {
        assert!(std::env::var_os("REMOTISH_REQUIRE_INTEGRATION").is_none(), "integrationstestet krävs men REMOTISH_TEST_SSH är inte satt");
        eprintln!("hoppar över: REMOTISH_TEST_SSH är inte satt");
        return None;
    };
    let p: Vec<&str> = spec.splitn(4, ',').collect();
    Some((p[0].into(), p[1].parse().unwrap(), p[2].into(), p[3].into()))
}

fn temp(name: &str) -> PathBuf {
    std::env::temp_dir().join(format!("remotish-scrt-{name}-{}-{}", std::process::id(), std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()))
}

fn settings(host: &str, port: u16, user: &str) -> ConnectionSettings {
    ConnectionSettings { protocol: Protocol::Ssh, host: host.into(), port: Some(port), username: Some(user.into()), ..Default::default() }
}

fn params(settings: ConnectionSettings, password: Option<&str>) -> ConnectParams {
    ConnectParams { settings, password: password.map(str::to_string), passphrase: None, known_hosts: temp("known_hosts"), cols: 100, rows: 30, jump: None, hooks: Default::default() }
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

async fn connect(s: ConnectionSettings, password: Option<&str>) -> (SessionHandle, Vec<SessionEvent>) {
    let mut h = spawn(&tokio::runtime::Handle::current(), params(s, password)).unwrap();
    let (_, ev) = collect_until(&mut h, 30, |_, e| matches!(e, SessionEvent::Connected | SessionEvent::Closed(_))).await;
    (h, ev)
}

async fn run_command(h: &mut SessionHandle, cmd: &str, marker: &str) -> String {
    h.send(format!("{cmd}\n").into_bytes());
    assert!(!cmd.contains(marker), "markören ska räknas ut av skalet, inte stå i kommandot");
    let (text, _) = collect_until(h, 20, |t, _| t.contains(marker)).await;
    text
}

#[tokio::test(flavor = "multi_thread")]
async fn algorithm_selection_like_ssh2_advanced() {
    let Some((host, port, user, password)) = ssh_env() else { return };
    let mut s = settings(&host, port, &user);
    s.ssh.ciphers = vec!["aes128-ctr".into()];
    s.ssh.macs = vec!["hmac-sha2-256".into()];
    s.ssh.kex = vec!["curve25519-sha256".into()];
    s.ssh.host_key_algorithms = vec!["ssh-ed25519".into()];
    let (h, ev) = connect(s, Some(&password)).await;
    assert!(ev.contains(&SessionEvent::Connected), "valda algoritmer: {ev:?}");
    h.close();

    // En algoritm som servern inte erbjuder ger fel (OpenSSH har stängt av group1-sha1).
    let mut s = settings(&host, port, &user);
    s.ssh.kex = vec!["diffie-hellman-group1-sha1".into()];
    let (_, ev) = connect(s, Some(&password)).await;
    assert!(ev.iter().any(|e| matches!(e, SessionEvent::Closed(Some(_)))), "group1 ska nekas: {ev:?}");

    // Okänt namn ger ett begripligt fel innan anslutningen.
    let mut s = settings(&host, port, &user);
    s.ssh.ciphers = vec!["rot13".into()];
    let (_, ev) = connect(s, Some(&password)).await;
    assert!(ev.iter().any(|e| matches!(e, SessionEvent::Closed(Some(m)) if m.contains("Okänd chiffer"))), "{ev:?}");
}

/// En liten proxy ("brandvägg"): SOCKS5 (med lösenord), SOCKS4a eller HTTP CONNECT.
async fn proxy_server(kind: &'static str) -> (u16, Arc<AtomicUsize>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let used = Arc::new(AtomicUsize::new(0));
    let counter = used.clone();
    tokio::spawn(async move {
        while let Ok((mut c, _)) = listener.accept().await {
            let counter = counter.clone();
            tokio::spawn(async move {
                let (host, port) = match kind {
                    "socks5" => {
                        let mut b = [0u8; 2];
                        c.read_exact(&mut b).await.unwrap();
                        let mut m = vec![0u8; b[1] as usize];
                        c.read_exact(&mut m).await.unwrap();
                        assert!(m.contains(&2), "användarnamn/lösenord erbjuds");
                        c.write_all(&[5, 2]).await.unwrap();
                        let mut a = [0u8; 2];
                        c.read_exact(&mut a).await.unwrap();
                        let mut u = vec![0u8; a[1] as usize];
                        c.read_exact(&mut u).await.unwrap();
                        let mut pl = [0u8; 1];
                        c.read_exact(&mut pl).await.unwrap();
                        let mut p = vec![0u8; pl[0] as usize];
                        c.read_exact(&mut p).await.unwrap();
                        assert_eq!((u.as_slice(), p.as_slice()), (&b"proxyuser"[..], &b"hemligt"[..]));
                        c.write_all(&[1, 0]).await.unwrap();
                        let mut r = [0u8; 4];
                        c.read_exact(&mut r).await.unwrap();
                        assert_eq!(r[3], 1);
                        let mut ip = [0u8; 6];
                        c.read_exact(&mut ip).await.unwrap();
                        c.write_all(&[5, 0, 0, 1, 0, 0, 0, 0, 0, 0]).await.unwrap();
                        (std::net::Ipv4Addr::new(ip[0], ip[1], ip[2], ip[3]).to_string(), u16::from_be_bytes([ip[4], ip[5]]))
                    }
                    "socks4" => {
                        let mut r = [0u8; 8];
                        c.read_exact(&mut r).await.unwrap();
                        let mut rest = Vec::new();
                        let mut zeros = 0;
                        // SOCKS4a (0.0.0.x) har värdnamnet efter användar-id:t.
                        let socks4a = r[4] == 0 && r[5] == 0 && r[6] == 0 && r[7] != 0;
                        let want = if socks4a { 2 } else { 1 };
                        while zeros < want {
                            let mut b = [0u8; 1];
                            c.read_exact(&mut b).await.unwrap();
                            if b[0] == 0 {
                                zeros += 1;
                            }
                            rest.push(b[0]);
                        }
                        let parts: Vec<&[u8]> = rest.split(|b| *b == 0).collect();
                        assert_eq!(parts[0], b"proxyuser", "SOCKS4-användar-id");
                        c.write_all(&[0, 0x5A, 0, 0, 0, 0, 0, 0]).await.unwrap();
                        let host = if socks4a { String::from_utf8_lossy(parts[1]).into_owned() } else { std::net::Ipv4Addr::new(r[4], r[5], r[6], r[7]).to_string() };
                        (host, u16::from_be_bytes([r[2], r[3]]))
                    }
                    _ => {
                        let mut head = Vec::new();
                        while !head.ends_with(b"\r\n\r\n") {
                            let mut b = [0u8; 1];
                            c.read_exact(&mut b).await.unwrap();
                            head.push(b[0]);
                        }
                        let text = String::from_utf8_lossy(&head).into_owned();
                        let target = text.split_whitespace().nth(1).unwrap().to_string();
                        c.write_all(b"HTTP/1.1 200 Connection established\r\n\r\n").await.unwrap();
                        let (h, p) = target.rsplit_once(':').unwrap();
                        (h.to_string(), p.parse().unwrap())
                    }
                };
                counter.fetch_add(1, Ordering::SeqCst);
                let mut up = tokio::net::TcpStream::connect((host.as_str(), port)).await.unwrap();
                let _ = tokio::io::copy_bidirectional(&mut c, &mut up).await;
            });
        }
    });
    (port, used)
}

#[tokio::test(flavor = "multi_thread")]
async fn proxy_firewalls_socks4_socks5_http() {
    let Some((host, port, user, password)) = ssh_env() else { return };
    // SOCKS4 behöver ett namn (4a) eller IPv4; 127.0.0.1 skickas som adress.
    let target = if host == "localhost" { "127.0.0.1".to_string() } else { host.clone() };
    for kind in ["socks5", "socks4", "http"] {
        let (pport, used) = proxy_server(kind).await;
        let mut s = settings(&target, port, &user);
        s.proxy = Some(ProxySettings { kind: kind.into(), host: "127.0.0.1".into(), port: pport, username: Some("proxyuser".into()), protected_password: None });
        if kind == "socks5" {
            s.proxy.as_mut().unwrap().protected_password = Some(remotish_core::secret::protect_password("hemligt").unwrap());
        }
        let (mut h, ev) = connect(s, Some(&password)).await;
        assert!(ev.contains(&SessionEvent::Connected), "{kind}: {ev:?}");
        assert!(ev.iter().any(|e| matches!(e, SessionEvent::Status(m) if m.contains("via proxy"))), "{kind}: {ev:?}");
        assert_eq!(used.load(Ordering::SeqCst), 1, "{kind}: proxyn användes");
        let text = run_command(&mut h, "echo PROXY_$((20+3))", "PROXY_23").await;
        assert!(text.contains("PROXY_23"), "{kind}: {text}");
        h.close();
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn dynamic_forward_accepts_socks4a_and_no_shell() {
    let Some((host, port, user, password)) = ssh_env() else { return };
    let socks = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let mut s = settings(&host, port, &user);
    s.port_forwards = vec![PortForward::Dynamic { bind_port: socks }];
    s.ssh.no_shell = true;
    let (h, ev) = connect(s, Some(&password)).await;
    assert!(ev.contains(&SessionEvent::Connected), "{ev:?}");
    assert!(ev.iter().any(|e| matches!(e, SessionEvent::Status(m) if m.contains("utan skal"))), "{ev:?}");
    // SOCKS4a till sshd inuti containern (localhost:2222 sett från servern).
    let mut c = tokio::net::TcpStream::connect(("127.0.0.1", socks)).await.unwrap();
    c.write_all(&[4, 1, 0x08, 0xAE, 0, 0, 0, 1, 0]).await.unwrap();
    c.write_all(b"localhost\0").await.unwrap();
    let mut reply = [0u8; 8];
    c.read_exact(&mut reply).await.unwrap();
    assert_eq!(reply[1], 0x5A, "SOCKS4a godkänd");
    let mut banner = [0u8; 7];
    tokio::time::timeout(Duration::from_secs(10), c.read_exact(&mut banner)).await.unwrap().unwrap();
    assert_eq!(&banner, b"SSH-2.0");
    h.close();
}

#[tokio::test(flavor = "multi_thread")]
async fn x11_forwarding_reaches_local_x_server() {
    let Some((host, port, user, password)) = ssh_env() else { return };
    // Låtsas-X-server på skärm 77 (TCP 6077).
    let x = tokio::net::TcpListener::bind("127.0.0.1:6077").await.expect("port 6077 ledig");
    let got = tokio::spawn(async move {
        let (mut c, _) = tokio::time::timeout(Duration::from_secs(30), x.accept()).await.expect("ingen X11-anslutning").unwrap();
        let mut buf = vec![0u8; 9];
        c.read_exact(&mut buf).await.unwrap();
        c.write_all(b"X-SVAR").await.unwrap();
        String::from_utf8_lossy(&buf).into_owned()
    });
    let mut s = settings(&host, port, &user);
    s.ssh.x11_forwarding = true;
    s.ssh.x11_display = Some("127.0.0.1:77".into());
    let (mut h, ev) = connect(s, Some(&password)).await;
    assert!(ev.contains(&SessionEvent::Connected), "{ev:?}");
    let text = run_command(&mut h, r#"bash -c 'echo "DISP=[$DISPLAY]"; d=${DISPLAY#*:}; d=${d%.*}; exec 3<>/dev/tcp/127.0.0.1/$((6000+d)); printf X11-HELLO >&3; head -c 6 <&3; echo; echo X11_$((6+1))_KLAR'"#, "X11_7_KLAR").await;
    assert!(text.contains("DISP=[localhost:"), "DISPLAY sätts av sshd: {text}");
    assert_eq!(got.await.unwrap(), "X11-HELLO");
    assert!(text.contains("X-SVAR"), "svaret från X-servern når fjärrprogrammet: {text}");
    h.close();
}

#[cfg(windows)]
#[tokio::test(flavor = "multi_thread")]
async fn agent_authentication_and_forwarding() {
    let Some((host, port, user, password)) = ssh_env() else { return };
    let keygen = std::path::Path::new(r"C:\Windows\System32\OpenSSH\ssh-keygen.exe");
    if !keygen.exists() {
        assert!(std::env::var_os("REMOTISH_REQUIRE_INTEGRATION").is_none(), "ssh-keygen saknas");
        return;
    }
    // Egen agent (russh:s agentserver) på ett namngivet rör, som Pageant/OpenSSH-agenten.
    let pipe = format!(r"\\.\pipe\remotish-agent-test-{}", std::process::id());
    let first = tokio::net::windows::named_pipe::ServerOptions::new().first_pipe_instance(true).create(&pipe).unwrap();
    let incoming = futures::stream::unfold((first, pipe.clone()), |(server, name)| async move {
        server.connect().await.ok()?;
        let next = tokio::net::windows::named_pipe::ServerOptions::new().create(&name).ok()?;
        Some((Ok(server), (next, name)))
    });
    tokio::spawn(russh::keys::agent::server::serve(Box::pin(incoming), ()));
    // SAFETY: bara det här testet i den här testbinären läser variabeln.
    unsafe { std::env::set_var("SSH_AUTH_SOCK", &pipe) };

    let key_path = temp("agent_ed25519");
    assert!(std::process::Command::new(keygen).args(["-q", "-t", "ed25519", "-N", "", "-C", "remotish-agent-test", "-f"]).arg(&key_path).status().unwrap().success());
    let public = std::fs::read_to_string(key_path.with_extension("pub")).unwrap();
    let key = russh::keys::load_secret_key(&key_path, None).unwrap();
    let mut agent = russh::keys::agent::client::AgentClient::connect_named_pipe(&pipe).await.unwrap();
    agent.add_identity(&key, &[]).await.unwrap();

    // Lägg upp den publika nyckeln med lösenord.
    let (mut h, ev) = connect(settings(&host, port, &user), Some(&password)).await;
    assert!(ev.contains(&SessionEvent::Connected));
    let text = run_command(&mut h, &format!("mkdir -p ~/.ssh && echo '{}' >> ~/.ssh/authorized_keys && chmod 600 ~/.ssh/authorized_keys && echo AGENT_KEY_$((1+1))", public.trim()), "AGENT_KEY_2").await;
    assert!(text.contains("AGENT_KEY_2"));
    h.close();

    // Inloggning utan lösenord med nyckeln i agenten, och agenten vidarebefordras.
    let mut s = settings(&host, port, &user);
    s.ssh.agent_auth = true;
    s.ssh.agent_forwarding = true;
    let (mut h, ev) = connect(s, None).await;
    assert!(ev.iter().any(|e| matches!(e, SessionEvent::Status(m) if m == "Autentiserad med nyckel i SSH-agenten")), "{ev:?}");
    assert!(ev.contains(&SessionEvent::Connected));
    let text = run_command(&mut h, "ssh-add -l; echo AGENT_LIST_$((2+2))", "AGENT_LIST_4").await;
    let fp = key.public_key().fingerprint(russh::keys::HashAlg::Sha256).to_string();
    assert!(text.contains(&fp) && text.contains("ED25519"), "fjärrsidan ser agentens nyckel {fp}: {text}");
    h.close();
}
