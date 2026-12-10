//! Kommandon för terminaltillägg, filöverföring och skript (se `term_extras.rs`, `zmodem.rs`,
//! `sftp.rs`, `tftp.rs`, `scripts.rs`).

use crate::commands::Shared;
use crate::scripts::ScriptsView;
use crate::sftp::SftpView;
use crate::term_extras::{CommandButton, Target, expand};
use crate::tftp::{TftpSettings, TftpView};
use crate::zmodem::ZmodemProgress;
use remotish_core::ConnectionSettings;
use remotish_session::manager::SessionId;
use std::path::PathBuf;
use tauri::State;
use tauri::ipc::{InvokeBody, Request};

type R<T> = Result<T, String>;

// ---------- terminaler ----------

/// Startar en terminal- eller SFTP-session med givna inställningar (skript, helhetstester och
/// "kör igen" utan sparad anslutning).
#[tauri::command]
pub fn term_start(state: State<Shared>, title: String, settings: ConnectionSettings, password: Option<String>) -> R<Option<SessionId>> {
    state.lock().start(title, settings, password, None)
}

#[tauri::command]
pub fn term_info(state: State<Shared>, id: SessionId) -> Option<crate::term_extras::TermInfo> {
    state.lock().term_info(id)
}

#[tauri::command]
pub fn term_reconnect(state: State<Shared>, id: SessionId) -> R<SessionId> {
    state.lock().reconnect(id)
}

#[tauri::command]
pub fn term_disconnect(state: State<Shared>, id: SessionId) {
    state.lock().disconnect(id);
}

/// Webbvyn meddelar vilken terminal som är aktiv (mål för "aktiv session" och skript).
#[tauri::command]
pub fn term_focus(state: State<Shared>, id: Option<SessionId>) {
    let mut c = state.lock();
    if id.is_none_or(|i| c.terminals.contains_key(&i)) {
        c.extras.active_terminal = id.or(c.extras.active_terminal);
    }
}

/// Skickar text till målet; `escaped` tolkar escape-sekvenser (`\r`, `\t`, oktalt …).
/// Returnerar antal sessioner som tog emot.
#[tauri::command]
pub fn term_send(state: State<Shared>, target: Target, text: String, escaped: bool) -> R<usize> {
    let bytes = if escaped { expand(&text) } else { text.into_bytes() };
    let mut c = state.lock();
    let n = c.send_to(&target, &bytes)?;
    if matches!(target, Target::All | Target::Some { .. }) {
        c.set_status(format!("Skickade till {n} session(er)"));
    }
    Ok(n)
}

#[tauri::command]
pub fn term_log_start(state: State<Shared>, id: SessionId, path: String, timestamps: bool) -> R<Option<String>> {
    state.lock().set_logging(id, Some(path), timestamps)
}

#[tauri::command]
pub fn term_log_stop(state: State<Shared>, id: SessionId) -> R<()> {
    state.lock().set_logging(id, None, false).map(|_| ())
}

#[tauri::command]
pub fn term_log_default(state: State<Shared>, id: SessionId) -> String {
    state.lock().default_log_path(id)
}

/// Ersätter sessionens tangentmappning (t.ex. efter import av en SecureCRT `.key`-fil).
#[tauri::command]
pub fn term_set_keymap(state: State<Shared>, id: SessionId, keymap: Vec<(String, String)>) -> R<()> {
    let mut c = state.lock();
    let t = c.terminals.get_mut(&id).ok_or("Sessionen finns inte")?;
    t.keymap = keymap;
    c.emit_term_info(id);
    Ok(())
}

// ---------- knappfält ----------

#[tauri::command]
pub fn buttons_get(state: State<Shared>) -> Vec<CommandButton> {
    state.lock().extras.buttons.clone()
}

#[tauri::command]
pub fn buttons_save(state: State<Shared>, buttons: Vec<CommandButton>) -> R<()> {
    state.lock().save_buttons(buttons)
}

