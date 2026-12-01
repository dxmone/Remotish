//! Terminalfunktioner i gränssnittet:
//!
//! - Klona session (flikens snabbmeny).
//! - Kommandofönstret i gränssnittet synkat med `crt.CommandWindow` (Send Characters Immediately).
//! - Close/Clear on disconnect per session.
//! - Paste as Quotation (Global Options/Terminal "Quotation character(s)").
//! - Default-session: global mall som nya anslutningar, snabbanslutningar och XML-import utgår från.
//!   Mappens arv (A5m) gäller ovanpå: en del som ärvs tar mappens värden.
//! - Export/import av sessioner som SecureCRT-XML (`crt_xml.rs`, kompatibilitet).
//! - Logon Actions: `\s`/`\w`, Hide, "Send initial carriage return" och inloggningsskript.
//! - `crt.Dialog.FileOpenDialog` i appens skriptvärd.
//! - Utskrift av skärm/markering, `crt.ActivePrinter`, `Screen.Print`/`Session.Print` (`crt_print.rs`).
//!
//! Testkrok: i bakgrundsläget (`REMOTISH_BACKGROUND_WINDOW=1`) visas aldrig en filväljare. Svaren tas
//! från en kö som helhetstesterna fyller med `dialog_test_answers`; tom kö = Avbryt.

use crate::commands::Shared;
use crate::controller::Controller;
use remotish_core::{ConnectionSettings, NodeType, Protocol};
use remotish_session::manager::SessionId;
use serde::{Deserialize, Serialize};
use std::collections::{HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};
use tauri::{Emitter, State};
use uuid::Uuid;

type R<T> = Result<T, String>;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

// ---------------------------------------------------------------------------
// Testkrok för filväljare
// ---------------------------------------------------------------------------

static DIALOG_ANSWERS: Mutex<VecDeque<String>> = Mutex::new(VecDeque::new());

/// I bakgrundsläget: nästa testsvar (`None` = Avbryt) i stället för en riktig dialog. Utanför
/// bakgrundsläget `None`, och dialogen visas som vanligt.
pub fn test_dialog_answer() -> Option<Option<String>> {
    if !crate::background_window() {
        return None;
    }
    Some(lock(&DIALOG_ANSWERS).pop_front().filter(|s| !s.is_empty()))
}

/// Svar för kommande filväljare (bara i bakgrundsläget, för helhetstesterna). En tom text = Avbryt;
/// flera filer separeras med `;`.
#[tauri::command]
pub fn dialog_test_answers(answers: Vec<String>) -> R<()> {
    if !crate::background_window() {
        return Err("Testsvar kan bara ges i bakgrundsläget".into());
    }
    lock(&DIALOG_ANSWERS).extend(answers);
    Ok(())
}

/// Ett filter i formen `"Text (*.txt)|*.txt|Alla (*.*)|*.*||"` (crt-skript-API:t) som (namn, filändelser).
pub fn parse_filter(filter: &str) -> Vec<(String, Vec<String>)> {
    let parts: Vec<&str> = filter.split('|').collect();
    let mut out = Vec::new();
    for pair in parts.chunks(2) {
        if let [label, pattern] = pair
            && !label.is_empty()
        {
            let exts: Vec<String> = pattern.split(';').map(|p| p.trim().trim_start_matches("*.").to_string()).filter(|e| !e.is_empty() && e != "*").collect();
            if !exts.is_empty() {
                out.push((label.to_string(), exts));
            }
        }
    }
    out
}

/// `crt.Dialog.FileOpenDialog(title, buttonLabel, defaultFilename, filter)`: Windows filväljare
/// (eller testsvaret i bakgrundsläget). `None` = Avbryt.
pub fn file_open_dialog(title: &str, default: &str, filter: &str) -> Option<String> {
    if let Some(answer) = test_dialog_answer() {
        return answer;
    }
    let mut d = rfd::FileDialog::new();
    if !title.is_empty() {
        d = d.set_title(title);
    }
    let default = Path::new(default);
    if let Some(dir) = default.parent().filter(|p| p.is_dir()) {
        d = d.set_directory(dir);
    }
    if let Some(name) = default.file_name() {
        d = d.set_file_name(name.to_string_lossy());
    }
    for (label, exts) in parse_filter(filter) {
        d = d.add_filter(label, &exts);
    }
    d.pick_file().map(|p| p.display().to_string())
}

