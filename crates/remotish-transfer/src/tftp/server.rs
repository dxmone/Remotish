//! Asynkron TFTP-server baserad på tokio.

use std::collections::HashMap;
use std::io;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use tokio::fs::File;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UdpSocket;
use tokio::sync::{mpsc, oneshot};
use tokio::task::{JoinHandle, JoinSet};
use tokio::time::{Instant, timeout_at};

use super::packet::{ErrorCode, Mode, Packet, from_netascii, to_netascii};
use super::path::{PathError, resolve_path};

/// Största blockstorlek enligt RFC 2348.
const MAX_BLKSIZE: u16 = 65464;
const DEFAULT_BLKSIZE: usize = 512;

/// Serverinställningar.
#[derive(Debug, Clone)]
pub struct TftpConfig {
    /// Katalog som serveras. Inget utanför den kan läsas eller skrivas.
    pub root: PathBuf,
    /// Adress att lyssna på, t.ex. `0.0.0.0:69` (port 0 = valfri ledig port).
    pub bind: SocketAddr,
    /// Tillåt uppladdning (WRQ).
    pub allow_write: bool,
    /// Tillåt att uppladdning skriver över befintliga filer.
    pub allow_overwrite: bool,
    /// Tid att vänta på svar innan omsändning (kan ändras av klientens `timeout`-option).
    pub timeout: Duration,
    /// Antal omsändningar innan överföringen avbryts.
    pub retries: u32,
    /// Högsta blockstorlek servern accepterar via `blksize`.
    pub max_block_size: u16,
    /// Kör alla överföringar från lyssnarporten i stället för en ny port per
    /// överföring (RFC 1350-beteendet). Behövs bakom NAT/brandväggar och
    /// UDP-proxyer (t.ex. Docker Desktop) som bara släpper igenom svar från
    /// den port klienten skickade till. De flesta klienter klarar båda lägena.
    pub single_port: bool,
}

impl TftpConfig {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self {
            root: root.into(),
            bind: SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), 69),
            allow_write: true,
            allow_overwrite: true,
            timeout: Duration::from_secs(3),
            retries: 5,
            max_block_size: MAX_BLKSIZE,
            single_port: false,
        }
    }
}

/// Händelser som servern rapporterar (t.ex. till en logg i UI:t).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TftpEvent {
    TransferStarted {
        peer: SocketAddr,
        file: String,
        write: bool,
    },
    TransferCompleted {
        peer: SocketAddr,
        file: String,
        write: bool,
        bytes: u64,
    },
    TransferFailed {
        peer: SocketAddr,
        file: String,
        write: bool,
        error: String,
    },
    RequestRejected {
        peer: SocketAddr,
        file: String,
        reason: String,
    },
}

/// Startar TFTP-servrar.
pub struct TftpServer;

impl TftpServer {
    /// Binder socketen och startar servern i bakgrunden.
    pub async fn start(config: TftpConfig) -> io::Result<TftpServerHandle> {
        let root = tokio::fs::canonicalize(&config.root).await?;
        if !tokio::fs::metadata(&root).await?.is_dir() {
            return Err(io::Error::new(
                io::ErrorKind::NotADirectory,
                "TFTP-roten är ingen katalog",
            ));
        }
        let socket = UdpSocket::bind(config.bind).await?;
        let local_addr = socket.local_addr()?;
        let (shutdown_tx, shutdown_rx) = oneshot::channel();
        let (event_tx, event_rx) = mpsc::unbounded_channel();
        let inner = Arc::new(Inner {
            root,
            config,
            events: event_tx,
            listen_ip: local_addr.ip(),
        });
        let task = tokio::spawn(serve(socket, inner, shutdown_rx));
        Ok(TftpServerHandle {
            local_addr,
            shutdown: Some(shutdown_tx),
            task: Some(task),
            events: Some(event_rx),
        })
    }
}

