//! Filöverföringsflikar (SFTP-anslutningar, SFTP-flik för en session och FTP/FTPS från sidan
//! Filöverföring): bläddra i fjärrfiler, ladda upp/ned filer och mappar med förlopp, skapa mapp,
//! byta namn och ta bort. Webbvyn visar den här datorns filer bredvid ([`local_list`]).
//!
//! Varje flik har ett id i en egen nummerserie (skilt från terminalsessionernas). Operationer körs
//! på tokio; resultat kommer tillbaka via en kanal som pumpen läser och skickar till webbvyn.

use crate::controller::{Controller, SessionInfo};
use remotish_core::{ConnectionSettings, Protocol};
use remotish_session::ConnectParams;
use remotish_session::manager::SessionId;
use remotish_session::ftp::{FtpClient, FtpParams, FtpSecurity};
use remotish_session::sftp::{RemoteEntry, SftpClient, join, parent};
use serde::Serialize;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};
use tauri::Emitter;
use uuid::Uuid;

/// Första id för SFTP-flikar (terminalsessioner räknas från 1, grafiska sessioner i egen serie).
const SFTP_ID_BASE: SessionId = 3 << 40;

/// Fjärrsidan: SFTP (över SSH) eller FTP/FTPS.
#[derive(Clone)]
pub enum RemoteFs {
    Sftp(Arc<SftpClient>),
    Ftp(Arc<FtpClient>),
}

/// Förloppet (överfört, totalt) för en överföring av en fil eller en hel mapp.
type Progress = Arc<dyn Fn(u64, Option<u64>) + Send + Sync>;

impl RemoteFs {
    pub async fn home(&self) -> Result<String, String> {
        match self {
            RemoteFs::Sftp(c) => c.home().await,
            RemoteFs::Ftp(c) => c.home().await,
        }
    }
    pub async fn list(&self, dir: &str) -> Result<Vec<RemoteEntry>, String> {
        match self {
            RemoteFs::Sftp(c) => c.list(dir).await,
            RemoteFs::Ftp(c) => c.list(dir).await,
        }
    }
    pub async fn mkdir(&self, path: &str) -> Result<(), String> {
        match self {
            RemoteFs::Sftp(c) => c.mkdir(path).await,
            RemoteFs::Ftp(c) => c.mkdir(path).await,
        }
    }
    pub async fn rename(&self, from: &str, to: &str) -> Result<(), String> {
        match self {
            RemoteFs::Sftp(c) => c.rename(from, to).await,
            RemoteFs::Ftp(c) => c.rename(from, to).await,
        }
    }
    pub async fn remove(&self, path: &str, is_dir: bool) -> Result<(), String> {
        match self {
            RemoteFs::Sftp(c) => c.remove(path, is_dir).await,
            RemoteFs::Ftp(c) => c.remove(path, is_dir).await,
        }
    }
    async fn upload_file(&self, local: &Path, remote: &str, base: u64, total: Option<u64>, progress: Progress) -> Result<u64, String> {
        let f = move |b: u64, t: Option<u64>| progress(base + b, total.or(t));
        match self {
            RemoteFs::Sftp(c) => c.upload_with_progress(local, remote, f).await,
            RemoteFs::Ftp(c) => c.upload_with_progress(local, remote, f).await,
        }
    }
    async fn download_file(&self, remote: &str, local: &Path, base: u64, total: Option<u64>, progress: Progress) -> Result<u64, String> {
        let f = move |b: u64, t: Option<u64>| progress(base + b, total.or(t));
        match self {
            RemoteFs::Sftp(c) => c.download_with_progress(remote, local, f).await,
            RemoteFs::Ftp(c) => c.download_with_progress(remote, local, f).await,
        }
    }

