//! Sessioner: SSH2, Telnet, seriell port och lokalt skal, plus start av RDP via `mstsc.exe`.
//!
//! Varje session körs som en egen tokio-uppgift. UI:t skickar [`SessionCommand`] och tar emot
//! [`SessionEvent`] via kanaler, så att nätverk och I/O aldrig blockerar gränssnittet.

pub mod capi;
pub mod ftp;
pub mod graphic;
pub mod gss;
pub mod known_hosts;
pub mod local;
pub mod logon;
pub mod manager;
pub mod pkcs11;
pub mod proxy;
pub mod putty;
pub mod rdp;
pub mod rdp_helper;
pub mod recording;
pub mod rlogin;
pub mod serial;
pub mod sftp;
pub mod ssh;
pub mod ssh1;
pub mod telnet;
pub mod tls;
pub mod vnc;
pub mod x509;

use remotish_core::{ConnectionSettings, Protocol};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::{mpsc, oneshot};

pub use manager::SessionManager;

#[derive(Debug, Clone, PartialEq)]
pub enum SessionEvent {
    /// Statusrad, t.ex. "Ansluter…" eller "Autentiserad".
    Status(String),
    /// Anslutningen är klar för inmatning.
    Connected,
    /// Data från fjärrsidan till terminalen.
    Data(Vec<u8>),
    /// Sessionen är stängd; `Some` vid fel.
    Closed(Option<String>),
    /// Grafisk session: fjärrsidan kopierade text till sitt urklipp.
    RemoteClipboard(String),
    /// Grafisk session: servern kan inte byta storlek under sessionen (bredd, höjd som begärdes).
    ResizeUnsupported(u16, u16),
    /// Grafisk session: användaren loggade ut ur Windows i sessionen (följs av Closed). Fliken
    /// stängs då i stället för att ligga kvar som frånkopplad.
    LoggedOff,
}

#[derive(Debug, Clone, PartialEq)]
pub enum SessionCommand {
    Input(Vec<u8>),
    Resize { cols: u16, rows: u16 },
    Close,
    /// Protokollkommando utan data (skript-API:ts `Screen.SendSpecial`: `TN_*`, `MENU_SEND_BREAK`).
    Special(SpecialCommand),
}

/// Kommandon som `SessionCommand::Special` skickar. Protokoll som saknar kommandot ignorerar det.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpecialCommand {
    /// BREAK: Telnet `IAC BRK`, seriell break-signal.
    Break,
    /// Ett Telnet-kommando (`IAC` + byte, t.ex. 244 IP, 245 AO, 246 AYT, 242 DM); bara Telnet.
    Telnet(u8),
}

/// Allt som behövs för att öppna en session.
#[derive(Clone)]
pub struct ConnectParams {
    pub settings: ConnectionSettings,
    /// Lösenord eller lösenfras för nyckeln. Hålls bara i minnet.
    pub password: Option<String>,
    /// Lösenfras för nyckeln, när den skiljer sig från lösenordet (importerade nyckelfiler). Hålls bara i minnet.
    pub passphrase: Option<String>,
    /// Fil med kända värdnycklar.
    pub known_hosts: PathBuf,
    pub cols: u16,
    pub rows: u16,
    /// Hopp-värd (en annan SSH-anslutning) som sessionen tunnlas genom.
    pub jump: Option<Box<ConnectParams>>,
    /// Dialoger, protokollspårning och anslutningsstatistik (se [`SessionHooks`]).
    pub hooks: SessionHooks,
}

/// En fråga från sessionen till användaren medan anslutningen öppnas (dialoger).
#[derive(Debug, Clone, PartialEq)]
pub enum Prompt {
    /// Okänd värdnyckel ("New Host Key") eller ändrad nyckel (`changed`, med den sparade nyckelns
    /// fingeravtryck).
    HostKey { host: String, port: u16, key_type: String, fingerprint: String, changed: bool, saved_fingerprint: Option<String> },
    /// Keyboard-interactive (RFC 4256): serverns namn, instruktion och frågor (text, eko).
    KeyboardInteractive { host: String, user: String, name: String, instructions: String, prompts: Vec<(String, bool)> },
    /// TLS-certifikat som standardkontrollen inte godkände (certifikatkontroll i läget `manual`).
    Certificate { host: String, port: u16, fingerprint: String, problem: String },
}

/// Svaret på en [`Prompt`].
#[derive(Debug, Clone, PartialEq)]
pub enum PromptAnswer {
    Cancel,
    /// "Accept once": godta utan att spara.
    AcceptOnce,
    /// "Accept & save": godta och spara i kända värdar.
    AcceptAndSave,
    /// Svar på keyboard-interactive-frågorna, i samma ordning.
    Responses(Vec<String>),
}

/// Visar en fråga för användaren och returnerar svaret när det kommer.
pub type Prompter = Arc<dyn Fn(Prompt) -> oneshot::Receiver<PromptAnswer> + Send + Sync>;

