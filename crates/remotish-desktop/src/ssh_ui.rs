//! SSH-dialoger och -verktyg i appen: värdnyckeldialogen vid första anslutningen ("New
//! Host Key": Accept once / Accept & save / Avbryt) och varningen för en ändrad nyckel,
//! keyboard-interactive-dialogen (en rad per fråga från servern, t.ex. engångskod), certifikatdialogen
//! för Telnet/TLS ("Certificate validation: Manual"), värdnyckelhanteraren (Global Options/SSH Host
//! Keys: visa och ta bort), protokollspårning (File → Trace Options) och sessionsinformationen
//! (protokoll, chiffer, MAC, nyckelutbyte, värdnyckel, serverns version och antal bytes).
//!
//! Frågorna kommer från sessionsuppgiften via [`remotish_session::Prompter`]: de skickas till
//! webbvyn som händelsen `ssh-prompt` och besvaras med `ssh_prompt_reply`. Helhetstesterna sätter
//! `REMOTISH_HOST_KEYS=accept-new` (som OpenSSH:s `StrictHostKeyChecking=accept-new`): nya
//! värdnycklar sparas då utan dialog och ändrade nekas, som tidigare.

use crate::commands::Shared;
use crate::controller::Controller;
use remotish_session::manager::SessionId;
use remotish_session::{Prompt, PromptAnswer, Prompter, SessionHooks, SessionStats};
use serde::Serialize;
use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use tauri::{AppHandle, Emitter, State};
use tokio::sync::oneshot;

type R<T> = Result<T, String>;
type Pending = Arc<Mutex<BTreeMap<u64, (PromptDto, oneshot::Sender<PromptAnswer>)>>>;

/// En fråga till användaren som webbvyn visar.
#[derive(Debug, Clone, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct PromptDto {
    pub id: u64,
    /// `host-key`, `keyboard-interactive` eller `certificate`.
    pub kind: &'static str,
    /// Sessionens namn (fliken).
    pub session: String,
    pub host: String,
    pub port: u16,
    pub key_type: String,
    pub fingerprint: String,
    pub changed: bool,
    pub saved_fingerprint: Option<String>,
    pub user: String,
    pub name: String,
    pub instructions: String,
    pub prompts: Vec<PromptLine>,
    pub problem: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct PromptLine {
    pub text: String,
    pub echo: bool,
}

impl PromptDto {
    fn new(id: u64, session: &str, p: &Prompt) -> Self {
        let base = Self { id, session: session.to_string(), ..Default::default() };
        match p.clone() {
            Prompt::HostKey { host, port, key_type, fingerprint, changed, saved_fingerprint } => Self { kind: "host-key", host, port, key_type, fingerprint, changed, saved_fingerprint, ..base },
            Prompt::KeyboardInteractive { host, user, name, instructions, prompts } => Self {
                kind: "keyboard-interactive",
                host,
                user,
                name,
                instructions,
                prompts: prompts.into_iter().map(|(text, echo)| PromptLine { text, echo }).collect(),
                ..base
            },
            Prompt::Certificate { host, port, fingerprint, problem } => Self { kind: "certificate", host, port, fingerprint, problem, ..base },
        }
    }
}

/// Frågor som väntar, spårningens läge och statistik per terminalsession.
pub struct SshUi {
    pending: Pending,
    next: Arc<AtomicU64>,
    /// File → Trace Options (gäller alla sessioner, även de som redan är öppna).
    pub trace: Arc<AtomicBool>,
    pub stats: HashMap<SessionId, Arc<SessionStats>>,
}

impl Default for SshUi {
    fn default() -> Self {
        Self { pending: Default::default(), next: Default::default(), trace: Arc::new(AtomicBool::new(false)), stats: HashMap::new() }
    }
}

/// `REMOTISH_HOST_KEYS=accept-new`: inga värdnyckeldialoger (helhetstesterna).
fn accept_new() -> bool {
    std::env::var("REMOTISH_HOST_KEYS").is_ok_and(|v| v.eq_ignore_ascii_case("accept-new"))
}