    /// Laddar upp en fil, eller en mapp med allt innehåll (mapparna skapas på servern).
    async fn upload_tree(&self, local: &Path, remote: &str, progress: Progress) -> Result<u64, String> {
        if !local.is_dir() {
            return self.upload_file(local, remote, 0, None, progress).await;
        }
        let (mut dirs, mut files, mut total) = (vec![remote.to_string()], Vec::new(), 0u64);
        let mut stack = vec![(local.to_path_buf(), remote.to_string(), 0usize)];
        while let Some((l, r, depth)) = stack.pop() {
            let rd = std::fs::read_dir(&l).map_err(|e| format!("{}: {e}", l.display()))?;
            for e in rd.flatten() {
                let name = e.file_name().to_string_lossy().into_owned();
                let (p, rr) = (e.path(), join(&r, &name));
                let Ok(ft) = e.file_type() else { continue };
                if ft.is_dir() && depth < 64 {
                    dirs.push(rr.clone());
                    stack.push((p, rr, depth + 1));
                } else if ft.is_file() {
                    total += e.metadata().map(|m| m.len()).unwrap_or(0);
                    files.push((p, rr));
                }
            }
        }
        for d in &dirs {
            // Finns mappen redan går det bra.
            let _ = self.mkdir(d).await;
        }
        let mut done = 0u64;
        for (l, r) in files {
            done += self.upload_file(&l, &r, done, Some(total), progress.clone()).await?;
        }
        progress(done, Some(total));
        Ok(done)
    }

    /// Laddar ned en fil, eller en mapp med allt innehåll.
    async fn download_tree(&self, remote: &str, is_dir: bool, local: &Path, progress: Progress) -> Result<u64, String> {
        if !is_dir {
            return self.download_file(remote, local, 0, None, progress).await;
        }
        let (mut files, mut total) = (Vec::new(), 0u64);
        let mut stack = vec![(remote.to_string(), local.to_path_buf(), 0usize)];
        while let Some((r, l, depth)) = stack.pop() {
            std::fs::create_dir_all(&l).map_err(|e| format!("{}: {e}", l.display()))?;
            for e in self.list(&r).await? {
                let Ok(name) = valid_name(&e.name) else { continue };
                let (rr, ll) = (join(&r, name), l.join(name));
                if e.is_dir {
                    if depth < 64 {
                        stack.push((rr, ll, depth + 1));
                    }
                } else {
                    total += e.size;
                    files.push((rr, ll));
                }
            }
        }
        let mut done = 0u64;
        for (r, l) in files {
            done += self.download_file(&r, &l, done, Some(total), progress.clone()).await?;
        }
        progress(done, Some(total));
        Ok(done)
    }
}

enum SftpEvent {
    Connected(SessionId, RemoteFs, String),
    Listed(SessionId, String, Vec<RemoteEntry>),
    Done(SessionId, String),
    Failed(SessionId, String),
    Progress(SessionId, u64, Transfer),
}

/// En överföring som visas med förlopp.
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Transfer {
    pub id: u64,
    pub upload: bool,
    pub name: String,
    pub bytes: u64,
    pub total: Option<u64>,
    pub done: bool,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EntryDto {
    pub name: String,
    pub is_dir: bool,
    pub size: u64,
    pub modified: Option<u32>,
}

/// Flikens tillstånd som webbvyn visar.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SftpView {
    pub id: SessionId,
    pub path: String,
    pub entries: Vec<EntryDto>,
    pub status: String,
    pub busy: bool,
    pub connected: bool,
    pub transfers: Vec<Transfer>,
    /// "SFTP", "FTP", "FTPS".
    pub protocol: &'static str,
}

pub struct SftpTab {
    pub title: String,
    pub connection: Option<Uuid>,
    client: Option<RemoteFs>,
    protocol: &'static str,
    pub path: String,
    pub entries: Vec<RemoteEntry>,
    pub status: String,
    pub busy: bool,
    pub closed: bool,
    pub transfers: Vec<Transfer>,
}

pub struct SftpTabs {
    pub tabs: HashMap<SessionId, SftpTab>,
    next: SessionId,
    next_transfer: u64,
    tx: Sender<SftpEvent>,
    rx: Receiver<SftpEvent>,
}

impl Default for SftpTabs {
    fn default() -> Self {
        let (tx, rx) = channel();
        Self { tabs: HashMap::new(), next: SFTP_ID_BASE, next_transfer: 0, tx, rx }
    }
}

