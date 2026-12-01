//! VRALib – fristående SSH-objekt i crt-skript-API:t ("VRALib Objects Reference"): `CreateObject("VRALib.Connection")`, `"VRALib.GlobalConfig"` och
//! `"VRALib.HostKeyDatabase"` med underobjekten IRemoteExecute, ITextStream och
//! IFileSystemObject. Det ger skript SSH2-automatisering utan flik: anslut, kör kommandon, läs
//! och skriv deras in- och utdata, hantera filer över SFTP och värdnyckeldatabasen.
//!
//! Samma Rust-kod används av VBScript, JScript (via `IDispatch`, se `vbs/objects.rs`) och Python
//! (`win32com.client.Dispatch("VRALib.Connection")`, se `prelude.py`). Värdnyckeldatabasen är
//! appens egen (`known_hosts`, formatet i `remotish_session::known_hosts`), som värden anger via
//! [`ext_names::HOST_KEY_DATABASE`](crate::host::ext_names::HOST_KEY_DATABASE).
//!
//! Portvidarebefordran: `CreateObject("VRALib.PortForwardObject")` läggs till i
//! `Connection.PortForwards` (lokal, även dynamisk SOCKS4/5) eller `RemoteForwards` (på servern) och
//! startas med `Start`/`StartAllForwards` (`Connect` startar dem som standard).
//!
//! Filobjekten (binärströmmar, FileInformation, IFileObject/IFolderObject, IDriveObject, kopiering,
//! `HashFile`, ContentEncoding) finns i [`files`]. `VRALib.Agent` lägger till (och listar/tar bort)
//! nycklar i SSH-agenten. Inte byggt: GSSAPI-inloggning (kräver domän/KDC) och `VRALib.License`
//! (hör till en utvärderingslicens, inte aktuellt i Remotish).

use std::collections::HashMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use russh::client;
use russh::keys::PublicKeyBase64;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use crate::Shared;

mod files;
use files::*;

/// Ett värde mellan skriptspråken och VRALib.
#[derive(Clone, Debug, Default)]
pub(crate) enum V {
    #[default]
    Empty,
    Bool(bool),
    Int(i64),
    Num(f64),
    Str(String),
    List(Vec<V>),
    Obj(VObj),
    /// Bytefält (IBinaryStream).
    Bytes(Vec<u8>),
    /// Tidpunkt, sekunder sedan 1970 (UTC).
    Date(f64),
}

impl V {
    pub fn text(&self) -> String {
        match self {
            V::Empty | V::Obj(_) => String::new(),
            V::Bool(b) => if *b { "True" } else { "False" }.into(),
            V::Int(i) => i.to_string(),
            V::Num(f) => f.to_string(),
            V::Str(s) => s.clone(),
            V::List(l) => l.iter().map(V::text).collect::<Vec<_>>().join(","),
            V::Bytes(b) => String::from_utf8_lossy(b).into_owned(),
            V::Date(t) => {
                use chrono::TimeZone;
                chrono::Local.timestamp_opt(*t as i64, 0).single().map(|d| d.format("%Y-%m-%d %H:%M:%S").to_string()).unwrap_or_default()
            }
        }
    }

    pub fn int(&self) -> i64 {
        match self {
            V::Bool(b) => i64::from(*b),
            V::Int(i) => *i,
            V::Num(f) => f.round() as i64,
            V::Str(s) => s.trim().parse::<f64>().map(|f| f.round() as i64).unwrap_or(0),
            _ => 0,
        }
    }

    pub fn truthy(&self) -> bool {
        match self {
            V::Bool(b) => *b,
            V::Str(s) => s.trim().eq_ignore_ascii_case("true") || s.trim().parse::<f64>().is_ok_and(|f| f != 0.0),
            V::Num(f) => *f != 0.0,
            other => other.int() != 0,
        }
    }

    fn missing(&self) -> bool {
        matches!(self, V::Empty)
    }
}

/// Fel från VRALib: ett meddelande, eller att skriptet stoppats.
#[derive(Debug)]
pub(crate) enum VErr {
    Msg(String),
    Stopped,
    /// Medlemmen finns inte.
    NotFound,
}

type R = Result<V, VErr>;

fn msg(s: impl Into<String>) -> VErr {
    VErr::Msg(s.into())
}

/// Ett VRALib-objekt (delat mellan skriptmotorns objektomslag).
#[derive(Clone)]
pub(crate) struct VObj(Arc<Mutex<Kind>>);

impl std::fmt::Debug for VObj {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "VObj({})", self.type_name())
    }
}

enum Kind {
    Connection(Box<Connection>),
    GlobalConfig { user: PathBuf, common: PathBuf },
    HostKeyDb { path: String },
    Exec(Box<Exec>),
    Stream(Box<Stream>),
    Fs(Box<Fs>),
    PortForward(Box<PortForward>),
    Forwards { items: ForwardList, link: FwdLink },
    Bin(Box<BinStream>),
    FileInfo(Box<FileInfo>),
    FileObj(Box<FileObj>),
    Coll { items: Vec<VObj>, folders: bool },
    Drive(Box<Drive>),
    Agent,
}

/// Förbindelsen som vidarebefordringar använder (sätts vid `Connect`, töms vid `Disconnect`).
type ConnSlot = Arc<Mutex<Option<Arc<SshConn>>>>;
/// Fjärrforward: porten på servern → mål (värd, port) på den här datorn.
type RemoteMap = Arc<Mutex<HashMap<u32, (String, u16)>>>;
type ForwardList = Arc<Mutex<Vec<VObj>>>;

/// Kopplingen mellan en vidarebefordran och dess förbindelse. `remote` = fjärrforward.
#[derive(Clone)]
struct FwdLink {
    slot: ConnSlot,
    remote: Option<RemoteMap>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

const CONNECTION_PROPS: &[&str] = &[
    "AuthenticationMethods", "AutoAcceptHostKey", "DebugLevel", "DebugLogFile", "FileSystemObject",
    "FirewallHostname", "FirewallPassword", "FirewallPort", "FirewallType", "FirewallUsername",
    "HostKeyDatabasePath", "Hostname", "IsConnected", "KexMethods", "Password", "Port", "PortForwards",
    "PrivateKeyFile", "RemoteForwards", "RemoteFQDN", "RemoteIdentString", "RemoteIp", "RemoteProduct",
    "RemoteVersion", "ServerCipherAlgorithms", "ServerCompressionAlgorithms", "ServerHostKeyAlgorithms",
    "ServerKexAlgorithms", "ServerMacAlgorithms", "TryAllAgentKeys", "Username",
];
const CONNECTION_METHODS: &[&str] = &[
    "AddChallengeResponse", "Connect", "CreateExec", "Disconnect", "Exec", "GetConfigValue", "Identify",
    "SetConfigValue", "SetPrivateKeyFile", "Shell", "StartAllForwards", "StopAllForwards",
];
const EXEC_PROPS: &[&str] = &[
    "BinaryMode", "BinIn", "BinOut", "Columns", "Command", "ExitCode", "ForwardAgent", "Rows", "Status",
    "StdErr", "StdIn", "StdOut", "Subsystem", "TerminalType", "UsePty",
];
const EXEC_METHODS: &[&str] = &["Begin", "SetEnvironment", "Wait"];
const STREAM_PROPS: &[&str] = &["AtEndOfLine", "AtEndOfStream", "Column", "LastReadTimedOut", "Line", "ReadTimeOut"];
const STREAM_METHODS: &[&str] = &[
    "Close", "Read", "ReadAll", "ReadLine", "ReadUntil", "Skip", "SkipLine", "Write", "WriteBlankLines", "WriteLine",
];
const FS_PROPS: &[&str] = &["Drives"];
const FS_METHODS: &[&str] = &[
    "ChangeDirectory", "CopyFile", "CopyFolder", "CreateBinaryFile", "CreateFolder", "CreateTextFile", "DeleteFile",
    "DeleteFolder", "FileExists", "FolderExists", "Get", "GetDrive", "GetFile", "GetFolder", "GetTempFolder",
    "HashFile", "LStat", "MoveFile", "MoveFolder", "OpenBinaryFile", "OpenTextFile", "Put", "SetStat", "Stat",
];
const GLOBAL_CONFIG_PROPS: &[&str] = &["CommonHostKeyDatabase", "HostKeyDatabase"];
const HOST_KEY_DB_PROPS: &[&str] = &["Path"];
const HOST_KEY_DB_METHODS: &[&str] = &["AddKey"];
const PF_PROPS: &[&str] = &["Application", "Arguments", "BindAddress", "BoundPort", "DestinationAddress", "DynamicForward", "Name"];
const PF_METHODS: &[&str] = &["Start", "Stop"];
const FORWARDS_PROPS: &[&str] = &["Count"];
// `Item(i)` är en egenskap med argument; i Python anropas den som en metod.
const FORWARDS_METHODS: &[&str] = &["Add", "Item", "Remove"];

/// Skapar ett VRALib-objekt från ett ProgID. `None` om det inte är ett VRALib-objekt som går att
/// skapa direkt.
pub(crate) fn create(progid: &str, shared: &Shared) -> Option<Result<VObj, String>> {
    let p = progid.trim().to_ascii_lowercase();
    let name = p.strip_prefix("vralib.")?;
    let kind = match name {
        "connection" => Kind::Connection(Box::new(Connection::new(shared))),
        "globalconfig" => Kind::GlobalConfig { user: user_database(shared), common: common_database() },
        "hostkeydatabase" => Kind::HostKeyDb { path: String::new() },
        "portforwardobject" => Kind::PortForward(Box::default()),
        "fileinformation" => Kind::FileInfo(Box::default()),
        "agent" => Kind::Agent,
        "license" => {
            return Some(Err(
                "VRALib.License finns inte i Remotish: objektet används bara för en utvärderingslicens".into(),
            ));
        }
        other => {
            return Some(Err(format!(
                "VRALib.{other} stöds inte i Remotish (Connection, GlobalConfig, HostKeyDatabase, PortForwardObject och FileInformation finns)"
            )));
        }
    };
    Some(Ok(VObj::new(kind)))
}

/// Appens värdnyckeldatabas ("user host key database").
fn user_database(shared: &Shared) -> PathBuf {
    let tab = shared.host.active_tab();
    match shared.host.ext(tab, crate::host::ext_names::HOST_KEY_DATABASE, &[]) {
        Ok(crate::ExtValue::Str(p)) if !p.is_empty() => PathBuf::from(p),
        _ => std::env::var_os("APPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir)
            .join("Remotish")
            .join("known_hosts"),
    }
}

/// Den gemensamma databasen för alla användare ("common host key database"); läses
/// men skrivs aldrig av Remotish.
fn common_database() -> PathBuf {
    std::env::var_os("ProgramData")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("C:\\ProgramData"))
        .join("Remotish")
        .join("known_hosts")
}

fn lookup_member(list: &[&'static str], name: &str) -> Option<&'static str> {
    list.iter().find(|m| m.eq_ignore_ascii_case(name)).copied()
}

impl VObj {
    fn new(k: Kind) -> Self {
        VObj(Arc::new(Mutex::new(k)))
    }

    fn lock(&self) -> MutexGuard<'_, Kind> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn type_name(&self) -> &'static str {
        match &*self.lock() {
            Kind::Connection(_) => "Connection",
            Kind::GlobalConfig { .. } => "GlobalConfig",
            Kind::HostKeyDb { .. } => "HostKeyDatabase",
            Kind::Exec(_) => "IRemoteExecute",
            Kind::Stream(_) => "ITextStream",
            Kind::Fs(_) => "IFileSystemObject",
            Kind::PortForward(_) => "PortForwardObject",
            Kind::Forwards { .. } => "IPortForwardCollection",
            Kind::Bin(_) => "IBinaryStream",
            Kind::FileInfo(_) => "FileInformation",
            Kind::FileObj(f) if f.folder => "IFolderObject",
            Kind::FileObj(_) => "IFileObject",
            Kind::Coll { folders: true, .. } => "IFolderCollection",
            Kind::Coll { .. } => "IFileCollection",
            Kind::Drive(_) => "IDriveObject",
            Kind::Agent => "Agent",
        }
    }

    /// Egenskaper och metoder (för Python, som skiljer på dem).
    pub fn members(&self) -> (&'static [&'static str], &'static [&'static str]) {
        match &*self.lock() {
            Kind::Connection(_) => (CONNECTION_PROPS, CONNECTION_METHODS),
            Kind::GlobalConfig { .. } => (GLOBAL_CONFIG_PROPS, &[]),
            Kind::HostKeyDb { .. } => (HOST_KEY_DB_PROPS, HOST_KEY_DB_METHODS),
            Kind::Exec(_) => (EXEC_PROPS, EXEC_METHODS),
            Kind::Stream(_) => (STREAM_PROPS, STREAM_METHODS),
            Kind::Fs(_) => (FS_PROPS, FS_METHODS),
            Kind::PortForward(_) => (PF_PROPS, PF_METHODS),
            Kind::Forwards { .. } => (FORWARDS_PROPS, FORWARDS_METHODS),
            Kind::Bin(_) => (BIN_PROPS, BIN_METHODS),
            Kind::FileInfo(_) => (INFO_PROPS, &[]),
            Kind::FileObj(f) if f.folder => (FOLDER_PROPS, FOLDER_METHODS),
            Kind::FileObj(_) => (FILE_PROPS, FILE_METHODS),
            Kind::Coll { .. } => (COLL_PROPS, COLL_METHODS),
            Kind::Drive(_) => (DRIVE_PROPS, &[]),
            Kind::Agent => (&[], AGENT_METHODS),
        }
    }

    /// Medlemmens namn som i hjälpen (skiftlägesokänslig uppslagning).
    pub fn member(&self, name: &str) -> Option<&'static str> {
        let (p, m) = self.members();
        lookup_member(p, name).or_else(|| lookup_member(m, name))
    }

