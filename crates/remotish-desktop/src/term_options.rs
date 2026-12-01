//! Terminalalternativ i det nya gränssnittet:
//!
//! - Globala terminalalternativ: kopiera vid markering, klistra in med högerklick, fördröjning vid
//!   inklistring och fråga vid flerradsinklistring ([`TerminalPrefs`]).
//! - Sessionens terminalalternativ: lokalt eko, backsteg, New line mode, svar på ENQ (Answerback),
//!   teckenkodning, automatisk återanslutning och anti-idle.
//! - Sessionens loggfil: ersättningskoder i filnamnet, skriv över/lägg till,
//!   rålogg, ny fil vid midnatt och egen text vid anslutning, frånkoppling och på varje rad.
//! - Lås session (Arkiv → Lås session) och skriptinspelning (Skript → Starta inspelning).

use crate::commands::Shared;
use crate::controller::Controller;
use remotish_core::ConnectionSettings;
use remotish_session::manager::{SendTarget, SessionId};
use remotish_term::Charset;
use serde::{Deserialize, Serialize};
use std::io::Write;
use std::time::{Duration, Instant};
use tauri::{Emitter, State};

type R<T> = Result<T, String>;

// ---------------------------------------------------------------------------
// Klockan för loggarna (kan förskjutas i helhetstester)
// ---------------------------------------------------------------------------

/// Förskjutning av loggklockan i millisekunder (bara via `term_test_clock` i helhetstester).
static CLOCK_OFFSET_MS: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(0);

/// Lokal tid för loggfilnamn, tidsstämplar, egen loggtext och "ny loggfil vid midnatt".
pub fn local_now() -> chrono::NaiveDateTime {
    clock_at(chrono::Local::now().naive_local(), CLOCK_OFFSET_MS.load(std::sync::atomic::Ordering::Relaxed))
}

fn clock_at(real: chrono::NaiveDateTime, offset_ms: i64) -> chrono::NaiveDateTime {
    real + chrono::Duration::milliseconds(offset_ms)
}

/// "Ny loggfil vid midnatt": dagen har bytts sedan loggen öppnades.
pub fn log_rotation_due(log_day: Option<chrono::NaiveDate>, today: chrono::NaiveDate) -> bool {
    log_day.is_some_and(|d| d != today)
}

/// Ställer loggklockan till `at` (lokal tid, `YYYY-MM-DDTHH:MM:SS`) eller tillbaka (`None`).
/// Finns bara när appen startats med `REMOTISH_TEST_CLOCK=1` (helhetstesterna).
#[tauri::command]
pub fn term_test_clock(at: Option<String>) -> R<String> {
    if std::env::var("REMOTISH_TEST_CLOCK").as_deref() != Ok("1") {
        return Err("Testklockan är inte aktiverad".into());
    }
    let offset = match at {
        Some(at) => {
            let target = chrono::NaiveDateTime::parse_from_str(&at, "%Y-%m-%dT%H:%M:%S").map_err(|e| format!("Ogiltig tid {at}: {e}"))?;
            // Avrundas uppåt så att klockan aldrig visar sekunden före `at`.
            (target - chrono::Local::now().naive_local()).num_milliseconds() + 1
        }
        None => 0,
    };
    CLOCK_OFFSET_MS.store(offset, std::sync::atomic::Ordering::Relaxed);
    Ok(local_now().format("%Y-%m-%dT%H:%M:%S").to_string())
}

// ---------------------------------------------------------------------------
// Globala alternativ
// ---------------------------------------------------------------------------

/// Globala terminalalternativ (mus och inklistring).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct TerminalPrefs {
    /// Kopiera markerad text direkt.
    pub copy_on_select: bool,
    /// Klistra in med höger musknapp (eller mittknappen).
    pub paste_on_right_click: bool,
    /// Fördröjning efter varje rad vid inklistring, ms.
    pub paste_line_delay_ms: u32,
    /// Fördröjning efter varje tecken vid inklistring, ms.
    pub paste_char_delay_ms: u32,
    /// Fråga före inklistring av så här många rader eller fler; `None` = fråga aldrig.
    pub multiline_paste_confirm: Option<u32>,
    /// Citattecken för "Klistra in som citat"; `None` = `"`.
    pub quote_chars: Option<String>,
    /// Texten mellan citattecknen (i stället för citattecken först på varje rad); `None` = på.
    pub quote_between: Option<bool>,
}

pub fn load_prefs(c: &Controller) -> TerminalPrefs {
    crate::prefs::load(&c.data_dir).terminal.unwrap_or_default()
}

#[tauri::command]
pub fn term_prefs_get(state: State<Shared>) -> TerminalPrefs {
    load_prefs(&state.lock())
}

