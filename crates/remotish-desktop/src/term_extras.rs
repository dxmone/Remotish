//! Terminaltillägg i det nya gränssnittet: knappfält, tangentmappning,
//! kommandofönster/skicka till alla, sessionslogg och återanslutning.
//!
//! Tillståndet ligger i [`Extras`] (ett fält i kontrollern); logiken är `impl Controller`-block
//! här och i `zmodem.rs`, `sftp.rs`, `tftp.rs` och `scripts.rs`.

use crate::controller::{Controller, TermSession};
use remotish_core::ConnectionSettings;
use remotish_session::ConnectParams;
use remotish_session::manager::{SendTarget, SessionId};
use remotish_term::Terminal;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use tauri::Emitter;
use uuid::Uuid;

/// En knapp i knappfältet.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CommandButton {
    pub label: String,
    /// Text med escape-sekvenser: `\r` `\n` `\t` `\e` (ESC) `\\` och oktalt `\ooo`.
    pub text: String,
    /// Skicka till alla sessioner i stället för den aktiva.
    #[serde(default, alias = "to_all")]
    pub to_all: bool,
    /// Valfri färgmarkering (`accent`, `green`, `amber`, `red`, `cyan`) för knappen.
    #[serde(default)]
    pub color: Option<String>,
}

/// En tangentmappning som webbvyn fångar innan xterm.js ser tangenten.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct KeyBinding {
    /// Kombination som `F5`, `Ctrl+Alt+K`, `Shift+PageUp`.
    pub combo: String,
    /// Text med escape-sekvenser som skickas.
    pub data: String,
}

/// Tolkar escape-sekvenser i knapp- och tangenttext.
pub fn expand(text: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            let mut b = [0u8; 4];
            out.extend_from_slice(c.encode_utf8(&mut b).as_bytes());
            continue;
        }
        match chars.next() {
            Some('r') => out.push(b'\r'),
            Some('n') => out.push(b'\n'),
            Some('t') => out.push(b'\t'),
            Some('e') => out.push(0x1b),
            Some('\\') => out.push(b'\\'),
            Some(d @ '0'..='7') => {
                // Oktal \ooo (t.ex. \177 = DEL), upp till tre siffror.
                let mut v = d.to_digit(8).unwrap_or(0);
                for _ in 0..2 {
                    match chars.clone().next().and_then(|c| c.to_digit(8)) {
                        Some(x) => {
                            v = v * 8 + x;
                            chars.next();
                        }
                        None => break,
                    }
                }
                out.push(v as u8);
            }
            Some(other) => {
                out.push(b'\\');
                let mut b = [0u8; 4];
                out.extend_from_slice(other.encode_utf8(&mut b).as_bytes());
            }
            None => out.push(b'\\'),
        }
    }
    out
}

pub fn load_buttons(path: &Path) -> Vec<CommandButton> {
    std::fs::read_to_string(path).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
}

pub fn save_buttons(path: &Path, buttons: &[CommandButton]) -> std::io::Result<()> {
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d)?;
    }
    std::fs::write(path, serde_json::to_string_pretty(buttons).map_err(std::io::Error::other)?)
}

