//! SSH2-session (russh): värdnyckelkontroll (med dialogen "Accept once / Accept & save"
//! när ett gränssnitt är kopplat), lösenord, publik nyckel och keyboard-interactive (med en dialog
//! per fråga, t.ex. engångskoder), PTY, fönsterstorlek, hopp-värdar (en session som
//! brandvägg) och portforward: lokal (`-L`), fjärr (`-R`) och dynamisk SOCKS (`-D`) med
//! filter och program som startas med forwarden, zlib-komprimering, fjärrkommando (exec-kanal) i
//! stället för skalet, protokollspårning och anslutningsuppgifter (chiffer, MAC, nyckelutbyte …).

use crate::known_hosts::{Lookup, lookup, save};
use crate::{ConnectParams, Counting, Prompt, PromptAnswer, SessionCommand, SessionEvent, SessionHooks, SessionIo};
use remotish_core::settings::PortForward;
use russh::keys::{HashAlg, PrivateKeyWithHashAlg, load_secret_key};
use russh::{ChannelMsg, client};
use std::collections::HashMap;
use std::net::IpAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::mpsc::UnboundedSender;

type RemoteForwards = Arc<Mutex<HashMap<u32, (String, u16)>>>;

pub(crate) struct Handler {
    known_hosts: PathBuf,
    host: String,
    port: u16,
    /// Fel från värdnyckelkontrollen, så att användaren får ett begripligt meddelande.
    rejection: Arc<Mutex<Option<String>>>,
    events: UnboundedSender<SessionEvent>,
    /// Fjärrport på servern → lokalt mål för fjärr-forward.
    remote_forwards: RemoteForwards,
    /// Lokal X-server (värd, TCP-port) för X11-kanaler (X11-vidarebefordran).
    x11: Option<(String, u16)>,
    /// Agentkanaler från servern godtas (agentvidarebefordran).
    agent_forwarding: bool,
    hooks: SessionHooks,
    /// Sessionens egen server (inte en hopp-värd): dess uppgifter visas i sessionsinformationen.
    primary: bool,
    /// Filter för fjärrforwards ("Reverse Forward Filter").
    reverse_filter: Option<ForwardFilter>,
    /// CA för serverns X.509-värdcertifikat (sessionens eller den globala).
    host_ca: Option<PathBuf>,
}

/// Den lokala X-serverns adress: `värd:skärm[.n]` → (värd, 6000 + skärm). Tom värd = localhost.
pub fn x11_target(display: Option<&str>) -> Option<(String, u16)> {
    let d = display.map(str::trim).filter(|d| !d.is_empty()).unwrap_or("localhost:0");
    let (host, rest) = d.rsplit_once(':')?;
    let screen: u16 = rest.split('.').next()?.parse().ok()?;
    let host = if host.is_empty() { "localhost" } else { host };
    Some((host.to_string(), 6000u16.checked_add(screen)?))
}

/// Ström till den lokala SSH-agenten: `SSH_AUTH_SOCK` (namngivet rör), OpenSSH-agenten för Windows
/// (`\\.\pipe\openssh-ssh-agent`) eller Pageant.
pub async fn agent_client() -> Result<russh::keys::agent::client::AgentClient<Box<dyn russh::keys::agent::client::AgentStream + Send + Unpin + 'static>>, String> {
    use russh::keys::agent::client::AgentClient;
    let explicit = std::env::var("SSH_AUTH_SOCK").ok().filter(|s| !s.trim().is_empty());
    #[cfg(windows)]
    {
        let pipes = explicit.clone().into_iter().chain(std::iter::once(r"\\.\pipe\openssh-ssh-agent".to_string()));
        for pipe in pipes {
            if let Ok(c) = AgentClient::connect_named_pipe(&pipe).await {
                return Ok(c.dynamic());
            }
        }
        if explicit.is_none()
            && let Ok(c) = AgentClient::connect_pageant().await
        {
            return Ok(c.dynamic());
        }
        Err("Ingen SSH-agent hittades (Pageant, OpenSSH-agenten eller SSH_AUTH_SOCK)".into())
    }
    #[cfg(not(windows))]
    {
        let path = explicit.ok_or("SSH_AUTH_SOCK är inte satt")?;
        AgentClient::connect_uds(path).await.map(|c| c.dynamic()).map_err(|e| format!("SSH-agenten: {e}"))
    }
}

/// Fingeravtryck (SHA-256) för en sparad nyckel `typ base64`.
fn saved_fingerprint(openssh: &str) -> Option<String> {
    russh::keys::PublicKey::from_openssh(openssh).ok().map(|k| k.fingerprint(HashAlg::Sha256).to_string())
}

impl Handler {
    fn trace(&self, msg: impl AsRef<str>) {
        let prefix = if self.primary { String::new() } else { format!("{}: ", self.host) };
        self.hooks.trace(&self.events, format!("{prefix}{}", msg.as_ref()));
    }

    fn status(&self, msg: String) {
        let _ = self.events.send(SessionEvent::Status(msg));
    }
}

impl client::Handler for Handler {
    type Error = russh::Error;

    async fn check_server_key(&mut self, key: &russh::keys::PublicKeyOrCertificate) -> Result<bool, Self::Error> {
        let public = match key {
            russh::keys::PublicKeyOrCertificate::PublicKey { key, .. } => key.clone(),
            russh::keys::PublicKeyOrCertificate::Certificate(cert) => cert.public_key().clone().into(),
        };
        let openssh = public.to_openssh().map_err(|e| russh::Error::from(russh::keys::Error::from(e)))?;
        let fingerprint = public.fingerprint(HashAlg::Sha256).to_string();
        let key_type = public.algorithm().to_string();
        self.trace(format!("Värdnyckel {key_type} {fingerprint}"));
        if self.primary {
            self.hooks.stats.update(|i| i.host_key_fingerprint = Some(fingerprint.clone()));
        }
        let (host, port) = (self.host.clone(), self.port);
        let found = match lookup(&self.known_hosts, &host, port, &openssh) {
            Ok(l) => l,
            Err(e) => {
                *self.rejection.lock().unwrap() = Some(format!("Kunde inte läsa kända värdar: {e}"));
                return Ok(false);
            }
        };
        let changed_message = || {
            format!(
                "Värdnyckeln för {host}:{port} har ändrats ({fingerprint}). Anslutningen avbröts. \
                 Ta bort nyckeln i värdnyckelhanteraren (eller raden i {}) om ändringen är väntad.",
                self.known_hosts.display()
            )
        };
        let (changed, saved) = match found {
            Lookup::Known => return Ok(true),
            Lookup::Unknown => (false, None),
            Lookup::Mismatch { expected } => (true, saved_fingerprint(&expected)),
        };
        let prompt = Prompt::HostKey { host: host.clone(), port, key_type, fingerprint: fingerprint.clone(), changed, saved_fingerprint: saved };
        let answer = self.hooks.ask(prompt).await;
        // Utan dialog: nya nycklar sparas (accept-new), ändrade nekas.
        let answer = answer.unwrap_or(if changed { PromptAnswer::Cancel } else { PromptAnswer::AcceptAndSave });
        match answer {
            PromptAnswer::AcceptAndSave => {
                if let Err(e) = save(&self.known_hosts, &host, port, &openssh) {
                    *self.rejection.lock().unwrap() = Some(format!("Kunde inte spara värdnyckeln: {e}"));
                    return Ok(false);
                }
                self.trace("Värdnyckeln sparades i kända värdar");
                self.status(format!("{} värdnyckel sparad för {host}: {fingerprint}", if changed { "Ändrad" } else { "Ny" }));
                Ok(true)
            }
            PromptAnswer::AcceptOnce => {
                self.trace("Värdnyckeln godtogs för den här anslutningen (sparas inte)");
                self.status(format!("Värdnyckeln för {host} godtogs en gång: {fingerprint}"));
                Ok(true)
            }
            _ => {
                *self.rejection.lock().unwrap() = Some(if changed { changed_message() } else { format!("Värdnyckeln för {host}:{port} godtogs inte ({fingerprint})") });
                Ok(false)
            }
        }
    }

    /// X.509-värdcertifikat (RFC 6187): med en CA kontrolleras kedjan och värdnamnet; utan CA gäller
    /// certifikatets nyckel som en vanlig värdnyckel (kända värdar och dialogen).
    async fn check_server_x509(&mut self, chain: &[Vec<u8>], key: &russh::keys::PublicKey) -> Result<bool, Self::Error> {
        let fp = crate::tls::fingerprint(chain.first().map(Vec::as_slice).unwrap_or_default());
        self.trace(format!("X.509-värdcertifikat ({} i kedjan), SHA-256 {fp}", chain.len()));
        if self.primary {
            self.hooks.stats.update(|i| i.certificate_fingerprint = Some(fp.clone()));
        }
        match self.host_ca.clone() {
            Some(ca) => match crate::tls::verify_chain_with_ca(&ca, chain, &self.host) {
                Ok(()) => {
                    self.trace(format!("Värdcertifikatet är utfärdat av en betrodd CA ({})", ca.display()));
                    self.status(format!("Värdcertifikatet för {} godkändes ({})", self.host, ca.display()));
                    Ok(true)
                }
                Err(e) => {
                    *self.rejection.lock().unwrap() = Some(format!("Värdcertifikatet för {}:{} godkändes inte: {e}", self.host, self.port));
                    Ok(false)
                }
            },
            None => {
                self.check_server_key(&russh::keys::PublicKeyOrCertificate::from(key.clone())).await
            }
        }
    }

