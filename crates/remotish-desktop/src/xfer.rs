//! XMODEM, XMODEM-1K, YMODEM och Kermit i terminalsessioner (Överföring → Skicka/Ta emot
//! Xmodem/Ymodem/Kermit och `crt.FileTransfer`). Protokollmaskinerna finns i `remotish-transfer`;
//! här matas de med sessionens data (all data går till överföringen medan den pågår) och deras
//! svar skickas till sessionen.

use crate::commands::Shared;
use crate::controller::Controller;
use remotish_pyscript::ExtValue;
use remotish_session::manager::{SendTarget, SessionId};
use remotish_transfer::kermit::{KermitConfig, KermitReceiver, KermitSender};
use remotish_transfer::xymodem::{Protocol, ReceiverConfig, SenderConfig, XymodemReceiver, XymodemSender};
use remotish_transfer::{DirectorySink, OutgoingFile, TransferEvent};
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::sync::mpsc::Sender;
use std::time::{Duration, Instant};
use tauri::State;

type R<T> = Result<T, String>;

pub enum Engine {
    XSend(XymodemSender),
    XRecv(XymodemReceiver<DirectorySink>),
    KSend(KermitSender),
    KRecv(KermitReceiver<DirectorySink>),
}

macro_rules! each {
    ($e:expr, $x:ident => $body:expr) => {
        match $e {
            Engine::XSend($x) => $body,
            Engine::XRecv($x) => $body,
            Engine::KSend($x) => $body,
            Engine::KRecv($x) => $body,
        }
    };
}

/// En pågående överföring i en session.
pub struct Transfer {
    pub engine: Engine,
    pub label: String,
    last_activity: Instant,
    pub files_done: u32,
    pub message: String,
    pub error: Option<String>,
    /// Ett skript (`crt.FileTransfer`) som väntar på resultatet.
    pub reply: Option<Sender<Result<ExtValue, String>>>,
}

#[derive(Debug, Clone, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct XferState {
    pub active: bool,
    pub label: String,
    pub message: String,
    pub files_done: u32,
    /// Senaste avslutade överföringens resultat.
    pub last: Option<String>,
    pub saved: Vec<String>,
}

/// Senaste resultat per session (för gränssnittet och testerna).
#[derive(Default)]
pub struct XferLog {
    pub last: std::collections::HashMap<SessionId, (String, Vec<String>)>,
}

fn timeout_for(engine: &Engine) -> Duration {
    match engine {
        Engine::KSend(k) => k.peer_timeout().max(Duration::from_secs(3)),
        Engine::KRecv(k) => k.peer_timeout().max(Duration::from_secs(3)),
        _ => Duration::from_secs(5),
    }
}

fn protocol(name: &str) -> R<Option<Protocol>> {
    Ok(match name.to_ascii_lowercase().as_str() {
        "xmodem" => Some(Protocol::Xmodem),
        "xmodem1k" | "xmodem-1k" => Some(Protocol::Xmodem1k),
        "ymodem" => Some(Protocol::Ymodem),
        "kermit" => None,
        other => return Err(format!("Okänt protokoll: {other} (xmodem, xmodem1k, ymodem, kermit)")),
    })
}

