//! Skript i det nya gränssnittet: kompatibla Python- och VBScript-skript
//! (`remotish-pyscript`, objektmodellen `crt`) och Rhai-skript (`script_rhai.rs`).
//!
//! Skripttrådarna läser en ögonblicksbild av terminalflikarna (uppdateras av pumpen) och skickar
//! begäran (skicka, logga, urklipp, aktivera, ansluta, dialoger) som pumpen utför. Dialoger visas
//! som modala fönster i webbvyn och besvaras med kommandot `script_dialog_reply`.

use crate::controller::Controller;
use crate::script_rhai::{ScriptRequest, ScriptRun as RhaiRun};
use remotish_core::NodeType;
use remotish_core::settings::parse_quick_connect;
use remotish_pyscript::{ConnectTarget, ScriptHost};
use remotish_session::manager::{SendTarget, SessionId};
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, MutexGuard};
use tauri::Emitter;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

#[derive(Debug, Clone, Default)]
pub struct TabInfo {
    pub sid: SessionId,
    pub caption: String,
    pub connected: bool,
    /// Sessionen har avslutats (fliken finns kvar).
    pub closed: bool,
    pub screen: String,
    pub rows: usize,
    pub cols: usize,
    /// 1-baserad (rad, kolumn).
    pub cursor: (usize, usize),
}

pub enum HostRequest {
    Send(SessionId, Vec<u8>),
    Log(String),
    Clipboard(String),
    Activate(SessionId),
    Disconnect(SessionId),
    /// Anslut till en sparad anslutning (`/S "namn"`) eller snabbanslutning; svaret är flikens sid.
    Connect(String, Sender<Result<SessionId, String>>),
    /// `crt.Dialog.MessageBox`: meddelande, rubrik, knappar; svaret är ID-värdet (IDOK, IDYES …).
    MessageBox(String, String, u32, Sender<i32>),
    /// `crt.Dialog.Prompt`: meddelande, rubrik, standardvärde, lösenord; `None` = Avbryt.
    Prompt(String, String, String, bool, Sender<Option<String>>),
    /// Övriga delar av objektmodellen (`ScriptHost::ext`, se `script_ext.rs`): fliken (om den finns),
    /// namn och argument. Svaret kan komma senare (filöverföringar).
    Ext(Option<SessionId>, String, Vec<String>, Sender<Result<remotish_pyscript::ExtValue, String>>),
}

/// Värd för Python/VBScript-skript: flikarna som skriptet ser och en kö av begäran.
pub struct AppHost {
    pub tabs: Mutex<Vec<TabInfo>>,
    pub active: Mutex<usize>,
    clipboard: Mutex<String>,
    tx: Mutex<Sender<HostRequest>>,
}

impl AppHost {
    pub fn new(tx: Sender<HostRequest>) -> Self {
        Self { tabs: Mutex::new(Vec::new()), active: Mutex::new(0), clipboard: Mutex::new(String::new()), tx: Mutex::new(tx) }
    }

    fn request(&self, r: HostRequest) {
        let _ = lock(&self.tx).send(r);
    }

    fn tab(&self, i: usize) -> Option<TabInfo> {
        lock(&self.tabs).get(i).cloned()
    }

    pub fn index_of(&self, sid: SessionId) -> Option<usize> {
        lock(&self.tabs).iter().position(|t| t.sid == sid)
    }
}

/// Tolkar crt-skript-API:ts anslutningssträng: `/S "namn"` (sparad session) eller `/SSH2 /L user host`.
pub fn parse_connect_spec(spec: &str) -> ConnectSpec {
    let s = spec.trim();
    if let Some(rest) = s.strip_prefix("/S ").or_else(|| s.strip_prefix("/s ")) {
        return ConnectSpec::Saved(rest.trim().trim_matches('"').to_string());
    }
    let parts: Vec<&str> = s.split_whitespace().collect();
    let (mut user, mut port, mut host) = (None, None, None);
    let mut proto = "ssh";
    let mut i = 0;
    while i < parts.len() {
        match parts[i].to_ascii_uppercase().as_str() {
            "/SSH2" | "/SSH1" => proto = "ssh",
            "/TELNET" => proto = "telnet",
            "/L" => {
                user = parts.get(i + 1).map(|s| s.to_string());
                i += 1;
            }
            "/P" => {
                port = parts.get(i + 1).and_then(|p| p.parse::<u16>().ok());
                i += 1;
            }
            p if !p.starts_with('/') => host = Some(parts[i].to_string()),
            _ => {}
        }
        i += 1;
    }
    let mut q = format!("{proto}://");
    if let Some(u) = user {
        q.push_str(&u);
        q.push('@');
    }
    q.push_str(&host.unwrap_or_default());
    if let Some(p) = port {
        q.push_str(&format!(":{p}"));
    }
    ConnectSpec::Quick(q)
}