impl SshUi {
    fn prompter(&self, app: AppHandle, session: String) -> Prompter {
        let (pending, next, auto) = (self.pending.clone(), self.next.clone(), accept_new());
        Arc::new(move |p: Prompt| {
            let (tx, rx) = oneshot::channel();
            if auto && let Prompt::HostKey { changed, .. } = &p {
                let _ = tx.send(if *changed { PromptAnswer::Cancel } else { PromptAnswer::AcceptAndSave });
                return rx;
            }
            let id = next.fetch_add(1, Ordering::SeqCst) + 1;
            let dto = PromptDto::new(id, &session, &p);
            pending.lock().unwrap_or_else(|e| e.into_inner()).insert(id, (dto.clone(), tx));
            let _ = app.emit("ssh-prompt", &dto);
            rx
        })
    }

    /// Frågor som fortfarande väntar (sessionen kan ha stängts under tiden).
    pub fn open_prompts(&self) -> Vec<PromptDto> {
        let mut map = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        map.retain(|_, (_, tx)| !tx.is_closed());
        map.values().map(|(d, _)| d.clone()).collect()
    }

    pub fn reply(&self, id: u64, answer: PromptAnswer) -> R<()> {
        let (_, tx) = self.pending.lock().unwrap_or_else(|e| e.into_inner()).remove(&id).ok_or("Frågan väntar inte längre")?;
        tx.send(answer).map_err(|_| "Anslutningen väntar inte längre".to_string())
    }
}

impl Controller {
    /// Dialoger, spårning och statistik för en ny session (`title` visas i dialogerna).
    pub fn session_hooks(&self, title: &str) -> SessionHooks {
        let host_ca = crate::prefs::load(&self.data_dir).ssh_host_ca.filter(|p| !p.trim().is_empty()).map(std::path::PathBuf::from);
        SessionHooks { prompter: Some(self.ssh.prompter(self.app.clone(), title.to_string())), trace: Some(self.ssh.trace.clone()), host_ca, ..Default::default() }
    }
}

// ---------- kommandon ----------

#[tauri::command]
pub fn ssh_prompts(state: State<Shared>) -> Vec<PromptDto> {
    state.lock().ssh.open_prompts()
}