impl Controller {
    /// Startar en sändning (`paths`) eller mottagning (`target`: fil för XMODEM, annars katalog;
    /// standard är nedladdningsmappen).
    pub fn xfer_start(&mut self, sid: SessionId, proto: &str, send: bool, paths: Vec<PathBuf>, target: Option<PathBuf>, reply: Option<Sender<Result<ExtValue, String>>>) -> R<()> {
        let t = self.terminals.get(&sid).ok_or("Sessionen finns inte")?;
        if t.closed {
            return Err("Sessionen är inte ansluten".into());
        }
        if t.ext.xfer.is_some() {
            return Err("En överföring pågår redan i sessionen".into());
        }
        let p = protocol(proto)?;
        let label = format!("{} {}", if send { "Skickar med" } else { "Tar emot med" }, p.map(|p| format!("{p:?}").to_uppercase()).unwrap_or_else(|| "KERMIT".into()));
        let mut engine = if send {
            let files: Vec<OutgoingFile> = paths.iter().map(|p| OutgoingFile::from_path(p).map_err(|e| format!("{}: {e}", p.display()))).collect::<R<_>>()?;
            if files.is_empty() {
                return Err("Välj minst en fil att skicka".into());
            }
            match p {
                Some(p) => Engine::XSend(XymodemSender::new(files, SenderConfig::new(p))),
                None => Engine::KSend(KermitSender::new(files, KermitConfig::default())),
            }
        } else {
            let downloads = crate::prefs::download_dir();
            match p {
                Some(Protocol::Ymodem) | None => {
                    let dir = target.unwrap_or(downloads);
                    let _ = std::fs::create_dir_all(&dir);
                    let sink = DirectorySink::new(dir, false);
                    match p {
                        Some(_) => Engine::XRecv(XymodemReceiver::new(sink, ReceiverConfig::ymodem())),
                        None => Engine::KRecv(KermitReceiver::new(sink, KermitConfig::default())),
                    }
                }
                Some(p) => {
                    let file = target.ok_or("XMODEM saknar filnamn i protokollet – ange filen att spara")?;
                    let file = if file.is_absolute() { file } else { downloads.join(file) };
                    let dir = file.parent().map(Path::to_path_buf).unwrap_or(downloads);
                    let _ = std::fs::create_dir_all(&dir);
                    let name = file.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "xmodem.bin".into());
                    let cfg = ReceiverConfig { protocol: p, file_name: name, ..ReceiverConfig::xmodem("xmodem.bin") };
                    Engine::XRecv(XymodemReceiver::new(DirectorySink::new(dir, true), cfg))
                }
            }
        };
        each!(&mut engine, e => e.start());
        let mut x = Transfer { engine, label: label.clone(), last_activity: Instant::now(), files_done: 0, message: label.clone(), error: None, reply };
        self.xfer_flush(sid, &mut x);
        if let Some(t) = self.terminals.get_mut(&sid) {
            t.ext.xfer = Some(x);
        }
        self.set_status(format!("{label}…"));
        Ok(())
    }

    /// Skickar maskinens utdata och tar hand om dess händelser.
    fn xfer_flush(&mut self, sid: SessionId, x: &mut Transfer) {
        while let Some(out) = each!(&mut x.engine, e => e.poll_transmit()) {
            self.sessions.send(&SendTarget::One(sid), &out);
        }
        while let Some(ev) = each!(&mut x.engine, e => e.poll_event()) {
            match ev {
                TransferEvent::FileStarted { name, .. } => x.message = format!("{}: {name}", x.label),
                TransferEvent::Progress { name, bytes, total } => {
                    x.message = match total {
                        Some(t) if t > 0 => format!("{}: {name} {} %", x.label, bytes * 100 / t),
                        _ => format!("{}: {name} {bytes} byte", x.label),
                    }
                }
                TransferEvent::FileCompleted { name, bytes } => {
                    x.files_done += 1;
                    x.message = format!("{name} klar ({bytes} byte)");
                }
                TransferEvent::FileSkipped { name } => x.message = format!("{name} hoppades över"),
                TransferEvent::Finished => {}
                TransferEvent::Cancelled { by_remote } => x.error = Some(if by_remote { "Motparten avbröt överföringen".into() } else { "Överföringen avbröts".into() }),
                TransferEvent::Error(e) => x.error = Some(e),
            }
        }
    }

    /// Data från sessionen medan en överföring pågår. Returnerar `true` om den togs om hand.
    pub fn xfer_filter(&mut self, sid: SessionId, d: &[u8]) -> bool {
        let Some(mut x) = self.terminals.get_mut(&sid).and_then(|t| t.ext.xfer.take()) else { return false };
        x.last_activity = Instant::now();
        each!(&mut x.engine, e => { e.feed(d); });
        self.xfer_flush(sid, &mut x);
        self.xfer_park(sid, x);
        true
    }

    /// Lägger tillbaka överföringen, eller avslutar den när maskinen är klar.
    fn xfer_park(&mut self, sid: SessionId, x: Transfer) {
        let done = each!(&x.engine, e => e.is_finished()) || x.error.is_some();
        if done {
            let r = match &x.error {
                Some(e) => Err(e.clone()),
                None => Ok(()),
            };
            self.xfer_finished(sid, x, r);
        } else if let Some(t) = self.terminals.get_mut(&sid) {
            t.ext.xfer = Some(x);
        }
    }

    /// Tidsgränser för pågående överföringar (anropas av pumpen).
    pub fn xfer_tick(&mut self) {
        let due: Vec<SessionId> = self.terminals.iter().filter(|(_, t)| t.ext.xfer.as_ref().is_some_and(|x| x.last_activity.elapsed() >= timeout_for(&x.engine))).map(|(s, _)| *s).collect();
        for sid in due {
            let Some(mut x) = self.terminals.get_mut(&sid).and_then(|t| t.ext.xfer.take()) else { continue };
            x.last_activity = Instant::now();
            each!(&mut x.engine, e => e.on_timeout());
            self.xfer_flush(sid, &mut x);
            self.xfer_park(sid, x);
        }
    }

    pub fn xfer_finished(&mut self, sid: SessionId, x: Transfer, result: Result<(), String>) {
        let saved: Vec<String> = match x.engine {
            Engine::XRecv(r) => r.into_sink().saved_paths().iter().map(|p| p.display().to_string()).collect(),
            Engine::KRecv(r) => r.into_sink().saved_paths().iter().map(|p| p.display().to_string()).collect(),
            _ => Vec::new(),
        };
        let msg = match &result {
            Ok(()) => format!("{} klar: {} fil(er)", x.label, x.files_done),
            Err(e) => format!("{} misslyckades: {e}", x.label),
        };
        self.extras.xfer_log.last.insert(sid, (msg.clone(), saved));
        if let Some(reply) = x.reply {
            let _ = reply.send(result.map(|()| ExtValue::None));
        }
        self.set_status(msg);
        self.emit_term_info(sid);
    }

    pub fn xfer_cancel(&mut self, sid: SessionId) -> R<()> {
        let mut x = self.terminals.get_mut(&sid).and_then(|t| t.ext.xfer.take()).ok_or("Ingen överföring pågår")?;
        each!(&mut x.engine, e => e.cancel());
        self.xfer_flush(sid, &mut x);
        self.xfer_finished(sid, x, Err("Överföringen avbröts".into()));
        Ok(())
    }

    pub fn xfer_state(&self, sid: SessionId) -> XferState {
        let t = self.terminals.get(&sid);
        let x = t.and_then(|t| t.ext.xfer.as_ref());
        let (last, saved) = self.extras.xfer_log.last.get(&sid).cloned().map(|(m, s)| (Some(m), s)).unwrap_or_default();
        XferState { active: x.is_some(), label: x.map(|x| x.label.clone()).unwrap_or_default(), message: x.map(|x| x.message.clone()).unwrap_or_default(), files_done: x.map(|x| x.files_done).unwrap_or(0), last, saved }
    }
}