#[derive(Debug, PartialEq)]
pub enum ConnectSpec {
    Saved(String),
    Quick(String),
}

impl ScriptHost for AppHost {
    fn send(&self, tab: usize, data: &[u8]) {
        if let Some(t) = self.tab(tab) {
            self.request(HostRequest::Send(t.sid, data.to_vec()));
        }
    }
    fn tab_count(&self) -> usize {
        lock(&self.tabs).len()
    }
    fn active_tab(&self) -> usize {
        *lock(&self.active)
    }
    fn activate_tab(&self, tab: usize) {
        if let Some(t) = self.tab(tab) {
            *lock(&self.active) = tab;
            self.request(HostRequest::Activate(t.sid));
        }
    }
    fn tab_caption(&self, tab: usize) -> String {
        self.tab(tab).map(|t| t.caption).unwrap_or_default()
    }
    fn connected(&self, tab: usize) -> bool {
        self.tab(tab).is_some_and(|t| t.connected)
    }
    fn screen_text(&self, tab: usize) -> String {
        self.tab(tab).map(|t| t.screen).unwrap_or_default()
    }
    fn screen_rows(&self, tab: usize) -> usize {
        self.tab(tab).map(|t| t.rows).unwrap_or(24)
    }
    fn screen_cols(&self, tab: usize) -> usize {
        self.tab(tab).map(|t| t.cols).unwrap_or(80)
    }
    fn cursor(&self, tab: usize) -> (usize, usize) {
        self.tab(tab).map(|t| t.cursor).unwrap_or((1, 1))
    }
    fn log(&self, msg: &str) {
        self.request(HostRequest::Log(msg.to_string()));
    }
    fn clipboard_set(&self, text: &str) {
        *lock(&self.clipboard) = text.to_string();
        self.request(HostRequest::Clipboard(text.to_string()));
    }
    fn clipboard_get(&self) -> String {
        lock(&self.clipboard).clone()
    }
    fn disconnect(&self, tab: usize) {
        if let Some(t) = self.tab(tab) {
            self.request(HostRequest::Disconnect(t.sid));
        }
    }
    fn message_box(&self, msg: &str, title: &str, buttons: u32) -> i32 {
        let (tx, rx) = channel();
        self.request(HostRequest::MessageBox(msg.to_string(), title.to_string(), buttons, tx));
        rx.recv().unwrap_or(remotish_pyscript::consts::IDCANCEL)
    }
    fn prompt(&self, msg: &str, title: &str, default: &str, password: bool) -> Option<String> {
        let (tx, rx) = channel();
        self.request(HostRequest::Prompt(msg.to_string(), title.to_string(), default.to_string(), password, tx));
        rx.recv().ok().flatten()
    }
    /// `crt.Dialog.FileOpenDialog`: Windows filväljare (testsvar i bakgrundsläget, crt_ui.rs).
    fn file_open_dialog(&self, title: &str, _button: &str, default: &str, filter: &str) -> Option<String> {
        if std::env::var_os("REMOTISH_NO_NATIVE_DIALOGS").is_some() && !crate::background_window() {
            return Some(default.to_string()).filter(|d| !d.is_empty());
        }
        crate::crt_ui::file_open_dialog(title, default, filter)
    }
    /// `os.startfile` / `WScript.Shell.Run "<sökväg>"`: öppnar filen eller mappen med Windows standardprogram.
    fn open_path(&self, path: &Path) {
        if std::env::var_os("REMOTISH_NO_NATIVE_DIALOGS").is_some() {
            self.log(&format!("öppna {}", path.display()));
            return;
        }
        let _ = std::process::Command::new("explorer.exe").arg(path).spawn();
    }
    fn ext(&self, tab: usize, name: &str, args: &[String]) -> Result<remotish_pyscript::ExtValue, String> {
        use remotish_pyscript::{ExtValue, ext_names as n};
        let (tx, rx) = channel();
        self.request(HostRequest::Ext(self.tab(tab).map(|t| t.sid), name.to_string(), args.to_vec(), tx));
        // Filöverföringar kan ta lång tid; svaret kommer när de är klara.
        let v = rx.recv().map_err(|_| "Inget svar från appen".to_string())??;
        // Nya flikar (även SFTP-fliken från ConnectSftp): svaret är sessionens id, skriptet ser
        // flikens index när den anslutit.
        if matches!(name, n::TAB_CLONE | n::CONFIG_CONNECT | n::TAB_CONNECT_SFTP)
            && let ExtValue::Int(sid) = v
        {
            return self.wait_for_tab(sid as SessionId).map(|i| ExtValue::Int(i as i64));
        }
        Ok(v)
    }
    fn print_to_screen(&self, tab: usize, text: &str) {
        let _ = self.ext(tab, "Screen.SendToScreen", &[text.to_string()]);
    }
    fn send_special(&self, tab: usize, name: &str) {
        if let Err(e) = self.ext(tab, "Screen.SendSpecial", &[name.to_string()]) {
            self.log(&e);
        }
    }
    fn remote_address(&self, tab: usize) -> String {
        match self.ext(tab, "Session.RemoteAddress", &[]) {
            Ok(remotish_pyscript::ExtValue::Str(s)) => s,
            _ => String::new(),
        }
    }
    fn log_file(&self, tab: usize) -> Option<PathBuf> {
        match self.ext(tab, "Session.LogFileName", &[]) {
            Ok(remotish_pyscript::ExtValue::Str(s)) if !s.is_empty() => Some(PathBuf::from(s)),
            _ => None,
        }
    }
    fn set_log_file(&self, tab: usize, path: &str) {
        let _ = self.ext(tab, "Session.SetLogFileName", &[path.to_string()]);
    }
    fn logging(&self, tab: usize) -> bool {
        matches!(self.ext(tab, "Session.Logging", &[]), Ok(remotish_pyscript::ExtValue::Bool(true)))
    }
    fn set_logging(&self, tab: usize, enabled: bool, append: bool, raw: bool) -> Result<(), String> {
        let b = |v: bool| if v { "1".to_string() } else { "0".to_string() };
        self.ext(tab, "Session.Log", &[b(enabled), b(append), b(raw)]).map(|_| ())
    }
    fn connect(&self, spec: &str, _target: ConnectTarget) -> Result<usize, String> {
        let (tx, rx) = channel();
        self.request(HostRequest::Connect(spec.to_string(), tx));
        // Lång tidsgräns: anslutningen kan vänta på att användaren anger ett lösenord.
        let sid = rx.recv_timeout(std::time::Duration::from_secs(600)).map_err(|_| "Inget svar från appen".to_string())??;
        self.wait_for_tab(sid)
    }
}