/// Uppgifter om den öppna anslutningen (statusfältets "Protocol: Cipher" och skript-API:ts
/// Connection-objekts `RemoteIdentString`, `KexMethods` m.fl.).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ConnectionInfo {
    pub protocol: String,
    pub remote_address: String,
    pub server_ident: Option<String>,
    pub kex: Option<String>,
    pub host_key_algorithm: Option<String>,
    pub host_key_fingerprint: Option<String>,
    pub cipher: Option<String>,
    pub mac_client: Option<String>,
    pub mac_server: Option<String>,
    pub compression: Option<String>,
    pub auth_method: Option<String>,
    pub tls_version: Option<String>,
    pub tls_cipher: Option<String>,
    pub certificate_fingerprint: Option<String>,
    pub connected_at: Option<std::time::SystemTime>,
}

/// Statistik som sessionen fyller i och gränssnittet läser (bytes räknas på TCP-nivå).
#[derive(Debug, Default)]
pub struct SessionStats {
    pub info: Mutex<ConnectionInfo>,
    pub bytes_sent: AtomicU64,
    pub bytes_received: AtomicU64,
}

impl SessionStats {
    pub fn snapshot(&self) -> (ConnectionInfo, u64, u64) {
        (self.info.lock().unwrap_or_else(|e| e.into_inner()).clone(), self.bytes_sent.load(Ordering::Relaxed), self.bytes_received.load(Ordering::Relaxed))
    }
    pub(crate) fn update(&self, f: impl FnOnce(&mut ConnectionInfo)) {
        f(&mut self.info.lock().unwrap_or_else(|e| e.into_inner()));
    }
}

/// Det som kopplar en session till gränssnittet utöver data: dialoger (värdnyckel, keyboard-
/// interactive, certifikat), protokollspårning och statistik.
/// Utan `prompter` gör sessionen som tidigare: nya värdnycklar sparas, ändrade nekas och
/// keyboard-interactive svarar med lösenordet.
#[derive(Clone, Default)]
pub struct SessionHooks {
    pub prompter: Option<Prompter>,
    /// Spårning på/av; kan slås om medan sessionen pågår.
    pub trace: Option<Arc<AtomicBool>>,
    pub stats: Arc<SessionStats>,
    /// Global CA (PEM) för serverns X.509-värdcertifikat; sessionens `host_ca_file` går före.
    pub host_ca: Option<PathBuf>,
    /// Antal frågor som väntar på svar; anslutningens tidsgräns står still under tiden.
    pub prompting: Arc<AtomicUsize>,
}

impl std::fmt::Debug for SessionHooks {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SessionHooks").field("prompter", &self.prompter.is_some()).field("trace", &self.tracing()).finish()
    }
}

impl SessionHooks {
    pub fn tracing(&self) -> bool {
        self.trace.as_ref().is_some_and(|t| t.load(Ordering::Relaxed))
    }

    /// Skriver en spårningsrad i terminalen (spårningen visas i sessionsfönstret).
    pub(crate) fn trace(&self, events: &mpsc::UnboundedSender<SessionEvent>, msg: impl AsRef<str>) {
        if self.tracing() {
            for line in msg.as_ref().lines() {
                let _ = events.send(SessionEvent::Data(format!("\x1b[36m[spårning] {line}\x1b[0m\r\n").into_bytes()));
            }
        }
    }

    /// Ställer en fråga; `None` när ingen frågar (inget gränssnitt kopplat).
    pub(crate) async fn ask(&self, prompt: Prompt) -> Option<PromptAnswer> {
        let prompter = self.prompter.as_ref()?;
        self.prompting.fetch_add(1, Ordering::SeqCst);
        let answer = prompter(prompt).await.unwrap_or(PromptAnswer::Cancel);
        self.prompting.fetch_sub(1, Ordering::SeqCst);
        Some(answer)
    }

    /// Som `tokio::time::timeout`, men tiden räknas inte medan en fråga väntar på användaren.
    pub(crate) async fn deadline<F: std::future::Future>(&self, secs: u64, fut: F) -> Option<F::Output> {
        tokio::pin!(fut);
        let tick = Duration::from_millis(250);
        let mut left = Duration::from_secs(secs);
        loop {
            tokio::select! {
                r = &mut fut => return Some(r),
                _ = tokio::time::sleep(tick) => {
                    if self.prompting.load(Ordering::SeqCst) == 0 {
                        left = left.saturating_sub(tick);
                        if left.is_zero() {
                            return None;
                        }
                    }
                }
            }
        }
    }
}

/// Ström som räknar skickade och mottagna bytes (sessionsstatistiken).
pub(crate) struct Counting<S> {
    pub inner: S,
    pub stats: Arc<SessionStats>,
}

impl<S: tokio::io::AsyncRead + Unpin> tokio::io::AsyncRead for Counting<S> {
    fn poll_read(mut self: std::pin::Pin<&mut Self>, cx: &mut std::task::Context<'_>, buf: &mut tokio::io::ReadBuf<'_>) -> std::task::Poll<std::io::Result<()>> {
        let before = buf.filled().len();
        let r = std::pin::Pin::new(&mut self.inner).poll_read(cx, buf);
        let n = buf.filled().len() - before;
        self.stats.bytes_received.fetch_add(n as u64, Ordering::Relaxed);
        r
    }
}