/// Normaliserar en kombination ("ctrl + shift + f5" → "Ctrl+Shift+F5"). `None` om den är ogiltig.
pub fn normalize_combo(s: &str) -> Option<String> {
    let (mut ctrl, mut alt, mut shift) = (false, false, false);
    let mut key = None;
    for part in s.split('+').map(str::trim).filter(|p| !p.is_empty()) {
        match part.to_ascii_lowercase().as_str() {
            "ctrl" | "control" => ctrl = true,
            "alt" => alt = true,
            "shift" => shift = true,
            k => {
                let named = [
                    "PageUp", "PageDown", "Home", "End", "Insert", "Delete", "ArrowUp", "ArrowDown", "ArrowLeft", "ArrowRight", "Tab", "Enter", "Escape",
                    "Backspace", "Space",
                ];
                let n = if let Some(n) = named.iter().find(|n| n.eq_ignore_ascii_case(k)) {
                    n.to_string()
                } else if (k.starts_with('f') && k[1..].parse::<u8>().is_ok_and(|n| (1..=24).contains(&n)))
                    || (k.len() == 1 && k.chars().all(|c| c.is_ascii_alphanumeric()))
                {
                    k.to_ascii_uppercase()
                } else {
                    return None;
                };
                key = Some(n);
            }
        }
    }
    let key = key?;
    let mut out = String::new();
    for (on, label) in [(ctrl, "Ctrl+"), (alt, "Alt+"), (shift, "Shift+")] {
        if on {
            out.push_str(label);
        }
    }
    out.push_str(&key);
    Some(out)
}

/// Tangentmappning från anslutningens inställningar, normaliserad för webbvyn.
pub fn keymap_bindings(map: &[(String, String)]) -> Vec<KeyBinding> {
    map.iter().filter_map(|(k, v)| Some(KeyBinding { combo: normalize_combo(k)?, data: v.clone() })).collect()
}

#[derive(Clone, Serialize)]
pub struct SessionReplaced {
    pub old: SessionId,
    pub info: crate::controller::SessionInfo,
}

/// Terminalens egenskaper utöver [`crate::controller::SessionInfo`] (tangentmappning, logg).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TermInfo {
    pub id: SessionId,
    pub keymap: Vec<KeyBinding>,
    pub log_path: Option<String>,
    pub host: String,
    pub can_reconnect: bool,
    /// Utseende, nyckelord, lås och inspelning (se term_options.rs).
    #[serde(flatten)]
    pub view: crate::term_options::TermView,
}

/// Mål för kommandofönstret och knappar från webbvyn.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", tag = "kind")]
pub enum Target {
    Active,
    All,
    Some { ids: Vec<SessionId> },
    One { id: SessionId },
}

/// Filer som användaren valt för en väntande ZMODEM-sändning (session, filer).
pub type PickedFiles = (SessionId, Vec<PathBuf>);

/// Tillstånd för terminaltilläggen (knappar, skript, överföringar).
pub struct Extras {
    pub buttons: Vec<CommandButton>,
    pub buttons_path: PathBuf,
    /// Senast aktiva terminal i webbvyn (mål för "aktiv session" och skriptens aktiva flik).
    pub active_terminal: Option<SessionId>,
    pub scripts: crate::scripts::Scripts,
    pub sftp: crate::sftp::SftpTabs,
    pub tftp: crate::tftp::TftpPanel,
    pub zmodem_files: (std::sync::mpsc::Sender<PickedFiles>, std::sync::mpsc::Receiver<PickedFiles>),
    /// Senaste X/Ymodem-/Kermit-resultat per session (se `xfer.rs`).
    pub xfer_log: crate::xfer::XferLog,
    /// `crt.CommandWindow` och `crt.FileTransfer` för skript (se `script_ext.rs`).
    pub command_window: crate::script_ext::CommandWindowState,
    pub script_ft: crate::script_ext::FileTransferState,
    /// SFTP-flikarnas kommandorad för skript (`script_more.rs`).
    pub script_more: crate::script_more::ScriptMoreState,
}

impl Extras {
    pub fn new(data_dir: &Path) -> Self {
        let buttons_path = data_dir.join("buttons.json");
        Self {
            buttons: load_buttons(&buttons_path),
            buttons_path,
            tftp: crate::tftp::TftpPanel::new(&crate::prefs::download_dir()),
            active_terminal: None,
            scripts: crate::scripts::Scripts::load(data_dir),
            sftp: Default::default(),
            zmodem_files: std::sync::mpsc::channel(),
            xfer_log: Default::default(),
            command_window: Default::default(),
            script_ft: Default::default(),
            script_more: Default::default(),
        }
    }
}