impl AppHost {
    /// Väntar tills sessionen finns bland skriptets flikar och är ansluten (eller misslyckats).
    fn wait_for_tab(&self, sid: SessionId) -> Result<usize, String> {
        // Connect returnerar först när sessionen är ansluten (eller misslyckats),
        // så att skriptet direkt kan vänta på prompten.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
        let mut seen = false;
        while std::time::Instant::now() < deadline {
            match self.index_of(sid) {
                Some(i) => {
                    seen = true;
                    *lock(&self.active) = i;
                    match self.tab(i) {
                        Some(t) if t.connected => return Ok(i),
                        Some(t) if t.closed => return Err(format!("Anslutningen misslyckades: {}", t.caption)),
                        _ => {}
                    }
                }
                // Fliken försvann efter att ha visats: anslutningen misslyckades och stängdes.
                None if seen => return Err("Anslutningen misslyckades".into()),
                None => {}
            }
            std::thread::sleep(std::time::Duration::from_millis(25));
        }
        Err(if seen { "Anslutningen blev inte klar inom 60 sekunder".into() } else { "Fliken öppnades inte".into() })
    }
}

/// Knappar (etikett, ID) för en MessageBox-typ (låga 4 bitar av `buttons`).
pub fn message_buttons(buttons: u32) -> Vec<DialogButton> {
    use remotish_pyscript::consts::*;
    let list: &[(&str, i32)] = match buttons & 0xF {
        BUTTON_CANCEL => &[("OK", IDOK), ("Avbryt", IDCANCEL)],
        BUTTON_ABORTRETRYIGNORE => &[("Avbryt", IDABORT), ("Försök igen", IDRETRY), ("Ignorera", IDIGNORE)],
        BUTTON_YESNOCANCEL => &[("Ja", IDYES), ("Nej", IDNO), ("Avbryt", IDCANCEL)],
        BUTTON_YESNO => &[("Ja", IDYES), ("Nej", IDNO)],
        BUTTON_RETRYCANCEL => &[("Försök igen", IDRETRY), ("Avbryt", IDCANCEL)],
        _ => &[("OK", IDOK)],
    };
    list.iter().map(|(l, v)| DialogButton { label: l.to_string(), value: *v }).collect()
}