/// Handtag till en körande server. Servern stoppas med [`TftpServerHandle::stop`]
/// eller när handtaget släpps.
pub struct TftpServerHandle {
    local_addr: SocketAddr,
    shutdown: Option<oneshot::Sender<()>>,
    task: Option<JoinHandle<()>>,
    events: Option<mpsc::UnboundedReceiver<TftpEvent>>,
}

impl TftpServerHandle {
    /// Adressen servern faktiskt lyssnar på (användbart med port 0).
    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    /// Tar över händelsekanalen (kan bara göras en gång).
    pub fn take_events(&mut self) -> Option<mpsc::UnboundedReceiver<TftpEvent>> {
        self.events.take()
    }

    /// Stoppar servern och alla pågående överföringar och väntar tills de avslutats.
    pub async fn stop(mut self) {
        if let Some(tx) = self.shutdown.take() {
            let _ = tx.send(());
        }
        if let Some(task) = self.task.take() {
            let _ = task.await;
        }
    }
}

impl Drop for TftpServerHandle {
    fn drop(&mut self) {
        if let Some(tx) = self.shutdown.take() {
            let _ = tx.send(());
        }
    }
}

struct Inner {
    root: PathBuf,
    config: TftpConfig,
    events: mpsc::UnboundedSender<TftpEvent>,
    listen_ip: IpAddr,
}

impl Inner {
    fn emit(&self, ev: TftpEvent) {
        let _ = self.events.send(ev);
    }
}

async fn serve(socket: UdpSocket, inner: Arc<Inner>, mut shutdown: oneshot::Receiver<()>) {
    let socket = Arc::new(socket);
    let mut transfers = JoinSet::new();
    // Aktiva överföringar i enportsläge: klientadress -> kanal till överföringen.
    let mut active: HashMap<SocketAddr, mpsc::Sender<Vec<u8>>> = HashMap::new();
    let mut buf = vec![0u8; 65536];
    loop {
        tokio::select! {
            _ = &mut shutdown => break,
            Some(done) = transfers.join_next(), if !transfers.is_empty() => {
                if let Ok(peer) = done {
                    active.remove(&peer);
                }
            }
            res = socket.recv_from(&mut buf) => {
                let (n, peer) = match res {
                    Ok(v) => v,
                    // T.ex. ICMP port unreachable på Windows (WSAECONNRESET): fortsätt.
                    Err(_) => continue,
                };
                if let Some(tx) = active.get(&peer) {
                    let is_request = n >= 2 && matches!(u16::from_be_bytes([buf[0], buf[1]]), 1 | 2);
                    if !is_request {
                        // Paket till pågående överföring; fullt/stängt = släng (UDP).
                        let _ = tx.try_send(buf[..n].to_vec());
                        continue;
                    }
                }
                let packet = match Packet::parse(&buf[..n]) {
                    Ok(p) => p,
                    Err(e) => {
                        let code = if matches!(e, super::PacketError::UnsupportedMode(_)) {
                            ErrorCode::IllegalOperation
                        } else {
                            ErrorCode::NotDefined
                        };
                        let _ = socket.send_to(&Packet::error(code, e.to_string()).encode(), peer).await;
                        continue;
                    }
                };
                match packet {
                    Packet::Rrq { .. } | Packet::Wrq { .. } => {
                        if active.contains_key(&peer) {
                            // Omsänd begäran för en överföring som redan pågår.
                            continue;
                        }
                        let (tx, rx) = mpsc::channel(64);
                        // Registreras även i RFC-läge så att omsända begäranden inte
                        // startar dubbla överföringar (kanalen används då inte).
                        active.insert(peer, tx);
                        let link = inner
                            .config
                            .single_port
                            .then(|| Link::Shared { socket: socket.clone(), peer, rx });
                        let inner = inner.clone();
                        transfers.spawn(async move { run_transfer(inner, peer, packet, link).await });
                    }
                    _ => {
                        let err = Packet::error(ErrorCode::UnknownTransferId, "okänt överförings-ID");
                        let _ = socket.send_to(&err.encode(), peer).await;
                    }
                }
            }
        }
    }
    transfers.shutdown().await;
}

