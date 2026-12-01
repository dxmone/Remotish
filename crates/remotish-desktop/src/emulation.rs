//! Terminalemuleringar i appen (sessionens terminal-/emuleringsinställningar): kopplar
//! `remotish_term::emulation` (VT100–VT320, Linux, ANSI, SCO ANSI, Wyse 50/60, TVI910/925) och
//! `remotish_term::tn3270` (TN3270E) till sessionerna.
//!
//! - Data från servern: TN3270 tar de råa bytes (Telnet-förhandling och 3270-dataström) och ger
//!   en ritad skärm; övriga emuleringar får "Strip 8th bit" före teckenkodningen och översätts
//!   efter den (`StreamFilter`) innan webbvyn och backendens `Terminal` ser strömmen. Svar
//!   (DA, DECID, Wyse-id) skickas direkt till servern.
//! - Tangenter: webbvyn skickar funktions-, redigerings- och numeriska tangenter till
//!   [`term_key`] när sessionen inte är xterm; de kodas per emulering eller blir lokala
//!   åtgärder (rulla historiken).
//! - TN3270: skrivna tecken redigerar skärmen lokalt och skickas först med en AID-tangent.

use crate::commands::Shared;
use crate::controller::Controller;
use remotish_core::{ConnectionSettings, Protocol};
use remotish_session::manager::{SendTarget, SessionId};
use remotish_term::emulation::{EmuKey, EmuMods, Emulation, FilterOptions, KeyModes, KeyOutput, StreamFilter, encode_emu_key};
use remotish_term::tn3270::{self, Tn3270};
use tauri::State;

type R<T> = Result<T, String>;

/// Emuleringens tillstånd per session (fält i `TermExt`).
#[derive(Debug, Default)]
pub struct EmuState {
    pub emu: Emulation,
    filter: Option<StreamFilter>,
    tn: Option<Box<Tn3270>>,
    strip_8th_bit: bool,
}

/// Alternativen för mottagen data ur anslutningens inställningar.
pub fn filter_options(ts: &remotish_core::settings::TerminalSettings) -> FilterOptions {
    let m = &ts.mode_switch;
    FilterOptions {
        tab_as: ts.tab_display.clone().filter(|t| !t.is_empty()),
        allow_132_columns: m.columns_132,
        allow_cursor_keys: m.cursor_keys,
        allow_keypad: m.keypad,
        allow_line_wrap: m.line_wrap,
        allow_alt_screen: m.alt_screen,
    }
}

impl EmuState {
    pub fn new(settings: &ConnectionSettings) -> Self {
        let ts = &settings.terminal;
        let emu = Emulation::from_name(&ts.emulation);
        let tn = (emu == Emulation::Tn3270).then(|| Box::new(Tn3270::with_model(tn3270::Model::from_name(&ts.emulation))));
        let filter = (emu != Emulation::Tn3270).then(|| StreamFilter::new(emu, filter_options(ts)));
        Self { emu, filter, tn, strip_8th_bit: ts.strip_8th_bit }
    }

    pub fn is_tn3270(&self) -> bool {
        self.tn.is_some()
    }
}

/// TN3270 förhandlar Telnet själv (TN3270E, EOR, BINARY): sessionen öppnas som rå TCP.
pub fn connect_settings(settings: &ConnectionSettings) -> ConnectionSettings {
    let mut s = settings.clone();
    if Emulation::from_name(&s.terminal.emulation) == Emulation::Tn3270 && matches!(s.protocol, Protocol::Telnet | Protocol::Raw) {
        s.port = Some(s.effective_port().unwrap_or(23));
        s.protocol = Protocol::Raw;
    }
    s
}

impl Controller {
    /// Rå data från servern före teckenkodningen: TN3270 ger en ritad skärm (`Some`); annars
    /// tas den åttonde biten bort om "Strip 8th bit" är på.
    pub fn emu_raw_data(&mut self, sid: SessionId, d: Vec<u8>) -> Result<Vec<u8>, Vec<u8>> {
        let Some(t) = self.terminals.get_mut(&sid) else { return Err(d) };
        if let Some(tn) = t.ext.emu.tn.as_mut() {
            let out = tn.feed(&d);
            if !out.to_host.is_empty() {
                self.sessions.send(&SendTarget::One(sid), &out.to_host);
            }
            return Ok(out.display);
        }
        if t.ext.emu.strip_8th_bit {
            return Err(d.into_iter().map(|b| b & 0x7f).collect());
        }
        Err(d)
    }

    /// Data efter teckenkodningen: emuleringens översättning (C1, SCO-färger, Wyse/TVI, DA,
    /// lägesväxlingsfilter, "Display tab as"). Svar skickas till servern.
    pub fn emu_filter(&mut self, sid: SessionId, d: Vec<u8>) -> Vec<u8> {
        let Some(t) = self.terminals.get_mut(&sid) else { return d };
        let Some(f) = t.ext.emu.filter.as_mut() else { return d };
        let out = f.feed(&d);
        t.term.set_c1_8bit(f.c1_8bit());
        if !out.reply.is_empty() {
            self.sessions.send(&SendTarget::One(sid), &out.reply);
        }
        out.display
    }