/// Ikon för en MessageBox (bitarna 0x10–0x40 som i Windows).
pub fn message_icon(buttons: u32) -> &'static str {
    match buttons & 0xF0 {
        0x10 => "error",
        0x20 => "question",
        0x30 => "warning",
        0x40 => "info",
        _ => "none",
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct DialogButton {
    pub label: String,
    pub value: i32,
}

/// En dialog som ett skript väntar på, som webbvyn visar.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScriptDialog {
    pub id: u64,
    pub script: String,
    /// `message` eller `prompt`.
    pub kind: &'static str,
    pub title: String,
    pub message: String,
    pub buttons: Vec<DialogButton>,
    pub icon: &'static str,
    pub default_value: String,
    pub password: bool,
}

enum Reply {
    Message(Sender<i32>),
    Prompt(Sender<Option<String>>),
}

struct PendingDialog {
    dialog: ScriptDialog,
    run: u64,
    reply: Reply,
}

struct PyRun {
    id: u64,
    name: String,
    language: &'static str,
    run: remotish_pyscript::ScriptRun,
    host: Arc<AppHost>,
    rx: Receiver<HostRequest>,
    started: String,
}

struct RhaiEntry {
    id: u64,
    sid: SessionId,
    run: RhaiRun,
    started: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RunningScript {
    pub id: u64,
    pub name: String,
    pub language: &'static str,
    pub started: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScriptLogLine {
    pub time: String,
    pub script: String,
    pub text: String,
    /// `info`, `success`, `error`.
    pub tone: &'static str,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScriptsView {
    pub running: Vec<RunningScript>,
    pub log: Vec<ScriptLogLine>,
    pub dialogs: Vec<ScriptDialog>,
    pub recent: Vec<String>,
    pub vbscript: bool,
    /// Windows JScript-motor finns (rubriken `# $language = "JScript"`).
    pub jscript: bool,
}

#[derive(Default)]
pub struct Scripts {
    py: Vec<PyRun>,
    rhai: Vec<RhaiEntry>,
    dialogs: Vec<PendingDialog>,
    pub log: Vec<ScriptLogLine>,
    next: u64,
    pub recent: Vec<String>,
    /// Skript som användaren stoppat (ett Rhai-skript som väntar avslutas annars som "klart").
    stopped: Vec<u64>,
}

fn now() -> String {
    chrono::Local::now().format("%H:%M:%S").to_string()
}

/// Byter radslut (`\n` och `\r\n`) mot `\r`.
pub fn lf_to_cr(b: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(b.len());
    for (i, &c) in b.iter().enumerate() {
        match c {
            b'\n' if i > 0 && b[i - 1] == b'\r' => {}
            b'\n' => out.push(b'\r'),
            c => out.push(c),
        }
    }
    out
}

/// Språk för en skriptfil: Python/VBScript enligt rubriken eller filändelsen, annars Rhai för `.rhai`.
pub fn language_for(source: &str, path: &Path) -> Result<&'static str, String> {
    match remotish_pyscript::ScriptLanguage::detect(source, path) {
        Some(remotish_pyscript::ScriptLanguage::Python) => Ok("python"),
        Some(remotish_pyscript::ScriptLanguage::VBScript) => Ok("vbscript"),
        Some(remotish_pyscript::ScriptLanguage::JScript) => Ok("jscript"),
        None if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("rhai")) => Ok("rhai"),
        None => Err(format!("Okänt skriptspråk för {} (använd .py, .vbs, .js eller .rhai)", path.display())),
    }
}

impl Scripts {
    /// Tomt tillstånd med listan över senast körda skript från datakatalogen.
    pub fn load(data_dir: &Path) -> Self {
        let recent = std::fs::read_to_string(data_dir.join("recent-scripts.json")).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default();
        Self { recent, ..Default::default() }
    }
}

impl Controller {
    fn recent_path(&self) -> PathBuf {
        self.data_dir.join("recent-scripts.json")
    }

    fn remember_script(&mut self, path: &Path) {
        let p = path.display().to_string();
        let file = self.recent_path();
        let r = &mut self.extras.scripts.recent;
        r.retain(|x| !x.eq_ignore_ascii_case(&p));
        r.insert(0, p);
        r.truncate(10);
        let _ = std::fs::write(file, serde_json::to_string_pretty(r).unwrap_or_default());
    }