/// Fel under en överföring.
#[derive(Debug)]
enum TransferError {
    /// Fel som ska rapporteras till klienten med ett ERROR-paket.
    Reply(ErrorCode, String),
    /// Klienten skickade ERROR.
    Remote(u16, String),
    Timeout,
    Io(io::Error),
}

impl std::fmt::Display for TransferError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            TransferError::Reply(code, msg) => write!(f, "{msg} (kod {})", *code as u16),
            TransferError::Remote(code, msg) => write!(f, "klienten avbröt: {msg} (kod {code})"),
            TransferError::Timeout => write!(f, "timeout"),
            TransferError::Io(e) => write!(f, "IO-fel: {e}"),
        }
    }
}

fn io_error_code(e: &io::Error) -> ErrorCode {
    match e.kind() {
        io::ErrorKind::NotFound => ErrorCode::FileNotFound,
        io::ErrorKind::PermissionDenied => ErrorCode::AccessViolation,
        io::ErrorKind::AlreadyExists => ErrorCode::FileExists,
        io::ErrorKind::StorageFull => ErrorCode::DiskFull,
        _ => ErrorCode::NotDefined,
    }
}

struct Negotiated {
    blksize: usize,
    timeout: Duration,
    oack: Vec<(String, String)>,
}

fn negotiate(config: &TftpConfig, options: &[(String, String)], tsize: Option<u64>) -> Negotiated {
    let mut n = Negotiated {
        blksize: DEFAULT_BLKSIZE,
        timeout: config.timeout,
        oack: Vec::new(),
    };
    for (key, value) in options {
        match key.as_str() {
            "blksize" => {
                if let Ok(v) = value.parse::<u32>()
                    && v >= 8
                {
                    let v = v.min(u32::from(config.max_block_size.min(MAX_BLKSIZE)));
                    n.blksize = v as usize;
                    n.oack.push((key.clone(), v.to_string()));
                }
            }
            "timeout" => {
                if let Ok(v) = value.parse::<u64>()
                    && (1..=255).contains(&v)
                {
                    n.timeout = Duration::from_secs(v);
                    n.oack.push((key.clone(), v.to_string()));
                }
            }
            "tsize" => match tsize {
                Some(size) => n.oack.push((key.clone(), size.to_string())),
                None => n.oack.push((key.clone(), value.clone())),
            },
            _ => {}
        }
    }
    n
}

/// Hur en överföring pratar med klienten.
enum Link {
    /// Egen socket med ny port (RFC 1350: nytt TID), ansluten till klienten.
    Own(UdpSocket),
    /// Delad lyssnarsocket; paket från klienten vidarebefordras via kanalen.
    Shared {
        socket: Arc<UdpSocket>,
        peer: SocketAddr,
        rx: mpsc::Receiver<Vec<u8>>,
    },
}

impl Link {
    async fn send(&self, data: &[u8]) -> io::Result<()> {
        match self {
            Link::Own(s) => s.send(data).await.map(|_| ()),
            Link::Shared { socket, peer, .. } => socket.send_to(data, *peer).await.map(|_| ()),
        }
    }

    async fn recv(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            Link::Own(s) => s.recv(buf).await,
            Link::Shared { rx, .. } => match rx.recv().await {
                Some(d) => {
                    let n = d.len().min(buf.len());
                    buf[..n].copy_from_slice(&d[..n]);
                    Ok(n)
                }
                None => Err(io::Error::new(
                    io::ErrorKind::BrokenPipe,
                    "servern har stoppats",
                )),
            },
        }
    }
}

async fn own_link(inner: &Inner, peer: SocketAddr) -> io::Result<Link> {
    let socket = UdpSocket::bind(SocketAddr::new(inner.listen_ip, 0)).await?;
    socket.connect(peer).await?;
    Ok(Link::Own(socket))
}

