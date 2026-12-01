//! ZMODEM i terminalsessioner: när fjärrsidan kör `sz` tas filerna emot
//! automatiskt till nedladdningsmappen; när den kör `rz` får användaren välja filer att skicka.
//!
//! Filvalet sker utan att pumpen blockeras: data från fjärrsidan buffras medan användaren väljer,
//! och överföringen startar när filerna kommer (från filväljaren eller webbvyn).

use crate::controller::Controller;
use remotish_session::manager::{SendTarget, SessionId};
use remotish_transfer::zmodem::{
    Direction, DirectorySink, OutgoingFile, ReceiverConfig, SenderConfig, ZmodemDetector, ZmodemEvent, ZmodemReceiver, ZmodemSender,
};
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use tauri::Emitter;

enum Transfer {
    Recv(Box<ZmodemReceiver<DirectorySink>>),
    Send(Box<ZmodemSender>),
}

/// Förlopp som visas i terminalfliken.
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ZmodemProgress {
    pub id: SessionId,
    /// `idle`, `receiving`, `sending`, `picking` (fjärrsidan kör rz och väntar på filer).
    pub state: &'static str,
    pub file: String,
    pub bytes: u64,
    pub total: Option<u64>,
    pub files_done: usize,
    pub message: String,
    /// Mapp där mottagna filer hamnar.
    pub folder: String,
    /// Mottagna filer under sessionens livstid.
    pub saved: Vec<String>,
}

impl Default for ZmodemProgress {
    fn default() -> Self {
        Self { id: 0, state: "idle", file: String::new(), bytes: 0, total: None, files_done: 0, message: String::new(), folder: String::new(), saved: Vec::new() }
    }
}

#[derive(Default)]
pub struct ZmodemState {
    detector: ZmodemDetector,
    transfer: Option<Transfer>,
    last_activity: Option<Instant>,
    /// Data från fjärrsidan medan användaren väljer filer (rz).
    awaiting_files: Option<Vec<u8>>,
    /// Filer som tagits emot (hela sessionens livstid).
    pub saved: Vec<PathBuf>,
    pub progress: ZmodemProgress,
    last_emit: Option<Instant>,
}

/// Vad som ska hända efter ett inkommande block.
#[derive(Default, Debug)]
pub struct Outcome {
    /// Vanlig text till terminalen.
    pub to_terminal: Vec<u8>,
    /// Protokolldata till fjärrsidan.
    pub to_remote: Vec<u8>,
    /// Statusmeddelanden för användaren.
    pub messages: Vec<String>,
    /// Fjärrsidan väntar på filer: visa filväljaren.
    pub pick_files: bool,
    /// Förloppet ändrades.
    pub changed: bool,
}

fn describe(ev: &ZmodemEvent) -> Option<String> {
    Some(match ev {
        ZmodemEvent::FileStarted { name, size, .. } => match size {
            Some(s) => format!("ZMODEM: {name} ({s} byte)…"),
            None => format!("ZMODEM: {name}…"),
        },
        ZmodemEvent::FileCompleted { name, bytes } => format!("ZMODEM: {name} klar ({bytes} byte)"),
        ZmodemEvent::FileSkipped { name } => format!("ZMODEM: {name} hoppades över"),
        ZmodemEvent::Finished => "ZMODEM: överföringen är klar".into(),
        ZmodemEvent::Cancelled { by_remote } => {
            if *by_remote { "ZMODEM: avbruten av fjärrsidan".into() } else { "ZMODEM: avbruten".into() }
        }
        ZmodemEvent::Error(e) => format!("ZMODEM-fel: {e}"),
        ZmodemEvent::Progress { .. } => return None,
    })
}

impl ZmodemState {
    pub fn active(&self) -> bool {
        self.transfer.is_some() || self.awaiting_files.is_some()
    }

    fn apply(&mut self, ev: &ZmodemEvent, out: &mut Outcome) {
        out.changed = true;
        match ev {
            ZmodemEvent::FileStarted { name, size, offset } => {
                self.progress.file = name.clone();
                self.progress.total = *size;
                self.progress.bytes = *offset;
            }
            ZmodemEvent::Progress { name, bytes, total } => {
                self.progress.file = name.clone();
                self.progress.bytes = *bytes;
                self.progress.total = *total;
            }
            ZmodemEvent::FileCompleted { bytes, .. } => {
                self.progress.bytes = *bytes;
                self.progress.files_done += 1;
            }
            _ => {}
        }
        if let Some(m) = describe(ev) {
            self.progress.message = m.clone();
            out.messages.push(m);
        }
    }