    /// Ritar om (TN3270) i webbvyn och i backendens terminal.
    fn emu_show(&mut self, sid: SessionId, display: &[u8]) {
        if display.is_empty() {
            return;
        }
        if let Some(t) = self.terminals.get_mut(&sid) {
            t.term.feed(display);
            t.output(display);
        }
        self.scripts_feed(sid, display);
    }

    /// Skriven text i en TN3270-session redigerar skärmen (anropas från `term_ext_input`).
    /// `false` = inte TN3270.
    pub fn emu_text_input(&mut self, sid: SessionId, data: &[u8]) -> bool {
        let Some(t) = self.terminals.get_mut(&sid) else { return false };
        let Some(tn) = t.ext.emu.tn.as_mut() else { return false };
        let out = tn.type_text(&String::from_utf8_lossy(data));
        if !out.to_host.is_empty() {
            self.sessions.send(&SendTarget::One(sid), &out.to_host);
        }
        self.emu_show(sid, &out.display);
        true
    }

    /// En tangent från webbvyn. Ger en lokal åtgärd som webbvyn utför (t.ex. `scrollPageUp`).
    pub fn emu_key(&mut self, sid: SessionId, key: &str, mods: EmuMods) -> R<Option<String>> {
        let key = EmuKey::from_name(key).ok_or_else(|| format!("Okänd tangent: {key}"))?;
        let t = self.terminals.get_mut(&sid).ok_or("Sessionen finns inte")?;
        if t.ext.lock.is_some() {
            self.set_status("Sessionen är låst – lås upp den för att skriva");
            return Ok(None);
        }
        if t.closed {
            return Ok(None);
        }
        t.ext.last_input = std::time::Instant::now();
        if let Some(tn) = t.ext.emu.tn.as_mut() {
            let Some(action) = tn3270::key_action(key, mods) else { return Ok(None) };
            let out = tn.action(action);
            if !out.to_host.is_empty() {
                self.sessions.send(&SendTarget::One(sid), &out.to_host);
            }
            self.emu_show(sid, &out.display);
            return Ok(None);
        }
        let modes = KeyModes { app_cursor: t.term.app_cursor(), app_keypad: t.term.app_keypad(), c1_8bit: t.ext.emu.filter.as_ref().is_some_and(|f| f.c1_8bit()) };
        match encode_emu_key(t.ext.emu.emu, key, mods, modes) {
            KeyOutput::Send(mut bytes) => {
                if key == EmuKey::Backspace && bytes == [0x7f] && t.settings.terminal.backspace_sends_bs {
                    bytes = vec![0x08];
                }
                if key == EmuKey::Enter && bytes == b"\r" && t.settings.terminal.new_line_mode {
                    bytes = b"\r\n".to_vec();
                }
                if let Some(r) = t.ext.recorder.as_mut() {
                    r.input(&String::from_utf8_lossy(&bytes), "");
                }
                self.sessions.send(&SendTarget::One(sid), &bytes);
                Ok(None)
            }
            KeyOutput::Local(a) => {
                if a == remotish_term::LocalAction::Break {
                    // Telnet Break finns inte för alla protokoll; IAC BRK för Telnet.
                    if t.protocol == Protocol::Telnet {
                        self.sessions.send(&SendTarget::One(sid), &[255, 243]);
                    }
                    return Ok(None);
                }
                Ok(Some(a.name().to_string()))
            }
        }
    }
}

/// Funktions-, redigerings- och numeriska tangenter från webbvyn i en session som inte är xterm.
#[tauri::command]
pub fn term_key(state: State<Shared>, id: SessionId, key: String, shift: Option<bool>, ctrl: Option<bool>, alt: Option<bool>) -> R<Option<String>> {
    let mods = EmuMods { shift: shift.unwrap_or(false), ctrl: ctrl.unwrap_or(false), alt: alt.unwrap_or(false) };
    state.lock().emu_key(id, &key, mods)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tn3270_connects_as_raw_tcp() {
        let mut s = ConnectionSettings { protocol: Protocol::Telnet, host: "mainframe".into(), ..Default::default() };
        s.terminal.emulation = "tn3270".into();
        let c = connect_settings(&s);
        assert_eq!((c.protocol, c.port), (Protocol::Raw, Some(23)));
        s.port = Some(3270);
        assert_eq!(connect_settings(&s).port, Some(3270));
        // Andra emuleringar ansluter som förut.
        s.terminal.emulation = "vt220".into();
        assert_eq!(connect_settings(&s).protocol, Protocol::Telnet);
        let st = EmuState::new(&s);
        assert_eq!(st.emu, Emulation::Vt220);
        assert!(!st.is_tn3270());
    }

    #[test]
    fn filter_options_from_settings() {
        let mut s = ConnectionSettings::default();
        s.terminal.tab_display = Some("→".into());
        s.terminal.mode_switch.alt_screen = false;
        let o = filter_options(&s.terminal);
        assert_eq!(o.tab_as.as_deref(), Some("→"));
        assert!(!o.allow_alt_screen && o.allow_line_wrap);
        s.terminal.tab_display = Some(String::new());
        assert_eq!(filter_options(&s.terminal).tab_as, None);
    }
}