async fn run_transfer(
    inner: Arc<Inner>,
    peer: SocketAddr,
    request: Packet,
    link: Option<Link>,
) -> SocketAddr {
    let (filename, mode, options, write) = match request {
        Packet::Rrq {
            filename,
            mode,
            options,
        } => (filename, mode, options, false),
        Packet::Wrq {
            filename,
            mode,
            options,
        } => (filename, mode, options, true),
        _ => return peer,
    };
    let mut link = match link {
        Some(l) => l,
        None => match own_link(&inner, peer).await {
            Ok(l) => l,
            Err(e) => {
                inner.emit(TftpEvent::TransferFailed {
                    peer,
                    file: filename,
                    write,
                    error: format!("kunde inte skapa överföringssocket: {e}"),
                });
                return peer;
            }
        },
    };

    let result = if write {
        handle_write(&inner, &mut link, peer, &filename, mode, &options).await
    } else {
        handle_read(&inner, &mut link, peer, &filename, mode, &options).await
    };

    match result {
        Ok(bytes) => inner.emit(TftpEvent::TransferCompleted {
            peer,
            file: filename,
            write,
            bytes,
        }),
        Err(err) => {
            if let TransferError::Reply(code, msg) = &err {
                let _ = link.send(&Packet::error(*code, msg.clone()).encode()).await;
            } else if let TransferError::Io(e) = &err {
                let _ = link
                    .send(&Packet::error(io_error_code(e), e.to_string()).encode())
                    .await;
            }
            inner.emit(TftpEvent::TransferFailed {
                peer,
                file: filename,
                write,
                error: err.to_string(),
            });
        }
    }
    peer
}

/// Löser upp sökvägen och säkerställer (även via symlänkar) att den ligger under roten.
async fn checked_path(
    inner: &Inner,
    peer: SocketAddr,
    filename: &str,
    must_exist: bool,
) -> Result<PathBuf, TransferError> {
    let reject = |reason: String| {
        inner.emit(TftpEvent::RequestRejected {
            peer,
            file: filename.to_string(),
            reason: reason.clone(),
        });
        TransferError::Reply(ErrorCode::AccessViolation, reason)
    };
    let path = resolve_path(&inner.root, filename).map_err(|e| match e {
        PathError::Traversal => reject("åtkomst nekad: sökvägen lämnar rotkatalogen".into()),
        other => reject(other.to_string()),
    })?;
    match tokio::fs::canonicalize(&path).await {
        Ok(canon) => {
            if !canon.starts_with(&inner.root) {
                return Err(reject("åtkomst nekad: länk utanför rotkatalogen".into()));
            }
            Ok(canon)
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            if must_exist {
                return Err(TransferError::Reply(
                    ErrorCode::FileNotFound,
                    "filen finns inte".into(),
                ));
            }
            let parent = path.parent().unwrap_or(&inner.root);
            let file_name = path
                .file_name()
                .ok_or_else(|| reject("ogiltigt filnamn".into()))?;
            let parent_canon = tokio::fs::canonicalize(parent).await.map_err(|_| {
                TransferError::Reply(ErrorCode::FileNotFound, "katalogen finns inte".into())
            })?;
            if !parent_canon.starts_with(&inner.root) {
                return Err(reject("åtkomst nekad: katalog utanför rotkatalogen".into()));
            }
            Ok(parent_canon.join(file_name))
        }
        Err(e) => Err(TransferError::Io(e)),
    }
}

/// Skickar `packet` och väntar på ACK för `block`, med omsändning.
async fn send_and_wait_ack(
    link: &mut Link,
    packet: &[u8],
    block: u16,
    timeout: Duration,
    retries: u32,
) -> Result<(), TransferError> {
    let mut buf = vec![0u8; 65536];
    for _ in 0..=retries {
        link.send(packet).await.map_err(TransferError::Io)?;
        let deadline = Instant::now() + timeout;
        loop {
            let n = match timeout_at(deadline, link.recv(&mut buf)).await {
                Err(_) => break, // timeout → skicka om
                Ok(Err(e)) if e.kind() == io::ErrorKind::ConnectionReset => continue,
                Ok(Err(e)) => return Err(TransferError::Io(e)),
                Ok(Ok(n)) => n,
            };
            match Packet::parse(&buf[..n]) {
                Ok(Packet::Ack { block: b }) if b == block => return Ok(()),
                // Gamla/duplicerade ACK ignoreras (undviker "Sorcerer's Apprentice").
                Ok(Packet::Ack { .. }) => {}
                Ok(Packet::Error { code, message }) => {
                    return Err(TransferError::Remote(code, message));
                }
                _ => {}
            }
        }
    }
    Err(TransferError::Timeout)
}