pub fn human_size(n: u64) -> String {
    match n {
        n if n >= 1 << 30 => format!("{:.1} GB", n as f64 / (1u64 << 30) as f64),
        n if n >= 1 << 20 => format!("{:.1} MB", n as f64 / (1u64 << 20) as f64),
        n if n >= 1 << 10 => format!("{:.1} kB", n as f64 / 1024.0),
        n => format!("{n} B"),
    }
}

/// Startkatalogen: den angivna om den går att lista, annars hemkatalogen.
async fn start_dir(c: &RemoteFs, initial: Option<&str>) -> Result<String, String> {
    if let Some(dir) = initial
        && c.list(dir).await.is_ok()
    {
        return Ok(dir.to_string());
    }
    c.home().await
}

/// Kontrollerar ett fil- eller mappnamn från användaren (inga snedstreck, inte `.`/`..`).
pub fn valid_name(name: &str) -> Result<&str, String> {
    let n = name.trim();
    if n.is_empty() || n == "." || n == ".." || n.contains('/') || n.contains('\0') {
        return Err(format!("Ogiltigt namn: {name:?}"));
    }
    Ok(n)
}

impl SftpTab {
    fn view(&self, id: SessionId) -> SftpView {
        SftpView {
            id,
            path: self.path.clone(),
            entries: self.entries.iter().map(|e| EntryDto { name: e.name.clone(), is_dir: e.is_dir, size: e.size, modified: e.modified }).collect(),
            status: self.status.clone(),
            busy: self.busy,
            connected: self.client.is_some(),
            transfers: self.transfers.clone(),
            protocol: self.protocol,
        }
    }
}

impl Controller {
    /// Öppnar en SFTP-flik (protokoll SFTP, eller "Öppna SFTP" på en SSH-anslutning).
    pub fn start_sftp(&mut self, title: String, mut settings: ConnectionSettings, password: Option<String>, connection: Option<Uuid>) -> Result<Option<SessionId>, String> {
        settings.protocol = Protocol::Sftp;
        let jump = self.jump_params(&settings);
        let passphrase = self.passphrase_for(&settings);
        // Anslutningens startkatalog (`initial_path`); annars hemkatalogen.
        let initial = settings.ssh.initial_path.clone().filter(|p| !p.trim().is_empty());
        let params = ConnectParams { settings, password, passphrase, known_hosts: self.known_hosts.clone(), cols: 80, rows: 24, jump, hooks: self.session_hooks(&title) };
        let tabs = &mut self.extras.sftp;
        tabs.next += 1;
        let id = tabs.next;
        tabs.tabs.insert(
            id,
            SftpTab { title, connection, client: None, protocol: "SFTP", path: String::new(), entries: Vec::new(), status: "Ansluter…".into(), busy: true, closed: false, transfers: Vec::new() },
        );
        let tx = tabs.tx.clone();
        self.runtime.spawn(async move {
            let ev = match SftpClient::connect(&params).await {
                Ok(c) => {
                    let c = RemoteFs::Sftp(Arc::new(c));
                    match start_dir(&c, initial.as_deref()).await {
                        Ok(home) => SftpEvent::Connected(id, c, home),
                        Err(e) => SftpEvent::Failed(id, e),
                    }
                }
                Err(e) => SftpEvent::Failed(id, e),
            };
            let _ = tx.send(ev);
        });
        self.emit_session(id);
        Ok(Some(id))
    }