impl<S: tokio::io::AsyncWrite + Unpin> tokio::io::AsyncWrite for Counting<S> {
    fn poll_write(mut self: std::pin::Pin<&mut Self>, cx: &mut std::task::Context<'_>, buf: &[u8]) -> std::task::Poll<std::io::Result<usize>> {
        let r = std::pin::Pin::new(&mut self.inner).poll_write(cx, buf);
        if let std::task::Poll::Ready(Ok(n)) = &r {
            self.stats.bytes_sent.fetch_add(*n as u64, Ordering::Relaxed);
        }
        r
    }
    fn poll_flush(mut self: std::pin::Pin<&mut Self>, cx: &mut std::task::Context<'_>) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut self.inner).poll_flush(cx)
    }
    fn poll_shutdown(mut self: std::pin::Pin<&mut Self>, cx: &mut std::task::Context<'_>) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

impl std::fmt::Debug for ConnectParams {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ConnectParams")
            .field("settings", &self.settings)
            .field("password", &self.password.as_ref().map(|_| "***"))
            .field("passphrase", &self.passphrase.as_ref().map(|_| "***"))
            .field("known_hosts", &self.known_hosts)
            .field("jump", &self.jump)
            .finish()
    }
}

/// Handtag till en körande session.
pub struct SessionHandle {
    pub commands: mpsc::UnboundedSender<SessionCommand>,
    pub events: mpsc::UnboundedReceiver<SessionEvent>,
}

impl SessionHandle {
    pub fn send(&self, bytes: impl Into<Vec<u8>>) -> bool {
        self.commands.send(SessionCommand::Input(bytes.into())).is_ok()
    }
    pub fn resize(&self, cols: u16, rows: u16) {
        let _ = self.commands.send(SessionCommand::Resize { cols, rows });
    }
    pub fn close(&self) {
        let _ = self.commands.send(SessionCommand::Close);
    }
}

/// Kanalerna sett från sessionsuppgiftens sida.
pub(crate) struct SessionIo {
    pub commands: mpsc::UnboundedReceiver<SessionCommand>,
    pub events: mpsc::UnboundedSender<SessionEvent>,
}

impl SessionIo {
    pub fn status(&self, s: impl Into<String>) {
        let _ = self.events.send(SessionEvent::Status(s.into()));
    }
    pub fn data(&self, d: &[u8]) {
        let _ = self.events.send(SessionEvent::Data(d.to_vec()));
    }
}

fn channel_pair() -> (SessionHandle, SessionIo) {
    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
    let (ev_tx, ev_rx) = mpsc::unbounded_channel();
    (SessionHandle { commands: cmd_tx, events: ev_rx }, SessionIo { commands: cmd_rx, events: ev_tx })
}

/// Startar en terminalsession för anslutningens protokoll på `runtime`.
/// RDP, VNC och HTTP öppnas inte som terminal; se [`rdp::launch`].
pub fn spawn(runtime: &tokio::runtime::Handle, params: ConnectParams) -> Result<SessionHandle, String> {
    let (handle, io) = channel_pair();
    let protocol = params.settings.protocol;
    let run = async move {
        let events = io.events.clone();
        let result = match protocol {
            Protocol::Ssh | Protocol::OpenSsh | Protocol::Sftp => ssh::run(params, io).await,
            Protocol::Telnet | Protocol::Raw | Protocol::TelnetTls => telnet::run(params, io).await,
            Protocol::Rlogin => rlogin::run(params, io).await,
            Protocol::Ssh1 => ssh1::run(params, io).await,
            Protocol::Serial => serial::run(params, io).await,
            Protocol::LocalShell => local::run(params, io).await,
            other => Err(format!("{} öppnas inte som terminalsession", other.label())),
        };
        let _ = events.send(SessionEvent::Closed(result.err()));
    };
    match protocol {
        Protocol::Ssh
        | Protocol::OpenSsh
        | Protocol::Sftp
        | Protocol::Telnet
        | Protocol::TelnetTls
        | Protocol::Raw
        | Protocol::Rlogin
        | Protocol::Ssh1
        | Protocol::Serial
        | Protocol::LocalShell => {
            runtime.spawn(run);
            Ok(handle)
        }
        other => Err(format!("{} öppnas inte som terminalsession", other.label())),
    }
}

/// Är protokollet en terminalsession i Remotish?
pub fn is_terminal_protocol(p: Protocol) -> bool {
    matches!(
        p,
        Protocol::Ssh
            | Protocol::OpenSsh
            | Protocol::Sftp
            | Protocol::Telnet
            | Protocol::TelnetTls
            | Protocol::Raw
            | Protocol::Rlogin
            | Protocol::Ssh1
            | Protocol::Serial
            | Protocol::LocalShell
    )
}
