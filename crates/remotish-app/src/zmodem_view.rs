//! ZMODEM i terminalsessioner: när fjärrsidan kör `sz` tas filerna emot
//! automatiskt till nedladdningsmappen; när den kör `rz` får användaren välja filer att skicka.

use remotish_transfer::zmodem::{
    DirectorySink, Direction, OutgoingFile, ReceiverConfig, SenderConfig, ZmodemDetector, ZmodemEvent, ZmodemReceiver, ZmodemSender,
};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

enum Transfer {
    Recv(Box<ZmodemReceiver<DirectorySink>>),
    Send(Box<ZmodemSender>),
}

#[derive(Default)]
pub struct ZmodemState {
    detector: ZmodemDetector,
    transfer: Option<Transfer>,
    last_activity: Option<Instant>,
    /// Filer som tagits emot (hela sessionens livstid).
    pub saved: Vec<PathBuf>,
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
        self.transfer.is_some()
    }

    /// Behandlar ett block från fjärrsidan. `pick_files` anropas när fjärrsidan väntar på filer (`rz`).
    pub fn process(&mut self, chunk: &[u8], download_dir: &Path, pick_files: impl FnOnce() -> Option<Vec<PathBuf>>) -> Outcome {
        let mut out = Outcome::default();
        if self.transfer.is_none() {
            let Some(det) = self.detector.scan(chunk) else {
                out.to_terminal.extend_from_slice(chunk);
                return out;
            };
            out.to_terminal.extend_from_slice(&chunk[..det.offset]);
            let transfer = match det.direction {
                Direction::Receive => {
                    let _ = std::fs::create_dir_all(download_dir);
                    let mut r = ZmodemReceiver::new(DirectorySink::new(download_dir, false), ReceiverConfig::default());
                    r.start();
                    out.messages.push(format!("ZMODEM: tar emot till {}", download_dir.display()));
                    Transfer::Recv(Box::new(r))
                }
                Direction::Send => {
                    let files: Vec<OutgoingFile> = pick_files().unwrap_or_default().iter().filter_map(|p| OutgoingFile::from_path(p).ok()).collect();
                    let none_chosen = files.is_empty();
                    let mut s = ZmodemSender::new(files, SenderConfig::default());
                    s.start();
                    if none_chosen {
                        // Inga filer valda: avbryt så att fjärrsidans rz slutar vänta.
                        s.cancel();
                        out.messages.push("ZMODEM: inga filer valda, avbryter".into());
                    }
                    Transfer::Send(Box::new(s))
                }
            };
            self.transfer = Some(transfer);
            self.last_activity = Some(Instant::now());
            let mut input = det.replay;
            input.extend_from_slice(&chunk[det.offset..]);
            self.drive(&input, &mut out);
        } else {
            self.drive(chunk, &mut out);
        }
        out
    }

    fn drive(&mut self, mut input: &[u8], out: &mut Outcome) {
        self.last_activity = Some(Instant::now());
        loop {
            let (consumed, finished) = match self.transfer.as_mut() {
                Some(Transfer::Recv(r)) => {
                    let n = r.feed(input);
                    Self::drain(r.as_mut(), out);
                    (n, r.is_finished())
                }
                Some(Transfer::Send(s)) => {
                    let n = s.feed(input);
                    Self::drain_sender(s.as_mut(), out);
                    (n, s.is_finished())
                }
                None => (0, true),
            };
            input = &input[consumed.min(input.len())..];
            if finished {
                if let Some(Transfer::Recv(r)) = self.transfer.take() {
                    self.saved.extend(r.sink().saved_paths().iter().cloned());
                }
                self.transfer = None;
                self.detector = ZmodemDetector::new();
                out.to_terminal.extend_from_slice(input);
                return;
            }
            if input.is_empty() || consumed == 0 {
                return;
            }
        }
    }

    fn drain(r: &mut ZmodemReceiver<DirectorySink>, out: &mut Outcome) {
        while let Some(b) = r.poll_transmit() {
            out.to_remote.extend(b);
        }
        while let Some(ev) = r.poll_event() {
            out.messages.extend(describe(&ev));
        }
    }

    fn drain_sender(s: &mut ZmodemSender, out: &mut Outcome) {
        while let Some(b) = s.poll_transmit() {
            out.to_remote.extend(b);
        }
        while let Some(ev) = s.poll_event() {
            out.messages.extend(describe(&ev));
        }
    }

    /// Anropas regelbundet: tidsgräns om fjärrsidan tystnat mitt i en överföring.
    pub fn tick(&mut self) -> Outcome {
        let mut out = Outcome::default();
        if self.transfer.is_some() && self.last_activity.is_some_and(|t| t.elapsed() > Duration::from_secs(10)) {
            self.last_activity = Some(Instant::now());
            match self.transfer.as_mut() {
                Some(Transfer::Recv(r)) => {
                    r.on_timeout();
                    Self::drain(r.as_mut(), &mut out);
                }
                Some(Transfer::Send(s)) => {
                    s.on_timeout();
                    Self::drain_sender(s.as_mut(), &mut out);
                }
                None => {}
            }
        }
        out
    }

    pub fn cancel(&mut self) -> Vec<u8> {
        let mut out = Outcome::default();
        match self.transfer.as_mut() {
            Some(Transfer::Recv(r)) => {
                r.cancel();
                Self::drain(r.as_mut(), &mut out);
            }
            Some(Transfer::Send(s)) => {
                s.cancel();
                Self::drain_sender(s.as_mut(), &mut out);
            }
            None => {}
        }
        self.transfer = None;
        out.to_remote
    }
}

