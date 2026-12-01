//! "Anslut i separat fönster" (anslutningsalternativet `Place` = 1): sessionen
//! visas i ett eget fönster i stället för en flik. Fönstret är en egen webbvy (`session-<id>`) som
//! laddar samma gränssnitt och bara visar sessionen; stängs fönstret stängs sessionen, och stängs
//! sessionen (Koppla från/stäng) stängs fönstret.
//!
//! I bakgrundsläget (`REMOTISH_BACKGROUND_WINDOW=1`, helhetstesterna) skapas fönstret precis som
//! huvudfönstret: dolt, utan fokus och utan knapp i aktivitetsfältet, och visas sedan utanför
//! skärmen utan att aktiveras (`main::show_window_in_background`).

use crate::commands::Shared;
use crate::controller::Controller;
use remotish_session::manager::SessionId;
use serde::Serialize;
use tauri::{Emitter, Manager, State};

/// Fönstrets etikett för en session (behörigheterna i `capabilities/default.json` gäller `session-*`).
pub fn label(sid: SessionId) -> String {
    format!("session-{sid}")
}

/// Sessionen ur en fönsteretikett.
pub fn session_of(label: &str) -> Option<SessionId> {
    label.strip_prefix("session-")?.parse().ok()
}

/// Skriptet som körs i fönstrets webbvy före sidans egna skript: vilken session den ska visa.
pub fn init_script(sid: SessionId, title: &str) -> String {
    format!("window.__REMOTISH_SESSION__ = {sid}; window.__REMOTISH_SESSION_TITLE__ = {};", serde_json::Value::from(title))
}

impl Controller {
    /// Öppnar sessionens eget fönster. Fönstret byggs i en egen tråd: Tauri skapar fönster i
    /// händelseslingan, och kontrollerns lås får inte hållas under tiden.
    pub fn open_session_window(&mut self, sid: SessionId) {
        let label = label(sid);
        self.session_windows.insert(sid, label.clone());
        let title = self.session_info(sid).map(|i| i.title).unwrap_or_else(|| "Session".into());
        self.emit_session(sid);
        let app = self.app.clone();
        let background = crate::background_window();
        let this = self.this.clone();
        let _ = std::thread::Builder::new().name("remotish-window".into()).spawn(move || {
            let built = tauri::WebviewWindowBuilder::new(&app, &label, tauri::WebviewUrl::App("index.html".into()))
                .title(format!("{title} – Remotish"))
                .inner_size(1024.0, 720.0)
                .min_inner_size(480.0, 320.0)
                .initialization_script(init_script(sid, &title))
                .visible(!background)
                .focused(!background)
                .skip_taskbar(background)
                .build();
            match built {
                Ok(win) => {
                    if background {
                        crate::show_window_in_background(&win);
                    }
                }
                Err(e) => {
                    // Fönstret kunde inte skapas: sessionen visas som flik i stället.
                    if let Some(shared) = this.upgrade() {
                        let mut c = shared.lock().unwrap_or_else(|e| e.into_inner());
                        c.session_windows.remove(&sid);
                        c.emit_session(sid);
                        c.set_status(format!("Kunde inte öppna ett eget fönster: {e}"));
                    }
                }
            }
        });
    }

    /// Stänger sessionens fönster (om den har ett). Stängningen skickas från en egen tråd så att
    /// kontrollerns lås inte hålls medan händelseslingan stänger fönstret.
    pub fn close_session_window(&mut self, sid: SessionId) {
        let Some(label) = self.session_windows.remove(&sid) else { return };
        let app = self.app.clone();
        let _ = std::thread::Builder::new().name("remotish-window-close".into()).spawn(move || {
            if let Some(w) = app.get_webview_window(&label) {
                let _ = w.close();
            }
        });
    }
}

/// Fönsterhändelser: ett sessionsfönster som stängs av användaren stänger sin session (sessionen
/// kopplas från när det fristående fönstret stängs).
pub fn on_window_event(window: &tauri::Window, event: &tauri::WindowEvent) {
    if !matches!(event, tauri::WindowEvent::Destroyed) {
        return;
    }
    let Some(sid) = session_of(window.label()) else { return };
    let Some(state) = window.try_state::<Shared>() else { return };
    let mut c = state.lock();
    if c.session_windows.remove(&sid).is_some() {
        c.close_session(sid);
        let _ = c.app.emit("session-closed", sid);
    }
}

/// Ett sessionsfönster som webbvyn och helhetstesterna kan kontrollera (läge, synlighet, fokus).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WindowInfo {
    pub label: String,
    pub session: Option<SessionId>,
    pub x: i32,
    pub y: i32,
    pub visible: bool,
    pub focused: bool,
}

/// Alla fönster utom huvudfönstret.
#[tauri::command]
pub fn session_windows(app: tauri::AppHandle, state: State<Shared>) -> Vec<WindowInfo> {
    let known: Vec<(SessionId, String)> = state.lock().session_windows.iter().map(|(k, v)| (*k, v.clone())).collect();
    let mut out: Vec<WindowInfo> = app
        .webview_windows()
        .into_iter()
        .filter(|(l, _)| l != "main")
        .map(|(label, w)| {
            let pos = w.outer_position().unwrap_or_default();
            WindowInfo {
                session: session_of(&label).filter(|s| known.iter().any(|(k, _)| k == s)),
                x: pos.x,
                y: pos.y,
                visible: w.is_visible().unwrap_or(false),
                focused: w.is_focused().unwrap_or(false),
                label,
            }
        })
        .collect();
    out.sort_by(|a, b| a.label.cmp(&b.label));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_and_init_script() {
        assert_eq!(label(42), "session-42");
        assert_eq!(session_of("session-42"), Some(42));
        assert_eq!(session_of("main"), None);
        assert_eq!(session_of("session-x"), None);
        let s = init_script(7, "Srv \"1\"");
        assert!(s.starts_with("window.__REMOTISH_SESSION__ = 7;"), "{s}");
        assert!(s.contains(r#""Srv \"1\"""#), "titeln JSON-kodas: {s}");
    }
}