    /// Anropar en medlem. `put` = tilldelning; värdet är då sista argumentet.
    pub fn invoke(&self, name: &str, args: Vec<V>, put: bool, shared: &Shared) -> R {
        let name = self.member(name).ok_or(VErr::NotFound)?;
        let mut k = self.lock();
        match &mut *k {
            Kind::Connection(c) => c.invoke(name, &args, put, shared),
            Kind::GlobalConfig { user, common } => match name {
                "HostKeyDatabase" => Ok(V::Obj(VObj::new(Kind::HostKeyDb { path: user.display().to_string() }))),
                "CommonHostKeyDatabase" => Ok(V::Obj(VObj::new(Kind::HostKeyDb { path: common.display().to_string() }))),
                _ => Err(VErr::NotFound),
            },
            Kind::HostKeyDb { path } => match (name, put) {
                ("Path", true) => {
                    *path = arg(&args, args.len().saturating_sub(1)).text();
                    Ok(V::Empty)
                }
                ("Path", false) => Ok(V::Str(path.clone())),
                ("AddKey", _) => {
                    if path.is_empty() {
                        return Err(msg("HostKeyDatabase.AddKey: ange Path först"));
                    }
                    add_key(Path::new(path), &arg(&args, 0).text(), &arg(&args, 1).text(), Path::new(&arg(&args, 2).text()))
                        .map(|_| V::Empty)
                        .map_err(VErr::Msg)
                }
                _ => Err(VErr::NotFound),
            },
            Kind::Exec(e) => e.invoke(name, &args, put, shared),
            Kind::Stream(s) => s.invoke(name, &args, put, shared),
            Kind::Fs(f) => f.invoke(name, &args, shared),
            Kind::PortForward(pf) => pf.invoke(name, &args, put, shared),
            Kind::Bin(b) => b.invoke(name, &args, put, shared),
            Kind::FileInfo(fi) => fi.invoke(name, &args, put),
            Kind::FileObj(f) => f.invoke(name, &args, put, shared),
            Kind::Drive(d) => d.invoke(name),
            Kind::Agent => agent_invoke(name, &args, shared),
            Kind::Coll { items, .. } => match name {
                "Count" => Ok(V::Int(items.len() as i64)),
                "Item" => {
                    let i = arg(&args, 0).int();
                    usize::try_from(i).ok().and_then(|i| items.get(i)).map(|o| V::Obj(o.clone())).ok_or_else(|| msg(format!("Index {i} finns inte (0–{})", items.len().saturating_sub(1))))
                }
                _ => Err(VErr::NotFound),
            },
            Kind::Forwards { items, link } => {
                let (items, link) = (items.clone(), link.clone());
                drop(k);
                forwards_invoke(&items, &link, name, &args, shared)
            }
        }
    }

    /// Index (0-baserat) för strängen som `ITextStream.ReadUntil` senast hittade, -1 om ingen.
    pub fn last_match(&self) -> i64 {
        match &*self.lock() {
            Kind::Stream(s) => s.last_match,
            _ => -1,
        }
    }

    /// Startar eller stoppar en vidarebefordran (för `StartAllForwards`/`Disconnect`).
    fn forward(&self, start: bool, shared: &Shared) -> Result<(), VErr> {
        match &mut *self.lock() {
            Kind::PortForward(pf) if start => pf.start(shared),
            Kind::PortForward(pf) => {
                pf.stop(shared);
                Ok(())
            }
            _ => Ok(()),
        }
    }
}

fn arg(args: &[V], i: usize) -> V {
    args.get(i).cloned().unwrap_or_default()
}

fn put_value(args: &[V]) -> V {
    args.last().cloned().unwrap_or_default()
}

// ---------------------------------------------------------------------------
// Värdnyckeldatabasen (samma format som appens `known_hosts`: `värd:port typ base64`).
// ---------------------------------------------------------------------------

#[derive(Debug, PartialEq)]
enum KeyStatus {
    Known,
    Unknown,
    Mismatch,
}

fn host_id(host: &str, port: u16) -> String {
    format!("{}:{port}", host.to_ascii_lowercase())
}

fn lookup_key(db: &Path, host: &str, port: u16, key: &str) -> KeyStatus {
    let Ok(text) = std::fs::read_to_string(db) else { return KeyStatus::Unknown };
    let id = host_id(host, port);
    for line in text.lines() {
        let Some((h, k)) = line.split_once(' ') else { continue };
        if h == id {
            return if k.split_whitespace().take(2).collect::<Vec<_>>().join(" ") == key { KeyStatus::Known } else { KeyStatus::Mismatch };
        }
    }
    KeyStatus::Unknown
}

/// Läser en publik nyckel i OpenSSH-format (`typ base64 kommentar`) eller RFC 4716-format
/// (`---- BEGIN SSH2 PUBLIC KEY ----`) och returnerar `typ base64`.
fn read_public_key(file: &Path) -> Result<String, String> {
    let text = std::fs::read_to_string(file).map_err(|e| format!("Kunde inte läsa {}: {e}", file.display()))?;
    let key = if text.contains("BEGIN SSH2 PUBLIC KEY") {
        let mut b64 = String::new();
        let mut continued = false;
        for line in text.lines().map(str::trim) {
            if line.starts_with("----") {
                continue;
            }
            // Rubrikrader ("Comment: …") kan fortsätta med `\` i slutet.
            if continued || line.contains(':') {
                continued = line.ends_with('\\');
                continue;
            }
            b64.push_str(line);
        }
        russh::keys::parse_public_key_base64(&b64).map_err(|e| format!("Ogiltig publik nyckel i {}: {e}", file.display()))?
    } else {
        russh::keys::load_public_key(file).map_err(|e| format!("Ogiltig publik nyckel i {}: {e}", file.display()))?
    };
    Ok(format!("{} {}", key.algorithm().as_str(), key.public_key_base64()))
}

/// `HostKeyDatabase.AddKey(Hostname, IpAddress, Filename)`: nyckeln sparas för värdnamnet och
/// IP-adressen (port 22, eller porten i `värd:port`).
fn add_key(db: &Path, hostname: &str, ip: &str, file: &Path) -> Result<(), String> {
    let key = read_public_key(file)?;
    let mut added = false;
    for h in [hostname, ip].into_iter().map(str::trim).filter(|h| !h.is_empty()) {
        let (host, port) = split_host_port(h, 22);
        match remotish_session::known_hosts::check_and_learn(db, &host, port, &key) {
            Ok(remotish_session::known_hosts::HostKeyCheck::Mismatch { .. }) => {
                return Err(format!("{host}:{port} har redan en annan nyckel i {}", db.display()));
            }
            Ok(_) => added = true,
            Err(e) => return Err(format!("Kunde inte skriva {}: {e}", db.display())),
        }
    }
    if added { Ok(()) } else { Err("HostKeyDatabase.AddKey: värdnamn eller IP-adress saknas".into()) }
}

/// `värd`, `värd:port`, `[v6]:port` eller `användare@värd:port` → (värd, port).
fn split_host_port(s: &str, default: u16) -> (String, u16) {
    let s = s.trim().trim_start_matches("ssh://").trim_start_matches("sftp://");
    let s = s.rsplit_once('@').map_or(s, |(_, h)| h).trim_end_matches('/');
    if let Some(rest) = s.strip_prefix('[')
        && let Some((h, p)) = rest.split_once(']')
    {
        return (h.to_string(), p.trim_start_matches(':').parse().unwrap_or(default));
    }
    match s.rsplit_once(':') {
        Some((h, p)) if !h.contains(':') => (h.to_string(), p.parse().unwrap_or(default)),
        _ => (s.to_string(), default),
    }
}

// ---------------------------------------------------------------------------
// Connection
// ---------------------------------------------------------------------------

/// Uppgifter från serverns versionsrad och KEXINIT (`Identify`).
#[derive(Default, Clone)]
struct ServerInfo {
    ident: String,
    ip: String,
    kex: String,
    host_key: String,
    cipher: String,
    mac: String,
    compression: String,
}

/// En upprättad SSH2-förbindelse och den tokio-körning som driver den.
struct SshConn {
    rt: tokio::runtime::Runtime,
    /// I en `Arc` så att uppgifter på körningen kan hålla förbindelsen utan att hålla körningen
    /// (en körning får inte släppas inifrån sig själv).
    handle: Arc<client::Handle<KeyCheck>>,
}

impl SshConn {
    /// Kör `fut` på förbindelsens körning; avbryts när skriptet stoppas.
    fn block<T>(&self, shared: &Shared, fut: impl Future<Output = Result<T, String>>) -> Result<T, VErr> {
        block_on(&self.rt, shared, fut)
    }
}