/// Standardmapp för mottagna filer: `%USERPROFILE%\Downloads`.
pub fn default_download_dir() -> PathBuf {
    std::env::var_os("USERPROFILE").map(|p| PathBuf::from(p).join("Downloads")).unwrap_or_else(std::env::temp_dir)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Kör vår egen sändare som "fjärrsidans sz" mot terminalflödet och kontrollerar att filen
    /// tas emot, att text före och efter går till terminalen och att protokollet inte läcker ut.
    #[test]
    fn receive_through_terminal_pipeline() {
        let dir = std::env::temp_dir().join(format!("remotish-zm-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let data: Vec<u8> = (0..100_000u32).map(|i| (i.wrapping_mul(2654435761) >> 24) as u8).collect();
        let mut remote = ZmodemSender::new(vec![OutgoingFile::from_bytes("rapport.bin", data.clone())], SenderConfig::default());
        remote.start();

        let mut state = ZmodemState::default();
        let mut terminal = Vec::new();
        // Prompt och kommandoeko före överföringen.
        let mut to_local: Vec<u8> = b"user@host:~$ sz rapport.bin\r\n".to_vec();
        for _ in 0..10_000 {
            while let Some(b) = remote.poll_transmit() {
                to_local.extend(b);
            }
            if to_local.is_empty() && remote.is_finished() {
                break;
            }
            let chunk: Vec<u8> = std::mem::take(&mut to_local);
            let out = state.process(&chunk, &dir, || None);
            terminal.extend(out.to_terminal);
            if !out.to_remote.is_empty() {
                remote.feed(&out.to_remote);
            }
        }
        // Prompt efter överföringen går till terminalen igen.
        terminal.extend(state.process(b"user@host:~$ ", &dir, || None).to_terminal);
        assert!(!state.active());
        let text = String::from_utf8_lossy(&terminal);
        assert!(text.starts_with("user@host:~$ sz rapport.bin\r\n"), "{text:?}");
        assert!(text.ends_with("user@host:~$ "), "{text:?}");
        assert!(!text.contains("**\u{18}B"), "protokolldata ska inte synas i terminalen");
        assert_eq!(state.saved.len(), 1);
        assert_eq!(std::fs::read(&state.saved[0]).unwrap(), data);
        let _ = std::fs::remove_dir_all(dir);
    }
}