    /// Öppnar en FTP- eller FTPS-flik (sidan Filöverföring).
    pub fn start_ftp(&mut self, params: FtpParams, initial: Option<String>) -> Result<SessionId, String> {
        if params.host.trim().is_empty() {
            return Err("Ange server".into());
        }
        let protocol = if params.security == FtpSecurity::None { "FTP" } else { "FTPS" };
        let user = if params.username.trim().is_empty() { String::new() } else { format!("{}@", params.username.trim()) };
        let title = format!("{protocol} {user}{}", params.host.trim());
        let tabs = &mut self.extras.sftp;
        tabs.next += 1;
        let id = tabs.next;
        tabs.tabs.insert(
            id,
            SftpTab { title, connection: None, client: None, protocol, path: String::new(), entries: Vec::new(), status: "Ansluter…".into(), busy: true, closed: false, transfers: Vec::new() },
        );
        let tx = tabs.tx.clone();
        self.runtime.spawn(async move {
            let ev = match FtpClient::connect(params).await {
                Ok(c) => {
                    let c = RemoteFs::Ftp(Arc::new(c));
                    match start_dir(&c, initial.as_deref()).await {
                        Ok(home) => SftpEvent::Connected(id, c, home),
                        Err(e) => SftpEvent::Failed(id, e),
                    }
                }
                Err(e) => SftpEvent::Failed(id, e),
            };
            let _ = tx.send(ev);
        });
        self.emit_session(id);
        Ok(id)
    }

    pub fn sftp_info(&self, id: SessionId) -> Option<SessionInfo> {
        let t = self.extras.sftp.tabs.get(&id)?;
        Some(SessionInfo {
            id,
            kind: "sftp",
            title: t.title.clone(),
            status: t.status.clone(),
            connected: t.client.is_some(),
            closed: t.closed,
            protocol: Protocol::Sftp,
            connection: t.connection,
            font_size: 14.0,
            window: None,
        })
    }

    pub fn sftp_view(&self, id: SessionId) -> Result<SftpView, String> {
        self.extras.sftp.tabs.get(&id).map(|t| t.view(id)).ok_or_else(|| "SFTP-fliken finns inte".into())
    }

    fn emit_sftp(&self, id: SessionId) {
        if let Ok(v) = self.sftp_view(id) {
            let _ = self.app.emit("sftp", v);
        }
    }

    /// SFTP-klienten för skriptens `sftp>`-kommandorad (`script_more.rs`).
    pub fn sftp_script_client(&self, id: SessionId) -> Option<Arc<SftpClient>> {
        match self.extras.sftp.tabs.get(&id)?.client.as_ref()? {
            RemoteFs::Sftp(c) => Some(c.clone()),
            RemoteFs::Ftp(_) => None,
        }
    }

    /// Är SFTP-fliken ansluten?
    pub fn sftp_connected(&self, id: SessionId) -> bool {
        self.extras.sftp.tabs.get(&id).is_some_and(|t| t.client.is_some())
    }

    pub fn close_sftp(&mut self, id: SessionId) -> bool {
        match self.extras.sftp.tabs.remove(&id) {
            Some(t) => {
                // FTP: QUIT till servern (SFTP stängs med anslutningen).
                if let Some(RemoteFs::Ftp(c)) = t.client {
                    self.runtime.spawn(async move { c.close().await });
                }
                true
            }
            None => false,
        }
    }

    fn sftp_client(&mut self, id: SessionId) -> Result<(RemoteFs, String), String> {
        let t = self.extras.sftp.tabs.get(&id).ok_or("SFTP-fliken finns inte")?;
        let c = t.client.clone().ok_or("SFTP är inte anslutet")?;
        Ok((c, t.path.clone()))
    }

    pub fn sftp_navigate(&mut self, id: SessionId, path: String) -> Result<(), String> {
        let (client, _) = self.sftp_client(id)?;
        let tx = self.extras.sftp.tx.clone();
        if let Some(t) = self.extras.sftp.tabs.get_mut(&id) {
            t.busy = true;
            t.status = format!("Läser {path}…");
        }
        self.runtime.spawn(async move {
            let _ = tx.send(match client.list(&path).await {
                Ok(list) => SftpEvent::Listed(id, path, list),
                Err(e) => SftpEvent::Failed(id, e),
            });
        });
        self.emit_sftp(id);
        Ok(())
    }

    pub fn sftp_up(&mut self, id: SessionId) -> Result<(), String> {
        let (_, path) = self.sftp_client(id)?;
        self.sftp_navigate(id, parent(&path))
    }