#[tauri::command]
pub fn buttons_press(state: State<Shared>, index: usize, target: Option<Target>) -> R<usize> {
    state.lock().press_button(index, target)
}

// ---------- ZMODEM ----------

#[tauri::command]
pub fn zmodem_state(state: State<Shared>, id: SessionId) -> R<ZmodemProgress> {
    let c = state.lock();
    let t = c.terminals.get(&id).ok_or("Sessionen finns inte")?;
    Ok(ZmodemProgress { id, folder: crate::prefs::download_dir().display().to_string(), ..t.zmodem.progress.clone() })
}

#[tauri::command]
pub fn zmodem_send_files(state: State<Shared>, id: SessionId, paths: Vec<String>) -> R<()> {
    state.lock().zmodem_send_files(id, paths.into_iter().map(PathBuf::from).collect())
}

#[tauri::command]
pub fn zmodem_cancel(state: State<Shared>, id: SessionId) -> R<()> {
    state.lock().zmodem_cancel(id)
}

// ---------- SFTP ----------

#[tauri::command]
pub fn sftp_view(state: State<Shared>, id: SessionId) -> R<SftpView> {
    state.lock().sftp_view(id)
}

#[tauri::command]
pub fn sftp_navigate(state: State<Shared>, id: SessionId, path: String) -> R<()> {
    state.lock().sftp_navigate(id, path)
}

#[tauri::command]
pub fn sftp_up(state: State<Shared>, id: SessionId) -> R<()> {
    state.lock().sftp_up(id)
}

#[tauri::command]
pub fn sftp_mkdir(state: State<Shared>, id: SessionId, name: String) -> R<()> {
    state.lock().sftp_mkdir(id, &name)
}

#[tauri::command]
pub fn sftp_rename(state: State<Shared>, id: SessionId, from: String, to: String) -> R<()> {
    state.lock().sftp_rename(id, &from, &to)
}

#[tauri::command]
pub fn sftp_delete(state: State<Shared>, id: SessionId, names: Vec<String>) -> R<()> {
    state.lock().sftp_delete(id, names)
}

#[tauri::command]
pub fn sftp_upload(state: State<Shared>, id: SessionId, paths: Vec<String>) -> R<()> {
    state.lock().sftp_upload(id, paths.into_iter().map(PathBuf::from).collect())
}

/// FTP/FTPS-anslutning från sidan Filöverföring.
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FtpRequest {
    /// "ftp", "ftps" (explicit) eller "ftps-implicit".
    pub protocol: String,
    pub host: String,
    pub port: Option<u16>,
    #[serde(default)]
    pub username: String,
    #[serde(default)]
    pub password: String,
    #[serde(default)]
    pub accept_invalid_cert: bool,
    pub path: Option<String>,
}

/// Öppnar en FTP- eller FTPS-flik. Kräver rätten att snabbansluta (en adress utan sparad anslutning).
#[tauri::command]
pub fn ftp_connect(state: State<Shared>, request: FtpRequest) -> R<SessionId> {
    let mut c = state.lock();
    c.require_global(remotish_core::security::QUICK_CONNECT, "ansluta med FTP")?;
    let params = remotish_session::ftp::FtpParams {
        host: request.host.trim().to_string(),
        port: request.port.filter(|p| *p > 0),
        username: request.username,
        password: request.password,
        security: crate::sftp::ftp_security(&request.protocol)?,
        accept_invalid_certs: request.accept_invalid_cert,
    };
    c.start_ftp(params, request.path.filter(|p| !p.trim().is_empty()))
}

/// En mapp på den här datorn (den lokala panelen i filöverföringen).
#[tauri::command]
pub fn local_list(path: Option<String>) -> R<crate::sftp::LocalListing> {
    crate::sftp::local_list(path)
}

#[tauri::command]
pub fn local_mkdir(dir: String, name: String) -> R<String> {
    crate::sftp::local_mkdir(&dir, &name)
}