impl Controller {
    /// Startar en terminalsession (anropas från `start`). `replaces` = sessionen som återansluts.
    pub fn start_terminal(
        &mut self,
        title: String,
        settings: ConnectionSettings,
        password: Option<String>,
        connection: Option<Uuid>,
        replaces: Option<SessionId>,
    ) -> Result<Option<SessionId>, String> {
        let (cols, rows) = (settings.terminal.cols, settings.terminal.rows);
        let jump = self.jump_params(&settings);
        // Värdnyckel- och keyboard-interactive-dialoger, spårning och statistik (ssh_ui.rs).
        let hooks = self.session_hooks(&title);
        let stats = hooks.stats.clone();
        // TN3270 förhandlar Telnet själv och ansluter som rå TCP (emulation.rs).
        let params = ConnectParams { settings: crate::emulation::connect_settings(&settings), password: password.clone(), passphrase: self.passphrase_for(&settings), known_hosts: self.known_hosts.clone(), cols, rows, jump, hooks };
        let handle = remotish_session::spawn(self.runtime.handle(), params)?;
        let sid = self.sessions.add(title.clone(), handle);
        self.ssh.stats.insert(sid, stats);
        let term = Terminal::with_scrollback(cols, rows, settings.terminal.scrollback);
        let log_template = settings.terminal.log_file.clone().filter(|t| !t.is_empty());
        // En återanslutning tar över den gamla sessionens xterm-vy och storlek.
        let mut font_size = settings.terminal.font_size;
        if let Some(r) = replaces {
            if let Some(old) = self.terminals.remove(&r) {
                font_size = old.font_size;
            }
            self.sessions.close(r);
        }
        self.terminals.insert(
            sid,
            TermSession {
                term,
                title,
                status: "Ansluter…".into(),
                closed: false,
                connected: false,
                connection,
                protocol: settings.protocol,
                // \s/\w, initial vagnretur (inloggningsåtgärder, crt_ui.rs).
                logon: crate::crt_ui::logon_script(&settings, password.as_deref()),
                keymap: settings.terminal.keymap.clone(),
                font_size,
                channel: None,
                pending: Vec::new(),
                zmodem: Default::default(),
                log_path: None,
                password,
                ext: crate::term_options::TermExt::new(&settings),
                settings,
            },
        );
        // Sessionsloggen enligt loggalternativen (term_options.rs).
        if let Some(template) = log_template {
            let ts = self.terminals[&sid].settings.terminal.log_timestamps;
            let path = self.log_path_for(sid, &template);
            if let Err(e) = self.open_session_log(sid, &path, ts, None, None) {
                self.set_status(e);
            }
            if let Some(t) = self.terminals.get_mut(&sid) {
                t.ext.log_template = Some(template);
            }
        }
        // "Line wrap" av: DECAWM stängs av från början (både här och i webbvyn).
        if let Some(t) = self.terminals.get_mut(&sid)
            && !t.settings.terminal.line_wrap
        {
            t.term.feed(b"\x1b[?7l");
            t.output(b"\x1b[?7l");
        }
        self.extras.active_terminal = Some(sid);
        // Webbvyn byter sessionen i den befintliga fliken innan den nya sessionen meddelas
        // (händelserna levereras i ordning), så att ingen ny flik öppnas.
        if let (Some(old), Some(info)) = (replaces, self.session_info(sid)) {
            let _ = self.app.emit("session-replaced", SessionReplaced { old, info });
        }
        self.emit_session(sid);
        Ok(Some(sid))
    }

    pub fn term_info(&self, sid: SessionId) -> Option<TermInfo> {
        let t = self.terminals.get(&sid)?;
        Some(TermInfo { id: sid, keymap: keymap_bindings(&t.keymap), log_path: t.log_path.clone(), host: t.settings.host.clone(), can_reconnect: true, view: self.term_view(sid) })
    }