#[tauri::command]
pub fn term_prefs_set(state: State<Shared>, prefs: TerminalPrefs) -> R<()> {
    let c = state.lock();
    let mut p = crate::prefs::load(&c.data_dir);
    p.terminal = Some(prefs.clone());
    crate::prefs::save(&c.data_dir, &p)?;
    let _ = c.app.emit("term-prefs", prefs);
    Ok(())
}

// ---------------------------------------------------------------------------
// Tillstånd per session
// ---------------------------------------------------------------------------

/// Terminalalternativens tillstånd för en terminalsession (ett fält i `TermSession`).
pub struct TermExt {
    pub charset: Charset,
    /// Rålogg: alla mottagna bytes.
    pub raw_log: Option<std::io::BufWriter<std::fs::File>>,
    /// Lösenordet när sessionen är låst (bara i minnet).
    pub lock: Option<String>,
    pub last_input: Instant,
    pub last_anti_idle: Instant,
    /// Användaren kopplade ner: ingen automatisk återanslutning.
    pub user_closed: bool,
    pub reconnect_at: Option<Instant>,
    /// Loggfilens mall och datum (ny fil vid midnatt).
    pub log_template: Option<String>,
    pub log_day: Option<chrono::NaiveDate>,
    /// Flikrubrik och statustext som skript satt (`Tab.Caption`, `Session.SetStatusText`).
    pub caption: Option<String>,
    pub status_text: Option<String>,
    pub recorder: Option<Recorder>,
    /// Pågående X/Ymodem- eller Kermit-överföring (se `xfer.rs`).
    pub xfer: Option<crate::xfer::Transfer>,
    /// Terminalemuleringen (VT220, SCO ANSI, Wyse, TVI, TN3270 …), se `emulation.rs`.
    pub emu: crate::emulation::EmuState,
}

impl Default for TermExt {
    fn default() -> Self {
        let now = Instant::now();
        Self {
            charset: Charset::Utf8,
            raw_log: None,
            lock: None,
            last_input: now,
            last_anti_idle: now,
            user_closed: false,
            reconnect_at: None,
            log_template: None,
            log_day: None,
            caption: None,
            status_text: None,
            recorder: None,
            xfer: None,
            emu: Default::default(),
        }
    }
}

impl TermExt {
    pub fn new(settings: &ConnectionSettings) -> Self {
        Self {
            charset: settings.terminal.encoding.as_deref().and_then(Charset::from_name).unwrap_or_default(),
            emu: crate::emulation::EmuState::new(settings),
            ..Default::default()
        }
    }
}

/// Utseende och markering som webbvyns terminal behöver (del av `TermInfo`).
#[derive(Debug, Clone, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct TermView {
    pub color_scheme: Option<String>,
    pub font_family: Option<String>,
    pub cursor_style: Option<String>,
    pub cursor_blink: Option<bool>,
    pub scrollback: usize,
    pub keywords: Vec<remotish_core::settings::Keyword>,
    pub keywords_match_case: bool,
    pub locked: bool,
    pub caption: Option<String>,
    pub status_text: Option<String>,
    pub recording: bool,
    pub encoding: String,
    /// Emuleringen (`xterm`, `vt220`, `wy50`, `tn3270` …): webbvyn skickar då funktions- och
    /// redigeringstangenter till `term_key` (emulation.rs).
    pub emulation: String,
    /// Ljudsignal och visuell signal (bell).
    pub bell_audible: bool,
    pub bell_visual: bool,
    /// Fönstret ligger i bakgrunden för helhetstester: klockan räknas men låter inte.
    pub bell_quiet: bool,
}

// ---------------------------------------------------------------------------
// Loggfilens ersättningar
// ---------------------------------------------------------------------------

/// Värden för ersättningskoderna i loggfilnamn och egen loggtext.
#[derive(Debug, Clone, Default)]
pub struct LogVars {
    pub host: String,
    pub session: String,
    pub port: Option<u16>,
    /// Mappsökvägen ovanför sessionen (`%F`).
    pub folder: String,
}