    /// Behandlar ett block från fjärrsidan.
    pub fn process(&mut self, chunk: &[u8], download_dir: &Path) -> Outcome {
        let mut out = Outcome::default();
        if let Some(buf) = &mut self.awaiting_files {
            buf.extend_from_slice(chunk);
            return out;
        }
        if self.transfer.is_none() {
            let Some(det) = self.detector.scan(chunk) else {
                out.to_terminal.extend_from_slice(chunk);
                return out;
            };
            out.to_terminal.extend_from_slice(&chunk[..det.offset]);
            let mut input = det.replay;
            input.extend_from_slice(&chunk[det.offset..]);
            self.progress = ZmodemProgress { id: self.progress.id, folder: download_dir.display().to_string(), saved: self.progress.saved.clone(), ..Default::default() };
            out.changed = true;
            match det.direction {
                Direction::Receive => {
                    let _ = std::fs::create_dir_all(download_dir);
                    let mut r = ZmodemReceiver::new(DirectorySink::new(download_dir, false), ReceiverConfig::default());
                    r.start();
                    let m = format!("ZMODEM: tar emot till {}", download_dir.display());
                    self.progress.state = "receiving";
                    self.progress.message = m.clone();
                    out.messages.push(m);
                    self.transfer = Some(Transfer::Recv(Box::new(r)));
                }
                Direction::Send => {
                    self.progress.state = "picking";
                    self.progress.message = "ZMODEM: fjärrsidan väntar på filer (rz)".into();
                    self.awaiting_files = Some(input);
                    out.pick_files = true;
                    return out;
                }
            }
            self.last_activity = Some(Instant::now());
            self.drive(&input, &mut out);
        } else {
            self.drive(chunk, &mut out);
        }
        out
    }

    /// Filerna som användaren valde för `rz` (tom lista = avbryt).
    pub fn provide_files(&mut self, files: &[PathBuf]) -> Outcome {
        let mut out = Outcome { changed: true, ..Default::default() };
        let Some(input) = self.awaiting_files.take() else { return out };
        let files: Vec<OutgoingFile> = files.iter().filter_map(|p| OutgoingFile::from_path(p).ok()).collect();
        let none_chosen = files.is_empty();
        let mut s = ZmodemSender::new(files, SenderConfig::default());
        s.start();
        self.progress.state = "sending";
        if none_chosen {
            // Inga filer valda: avbryt så att fjärrsidans rz slutar vänta.
            s.cancel();
            self.progress.message = "ZMODEM: inga filer valda, avbryter".into();
            out.messages.push(self.progress.message.clone());
        }
        self.transfer = Some(Transfer::Send(Box::new(s)));
        self.last_activity = Some(Instant::now());
        self.drive(&input, &mut out);
        out
    }

    fn drive(&mut self, mut input: &[u8], out: &mut Outcome) {
        self.last_activity = Some(Instant::now());
        loop {
            let mut events = Vec::new();
            let (consumed, finished) = match self.transfer.as_mut() {
                Some(Transfer::Recv(r)) => {
                    let n = r.feed(input);
                    while let Some(b) = r.poll_transmit() {
                        out.to_remote.extend(b);
                    }
                    while let Some(ev) = r.poll_event() {
                        events.push(ev);
                    }
                    (n, r.is_finished())
                }
                Some(Transfer::Send(s)) => {
                    let n = s.feed(input);
                    while let Some(b) = s.poll_transmit() {
                        out.to_remote.extend(b);
                    }
                    while let Some(ev) = s.poll_event() {
                        events.push(ev);
                    }
                    (n, s.is_finished())
                }
                None => (0, true),
            };
            for ev in &events {
                self.apply(ev, out);
            }
            input = &input[consumed.min(input.len())..];
            if finished {
                self.finish();
                out.changed = true;
                out.to_terminal.extend_from_slice(input);
                return;
            }
            if input.is_empty() || consumed == 0 {
                return;
            }
        }
    }

    fn finish(&mut self) {
        if let Some(Transfer::Recv(r)) = self.transfer.take() {
            self.saved.extend(r.sink().saved_paths().iter().cloned());
        }
        self.transfer = None;
        self.awaiting_files = None;
        self.detector = ZmodemDetector::new();
        self.progress.state = "idle";
        self.progress.saved = self.saved.iter().map(|p| p.display().to_string()).collect();
    }