    /// Nyckelutbytet är klart: de valda algoritmerna (statusfältet och spårningen).
    async fn kex_done(&mut self, _shared_secret: Option<&[u8]>, names: &russh::Names, session: &mut client::Session) -> Result<(), Self::Error> {
        let ident = String::from_utf8_lossy(session.remote_sshid()).trim().to_string();
        let comp = |c: &russh::compression::Compression| match format!("{c:?}").as_str() {
            "Zlib" => "zlib".to_string(),
            "ZlibOpenSSH" => "zlib@openssh.com".to_string(),
            _ => "none".to_string(),
        };
        let key = names.x509_host_key.clone().unwrap_or_else(|| names.key.to_string());
        let (kex, cipher) = (names.kex.as_ref().to_string(), names.cipher.as_ref().to_string());
        let (mac_c, mac_s) = (names.client_mac.as_ref().to_string(), names.server_mac.as_ref().to_string());
        let compression = comp(&names.client_compression);
        self.trace(format!("Serverns version: {ident}"));
        self.trace(format!("Nyckelutbyte: {kex}, värdnyckel: {key}"));
        self.trace(format!("Chiffer: {cipher}, MAC klient→server: {mac_c}, server→klient: {mac_s}, komprimering: {compression}"));
        if self.primary {
            self.hooks.stats.update(|i| {
                i.server_ident = Some(ident);
                i.kex = Some(kex);
                i.host_key_algorithm = Some(key);
                i.cipher = Some(cipher);
                i.mac_client = Some(mac_c);
                i.mac_server = Some(mac_s);
                i.compression = Some(compression);
            });
        }
        Ok(())
    }

    async fn server_channel_open_forwarded_tcpip(
        &mut self,
        channel: russh::Channel<client::Msg>,
        _connected_address: &str,
        connected_port: u32,
        originator_address: &str,
        originator_port: u32,
        reply: client::ChannelOpenHandle,
        _session: &mut client::Session,
    ) -> Result<(), Self::Error> {
        let target = self.remote_forwards.lock().unwrap().get(&connected_port).cloned();
        let Some((host, port)) = target else {
            return Ok(()); // okänd port: reply släpps och kanalen nekas
        };
        // Fjärrforward-filtret: adressen som anslöt till servern.
        if let Some(filter) = &self.reverse_filter
            && !filter.allows_str(originator_address, connected_port as u16)
        {
            self.trace(format!("Fjärrforward från {originator_address}:{originator_port} nekades av filtret"));
            self.status(format!("Fjärrforward: anslutning från {originator_address} nekades av filtret"));
            return Ok(());
        }
        reply.accept().await;
        tokio::spawn(async move {
            if let Ok(mut local) = tokio::net::TcpStream::connect((host.as_str(), port)).await {
                let mut stream = channel.into_stream();
                let _ = tokio::io::copy_bidirectional(&mut local, &mut stream).await;
            }
        });
        Ok(())
    }

    /// X11-kanal från servern: kopplas till den lokala X-servern (t.ex. VcXsrv).
    async fn server_channel_open_x11(
        &mut self,
        channel: russh::Channel<client::Msg>,
        _originator_address: &str,
        _originator_port: u32,
        reply: client::ChannelOpenHandle,
        _session: &mut client::Session,
    ) -> Result<(), Self::Error> {
        let Some((host, port)) = self.x11.clone() else {
            return Ok(()); // X11 begärdes inte: kanalen nekas
        };
        let local = match tokio::net::TcpStream::connect((host.as_str(), port)).await {
            Ok(s) => s,
            Err(e) => {
                let _ = self.events.send(SessionEvent::Status(format!("X11: ingen X-server på {host}:{port} ({e})")));
                return Ok(());
            }
        };
        reply.accept().await;
        tokio::spawn(async move {
            let mut local = local;
            let mut stream = channel.into_stream();
            let _ = tokio::io::copy_bidirectional(&mut local, &mut stream).await;
        });
        Ok(())
    }

    /// Agentkanal från servern (agentvidarebefordran): kopplas till den lokala agenten.
    async fn server_channel_open_agent_forward(
        &mut self,
        channel: russh::Channel<client::Msg>,
        reply: client::ChannelOpenHandle,
        _session: &mut client::Session,
    ) -> Result<(), Self::Error> {
        if !self.agent_forwarding {
            return Ok(());
        }
        let Ok(agent) = agent_client().await else {
            let _ = self.events.send(SessionEvent::Status("Agentvidarebefordran: ingen lokal SSH-agent".into()));
            return Ok(());
        };
        reply.accept().await;
        tokio::spawn(async move {
            let mut local = agent.into_inner();
            let mut stream = channel.into_stream();
            let _ = tokio::io::copy_bidirectional(&mut local, &mut stream).await;
        });
        Ok(())
    }
}

/// En etablerad, autentiserad SSH-anslutning. Hopp-värdar hålls vid liv så länge anslutningen lever.
pub(crate) struct Connection {
    pub handle: Arc<client::Handle<Handler>>,
    pub remote_forwards: RemoteForwards,
    _jumps: Vec<Arc<client::Handle<Handler>>>,
}

/// Klientens inställningar. Med komprimering (PuTTY/OpenSSH `-C`, anslutningens `Compression`) föreslås
/// zlib först; annars ingen komprimering först (servern kan ändå inte tvinga fram zlib).
fn config(ssh: &remotish_core::settings::SshSettings, x509_hosts: bool, gss_kex: Option<russh::GssKex>) -> Result<Arc<client::Config>, String> {
    let mut preferred = russh::Preferred::default();
    // X.509-värdnycklar (RFC 6187) när en CA finns eller X.509 valts; ordningen kan ändras med
    // `x509v3-*`-namn i värdnyckelalgoritmerna.
    if x509_hosts {
        preferred.x509_host_keys = std::borrow::Cow::Owned(X509_HOST_KEYS.iter().map(|s| s.to_string()).collect());
    }
    if ssh.compression {
        use russh::compression::{NONE, ZLIB, ZLIB_LEGACY};
        preferred.compression = std::borrow::Cow::Borrowed(&[ZLIB_LEGACY, ZLIB, NONE]);
    }
    apply_algorithms(&mut preferred, ssh)?;
    // GSS-nyckelutbytet först (om inte nyckelutbytena valts uttryckligen).
    if gss_kex.is_some() && !preferred.kex.iter().any(russh::gss_kex::is_gss_kex) {
        preferred.kex = russh::gss_kex::GSS_KRB5_KEXES.iter().chain(preferred.kex.iter()).cloned().collect::<Vec<_>>().into();
    }
    let keepalive = if ssh.keepalive_interval == 0 { 30 } else { u64::from(ssh.keepalive_interval) };
    Ok(Arc::new(client::Config {
        inactivity_timeout: None,
        keepalive_interval: Some(Duration::from_secs(keepalive)),
        keepalive_max: 3,
        preferred,
        gss_kex,
        ..Default::default()
    }))
}

/// X.509-värdnyckelalgoritmerna som klienten kan kontrollera (vendrad russh, x509_host.rs).
pub const X509_HOST_KEYS: &[&str] = &["x509v3-ecdsa-sha2-nistp256", "x509v3-ecdsa-sha2-nistp384", "x509v3-ecdsa-sha2-nistp521", "x509v3-rsa2048-sha256", "x509v3-ssh-rsa", "x509v3-sign-rsa"];

/// Algoritmlistorna (Cipher, MAC, Key exchange, Host key): de valda i
/// önskad ordning. Okända namn ger ett fel med de namn som stöds.
pub fn apply_algorithms(preferred: &mut russh::Preferred, ssh: &remotish_core::settings::SshSettings) -> Result<(), String> {
    fn pick<N: Clone + for<'a> TryFrom<&'a str>>(kind: &str, wanted: &[String], all: &[N], label: impl Fn(&N) -> String) -> Result<Option<Vec<N>>, String> {
        let wanted: Vec<&str> = wanted.iter().map(|s| s.trim()).filter(|s| !s.is_empty()).collect();
        if wanted.is_empty() {
            return Ok(None);
        }
        let mut out = Vec::new();
        for w in wanted {
            match N::try_from(w) {
                Ok(n) => out.push(n),
                Err(_) => return Err(format!("Okänd {kind}: {w}. Stöds: {}", all.iter().map(&label).collect::<Vec<_>>().join(", "))),
            }
        }
        Ok(Some(out))
    }
    let ciphers: Vec<russh::cipher::Name> = russh::cipher::ALL_CIPHERS.iter().map(|n| **n).collect();
    if let Some(v) = pick("chiffer", &ssh.ciphers, &ciphers, |n| n.as_ref().to_string())? {
        preferred.cipher = std::borrow::Cow::Owned(v);
    }
    let macs: Vec<russh::mac::Name> = russh::mac::ALL_MAC_ALGORITHMS.iter().map(|n| **n).collect();
    if let Some(v) = pick("MAC", &ssh.macs, &macs, |n| n.as_ref().to_string())? {
        preferred.mac = std::borrow::Cow::Owned(v);
    }
    let kex: Vec<russh::kex::Name> = russh::kex::ALL_KEX_ALGORITHMS.iter().map(|n| **n).collect();
    if let Some(mut v) = pick("nyckelutbyte", &ssh.kex, &kex, |n| n.as_ref().to_string())? {
        // Pseudoalgoritmerna (ext-info, strict kex) som russh annonserar behålls.
        v.extend(preferred.kex.iter().filter(|k| k.as_ref().contains("ext-info") || k.as_ref().contains("kex-strict")).cloned());
        preferred.kex = std::borrow::Cow::Owned(v);
    }
    let all: Vec<&str> = ssh.host_key_algorithms.iter().map(|s| s.trim()).filter(|s| !s.is_empty()).collect();
    let x509: Vec<String> = all.iter().filter(|s| s.starts_with("x509v3-")).map(|s| s.to_string()).collect();
    if let Some(bad) = x509.iter().find(|n| !X509_HOST_KEYS.contains(&n.as_str())) {
        return Err(format!("Okänd värdnyckelalgoritm: {bad}. Stöds: {}", X509_HOST_KEYS.join(", ")));
    }
    if !x509.is_empty() {
        preferred.x509_host_keys = std::borrow::Cow::Owned(x509);
    }
    let wanted: Vec<&str> = all.into_iter().filter(|s| !s.starts_with("x509v3-")).collect();
    if !wanted.is_empty() {
        let mut v = Vec::new();
        for w in wanted {
            let a: russh::keys::Algorithm = w.parse().map_err(|_| format!("Okänd värdnyckelalgoritm: {w}"))?;
            v.push(a);
        }
        preferred.key = std::borrow::Cow::Owned(v);
    }
    Ok(())
}