/// Ersätter loggfilens variabler: miljövariabler först
/// (`%APPDATA%` …), sedan `%H` värd, `%S` session, `%Y` år, `%y` tvåsiffrigt år, `%M` månad,
/// `%D` dag, `%P` port, `%h` timme, `%m` minut, `%s` sekund, `%t` millisekund, `%F` mapp,
/// `%e` radbrytning och `%%` procent.
pub fn expand_log_template(template: &str, v: &LogVars, now: chrono::NaiveDateTime) -> String {
    // Miljövariabler: %NAMN% där NAMN finns i miljön (först).
    let mut s = String::new();
    let mut rest = template;
    while let Some(i) = rest.find('%') {
        s.push_str(&rest[..i]);
        let after = &rest[i + 1..];
        match after.find('%') {
            Some(j) if j > 1 && after[..j].chars().all(|c| c.is_ascii_alphanumeric() || c == '_') => {
                let name = &after[..j];
                match std::env::var(name) {
                    Ok(val) => {
                        s.push_str(&val);
                        rest = &after[j + 1..];
                        continue;
                    }
                    Err(_) => {
                        s.push('%');
                        rest = after;
                    }
                }
            }
            _ => {
                s.push('%');
                rest = after;
            }
        }
    }
    s.push_str(rest);
    // Ersättningskoderna.
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c != '%' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('H') => out.push_str(&v.host),
            Some('S') => out.push_str(&v.session),
            Some('Y') => out.push_str(&now.format("%Y").to_string()),
            Some('y') => out.push_str(&now.format("%y").to_string()),
            Some('M') => out.push_str(&now.format("%m").to_string()),
            Some('D') => out.push_str(&now.format("%d").to_string()),
            Some('P') => out.push_str(&v.port.map(|p| p.to_string()).unwrap_or_default()),
            Some('h') => out.push_str(&now.format("%H").to_string()),
            Some('m') => out.push_str(&now.format("%M").to_string()),
            Some('s') => out.push_str(&now.format("%S").to_string()),
            Some('t') => out.push_str(&now.format("%3f").to_string()),
            Some('F') => out.push_str(&v.folder),
            Some('e') => out.push('\n'),
            Some('%') => out.push('%'),
            Some(other) => {
                out.push('%');
                out.push(other);
            }
            None => out.push('%'),
        }
    }
    out
}

impl Controller {
    /// Variablerna för sessionens logg (värd, sessionens namn, port och mapp).
    pub fn log_vars(&self, settings: &ConnectionSettings, connection: Option<uuid::Uuid>) -> LogVars {
        let s = &self.snapshot;
        let item = connection.and_then(|c| s.item(c));
        let mut folder = Vec::new();
        let mut parent = item.map(|i| i.parent_id);
        while let Some(p) = parent.and_then(|p| s.item(p)).filter(|p| !p.parent_id.is_nil()) {
            folder.insert(0, p.text.clone());
            parent = Some(p.parent_id);
            if folder.len() > 32 {
                break;
            }
        }
        LogVars { host: settings.host.clone(), session: item.map(|i| i.text.clone()).unwrap_or_else(|| settings.host.clone()), port: settings.effective_port(), folder: folder.join("\\") }
    }

    /// Variablerna för en öppen session: utan sparad anslutning är `%S` flikens rubrik.
    pub fn log_vars_for(&self, sid: SessionId) -> LogVars {
        let Some(t) = self.terminals.get(&sid) else { return LogVars::default() };
        let mut v = self.log_vars(&t.settings, t.connection);
        if t.connection.is_none() {
            v.session = t.ext.caption.clone().unwrap_or_else(|| t.title.clone());
        }
        v
    }

    /// Loggfilens sökväg för en öppen session (`%S` = flikens rubrik utan sparad anslutning).
    pub fn log_path_for(&self, sid: SessionId, template: &str) -> String {
        let Some(t) = self.terminals.get(&sid) else { return template.to_string() };
        let template = if t.connection.is_none() { template.replace("%S", &t.ext.caption.clone().unwrap_or_else(|| t.title.clone())) } else { template.to_string() };
        self.session_log_path(&template, &t.settings, t.connection)
    }

    /// Öppnar sessionsloggen enligt anslutningens loggalternativ. Med rålogg skrivs mottagna bytes
    /// direkt (`TermExt::raw_log`) och ingen textlogg kopplas till terminalen.
    pub fn open_session_log(&mut self, sid: SessionId, path: &str, timestamps: bool, append_override: Option<bool>, raw_override: Option<bool>) -> R<()> {
        let t = self.terminals.get(&sid).ok_or("Sessionen finns inte")?;
        let ts = t.settings.terminal.clone();
        let vars = self.log_vars_for(sid);
        if let Some(dir) = std::path::Path::new(path).parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let append = append_override.unwrap_or(!ts.log_overwrite);
        let raw = raw_override.unwrap_or(ts.log_raw);
        let t = self.terminals.get_mut(&sid).ok_or("Sessionen finns inte")?;
        if let Some(mut old) = t.term.set_logger(None) {
            let _ = old.flush();
        }
        t.ext.raw_log = None;
        if raw {
            let mut o = std::fs::OpenOptions::new();
            o.create(true);
            if append {
                o.append(true);
            } else {
                o.write(true).truncate(true);
            }
            let f = o.open(path).map_err(|e| format!("Kunde inte öppna loggfil {path}: {e}"))?;
            t.ext.raw_log = Some(std::io::BufWriter::new(f));
        } else {
            let mut w = remotish_term::LogWriter::open(path, timestamps, append).map_err(|e| format!("Kunde inte öppna loggfil {path}: {e}"))?.with_clock(local_now);
            if let Some(each) = ts.log_each_line.clone().filter(|e| !e.is_empty()) {
                let vars = vars.clone();
                w.set_line_prefix(Some(Box::new(move || expand_log_template(&each, &vars, local_now()))));
            }
            w.set_only_custom(ts.log_only_custom);
            t.term.set_logger(Some(w));
        }
        t.log_path = Some(path.to_string());
        t.ext.log_day = Some(local_now().date());
        Ok(())
    }