/// Läser upp till `buf.len()` bytes; färre betyder filslut.
async fn read_full(file: &mut File, buf: &mut [u8]) -> io::Result<usize> {
    let mut filled = 0;
    while filled < buf.len() {
        let n = file.read(&mut buf[filled..]).await?;
        if n == 0 {
            break;
        }
        filled += n;
    }
    Ok(filled)
}

enum Source {
    File(File),
    Memory(Vec<u8>, usize),
}

impl Source {
    async fn read_block(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            Source::File(f) => read_full(f, buf).await,
            Source::Memory(data, pos) => {
                let n = buf.len().min(data.len() - *pos);
                buf[..n].copy_from_slice(&data[*pos..*pos + n]);
                *pos += n;
                Ok(n)
            }
        }
    }
}

async fn handle_read(
    inner: &Inner,
    link: &mut Link,
    peer: SocketAddr,
    filename: &str,
    mode: Mode,
    options: &[(String, String)],
) -> Result<u64, TransferError> {
    let path = checked_path(inner, peer, filename, true).await?;
    let meta = tokio::fs::metadata(&path)
        .await
        .map_err(TransferError::Io)?;
    if !meta.is_file() {
        return Err(TransferError::Reply(
            ErrorCode::AccessViolation,
            "inte en vanlig fil".into(),
        ));
    }
    let file = File::open(&path).await.map_err(TransferError::Io)?;
    let (mut source, size) = match mode {
        Mode::Octet => (Source::File(file), meta.len()),
        Mode::NetAscii => {
            let mut file = file;
            let mut raw = Vec::new();
            file.read_to_end(&mut raw)
                .await
                .map_err(TransferError::Io)?;
            let data = to_netascii(&raw);
            let len = data.len() as u64;
            (Source::Memory(data, 0), len)
        }
    };
    inner.emit(TftpEvent::TransferStarted {
        peer,
        file: filename.to_string(),
        write: false,
    });
    let neg = negotiate(&inner.config, options, Some(size));
    let retries = inner.config.retries;
    if !neg.oack.is_empty() {
        let oack = Packet::Oack {
            options: neg.oack.clone(),
        }
        .encode();
        send_and_wait_ack(link, &oack, 0, neg.timeout, retries).await?;
    }
    let mut block: u16 = 1;
    let mut sent: u64 = 0;
    let mut buf = vec![0u8; neg.blksize];
    loop {
        let n = source
            .read_block(&mut buf)
            .await
            .map_err(TransferError::Io)?;
        let pkt = Packet::Data {
            block,
            data: buf[..n].to_vec(),
        }
        .encode();
        send_and_wait_ack(link, &pkt, block, neg.timeout, retries).await?;
        sent += n as u64;
        if n < neg.blksize {
            return Ok(sent);
        }
        block = block.wrapping_add(1);
    }
}

async fn handle_write(
    inner: &Inner,
    link: &mut Link,
    peer: SocketAddr,
    filename: &str,
    mode: Mode,
    options: &[(String, String)],
) -> Result<u64, TransferError> {
    if !inner.config.allow_write {
        let reason = "uppladdning är avstängd".to_string();
        inner.emit(TftpEvent::RequestRejected {
            peer,
            file: filename.to_string(),
            reason: reason.clone(),
        });
        return Err(TransferError::Reply(ErrorCode::AccessViolation, reason));
    }
    let path = checked_path(inner, peer, filename, false).await?;
    if let Ok(meta) = tokio::fs::metadata(&path).await {
        if !meta.is_file() {
            return Err(TransferError::Reply(
                ErrorCode::AccessViolation,
                "inte en vanlig fil".into(),
            ));
        }
        if !inner.config.allow_overwrite {
            return Err(TransferError::Reply(
                ErrorCode::FileExists,
                "filen finns redan".into(),
            ));
        }
    }
    let file = File::create(&path).await.map_err(TransferError::Io)?;
    inner.emit(TftpEvent::TransferStarted {
        peer,
        file: filename.to_string(),
        write: true,
    });
    let result = receive_into(inner, link, file, mode, options).await;
    if result.is_err() {
        // Ofullständig fil tas bort; fel här ignoreras eftersom vi redan rapporterar ett fel.
        let _ = tokio::fs::remove_file(&path).await;
    }
    result
}