    pub fn emit_term_info(&self, sid: SessionId) {
        if let Some(i) = self.term_info(sid) {
            let _ = self.app.emit("term-info", i);
        }
    }

    /// Återansluter en (stängd) terminalsession i samma flik med samma inställningar.
    pub fn reconnect(&mut self, sid: SessionId) -> Result<SessionId, String> {
        let t = self.terminals.get(&sid).ok_or("Sessionen finns inte")?;
        let (title, settings, password, connection) = (t.title.clone(), t.settings.clone(), t.password.clone(), t.connection);
        let new = self.start_terminal(title, settings, password, connection, Some(sid))?.ok_or("Sessionen startade inte")?;
        self.set_status("Återansluter…");
        Ok(new)
    }

    /// Kopplar ner en session men låter fliken (och dess utdata) vara kvar för återanslutning.
    pub fn disconnect(&mut self, sid: SessionId) {
        // Användaren kopplade ner: ingen automatisk återanslutning.
        if let Some(t) = self.terminals.get_mut(&sid) {
            t.ext.user_closed = true;
            t.ext.reconnect_at = None;
        }
        if let Some(s) = self.sessions.get(sid) {
            s.handle.close();
        }
    }

    pub fn send_target(&self, target: &Target) -> Result<SendTarget, String> {
        Ok(match target {
            Target::All => SendTarget::All,
            Target::Some { ids } => SendTarget::Some(ids.clone()),
            Target::One { id } => SendTarget::One(*id),
            Target::Active => SendTarget::One(self.extras.active_terminal.filter(|s| self.terminals.contains_key(s)).ok_or("Ingen aktiv session")?),
        })
    }

    /// Skickar bytes till målet. Returnerar antal sessioner som tog emot.
    pub fn send_to(&mut self, target: &Target, bytes: &[u8]) -> Result<usize, String> {
        let t = self.send_target(target)?;
        Ok(self.sessions.send(&t, bytes))
    }

    pub fn save_buttons(&mut self, buttons: Vec<CommandButton>) -> Result<(), String> {
        save_buttons(&self.extras.buttons_path, &buttons).map_err(|e| format!("Kunde inte spara knappfältet: {e}"))?;
        self.extras.buttons = buttons;
        let _ = self.app.emit("buttons", &self.extras.buttons);
        Ok(())
    }

    /// Trycker på knappen. `target` ersätter knappens eget mål om det anges.
    pub fn press_button(&mut self, index: usize, target: Option<Target>) -> Result<usize, String> {
        let b = self.extras.buttons.get(index).cloned().ok_or("Knappen finns inte")?;
        let target = target.unwrap_or(if b.to_all { Target::All } else { Target::Active });
        let n = self.send_to(&target, &expand(&b.text))?;
        self.set_status(format!("{}: skickat till {n} session(er)", b.label));
        Ok(n)
    }

    /// Startar eller stoppar sessionsloggen. Returnerar loggfilens sökväg när loggen är på.
    pub fn set_logging(&mut self, sid: SessionId, path: Option<String>, timestamps: bool) -> Result<Option<String>, String> {
        let t = self.terminals.get_mut(&sid).ok_or("Sessionen finns inte")?;
        match path.filter(|p| !p.trim().is_empty()) {
            Some(template) => {
                let p = self.log_path_for(sid, template.trim());
                self.open_session_log(sid, &p, timestamps, None, None)?;
                if let Some(t) = self.terminals.get_mut(&sid) {
                    t.ext.log_template = Some(template.trim().to_string());
                }
                self.set_status(format!("Loggar till {p}"));
                self.emit_term_info(sid);
                Ok(Some(p))
            }
            None => {
                if let Some(mut old) = t.term.set_logger(None) {
                    let _ = old.flush();
                }
                t.ext.raw_log = None;
                t.ext.log_template = None;
                t.log_path = None;
                self.set_status("Sessionsloggen stoppad");
                self.emit_term_info(sid);
                Ok(None)
            }
        }
    }