/// Ansluter (eventuellt genom en kedja av hopp-värdar) och autentiserar. `hooks` är sessionens
/// (dialoger och spårning gäller även hopp-värdarna).
pub(crate) async fn establish(p: &ConnectParams, hooks: &SessionHooks, events: &UnboundedSender<SessionEvent>, depth: usize) -> Result<Connection, String> {
    if depth > 8 {
        return Err("För många hopp-värdar i kedjan (max 8)".into());
    }
    let s = &p.settings;
    let port = s.effective_port().unwrap_or(22);
    let user = s.username.clone().filter(|u| !u.is_empty()).ok_or_else(|| format!("Användarnamn saknas för {}", s.host))?;
    let rejection = Arc::new(Mutex::new(None));
    let remote_forwards: RemoteForwards = Arc::new(Mutex::new(HashMap::new()));
    let reverse_filter = match s.ssh.reverse_forward_filter.as_deref().filter(|f| !f.trim().is_empty()) {
        Some(f) => Some(ForwardFilter::parse(f)?),
        None => None,
    };
    let handler = Handler {
        known_hosts: p.known_hosts.clone(),
        host: s.host.clone(),
        port,
        rejection: rejection.clone(),
        events: events.clone(),
        remote_forwards: remote_forwards.clone(),
        x11: if s.ssh.x11_forwarding { x11_target(s.ssh.x11_display.as_deref()) } else { None },
        agent_forwarding: s.ssh.agent_forwarding,
        hooks: hooks.clone(),
        primary: depth == 0,
        reverse_filter,
        host_ca: s.ssh.host_ca_file.as_deref().map(str::trim).filter(|f| !f.is_empty()).map(PathBuf::from).or_else(|| hooks.host_ca.clone()),
    };
    let x509_hosts = s.ssh.x509 || handler.host_ca.is_some();
    let trace = |m: String| hooks.trace(events, if depth == 0 { m } else { format!("{}: {m}", s.host) });
    // Kerberos-nyckelutbyte (RFC 4462 2): GSS-kontexten och första token tas fram före anslutningen.
    let keyex_done = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let mut keyex_provider = "";
    let gss_kex = if s.ssh.gssapi && (s.ssh.gssapi_keyex || s.ssh.kex.iter().any(|k| k.starts_with("gss-"))) {
        let target = crate::gss::service_principal(s.ssh.gssapi_spn.as_deref(), &s.host, port);
        let (ssh, password, t) = (s.ssh.clone(), p.password.clone(), target.clone());
        match tokio::task::spawn_blocking(move || gssapi_context(&ssh, &t, password.as_deref())).await.map_err(|e| e.to_string())? {
            Ok((ctx, first, notes)) => {
                for n in notes {
                    trace(n);
                }
                keyex_provider = ctx.provider();
                trace(format!("GSSAPI-nyckelutbyte erbjuds (SPN {target}, {keyex_provider})"));
                Some(russh::GssKex::new(KexGss { ctx, first: Some(first), done: keyex_done.clone() }))
            }
            Err(e) => {
                trace(format!("GSSAPI-nyckelutbyte: {e}"));
                None
            }
        }
    } else {
        None
    };
    let cfg = config(&s.ssh, x509_hosts, gss_kex.clone())?;

    let mut jumps = Vec::new();
    let connect = async {
        match &p.jump {
            Some(jump) => {
                let _ = events.send(SessionEvent::Status(format!("Ansluter via hopp-värd {}…", jump.settings.host)));
                trace(format!("Ansluter via hopp-värden {}", jump.settings.host));
                let via = Box::pin(establish(jump, hooks, events, depth + 1)).await?;
                let channel = via
                    .handle
                    .channel_open_direct_tcpip(s.host.clone(), u32::from(port), "127.0.0.1", 0)
                    .await
                    .map_err(|e| format!("Hopp-värden {} nådde inte {}:{port}: {e}", jump.settings.host, s.host))?;
                jumps.push(via.handle.clone());
                jumps.extend(via._jumps);
                if depth == 0 {
                    let stream = Counting { inner: channel.into_stream(), stats: hooks.stats.clone() };
                    client::connect_stream(cfg.clone(), stream, handler).await.map_err(|e| e.to_string())
                } else {
                    client::connect_stream(cfg.clone(), channel.into_stream(), handler).await.map_err(|e| e.to_string())
                }
            }
            None => {
                let via = s.proxy.as_ref().filter(|p| !p.host.trim().is_empty()).map(|p| format!(" via proxy {}:{}", p.host, p.port)).unwrap_or_default();
                let _ = events.send(SessionEvent::Status(format!("Ansluter till {}:{port}{via}…", s.host)));
                trace(format!("Ansluter till {}:{port}{via}", s.host));
                let stream = crate::proxy::connect(&s.host, port, s.proxy.as_ref(), crate::proxy::proxy_password(s.proxy.as_ref()).as_deref()).await?;
                let peer = stream.peer_addr().map(|a| a.to_string()).unwrap_or_default();
                trace(format!("TCP-anslutning öppnad ({peer})"));
                if depth == 0 {
                    hooks.stats.update(|i| {
                        i.protocol = "SSH2".into();
                        i.remote_address = format!("{}:{port}", s.host);
                    });
                    client::connect_stream(cfg.clone(), Counting { inner: stream, stats: hooks.stats.clone() }, handler).await.map_err(|e| e.to_string())
                } else {
                    client::connect_stream(cfg.clone(), stream, handler).await.map_err(|e| e.to_string())
                }
            }
        }
    };
    if depth == 0 {
        hooks.stats.update(|i| {
            i.protocol = "SSH2".into();
            i.remote_address = format!("{}:{port}", s.host);
        });
    }
    // Tidsgränsen står still medan värdnyckeldialogen väntar på användaren.
    let mut session = match hooks.deadline(20, connect).await {
        None => return Err(format!("Tidsgräns vid anslutning till {}:{port}", s.host)),
        Some(Err(e)) => {
            return Err(rejection.lock().unwrap().take().unwrap_or_else(|| {
                if e.starts_with("Hopp-värden") || e.starts_with("För många") || e.contains("roxy") || e.starts_with("Anslutningen misslyckades") || e.starts_with("Tidsgräns") { e } else { format!("Anslutningen misslyckades: {e}") }
            }));
        }
        Some(Ok(session)) => session,
    };

    // Autentisering: GSSAPI/Kerberos först om påslaget, sedan nyckel om angiven, agenten, lösenord och
    // keyboard-interactive.
    let mut authenticated = false;
    let mut method = "";
    let mut gss_method = String::new();
    // gssapi-keyex (RFC 4462 4) när nyckelutbytet gjordes med GSS.
    if let Some(kex) = gss_kex.as_ref().filter(|_| keyex_done.load(std::sync::atomic::Ordering::SeqCst)) {
        trace("Nyckelutbytet gjordes med GSSAPI; autentisering: gssapi-keyex".into());
        let res = session.authenticate_gssapi_keyex(&user, kex.clone()).await.map_err(|e| e.to_string())?;
        if res.success() {
            authenticated = true;
            gss_method = format!("gssapi-keyex ({keyex_provider})");
            let _ = events.send(SessionEvent::Status(format!("Autentiserad med GSSAPI-nyckelutbyte ({keyex_provider})")));
        } else {
            trace("gssapi-keyex godtogs inte".into());
        }
    }
    if s.ssh.gssapi && !authenticated {
        match gssapi_login(&mut session, &user, p, port, &trace).await {
            Ok(Some(provider)) => {
                authenticated = true;
                gss_method = format!("gssapi-with-mic ({provider})");
                let _ = events.send(SessionEvent::Status(if depth == 0 { format!("Autentiserad med GSSAPI/Kerberos ({provider})") } else { format!("Hopp-värd {} autentiserad med GSSAPI", s.host) }));
            }
            Ok(None) => trace("GSSAPI-inloggningen godtogs inte av servern".into()),
            Err(e) => {
                trace(format!("GSSAPI: {e}"));
                let _ = events.send(SessionEvent::Status(format!("GSSAPI misslyckades: {e}")));
            }
        }
    }
    if !authenticated && let Some(path) = s.identity_file.as_deref().filter(|p| !p.is_empty()) {
        let key = load_secret_key(path, p.passphrase.as_deref().or(p.password.as_deref())).map_err(|e| format!("Kunde inte läsa nyckeln {path}: {e}"))?;
        let hash = session.best_supported_rsa_hash().await.map_err(|e| e.to_string())?.flatten();
        trace(format!("Autentisering: publickey ({path})"));
        let res = session
            .authenticate_publickey(&user, PrivateKeyWithHashAlg::new(Arc::new(key), hash))
            .await
            .map_err(|e| e.to_string())?;
        authenticated = res.success();
        if authenticated {
            method = "publickey";
            let _ = events.send(SessionEvent::Status(if depth == 0 { "Autentiserad med nyckel".into() } else { format!("Hopp-värd {} autentiserad med nyckel", s.host) }));
        } else {
            trace("Nyckeln godtogs inte".into());
        }
    }
    // Nycklar på ett smartkort/token/HSM via PKCS #11 (leverantörens DLL). PIN:en är
    // lösenfrasen om den angetts, annars frågas den i dialogen. `key_selector` väljer en enda nyckel.
    let selector = s.ssh.key_selector.as_deref().map(str::trim).filter(|k| !k.is_empty());
    if !authenticated && let Some(provider) = s.ssh.pkcs11_provider.as_deref().map(str::trim).filter(|p| !p.is_empty()) {
        let pin = match p.passphrase.clone() {
            Some(pin) => Some(pin),
            None => {
                let label = crate::pkcs11::token_label(provider)?;
                let prompt = Prompt::KeyboardInteractive { host: s.host.clone(), user: user.clone(), name: "PKCS #11".into(), instructions: format!("PIN för token {label}"), prompts: vec![("PIN:".into(), false)] };
                match hooks.ask(prompt).await {
                    Some(PromptAnswer::Responses(r)) => r.into_iter().next(),
                    Some(_) => return Err("Inloggningen avbröts".into()),
                    None => None,
                }
            }
        };
        if let Some(pin) = pin {
            let token = crate::pkcs11::Token::open(provider, &pin, selector)?;
            trace(format!("PKCS #11: token {} med {} nyckel/nycklar", token.label, token.keys.len()));
            let keys: Vec<_> = token.keys.iter().map(|k| (k.public.clone(), k.label.clone(), k.certificate.clone())).collect();
            if let Some(label) = try_raw_keys(&mut session, &user, keys, crate::pkcs11::TokenSigner::new(token), s.ssh.x509, &trace).await? {
                authenticated = true;
                method = if label.contains("[x509v3") { "x509v3 (PKCS #11)" } else { "publickey (PKCS #11)" };
                let _ = events.send(SessionEvent::Status(format!("Autentiserad med nyckeln {label} på token")));
            }
        }
    }
    // Certifikat i Windows personliga arkiv (personliga CAPI-arkivet).
    if !authenticated && s.ssh.capi_store {
        let store = crate::capi::CapiStore::open(selector)?;
        trace(format!("CAPI: {} certifikat med privat nyckel i CurrentUser\\My", store.keys.len()));
        let keys: Vec<_> = store.keys.iter().map(|k| (k.public.clone(), format!("{} ({})", k.subject, k.thumbprint), Some(k.certificate.clone()))).collect();
        if let Some(label) = try_raw_keys(&mut session, &user, keys, crate::pkcs11::TokenSigner::new(store), s.ssh.x509, &trace).await? {
            authenticated = true;
            method = if label.contains("[x509v3") { "x509v3 (CAPI)" } else { "publickey (CAPI)" };
            let _ = events.send(SessionEvent::Status(format!("Autentiserad med certifikatet {label}")));
        }
    }
    // Nycklar i SSH-agenten (Pageant/OpenSSH-agenten).
    if !authenticated && s.ssh.agent_auth {
        match agent_client().await {
            Ok(mut agent) => {
                let ids = agent.request_identities().await.map_err(|e| format!("SSH-agenten: {e}"))?;
                let _ = events.send(SessionEvent::Status(format!("SSH-agenten har {} nyckel/nycklar", ids.len())));
                let hash = session.best_supported_rsa_hash().await.map_err(|e| e.to_string())?.flatten();
                for id in ids {
                    let key = id.public_key().into_owned();
                    trace(format!("Autentisering: publickey från agenten ({})", id.comment()));
                    let res = session.authenticate_publickey_with(&user, key, hash, &mut agent).await.map_err(|e| format!("SSH-agenten: {e}"))?;
                    if !res.success() {
                        let _ = events.send(SessionEvent::Status(format!("SSH-agentens nyckel {} godtogs inte", id.comment())));
                    }
                    if res.success() {
                        authenticated = true;
                        method = "publickey (agent)";
                        let _ = events.send(SessionEvent::Status(if depth == 0 { "Autentiserad med nyckel i SSH-agenten".into() } else { format!("Hopp-värd {} autentiserad med SSH-agenten", s.host) }));
                        break;
                    }
                }
            }
            Err(e) => {
                let _ = events.send(SessionEvent::Status(e));
            }
        }
    }
    if !authenticated && let Some(password) = p.password.as_deref() {
        trace("Autentisering: password".into());
        let res = session.authenticate_password(&user, password).await.map_err(|e| e.to_string())?;
        authenticated = res.success();
        if authenticated {
            method = "password";
        } else {
            trace("Lösenordet godtogs inte (eller metoden är avstängd)".into());
        }
    }
    // Keyboard-interactive: med lösenordet för lösenordsfrågor och en dialog för övriga (OTP m.m.).
    // Utan dialog provas metoden bara när ett lösenord finns (som tidigare).
    if !authenticated && (p.password.is_some() || hooks.prompter.is_some()) {
        trace("Autentisering: keyboard-interactive".into());
        authenticated = keyboard_interactive(&mut session, hooks, events, &s.host, &user, p.password.as_deref(), depth).await?;
        if authenticated {
            method = "keyboard-interactive";
        }
    }
    if !authenticated {
        let _ = session.disconnect(russh::Disconnect::ByApplication, "", "").await;
        return Err(if depth == 0 { "Autentiseringen misslyckades".into() } else { format!("Autentiseringen mot hopp-värden {} misslyckades", s.host) });
    }
    if !gss_method.is_empty() {
        method = &gss_method;
    }
    trace(format!("Autentiserad ({method})"));
    if depth == 0 {
        hooks.stats.update(|i| {
            i.auth_method = Some(method.to_string());
            i.connected_at = Some(std::time::SystemTime::now());
        });
    }
    Ok(Connection { handle: Arc::new(session), remote_forwards, _jumps: jumps })
}