    /// Skriver egen loggtext (vid anslutning/frånkoppling) till sessionens logg.
    fn write_custom_log(&mut self, sid: SessionId, template: Option<String>) {
        let Some(template) = template.filter(|t| !t.is_empty()) else { return };
        let text = expand_log_template(&template, &self.log_vars_for(sid), local_now());
        let Some(t) = self.terminals.get_mut(&sid) else { return };
        if let Some(l) = t.term.logger_mut() {
            l.write_custom(&text);
            let _ = l.flush();
        } else if let Some(r) = t.ext.raw_log.as_mut() {
            let _ = r.write_all(format!("{text}\r\n").as_bytes());
            let _ = r.flush();
        }
    }

    pub fn term_view(&self, sid: SessionId) -> TermView {
        let Some(t) = self.terminals.get(&sid) else { return TermView::default() };
        let ts = &t.settings.terminal;
        TermView {
            color_scheme: ts.color_scheme.clone(),
            font_family: ts.font_family.clone(),
            cursor_style: ts.cursor_style.clone(),
            cursor_blink: ts.cursor_blink,
            scrollback: ts.scrollback,
            keywords: ts.keywords.clone(),
            keywords_match_case: ts.keywords_match_case,
            locked: t.ext.lock.is_some(),
            caption: t.ext.caption.clone(),
            status_text: t.ext.status_text.clone(),
            recording: t.ext.recorder.is_some(),
            encoding: format!("{:?}", t.ext.charset),
            emulation: t.ext.emu.emu.name().to_string(),
            bell_audible: ts.bell_audible,
            bell_visual: ts.bell_visual,
            bell_quiet: crate::background_window(),
        }
    }

    // ---------------- krokar från controller.rs ----------------

    /// Inmatning från tangentbordet: lås, inspelning, backsteg, New line mode, lokalt eko och
    /// teckenkodning. `None` = skicka inget.
    pub fn term_ext_input(&mut self, sid: SessionId, data: &[u8]) -> Option<Vec<u8>> {
        let t = self.terminals.get_mut(&sid)?;
        if t.ext.lock.is_some() {
            self.set_status("Sessionen är låst – lås upp den för att skriva");
            return None;
        }
        t.ext.last_input = Instant::now();
        // TN3270: tangentbordet redigerar 3270-skärmen lokalt (emulation.rs).
        if t.ext.emu.is_tn3270() {
            self.emu_text_input(sid, data);
            return None;
        }
        if let Some(r) = t.ext.recorder.as_mut() {
            let prompt = cursor_prompt(&t.term);
            r.input(&String::from_utf8_lossy(data), &prompt);
        }
        let ts = &t.settings.terminal;
        let mut out = Vec::with_capacity(data.len());
        for (i, &b) in data.iter().enumerate() {
            match b {
                0x7f if ts.backspace_sends_bs => out.push(0x08),
                b'\r' if ts.new_line_mode && data.get(i + 1) != Some(&b'\n') => out.extend_from_slice(b"\r\n"),
                b => out.push(b),
            }
        }
        if ts.local_echo {
            let mut echo = Vec::new();
            for &b in &out {
                match b {
                    b'\r' => echo.extend_from_slice(b"\r\n"),
                    b'\n' => {}
                    0x7f | 0x08 => echo.extend_from_slice(b"\x08 \x08"),
                    b if b >= 0x20 || b == b'\t' => echo.push(b),
                    _ => {}
                }
            }
            t.term.feed(&echo);
            t.output(&echo);
        }
        Some(t.ext.charset.encode(&out))
    }