    /// Kör en operation i bakgrunden och läser om mappen efteråt.
    fn sftp_run<F, Fut>(&mut self, id: SessionId, label: String, f: F) -> Result<(), String>
    where
        F: FnOnce(RemoteFs) -> Fut + Send + 'static,
        Fut: std::future::Future<Output = Result<String, String>> + Send,
    {
        let (client, dir) = self.sftp_client(id)?;
        if let Some(t) = self.extras.sftp.tabs.get_mut(&id) {
            t.busy = true;
            t.status = label;
        }
        let tx = self.extras.sftp.tx.clone();
        self.runtime.spawn(async move {
            let res = f(client.clone()).await;
            let _ = tx.send(match res {
                Ok(msg) => SftpEvent::Done(id, msg),
                Err(e) => SftpEvent::Failed(id, e),
            });
            if let Ok(list) = client.list(&dir).await {
                let _ = tx.send(SftpEvent::Listed(id, dir, list));
            }
        });
        self.emit_sftp(id);
        Ok(())
    }

    pub fn sftp_mkdir(&mut self, id: SessionId, name: &str) -> Result<(), String> {
        let (_, dir) = self.sftp_client(id)?;
        let p = join(&dir, valid_name(name)?);
        self.sftp_run(id, "Skapar mapp…".into(), move |c| async move { c.mkdir(&p).await.map(|_| "Klart: mappen skapades".to_string()) })
    }

    pub fn sftp_rename(&mut self, id: SessionId, from: &str, to: &str) -> Result<(), String> {
        let (_, dir) = self.sftp_client(id)?;
        let (a, b) = (join(&dir, valid_name(from)?), join(&dir, valid_name(to)?));
        self.sftp_run(id, "Byter namn…".into(), move |c| async move { c.rename(&a, &b).await.map(|_| "Klart: namnet ändrades".to_string()) })
    }

    pub fn sftp_delete(&mut self, id: SessionId, names: Vec<String>) -> Result<(), String> {
        let t = self.extras.sftp.tabs.get(&id).ok_or("SFTP-fliken finns inte")?;
        let dir = t.path.clone();
        let mut targets = Vec::new();
        for n in &names {
            let is_dir = t.entries.iter().any(|e| &e.name == n && e.is_dir);
            targets.push((join(&dir, valid_name(n)?), is_dir));
        }
        let count = targets.len();
        self.sftp_run(id, format!("Tar bort {count} objekt…"), move |c| async move {
            for (p, is_dir) in &targets {
                c.remove(p, *is_dir).await?;
            }
            Ok(format!("Klart: {count} objekt borttagna"))
        })
    }

    fn sftp_transfer(&mut self, id: SessionId, upload: bool, name: String) -> Result<(u64, Sender<SftpEvent>), String> {
        let tabs = &mut self.extras.sftp;
        tabs.next_transfer += 1;
        let tid = tabs.next_transfer;
        let t = tabs.tabs.get_mut(&id).ok_or("SFTP-fliken finns inte")?;
        t.transfers.retain(|x| !x.done || x.error.is_some());
        if t.transfers.len() > 20 {
            t.transfers.drain(..t.transfers.len() - 20);
        }
        t.transfers.push(Transfer { id: tid, upload, name, bytes: 0, total: None, done: false, error: None });
        Ok((tid, tabs.tx.clone()))
    }

    /// Laddar upp lokala filer och mappar till aktuell mapp.
    pub fn sftp_upload(&mut self, id: SessionId, files: Vec<PathBuf>) -> Result<(), String> {
        let (client, dir) = self.sftp_client(id)?;
        for local in files {
            let name = local.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            if valid_name(&name).is_err() {
                continue;
            }
            let remote = join(&dir, &name);
            let (tid, tx) = self.sftp_transfer(id, true, name.clone())?;
            let client = client.clone();
            let dir = dir.clone();
            self.runtime.spawn(async move {
                let template = Transfer { id: tid, upload: true, name: name.clone(), bytes: 0, total: None, done: false, error: None };
                let ptx = tx.clone();
                let tpl = template.clone();
                let progress: Progress = Arc::new(move |bytes, total| {
                    let _ = ptx.send(SftpEvent::Progress(id, tid, Transfer { bytes, total, ..tpl.clone() }));
                });
                let res = client.upload_tree(&local, &remote, progress).await;
                let fin = match &res {
                    Ok(n) => Transfer { bytes: *n, total: Some(*n), done: true, ..template },
                    Err(e) => Transfer { done: true, error: Some(e.clone()), ..template },
                };
                let _ = tx.send(SftpEvent::Progress(id, tid, fin));
                let _ = tx.send(match res {
                    Ok(n) => SftpEvent::Done(id, format!("Laddade upp {remote} ({})", human_size(n))),
                    Err(e) => SftpEvent::Failed(id, e),
                });
                if let Ok(list) = client.list(&dir).await {
                    let _ = tx.send(SftpEvent::Listed(id, dir, list));
                }
            });
        }
        self.emit_sftp(id);
        Ok(())
    }