fn block_on<T>(rt: &tokio::runtime::Runtime, shared: &Shared, fut: impl Future<Output = Result<T, String>>) -> Result<T, VErr> {
    rt.block_on(async {
        tokio::select! {
            r = fut => r.map_err(VErr::Msg),
            _ = async {
                while !shared.stopped() {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
            } => Err(VErr::Stopped),
        }
    })
}

fn runtime() -> Result<tokio::runtime::Runtime, VErr> {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .thread_name("remotish-vralib")
        .enable_all()
        .build()
        .map_err(|e| msg(format!("VRALib: kunde inte starta körningen: {e}")))
}

struct Connection {
    hostname: String,
    port: i64,
    username: String,
    password: String,
    auth_methods: String,
    auto_accept: bool,
    host_key_db: PathBuf,
    kex: String,
    try_all_agent: bool,
    private_key: String,
    passphrase: String,
    fw_type: String,
    fw_host: String,
    fw_port: i64,
    fw_user: String,
    fw_password: String,
    debug_level: i64,
    debug_file: String,
    challenges: Vec<(regex::Regex, String)>,
    /// `Connect`/`Identify` har anropats (Remote*/Server* får läsas).
    identified: bool,
    info: Option<ServerInfo>,
    conn: Option<Arc<SshConn>>,
    sftp: Option<Arc<russh_sftp::client::SftpSession>>,
    slot: ConnSlot,
    remote_map: RemoteMap,
    local_forwards: ForwardList,
    remote_forwards: ForwardList,
}

/// Kontrollerar serverns värdnyckel mot databaserna (användarens och den gemensamma).
struct KeyCheck {
    user_db: PathBuf,
    common_db: PathBuf,
    host: String,
    port: u16,
    auto_accept: bool,
    rejection: Arc<Mutex<Option<String>>>,
    remote: RemoteMap,
}

impl client::Handler for KeyCheck {
    type Error = russh::Error;

    /// Fjärrforward: servern öppnar en kanal när någon ansluter till den vidarebefordrade porten.
    async fn server_channel_open_forwarded_tcpip(
        &mut self,
        channel: russh::Channel<client::Msg>,
        _connected_address: &str,
        connected_port: u32,
        _originator_address: &str,
        _originator_port: u32,
        reply: client::ChannelOpenHandle,
        _session: &mut client::Session,
    ) -> Result<(), Self::Error> {
        let Some((host, port)) = lock(&self.remote).get(&connected_port).cloned() else { return Ok(()) };
        reply.accept().await;
        tokio::spawn(async move {
            if let Ok(mut local) = tokio::net::TcpStream::connect((host.as_str(), port)).await {
                let mut stream = channel.into_stream();
                let _ = tokio::io::copy_bidirectional(&mut local, &mut stream).await;
            }
        });
        Ok(())
    }

    async fn check_server_key(&mut self, key: &russh::keys::PublicKeyOrCertificate) -> Result<bool, Self::Error> {
        let public = match key {
            russh::keys::PublicKeyOrCertificate::PublicKey { key, .. } => key.clone(),
            russh::keys::PublicKeyOrCertificate::Certificate(cert) => cert.public_key().clone().into(),
        };
        let line = format!("{} {}", public.algorithm().as_str(), public.public_key_base64());
        let fingerprint = public.fingerprint(russh::keys::HashAlg::Sha256);
        let mut status = lookup_key(&self.user_db, &self.host, self.port, &line);
        if status == KeyStatus::Unknown {
            status = lookup_key(&self.common_db, &self.host, self.port, &line);
        }
        let reject = |why: String| {
            *self.rejection.lock().unwrap_or_else(|e| e.into_inner()) = Some(why);
            Ok(false)
        };
        match status {
            KeyStatus::Known => Ok(true),
            KeyStatus::Mismatch => reject(format!(
                "Värdnyckeln för {}:{} har ändrats ({fingerprint}); anslutningen avbröts",
                self.host, self.port
            )),
            KeyStatus::Unknown if self.auto_accept => {
                match remotish_session::known_hosts::check_and_learn(&self.user_db, &self.host, self.port, &line) {
                    Ok(_) => Ok(true),
                    Err(e) => reject(format!("Kunde inte spara värdnyckeln i {}: {e}", self.user_db.display())),
                }
            }
            KeyStatus::Unknown => reject(format!(
                "Okänd värdnyckel för {}:{} ({fingerprint}). Sätt AutoAcceptHostKey = True eller lägg till nyckeln med HostKeyDatabase.AddKey",
                self.host, self.port
            )),
        }
    }
}

impl Connection {
    fn new(shared: &Shared) -> Self {
        Self {
            hostname: String::new(),
            port: 22,
            username: String::new(),
            password: String::new(),
            auth_methods: "publickey,keyboard-interactive,password".into(),
            auto_accept: false,
            host_key_db: user_database(shared),
            kex: String::new(),
            try_all_agent: false,
            private_key: String::new(),
            passphrase: String::new(),
            fw_type: "none".into(),
            fw_host: String::new(),
            fw_port: 0,
            fw_user: String::new(),
            fw_password: String::new(),
            debug_level: 0,
            debug_file: String::new(),
            challenges: Vec::new(),
            identified: false,
            info: None,
            conn: None,
            sftp: None,
            slot: Arc::new(Mutex::new(None)),
            remote_map: Arc::new(Mutex::new(HashMap::new())),
            local_forwards: Arc::new(Mutex::new(Vec::new())),
            remote_forwards: Arc::new(Mutex::new(Vec::new())),
        }
    }

    /// Startar (eller stoppar) alla konfigurerade vidarebefordringar; fel för enskilda rapporteras
    /// inte (som i VRALib).
    fn all_forwards(&self, start: bool, shared: &Shared) {
        let list: Vec<VObj> = lock(&self.local_forwards).iter().chain(lock(&self.remote_forwards).iter()).cloned().collect();
        for f in list {
            let _ = f.forward(start, shared);
        }
    }

    fn connected(&self) -> bool {
        self.conn.as_ref().is_some_and(|c| !c.handle.is_closed())
    }

    fn debug(&self, level: i64, text: &str) {
        if self.debug_level >= level && !self.debug_file.is_empty() {
            use std::io::Write;
            if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&self.debug_file) {
                let _ = writeln!(f, "[VRALib] {text}");
            }
        }
    }

    /// Egenskaper som inte får ändras när förbindelsen är uppe.
    fn before_connect(&self, name: &str) -> Result<(), VErr> {
        if self.connected() {
            Err(msg(format!("Connection.{name} kan inte ändras när förbindelsen är upprättad")))
        } else {
            Ok(())
        }
    }

    fn target(&mut self, server: &V) -> Result<(String, u16), VErr> {
        let s = server.text();
        if !s.trim().is_empty() {
            let (h, p) = split_host_port(&s, u16::try_from(self.port).unwrap_or(22));
            if let Some((user, _)) = s.trim().trim_start_matches("ssh://").rsplit_once('@') {
                self.username = user.to_string();
            }
            self.hostname = h;
            self.port = i64::from(p);
        }
        if self.hostname.trim().is_empty() {
            return Err(msg("Connection: Hostname saknas"));
        }
        let port = u16::try_from(self.port).ok().filter(|p| *p > 0).ok_or_else(|| msg(format!("Ogiltig port: {}", self.port)))?;
        Ok((self.hostname.trim().to_string(), port))
    }

    fn proxy(&self) -> Option<remotish_core::settings::ProxySettings> {
        let kind = self.fw_type.trim().to_ascii_lowercase();
        if kind.is_empty() || kind == "none" || self.fw_host.trim().is_empty() {
            return None;
        }
        Some(remotish_core::settings::ProxySettings {
            kind,
            host: self.fw_host.trim().to_string(),
            port: u16::try_from(self.fw_port).unwrap_or(1080),
            username: Some(self.fw_user.clone()).filter(|u| !u.is_empty()),
            protected_password: None,
        })
    }

    fn fw_password(&self) -> Option<String> {
        Some(self.fw_password.clone()).filter(|p| !p.is_empty())
    }

    fn server_info(&mut self, shared: &Shared) -> Result<ServerInfo, VErr> {
        if !self.identified {
            return Err(msg("Egenskapen kan bara läsas efter Connect eller Identify"));
        }
        if let Some(i) = &self.info {
            return Ok(i.clone());
        }
        let (host, port) = self.target(&V::Empty)?;
        let rt = runtime()?;
        let proxy = self.proxy();
        let pw = self.fw_password();
        let info = block_on(&rt, shared, identify(&host, port, proxy, pw))?;
        self.debug(1, &format!("Server: {}", info.ident));
        self.info = Some(info.clone());
        Ok(info)
    }

    fn connect(&mut self, server: &V, shared: &Shared) -> Result<(), VErr> {
        if self.connected() {
            return Err(msg("Connection.Connect: förbindelsen är redan upprättad"));
        }
        let (host, port) = self.target(server)?;
        let user = self.username.trim().to_string();
        if user.is_empty() {
            return Err(msg("Connection: Username saknas"));
        }
        self.debug(1, &format!("Ansluter till {host}:{port} som {user}"));
        let rt = runtime()?;
        let rejection = Arc::new(Mutex::new(None));
        let handler = KeyCheck {
            user_db: self.host_key_db.clone(),
            common_db: common_database(),
            host: host.clone(),
            port,
            auto_accept: self.auto_accept,
            rejection: rejection.clone(),
            remote: self.remote_map.clone(),
        };
        let mut preferred = russh::Preferred::default();
        if !self.kex.trim().is_empty() {
            let ssh = remotish_core::settings::SshSettings {
                kex: self.kex.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect(),
                ..Default::default()
            };
            remotish_session::ssh::apply_algorithms(&mut preferred, &ssh).map_err(VErr::Msg)?;
        }
        let config = Arc::new(client::Config { inactivity_timeout: None, preferred, ..Default::default() });
        let proxy = self.proxy();
        let fw_pw = self.fw_password();
        let methods: Vec<String> = self.auth_methods.split(',').map(|m| m.trim().to_ascii_lowercase()).filter(|m| !m.is_empty()).collect();
        let password = self.password.clone();
        let key_file = self.private_key.clone();
        let try_agent = self.try_all_agent;
        let passphrase = self.passphrase.clone();
        let challenges: Vec<(regex::Regex, String)> = self.challenges.clone();
        let result = block_on(&rt, shared, async move {
            let stream = remotish_session::proxy::connect(&host, port, proxy.as_ref(), fw_pw.as_deref()).await?;
            let mut session = tokio::time::timeout(Duration::from_secs(30), client::connect_stream(config, stream, handler))
                .await
                .map_err(|_| format!("Tidsgräns vid SSH-handskakningen med {host}:{port}"))?
                .map_err(|e| {
                    rejection.lock().unwrap_or_else(|e| e.into_inner()).take().unwrap_or_else(|| format!("Anslutningen till {host}:{port} misslyckades: {e}"))
                })?;
            let mut tried = Vec::new();
            for m in &methods {
                let ok = match m.as_str() {
                    "publickey" if !key_file.is_empty() || try_agent => {
                        tried.push("publickey");
                        let hash = session.best_supported_rsa_hash().await.map_err(|e| e.to_string())?.flatten();
                        let mut ok = false;
                        if !key_file.is_empty() {
                            let pass = Some(passphrase.as_str()).filter(|p| !p.is_empty());
                            let key = russh::keys::load_secret_key(&key_file, pass).map_err(|e| format!("Kunde inte läsa nyckeln {key_file}: {e}"))?;
                            ok = session
                                .authenticate_publickey(&user, russh::keys::PrivateKeyWithHashAlg::new(Arc::new(key), hash))
                                .await
                                .map_err(|e| e.to_string())?
                                .success();
                        }
                        // TryAllAgentKeys: alla nycklar i SSH-agenten (Pageant, OpenSSH-agenten,
                        // SSH_AUTH_SOCK), samma agentklient som appens sessioner.
                        if !ok && try_agent {
                            let mut agent = remotish_session::ssh::agent_client().await?;
                            let ids = agent.request_identities().await.map_err(|e| format!("SSH-agenten: {e}"))?;
                            for id in ids {
                                let key = id.public_key().into_owned();
                                if session.authenticate_publickey_with(&user, key, hash, &mut agent).await.map_err(|e| format!("SSH-agenten: {e}"))?.success() {
                                    ok = true;
                                    break;
                                }
                            }
                        }
                        ok
                    }
                    "password" if !password.is_empty() => {
                        tried.push("password");
                        session.authenticate_password(&user, &password).await.map_err(|e| e.to_string())?.success()
                    }
                    "keyboard-interactive" if !password.is_empty() || !challenges.is_empty() => {
                        tried.push("keyboard-interactive");
                        keyboard_interactive(&mut session, &user, &password, &challenges).await?
                    }
                    _ => false,
                };
                if ok {
                    return Ok((session, m.clone()));
                }
            }
            let _ = session.disconnect(russh::Disconnect::ByApplication, "", "").await;
            Err(if tried.is_empty() {
                "Autentiseringen misslyckades: inget lösenord eller ingen nyckel angavs (Password, SetPrivateKeyFile)".to_string()
            } else {
                format!("Autentiseringen misslyckades ({})", tried.join(", "))
            })
        });
        match result {
            Ok((handle, method)) => {
                self.debug(1, &format!("Autentiserad med {method}"));
                let conn = Arc::new(SshConn { rt, handle: Arc::new(handle) });
                *lock(&self.slot) = Some(conn.clone());
                self.conn = Some(conn);
                self.identified = true;
                Ok(())
            }
            Err(e) => {
                if let VErr::Msg(m) = &e {
                    self.debug(1, m);
                }
                Err(e)
            }
        }
    }

    fn need_conn(&self) -> Result<Arc<SshConn>, VErr> {
        self.conn.clone().filter(|c| !c.handle.is_closed()).ok_or_else(|| msg("Connection: ingen förbindelse (anropa Connect först)"))
    }

    fn disconnect(&mut self, shared: &Shared) {
        self.all_forwards(false, shared);
        lock(&self.slot).take();
        self.sftp = None;
        if let Some(c) = self.conn.take() {
            let _ = c.block(shared, async { c.handle.disconnect(russh::Disconnect::ByApplication, "", "").await.map_err(|e| e.to_string()) });
        }
    }

    fn invoke(&mut self, name: &str, args: &[V], put: bool, shared: &Shared) -> R {
        let value = put_value(args);
        if put {
            match name {
                "AuthenticationMethods" => {
                    self.before_connect(name)?;
                    let list: Vec<String> = value.text().split(',').map(|m| m.trim().to_ascii_lowercase()).filter(|m| !m.is_empty()).collect();
                    if let Some(bad) = list.iter().find(|m| !matches!(m.as_str(), "publickey" | "password" | "keyboard-interactive" | "gssapi-with-mic")) {
                        return Err(msg(format!("Okänd autentiseringsmetod: {bad}")));
                    }
                    self.auth_methods = list.join(",");
                }
                "AutoAcceptHostKey" => {
                    self.before_connect(name)?;
                    self.auto_accept = value.truthy();
                }
                "DebugLevel" => self.debug_level = value.int().max(0),
                "DebugLogFile" => {
                    let p = PathBuf::from(value.text());
                    if let Some(dir) = p.parent().filter(|d| !d.as_os_str().is_empty())
                        && !dir.is_dir()
                    {
                        return Err(msg(format!("DebugLogFile: mappen {} finns inte", dir.display())));
                    }
                    self.debug_file = value.text();
                }
                "FirewallHostname" | "FirewallPassword" | "FirewallPort" | "FirewallType" | "FirewallUsername" => {
                    self.before_connect(name)?;
                    match name {
                        "FirewallHostname" => self.fw_host = value.text(),
                        "FirewallPassword" => self.fw_password = value.text(),
                        "FirewallPort" => self.fw_port = value.int(),
                        "FirewallUsername" => self.fw_user = value.text(),
                        _ => {
                            let t = value.text().trim().to_ascii_lowercase();
                            if !matches!(t.as_str(), "none" | "socks4" | "socks5" | "http") {
                                return Err(msg(format!("FirewallType måste vara none, socks4, socks5 eller http, inte {t:?}")));
                            }
                            self.fw_type = t;
                        }
                    }
                }
                "HostKeyDatabasePath" => self.host_key_db = PathBuf::from(value.text()),
                "Hostname" => {
                    self.before_connect(name)?;
                    self.hostname = value.text();
                    self.info = None;
                }
                "KexMethods" => self.kex = value.text(),
                "Password" => {
                    self.before_connect(name)?;
                    self.password = value.text();
                }
                "Port" => {
                    self.before_connect(name)?;
                    let p = value.int();
                    if !(0..=65535).contains(&p) {
                        return Err(msg(format!("Port måste vara mellan 0 och 65535, inte {p}")));
                    }
                    self.port = p;
                    self.info = None;
                }
                "TryAllAgentKeys" => {
                    self.before_connect(name)?;
                    self.try_all_agent = value.truthy();
                }
                "Username" => {
                    self.before_connect(name)?;
                    self.username = value.text();
                }
                _ => return Err(msg(format!("Connection.{name} är skrivskyddad"))),
            }
            return Ok(V::Empty);
        }
        match name {
            "AuthenticationMethods" => Ok(V::Str(self.auth_methods.clone())),
            "AutoAcceptHostKey" => Ok(V::Bool(self.auto_accept)),
            "DebugLevel" => Ok(V::Int(self.debug_level)),
            "DebugLogFile" => Ok(V::Str(self.debug_file.clone())),
            "FirewallHostname" => Ok(V::Str(self.fw_host.clone())),
            "FirewallPassword" => Ok(V::Str(self.fw_password.clone())),
            "FirewallPort" => Ok(V::Int(self.fw_port)),
            "FirewallType" => Ok(V::Str(self.fw_type.clone())),
            "FirewallUsername" => Ok(V::Str(self.fw_user.clone())),
            "HostKeyDatabasePath" => Ok(V::Str(self.host_key_db.display().to_string())),
            "Hostname" => Ok(V::Str(self.hostname.clone())),
            "IsConnected" => Ok(V::Bool(self.connected())),
            "KexMethods" => Ok(V::Str(if self.kex.is_empty() {
                russh::kex::ALL_KEX_ALGORITHMS.iter().map(|n| n.as_ref().to_string()).collect::<Vec<_>>().join(",")
            } else {
                self.kex.clone()
            })),
            "Password" => Ok(V::Str(self.password.clone())),
            "Port" => Ok(V::Int(self.port)),
            "PrivateKeyFile" => Ok(V::Str(self.private_key.clone())),
            "TryAllAgentKeys" => Ok(V::Bool(self.try_all_agent)),
            "Username" => Ok(V::Str(self.username.clone())),
            "RemoteFQDN" | "RemoteIdentString" | "RemoteIp" | "RemoteProduct" | "RemoteVersion" | "ServerCipherAlgorithms"
            | "ServerCompressionAlgorithms" | "ServerHostKeyAlgorithms" | "ServerKexAlgorithms" | "ServerMacAlgorithms" => {
                let i = self.server_info(shared)?;
                let software = i.ident.splitn(3, '-').nth(2).unwrap_or("").split(' ').next().unwrap_or("").to_string();
                let (product, version) = software.split_once('_').map(|(a, b)| (a.to_string(), b.to_string())).unwrap_or((software.clone(), String::new()));
                Ok(V::Str(match name {
                    "RemoteFQDN" => self.hostname.trim().to_string(),
                    "RemoteIdentString" => i.ident,
                    "RemoteIp" => i.ip,
                    "RemoteProduct" => product,
                    "RemoteVersion" => version,
                    "ServerCipherAlgorithms" => i.cipher,
                    "ServerCompressionAlgorithms" => i.compression,
                    "ServerHostKeyAlgorithms" => i.host_key,
                    "ServerKexAlgorithms" => i.kex,
                    _ => i.mac,
                }))
            }
            "FileSystemObject" => {
                let conn = self.need_conn()?;
                let sftp = match &self.sftp {
                    Some(s) => s.clone(),
                    None => {
                        let s = Arc::new(conn.block(shared, async {
                            let ch = conn.handle.channel_open_session().await.map_err(|e| format!("SFTP: {e}"))?;
                            ch.request_subsystem(true, "sftp").await.map_err(|e| format!("SFTP: {e}"))?;
                            russh_sftp::client::SftpSession::new(ch.into_stream()).await.map_err(|e| format!("SFTP: {e}"))
                        })?);
                        self.sftp = Some(s.clone());
                        s
                    }
                };
                let cwd = conn.block(shared, async { sftp.canonicalize(".").await.map_err(|e| format!("SFTP: {e}")) })?;
                Ok(V::Obj(VObj::new(Kind::Fs(Box::new(Fs { conn, sftp, cwd })))))
            }
            "PortForwards" | "RemoteForwards" => {
                let remote = name == "RemoteForwards";
                let items = if remote { self.remote_forwards.clone() } else { self.local_forwards.clone() };
                let link = FwdLink { slot: self.slot.clone(), remote: remote.then(|| self.remote_map.clone()) };
                Ok(V::Obj(VObj::new(Kind::Forwards { items, link })))
            }
            "AddChallengeResponse" => {
                self.before_connect(name)?;
                let re = regex::Regex::new(&arg(args, 0).text()).map_err(|e| msg(format!("AddChallengeResponse: ogiltigt reguljärt uttryck: {e}")))?;
                self.challenges.push((re, arg(args, 1).text()));
                Ok(V::Empty)
            }
            "Connect" => {
                self.connect(&arg(args, 0), shared)?;
                if arg(args, 1).missing() || arg(args, 1).truthy() {
                    self.all_forwards(true, shared);
                }
                Ok(V::Empty)
            }
            "Identify" => {
                if self.connected() {
                    return Err(msg("Connection.Identify: förbindelsen är redan upprättad"));
                }
                self.target(&arg(args, 0))?;
                self.identified = true;
                self.info = None;
                self.server_info(shared)?;
                Ok(V::Empty)
            }
            "Disconnect" => {
                self.disconnect(shared);
                Ok(V::Empty)
            }
            "CreateExec" => Ok(V::Obj(VObj::new(Kind::Exec(Box::new(Exec::new(self.need_conn()?)))))),
            "Exec" => {
                let mut e = Exec::new(self.need_conn()?);
                e.command = arg(args, 0).text();
                let wait = arg(args, 1).missing() || arg(args, 1).truthy();
                e.begin(wait, shared)?;
                Ok(V::Obj(VObj::new(Kind::Exec(Box::new(e)))))
            }
            "Shell" => {
                let mut e = Exec::new(self.need_conn()?);
                e.shell = true;
                e.use_pty = arg(args, 0).missing() || arg(args, 0).truthy();
                if !arg(args, 1).missing() {
                    e.terminal = arg(args, 1).text();
                }
                if !arg(args, 2).missing() {
                    e.rows = arg(args, 2).int();
                }
                if !arg(args, 3).missing() {
                    e.cols = arg(args, 3).int();
                }
                e.begin(false, shared)?;
                Ok(V::Obj(VObj::new(Kind::Exec(Box::new(e)))))
            }
            "GetConfigValue" => match arg(args, 0).text().trim().to_ascii_lowercase().as_str() {
                "enable fips mode" => Ok(V::Bool(false)),
                other => Err(msg(format!("GetConfigValue: okänt namn {other:?} (bara \"Enable FIPS Mode\" finns)"))),
            },
            "SetConfigValue" => Err(msg("SetConfigValue: inga inställningar kan ändras (som i VRALib)")),
            "SetPrivateKeyFile" => {
                self.before_connect(name)?;
                let path = arg(args, 0).text();
                if !path.is_empty() && !Path::new(&path).is_file() {
                    return Err(msg(format!("SetPrivateKeyFile: {path} finns inte")));
                }
                self.private_key = path;
                self.passphrase = arg(args, 1).text();
                Ok(V::Empty)
            }
            "StartAllForwards" | "StopAllForwards" => {
                if name == "StartAllForwards" {
                    self.need_conn()?;
                }
                self.all_forwards(name == "StartAllForwards", shared);
                Ok(V::Empty)
            }
            _ => Err(VErr::NotFound),
        }
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        // Vidarebefordringarnas uppgifter håller förbindelsen; stoppa dem först.
        let list: Vec<VObj> = lock(&self.local_forwards).drain(..).chain(lock(&self.remote_forwards).drain(..)).collect();
        for f in list {
            if let Kind::PortForward(pf) = &mut *f.lock() {
                pf.abort();
            }
        }
        lock(&self.slot).take();
        self.sftp = None;
        if let Some(c) = self.conn.take()
            && let Ok(c) = Arc::try_unwrap(c)
        {
            let SshConn { rt, handle } = c;
            rt.spawn(async move {
                let _ = handle.disconnect(russh::Disconnect::ByApplication, "", "").await;
            });
            rt.shutdown_timeout(Duration::from_millis(500));
        }
    }
}