    /// Standardnamn för en ny sessionslogg.
    pub fn default_log_path(&self, sid: SessionId) -> String {
        let host = self.terminals.get(&sid).map(|t| t.settings.host.clone()).filter(|h| !h.is_empty()).unwrap_or_else(|| "session".into());
        let safe: String = host.chars().map(|c| if c.is_alphanumeric() || c == '.' || c == '-' { c } else { '_' }).collect();
        self.data_dir.join("logs").join(format!("{safe}-%Y%M%D.log")).display().to_string()
    }

    /// Sessioner som skript och kommandofönster kan rikta sig mot (terminaler i öppningsordning).
    pub fn terminal_ids(&self) -> Vec<SessionId> {
        let mut ids: Vec<SessionId> = self.terminals.keys().copied().collect();
        ids.sort();
        ids
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escapes() {
        assert_eq!(expand("show ver\\r"), b"show ver\r");
        assert_eq!(expand("a\\tb\\nc\\e[0m\\\\"), b"a\tb\nc\x1b[0m\\");
        assert_eq!(expand("C:\\x"), b"C:\\x", "okänd escape lämnas orörd");
        assert_eq!(expand("åäö"), "åäö".as_bytes());
        assert_eq!(expand("\\177\\000\\33[0m"), b"\x7f\x00\x1b[0m");
        assert_eq!(expand("slut\\"), b"slut\\");
    }

    #[test]
    fn buttons_persist_and_accept_old_format() {
        let p = std::env::temp_dir().join(format!("remotish-desktop-buttons-{}.json", std::process::id()));
        let b = vec![CommandButton { label: "Ver".into(), text: "show version\\r".into(), to_all: true, color: Some("green".into()) }];
        save_buttons(&p, &b).unwrap();
        assert_eq!(load_buttons(&p), b);
        // Den gamla appens format (`to_all`, ingen färg) läses också.
        std::fs::write(&p, r#"[{"label":"A","text":"a\\r","to_all":true}]"#).unwrap();
        assert_eq!(load_buttons(&p), vec![CommandButton { label: "A".into(), text: "a\\r".into(), to_all: true, color: None }]);
        std::fs::remove_file(&p).unwrap();
        assert!(load_buttons(&p).is_empty());
    }

    #[test]
    fn combos_are_normalized() {
        assert_eq!(normalize_combo("F5").as_deref(), Some("F5"));
        assert_eq!(normalize_combo("shift + ctrl + f12").as_deref(), Some("Ctrl+Shift+F12"));
        assert_eq!(normalize_combo("Alt+k").as_deref(), Some("Alt+K"));
        assert_eq!(normalize_combo("shift+pageup").as_deref(), Some("Shift+PageUp"));
        assert_eq!(normalize_combo("Ctrl+"), None);
        assert_eq!(normalize_combo("Hyper+X"), None);
        assert_eq!(normalize_combo("F99"), None);
        let b = keymap_bindings(&[("f9".into(), "echo\\r".into()), ("Bogus+Q".into(), "x".into())]);
        assert_eq!(b, vec![KeyBinding { combo: "F9".into(), data: "echo\\r".into() }]);
    }

    #[test]
    fn imports_bundled_securecrt_files_if_present() {
        let dir = Path::new(r"C:\Program Files\VanDyke Software\SecureCRT\Keymaps");
        let Ok(text) = std::fs::read_to_string(dir.join("vt100.key")) else { return };
        let (map, _) = crate::editor::import_securecrt_keymap(&text);
        assert!(map.iter().any(|(k, v)| k == "Delete" && v == "\\177"), "{map:?}");
        for (combo, _) in &map {
            assert!(normalize_combo(combo).is_some(), "kan inte tolka {combo}");
        }
    }
}