    /// Data från servern efter ZMODEM-filtret: rålogg, Answerback och teckenkodning.
    pub fn term_ext_data(&mut self, sid: SessionId, d: Vec<u8>) -> Vec<u8> {
        let Some(t) = self.terminals.get_mut(&sid) else { return d };
        if let Some(r) = t.ext.raw_log.as_mut() {
            let _ = r.write_all(&d);
            let _ = r.flush();
        }
        if let Some(r) = t.ext.recorder.as_mut() {
            r.output();
        }
        // TN3270 ger en ritad skärm; annars "Strip 8th bit" (emulation.rs).
        let d = match self.emu_raw_data(sid, d) {
            Ok(screen) => return screen,
            Err(d) => d,
        };
        let Some(t) = self.terminals.get_mut(&sid) else { return d };
        if d.contains(&0x05)
            && let Some(ab) = t.settings.terminal.answerback.clone().filter(|a| !a.is_empty())
        {
            // Answerback-ersättningarna (\a \b \c \e \i \l \m \n \p \r \t \u \v), se answerback.rs.
            let ctx = crate::answerback::system_context(&ab, t.settings.username.as_deref().unwrap_or(""));
            let parts = crate::answerback::expand(&ab, &ctx);
            // Allt före första pausen skickas direkt; resten (\p = en sekund) från en egen tråd.
            let first_pause = parts.iter().position(|p| *p == crate::answerback::Part::Pause).unwrap_or(parts.len());
            let (now, later) = parts.split_at(first_pause);
            for p in now {
                if let crate::answerback::Part::Send(b) = p {
                    self.sessions.send(&SendTarget::One(sid), b);
                }
            }
            if !later.is_empty() {
                let later = later.to_vec();
                let weak = self.this.clone();
                std::thread::spawn(move || {
                    for p in later {
                        match p {
                            crate::answerback::Part::Pause => std::thread::sleep(Duration::from_secs(1)),
                            crate::answerback::Part::Send(b) => match weak.upgrade() {
                                Some(c) => {
                                    c.lock().unwrap_or_else(|e| e.into_inner()).sessions.send(&SendTarget::One(sid), &b);
                                }
                                None => return,
                            },
                        }
                    }
                });
            }
        }
        let Some(t) = self.terminals.get(&sid) else { return d };
        let decoded = t.ext.charset.decode(&d);
        // Emuleringens översättning, DA-svar, lägesväxlingsfilter och "Display tab as".
        self.emu_filter(sid, decoded)
    }

    pub fn term_ext_connected(&mut self, sid: SessionId) {
        let Some(t) = self.terminals.get_mut(&sid) else { return };
        t.ext.reconnect_at = None;
        let msg = t.settings.terminal.log_on_connect.clone();
        self.write_custom_log(sid, msg);
    }

    pub fn term_ext_closed(&mut self, sid: SessionId) {
        let Some(t) = self.terminals.get(&sid) else { return };
        let msg = t.settings.terminal.log_on_disconnect.clone();
        self.write_custom_log(sid, msg);
        let Some(t) = self.terminals.get_mut(&sid) else { return };
        if let Some(r) = t.ext.raw_log.as_mut() {
            let _ = r.flush();
        }
        if let Some(x) = t.ext.xfer.take() {
            self.xfer_finished(sid, x, Err("Sessionen kopplades ner".into()));
        }
        let Some(t) = self.terminals.get_mut(&sid) else { return };
        if t.settings.terminal.auto_reconnect && !t.ext.user_closed {
            let secs = if t.settings.terminal.reconnect_interval == 0 { 5 } else { t.settings.terminal.reconnect_interval };
            t.ext.reconnect_at = Some(Instant::now() + Duration::from_secs(u64::from(secs)));
            let msg = format!("\r\n\x1b[2m[Återansluter om {secs} s – automatisk återanslutning]\x1b[0m\r\n");
            t.term.feed(msg.as_bytes());
            t.output(msg.as_bytes());
        }
    }