    /// Anropas regelbundet: tidsgräns om fjärrsidan tystnat mitt i en överföring.
    pub fn tick(&mut self) -> Outcome {
        let mut out = Outcome::default();
        if self.transfer.is_some() && self.last_activity.is_some_and(|t| t.elapsed() > Duration::from_secs(10)) {
            self.last_activity = Some(Instant::now());
            let mut events = Vec::new();
            match self.transfer.as_mut() {
                Some(Transfer::Recv(r)) => {
                    r.on_timeout();
                    while let Some(b) = r.poll_transmit() {
                        out.to_remote.extend(b);
                    }
                    while let Some(ev) = r.poll_event() {
                        events.push(ev);
                    }
                }
                Some(Transfer::Send(s)) => {
                    s.on_timeout();
                    while let Some(b) = s.poll_transmit() {
                        out.to_remote.extend(b);
                    }
                    while let Some(ev) = s.poll_event() {
                        events.push(ev);
                    }
                }
                None => {}
            }
            for ev in &events {
                self.apply(ev, &mut out);
            }
        }
        out
    }

    /// Avbryter pågående överföring. Returnerar data att skicka till fjärrsidan.
    pub fn cancel(&mut self) -> Vec<u8> {
        let mut out = Vec::new();
        match self.transfer.as_mut() {
            Some(Transfer::Recv(r)) => {
                r.cancel();
                while let Some(b) = r.poll_transmit() {
                    out.extend(b);
                }
            }
            Some(Transfer::Send(s)) => {
                s.cancel();
                while let Some(b) = s.poll_transmit() {
                    out.extend(b);
                }
            }
            None => {
                if self.awaiting_files.is_some() {
                    // CAN-sekvensen (ZMODEM:s avbrott) för en rz som väntar.
                    out.extend_from_slice(&[0x18; 8]);
                    out.extend_from_slice(&[0x08; 8]);
                }
            }
        }
        self.finish();
        self.progress.message = "ZMODEM avbruten".into();
        out
    }
}

impl Controller {
    /// ZMODEM-filter för inkommande data. Returnerar det som ska visas i terminalen.
    pub fn zmodem_filter(&mut self, sid: SessionId, data: &[u8]) -> Vec<u8> {
        let dir = crate::prefs::download_dir();
        let Some(tab) = self.terminals.get_mut(&sid) else { return data.to_vec() };
        let out = tab.zmodem.process(data, &dir);
        self.zmodem_outcome(sid, out)
    }

    fn zmodem_outcome(&mut self, sid: SessionId, out: Outcome) -> Vec<u8> {
        if !out.to_remote.is_empty() {
            self.sessions.send(&SendTarget::One(sid), &out.to_remote);
        }
        if let Some(m) = out.messages.last() {
            if let Some(t) = self.terminals.get_mut(&sid) {
                t.status = m.clone();
            }
            self.set_status(m.clone());
            self.emit_session(sid);
        }
        if out.pick_files {
            self.zmodem_pick(sid);
        }
        if out.changed {
            self.emit_zmodem(sid, out.messages.is_empty());
        }
        out.to_terminal
    }

    /// Skickar förloppet till webbvyn (förloppsuppdateringar högst var 100:e ms).
    fn emit_zmodem(&mut self, sid: SessionId, throttle: bool) {
        let Some(t) = self.terminals.get_mut(&sid) else { return };
        if throttle && t.zmodem.last_emit.is_some_and(|e| e.elapsed() < Duration::from_millis(100)) && t.zmodem.progress.state != "idle" {
            return;
        }
        t.zmodem.last_emit = Some(Instant::now());
        t.zmodem.progress.id = sid;
        let _ = self.app.emit("zmodem", &t.zmodem.progress);
    }

    /// Fjärrsidan kör `rz`: öppnar filväljaren i en egen tråd (pumpen fortsätter).
    fn zmodem_pick(&mut self, sid: SessionId) {
        // Helhetstester väljer filer via kommandot `zmodem_send_files` i stället för en systemdialog.
        if std::env::var_os("REMOTISH_NO_NATIVE_DIALOGS").is_some() {
            return;
        }
        let tx = self.extras.zmodem_files.0.clone();
        let _ = std::thread::Builder::new().name("zmodem-pick".into()).spawn(move || {
            let files = rfd::FileDialog::new().set_title("Välj filer att skicka (ZMODEM)").pick_files().unwrap_or_default();
            let _ = tx.send((sid, files));
        });
    }

    /// Filer att skicka till en väntande `rz` (tom lista avbryter).
    pub fn zmodem_send_files(&mut self, sid: SessionId, files: Vec<PathBuf>) -> Result<(), String> {
        let t = self.terminals.get_mut(&sid).ok_or("Sessionen finns inte")?;
        if t.zmodem.awaiting_files.is_none() {
            return Err("Fjärrsidan väntar inte på filer".into());
        }
        let out = t.zmodem.provide_files(&files);
        let text = self.zmodem_outcome(sid, out);
        self.term_output(sid, &text);
        Ok(())
    }