async fn keyboard_interactive(
    session: &mut client::Handle<KeyCheck>,
    user: &str,
    password: &str,
    challenges: &[(regex::Regex, String)],
) -> Result<bool, String> {
    use russh::client::KeyboardInteractiveAuthResponse as K;
    let mut response = session.authenticate_keyboard_interactive_start(user, None::<String>).await.map_err(|e| e.to_string())?;
    for _ in 0..8 {
        match response {
            K::Success => return Ok(true),
            K::Failure { .. } => return Ok(false),
            K::InfoRequest { prompts, .. } => {
                let answers = prompts
                    .iter()
                    .map(|p| challenges.iter().find(|(re, _)| re.is_match(&p.prompt)).map_or_else(|| password.to_string(), |(_, a)| a.clone()))
                    .collect();
                response = session.authenticate_keyboard_interactive_respond(answers).await.map_err(|e| e.to_string())?;
            }
        }
    }
    Ok(false)
}

/// `Identify`: versionsraden och serverns KEXINIT (algoritmlistorna), utan att logga in.
async fn identify(
    host: &str,
    port: u16,
    proxy: Option<remotish_core::settings::ProxySettings>,
    fw_password: Option<String>,
) -> Result<ServerInfo, String> {
    let ip = tokio::net::lookup_host((host, port)).await.ok().and_then(|mut a| a.next()).map(|a| a.ip().to_string()).unwrap_or_default();
    let mut s = remotish_session::proxy::connect(host, port, proxy.as_ref(), fw_password.as_deref()).await?;
    let fut = async {
        s.write_all(b"SSH-2.0-Remotish_VRALib\r\n").await.map_err(|e| e.to_string())?;
        // Rader före versionsraden (banderoll) hoppas över.
        let mut line = Vec::new();
        let ident = loop {
            let b = s.read_u8().await.map_err(|e| format!("Servern stängde under versionsutbytet: {e}"))?;
            if b == b'\n' {
                let l = String::from_utf8_lossy(&line).trim_end_matches('\r').to_string();
                line.clear();
                if l.starts_with("SSH-") {
                    break l;
                }
            } else if line.len() < 8192 {
                line.push(b);
            }
        };
        let len = s.read_u32().await.map_err(|e| e.to_string())? as usize;
        if !(6..=256 * 1024).contains(&len) {
            return Err(format!("Ogiltigt paket från servern ({len} byte)"));
        }
        let mut pkt = vec![0u8; len];
        s.read_exact(&mut pkt).await.map_err(|e| e.to_string())?;
        let pad = pkt[0] as usize;
        let payload = pkt.get(1..len.saturating_sub(pad)).ok_or("Ogiltigt KEXINIT-paket")?;
        if payload.first() != Some(&20) {
            return Err("Servern skickade inget KEXINIT".into());
        }
        let lists = parse_name_lists(payload.get(17..).unwrap_or_default());
        let get = |i: usize| lists.get(i).cloned().unwrap_or_default();
        Ok::<_, String>(ServerInfo {
            ident,
            ip: String::new(),
            kex: get(0),
            host_key: get(1),
            cipher: get(2),
            mac: get(4),
            compression: get(6),
        })
    };
    let mut info = tokio::time::timeout(Duration::from_secs(20), fut).await.map_err(|_| format!("Tidsgräns vid Identify mot {host}:{port}"))??;
    info.ip = ip;
    Ok(info)
}