    /// Anropas varje pumpvarv: anti-idle, automatisk återanslutning, ny logg vid midnatt och
    /// pågående filöverföringar.
    pub fn term_ext_tick(&mut self) {
        let now = Instant::now();
        let mut reconnect = Vec::new();
        let mut idle = Vec::new();
        let mut rotate = Vec::new();
        let today = local_now().date();
        for (sid, t) in &self.terminals {
            let ts = &t.settings.terminal;
            if t.closed {
                if t.ext.reconnect_at.is_some_and(|at| now >= at) {
                    reconnect.push(*sid);
                }
                continue;
            }
            if t.connected
                && ts.anti_idle_interval > 0
                && ts.anti_idle.as_deref().is_some_and(|s| !s.is_empty())
                && now.duration_since(t.ext.last_input.max(t.ext.last_anti_idle)) >= Duration::from_secs(u64::from(ts.anti_idle_interval))
            {
                idle.push(*sid);
            }
            if ts.log_new_at_midnight && t.log_path.is_some() && log_rotation_due(t.ext.log_day, today) {
                rotate.push(*sid);
            }
        }
        for sid in idle {
            let Some(t) = self.terminals.get_mut(&sid) else { continue };
            t.ext.last_anti_idle = now;
            let text = t.settings.terminal.anti_idle.clone().unwrap_or_default();
            let bytes = t.ext.charset.encode(&crate::term_extras::expand(&text));
            self.sessions.send(&SendTarget::One(sid), &bytes);
        }
        for sid in reconnect {
            if let Some(t) = self.terminals.get_mut(&sid) {
                t.ext.reconnect_at = None;
            }
            match self.reconnect(sid) {
                Ok(_) => self.set_status("Återansluter automatiskt…"),
                Err(e) => self.set_status(format!("Automatisk återanslutning misslyckades: {e}")),
            }
        }
        for sid in rotate {
            let Some(t) = self.terminals.get(&sid) else { continue };
            let Some(template) = t.ext.log_template.clone().or_else(|| t.settings.terminal.log_file.clone()) else { continue };
            let ts = t.settings.terminal.log_timestamps;
            let path = self.log_path_for(sid, &template);
            // En ny dag: en ny fil (läggs alltid till).
            if let Err(e) = self.open_session_log(sid, &path, ts, Some(true), None) {
                self.set_status(e);
            }
            self.emit_term_info(sid);
        }
        self.xfer_tick();
    }

    // ---------------- lås ----------------

    /// Låser sessionen (och med `all` alla sessioner) med ett lösenord (Arkiv → Lås session).
    pub fn lock_session(&mut self, sid: SessionId, password: &str, all: bool) -> R<()> {
        if password.is_empty() {
            return Err("Ange ett lösenord för att låsa sessionen".into());
        }
        let ids: Vec<SessionId> = if all { self.terminal_ids() } else { vec![sid] };
        if !self.terminals.contains_key(&sid) {
            return Err("Sessionen finns inte".into());
        }
        for id in &ids {
            if let Some(t) = self.terminals.get_mut(id) {
                t.ext.lock = Some(password.to_string());
            }
        }
        for id in ids {
            self.emit_term_info(id);
        }
        self.set_status("Sessionen är låst");
        Ok(())
    }

    pub fn unlock_session(&mut self, sid: SessionId, password: &str) -> R<()> {
        let t = self.terminals.get_mut(&sid).ok_or("Sessionen finns inte")?;
        match &t.ext.lock {
            None => return Ok(()),
            Some(p) if p == password => t.ext.lock = None,
            Some(_) => return Err("Fel lösenord – sessionen är fortfarande låst".into()),
        }
        self.emit_term_info(sid);
        self.set_status("Sessionen är upplåst");
        Ok(())
    }

    // ---------------- inklistring ----------------

    /// Klistrar in text med de inställda fördröjningarna (rad/tecken) och, i bracketed paste-läge,
    /// inom `ESC [200~ … ESC [201~`. Radslut blir CR som när användaren skriver.
    pub fn paste(&mut self, sid: SessionId, text: &str) -> R<()> {
        let prefs = load_prefs(self);
        let t = self.terminals.get(&sid).ok_or("Sessionen finns inte")?;
        if t.closed {
            return Err("Sessionen är inte ansluten".into());
        }
        let bracketed = t.term.bracketed_paste();
        let text = text.replace("\r\n", "\r").replace('\n', "\r");
        if prefs.paste_line_delay_ms == 0 && prefs.paste_char_delay_ms == 0 {
            let data = if bracketed { format!("\x1b[200~{text}\x1b[201~") } else { text };
            self.input(sid, data.as_bytes());
            return Ok(());
        }
        // Med fördröjning skickas texten från en egen tråd som låser kontrollern per del.
        let weak = self.this.clone();
        let (line_ms, char_ms) = (u64::from(prefs.paste_line_delay_ms), u64::from(prefs.paste_char_delay_ms));
        std::thread::spawn(move || {
            let send = |s: &str| match weak.upgrade() {
                Some(c) => {
                    c.lock().unwrap_or_else(|e| e.into_inner()).input(sid, s.as_bytes());
                    true
                }
                None => false,
            };
            if bracketed && !send("\x1b[200~") {
                return;
            }
            for line in text.split_inclusive('\r') {
                if char_ms > 0 {
                    for ch in line.chars() {
                        if !send(ch.encode_utf8(&mut [0u8; 4])) {
                            return;
                        }
                        std::thread::sleep(Duration::from_millis(char_ms));
                    }
                } else if !send(line) {
                    return;
                }
                if line.ends_with('\r') && line_ms > 0 {
                    std::thread::sleep(Duration::from_millis(line_ms));
                }
            }
            if bracketed {
                send("\x1b[201~");
            }
        });
        Ok(())
    }