    pub fn scripts_view(&self) -> ScriptsView {
        let s = &self.extras.scripts;
        let mut running: Vec<RunningScript> = s.py.iter().map(|p| RunningScript { id: p.id, name: p.name.clone(), language: p.language, started: p.started.clone() }).collect();
        running.extend(s.rhai.iter().map(|r| RunningScript { id: r.id, name: r.run.name.clone(), language: "rhai", started: r.started.clone() }));
        running.sort_by_key(|r| r.id);
        ScriptsView {
            running,
            log: s.log.clone(),
            dialogs: s.dialogs.iter().map(|d| d.dialog.clone()).collect(),
            recent: s.recent.clone(),
            vbscript: remotish_pyscript::vbscript_available(),
            jscript: remotish_pyscript::jscript_available(),
        }
    }

    fn emit_scripts(&self) {
        let _ = self.app.emit("scripts", self.scripts_view());
    }

    pub fn script_log(&mut self, script: &str, text: impl Into<String>, tone: &'static str) {
        let line = ScriptLogLine { time: now(), script: script.to_string(), text: text.into(), tone };
        let _ = self.app.emit("script-log", &line);
        let log = &mut self.extras.scripts.log;
        log.push(line);
        if log.len() > 1000 {
            let n = log.len() - 1000;
            log.drain(..n);
        }
    }

    pub fn script_clear_log(&mut self) {
        self.extras.scripts.log.clear();
        self.emit_scripts();
    }