/// SSH:s `name-list`-fält (uint32 längd + text) efter varandra.
fn parse_name_lists(mut b: &[u8]) -> Vec<String> {
    let mut out = Vec::new();
    while b.len() >= 4 && out.len() < 10 {
        let n = u32::from_be_bytes([b[0], b[1], b[2], b[3]]) as usize;
        let Some(s) = b.get(4..4 + n) else { break };
        out.push(String::from_utf8_lossy(s).into_owned());
        b = &b[4 + n..];
    }
    out
}

// ---------------------------------------------------------------------------
// Agent (SSH2-agenten)
// ---------------------------------------------------------------------------

/// `AddKey` finns i hjälpen; `Keys`, `RemoveKey` och `RemoveAllKeys` är Remotish-tillägg för att
/// lista och ta bort nycklar.
const AGENT_METHODS: &[&str] = &["AddKey", "Keys", "RemoveAllKeys", "RemoveKey"];

/// `VRALib.Agent`: samma agent som appens SSH-sessioner (Pageant, OpenSSH-agenten eller
/// `SSH_AUTH_SOCK`), via `remotish_session::ssh::agent_client`.
fn agent_invoke(name: &str, args: &[V], shared: &Shared) -> R {
    let rt = runtime()?;
    let file = arg(args, 0).text();
    let pass = arg(args, 1).text();
    block_on(&rt, shared, async {
        let mut agent = remotish_session::ssh::agent_client().await?;
        let e = |e: russh::keys::Error| format!("SSH-agenten: {e}");
        match name {
            // AddKey(Filename, Passphrase): låser upp den privata nyckeln och lägger till den.
            "AddKey" => {
                let key = russh::keys::load_secret_key(&file, Some(pass.as_str()).filter(|p| !p.is_empty())).map_err(|x| format!("Kunde inte läsa nyckeln {file}: {x}"))?;
                agent.add_identity(&key, &[]).await.map_err(e)?;
                Ok(V::Empty)
            }
            // Keys: "typ SHA256:fingeravtryck kommentar" per nyckel.
            "Keys" => {
                let ids = agent.request_identities().await.map_err(e)?;
                Ok(V::List(
                    ids.iter()
                        .map(|id| {
                            let k = id.public_key();
                            V::Str(format!("{} {} {}", k.algorithm().as_str(), k.fingerprint(russh::keys::HashAlg::Sha256), id.comment()).trim_end().to_string())
                        })
                        .collect(),
                ))
            }
            // RemoveKey(Filename): nyckeln i filen (privat eller .pub) tas bort ur agenten.
            "RemoveKey" => {
                let public = match russh::keys::load_public_key(&file) {
                    Ok(k) => k,
                    Err(_) => russh::keys::load_secret_key(&file, Some(pass.as_str()).filter(|p| !p.is_empty())).map_err(|x| format!("Kunde inte läsa nyckeln {file}: {x}"))?.public_key().clone(),
                };
                agent.remove_identity(&public).await.map_err(e)?;
                Ok(V::Empty)
            }
            // En i taget: russh 0.65:s `remove_all_identities` skickar ett felaktigt paket.
            "RemoveAllKeys" => {
                for id in agent.request_identities().await.map_err(e)? {
                    agent.remove_identity(&id.public_key()).await.map_err(e)?;
                }
                Ok(V::Empty)
            }
            _ => Err(format!("Agent.{name} finns inte")),
        }
    })
}

// ---------------------------------------------------------------------------
// PortForwardObject och IPortForwardCollection
// ---------------------------------------------------------------------------

enum Running {
    /// Lokal (eller dynamisk) vidarebefordran: lyssnaruppgiften.
    Local(tokio::task::AbortHandle),
    /// Fjärrforward: adressen och porten på servern.
    Remote(String, u32),
}

#[derive(Default)]
struct PortForward {
    name: String,
    application: String,
    arguments: String,
    bind: String,
    dest: String,
    dynamic: bool,
    bound: u16,
    link: Option<FwdLink>,
    running: Option<(Running, Arc<SshConn>)>,
}

impl PortForward {
    /// (adress, port) ur `BindAddress` (`ip:port`, eller bara port).
    fn bind_addr(&self) -> Result<(String, u16), VErr> {
        let b = self.bind.trim();
        if b.is_empty() {
            return Err(msg("PortForwardObject: BindAddress saknas (ip:port)"));
        }
        let (ip, port) = match b.rsplit_once(':') {
            Some((ip, p)) => (ip.trim_matches(['[', ']']).to_string(), p),
            None => ("127.0.0.1".to_string(), b),
        };
        let port = port.trim().parse().map_err(|_| msg(format!("PortForwardObject: ogiltig BindAddress {b}")))?;
        Ok((if ip.is_empty() { "127.0.0.1".into() } else { ip }, port))
    }

    /// Målet; standard är `localhost:<bindport>`.
    fn dest_addr(&self, bind_port: u16) -> (String, u16) {
        if self.dest.trim().is_empty() {
            return ("localhost".into(), bind_port);
        }
        split_host_port(&self.dest, bind_port)
    }

    fn abort(&mut self) {
        if let Some((Running::Local(h), _)) = &self.running {
            h.abort();
        }
        self.running = None;
    }

    fn stop(&mut self, shared: &Shared) {
        match self.running.take() {
            Some((Running::Local(h), _)) => h.abort(),
            Some((Running::Remote(addr, port), conn)) => {
                if let Some(map) = self.link.as_ref().and_then(|l| l.remote.clone()) {
                    lock(&map).remove(&port);
                }
                let _ = conn.block(shared, async { conn.handle.cancel_tcpip_forward(addr, port).await.map_err(|e| e.to_string()) });
            }
            None => {}
        }
    }

    fn start(&mut self, shared: &Shared) -> Result<(), VErr> {
        if self.running.is_some() {
            return Ok(());
        }
        let link = self.link.clone().ok_or_else(|| msg("PortForwardObject: lägg till den i Connection.PortForwards eller RemoteForwards först"))?;
        let conn = lock(&link.slot).clone().filter(|c| !c.handle.is_closed()).ok_or_else(|| msg("PortForwardObject.Start: ingen förbindelse (anropa Connect först)"))?;
        let (ip, port) = self.bind_addr()?;
        match link.remote {
            Some(map) => {
                let (dh, dp) = self.dest_addr(port);
                let bound = conn.block(shared, async {
                    conn.handle.tcpip_forward(ip.clone(), u32::from(port)).await.map_err(|e| format!("Servern nekade fjärrforward {ip}:{port}: {e}"))
                })?;
                let bound = if bound == 0 { u32::from(port) } else { bound };
                lock(&map).insert(bound, (dh, dp));
                self.bound = u16::try_from(bound).unwrap_or(port);
                self.running = Some((Running::Remote(ip, bound), conn));
            }
            None => {
                let listener = conn.block(shared, async {
                    tokio::net::TcpListener::bind((ip.as_str(), port)).await.map_err(|e| format!("Kunde inte lyssna på {ip}:{port}: {e}"))
                })?;
                self.bound = listener.local_addr().map(|a| a.port()).unwrap_or(port);
                let (dh, dp) = self.dest_addr(self.bound);
                let dynamic = self.dynamic;
                let c = conn.handle.clone();
                let task = conn.rt.spawn(async move {
                    while let Ok((mut sock, peer)) = listener.accept().await {
                        let c = c.clone();
                        let (dh, dp) = (dh.clone(), dp);
                        tokio::spawn(async move {
                            let (host, port, reply) = if dynamic {
                                match remotish_session::ssh::socks_handshake(&mut sock).await {
                                    Ok((v, h, p)) => (h, p, Some(v)),
                                    Err(_) => return,
                                }
                            } else {
                                (dh, dp, None)
                            };
                            let ch = c.channel_open_direct_tcpip(host, u32::from(port), peer.ip().to_string(), u32::from(peer.port())).await;
                            if let Some(v) = &reply {
                                let ok = ch.is_ok();
                                let answer: &[u8] = match (v, ok) {
                                    (remotish_session::ssh::SocksVersion::V5, true) => &[5, 0, 0, 1, 0, 0, 0, 0, 0, 0],
                                    (remotish_session::ssh::SocksVersion::V5, false) => &[5, 5, 0, 1, 0, 0, 0, 0, 0, 0],
                                    (remotish_session::ssh::SocksVersion::V4, true) => &[0, 0x5A, 0, 0, 0, 0, 0, 0],
                                    (remotish_session::ssh::SocksVersion::V4, false) => &[0, 0x5B, 0, 0, 0, 0, 0, 0],
                                };
                                if sock.write_all(answer).await.is_err() {
                                    return;
                                }
                            }
                            if let Ok(ch) = ch {
                                let mut stream = ch.into_stream();
                                let _ = tokio::io::copy_bidirectional(&mut sock, &mut stream).await;
                            }
                        });
                    }
                });
                self.running = Some((Running::Local(task.abort_handle()), conn));
            }
        }
        self.launch_application()
    }