pub(crate) async fn run(params: ConnectParams, mut io: SessionIo) -> Result<(), String> {
    let s = &params.settings;
    let hooks = params.hooks.clone();
    let conn = establish(&params, &hooks, &io.events, 0).await?;
    io.status("Autentiserad");
    let session = conn.handle.clone();

    let bind = s.ssh.forward_bind_address.clone().filter(|b| !b.trim().is_empty()).unwrap_or_else(|| "127.0.0.1".into());
    let filter = match s.ssh.forward_filter.as_deref().filter(|f| !f.trim().is_empty()) {
        Some(f) => Some(Arc::new(ForwardFilter::parse(f)?)),
        None => None,
    };
    for forward in &s.port_forwards {
        match forward {
            PortForward::Local { bind_port, host, port } => {
                let bound = spawn_local_forward(session.clone(), &bind, *bind_port, host.clone(), *port, io.events.clone(), filter.clone(), hooks.clone()).await?;
                launch_forward_application(s, *bind_port, bound, &io);
            }
            PortForward::Dynamic { bind_port } => {
                let bound = spawn_dynamic_forward(session.clone(), &bind, *bind_port, io.events.clone(), filter.clone(), hooks.clone()).await?;
                launch_forward_application(s, *bind_port, bound, &io);
            }
            PortForward::Remote { bind_port, host, port } => {
                hooks.trace(&io.events, format!("tcpip-forward 127.0.0.1:{bind_port}"));
                let assigned = session
                    .tcpip_forward("127.0.0.1", u32::from(*bind_port))
                    .await
                    .map_err(|e| format!("Servern nekade fjärr-forward på port {bind_port}: {e}"))?;
                let remote = if assigned == 0 { u32::from(*bind_port) } else { assigned };
                conn.remote_forwards.lock().unwrap().insert(remote, (host.clone(), *port));
                io.status(format!("Fjärr-forward server:{remote} → {host}:{port}"));
            }
        }
    }

    // "Do not request a shell": bara portforward; sessionen hålls öppen tills den stängs.
    if s.ssh.no_shell {
        io.status("Ansluten utan skal (bara portforward)");
        let _ = io.events.send(SessionEvent::Connected);
        loop {
            match io.commands.recv().await {
                Some(SessionCommand::Close) | None => {
                    let _ = session.disconnect(russh::Disconnect::ByApplication, "", "").await;
                    return Ok(());
                }
                Some(_) => {}
            }
        }
    }

    let mut channel = session.channel_open_session().await.map_err(|e| e.to_string())?;
    hooks.trace(&io.events, "Kanal: session öppnad");
    if s.ssh.agent_forwarding
        && let Err(e) = channel.agent_forward(false).await
    {
        io.status(format!("Agentvidarebefordran nekades: {e}"));
    }
    if s.ssh.x11_forwarding {
        // Falsk kaka som OpenSSH; den lokala X-servern förutsätts ta emot anslutningen
        // (t.ex. VcXsrv med -ac).
        let cookie: String = (0..16).map(|i| format!("{:02x}", rand_byte(i))).collect();
        if let Err(e) = channel.request_x11(false, false, "MIT-MAGIC-COOKIE-1", cookie, 0).await {
            io.status(format!("X11-vidarebefordran nekades: {e}"));
        }
    }
    // Pseudoterminal som PuTTY: alltid, utom när PuTTY-sessionen säger "ingen" och `-t` saknas.
    if !s.ssh.no_pty {
        hooks.trace(&io.events, format!("Kanal: pty-req {} {}x{}", s.terminal.emulation, params.cols, params.rows));
        channel
            .request_pty(false, &s.terminal.emulation, u32::from(params.cols), u32::from(params.rows), 0, 0, &[])
            .await
            .map_err(|e| e.to_string())?;
    }
    // Ett fjärrkommando (anslutningens `RemoteCommand` = PuTTY `-m`, OpenSSH-kommando) körs i stället för skalet.
    match s.ssh.remote_command.as_deref().and_then(remotish_core::rocket_native::remote_command_text) {
        Some(cmd) => {
            io.status(format!("Kör fjärrkommando: {}", cmd.lines().next().unwrap_or_default()));
            hooks.trace(&io.events, "Kanal: exec");
            channel.exec(false, cmd.into_bytes()).await.map_err(|e| e.to_string())?;
        }
        None => {
            hooks.trace(&io.events, "Kanal: shell");
            channel.request_shell(false).await.map_err(|e| e.to_string())?
        }
    }
    let _ = io.events.send(SessionEvent::Connected);

    loop {
        tokio::select! {
            cmd = io.commands.recv() => match cmd {
                Some(SessionCommand::Input(bytes)) => {
                    channel.data_bytes(bytes).await.map_err(|e| e.to_string())?;
                }
                Some(SessionCommand::Resize { cols, rows }) => {
                    hooks.trace(&io.events, format!("Kanal: window-change {cols}x{rows}"));
                    let _ = channel.window_change(u32::from(cols), u32::from(rows), 0, 0).await;
                }
                // SSH_BREAK/MENU_SEND_BREAK: kanalbegäran "break" (RFC 4335, 500 ms) via den
                // vendrade russh (vendor/russh/REMOTISH-PATCH.md). Telnet-kommandon finns inte i SSH.
                Some(SessionCommand::Special(crate::SpecialCommand::Break)) => {
                    hooks.trace(&io.events, "Kanal: break 500 ms");
                    channel.send_break(500).await.map_err(|e| e.to_string())?;
                }
                Some(SessionCommand::Special(crate::SpecialCommand::Telnet(_))) => {}
                Some(SessionCommand::Close) | None => {
                    let _ = channel.eof().await;
                    let _ = session.disconnect(russh::Disconnect::ByApplication, "", "").await;
                    return Ok(());
                }
            },
            msg = channel.wait() => match msg {
                Some(ChannelMsg::Data { data }) => io.data(&data),
                Some(ChannelMsg::ExtendedData { data, .. }) => io.data(&data),
                Some(ChannelMsg::ExitStatus { exit_status }) => {
                    hooks.trace(&io.events, format!("Kanal: exit-status {exit_status}"));
                    io.status(format!("Fjärrskalet avslutades ({exit_status})"))
                }
                Some(ChannelMsg::Eof | ChannelMsg::Close) | None => {
                    hooks.trace(&io.events, "Kanal: stängd av servern");
                    let _ = session.disconnect(russh::Disconnect::ByApplication, "", "").await;
                    return Ok(());
                }
                Some(_) => {}
            },
        }
    }
}