/// Svar på en fråga: `cancel`, `once` (Accept once), `save` (Accept & save) eller `responses`.
#[tauri::command]
pub fn ssh_prompt_reply(state: State<Shared>, id: u64, answer: String, responses: Option<Vec<String>>) -> R<()> {
    let c = state.lock();
    let a = match answer.as_str() {
        "once" => PromptAnswer::AcceptOnce,
        "save" => PromptAnswer::AcceptAndSave,
        "responses" => PromptAnswer::Responses(responses.unwrap_or_default()),
        _ => PromptAnswer::Cancel,
    };
    let r = c.ssh.reply(id, a);
    let _ = c.app.emit("ssh-prompt-closed", id);
    r
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HostKeyDto {
    pub host: String,
    pub port: u16,
    pub key_type: String,
    pub fingerprint: String,
    /// Nyckeln i OpenSSH-format ("Visa nyckel…").
    pub key: String,
}

/// Värdnyckelhanteraren: alla sparade nycklar och certifikat.
#[tauri::command]
pub fn host_keys_list(state: State<Shared>) -> R<Vec<HostKeyDto>> {
    let path = state.lock().known_hosts.clone();
    let list = remotish_session::known_hosts::list(&path).map_err(|e| format!("Kunde inte läsa {}: {e}", path.display()))?;
    Ok(list
        .into_iter()
        .map(|e| HostKeyDto { fingerprint: e.fingerprint(), key: format!("{} {}", e.key_type, e.key), host: e.host, port: e.port, key_type: e.key_type })
        .collect())
}

/// Tar bort en sparad nyckel; nästa anslutning frågar på nytt.
#[tauri::command]
pub fn host_key_delete(state: State<Shared>, host: String, port: u16, key_type: String) -> R<()> {
    let path = state.lock().known_hosts.clone();
    match remotish_session::known_hosts::remove(&path, &host, port, &key_type) {
        Ok(true) => Ok(()),
        Ok(false) => Err(format!("Ingen sparad {key_type}-nyckel för {host}:{port}")),
        Err(e) => Err(format!("Kunde inte ändra {}: {e}", path.display())),
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportResult {
    pub imported: usize,
    /// Rader som inte kunde bli värdnycklar (hashade värdnamn, @cert-authority …).
    pub skipped: usize,
}

/// "Importera nyckel…": en nyckelfil i RFC 4716-format, även exporterad ur SecureCRT (värd och port ur filnamnet
/// `värd[ip]port.pub` eller `host`/`port`), OpenSSH `known_hosts` eller en ensam OpenSSH-nyckel.
#[tauri::command]
pub fn host_keys_import(state: State<Shared>, path: String, host: Option<String>, port: Option<u16>) -> R<ImportResult> {
    let kh = state.lock().known_hosts.clone();
    let text = std::fs::read_to_string(&path).map_err(|e| format!("Kunde inte läsa {path}: {e}"))?;
    let target = host.filter(|h| !h.trim().is_empty()).map(|h| (h.trim().to_string(), port.unwrap_or(22)));
    let parsed = remotish_session::known_hosts::parse_import(&text, &path, target)?;
    if parsed.entries.is_empty() {
        return Err(format!("Inga värdnycklar i {path}"));
    }
    let imported = remotish_session::known_hosts::import(&kh, &parsed).map_err(|e| format!("Kunde inte spara: {e}"))?;
    Ok(ImportResult { imported, skipped: parsed.skipped.len() })
}

/// "Exportera nyckel…": en nyckel i RFC 4716-format (läsbart för SecureCRT). Utan `path` sparas den
/// som `värd[ip]port.pub` i nedladdningskatalogen. Returnerar sökvägen.
#[tauri::command]
pub fn host_key_export(state: State<Shared>, host: String, port: u16, key_type: String, path: Option<String>) -> R<String> {
    let kh = state.lock().known_hosts.clone();
    let list = remotish_session::known_hosts::list(&kh).map_err(|e| e.to_string())?;
    let e = list.into_iter().find(|e| e.host == host && e.port == port && e.key_type == key_type).ok_or("Nyckeln finns inte")?;
    let path = path.filter(|p| !p.trim().is_empty()).unwrap_or_else(|| crate::prefs::download_dir().join(remotish_session::known_hosts::securecrt_file_name(&e)).display().to_string());
    std::fs::write(&path, remotish_session::known_hosts::export_rfc4716(&e)).map_err(|err| format!("Kunde inte skriva {path}: {err}"))?;
    Ok(path)
}

/// Alla värdnycklar som OpenSSH `known_hosts`-rader. Returnerar sökvägen.
#[tauri::command]
pub fn host_keys_export(state: State<Shared>, path: Option<String>) -> R<String> {
    let kh = state.lock().known_hosts.clone();
    let list = remotish_session::known_hosts::list(&kh).map_err(|e| e.to_string())?;
    let path = path.filter(|p| !p.trim().is_empty()).unwrap_or_else(|| crate::prefs::download_dir().join("known_hosts").display().to_string());
    std::fs::write(&path, remotish_session::known_hosts::export_openssh(&list)).map_err(|err| format!("Kunde inte skriva {path}: {err}"))?;
    Ok(path)
}

/// Global CA för SSH-servrarnas X.509-värdcertifikat (tomt = ingen).
#[tauri::command]
pub fn ssh_host_ca_get(state: State<Shared>) -> Option<String> {
    crate::prefs::load(&state.lock().data_dir).ssh_host_ca
}

#[tauri::command]
pub fn ssh_host_ca_set(state: State<Shared>, path: Option<String>) -> R<()> {
    let c = state.lock();
    let path = path.map(|p| p.trim().to_string()).filter(|p| !p.is_empty());
    if let Some(p) = &path
        && !std::path::Path::new(p).is_file()
    {
        return Err(format!("Filen finns inte: {p}"));
    }
    let mut prefs = crate::prefs::load(&c.data_dir);
    prefs.ssh_host_ca = path;
    crate::prefs::save(&c.data_dir, &prefs)
}

#[tauri::command]
pub fn term_trace_get(state: State<Shared>) -> bool {
    state.lock().ssh.trace.load(Ordering::Relaxed)
}

/// File → Trace Options: protokollspårning i terminalen på/av.
#[tauri::command]
pub fn term_trace_set(state: State<Shared>, on: bool) {
    let c = state.lock();
    c.ssh.trace.store(on, Ordering::Relaxed);
    let _ = c.app.emit("term-trace", on);
}

#[derive(Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct ConnInfoDto {
    pub title: String,
    pub protocol: String,
    pub remote_address: String,
    pub connected: bool,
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
    /// Sekunder sedan anslutningen öppnades (förfluten tid).
    pub connected_seconds: Option<u64>,
    pub bytes_sent: u64,
    pub bytes_received: u64,
    pub terminal_type: String,
    pub cols: u16,
    pub rows: u16,
}

/// Sessionsinformation för en terminalflik.
#[tauri::command]
pub fn term_conn_info(state: State<Shared>, id: SessionId) -> R<ConnInfoDto> {
    let mut c = state.lock();
    let live: std::collections::HashSet<SessionId> = c.terminals.keys().copied().collect();
    c.ssh.stats.retain(|k, _| live.contains(k));
    let t = c.terminals.get(&id).ok_or("Sessionen finns inte")?;
    let (info, sent, received) = c.ssh.stats.get(&id).map(|s| s.snapshot()).unwrap_or_default();
    let (cols, rows) = (t.term.cols() as u16, t.term.rows() as u16);
    Ok(ConnInfoDto {
        title: t.title.clone(),
        protocol: if info.protocol.is_empty() { t.protocol.label().to_string() } else { info.protocol },
        remote_address: if info.remote_address.is_empty() { t.settings.host.clone() } else { info.remote_address },
        connected: t.connected && !t.closed,
        server_ident: info.server_ident,
        kex: info.kex,
        host_key_algorithm: info.host_key_algorithm,
        host_key_fingerprint: info.host_key_fingerprint,
        cipher: info.cipher,
        mac_client: info.mac_client,
        mac_server: info.mac_server,
        compression: info.compression,
        auth_method: info.auth_method,
        tls_version: info.tls_version,
        tls_cipher: info.tls_cipher,
        certificate_fingerprint: info.certificate_fingerprint,
        connected_seconds: info.connected_at.and_then(|t| t.elapsed().ok()).map(|d| d.as_secs()),
        bytes_sent: sent,
        bytes_received: received,
        terminal_type: t.settings.terminal.emulation.clone(),
        cols,
        rows,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prompt_dto_kinds() {
        let d = PromptDto::new(1, "s", &Prompt::HostKey { host: "h".into(), port: 22, key_type: "ssh-ed25519".into(), fingerprint: "SHA256:x".into(), changed: true, saved_fingerprint: Some("SHA256:y".into()) });
        assert_eq!((d.kind, d.changed, d.saved_fingerprint.as_deref()), ("host-key", true, Some("SHA256:y")));
        let d = PromptDto::new(2, "s", &Prompt::KeyboardInteractive { host: "h".into(), user: "u".into(), name: "".into(), instructions: "OTP".into(), prompts: vec![("Kod: ".into(), true)] });
        assert_eq!((d.kind, d.prompts.len(), d.prompts[0].echo), ("keyboard-interactive", 1, true));
        let json = serde_json::to_value(&d).unwrap();
        assert_eq!(json["instructions"], "OTP");
        assert!(json.get("savedFingerprint").is_some());
    }

    #[tokio::test]
    async fn reply_reaches_session_and_closed_prompts_are_dropped() {
        let ui = SshUi::default();
        let (tx, rx) = oneshot::channel();
        ui.pending.lock().unwrap().insert(5, (PromptDto { id: 5, ..Default::default() }, tx));
        assert_eq!(ui.open_prompts().len(), 1);
        ui.reply(5, PromptAnswer::AcceptOnce).unwrap();
        assert_eq!(rx.await.unwrap(), PromptAnswer::AcceptOnce);
        assert!(ui.reply(5, PromptAnswer::Cancel).is_err());
        let (tx, rx) = oneshot::channel();
        ui.pending.lock().unwrap().insert(6, (PromptDto { id: 6, ..Default::default() }, tx));
        drop(rx);
        assert!(ui.open_prompts().is_empty(), "sessionen stängdes: frågan försvinner");
    }
}