// ---------------------------------------------------------------------------
// Logon Actions
// ---------------------------------------------------------------------------

/// Ersätter `\s` (användarnamn) och `\w` (lösenord) i ett svar; `\\` blir `\`.
/// Andra escape-tecken lämnas orörda.
pub fn expand_logon(send: &str, user: &str, password: &str) -> String {
    let mut out = String::with_capacity(send.len());
    let mut it = send.chars().peekable();
    while let Some(c) = it.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match it.peek() {
            Some('s') => {
                it.next();
                out.push_str(user);
            }
            Some('w') => {
                it.next();
                out.push_str(password);
            }
            Some('\\') => {
                it.next();
                out.push('\\');
            }
            _ => out.push('\\'),
        }
    }
    out
}

/// Inloggningsåtgärderna för en session: initial vagnretur först, sedan Expect/Send med `\s`/`\w`.
pub fn logon_script(settings: &ConnectionSettings, password: Option<&str>) -> remotish_session::logon::LogonScript {
    let user = settings.username.clone().unwrap_or_default();
    let mut steps = Vec::new();
    if settings.logon.initial_cr {
        // Ett tomt väntevillkor med tomt svar skickar bara Enter direkt vid anslutning.
        steps.push((String::new(), String::new()));
    }
    for (expect, send) in &settings.logon_actions {
        steps.push((expect.clone(), expand_logon(send, &user, password.unwrap_or(""))));
    }
    remotish_session::logon::LogonScript::new(&steps)
}

/// Sessioner vars inloggningsskript redan startats.
static LOGON_SCRIPT_STARTED: Mutex<Option<HashSet<SessionId>>> = Mutex::new(None);

/// Delar argumenten till inloggningsskriptet (citattecken håller ihop ord med mellanslag).
pub fn split_args(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quoted = false;
    let mut any = false;
    for c in s.chars() {
        match c {
            '"' => {
                quoted = !quoted;
                any = true;
            }
            c if c.is_whitespace() && !quoted => {
                if any || !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
                any = false;
            }
            c => cur.push(c),
        }
    }
    if any || !cur.is_empty() {
        out.push(cur);
    }
    out
}

impl Controller {
    /// Anropas när sessionen anslutits och efter varje inloggningssvar: när inloggningsåtgärderna
    /// är klara startas inloggningsskriptet (de automatiska inloggningsåtgärderna körs först).
    pub fn crt_logon_check(&mut self, sid: SessionId) {
        let Some(t) = self.terminals.get(&sid) else { return };
        if !t.connected || !t.logon.is_done() {
            return;
        }
        let Some(script) = t.settings.logon.script.clone().filter(|s| !s.trim().is_empty()) else { return };
        let args = split_args(t.settings.logon.script_args.as_deref().unwrap_or(""));
        if !lock(&LOGON_SCRIPT_STARTED).get_or_insert_with(HashSet::new).insert(sid) {
            return;
        }
        // Skriptet körs mot sessionen (dess flik är skriptets `crt.Screen`).
        let prev = self.extras.active_terminal;
        self.extras.active_terminal = Some(sid);
        let r = self.script_run_file(PathBuf::from(script.trim()), args);
        self.extras.active_terminal = prev.filter(|p| self.terminals.contains_key(p)).or(Some(sid));
        if let Err(e) = r {
            self.set_status(format!("Inloggningsskriptet kunde inte startas: {e}"));
        }
    }

    /// Close/Clear on disconnect (anropas när sessionen kopplats ner). En planerad automatisk
    /// återanslutning har företräde: fliken står då kvar.
    pub fn crt_on_closed(&mut self, sid: SessionId) {
        if let Some(set) = lock(&LOGON_SCRIPT_STARTED).as_mut() {
            set.remove(&sid);
        }
        let Some(t) = self.terminals.get_mut(&sid) else { return };
        if t.ext.reconnect_at.is_some() {
            return;
        }
        let (close, clear) = (t.settings.terminal.close_on_disconnect, t.settings.terminal.clear_on_disconnect);
        if clear {
            let seq = b"\x1b[H\x1b[2J\x1b[3J";
            t.term.feed(seq);
            t.output(seq);
        }
        if close {
            self.close_session(sid);
            let _ = self.app.emit("session-closed", sid);
            self.set_status("Sessionen stängdes när anslutningen bröts (Close on disconnect)");
        }
    }