/// Provar nycklarna (token eller certifikatarkiv) en i taget: med `x509` först certifikatet (RFC 6187
/// eller `x509v3-sign-rsa`), sedan som rå SSH2-nyckel. Returnerar namnet på den som godtogs.
async fn try_raw_keys<T: crate::pkcs11::RawSigner + Send>(
    session: &mut client::Handle<Handler>,
    user: &str,
    keys: Vec<(russh::keys::PublicKey, String, Option<Vec<u8>>)>,
    signer: crate::pkcs11::TokenSigner<T>,
    x509: bool,
    trace: &impl Fn(String),
) -> Result<Option<String>, String> {
    let mut signer = signer;
    let hash = session.best_supported_rsa_hash().await.map_err(|e| e.to_string())?.flatten();
    for (key, label, cert) in keys {
        if x509 && let Some(cert) = cert {
            for alg in crate::x509::algorithms(&key) {
                trace(format!("Autentisering: publickey {} ({label})", alg.name));
                signer.signature = Some(alg.signature.to_string());
                let blob = crate::x509::blob(&alg, std::slice::from_ref(&cert));
                let res = session.authenticate_raw_publickey_with(user, alg.name.to_string(), blob, key.clone(), alg.hash, &mut signer).await.map_err(|e| e.to_string())?;
                signer.signature = None;
                if res.success() {
                    return Ok(Some(format!("{label} [{}]", alg.name)));
                }
            }
        }
        trace(format!("Autentisering: publickey {} ({label})", key.algorithm()));
        let res = session.authenticate_publickey_with(user, key, hash, &mut signer).await.map_err(|e| e.to_string())?;
        if res.success() {
            return Ok(Some(label));
        }
    }
    Ok(None)
}

/// GSSAPI-kontexten för russh:s `gssapi-with-mic`: första token är redan framtagen (så att ett fel i
/// Kerberos, t.ex. ingen KDC, upptäcks innan servern tillfrågas), sedan stegas kontexten med serverns
/// tokens och MIC:en räknas över russh:s inloggningsdata (RFC 4462 3.5).
struct GssAuth {
    ctx: Box<dyn crate::gss::SecurityContext>,
    first: Option<Vec<u8>>,
    /// Serverns GSSAPI-felmeddelande (SSH_MSG_USERAUTH_GSSAPI_ERROR), för spårningen.
    server_error: Option<String>,
}

#[derive(Debug)]
struct GssFailure(String);

impl From<russh::SendError> for GssFailure {
    fn from(_: russh::SendError) -> Self {
        GssFailure("anslutningen stängdes under GSSAPI-inloggningen".into())
    }
}

impl russh::GssapiAuthenticator for GssAuth {
    type Error = GssFailure;

    async fn gssapi_step(&mut self, selected: Option<Vec<u8>>, input: Option<Vec<u8>>, mic_data: Vec<u8>) -> Result<russh::GssapiStep, GssFailure> {
        use crate::gss::Step;
        use russh::GssapiStep as G;
        if let Some(oid) = selected {
            if oid != crate::gss::KRB5_OID {
                return Err(GssFailure("servern valde en annan GSSAPI-mekanism än Kerberos".into()));
            }
            if let Some(token) = self.first.take() {
                return Ok(G::Continue { token });
            }
        }
        let input = input.ok_or_else(|| GssFailure("servern skickade ingen token".into()))?;
        match self.ctx.step(Some(&input)).map_err(GssFailure)? {
            Step::Continue(token) => Ok(G::Continue { token }),
            Step::Done(token) => {
                let mic = self.ctx.mic(&mic_data).map_err(GssFailure)?;
                Ok(G::Complete { token, mic: Some(mic) })
            }
        }
    }

    async fn gssapi_error(&mut self, error: russh::GssapiError) {
        self.server_error = Some(match error {
            russh::GssapiError::Status { major_status, minor_status, message } => format!("{message} (major {major_status:#x}, minor {minor_status:#x})"),
            russh::GssapiError::ErrorToken(t) => format!("feltoken ({} byte)", t.len()),
        });
    }
}

/// GSS-kontexten för russh:s GSS-nyckelutbyte; `done` sätts när serverns MIC över utbytets hash
/// godkänts, så att `gssapi-keyex` kan provas.
struct KexGss {
    ctx: Box<dyn crate::gss::SecurityContext>,
    first: Option<Vec<u8>>,
    done: Arc<std::sync::atomic::AtomicBool>,
}

impl russh::GssKexContext for KexGss {
    fn init(&mut self) -> Result<Vec<u8>, String> {
        self.first.take().ok_or_else(|| "GSS-kontexten är redan använd".to_string())
    }

    fn step(&mut self, token: &[u8]) -> Result<(Option<Vec<u8>>, bool), String> {
        Ok(match self.ctx.step(Some(token))? {
            crate::gss::Step::Continue(t) => (Some(t), false),
            crate::gss::Step::Done(t) => (t, true),
        })
    }

    fn verify_mic(&mut self, data: &[u8], mic: &[u8]) -> Result<(), String> {
        self.ctx.verify_mic(data, mic)?;
        self.done.store(true, std::sync::atomic::Ordering::SeqCst);
        Ok(())
    }

    fn get_mic(&mut self, data: &[u8]) -> Result<Vec<u8>, String> {
        self.ctx.mic(data)
    }
}

/// Skapar GSSAPI-kontexten och tar fram första token. Metoden: `sspi` = Windows SSPI
/// ("MS Kerberos"), `builtin` = den inbyggda Kerberos-klienten med KDC-adress, `auto` (standard) =
/// SSPI och, om det misslyckas och en KDC angetts, den inbyggda klienten.
type GssStart = (Box<dyn crate::gss::SecurityContext>, Vec<u8>, Vec<String>);