    pub fn zmodem_cancel(&mut self, sid: SessionId) -> Result<(), String> {
        let t = self.terminals.get_mut(&sid).ok_or("Sessionen finns inte")?;
        let bytes = t.zmodem.cancel();
        self.sessions.send(&SendTarget::One(sid), &bytes);
        self.set_status("ZMODEM avbruten");
        self.emit_zmodem(sid, false);
        Ok(())
    }

    /// Tidsgränser och filval som blivit klara. Anropas varje pumpvarv.
    pub fn zmodem_tick(&mut self) {
        while let Ok((sid, files)) = self.extras.zmodem_files.1.try_recv() {
            let _ = self.zmodem_send_files(sid, files);
        }
        let ids: Vec<SessionId> = self.terminals.iter().filter(|(_, t)| t.zmodem.active()).map(|(id, _)| *id).collect();
        for sid in ids {
            if let Some(t) = self.terminals.get_mut(&sid) {
                let out = t.zmodem.tick();
                let text = self.zmodem_outcome(sid, out);
                self.term_output(sid, &text);
            }
        }
    }

    /// Skriver text till terminalen (backendens emulator och webbvyn).
    pub fn term_output(&mut self, sid: SessionId, data: &[u8]) {
        if data.is_empty() {
            return;
        }
        if let Some(t) = self.terminals.get_mut(&sid) {
            t.term.feed(data);
            t.output(data);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run_remote_sender(state: &mut ZmodemState, dir: &Path, remote: &mut ZmodemSender, prefix: &[u8]) -> Vec<u8> {
        let mut terminal = Vec::new();
        let mut to_local: Vec<u8> = prefix.to_vec();
        for _ in 0..10_000 {
            while let Some(b) = remote.poll_transmit() {
                to_local.extend(b);
            }
            if to_local.is_empty() && remote.is_finished() {
                break;
            }
            let chunk: Vec<u8> = std::mem::take(&mut to_local);
            let out = state.process(&chunk, dir);
            terminal.extend(out.to_terminal);
            if !out.to_remote.is_empty() {
                remote.feed(&out.to_remote);
            }
        }
        terminal
    }

    /// Vår egen sändare som "fjärrsidans sz": filen tas emot, text före och efter går till
    /// terminalen, protokollet läcker inte ut och förloppet följer med.
    #[test]
    fn receive_through_terminal_pipeline() {
        let dir = std::env::temp_dir().join(format!("remotish-desktop-zm-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let data: Vec<u8> = (0..100_000u32).map(|i| (i.wrapping_mul(2654435761) >> 24) as u8).collect();
        let mut remote = ZmodemSender::new(vec![OutgoingFile::from_bytes("rapport.bin", data.clone())], SenderConfig::default());
        remote.start();
        let mut state = ZmodemState::default();
        let mut terminal = run_remote_sender(&mut state, &dir, &mut remote, b"user@host:~$ sz rapport.bin\r\n");
        terminal.extend(state.process(b"user@host:~$ ", &dir).to_terminal);
        assert!(!state.active());
        let text = String::from_utf8_lossy(&terminal);
        assert!(text.starts_with("user@host:~$ sz rapport.bin\r\n"), "{text:?}");
        assert!(text.ends_with("user@host:~$ "), "{text:?}");
        assert!(!text.contains("**\u{18}B"), "protokolldata ska inte synas i terminalen");
        assert_eq!(state.saved.len(), 1);
        assert_eq!(std::fs::read(&state.saved[0]).unwrap(), data);
        assert_eq!(state.progress.state, "idle");
        assert_eq!(state.progress.files_done, 1);
        assert_eq!(state.progress.file, "rapport.bin");
        assert_eq!(state.progress.saved.len(), 1);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// `rz` på fjärrsidan: data buffras tills filerna väljs; utan filer avbryts överföringen.
    #[test]
    fn send_waits_for_files_and_cancels_when_none_chosen() {
        let dir = std::env::temp_dir();
        let mut state = ZmodemState::default();
        // ZRINIT från fjärrsidans rz (hex-rubrik).
        let zrinit = b"rz waiting to receive.**\x18B0100000023be50\r\n\x11";
        let out = state.process(zrinit, &dir);
        assert!(out.pick_files, "filväljaren ska visas");
        assert!(state.active());
        assert_eq!(state.progress.state, "picking");
        assert_eq!(String::from_utf8_lossy(&out.to_terminal), "rz waiting to receive.");
        // Mer data medan användaren väljer buffras.
        assert!(state.process(zrinit, &dir).to_terminal.is_empty());
        let out = state.provide_files(&[]);
        assert!(out.messages.iter().any(|m| m.contains("inga filer")), "{:?}", out.messages);
        assert!(!out.to_remote.is_empty(), "avbrottet skickas till fjärrsidan");
    }
}