    /// Klona session: en ny flik med samma inställningar och inloggning.
    pub fn clone_terminal(&mut self, sid: SessionId) -> R<SessionId> {
        let t = self.terminals.get(&sid).ok_or("Bara terminalsessioner kan klonas")?;
        let (title, settings, password, connection) = (t.title.clone(), t.settings.clone(), t.password.clone(), t.connection);
        let new = self.start(title, settings, password, connection)?.ok_or("Ingen flik öppnades")?;
        self.set_status("Sessionen klonades");
        Ok(new)
    }
}

#[tauri::command]
pub fn term_clone(state: State<Shared>, id: SessionId) -> R<SessionId> {
    state.lock().clone_terminal(id)
}

// ---------------------------------------------------------------------------
// Kommandofönstret
// ---------------------------------------------------------------------------

/// Gränssnittets läge för kommandofönstret (texten ägs av gränssnittet).
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CommandWindowUi {
    pub visible: bool,
    pub send_to_all_sessions: bool,
    pub send_characters_immediately: bool,
}

#[tauri::command]
pub fn command_window_get(state: State<Shared>) -> crate::script_ext::CommandWindowState {
    state.lock().extras.command_window.clone()
}

/// Gränssnittet ändrade kommandofönstret: skript ser samma läge i `crt.CommandWindow`.
#[tauri::command]
pub fn command_window_set(state: State<Shared>, ui: CommandWindowUi) {
    let mut c = state.lock();
    let w = &mut c.extras.command_window;
    w.visible = ui.visible;
    w.send_to_all_sessions = ui.send_to_all_sessions;
    w.send_characters_immediately = ui.send_characters_immediately;
}

// ---------------------------------------------------------------------------
// Paste as Quotation
// ---------------------------------------------------------------------------

/// Standardvärdet: `"` och texten mellan citattecknen.
pub const DEFAULT_QUOTE: &str = "\"";

/// Citerar text för "Klistra in som citat": mellan citattecknen, eller med citattecknen
/// först på varje rad.
pub fn quote_text(text: &str, quote: &str, between: bool) -> String {
    let text = text.replace("\r\n", "\n");
    let text = text.strip_suffix('\n').unwrap_or(&text);
    if between {
        format!("{quote}{text}{quote}")
    } else {
        text.split('\n').map(|l| format!("{quote}{l}")).collect::<Vec<_>>().join("\n")
    }
}

#[tauri::command]
pub fn term_paste_quoted(state: State<Shared>, id: SessionId, text: String) -> R<()> {
    let mut c = state.lock();
    let p = crate::term_options::load_prefs(&c);
    let quote = p.quote_chars.clone().unwrap_or_else(|| DEFAULT_QUOTE.into());
    let quoted = quote_text(&text, &quote, p.quote_between.unwrap_or(true));
    c.paste(id, &quoted)
}

// ---------------------------------------------------------------------------
// Default-session
// ---------------------------------------------------------------------------

fn default_session_path(dir: &Path) -> PathBuf {
    dir.join("default-session.json")
}

/// Default-sessionen (mallen), om den är satt.
pub fn default_session(dir: &Path) -> Option<ConnectionSettings> {
    std::fs::read_to_string(default_session_path(dir)).ok().and_then(|t| serde_json::from_str(&t).ok())
}

/// En snabbanslutning utgår från Default-sessionen: protokoll, mål och användare från texten.
pub fn with_default_session(dir: &Path, parsed: ConnectionSettings) -> ConnectionSettings {
    let Some(mut s) = default_session(dir) else { return parsed };
    s.protocol = parsed.protocol;
    s.host = parsed.host;
    s.port = parsed.port;
    s.url = parsed.url;
    if parsed.username.is_some() {
        s.username = parsed.username;
    }
    match parsed.protocol {
        Protocol::Serial => s.serial.port = parsed.serial.port,
        Protocol::LocalShell => {
            s.shell_path = parsed.shell_path;
            s.shell_args = parsed.shell_args;
        }
        _ => {}
    }
    s
}

/// Mallen ur en anslutning: allt utom målet och värdens egna fält.
pub fn template_from(mut s: ConnectionSettings) -> ConnectionSettings {
    s.host.clear();
    s.ip_address = None;
    s.mac_address = None;
    s.url = None;
    s.custom1 = None;
    s.custom2 = None;
    s.custom3 = None;
    s.credential_id = None;
    s.rocket_inline_credential = None;
    s
}

#[tauri::command]
pub fn default_session_get(state: State<Shared>) -> Option<ConnectionSettings> {
    default_session(&state.lock().data_dir)
}