    /// Startar `Application` med `Arguments` när vidarebefordran lyssnar (portvidarebefordringens
    /// "Application"). I helhetstesternas bakgrundsläge
    /// (`REMOTISH_BACKGROUND_WINDOW=1`) startas programmet utan fönster.
    fn launch_application(&self) -> Result<(), VErr> {
        let app = self.application.trim();
        if app.is_empty() {
            return Ok(());
        }
        let mut cmd = std::process::Command::new(app);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            if !self.arguments.trim().is_empty() {
                cmd.raw_arg(self.arguments.replace("%PORT%", &self.bound.to_string()));
            }
            if std::env::var_os("REMOTISH_BACKGROUND_WINDOW").is_some_and(|v| v == "1") {
                cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
            }
        }
        #[cfg(not(windows))]
        cmd.args(self.arguments.replace("%PORT%", &self.bound.to_string()).split_whitespace());
        cmd.env("REMOTISH_FORWARD_PORT", self.bound.to_string());
        cmd.spawn().map(|_| ()).map_err(|e| msg(format!("PortForwardObject: kunde inte starta {app}: {e}")))
    }

    fn invoke(&mut self, name: &str, args: &[V], put: bool, shared: &Shared) -> R {
        let value = put_value(args);
        if put {
            match name {
                "Application" => self.application = value.text(),
                "Arguments" => self.arguments = value.text(),
                "BindAddress" => self.bind = value.text(),
                "DestinationAddress" => self.dest = value.text(),
                "DynamicForward" => self.dynamic = value.truthy(),
                "Name" => self.name = value.text(),
                _ => return Err(msg(format!("PortForwardObject.{name} är skrivskyddad"))),
            }
            return Ok(V::Empty);
        }
        match name {
            "Application" => Ok(V::Str(self.application.clone())),
            "Arguments" => Ok(V::Str(self.arguments.clone())),
            "BindAddress" => Ok(V::Str(self.bind.clone())),
            "DestinationAddress" => Ok(V::Str(if self.dest.is_empty() { self.bind_addr().map(|(_, p)| format!("localhost:{p}")).unwrap_or_default() } else { self.dest.clone() })),
            "DynamicForward" => Ok(V::Bool(self.dynamic)),
            "Name" => Ok(V::Str(self.name.clone())),
            "BoundPort" => Ok(V::Int(i64::from(self.bound))),
            "Start" => self.start(shared).map(|_| V::Empty),
            "Stop" => {
                self.stop(shared);
                Ok(V::Empty)
            }
            _ => Err(VErr::NotFound),
        }
    }
}

/// IPortForwardCollection: `Add(PortForwardObject)` (returnerar index), `Count`, `Item(i)`,
/// `Remove(i)`. Index är 0-baserade.
fn forwards_invoke(items: &ForwardList, link: &FwdLink, name: &str, args: &[V], shared: &Shared) -> R {
    let index = |i: i64, n: usize| usize::try_from(i).ok().filter(|i| *i < n).ok_or_else(|| msg(format!("Index {i} finns inte (0–{})", n.saturating_sub(1))));
    match name {
        "Count" => Ok(V::Int(lock(items).len() as i64)),
        "Item" => {
            let list = lock(items);
            let i = index(arg(args, 0).int(), list.len())?;
            Ok(V::Obj(list[i].clone()))
        }
        "Add" => {
            let Some(V::Obj(o)) = args.first() else { return Err(msg("Add: ett PortForwardObject behövs")) };
            match &mut *o.lock() {
                Kind::PortForward(pf) => pf.link = Some(link.clone()),
                _ => return Err(msg("Add: ett PortForwardObject behövs")),
            }
            let mut list = lock(items);
            list.push(o.clone());
            Ok(V::Int(list.len() as i64 - 1))
        }
        "Remove" => {
            let o = {
                let mut list = lock(items);
                let i = index(arg(args, 0).int(), list.len())?;
                list.remove(i)
            };
            o.forward(false, shared)?;
            Ok(V::Empty)
        }
        _ => Err(VErr::NotFound),
    }
}

// ---------------------------------------------------------------------------
// IRemoteExecute och ITextStream
// ---------------------------------------------------------------------------

/// Utdata och status för ett fjärrkommando (eller innehållet i en fil som läses).
#[derive(Default)]
struct Pipes {
    out: Vec<u8>,
    err: Vec<u8>,
    exit: Option<i64>,
    done: bool,
}

#[derive(Default)]
struct PipeShared {
    m: Mutex<Pipes>,
    cv: Condvar,
}

impl PipeShared {
    fn lock(&self) -> MutexGuard<'_, Pipes> {
        self.m.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn update(&self, f: impl FnOnce(&mut Pipes)) {
        f(&mut self.lock());
        self.cv.notify_all();
    }

    /// Väntar tills `ready` är sant, tidsgränsen löper ut (`false`) eller skriptet stoppas.
    fn wait(&self, shared: &Shared, timeout: Option<Duration>, mut ready: impl FnMut(&Pipes) -> bool) -> Result<bool, VErr> {
        let deadline = timeout.map(|t| Instant::now() + t);
        let mut g = self.lock();
        loop {
            if ready(&g) {
                return Ok(true);
            }
            if shared.stopped() {
                return Err(VErr::Stopped);
            }
            let mut slice = Duration::from_millis(50);
            if let Some(d) = deadline {
                let now = Instant::now();
                if now >= d {
                    return Ok(false);
                }
                slice = slice.min(d - now);
            }
            g = self.cv.wait_timeout(g, slice).unwrap_or_else(|e| e.into_inner()).0;
        }
    }
}

enum Input {
    Data(Vec<u8>),
    Eof,
}

struct Exec {
    conn: Arc<SshConn>,
    command: String,
    subsystem: String,
    shell: bool,
    use_pty: bool,
    terminal: String,
    rows: i64,
    cols: i64,
    forward_agent: bool,
    binary: bool,
    env: Vec<(String, String)>,
    pipes: Arc<PipeShared>,
    stdin: Option<tokio::sync::mpsc::UnboundedSender<Input>>,
    started: bool,
}

impl Exec {
    fn new(conn: Arc<SshConn>) -> Self {
        Self {
            conn,
            command: String::new(),
            subsystem: String::new(),
            shell: false,
            use_pty: true,
            terminal: "vt100".into(),
            rows: 24,
            cols: 80,
            forward_agent: false,
            binary: false,
            env: Vec::new(),
            pipes: Arc::new(PipeShared::default()),
            stdin: None,
            started: false,
        }
    }

    fn begin(&mut self, wait: bool, shared: &Shared) -> Result<(), VErr> {
        if self.started {
            return Err(msg("IRemoteExecute: kommandot har redan startats"));
        }
        if !self.shell && self.command.trim().is_empty() && self.subsystem.trim().is_empty() {
            return Err(msg("IRemoteExecute: Command eller Subsystem saknas"));
        }
        let conn = self.conn.clone();
        let channel = conn.block(shared, async {
            let ch = conn.handle.channel_open_session().await.map_err(|e| format!("Kunde inte öppna en kanal: {e}"))?;
            for (k, v) in &self.env {
                // Servern kan neka (OpenSSH AcceptEnv); som VRALib ignoreras det.
                let _ = ch.set_env(false, k.clone(), v.clone()).await;
            }
            if self.forward_agent {
                let _ = ch.agent_forward(false).await;
            }
            if self.use_pty {
                let (cols, rows) = (u32::try_from(self.cols).unwrap_or(80), u32::try_from(self.rows).unwrap_or(24));
                ch.request_pty(true, &self.terminal, cols, rows, 0, 0, &[]).await.map_err(|e| format!("Pseudoterminalen nekades: {e}"))?;
            }
            if self.shell {
                ch.request_shell(true).await.map_err(|e| format!("Skalet kunde inte startas: {e}"))?;
            } else if !self.subsystem.trim().is_empty() {
                ch.request_subsystem(true, self.subsystem.trim()).await.map_err(|e| format!("Delsystemet kunde inte startas: {e}"))?;
            } else {
                ch.exec(true, self.command.as_bytes()).await.map_err(|e| format!("Kommandot kunde inte startas: {e}"))?;
            }
            Ok(ch)
        })?;
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<Input>();
        let pipes = self.pipes.clone();
        conn.rt.spawn(async move {
            let mut channel = channel;
            let mut stdin_open = true;
            loop {
                tokio::select! {
                    m = channel.wait() => match m {
                        Some(russh::ChannelMsg::Data { data }) => pipes.update(|p| p.out.extend_from_slice(&data)),
                        Some(russh::ChannelMsg::ExtendedData { data, .. }) => pipes.update(|p| p.err.extend_from_slice(&data)),
                        Some(russh::ChannelMsg::ExitStatus { exit_status }) => pipes.update(|p| p.exit = Some(i64::from(exit_status))),
                        Some(russh::ChannelMsg::Close) | None => break,
                        Some(_) => {}
                    },
                    i = rx.recv(), if stdin_open => match i {
                        Some(Input::Data(b)) => {
                            if channel.data(&b[..]).await.is_err() {
                                stdin_open = false;
                            }
                        }
                        Some(Input::Eof) | None => {
                            stdin_open = false;
                            let _ = channel.eof().await;
                        }
                    },
                }
            }
            pipes.update(|p| p.done = true);
        });
        self.stdin = Some(tx);
        self.started = true;
        if wait {
            self.pipes.wait(shared, None, |p| p.done)?;
        }
        Ok(())
    }

    fn stream(&self, which: StreamSrc) -> V {
        V::Obj(VObj::new(Kind::Stream(Box::new(Stream::new(which)))))
    }

    fn invoke(&mut self, name: &str, args: &[V], put: bool, shared: &Shared) -> R {
        let value = put_value(args);
        if put {
            if self.started && matches!(name, "Command" | "Subsystem" | "UsePty" | "TerminalType") {
                return Err(msg(format!("IRemoteExecute.{name} kan bara ändras innan kommandot startats")));
            }
            match name {
                "BinaryMode" => self.binary = value.truthy(),
                "Columns" => self.cols = value.int(),
                "Rows" => self.rows = value.int(),
                "Command" => self.command = value.text(),
                "Subsystem" => self.subsystem = value.text(),
                "TerminalType" => self.terminal = value.text(),
                "UsePty" => self.use_pty = value.truthy(),
                "ForwardAgent" => self.forward_agent = value.truthy(),
                _ => return Err(msg(format!("IRemoteExecute.{name} är skrivskyddad"))),
            }
            return Ok(V::Empty);
        }
        match name {
            "BinaryMode" => Ok(V::Bool(self.binary)),
            "Columns" => Ok(V::Int(self.cols)),
            "Rows" => Ok(V::Int(self.rows)),
            "Command" => Ok(V::Str(self.command.clone())),
            "Subsystem" => Ok(V::Str(self.subsystem.clone())),
            "TerminalType" => Ok(V::Str(self.terminal.clone())),
            "UsePty" => Ok(V::Bool(self.use_pty)),
            "ForwardAgent" => Ok(V::Bool(self.forward_agent)),
            "ExitCode" => Ok(V::Int(self.pipes.lock().exit.unwrap_or(0))),
            "Status" => Ok(V::Int(i64::from(self.pipes.lock().done))),
            "StdOut" => Ok(self.stream(StreamSrc::Read(self.pipes.clone(), false))),
            "StdErr" => Ok(self.stream(StreamSrc::Read(self.pipes.clone(), true))),
            "StdIn" => match &self.stdin {
                Some(tx) => Ok(self.stream(StreamSrc::Stdin(tx.clone()))),
                None => Err(msg("IRemoteExecute.StdIn: kommandot har inte startats (Begin)")),
            },
            // BinIn = processens indata (skrivs), BinOut = dess utdata (läses), som StdIn/StdOut.
            "BinOut" => Ok(V::Obj(VObj::new(Kind::Bin(Box::new(BinStream::new(BinSrc::Read(self.pipes.clone()))))))),
            "BinIn" => match &self.stdin {
                Some(tx) => Ok(V::Obj(VObj::new(Kind::Bin(Box::new(BinStream::new(BinSrc::Stdin(tx.clone()))))))),
                None => Err(msg("IRemoteExecute.BinIn: kommandot har inte startats (Begin)")),
            },
            "Begin" => {
                let wait = arg(args, 0).missing() || arg(args, 0).truthy();
                self.begin(wait, shared)?;
                Ok(V::Empty)
            }
            "SetEnvironment" => {
                self.env.push((arg(args, 0).text(), arg(args, 1).text()));
                Ok(V::Empty)
            }
            "Wait" => {
                if self.started {
                    self.pipes.wait(shared, None, |p| p.done)?;
                }
                Ok(V::Empty)
            }
            _ => Err(VErr::NotFound),
        }
    }
}

enum StreamSrc {
    /// Läser `out` (false) eller `err` (true).
    Read(Arc<PipeShared>, bool),
    Stdin(tokio::sync::mpsc::UnboundedSender<Input>),
    /// En fjärrfil som skrivs vid `Close` (`CreateTextFile`/`OpenTextFile` för skrivning).
    /// `data` är UTF-8; den kodas med `encoding` (ContentEncoding) när filen skrivs.
    File { conn: Arc<SshConn>, sftp: Arc<russh_sftp::client::SftpSession>, path: String, data: Vec<u8>, closed: bool, encoding: i64 },
}