    /// Laddar ned filer och mappar från aktuell mapp till en lokal mapp (standard: nedladdningsmappen).
    pub fn sftp_download(&mut self, id: SessionId, names: Vec<String>, target_dir: Option<PathBuf>) -> Result<(), String> {
        let (client, dir) = self.sftp_client(id)?;
        let target = target_dir.unwrap_or_else(crate::prefs::download_dir);
        std::fs::create_dir_all(&target).map_err(|e| format!("{}: {e}", target.display()))?;
        for name in names {
            let name = valid_name(&name)?.to_string();
            let is_dir = self.extras.sftp.tabs.get(&id).is_some_and(|t| t.entries.iter().any(|e| e.name == name && e.is_dir));
            let remote = join(&dir, &name);
            let local = target.join(&name);
            let (tid, tx) = self.sftp_transfer(id, false, name.clone())?;
            let client = client.clone();
            self.runtime.spawn(async move {
                let template = Transfer { id: tid, upload: false, name: name.clone(), bytes: 0, total: None, done: false, error: None };
                let ptx = tx.clone();
                let tpl = template.clone();
                let progress: Progress = Arc::new(move |bytes, total| {
                    let _ = ptx.send(SftpEvent::Progress(id, tid, Transfer { bytes, total, ..tpl.clone() }));
                });
                let res = client.download_tree(&remote, is_dir, &local, progress).await;
                let fin = match &res {
                    Ok(n) => Transfer { bytes: *n, total: Some(*n), done: true, ..template },
                    Err(e) => Transfer { done: true, error: Some(e.clone()), ..template },
                };
                let _ = tx.send(SftpEvent::Progress(id, tid, fin));
                let _ = tx.send(match res {
                    Ok(n) => SftpEvent::Done(id, format!("Laddade ned till {} ({})", local.display(), human_size(n))),
                    Err(e) => SftpEvent::Failed(id, e),
                });
            });
        }
        self.emit_sftp(id);
        Ok(())
    }

    /// Hämtar resultat från bakgrundsoperationerna. Anropas varje pumpvarv.
    pub fn sftp_pump(&mut self) {
        let mut changed = Vec::new();
        let mut info = Vec::new();
        let mut navigate = Vec::new();
        let mut last_progress: HashMap<(SessionId, u64), Transfer> = HashMap::new();
        while let Ok(ev) = self.extras.sftp.rx.try_recv() {
            let id = match &ev {
                SftpEvent::Connected(id, ..) | SftpEvent::Listed(id, ..) | SftpEvent::Done(id, _) | SftpEvent::Failed(id, _) | SftpEvent::Progress(id, ..) => *id,
            };
            let Some(t) = self.extras.sftp.tabs.get_mut(&id) else { continue };
            match ev {
                SftpEvent::Connected(_, c, home) => {
                    t.client = Some(c);
                    t.status = "Ansluten".into();
                    navigate.push((id, home));
                    info.push(id);
                }
                SftpEvent::Listed(_, path, entries) => {
                    t.busy = false;
                    t.path = path;
                    t.entries = entries;
                    if !t.status.starts_with("Laddade") && !t.status.starts_with("Klart") {
                        t.status = format!("{} objekt", t.entries.len());
                    }
                }
                SftpEvent::Done(_, msg) => {
                    t.busy = t.transfers.iter().any(|x| !x.done);
                    t.status = msg;
                }
                SftpEvent::Failed(_, e) => {
                    t.busy = false;
                    if t.client.is_none() {
                        t.closed = true;
                        info.push(id);
                    }
                    t.status = format!("Fel: {e}");
                }
                SftpEvent::Progress(_, tid, tr) => {
                    // Förloppet slås ihop per överföring; bara sista värdet per varv behövs.
                    last_progress.insert((id, tid), tr);
                    continue;
                }
            }
            if !changed.contains(&id) {
                changed.push(id);
            }
        }
        for ((id, tid), tr) in last_progress {
            if let Some(t) = self.extras.sftp.tabs.get_mut(&id) {
                if let Some(x) = t.transfers.iter_mut().find(|x| x.id == tid) {
                    *x = tr;
                }
                if !changed.contains(&id) {
                    changed.push(id);
                }
            }
        }
        for (id, home) in navigate {
            let _ = self.sftp_navigate(id, home);
        }
        for id in info {
            self.emit_session(id);
        }
        for id in changed {
            self.emit_sftp(id);
        }
    }
}