fn gssapi_context(ssh: &remotish_core::settings::SshSettings, target: &str, password: Option<&str>) -> Result<GssStart, String> {
    use crate::gss::{SecurityContext, Step};
    let method = ssh.gssapi_method.as_deref().map(str::trim).filter(|m| !m.is_empty()).unwrap_or("auto").to_ascii_lowercase();
    let principal = ssh.gssapi_principal.as_deref().map(str::trim).filter(|p| !p.is_empty());
    let kdc = ssh.gssapi_kdc.as_deref().map(str::trim).filter(|k| !k.is_empty());
    let delegate = matches!(ssh.gssapi_delegation.as_deref(), Some("full" | "limited"));
    let mut notes = Vec::new();
    let first = |ctx: &mut dyn SecurityContext| match ctx.step(None)? {
        Step::Continue(t) => Ok::<_, String>(t),
        Step::Done(t) => t.ok_or_else(|| "Kerberos gav ingen token".to_string()),
    };
    if method != "builtin" {
        #[cfg(windows)]
        {
            let creds = match (principal, password) {
                (Some(p), Some(pw)) => Some(crate::gss::Credentials::parse(p, pw)),
                _ => None,
            };
            let attempt = crate::gss::windows::SspiContext::kerberos(target, creds.as_ref(), delegate).and_then(|mut c| {
                let t = first(&mut c)?;
                Ok((c, t))
            });
            match attempt {
                Ok((c, t)) => return Ok((Box::new(c), t, notes)),
                Err(e) if method == "auto" && kdc.is_some() => notes.push(format!("Windows SSPI: {e}; provar den inbyggda Kerberos-klienten")),
                Err(e) => return Err(e),
            }
        }
        #[cfg(not(windows))]
        if method == "sspi" || kdc.is_none() {
            return Err("Windows SSPI finns bara på Windows; ange en KDC för den inbyggda Kerberos-klienten".into());
        }
    }
    let kdc = kdc.ok_or("Den inbyggda Kerberos-klienten kräver en KDC-adress")?;
    let principal = principal.ok_or("Den inbyggda Kerberos-klienten kräver en Kerberos-principal (användare@REALM)")?;
    let password = password.ok_or("Den inbyggda Kerberos-klienten kräver sessionens lösenord")?;
    let mut c = crate::gss::BuiltinKerberos::new(kdc, principal, password, target, delegate)?;
    let t = first(&mut c)?;
    Ok((Box::new(c), t, notes))
}

/// `gssapi-with-mic` med Kerberos-mekanismen. Returnerar leverantören om servern godtog inloggningen.
async fn gssapi_login(session: &mut client::Handle<Handler>, user: &str, p: &ConnectParams, port: u16, trace: &impl Fn(String)) -> Result<Option<&'static str>, String> {
    let s = &p.settings;
    let target = crate::gss::service_principal(s.ssh.gssapi_spn.as_deref(), &s.host, port);
    trace(format!("Autentisering: gssapi-with-mic (Kerberos, SPN {target})"));
    let ssh = s.ssh.clone();
    let password = p.password.clone();
    let t = target.clone();
    // Kerberos-utbytet med KDC:n (AS/TGS) blockerar; görs utanför den asynkrona körningen.
    let (ctx, first, notes) = tokio::task::spawn_blocking(move || gssapi_context(&ssh, &t, password.as_deref())).await.map_err(|e| e.to_string())??;
    for n in notes {
        trace(n);
    }
    let provider = ctx.provider();
    trace(format!("GSSAPI: biljett för {target} från {provider}"));
    let mut auth = GssAuth { ctx, first: Some(first), server_error: None };
    let res = session.authenticate_gssapi_with_mic(user, vec![crate::gss::KRB5_OID.to_vec()], &mut auth).await.map_err(|e| e.0)?;
    if let Some(e) = auth.server_error {
        trace(format!("GSSAPI-fel från servern: {e}"));
    }
    Ok(res.success().then_some(provider))
}

/// Slumpbyte för X11-kakan (RandomState är slumpad per process).
fn rand_byte(i: u64) -> u8 {
    use std::hash::{BuildHasher, Hasher};
    let mut h = std::collections::hash_map::RandomState::new().build_hasher();
    h.write_u64(i);
    h.write_u128(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0));
    h.finish() as u8
}

/// Är frågan en lösenordsfråga som det sparade lösenordet kan besvara (sessionens lösenord
/// används som svar på "Password:" i keyboard-interactive)?
pub fn is_password_prompt(prompt: &str, echo: bool) -> bool {
    let p = prompt.to_lowercase();
    !echo && (p.contains("password") || p.contains("lösenord")) && !p.contains("one-time") && !p.contains("otp") && !p.contains("new password")
}

/// Svaren på en keyboard-interactive-fråga: lösenordsfrågor besvaras med lösenordet (en gång per
/// omgång, så att ett fel lösenord inte skickas om och om igen); `None` = användaren måste svara.
pub fn automatic_answers(prompts: &[(String, bool)], password: Option<&str>, password_used: bool) -> Option<Vec<String>> {
    if prompts.is_empty() {
        return Some(Vec::new());
    }
    let pw = password.filter(|_| !password_used)?;
    prompts.iter().all(|(p, e)| is_password_prompt(p, *e)).then(|| prompts.iter().map(|_| pw.to_string()).collect())
}

async fn keyboard_interactive(
    session: &mut client::Handle<Handler>,
    hooks: &SessionHooks,
    events: &UnboundedSender<SessionEvent>,
    host: &str,
    user: &str,
    password: Option<&str>,
    depth: usize,
) -> Result<bool, String> {
    use russh::client::KeyboardInteractiveAuthResponse as R;
    let mut response = session
        .authenticate_keyboard_interactive_start(user, None::<String>)
        .await
        .map_err(|e| e.to_string())?;
    let mut password_used = false;
    for _ in 0..10 {
        match response {
            R::Success => return Ok(true),
            R::Failure { .. } => return Ok(false),
            R::InfoRequest { name, instructions, prompts } => {
                let prompts: Vec<(String, bool)> = prompts.into_iter().map(|p| (p.prompt, p.echo)).collect();
                let texts: Vec<&str> = prompts.iter().map(|(p, _)| p.trim()).collect();
                hooks.trace(events, format!("{}Keyboard-interactive: {} fråga/frågor {texts:?}", if depth == 0 { String::new() } else { format!("{host}: ") }, prompts.len()));
                let answers = if hooks.prompter.is_none() {
                    // Utan dialog: lösenordet på alla frågor (tidigare beteende).
                    prompts.iter().map(|_| password.unwrap_or_default().to_string()).collect()
                } else if let Some(a) = automatic_answers(&prompts, password, password_used) {
                    password_used |= !prompts.is_empty();
                    a
                } else {
                    let prompt = Prompt::KeyboardInteractive { host: host.to_string(), user: user.to_string(), name, instructions, prompts: prompts.clone() };
                    match hooks.ask(prompt).await {
                        Some(PromptAnswer::Responses(r)) if r.len() == prompts.len() => r,
                        _ => {
                            let _ = session.disconnect(russh::Disconnect::ByApplication, "", "").await;
                            return Err("Inloggningen avbröts".into());
                        }
                    }
                };
                response = session.authenticate_keyboard_interactive_respond(answers).await.map_err(|e| e.to_string())?;
            }
        }
    }
    Ok(false)
}

// ---------- portforward-filter ----------

/// En post i portforward-filtret: `allow|deny,adress[/mask],port`.
#[derive(Debug, Clone, PartialEq)]
struct FilterRule {
    allow: bool,
    net: IpAddr,
    prefix: u8,
    /// 0 = alla portar.
    port: u16,
}

/// Portforward-filtret: posterna prövas i ordning, första träffen gäller och en adress
/// som ingen post träffar nekas ("An empty list will deny all port-forwarding connections").
#[derive(Debug, Clone, PartialEq)]
pub struct ForwardFilter {
    rules: Vec<FilterRule>,
}

fn prefix_of_mask(mask: IpAddr) -> Option<u8> {
    let bits: u128 = match mask {
        IpAddr::V4(m) => u128::from(u32::from(m)) << 96,
        IpAddr::V6(m) => u128::from(m),
    };
    let ones = bits.leading_ones();
    (bits.checked_shl(ones).unwrap_or(0) == 0).then_some(ones as u8)
}

fn in_net(addr: IpAddr, net: IpAddr, prefix: u8) -> bool {
    // IPv4-mappade IPv6-adresser (::ffff:a.b.c.d) jämförs som IPv4.
    let canon = |a: IpAddr| match a {
        IpAddr::V6(v6) => v6.to_ipv4_mapped().map(IpAddr::V4).unwrap_or(a),
        a => a,
    };
    match (canon(addr), net) {
        (IpAddr::V4(a), IpAddr::V4(n)) => {
            let p = prefix.min(32);
            let mask = if p == 0 { 0 } else { u32::MAX << (32 - p) };
            u32::from(a) & mask == u32::from(n) & mask
        }
        (IpAddr::V6(a), IpAddr::V6(n)) => {
            let p = prefix.min(128);
            let mask = if p == 0 { 0 } else { u128::MAX << (128 - p) };
            u128::from(a) & mask == u128::from(n) & mask
        }
        (IpAddr::V4(a), IpAddr::V6(n)) => {
            // ::ffff:a.b.c.d/128-poster i filtret.
            let mapped = u128::from(a.to_ipv6_mapped());
            let p = prefix.min(128);
            let mask = if p == 0 { 0 } else { u128::MAX << (128 - p) };
            mapped & mask == u128::from(n) & mask
        }
        (IpAddr::V6(_), IpAddr::V4(_)) => false,
    }
}

impl ForwardFilter {
    /// Tolkar filtersyntaxen, t.ex. `allow,127.0.0.1,0 deny,0.0.0.0/0.0.0.0,0`. Masken kan
    /// också anges som prefixlängd (`192.168.0.0/24`, `::/0`). Porten kan utelämnas (fjärrfiltret).
    pub fn parse(text: &str) -> Result<Self, String> {
        let mut rules = Vec::new();
        for entry in text.split_whitespace() {
            let bad = || format!("Ogiltig post i portforward-filtret: {entry} (exempel: allow,127.0.0.1,0 deny,0.0.0.0/0.0.0.0,0)");
            let mut parts = entry.split(',');
            let allow = match parts.next().map(str::to_ascii_lowercase).as_deref() {
                Some("allow") => true,
                Some("deny") => false,
                _ => return Err(bad()),
            };
            let host = parts.next().filter(|h| !h.is_empty()).ok_or_else(bad)?;
            let port: u16 = match parts.next() {
                Some(p) => p.trim().parse().map_err(|_| bad())?,
                None => 0,
            };
            let (addr, prefix) = match host.split_once('/') {
                Some((a, m)) => {
                    let net: IpAddr = a.parse().map_err(|_| bad())?;
                    let prefix = match m.parse::<u8>() {
                        Ok(n) => n,
                        Err(_) => prefix_of_mask(m.parse().map_err(|_| bad())?).ok_or_else(bad)?,
                    };
                    (net, prefix)
                }
                None => {
                    let a: IpAddr = host.parse().map_err(|_| bad())?;
                    (a, if a.is_ipv4() { 32 } else { 128 })
                }
            };
            rules.push(FilterRule { allow, net: addr, prefix, port });
        }
        Ok(Self { rules })
    }