struct Stream {
    src: StreamSrc,
    timeout_ms: i64,
    timed_out: bool,
    line: i64,
    column: i64,
    /// `ReadUntil`: index för strängen som hittades (MatchIndex), -1 om ingen.
    last_match: i64,
}

/// Längden (i byte) av de första `n` tecknen i den giltiga UTF-8-början av `b`.
fn char_prefix(b: &[u8], n: usize) -> usize {
    let valid = match std::str::from_utf8(b) {
        Ok(s) => s,
        Err(e) => std::str::from_utf8(&b[..e.valid_up_to()]).unwrap_or_default(),
    };
    valid.char_indices().nth(n).map_or(valid.len(), |(i, _)| i)
}

impl Stream {
    fn new(src: StreamSrc) -> Self {
        Self { src, timeout_ms: -1, timed_out: false, line: 1, column: 1, last_match: -1 }
    }

    fn timeout(&self) -> Option<Duration> {
        (self.timeout_ms >= 0).then(|| Duration::from_millis(self.timeout_ms as u64))
    }

    fn reader(&self) -> Result<(Arc<PipeShared>, bool), VErr> {
        match &self.src {
            StreamSrc::Read(p, err) => Ok((p.clone(), *err)),
            _ => Err(msg("ITextStream: strömmen är öppen för skrivning")),
        }
    }

    /// Väntar tills `ready(buffert, slut)` är sant; tar sedan ut `take(buffert, slut)` byte.
    fn read(
        &mut self,
        shared: &Shared,
        ready: impl Fn(&[u8], bool) -> bool,
        take: impl Fn(&[u8], bool, bool) -> Option<(usize, usize)>,
    ) -> Result<String, VErr> {
        let (p, err) = self.reader()?;
        let ok = p.wait(shared, self.timeout(), |g| ready(if err { &g.err } else { &g.out }, g.done))?;
        self.timed_out = !ok;
        let mut g = p.lock();
        let done = g.done;
        let buf = if err { &mut g.err } else { &mut g.out };
        // (antal byte som returneras, antal byte som tas bort)
        let Some((ret, consume)) = take(buf, done, ok) else { return Ok(String::new()) };
        let text = String::from_utf8_lossy(&buf[..ret]).into_owned();
        let consumed = String::from_utf8_lossy(&buf[..consume]).into_owned();
        buf.drain(..consume);
        for c in consumed.chars() {
            if c == '\n' {
                self.line += 1;
                self.column = 1;
            } else {
                self.column += 1;
            }
        }
        Ok(text)
    }

    fn write(&mut self, data: &str) -> Result<(), VErr> {
        match &mut self.src {
            StreamSrc::Stdin(tx) => tx.send(Input::Data(data.as_bytes().to_vec())).map_err(|_| msg("ITextStream: fjärrprocessen tar inte emot mer indata")),
            StreamSrc::File { data: buf, closed: false, .. } => {
                buf.extend_from_slice(data.as_bytes());
                Ok(())
            }
            StreamSrc::File { .. } => Err(msg("ITextStream: filen är stängd")),
            StreamSrc::Read(..) => Err(msg("ITextStream: strömmen är öppen för läsning")),
        }
    }

    fn invoke(&mut self, name: &str, args: &[V], put: bool, shared: &Shared) -> R {
        if put {
            return match name {
                "ReadTimeOut" => {
                    self.timeout_ms = put_value(args).int().max(-1);
                    Ok(V::Empty)
                }
                _ => Err(msg(format!("ITextStream.{name} är skrivskyddad"))),
            };
        }
        match name {
            "ReadTimeOut" => Ok(V::Int(self.timeout_ms)),
            "LastReadTimedOut" => Ok(V::Bool(self.timed_out)),
            "Line" => Ok(V::Int(self.line)),
            "Column" => Ok(V::Int(self.column)),
            "AtEndOfStream" => {
                let (p, err) = self.reader()?;
                p.wait(shared, self.timeout(), |g| g.done || !(if err { &g.err } else { &g.out }).is_empty())?;
                let g = p.lock();
                Ok(V::Bool(g.done && (if err { &g.err } else { &g.out }).is_empty()))
            }
            "AtEndOfLine" => {
                let (p, err) = self.reader()?;
                p.wait(shared, self.timeout(), |g| g.done || !(if err { &g.err } else { &g.out }).is_empty())?;
                let g = p.lock();
                let b = if err { &g.err } else { &g.out };
                Ok(V::Bool(b.is_empty() || b[0] == b'\n' || b.starts_with(b"\r\n")))
            }
            "Read" | "Skip" => {
                let n = arg(args, 0).int().max(0) as usize;
                let t = self.read(
                    shared,
                    |b, done| done || char_prefix(b, n) >= n.min(b.len()) && String::from_utf8_lossy(b).chars().count() >= n,
                    |b, _, _| {
                        let k = char_prefix(b, n);
                        Some((k, k))
                    },
                )?;
                Ok(if name == "Read" { V::Str(t) } else { V::Empty })
            }
            "ReadAll" => Ok(V::Str(self.read(shared, |_, done| done, |b, _, _| Some((b.len(), b.len())))?)),
            "ReadLine" | "SkipLine" => {
                let t = self.read(
                    shared,
                    |b, done| done || b.contains(&b'\n'),
                    |b, done, ok| match b.iter().position(|c| *c == b'\n') {
                        Some(i) => Some((if i > 0 && b[i - 1] == b'\r' { i - 1 } else { i }, i + 1)),
                        None if done && ok => Some((b.len(), b.len())),
                        None => None,
                    },
                )?;
                Ok(if name == "ReadLine" { V::Str(t) } else { V::Empty })
            }
            "ReadUntil" => {
                // (fält, [MatchIndex]) eller (s1, s2, …, [MatchIndex]). MatchIndex är en 0-baserad
                // utparameter; skriptmotorn skriver tillbaka `last_match` (se vbs/objects.rs, runtime.rs).
                let pats: Vec<String> = match args.first() {
                    Some(V::List(l)) => l.iter().map(V::text).collect(),
                    _ => args.iter().filter(|a| matches!(a, V::Str(_))).map(V::text).collect(),
                };
                if pats.iter().all(|p| p.is_empty()) {
                    return Err(msg("ReadUntil: inga strängar att vänta på"));
                }
                // (start, slut, index) för den träff som slutar först.
                let find = |b: &[u8]| -> Option<(usize, usize, usize)> {
                    pats.iter()
                        .enumerate()
                        .filter(|(_, p)| !p.is_empty())
                        .filter_map(|(k, p)| b.windows(p.len()).position(|w| w == p.as_bytes()).map(|i| (i, i + p.len(), k)))
                        .min_by_key(|(i, end, _)| (*end, *i))
                };
                let hit = std::cell::Cell::new(-1i64);
                let t = self.read(
                    shared,
                    |b, done| done || find(b).is_some(),
                    |b, _, _| {
                        find(b).map(|(i, e, k)| {
                            hit.set(k as i64);
                            (i, e)
                        })
                    },
                )?;
                self.last_match = hit.get();
                Ok(V::Str(t))
            }
            "Write" => {
                self.write(&arg(args, 0).text())?;
                Ok(V::Empty)
            }
            "WriteLine" => {
                self.write(&format!("{}\n", arg(args, 0).text()))?;
                Ok(V::Empty)
            }
            "WriteBlankLines" => {
                self.write(&"\n".repeat(arg(args, 0).int().max(0) as usize))?;
                Ok(V::Empty)
            }
            "Close" => {
                match &mut self.src {
                    StreamSrc::Stdin(tx) => {
                        let _ = tx.send(Input::Eof);
                    }
                    StreamSrc::File { conn, sftp, path, data, closed, encoding } if !*closed => {
                        *closed = true;
                        let bytes = encode_text(&String::from_utf8_lossy(data), *encoding).map_err(VErr::Msg)?;
                        data.clear();
                        let (sftp, path) = (sftp.clone(), path.clone());
                        conn.block(shared, async move { write_file(&sftp, &path, &bytes).await })?;
                    }
                    _ => {}
                }
                Ok(V::Empty)
            }
            _ => Err(VErr::NotFound),
        }
    }
}

// ---------------------------------------------------------------------------
// IFileSystemObject (SFTP)
// ---------------------------------------------------------------------------

struct Fs {
    conn: Arc<SshConn>,
    sftp: Arc<russh_sftp::client::SftpSession>,
    cwd: String,
}

fn sftp_err(e: russh_sftp::client::error::Error) -> String {
    format!("SFTP: {e}")
}

async fn write_file(sftp: &russh_sftp::client::SftpSession, path: &str, data: &[u8]) -> Result<(), String> {
    let mut f = sftp.create(path).await.map_err(sftp_err)?;
    f.write_all(data).await.map_err(|e| format!("SFTP: {e}"))?;
    f.shutdown().await.map_err(|e| format!("SFTP: {e}"))?;
    Ok(())
}

async fn read_file(sftp: &russh_sftp::client::SftpSession, path: &str) -> Result<Vec<u8>, String> {
    let mut f = sftp.open(path).await.map_err(|e| format!("{path}: {}", sftp_err(e)))?;
    let mut data = Vec::new();
    f.read_to_end(&mut data).await.map_err(|e| format!("SFTP: {e}"))?;
    Ok(data)
}

async fn is_dir(sftp: &russh_sftp::client::SftpSession, path: &str) -> Option<bool> {
    sftp.metadata(path).await.ok().map(|m| m.is_dir())
}

/// `*` och `?` i ett filnamn.
fn wildcard(pattern: &str, name: &str) -> bool {
    fn m(p: &[char], n: &[char]) -> bool {
        match (p.first(), n.first()) {
            (None, None) => true,
            (Some('*'), _) => m(&p[1..], n) || (!n.is_empty() && m(p, &n[1..])),
            (Some('?'), Some(_)) => m(&p[1..], &n[1..]),
            (Some(a), Some(b)) if a.eq_ignore_ascii_case(b) => m(&p[1..], &n[1..]),
            _ => false,
        }
    }
    m(&pattern.chars().collect::<Vec<_>>(), &name.chars().collect::<Vec<_>>())
}

fn has_wildcard(s: &str) -> bool {
    s.contains('*') || s.contains('?')
}

fn remote_name(p: &str) -> &str {
    p.rsplit('/').next().unwrap_or(p)
}

fn remote_parent(p: &str) -> &str {
    match p.rfind('/') {
        Some(0) => "/",
        Some(i) => &p[..i],
        None => ".",
    }
}

impl Fs {
    fn abs(&self, p: &str) -> String {
        let p = p.trim();
        if p.starts_with('/') {
            p.to_string()
        } else if p.is_empty() || p == "." {
            self.cwd.clone()
        } else {
            format!("{}/{}", self.cwd.trim_end_matches('/'), p.trim_start_matches("./"))
        }
    }

    fn block<T>(&self, shared: &Shared, fut: impl Future<Output = Result<T, String>>) -> Result<T, VErr> {
        self.conn.block(shared, fut)
    }

    fn remote(&self) -> Remote {
        Remote { conn: self.conn.clone(), sftp: self.sftp.clone() }
    }