    /// Kör en skriptfil. Språket väljs efter rubrik eller filändelse.
    pub fn script_run_file(&mut self, path: PathBuf, args: Vec<String>) -> Result<u64, String> {
        let source = std::fs::read_to_string(&path).map_err(|e| format!("Kunde inte läsa {}: {e}", path.display()))?;
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "skript".into());
        let language = language_for(&source, &path)?;
        self.remember_script(&path);
        self.script_run(name, path, source, language, args)
    }

    /// Kör skriptkod (`language` = `python`, `vbscript`, `jscript` eller `rhai`).
    pub fn script_run(&mut self, name: String, path: PathBuf, source: String, language: &str, args: Vec<String>) -> Result<u64, String> {
        self.extras.scripts.next += 1;
        let id = self.extras.scripts.next;
        match language {
            "rhai" => {
                let sid = self.extras.active_terminal.filter(|s| self.terminals.contains_key(s)).ok_or("Öppna en terminalflik först – Rhai-skript körs mot aktiv session")?;
                let run = RhaiRun::start(name.clone(), source);
                if let Some(t) = self.terminals.get(&sid) {
                    run.feed("", Some(t.term.screen_text()));
                }
                self.extras.scripts.rhai.push(RhaiEntry { id, sid, run, started: now() });
            }
            "python" | "vbscript" | "jscript" => {
                if language == "vbscript" && !remotish_pyscript::vbscript_available() {
                    return Err("VBScript-motorn finns inte på den här datorn".into());
                }
                if language == "jscript" && !remotish_pyscript::jscript_available() {
                    return Err("JScript-motorn finns inte på den här datorn".into());
                }
                let (tx, rx) = channel();
                let host = Arc::new(AppHost::new(tx));
                self.refresh_host(&host);
                let script_tab = self.extras.active_terminal.and_then(|sid| host.index_of(sid));
                let options = remotish_pyscript::ScriptOptions { source, path, args, script_tab, ..Default::default() };
                let (run, language) = match language {
                    "vbscript" => (remotish_pyscript::ScriptRun::start_vbscript(options, host.clone()), "vbscript"),
                    "jscript" => (remotish_pyscript::ScriptRun::start_jscript(options, host.clone()), "jscript"),
                    _ => (remotish_pyscript::ScriptRun::start_with(options, host.clone()), "python"),
                };
                self.extras.scripts.py.push(PyRun { id, name: name.clone(), language, run, host, rx, started: now() });
            }
            other => return Err(format!("Okänt skriptspråk: {other}")),
        }
        self.script_log(&name, "Startat", "info");
        self.set_status(format!("Kör skriptet {name}"));
        self.emit_scripts();
        Ok(id)
    }

    /// Stoppar ett skript (eller alla med `None`). Väntande dialoger stängs.
    pub fn script_stop(&mut self, id: Option<u64>) {
        let s = &mut self.extras.scripts;
        for p in s.py.iter().filter(|p| id.is_none_or(|i| i == p.id)) {
            p.run.stop();
            s.stopped.push(p.id);
        }
        for r in s.rhai.iter().filter(|r| id.is_none_or(|i| i == r.id)) {
            r.run.stop();
            s.stopped.push(r.id);
        }
        // Väntande dialoger besvaras med Avbryt så att skriptet vaknar.
        let (cancel, keep): (Vec<_>, Vec<_>) = std::mem::take(&mut s.dialogs).into_iter().partition(|d| id.is_none_or(|i| i == d.run));
        s.dialogs = keep;
        for d in cancel {
            match d.reply {
                Reply::Message(tx) => {
                    let _ = tx.send(remotish_pyscript::consts::IDCANCEL);
                }
                Reply::Prompt(tx) => {
                    let _ = tx.send(None);
                }
            }
            let _ = self.app.emit("script-dialog-closed", d.dialog.id);
        }
        self.emit_scripts();
    }

    /// Svar från webbvyn på en skriptdialog.
    pub fn script_dialog_reply(&mut self, dialog: u64, button: Option<i32>, text: Option<String>) -> Result<(), String> {
        let s = &mut self.extras.scripts;
        let i = s.dialogs.iter().position(|d| d.dialog.id == dialog).ok_or("Dialogen väntar inte längre")?;
        let d = s.dialogs.remove(i);
        match d.reply {
            Reply::Message(tx) => {
                let _ = tx.send(button.unwrap_or(remotish_pyscript::consts::IDCANCEL));
            }
            Reply::Prompt(tx) => {
                let _ = tx.send(text);
            }
        }
        let _ = self.app.emit("script-dialog-closed", dialog);
        Ok(())
    }

    /// Uppdaterar skriptvärdens bild av flikarna (1-baserade i skripten, i öppningsordning).
    fn refresh_host(&self, host: &AppHost) {
        let tabs: Vec<TabInfo> = self
            .terminal_ids()
            .iter()
            .filter_map(|sid| {
                let t = self.terminals.get(sid)?;
                Some(TabInfo {
                    sid: *sid,
                    caption: t.title.clone(),
                    connected: !t.closed && self.sessions.get(*sid).is_some_and(|s| s.connected),
                    closed: t.closed,
                    screen: t.term.screen_text(),
                    rows: t.term.rows(),
                    cols: t.term.cols(),
                    cursor: (t.term.cursor_row() + 1, t.term.cursor_col() + 1),
                })
            })
            .collect();
        let mut tabs = tabs;
        // SFTP-flikar (`Tab.ConnectSftp`) efter terminalerna; deras id-serie börjar högre.
        tabs.extend(self.sftp_script_tabs());
        if let Some(i) = self.extras.active_terminal.and_then(|a| tabs.iter().position(|t| t.sid == a)) {
            *lock(&host.active) = i;
        }
        *lock(&host.tabs) = tabs;
    }

    /// Matar skripten med data från en session (anropas av pumpen).
    pub fn scripts_feed(&mut self, sid: SessionId, data: &[u8]) {
        let s = &self.extras.scripts;
        if s.py.is_empty() && !s.rhai.iter().any(|r| r.sid == sid) {
            return;
        }
        let text = String::from_utf8_lossy(data).into_owned();
        for p in &s.py {
            if let Some(i) = p.host.index_of(sid) {
                p.run.feed(i, &text);
            }
        }
        if s.rhai.iter().any(|r| r.sid == sid) {
            let screen = self.terminals.get(&sid).map(|t| t.term.screen_text());
            for r in s.rhai.iter().filter(|r| r.sid == sid) {
                r.run.feed(&text, screen.clone());
            }
        }
    }

    /// Utför skriptens begäran och städar färdiga skript. Anropas varje pumpvarv.
    pub fn scripts_pump(&mut self) {
        self.script_more_pump();
        if self.extras.scripts.py.is_empty() && self.extras.scripts.rhai.is_empty() {
            return;
        }
        let mut changed = false;
        // Rhai
        let mut rhai = std::mem::take(&mut self.extras.scripts.rhai);
        for r in &mut rhai {
            for req in r.run.poll() {
                match req {
                    ScriptRequest::Send(b) => {
                        self.sessions.send(&SendTarget::One(r.sid), &b);
                    }
                    ScriptRequest::SendAll(b) => {
                        self.sessions.send(&SendTarget::All, &b);
                    }
                    ScriptRequest::Log(m) => {
                        let name = r.run.name.clone();
                        self.set_status(format!("{name}: {m}"));
                        self.script_log(&name, m, "info");
                    }
                    ScriptRequest::Finished(res) => {
                        let name = r.run.name.clone();
                        self.script_finished(r.id, &name, res);
                        changed = true;
                    }
                }
            }
        }
        rhai.retain(|r| r.run.finished.is_none());
        rhai.append(&mut self.extras.scripts.rhai);
        self.extras.scripts.rhai = rhai;

        // Python/VBScript
        let runs = std::mem::take(&mut self.extras.scripts.py);
        let mut keep = Vec::new();
        for pr in runs {
            self.refresh_host(&pr.host);
            while let Ok(req) = pr.rx.try_recv() {
                self.host_request(&pr, req);
            }
            match pr.run.finished() {
                Some(res) => {
                    self.script_finished(pr.id, &pr.name, res);
                    // Dialoger från ett avslutat skript tas bort.
                    let id = pr.id;
                    let closed: Vec<u64> = self.extras.scripts.dialogs.iter().filter(|d| d.run == id).map(|d| d.dialog.id).collect();
                    self.extras.scripts.dialogs.retain(|d| d.run != id);
                    for d in closed {
                        let _ = self.app.emit("script-dialog-closed", d);
                    }
                    changed = true;
                }
                None => keep.push(pr),
            }
        }
        keep.append(&mut self.extras.scripts.py);
        self.extras.scripts.py = keep;
        if changed {
            self.emit_scripts();
        }
    }

    fn script_finished(&mut self, id: u64, name: &str, res: Result<(), String>) {
        let stopped = self.extras.scripts.stopped.contains(&id);
        self.extras.scripts.stopped.retain(|s| *s != id);
        let (msg, tone) = match res {
            _ if stopped => (format!("Skriptet {name} stoppades"), "info"),
            Ok(()) => (format!("Skriptet {name} är klart"), "success"),
            Err(e) if e.contains(remotish_pyscript::STOPPED_MESSAGE) || e.contains("avbrutet") => (format!("Skriptet {name} stoppades"), "info"),
            Err(e) => (format!("Skriptet {name} misslyckades: {e}"), "error"),
        };
        self.set_status(msg.clone());
        self.script_log(name, msg, tone);
    }

    fn host_request(&mut self, pr: &PyRun, req: HostRequest) {
        match req {
            HostRequest::Send(sid, b) if self.extras.sftp.tabs.contains_key(&sid) => self.sftp_console_input(sid, &b),
            HostRequest::Send(sid, b) => {
                // Kompatibla skript skickar ofta bara "\n"; cmd och PowerShell i ConPTY kör inte
                // raden utan CR, så radslut blir CR mot lokala skal.
                let local = self.terminals.get(&sid).is_some_and(|t| t.protocol == remotish_core::Protocol::LocalShell);
                let b = if local { lf_to_cr(&b) } else { b };
                self.sessions.send(&SendTarget::One(sid), &b);
            }
            HostRequest::Log(m) => {
                self.set_status(format!("{}: {m}", pr.name));
                self.script_log(&pr.name, m, "info");
            }
            HostRequest::Clipboard(t) => {
                let _ = self.app.emit("clipboard", t);
            }
            HostRequest::Activate(sid) => {
                self.extras.active_terminal = Some(sid);
                let _ = self.app.emit("activate-session", sid);
            }
            HostRequest::Disconnect(sid) => self.disconnect(sid),
            HostRequest::Ext(sid, name, args, reply) => {
                self.script_ext(sid, &name, args, reply);
                self.refresh_host(&pr.host);
            }
            HostRequest::MessageBox(msg, title, buttons, reply) => {
                self.extras.scripts.next += 1;
                let dialog = ScriptDialog {
                    id: self.extras.scripts.next,
                    script: pr.name.clone(),
                    kind: "message",
                    title,
                    message: msg,
                    buttons: message_buttons(buttons),
                    icon: message_icon(buttons),
                    default_value: String::new(),
                    password: false,
                };
                let _ = self.app.emit("script-dialog", &dialog);
                self.extras.scripts.dialogs.push(PendingDialog { dialog, run: pr.id, reply: Reply::Message(reply) });
            }
            HostRequest::Prompt(msg, title, value, password, reply) => {
                self.extras.scripts.next += 1;
                let dialog = ScriptDialog {
                    id: self.extras.scripts.next,
                    script: pr.name.clone(),
                    kind: "prompt",
                    title,
                    message: msg,
                    buttons: Vec::new(),
                    icon: "none",
                    default_value: value,
                    password,
                };
                let _ = self.app.emit("script-dialog", &dialog);
                self.extras.scripts.dialogs.push(PendingDialog { dialog, run: pr.id, reply: Reply::Prompt(reply) });
            }
            HostRequest::Connect(spec, reply) => {
                let before: std::collections::HashSet<SessionId> = self.terminals.keys().copied().collect();
                let result: Result<(), String> = match parse_connect_spec(&spec) {
                    ConnectSpec::Saved(name) => {
                        let id = self.snapshot.items.iter().find(|i| i.node_type == NodeType::Connection && i.text.eq_ignore_ascii_case(&name)).map(|i| i.id);
                        match id {
                            Some(id) => match self.connect_item(id, None) {
                                Ok(None) => Ok(()),
                                Ok(Some(req)) => {
                                    // Användaren får lösenordsfrågan och skriptet väntar
                                    // på svaret (se Controller::continue_with_password/cancel_password).
                                    if let Some(p) = self.pending.get_mut(&req.request_id) {
                                        p.script_reply = Some(reply);
                                    }
                                    let _ = self.app.emit("password-request", &req);
                                    self.refresh_host(&pr.host);
                                    return;
                                }
                                Err(e) => Err(e),
                            },
                            None => Err(format!("Sessionen \"{name}\" finns inte")),
                        }
                    }
                    ConnectSpec::Quick(q) => match parse_quick_connect(&q) {
                        Some(s) => self.start(q.clone(), s, None, None).map(|_| ()),
                        None => Err(format!("Ogiltig anslutning: {spec}")),
                    },
                };
                let new_sid = self.terminals.keys().copied().find(|k| !before.contains(k));
                let _ = reply.send(result.and_then(|_| new_sid.ok_or_else(|| "Ingen terminalflik öppnades".to_string())));
                self.refresh_host(&pr.host);
            }
        }
    }
}