    // ---------------- skriptinspelning ----------------

    pub fn record_start(&mut self, sid: SessionId) -> R<()> {
        let t = self.terminals.get_mut(&sid).ok_or("Sessionen finns inte")?;
        // Den första raden väntar inte (prompten syns redan när skriptet spelas upp).
        t.ext.recorder = Some(Recorder::default());
        self.emit_term_info(sid);
        self.set_status("Spelar in skript – skriv kommandon i sessionen");
        Ok(())
    }

    /// Avslutar inspelningen och returnerar skriptet (sparas i `path` om den anges).
    pub fn record_stop(&mut self, sid: SessionId, path: Option<String>) -> R<String> {
        let t = self.terminals.get_mut(&sid).ok_or("Sessionen finns inte")?;
        let r = t.ext.recorder.take().ok_or("Ingen inspelning pågår")?;
        let script = r.finish();
        self.emit_term_info(sid);
        if let Some(p) = path.filter(|p| !p.trim().is_empty()) {
            if let Some(dir) = std::path::Path::new(&p).parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            std::fs::write(&p, &script).map_err(|e| format!("Kunde inte spara {p}: {e}"))?;
            self.set_status(format!("Skriptet sparades i {p}"));
        }
        Ok(script)
    }
}

/// Texten på markörens rad fram till markören (prompten), utan inledande blanksteg.
fn cursor_prompt(term: &remotish_term::Terminal) -> String {
    let row = term.row_text(term.cursor_row());
    let col = term.cursor_col().min(row.chars().count());
    row.chars().take(col).collect::<String>().trim_start().to_string()
}

/// Skriptinspelning: väntan på prompten och det som
/// skrevs, som ett Python-skript med `crt`-objektmodellen.
#[derive(Debug, Default, Clone)]
pub struct Recorder {
    lines: Vec<String>,
    keys: String,
    need_wait: bool,
}