async fn receive_into(
    inner: &Inner,
    link: &mut Link,
    mut file: File,
    mode: Mode,
    options: &[(String, String)],
) -> Result<u64, TransferError> {
    let neg = negotiate(&inner.config, options, None);
    let retries = inner.config.retries;
    let mut last = if neg.oack.is_empty() {
        Packet::Ack { block: 0 }.encode()
    } else {
        Packet::Oack {
            options: neg.oack.clone(),
        }
        .encode()
    };
    let mut expected: u16 = 1;
    let mut total: u64 = 0;
    let mut text = Vec::new();
    let mut buf = vec![0u8; 65536];
    let mut attempts = 0;
    link.send(&last).await.map_err(TransferError::Io)?;
    loop {
        let deadline = Instant::now() + neg.timeout;
        let n = match timeout_at(deadline, link.recv(&mut buf)).await {
            Err(_) => {
                attempts += 1;
                if attempts > retries {
                    return Err(TransferError::Timeout);
                }
                link.send(&last).await.map_err(TransferError::Io)?;
                continue;
            }
            Ok(Err(e)) if e.kind() == io::ErrorKind::ConnectionReset => continue,
            Ok(Err(e)) => return Err(TransferError::Io(e)),
            Ok(Ok(n)) => n,
        };
        match Packet::parse(&buf[..n]) {
            Ok(Packet::Data { block, data }) if block == expected => {
                attempts = 0;
                if data.len() > neg.blksize {
                    return Err(TransferError::Reply(
                        ErrorCode::IllegalOperation,
                        "för stort datablock".into(),
                    ));
                }
                match mode {
                    Mode::Octet => file.write_all(&data).await.map_err(TransferError::Io)?,
                    Mode::NetAscii => text.extend_from_slice(&data),
                }
                total += data.len() as u64;
                last = Packet::Ack { block }.encode();
                let done = data.len() < neg.blksize;
                if done {
                    if mode == Mode::NetAscii {
                        file.write_all(&from_netascii(&text))
                            .await
                            .map_err(TransferError::Io)?;
                    }
                    file.flush().await.map_err(TransferError::Io)?;
                    file.sync_all().await.map_err(TransferError::Io)?;
                    drop(file);
                    link.send(&last).await.map_err(TransferError::Io)?;
                    dally(link, &last, block, neg.timeout).await;
                    return Ok(total);
                }
                link.send(&last).await.map_err(TransferError::Io)?;
                expected = expected.wrapping_add(1);
            }
            Ok(Packet::Data { block, .. }) if block == expected.wrapping_sub(1) => {
                // Klienten missade vår ACK: skicka om den.
                link.send(&last).await.map_err(TransferError::Io)?;
            }
            Ok(Packet::Error { code, message }) => {
                return Err(TransferError::Remote(code, message));
            }
            _ => {}
        }
    }
}

/// Väntar kort efter sista ACK ifall klienten skickar om sista blocket.
async fn dally(link: &mut Link, last_ack: &[u8], block: u16, timeout: Duration) {
    let deadline = Instant::now() + timeout.min(Duration::from_millis(500));
    let mut buf = vec![0u8; 65536];
    while let Ok(Ok(n)) = timeout_at(deadline, link.recv(&mut buf)).await {
        if let Ok(Packet::Data { block: b, .. }) = Packet::parse(&buf[..n])
            && b == block
        {
            let _ = link.send(last_ack).await;
        }
    }
}