    /// Släpps en anslutning från `addr` till den lokala porten `port` in?
    pub fn allows(&self, addr: IpAddr, port: u16) -> bool {
        self.rules.iter().find(|r| (r.port == 0 || r.port == port) && in_net(addr, r.net, r.prefix)).is_some_and(|r| r.allow)
    }

    pub fn allows_str(&self, addr: &str, port: u16) -> bool {
        addr.parse().is_ok_and(|a| self.allows(a, port))
    }
}

/// Startar programmet som hör till forwarden (lokal portforwards "Application")
/// när den lyssnar. `bound` är porten som faktiskt används (port 0 → vald av systemet).
fn launch_forward_application(s: &remotish_core::ConnectionSettings, bind_port: u16, bound: u16, io: &SessionIo) {
    let Some(app) = s.ssh.forward_applications.iter().find(|a| a.port == bind_port && !a.application.trim().is_empty()) else { return };
    let mut cmd = std::process::Command::new(app.application.trim());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        if let Some(args) = app.arguments.as_deref().filter(|a| !a.trim().is_empty()) {
            cmd.raw_arg(args.replace("%PORT%", &bound.to_string()));
        }
        // Helhetstesterna (REMOTISH_BACKGROUND_WINDOW=1) startar program utan konsolfönster.
        if std::env::var_os("REMOTISH_BACKGROUND_WINDOW").is_some_and(|v| v == "1") {
            cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        }
    }
    #[cfg(not(windows))]
    if let Some(args) = app.arguments.as_deref() {
        cmd.args(args.replace("%PORT%", &bound.to_string()).split_whitespace());
    }
    cmd.env("REMOTISH_FORWARD_PORT", bound.to_string());
    match cmd.spawn() {
        Ok(_) => io.status(format!("Startade {} för portforward {bound}", app.application)),
        Err(e) => io.status(format!("Kunde inte starta {}: {e}", app.application)),
    }
}

/// Lokal portforward: lyssnar på `bind`:`bind_port` och tunnlar varje anslutning till `host:port`
/// via SSH-servern (direct-tcpip). Returnerar porten som lyssnar.
#[allow(clippy::too_many_arguments)]
async fn spawn_local_forward(
    session: Arc<client::Handle<Handler>>,
    bind: &str,
    bind_port: u16,
    host: String,
    port: u16,
    events: UnboundedSender<SessionEvent>,
    filter: Option<Arc<ForwardFilter>>,
    hooks: SessionHooks,
) -> Result<u16, String> {
    let listener = tokio::net::TcpListener::bind((bind, bind_port))
        .await
        .map_err(|e| format!("Kunde inte lyssna på {bind}:{bind_port}: {e}"))?;
    let bound = listener.local_addr().map(|a| a.port()).unwrap_or(bind_port);
    let _ = events.send(SessionEvent::Status(format!("Portforward {bind}:{bound} → {host}:{port}")));
    tokio::spawn(async move {
        while let Ok((mut socket, peer)) = listener.accept().await {
            if let Some(f) = &filter
                && !f.allows(peer.ip(), bound)
            {
                hooks.trace(&events, format!("Portforward {bound}: {peer} nekades av filtret"));
                let _ = events.send(SessionEvent::Status(format!("Portforward {bound}: anslutning från {} nekades av filtret", peer.ip())));
                continue;
            }
            hooks.trace(&events, format!("direct-tcpip {host}:{port} från {peer}"));
            let session = session.clone();
            let host = host.clone();
            tokio::spawn(async move {
                let Ok(channel) = session
                    .channel_open_direct_tcpip(host, u32::from(port), peer.ip().to_string(), u32::from(peer.port()))
                    .await
                else {
                    return;
                };
                let mut stream = channel.into_stream();
                let _ = tokio::io::copy_bidirectional(&mut socket, &mut stream).await;
            });
        }
    });
    Ok(bound)
}

/// SOCKS-version som klienten använde (svaret skiljer sig).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SocksVersion {
    V4,
    V5,
}

/// Läser en SOCKS4/4a- eller SOCKS5-förfrågan (CONNECT) och returnerar version och mål
/// (den dynamiska portforwarden tar emot båda).
pub async fn socks_handshake<S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin>(s: &mut S) -> std::io::Result<(SocksVersion, String, u16)> {
    let bad = |m: &str| std::io::Error::new(std::io::ErrorKind::InvalidData, m.to_string());
    let mut ver = [0u8; 1];
    s.read_exact(&mut ver).await?;
    if ver[0] == 5 {
        let (h, p) = socks5_rest(s).await?;
        return Ok((SocksVersion::V5, h, p));
    }
    if ver[0] != 4 {
        return Err(bad("inte SOCKS4/5"));
    }
    let mut req = [0u8; 7];
    s.read_exact(&mut req).await?;
    let read_cstr = async |s: &mut S| -> std::io::Result<String> {
        let mut out = Vec::new();
        loop {
            let mut b = [0u8; 1];
            s.read_exact(&mut b).await?;
            if b[0] == 0 || out.len() > 255 {
                break;
            }
            out.push(b[0]);
        }
        Ok(String::from_utf8_lossy(&out).into_owned())
    };
    let _user = read_cstr(s).await?;
    if req[0] != 1 {
        s.write_all(&[0, 0x5B, 0, 0, 0, 0, 0, 0]).await?;
        return Err(bad("bara CONNECT stöds"));
    }
    let port = u16::from_be_bytes([req[1], req[2]]);
    let ip = [req[3], req[4], req[5], req[6]];
    // SOCKS4a: 0.0.0.x (x ≠ 0) betyder att värdnamnet följer.
    let host = if ip[0] == 0 && ip[1] == 0 && ip[2] == 0 && ip[3] != 0 { read_cstr(s).await? } else { std::net::Ipv4Addr::from(ip).to_string() };
    Ok((SocksVersion::V4, host, port))
}

/// Läser en SOCKS5-förfrågan (RFC 1928, utan autentisering, CONNECT) och returnerar målet.
pub async fn socks5_handshake<S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin>(s: &mut S) -> std::io::Result<(String, u16)> {
    let mut ver = [0u8; 1];
    s.read_exact(&mut ver).await?;
    if ver[0] != 5 {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "inte SOCKS5"));
    }
    socks5_rest(s).await
}

async fn socks5_rest<S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin>(s: &mut S) -> std::io::Result<(String, u16)> {
    let bad = |m: &str| std::io::Error::new(std::io::ErrorKind::InvalidData, m.to_string());
    let mut head = [5u8; 2];
    s.read_exact(&mut head[1..]).await?;
    let mut methods = vec![0u8; head[1] as usize];
    s.read_exact(&mut methods).await?;
    if !methods.contains(&0) {
        s.write_all(&[5, 0xFF]).await?;
        return Err(bad("klienten erbjuder ingen metod utan autentisering"));
    }
    s.write_all(&[5, 0]).await?;
    let mut req = [0u8; 4];
    s.read_exact(&mut req).await?;
    if req[1] != 1 {
        s.write_all(&[5, 7, 0, 1, 0, 0, 0, 0, 0, 0]).await?; // kommandot stöds inte
        return Err(bad("bara CONNECT stöds"));
    }
    let host = match req[3] {
        1 => {
            let mut a = [0u8; 4];
            s.read_exact(&mut a).await?;
            std::net::Ipv4Addr::from(a).to_string()
        }
        3 => {
            let mut len = [0u8; 1];
            s.read_exact(&mut len).await?;
            let mut name = vec![0u8; len[0] as usize];
            s.read_exact(&mut name).await?;
            String::from_utf8(name).map_err(|_| bad("ogiltigt värdnamn"))?
        }
        4 => {
            let mut a = [0u8; 16];
            s.read_exact(&mut a).await?;
            std::net::Ipv6Addr::from(a).to_string()
        }
        _ => return Err(bad("okänd adresstyp")),
    };
    let mut port = [0u8; 2];
    s.read_exact(&mut port).await?;
    Ok((host, u16::from_be_bytes(port)))
}