/// Python-strängliteral.
fn py_str(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\r' => out.push_str("\\r"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 || c as u32 == 0x7f => out.push_str(&format!("\\x{:02x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

impl Recorder {
    /// Data kom från servern: nästa inmatning väntar först på prompten.
    pub fn output(&mut self) {
        if self.keys.is_empty() {
            self.need_wait = true;
        }
    }

    pub fn input(&mut self, text: &str, prompt: &str) {
        if self.need_wait && self.keys.is_empty() {
            self.need_wait = false;
            if !prompt.trim().is_empty() {
                self.lines.push(format!("crt.Screen.WaitForString({})", py_str(prompt)));
            }
        }
        for c in text.chars() {
            match c {
                // Backsteg rättar det inspelade (som när användaren rättar ett skrivfel).
                '\x7f' | '\x08' if !self.keys.is_empty() => {
                    self.keys.pop();
                }
                '\r' => {
                    self.keys.push('\r');
                    self.lines.push(format!("crt.Screen.Send({})", py_str(&self.keys)));
                    self.keys.clear();
                }
                c => self.keys.push(c),
            }
        }
    }

    pub fn finish(mut self) -> String {
        if !self.keys.is_empty() {
            self.lines.push(format!("crt.Screen.Send({})", py_str(&self.keys)));
        }
        let mut s = String::from("# $language = \"Python3\"\n# $interface = \"1.0\"\n");
        s.push_str(&format!("# Inspelat av Remotish {}\n\n", chrono::Local::now().format("%Y-%m-%d %H:%M")));
        s.push_str("def Main():\n    crt.Screen.Synchronous = True\n");
        for l in &self.lines {
            s.push_str("    ");
            s.push_str(l);
            s.push('\n');
        }
        s.push_str("\nMain()\n");
        s
    }
}

// ---------------------------------------------------------------------------
// Kommandon
// ---------------------------------------------------------------------------

#[tauri::command]
pub fn term_lock(state: State<Shared>, id: SessionId, password: String, all: Option<bool>) -> R<()> {
    state.lock().lock_session(id, &password, all.unwrap_or(false))
}

#[tauri::command]
pub fn term_unlock(state: State<Shared>, id: SessionId, password: String) -> R<()> {
    state.lock().unlock_session(id, &password)
}

#[tauri::command]
pub fn term_paste(state: State<Shared>, id: SessionId, text: String) -> R<()> {
    state.lock().paste(id, &text)
}

/// Text till Windows urklipp (kopiera, kopiera vid markering). Går via backenden så att det fungerar
/// även när webbvyn saknar fokus.
#[tauri::command]
pub fn term_clipboard_set(text: String) -> R<()> {
    crate::remote::set_local_clipboard(&text)
}

/// Text från Windows urklipp (klistra in).
#[tauri::command]
pub fn term_clipboard_get() -> R<String> {
    #[cfg(windows)]
    {
        Ok(clipboard_win::get_clipboard_string().unwrap_or_default())
    }
    #[cfg(not(windows))]
    {
        Err("urklipp stöds bara i Windows".into())
    }
}

#[tauri::command]
pub fn script_record_start(state: State<Shared>, id: SessionId) -> R<()> {
    state.lock().record_start(id)
}

#[tauri::command]
pub fn script_record_stop(state: State<Shared>, id: SessionId, path: Option<String>) -> R<String> {
    state.lock().record_stop(id, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn log_template_substitutions() {
        let v = LogVars { host: "sw01".into(), session: "Kärnswitch".into(), port: Some(22), folder: "Nät\\Borås".into() };
        let now = chrono::NaiveDate::from_ymd_opt(2026, 3, 7).unwrap().and_hms_milli_opt(8, 5, 9, 42).unwrap();
        assert_eq!(expand_log_template("%F\\%S-%H-%P-%Y%M%D-%y-%h%m%s.%t.log", &v, now), "Nät\\Borås\\Kärnswitch-sw01-22-20260307-26-080509.042.log");
        assert_eq!(expand_log_template("100%% %e%X", &v, now), "100% \n%X", "okänd kod lämnas");
        // Miljövariabler först (%APPDATA%, %USERNAME% …); okända lämnas.
        let user = std::env::var("USERNAME").or_else(|_| std::env::var("USER")).unwrap_or_default();
        if !user.is_empty() {
            assert_eq!(expand_log_template("%USERNAME%-%H", &v, now), format!("{user}-sw01"));
        }
        assert_eq!(expand_log_template("%FINNS_INTE_ALLS%", &v, now), "Nät\\BoråsINNS_INTE_ALLS%");
    }

    #[test]
    fn recorder_builds_python_script() {
        let mut r = Recorder::default();
        r.input("ech", "router> ");
        r.input("x\x7fo hej\r", "router> echo hej");
        r.output();
        r.input("exit\r", "router> ");
        let s = r.finish();
        assert!(s.starts_with("# $language = \"Python3\""));
        let body: Vec<&str> = s.lines().filter(|l| l.starts_with("    crt.")).map(str::trim).collect();
        assert_eq!(
            body,
            vec![
                "crt.Screen.Synchronous = True",
                "crt.Screen.Send(\"echo hej\\r\")",
                "crt.Screen.WaitForString(\"router> \")",
                "crt.Screen.Send(\"exit\\r\")",
            ]
        );
        assert_eq!(py_str("a\"b\\c\x1b"), "\"a\\\"b\\\\c\\x1b\"");
    }

    /// "Start new log file at midnight" med en förskjuten klocka: samma dag ingen ny fil, efter
    /// midnatt en ny fil med det nya datumet i namnet.
    #[test]
    fn new_log_file_at_midnight_with_injected_clock() {
        let real = chrono::NaiveDate::from_ymd_opt(2026, 3, 7).unwrap().and_hms_opt(12, 0, 0).unwrap();
        let before = clock_at(real, (11 * 3600 + 59 * 60 + 58) * 1000); // 23:59:58
        let after = clock_at(real, (12 * 3600 + 2) * 1000); // 00:00:02 nästa dag
        assert_eq!(before.format("%H:%M:%S").to_string(), "23:59:58");
        assert_eq!(after.format("%Y-%m-%d %H:%M:%S").to_string(), "2026-03-08 00:00:02");
        let opened = Some(before.date());
        assert!(!log_rotation_due(opened, before.date()));
        assert!(log_rotation_due(opened, after.date()));
        assert!(!log_rotation_due(None, after.date()), "ingen logg öppen");
        let v = LogVars { host: "sw01".into(), ..Default::default() };
        assert_eq!(expand_log_template("%H-%Y%M%D.log", &v, before), "sw01-20260307.log");
        assert_eq!(expand_log_template("%H-%Y%M%D.log", &v, after), "sw01-20260308.log");
        // Utan testläget går klockan inte att ställa.
        if std::env::var("REMOTISH_TEST_CLOCK").is_err() {
            assert!(term_test_clock(Some("2026-03-07T23:59:58".into())).is_err());
        }
    }
}