/// Sätter (eller med `None` återställer) Default-sessionen.
#[tauri::command]
pub fn default_session_set(state: State<Shared>, settings: Option<ConnectionSettings>) -> R<()> {
    let mut c = state.lock();
    let path = default_session_path(&c.data_dir);
    match settings {
        Some(s) => {
            let text = serde_json::to_string_pretty(&template_from(s)).map_err(|e| e.to_string())?;
            std::fs::write(&path, text).map_err(|e| format!("Kunde inte spara Default-sessionen: {e}"))?;
            c.set_status("Default-sessionen sparades");
        }
        None => {
            let _ = std::fs::remove_file(&path);
            c.set_status("Default-sessionen återställdes");
        }
    }
    Ok(())
}

/// "Använd som Default-session": anslutningens inställningar (utan mål) blir mallen.
#[tauri::command]
pub fn default_session_from_item(state: State<Shared>, id: Uuid) -> R<()> {
    let settings = state.lock().effective_settings(id).ok_or("Objektet har inga anslutningsinställningar")?;
    default_session_set(state, Some(settings))
}

// ---------------------------------------------------------------------------
// Export/import som SecureCRT-XML
// ---------------------------------------------------------------------------

impl Controller {
    /// Mappvägen under Anslutningar (utan roten).
    fn folder_path(&self, mut parent: Uuid) -> Vec<String> {
        let mut out = Vec::new();
        while parent != remotish_core::ids::ROOT_CONNECTIONS && !parent.is_nil() {
            let Some(f) = self.snapshot.item(parent) else { break };
            out.push(f.text.clone());
            parent = f.parent_id;
        }
        out.reverse();
        out
    }

    /// Anslutningarna som exporteras: valda anslutningar och alla anslutningar i valda mappar.
    pub fn xml_sessions(&self, ids: &[Uuid]) -> Vec<crate::crt_xml::XmlSession> {
        let mut conns: Vec<Uuid> = Vec::new();
        let mut stack: Vec<Uuid> = ids.to_vec();
        while let Some(id) = stack.pop() {
            let Some(item) = self.snapshot.item(id) else { continue };
            if item.node_type == NodeType::Connection {
                if !conns.contains(&id) {
                    conns.push(id);
                }
            } else if item.node_type.is_folder() {
                stack.extend(self.snapshot.items.iter().filter(|i| i.parent_id == id).map(|i| i.id));
            }
        }
        let mut out: Vec<_> = conns
            .into_iter()
            .filter_map(|id| {
                let item = self.snapshot.item(id)?;
                let settings = self.effective_settings(id)?;
                Some(crate::crt_xml::XmlSession { folder: self.folder_path(item.parent_id), name: item.text.clone(), settings, description: item.description.clone() })
            })
            .collect();
        out.sort_by(|a, b| a.folder.cmp(&b.folder).then_with(|| a.name.cmp(&b.name)));
        out
    }