/// Dynamisk forward: en SOCKS5-proxy (även SOCKS4/4a) på `bind`:`bind_port` som öppnar varje
/// anslutning via SSH-servern. Returnerar porten som lyssnar.
async fn spawn_dynamic_forward(
    session: Arc<client::Handle<Handler>>,
    bind: &str,
    bind_port: u16,
    events: UnboundedSender<SessionEvent>,
    filter: Option<Arc<ForwardFilter>>,
    hooks: SessionHooks,
) -> Result<u16, String> {
    let listener = tokio::net::TcpListener::bind((bind, bind_port))
        .await
        .map_err(|e| format!("Kunde inte lyssna på {bind}:{bind_port}: {e}"))?;
    let bound = listener.local_addr().map(|a| a.port()).unwrap_or(bind_port);
    let _ = events.send(SessionEvent::Status(format!("SOCKS5-proxy (även SOCKS4) på {bind}:{bound}")));
    tokio::spawn(async move {
        while let Ok((mut socket, peer)) = listener.accept().await {
            if let Some(f) = &filter
                && !f.allows(peer.ip(), bound)
            {
                hooks.trace(&events, format!("SOCKS {bound}: {peer} nekades av filtret"));
                let _ = events.send(SessionEvent::Status(format!("SOCKS {bound}: anslutning från {} nekades av filtret", peer.ip())));
                continue;
            }
            let session = session.clone();
            let (events, hooks) = (events.clone(), hooks.clone());
            tokio::spawn(async move {
                let Ok((version, host, port)) = socks_handshake(&mut socket).await else { return };
                hooks.trace(&events, format!("SOCKS: direct-tcpip {host}:{port} från {peer}"));
                let (ok, refused): (&[u8], &[u8]) = match version {
                    SocksVersion::V5 => (&[5, 0, 0, 1, 0, 0, 0, 0, 0, 0], &[5, 5, 0, 1, 0, 0, 0, 0, 0, 0]),
                    SocksVersion::V4 => (&[0, 0x5A, 0, 0, 0, 0, 0, 0], &[0, 0x5B, 0, 0, 0, 0, 0, 0]),
                };
                match session
                    .channel_open_direct_tcpip(host, u32::from(port), peer.ip().to_string(), u32::from(peer.port()))
                    .await
                {
                    Ok(channel) => {
                        if socket.write_all(ok).await.is_err() {
                            return;
                        }
                        let mut stream = channel.into_stream();
                        let _ = tokio::io::copy_bidirectional(&mut socket, &mut stream).await;
                    }
                    Err(_) => {
                        let _ = socket.write_all(refused).await; // anslutning nekad
                    }
                }
            });
        }
    });
    Ok(bound)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn socks5_parses_domain_and_ipv4() {
        let (mut client, mut server) = tokio::io::duplex(256);
        let t = tokio::spawn(async move { socks5_handshake(&mut server).await });
        client.write_all(&[5, 1, 0]).await.unwrap();
        let mut reply = [0u8; 2];
        client.read_exact(&mut reply).await.unwrap();
        assert_eq!(reply, [5, 0]);
        client.write_all(&[5, 1, 0, 3, 4, b'h', b'o', b's', b't', 0, 80]).await.unwrap();
        assert_eq!(t.await.unwrap().unwrap(), ("host".to_string(), 80));

        let (mut client, mut server) = tokio::io::duplex(256);
        let t = tokio::spawn(async move { socks5_handshake(&mut server).await });
        client.write_all(&[5, 1, 0, 5, 1, 0, 1, 10, 0, 0, 7, 0x1F, 0x90]).await.unwrap();
        assert_eq!(t.await.unwrap().unwrap(), ("10.0.0.7".to_string(), 8080));
    }

    #[tokio::test]
    async fn socks4a_and_socks5_are_both_accepted() {
        let (mut client, mut server) = tokio::io::duplex(256);
        let t = tokio::spawn(async move { socks_handshake(&mut server).await });
        client.write_all(&[4, 1, 0, 80, 0, 0, 0, 1, b'u', 0, b'w', b'e', b'b', 0]).await.unwrap();
        assert_eq!(t.await.unwrap().unwrap(), (SocksVersion::V4, "web".to_string(), 80));
        let (mut client, mut server) = tokio::io::duplex(256);
        let t = tokio::spawn(async move { socks_handshake(&mut server).await });
        client.write_all(&[4, 1, 0x1F, 0x90, 10, 0, 0, 7, 0]).await.unwrap();
        assert_eq!(t.await.unwrap().unwrap(), (SocksVersion::V4, "10.0.0.7".to_string(), 8080));
        let (mut client, mut server) = tokio::io::duplex(256);
        let t = tokio::spawn(async move { socks_handshake(&mut server).await });
        client.write_all(&[5, 1, 0, 5, 1, 0, 3, 1, b'h', 0, 22]).await.unwrap();
        assert_eq!(t.await.unwrap().unwrap(), (SocksVersion::V5, "h".to_string(), 22));
    }

    #[test]
    fn x11_display_parsing() {
        assert_eq!(x11_target(None), Some(("localhost".into(), 6000)));
        assert_eq!(x11_target(Some("127.0.0.1:77")), Some(("127.0.0.1".into(), 6077)));
        assert_eq!(x11_target(Some(":1.0")), Some(("localhost".into(), 6001)));
        assert_eq!(x11_target(Some("nonsens")), None);
    }

    #[test]
    fn algorithm_lists() {
        let mut p = russh::Preferred::default();
        let ssh = remotish_core::settings::SshSettings { ciphers: vec!["aes256-ctr".into()], macs: vec!["hmac-sha2-256".into()], kex: vec!["curve25519-sha256".into()], host_key_algorithms: vec!["ssh-ed25519".into()], ..Default::default() };
        apply_algorithms(&mut p, &ssh).unwrap();
        assert_eq!(p.cipher.iter().map(|c| c.as_ref()).collect::<Vec<_>>(), vec!["aes256-ctr"]);
        assert_eq!(p.mac.iter().map(|c| c.as_ref()).collect::<Vec<_>>(), vec!["hmac-sha2-256"]);
        assert_eq!(p.kex.first().map(|k| k.as_ref()), Some("curve25519-sha256"));
        assert_eq!(p.key.len(), 1);
        let bad = remotish_core::settings::SshSettings { ciphers: vec!["rot13".into()], ..Default::default() };
        let e = apply_algorithms(&mut russh::Preferred::default(), &bad).unwrap_err();
        assert!(e.contains("Okänd chiffer: rot13") && e.contains("aes256-gcm@openssh.com"), "{e}");
    }

    #[tokio::test]
    async fn socks5_rejects_auth_only_clients() {
        let (mut client, mut server) = tokio::io::duplex(64);
        let t = tokio::spawn(async move { socks5_handshake(&mut server).await });
        client.write_all(&[5, 1, 2]).await.unwrap();
        let mut reply = [0u8; 2];
        client.read_exact(&mut reply).await.unwrap();
        assert_eq!(reply, [5, 0xFF]);
        assert!(t.await.unwrap().is_err());
    }

    /// Typiska filter: standardfiltret, nätmasker och prefixlängder.
    #[test]
    fn forward_filter_rules() {
        let ip = |s: &str| s.parse::<IpAddr>().unwrap();
        let default = ForwardFilter::parse("allow,127.0.0.1,0 deny,0.0.0.0/0.0.0.0,0").unwrap();
        assert!(default.allows(ip("127.0.0.1"), 8080));
        assert!(!default.allows(ip("192.168.1.5"), 8080));
        assert!(!default.allows(ip("127.0.0.2"), 8080));
        let f = ForwardFilter::parse("allow,129.24.32.16,0 allow,198.129.241.85/255.255.255.128,0 deny,0.0.0.0/0.0.0.0,0").unwrap();
        assert!(f.allows(ip("129.24.32.16"), 1));
        assert!(f.allows(ip("198.129.241.1"), 1));
        assert!(!f.allows(ip("198.129.241.200"), 1));
        let classc = ForwardFilter::parse("allow,192.168.0.0/255.255.255.0,0 allow,127.0.0.0/255.255.255.0,0 deny,0.0.0.0/0.0.0.0,0").unwrap();
        assert!(classc.allows(ip("127.0.0.3"), 22) && classc.allows(ip("192.168.0.77"), 22) && !classc.allows(ip("10.0.0.1"), 22));
        // Porten: bara forwarden på 8080 öppnas för 10.0.0.0/8.
        let port = ForwardFilter::parse("allow,10.0.0.0/8,8080 deny,0.0.0.0/0,0").unwrap();
        assert!(port.allows(ip("10.1.2.3"), 8080) && !port.allows(ip("10.1.2.3"), 8081));
        // IPv6 och IPv4-mappade adresser.
        assert!(ForwardFilter::parse("allow,::/0,0").unwrap().allows(ip("::1"), 1));
        assert!(ForwardFilter::parse("allow,::ffff:198.129.241.85/128,0").unwrap().allows(ip("198.129.241.85"), 1));
        assert!(default.allows(ip("::ffff:127.0.0.1"), 1));
        // Tom lista nekar allt; fjärrfiltret utan port.
        assert!(!ForwardFilter::parse("").unwrap().allows(ip("127.0.0.1"), 1));
        assert!(ForwardFilter::parse("allow,127.0.0.1 deny,0.0.0.0/0").unwrap().allows_str("127.0.0.1", 0));
        assert!(ForwardFilter::parse("tillåt,1.2.3.4,0").unwrap_err().contains("Ogiltig post"));
        assert!(ForwardFilter::parse("allow,1.2.3.4/255.0.255.0,0").is_err(), "mask med hål");
    }

    /// Keyboard-interactive: lösenordsfrågor besvaras med det sparade lösenordet (en gång), andra
    /// frågor (engångskod) kräver dialogen.
    #[test]
    fn keyboard_interactive_answers() {
        let pw = |p: &str| (p.to_string(), false);
        assert_eq!(automatic_answers(&[pw("Password: ")], Some("hemligt"), false), Some(vec!["hemligt".into()]));
        assert_eq!(automatic_answers(&[pw("Password: ")], Some("hemligt"), true), None, "fel lösenord skickas inte igen");
        assert_eq!(automatic_answers(&[pw("One-time password (OATH) for `otp': ")], Some("hemligt"), false), None);
        assert_eq!(automatic_answers(&[("Verification code: ".into(), true)], Some("hemligt"), false), None);
        assert_eq!(automatic_answers(&[pw("Password: ")], None, false), None);
        assert_eq!(automatic_answers(&[], None, false), Some(vec![]));
        assert!(is_password_prompt("Lösenord för kalle: ", false));
        assert!(!is_password_prompt("New password: ", false));
    }
}