/// Startar en överföring från gränssnittet: `protocol` = xmodem, xmodem1k, ymodem eller kermit.
#[tauri::command]
pub fn xfer_send(state: State<Shared>, id: SessionId, protocol: String, paths: Vec<String>) -> R<()> {
    state.lock().xfer_start(id, &protocol, true, paths.into_iter().map(PathBuf::from).collect(), None, None)
}

#[tauri::command]
pub fn xfer_receive(state: State<Shared>, id: SessionId, protocol: String, target: Option<String>) -> R<()> {
    state.lock().xfer_start(id, &protocol, false, Vec::new(), target.filter(|t| !t.trim().is_empty()).map(PathBuf::from), None)
}

#[tauri::command]
pub fn xfer_state(state: State<Shared>, id: SessionId) -> XferState {
    state.lock().xfer_state(id)
}

#[tauri::command]
pub fn xfer_cancel(state: State<Shared>, id: SessionId) -> R<()> {
    state.lock().xfer_cancel(id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn protocol_names() {
        assert_eq!(protocol("XMODEM").unwrap(), Some(Protocol::Xmodem));
        assert_eq!(protocol("xmodem-1k").unwrap(), Some(Protocol::Xmodem1k));
        assert_eq!(protocol("Ymodem").unwrap(), Some(Protocol::Ymodem));
        assert_eq!(protocol("kermit").unwrap(), None);
        assert!(protocol("zmodem").is_err());
    }
}