    /// Importerar sessioner ur SecureCRT-XML till en mapp under Anslutningar.
    pub fn xml_import(&mut self, text: &str, folder_name: &str) -> R<(usize, Vec<String>)> {
        self.require_import()?;
        let template = default_session(&self.data_dir).unwrap_or_default();
        let imported = crate::crt_xml::import(text, &template)?;
        if imported.sessions.is_empty() {
            return Err("Exporten innehåller inga sessioner".into());
        }
        let root = remotish_core::ids::ROOT_CONNECTIONS;
        let find_or_add = |snap: &mut remotish_core::Snapshot, parent: Uuid, name: &str| -> R<Uuid> {
            match snap.items.iter().find(|i| i.parent_id == parent && i.node_type.is_folder() && i.text == name) {
                Some(i) => Ok(i.id),
                None => snap.add_folder(parent, name).map_err(|e| e.to_string()),
            }
        };
        let top = find_or_add(&mut self.snapshot, root, folder_name)?;
        let mut n = 0;
        for s in &imported.sessions {
            let mut parent = top;
            for f in &s.folder {
                parent = find_or_add(&mut self.snapshot, parent, f)?;
            }
            let id = self.snapshot.add_connection(parent, &s.name, &s.settings).map_err(|e| e.to_string())?;
            if s.description.is_some() {
                self.snapshot.set_description(id, s.description.clone()).map_err(|e| e.to_string())?;
            }
            n += 1;
        }
        self.persist();
        let mut skipped = imported.skipped;
        skipped.sort();
        skipped.dedup();
        self.set_status(format!("Importerade {n} sessioner från SecureCRT-XML till {folder_name} (utan lösenord)"));
        Ok((n, skipped))
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct XmlImportResult {
    pub count: usize,
    /// Alternativ som inte finns i Remotish och hoppades över.
    pub skipped: Vec<String>,
}

#[tauri::command]
pub fn securecrt_xml_export(state: State<Shared>, ids: Vec<Uuid>, path: String) -> R<usize> {
    let mut c = state.lock();
    c.require_import()?;
    let sessions = c.xml_sessions(&ids);
    if sessions.is_empty() {
        return Err("Det finns inga anslutningar att exportera".into());
    }
    std::fs::write(path.trim(), crate::crt_xml::export(&sessions)).map_err(|e| format!("Kunde inte skriva {path}: {e}"))?;
    c.set_status(format!("Exporterade {} sessioner till {path} (utan lösenord)", sessions.len()));
    Ok(sessions.len())
}

#[tauri::command]
pub fn securecrt_xml_import(state: State<Shared>, path: String, folder: Option<String>) -> R<XmlImportResult> {
    let text = std::fs::read_to_string(path.trim()).map_err(|e| format!("Kunde inte läsa {path}: {e}"))?;
    let folder = folder.filter(|f| !f.trim().is_empty()).unwrap_or_else(|| "SecureCRT".into());
    let (count, skipped) = state.lock().xml_import(&text, folder.trim())?;
    Ok(XmlImportResult { count, skipped })
}

// ---------------------------------------------------------------------------
// Utskrift
// ---------------------------------------------------------------------------

/// Vald skrivare och utdatafil (sparas i `desktop-settings.json`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PrintPrefs {
    /// `crt.ActivePrinter`; `None` = systemets standardskrivare.
    pub printer: Option<String>,
    /// Skriv till fil i stället för till skrivaren (t.ex. en PDF med Microsoft Print to PDF).
    pub output: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PrintInfo {
    pub printers: Vec<String>,
    pub default: Option<String>,
    pub active: Option<String>,
    pub output: Option<String>,
}

fn print_prefs(dir: &Path) -> PrintPrefs {
    crate::prefs::load(dir).print.unwrap_or_default()
}

fn save_print_prefs(dir: &Path, p: PrintPrefs) -> R<()> {
    let mut all = crate::prefs::load(dir);
    all.print = Some(p);
    crate::prefs::save(dir, &all)
}

/// Den aktiva skrivaren: vald, annars systemets standard.
pub fn active_printer(dir: &Path) -> Option<String> {
    print_prefs(dir).printer.filter(|p| !p.is_empty()).or_else(|| crate::crt_print::printers().default)
}

#[tauri::command]
pub fn print_info(state: State<Shared>) -> PrintInfo {
    let dir = state.lock().data_dir.clone();
    let list = crate::crt_print::printers();
    let p = print_prefs(&dir);
    PrintInfo { active: p.printer.clone().filter(|p| !p.is_empty()).or_else(|| list.default.clone()), output: p.output, printers: list.printers, default: list.default }
}

impl Controller {
    /// Skärmens text i en terminalsession.
    pub fn screen_text_of(&self, sid: SessionId) -> R<(String, String)> {
        let t = self.terminals.get(&sid).ok_or("Bara terminalsessioner kan skrivas ut")?;
        Ok((t.title.clone(), t.term.screen_text()))
    }

    /// `Screen.Print`/`Session.Print`: skärmen till den aktiva skrivaren, i en egen tråd så att
    /// pumpen inte står still. Svaret skickas när utskriften är klar.
    pub fn crt_script_print(&mut self, sid: Option<SessionId>, reply: std::sync::mpsc::Sender<Result<remotish_pyscript::ExtValue, String>>) {
        let job = (|| {
            let sid = sid.or(self.extras.active_terminal).ok_or("Ingen aktiv session")?;
            let (title, text) = self.screen_text_of(sid)?;
            let printer = active_printer(&self.data_dir).ok_or("Ingen skrivare finns")?;
            let output = print_prefs(&self.data_dir).output.filter(|o| !o.trim().is_empty());
            Ok::<_, String>((title, text, printer, output))
        })();
        std::thread::spawn(move || {
            let r = job.and_then(|(title, text, printer, output)| crate::crt_print::print_text(&printer, &title, &text, output.as_deref().map(Path::new)));
            let _ = reply.send(r.map(|_| remotish_pyscript::ExtValue::None));
        });
    }

    /// `crt.ActivePrinter` (läs, eller sätt med ett argument).
    pub fn crt_active_printer(&mut self, args: &[String]) -> R<remotish_pyscript::ExtValue> {
        if let Some(name) = args.first() {
            let mut p = print_prefs(&self.data_dir);
            p.printer = Some(name.clone()).filter(|n| !n.is_empty());
            save_print_prefs(&self.data_dir, p)?;
        }
        Ok(remotish_pyscript::ExtValue::Str(active_printer(&self.data_dir).unwrap_or_default()))
    }
}

/// Skriver ut skärmen (eller `text`, t.ex. markeringen) från en terminalflik. Skrivare och
/// utdatafil sparas som aktiva (valet i utskriftsdialogen minns).
#[tauri::command]
pub async fn term_print(state: State<'_, Shared>, id: SessionId, text: Option<String>, printer: Option<String>, output: Option<String>) -> R<usize> {
    let (title, text, printer, output) = {
        let c = state.lock();
        let (title, screen) = c.screen_text_of(id)?;
        let output = output.filter(|o| !o.trim().is_empty());
        let printer = printer.filter(|p| !p.is_empty()).or_else(|| active_printer(&c.data_dir)).ok_or("Ingen skrivare finns")?;
        save_print_prefs(&c.data_dir, PrintPrefs { printer: Some(printer.clone()), output: output.clone() })?;
        (title, text.unwrap_or(screen), printer, output)
    };
    let pages = tauri::async_runtime::spawn_blocking(move || crate::crt_print::print_text(&printer, &title, &text, output.as_deref().map(Path::new)))
        .await
        .map_err(|e| e.to_string())??;
    state.lock().set_status(format!("Skrev ut {pages} sida/sidor"));
    Ok(pages)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn logon_escapes_and_initial_cr() {
        assert_eq!(expand_logon(r"\s", "kalle", "hemligt"), "kalle");
        assert_eq!(expand_logon(r"user \s pw \w end\\s \r", "kalle", "x"), r"user kalle pw x end\s \r");
        let mut s = ConnectionSettings { username: Some("admin".into()), logon_actions: vec![("login:".into(), r"\s".into()), ("Password:".into(), r"\w".into())], ..Default::default() };
        s.logon.initial_cr = true;
        let mut l = logon_script(&s, Some("pw1"));
        assert_eq!(l.on_connected(), vec!["\r".to_string()], "initial vagnretur först");
        assert_eq!(l.feed("login: "), vec!["admin\r".to_string()]);
        assert_eq!(l.feed("Password: "), vec!["pw1\r".to_string()]);
        assert!(l.is_done());
        assert_eq!(split_args(r#"a "b c" "" d"#), vec!["a", "b c", "", "d"]);
    }

    #[test]
    fn paste_as_quotation() {
        assert_eq!(quote_text("rad1\r\nrad2\r\n", "> ", false), "> rad1\n> rad2");
        assert_eq!(quote_text("text\n", "\"", true), "\"text\"");
    }

    #[test]
    fn default_session_template_and_quick_connect() {
        let dir = std::env::temp_dir().join(format!("remotish-default-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let parsed = remotish_core::settings::parse_quick_connect("telnet://sw1:2323").unwrap();
        assert_eq!(with_default_session(&dir, parsed.clone()), parsed, "utan mall: oförändrad");
        let mut t = ConnectionSettings { host: "bort".into(), username: Some("mallanv".into()), ..Default::default() };
        t.terminal.scrollback = 1234;
        t.terminal.close_on_disconnect = true;
        std::fs::write(default_session_path(&dir), serde_json::to_string(&template_from(t)).unwrap()).unwrap();
        let s = with_default_session(&dir, parsed);
        assert_eq!((s.protocol, s.host.as_str(), s.port, s.username.as_deref()), (Protocol::Telnet, "sw1", Some(2323), Some("mallanv")));
        assert!(s.terminal.close_on_disconnect && s.terminal.scrollback == 1234);
        let _ = std::fs::remove_dir_all(dir);
        assert_eq!(parse_filter("Text (*.txt)|*.txt;*.log|Alla|*.*||"), vec![("Text (*.txt)".to_string(), vec!["txt".to_string(), "log".to_string()])]);
    }
}
