//! Värd för Python-skript med crt-skript-API:t (`remotish-pyscript`) i appen.
//!
//! Skripttråden läser en ögonblicksbild av flikarna (uppdateras av UI-tråden varje bildruta) och
//! skickar begäran (skicka, logga, urklipp, aktivera, ansluta) som UI-tråden utför. `connect`
//! väntar på svar från UI-tråden, vilket bara blockerar skriptet.

use remotish_pyscript::{ConnectTarget, ScriptHost};
use remotish_session::manager::SessionId;
use std::sync::Mutex;
use std::sync::mpsc::{Sender, channel};

#[derive(Debug, Clone, Default)]
pub struct TabInfo {
    pub sid: SessionId,
    pub caption: String,
    pub connected: bool,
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
}

pub struct AppHost {
    pub tabs: Mutex<Vec<TabInfo>>,
    pub active: Mutex<usize>,
    tx: Mutex<Sender<HostRequest>>,
}

impl AppHost {
    pub fn new(tx: Sender<HostRequest>) -> Self {
        Self { tabs: Mutex::new(Vec::new()), active: Mutex::new(0), tx: Mutex::new(tx) }
    }

    fn request(&self, r: HostRequest) {
        let _ = self.tx.lock().unwrap().send(r);
    }

    fn tab(&self, i: usize) -> Option<TabInfo> {
        self.tabs.lock().unwrap().get(i).cloned()
    }

    pub fn index_of(&self, sid: SessionId) -> Option<usize> {
        self.tabs.lock().unwrap().iter().position(|t| t.sid == sid)
    }
}

/// Tolkar crt-skript-API:ts anslutningssträng: `/S "namn"` (sparad session) eller `/SSH2 /L user host`.
pub fn parse_connect_spec(spec: &str) -> ConnectSpec {
    let s = spec.trim();
    if let Some(rest) = s.strip_prefix("/S ").or_else(|| s.strip_prefix("/s ")) {
        return ConnectSpec::Saved(rest.trim().trim_matches('"').to_string());
    }
    let parts: Vec<&str> = s.split_whitespace().collect();
    let mut user = None;
    let mut port = None;
    let mut host = None;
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
        self.tabs.lock().unwrap().len()
    }
    fn active_tab(&self) -> usize {
        *self.active.lock().unwrap()
    }
    fn activate_tab(&self, tab: usize) {
        if let Some(t) = self.tab(tab) {
            *self.active.lock().unwrap() = tab;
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
        self.request(HostRequest::Clipboard(text.to_string()));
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
    /// `os.startfile` / `WScript.Shell.Run "<sökväg>"`: öppnar filen eller mappen med Windows standardprogram.
    fn open_path(&self, path: &std::path::Path) {
        if std::env::var_os("REMOTISH_SMOKE_TEST").is_some() {
            self.log(&format!("öppna {}", path.display()));
            return;
        }
        let _ = std::process::Command::new("explorer.exe").arg(path).spawn();
    }
    fn connect(&self, spec: &str, _target: ConnectTarget) -> Result<usize, String> {
        let (tx, rx) = channel();
        self.request(HostRequest::Connect(spec.to_string(), tx));
        let sid = rx.recv_timeout(std::time::Duration::from_secs(60)).map_err(|_| "Ingen svar från appen".to_string())??;
        // Vänta tills fliken syns i ögonblicksbilden.
        for _ in 0..200 {
            if let Some(i) = self.index_of(sid) {
                *self.active.lock().unwrap() = i;
                return Ok(i);
            }
            std::thread::sleep(std::time::Duration::from_millis(25));
        }
        Err("Fliken öppnades inte".into())
    }
}

/// En dialog som ett skript väntar på.
pub enum PyDialog {
    Message { title: String, msg: String, buttons: u32, reply: Sender<i32> },
    Prompt { title: String, msg: String, value: String, password: bool, reply: Sender<Option<String>> },
}

/// Knappar (etikett, ID) för en MessageBox-typ (låga 4 bitar av `buttons`).
pub fn message_buttons(buttons: u32) -> Vec<(&'static str, i32)> {
    use remotish_pyscript::consts::*;
    match buttons & 0xF {
        BUTTON_CANCEL => vec![("OK", IDOK), ("Avbryt", IDCANCEL)],
        BUTTON_ABORTRETRYIGNORE => vec![("Avbryt", IDABORT), ("Försök igen", IDRETRY), ("Ignorera", IDIGNORE)],
        BUTTON_YESNOCANCEL => vec![("Ja", IDYES), ("Nej", IDNO), ("Avbryt", IDCANCEL)],
        BUTTON_YESNO => vec![("Ja", IDYES), ("Nej", IDNO)],
        BUTTON_RETRYCANCEL => vec![("Försök igen", IDRETRY), ("Avbryt", IDCANCEL)],
        _ => vec![("OK", IDOK)],
    }
}

/// Visar den första väntande dialogen. Returnerar true om den besvarades.
pub fn show_dialog(ctx: &egui::Context, dialog: &mut PyDialog) -> bool {
    let mut done = false;
    match dialog {
        PyDialog::Message { title, msg, buttons, reply } => {
            egui::Window::new(if title.is_empty() { "Skript" } else { title.as_str() }).id(egui::Id::unique("py-msg")).collapsible(false).show(ctx, |ui| {
                ui.label(msg.as_str());
                ui.horizontal(|ui| {
                    for (label, id) in message_buttons(*buttons) {
                        if ui.button(label).clicked() {
                            let _ = reply.send(id);
                            done = true;
                        }
                    }
                });
            });
        }
        PyDialog::Prompt { title, msg, value, password, reply } => {
            egui::Window::new(if title.is_empty() { "Skript" } else { title.as_str() }).id(egui::Id::unique("py-prompt")).collapsible(false).show(ctx, |ui| {
                ui.label(msg.as_str());
                let r = ui.add(egui::TextEdit::singleline(value).password(*password));
                let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                ui.horizontal(|ui| {
                    if ui.button("OK").clicked() || enter {
                        let _ = reply.send(Some(value.clone()));
                        done = true;
                    }
                    if ui.button("Avbryt").clicked() {
                        let _ = reply.send(None);
                        done = true;
                    }
                });
            });
        }
    }
    done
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
}