// ---------- den här datorn ----------

/// En mapp på den här datorn (den lokala panelen i filöverföringen).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalListing {
    pub path: String,
    pub parent: Option<String>,
    pub entries: Vec<EntryDto>,
    /// Enheterna (C:\, D:\ …).
    pub roots: Vec<String>,
}

/// Listar en lokal mapp (standard: användarens hemmapp). Mappar först, sedan filer.
pub fn local_list(path: Option<String>) -> Result<LocalListing, String> {
    let path = match path.filter(|p| !p.trim().is_empty()) {
        Some(p) => PathBuf::from(p.trim()),
        None => std::env::var_os("USERPROFILE").map(PathBuf::from).unwrap_or_else(crate::prefs::download_dir),
    };
    let path = std::path::absolute(&path).unwrap_or(path);
    let rd = std::fs::read_dir(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut entries: Vec<EntryDto> = rd
        .flatten()
        .filter_map(|e| {
            let m = e.metadata().ok()?;
            let modified = m.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).and_then(|d| u32::try_from(d.as_secs()).ok());
            Some(EntryDto { name: e.file_name().to_string_lossy().into_owned(), is_dir: m.is_dir(), size: if m.is_dir() { 0 } else { m.len() }, modified })
        })
        .collect();
    entries.sort_by(|a, b| b.is_dir.cmp(&a.is_dir).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())));
    let roots = (b'A'..=b'Z').map(|c| format!("{}:\\", c as char)).filter(|r| Path::new(r).exists()).collect();
    Ok(LocalListing { parent: path.parent().map(|p| p.display().to_string()), path: path.display().to_string(), entries, roots })
}

/// Ny mapp i en lokal mapp.
pub fn local_mkdir(dir: &str, name: &str) -> Result<String, String> {
    let p = Path::new(dir).join(valid_name(name)?);
    std::fs::create_dir(&p).map_err(|e| format!("{}: {e}", p.display()))?;
    Ok(p.display().to_string())
}

/// Hur FTP-anslutningen ska krypteras.
pub fn ftp_security(s: &str) -> Result<FtpSecurity, String> {
    match s {
        "ftp" => Ok(FtpSecurity::None),
        "ftps" | "ftpes" => Ok(FtpSecurity::Explicit),
        "ftps-implicit" => Ok(FtpSecurity::Implicit),
        _ => Err(format!("Okänt protokoll: {s}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes() {
        assert_eq!(human_size(512), "512 B");
        assert_eq!(human_size(2048), "2.0 kB");
        assert_eq!(human_size(5 << 20), "5.0 MB");
        assert_eq!(human_size(3 << 30), "3.0 GB");
    }

    #[test]
    fn names_are_checked() {
        assert_eq!(valid_name(" ny mapp ").unwrap(), "ny mapp");
        assert!(valid_name("../etc").is_err());
        assert!(valid_name("..").is_err());
        assert!(valid_name("").is_err());
        assert!(valid_name("a/b").is_err());
    }
}