/// Används av tester: antal väntande dialoger.
#[cfg(test)]
impl Scripts {
    fn dialog_count(&self) -> usize {
        self.dialogs.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn connect_specs() {
        assert_eq!(parse_connect_spec("/S \"router1\""), ConnectSpec::Saved("router1".into()));
        assert_eq!(parse_connect_spec("/SSH2 /L admin /P 2222 10.0.0.1"), ConnectSpec::Quick("ssh://admin@10.0.0.1:2222".into()));
        assert_eq!(parse_connect_spec("/TELNET sw01"), ConnectSpec::Quick("telnet://sw01".into()));
    }

    #[test]
    fn message_box_buttons_and_icons() {
        use remotish_pyscript::consts::*;
        let b = message_buttons(BUTTON_YESNO | 0x20);
        assert_eq!(b.iter().map(|b| b.value).collect::<Vec<_>>(), vec![IDYES, IDNO]);
        assert_eq!(message_icon(BUTTON_YESNO | 0x20), "question");
        assert_eq!(message_buttons(0).len(), 1);
        assert_eq!(message_icon(0), "none");
        assert_eq!(Scripts::default().dialog_count(), 0);
    }

    #[test]
    fn newlines_for_local_shells() {
        assert_eq!(lf_to_cr(b"ls -al\n"), b"ls -al\r");
        assert_eq!(lf_to_cr(b"a\r\nb\n\nc\r"), b"a\rb\r\rc\r");
    }

    #[test]
    fn languages() {
        assert_eq!(language_for("print(1)", Path::new("a.py")).unwrap(), "python");
        assert_eq!(language_for("# $language = \"VBScript\"\nSub Main\nEnd Sub", Path::new("a.txt")).unwrap(), "vbscript");
        assert_eq!(language_for("send(\"x\");", Path::new("a.RHAI")).unwrap(), "rhai");
        assert!(language_for("x", Path::new("a.txt")).is_err());
    }

    /// Värden översätter skriptets anrop till begäran och väntar på dialogsvar.
    #[test]
    fn host_requests_and_dialog_replies() {
        let (tx, rx) = channel();
        let host = Arc::new(AppHost::new(tx));
        *lock(&host.tabs) = vec![TabInfo { sid: 7, caption: "a".into(), connected: true, ..Default::default() }];
        host.send(0, b"hej");
        host.send(5, b"ingen flik");
        assert!(matches!(rx.try_recv(), Ok(HostRequest::Send(7, b)) if b == b"hej"));
        assert!(rx.try_recv().is_err());
        let h = host.clone();
        let t = std::thread::spawn(move || h.prompt("Kommando?", "Rubrik", "ls", false));
        match rx.recv().unwrap() {
            HostRequest::Prompt(msg, title, def, pw, reply) => {
                assert_eq!((msg.as_str(), title.as_str(), def.as_str(), pw), ("Kommando?", "Rubrik", "ls", false));
                reply.send(Some("dir".into())).unwrap();
            }
            _ => panic!("prompt väntades"),
        }
        assert_eq!(t.join().unwrap().as_deref(), Some("dir"));
        host.clipboard_set("urklipp");
        assert_eq!(host.clipboard_get(), "urklipp");
    }
}