    fn invoke(&mut self, name: &str, args: &[V], shared: &Shared) -> R {
        let a0 = self.abs(&arg(args, 0).text());
        let sftp = self.sftp.clone();
        match name {
            "ChangeDirectory" => {
                let p = self.block(shared, async {
                    let p = sftp.canonicalize(&a0).await.map_err(|e| format!("{a0}: {}", sftp_err(e)))?;
                    match is_dir(&sftp, &p).await {
                        Some(true) => Ok(p),
                        _ => Err(format!("{a0} är ingen mapp")),
                    }
                })?;
                self.cwd = p;
                Ok(V::Empty)
            }
            "CreateFolder" => self.block(shared, async { sftp.create_dir(&a0).await.map_err(|e| format!("{a0}: {}", sftp_err(e))) }).map(|_| V::Empty),
            "DeleteFile" => self.block(shared, async { sftp.remove_file(&a0).await.map_err(|e| format!("{a0}: {}", sftp_err(e))) }).map(|_| V::Empty),
            "DeleteFolder" => {
                let force = arg(args, 1).truthy();
                self.block(shared, async { delete_tree(&sftp, &a0, force).await }).map(|_| V::Empty)
            }
            "FileExists" => Ok(V::Bool(self.block(shared, async { Ok(is_dir(&sftp, &a0).await == Some(false)) })?)),
            "FolderExists" => Ok(V::Bool(self.block(shared, async { Ok(is_dir(&sftp, &a0).await == Some(true)) })?)),
            "GetTempFolder" => {
                let create = arg(args, 0).truthy();
                let p = self.block(shared, async {
                    let base = "/tmp".to_string();
                    if !create {
                        return Ok(base);
                    }
                    let n = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
                    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
                    let seq = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    let p = format!("{base}/vralib-{n:x}-{:x}-{seq}", std::process::id());
                    sftp.create_dir(&p).await.map_err(sftp_err)?;
                    Ok(p)
                })?;
                Ok(V::Str(p))
            }
            "MoveFile" | "MoveFolder" => {
                let to = self.abs(&arg(args, 1).text());
                let overwrite = arg(args, 2).truthy();
                self.block(shared, async {
                    let target = match is_dir(&sftp, &to).await {
                        Some(true) if name == "MoveFile" => format!("{}/{}", to.trim_end_matches('/'), remote_name(&a0)),
                        _ => to.clone(),
                    };
                    if is_dir(&sftp, &target).await.is_some() {
                        if !overwrite {
                            return Err(format!("{target} finns redan"));
                        }
                        if name == "MoveFile" {
                            sftp.remove_file(&target).await.map_err(sftp_err)?;
                        } else {
                            delete_tree(&sftp, &target, true).await?;
                        }
                    }
                    sftp.rename(&a0, &target).await.map_err(|e| format!("{a0} → {target}: {}", sftp_err(e)))
                })
                .map(|_| V::Empty)
            }
            "Get" => {
                let local = PathBuf::from(arg(args, 1).text());
                let n = self.block(shared, async {
                    let files: Vec<String> = if has_wildcard(remote_name(&a0)) {
                        let dir = remote_parent(&a0).to_string();
                        let pat = remote_name(&a0).to_string();
                        let list = sftp.read_dir(&dir).await.map_err(|e| format!("{dir}: {}", sftp_err(e)))?;
                        list.filter(|e| !e.file_type().is_dir() && wildcard(&pat, &e.file_name()))
                            .map(|e| format!("{}/{}", dir.trim_end_matches('/'), e.file_name()))
                            .collect()
                    } else {
                        vec![a0.clone()]
                    };
                    if files.is_empty() {
                        return Err(format!("Inga filer matchar {a0}"));
                    }
                    let into_dir = local.is_dir() || files.len() > 1;
                    for f in &files {
                        let data = read_file(&sftp, f).await?;
                        let target = if into_dir { local.join(remote_name(f)) } else { local.clone() };
                        std::fs::write(&target, data).map_err(|e| format!("{}: {e}", target.display()))?;
                    }
                    Ok(files.len())
                })?;
                Ok(V::Int(n as i64))
            }
            "Put" => {
                let src = arg(args, 0).text();
                let to = self.abs(&arg(args, 1).text());
                let local = PathBuf::from(&src);
                let files: Vec<PathBuf> = match local.file_name().map(|n| n.to_string_lossy().into_owned()) {
                    Some(n) if has_wildcard(&n) => {
                        let dir = local.parent().filter(|d| !d.as_os_str().is_empty()).map(Path::to_path_buf).unwrap_or_else(|| PathBuf::from("."));
                        std::fs::read_dir(&dir)
                            .map_err(|e| msg(format!("{}: {e}", dir.display())))?
                            .flatten()
                            .filter(|e| e.path().is_file() && wildcard(&n, &e.file_name().to_string_lossy()))
                            .map(|e| e.path())
                            .collect()
                    }
                    _ => vec![local.clone()],
                };
                if files.is_empty() {
                    return Err(msg(format!("Inga filer matchar {src}")));
                }
                let n = files.len();
                self.block(shared, async {
                    let into_dir = is_dir(&sftp, &to).await == Some(true) || files.len() > 1;
                    for f in &files {
                        let data = std::fs::read(f).map_err(|e| format!("{}: {e}", f.display()))?;
                        let name = f.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                        let target = if into_dir { format!("{}/{name}", to.trim_end_matches('/')) } else { to.clone() };
                        write_file(&sftp, &target, &data).await?;
                    }
                    Ok(())
                })?;
                Ok(V::Int(n as i64))
            }
            // CreateTextFile(sökväg, [skriv över], [kodning]); OpenTextFile(sökväg, [läge = 1 läsa |
            // 2 skriva | 8 lägga till], [skapa], [kodning]).
            "CreateTextFile" | "CreateBinaryFile" => {
                let overwrite = arg(args, 1).truthy();
                let exists = self.block(shared, async { Ok(is_dir(&sftp, &a0).await) })?;
                if exists.is_some() && !overwrite {
                    return Err(msg(format!("{a0} finns redan")));
                }
                if name == "CreateTextFile" {
                    text_stream(&self.remote(), &a0, 2, true, &arg(args, 2), shared)
                } else {
                    binary_stream(&self.remote(), &a0, 2, true, shared)
                }
            }
            "OpenTextFile" | "OpenBinaryFile" => {
                let mode = if arg(args, 1).missing() { 1 } else { arg(args, 1).int() };
                let create = arg(args, 2).truthy();
                if name == "OpenTextFile" {
                    text_stream(&self.remote(), &a0, mode, create, &arg(args, 3), shared)
                } else {
                    binary_stream(&self.remote(), &a0, mode, create, shared)
                }
            }
            "Stat" | "LStat" => {
                let attrs = self.block(shared, async {
                    if name == "LStat" { sftp.symlink_metadata(&a0).await } else { sftp.metadata(&a0).await }.map_err(|e| format!("{a0}: {}", sftp_err(e)))
                })?;
                Ok(V::Obj(VObj::new(Kind::FileInfo(Box::new(FileInfo { attrs })))))
            }
            "SetStat" => set_stat(&self.remote(), &a0, &arg(args, 1), shared).map(|_| V::Empty),
            "GetFile" | "GetFolder" => {
                let folder = name == "GetFolder";
                let attrs = self.block(shared, async { sftp.metadata(&a0).await.map_err(|e| format!("{a0}: {}", sftp_err(e))) })?;
                if attrs.is_dir() != folder {
                    return Err(msg(format!("{a0} är {}", if folder { "ingen mapp" } else { "en mapp" })));
                }
                Ok(file_obj(&self.remote(), a0, folder, Some(attrs)))
            }
            "GetDrive" => drive(&self.remote(), &a0, shared),
            "Drives" => Ok(V::List(vec![drive(&self.remote(), "/", shared)?])),
            "CopyFile" => {
                let to = self.abs(&arg(args, 1).text());
                let overwrite = arg(args, 2).truthy();
                Ok(V::Int(self.block(shared, async { copy_files(&sftp, &a0, &to, overwrite).await })? as i64))
            }
            "CopyFolder" => {
                let to = self.abs(&arg(args, 1).text());
                let overwrite = arg(args, 2).truthy();
                self.block(shared, async { copy_folder(&sftp, &a0, &to, overwrite).await }).map(|_| V::Empty)
            }
            "HashFile" => {
                let algs = arg(args, 1).text();
                let data = self.block(shared, async { read_file(&sftp, &a0).await })?;
                hash_hex(&data, &algs).map(V::Str).map_err(VErr::Msg)
            }
            _ => Err(VErr::NotFound),
        }
    }
}

/// Tar bort en mapp; med `force` även innehållet.
async fn delete_tree(sftp: &russh_sftp::client::SftpSession, path: &str, force: bool) -> Result<(), String> {
    if force {
        let mut stack = vec![(path.to_string(), false)];
        while let Some((dir, visited)) = stack.pop() {
            if visited {
                sftp.remove_dir(&dir).await.map_err(|e| format!("{dir}: {}", sftp_err(e)))?;
                continue;
            }
            stack.push((dir.clone(), true));
            let list = sftp.read_dir(&dir).await.map_err(|e| format!("{dir}: {}", sftp_err(e)))?;
            for e in list {
                let p = format!("{}/{}", dir.trim_end_matches('/'), e.file_name());
                if e.file_type().is_dir() {
                    stack.push((p, false));
                } else {
                    sftp.remove_file(&p).await.map_err(|e| format!("{p}: {}", sftp_err(e)))?;
                }
            }
        }
        Ok(())
    } else {
        sftp.remove_dir(path).await.map_err(|e| format!("{path}: {}", sftp_err(e)))
    }
}

/// Objekt som Python-skriptet håller (handtag → objekt), per skripttråd.
#[derive(Default)]
pub(crate) struct Handles {
    next: u64,
    objs: HashMap<u64, VObj>,
}

impl Handles {
    pub fn add(&mut self, o: VObj) -> u64 {
        self.next += 1;
        self.objs.insert(self.next, o);
        self.next
    }

    pub fn get(&self, h: u64) -> Option<VObj> {
        self.objs.get(&h).cloned()
    }

    pub fn clear(&mut self) {
        self.objs.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_port_forms() {
        assert_eq!(split_host_port("srv", 22), ("srv".into(), 22));
        assert_eq!(split_host_port("admin@srv:2222", 22), ("srv".into(), 2222));
        assert_eq!(split_host_port("ssh://u@[::1]:2200/", 22), ("::1".into(), 2200));
        assert_eq!(split_host_port("fe80::1", 22), ("fe80::1".into(), 22));
    }

    #[test]
    fn kexinit_name_lists() {
        let mut b = Vec::new();
        for s in ["curve25519-sha256,ecdh-sha2-nistp256", "ssh-ed25519", "aes128-ctr", "aes128-ctr", "hmac-sha2-256"] {
            b.extend_from_slice(&(s.len() as u32).to_be_bytes());
            b.extend_from_slice(s.as_bytes());
        }
        let l = parse_name_lists(&b);
        assert_eq!(l.len(), 5);
        assert_eq!(l[0], "curve25519-sha256,ecdh-sha2-nistp256");
        assert_eq!(l[4], "hmac-sha2-256");
    }

    #[test]
    fn wildcards_and_paths() {
        assert!(wildcard("*.TXT", "rapport.txt"));
        assert!(wildcard("a?c*", "abcdef"));
        assert!(!wildcard("*.log", "x.txt"));
        assert_eq!(remote_parent("/home/u/a.txt"), "/home/u");
        assert_eq!(remote_parent("/a"), "/");
        assert_eq!(char_prefix("åäö".as_bytes(), 2), 4);
    }

    #[test]
    fn public_key_formats_and_lookup() {
        let dir = std::env::temp_dir().join(format!("remotish-vralib-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let b64 = "AAAAC3NzaC1lZDI1NTE5AAAAIJdD7y3aLq454yWBdwLWbieU1ebz9/cu7/QEXn9OIeZJ";
        let openssh = dir.join("a.pub");
        std::fs::write(&openssh, format!("ssh-ed25519 {b64} kommentar med mellanslag\n")).unwrap();
        let rfc = dir.join("b.pub");
        std::fs::write(&rfc, format!("---- BEGIN SSH2 PUBLIC KEY ----\r\nComment: \"en \\\r\nlång\"\r\n{}\r\n{}\r\n---- END SSH2 PUBLIC KEY ----\r\n", &b64[..40], &b64[40..])).unwrap();
        let want = format!("ssh-ed25519 {b64}");
        assert_eq!(read_public_key(&openssh).unwrap(), want);
        assert_eq!(read_public_key(&rfc).unwrap(), want);
        let db = dir.join("known_hosts");
        let _ = std::fs::remove_file(&db);
        add_key(&db, "Router1:2222", "10.0.0.1", &openssh).unwrap();
        assert_eq!(lookup_key(&db, "router1", 2222, &want), KeyStatus::Known);
        assert_eq!(lookup_key(&db, "10.0.0.1", 22, &want), KeyStatus::Known);
        assert_eq!(lookup_key(&db, "router1", 22, &want), KeyStatus::Unknown);
        assert_eq!(lookup_key(&db, "router1", 2222, "ssh-ed25519 AAAA"), KeyStatus::Mismatch);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