/// Uppladdning av en fil som släppts i webbvyn (innehållet skickas rått; rubrikerna
/// `x-sftp-id` och `x-file-name` anger flik och filnamn).
#[tauri::command]
pub fn sftp_upload_data(state: State<Shared>, request: Request<'_>) -> R<()> {
    let header = |n: &str| request.headers().get(n).and_then(|v| v.to_str().ok()).map(str::to_string);
    let id: SessionId = header("x-sftp-id").and_then(|v| v.parse().ok()).ok_or("x-sftp-id saknas")?;
    let encoded = header("x-file-name").ok_or("x-file-name saknas")?;
    let name = percent_decode(&encoded);
    let name = crate::sftp::valid_name(&name)?.to_string();
    let InvokeBody::Raw(data) = request.body() else { return Err("Filinnehållet saknas".into()) };
    let mut c = state.lock();
    let dir = c.data_dir.join("tmp").join(format!("upload-{}", uuid::Uuid::new_v4().simple()));
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let local = dir.join(&name);
    std::fs::write(&local, data).map_err(|e| format!("{}: {e}", local.display()))?;
    c.sftp_upload(id, vec![local])
}

/// Avkodar `%XX` (filnamn i HTTP-rubriker måste vara ASCII).
fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%'
            && i + 2 < b.len()
            && let Some(v) = std::str::from_utf8(&b[i + 1..i + 3]).ok().and_then(|h| u8::from_str_radix(h, 16).ok())
        {
            out.push(v);
            i += 3;
            continue;
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[tauri::command]
pub fn sftp_download(state: State<Shared>, id: SessionId, names: Vec<String>, dir: Option<String>) -> R<()> {
    state.lock().sftp_download(id, names, dir.map(PathBuf::from))
}

// ---------- TFTP ----------

#[tauri::command]
pub fn tftp_view(state: State<Shared>) -> TftpView {
    state.lock().tftp_view()
}

#[tauri::command]
pub fn tftp_start(state: State<Shared>, settings: TftpSettings) -> R<TftpView> {
    state.lock().tftp_start(settings)
}

#[tauri::command]
pub fn tftp_stop(state: State<Shared>) -> TftpView {
    state.lock().tftp_stop()
}

#[tauri::command]
pub fn tftp_clear_log(state: State<Shared>) -> TftpView {
    state.lock().tftp_clear_log()
}

// ---------- skript ----------

#[tauri::command]
pub fn scripts_view(state: State<Shared>) -> ScriptsView {
    state.lock().scripts_view()
}

#[tauri::command]
pub fn script_run_file(state: State<Shared>, path: String, args: Option<Vec<String>>) -> R<u64> {
    state.lock().script_run_file(PathBuf::from(path.trim().trim_matches('"')), args.unwrap_or_default())
}

#[tauri::command]
pub fn script_run_source(state: State<Shared>, name: String, source: String, language: String) -> R<u64> {
    state.lock().script_run(name.clone(), PathBuf::from(name), source, &language, Vec::new())
}

#[tauri::command]
pub fn script_stop(state: State<Shared>, id: Option<u64>) {
    state.lock().script_stop(id);
}

#[tauri::command]
pub fn script_dialog_reply(state: State<Shared>, id: u64, button: Option<i32>, text: Option<String>) -> R<()> {
    state.lock().script_dialog_reply(id, button, text)
}

#[tauri::command]
pub fn script_clear_log(state: State<Shared>) {
    state.lock().script_clear_log();
}

#[cfg(test)]
mod tests {
    #[test]
    fn percent() {
        assert_eq!(super::percent_decode("r%C3%A4kning%20v2.txt"), "räkning v2.txt");
        assert_eq!(super::percent_decode("100%"), "100%");
        assert_eq!(super::percent_decode("a%zzb"), "a%zzb");
    }
}
