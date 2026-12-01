//! Inbyggd TFTP-server (för nätverksutrustning): rotmapp, port,
//! skrivrätt, svar från samma port, start/stopp och logg.

use crate::controller::Controller;
use remotish_transfer::tftp::{TftpConfig, TftpEvent, TftpServer, TftpServerHandle};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use tauri::Emitter;

/// Inställningar som webbvyn redigerar.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct TftpSettings {
    pub root: String,
    pub port: u16,
    pub allow_write: bool,
    pub single_port: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TftpLogLine {
    pub time: String,
    pub text: String,
    /// `info`, `success`, `error`.
    pub tone: &'static str,
}

/// Panelens tillstånd i webbvyn.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TftpView {
    pub settings: TftpSettings,
    /// Adress när servern körs.
    pub running: Option<String>,
    pub log: Vec<TftpLogLine>,
    pub transfers: u64,
}

pub struct TftpPanel {
    pub settings: TftpSettings,
    handle: Option<TftpServerHandle>,
    events: Option<tokio::sync::mpsc::UnboundedReceiver<TftpEvent>>,
    pub log: Vec<TftpLogLine>,
    pub transfers: u64,
}

/// Loggrad för en serverhändelse.
pub fn describe(ev: &TftpEvent) -> (String, &'static str) {
    let dir = |w: bool| if w { "put" } else { "get" };
    match ev {
        TftpEvent::TransferStarted { peer, file, write } => (format!("{peer}: {} {file} startad", dir(*write)), "info"),
        TftpEvent::TransferCompleted { peer, file, write, bytes } => (format!("{peer}: {} {file} klar ({bytes} byte)", dir(*write)), "success"),
        TftpEvent::TransferFailed { peer, file, write, error } => (format!("{peer}: {} {file} misslyckades: {error}", dir(*write)), "error"),
        TftpEvent::RequestRejected { peer, file, reason } => (format!("{peer}: {file} nekad: {reason}"), "error"),
    }
}

impl TftpPanel {
    pub fn new(download_dir: &Path) -> Self {
        Self {
            settings: TftpSettings { root: download_dir.display().to_string(), port: 69, allow_write: true, single_port: false },
            handle: None,
            events: None,
            log: Vec::new(),
            transfers: 0,
        }
    }

    fn push(&mut self, text: String, tone: &'static str) {
        self.log.push(TftpLogLine { time: chrono::Local::now().format("%H:%M:%S").to_string(), text, tone });
        if self.log.len() > 500 {
            let n = self.log.len() - 500;
            self.log.drain(..n);
        }
    }

    pub fn view(&self) -> TftpView {
        TftpView { settings: self.settings.clone(), running: self.handle.as_ref().map(|h| h.local_addr().to_string()), log: self.log.clone(), transfers: self.transfers }
    }
}

impl Controller {
    pub fn tftp_view(&self) -> TftpView {
        self.extras.tftp.view()
    }

    fn emit_tftp(&self) {
        let _ = self.app.emit("tftp", self.tftp_view());
    }

    pub fn tftp_start(&mut self, settings: TftpSettings) -> Result<TftpView, String> {
        if self.extras.tftp.handle.is_some() {
            return Err("TFTP-servern körs redan".into());
        }
        let root = PathBuf::from(settings.root.trim());
        if !root.is_dir() {
            return Err(format!("Rotmappen finns inte: {}", root.display()));
        }
        let mut cfg = TftpConfig::new(root);
        cfg.bind = std::net::SocketAddr::from(([0, 0, 0, 0], settings.port));
        cfg.allow_write = settings.allow_write;
        cfg.single_port = settings.single_port;
        self.extras.tftp.settings = settings;
        let started = self.runtime.block_on(TftpServer::start(cfg));
        let panel = &mut self.extras.tftp;
        match started {
            Ok(mut h) => {
                panel.events = h.take_events();
                let addr = h.local_addr();
                panel.handle = Some(h);
                let msg = format!("Startad på {addr}, rot {}", panel.settings.root);
                panel.push(msg.clone(), "success");
                self.set_status(format!("TFTP-servern {msg}"));
            }
            Err(e) => {
                let msg = format!("Kunde inte starta TFTP-servern: {e}");
                panel.push(msg.clone(), "error");
                self.emit_tftp();
                return Err(msg);
            }
        }
        self.emit_tftp();
        Ok(self.tftp_view())
    }

    pub fn tftp_stop(&mut self) -> TftpView {
        if let Some(h) = self.extras.tftp.handle.take() {
            self.runtime.spawn(h.stop());
            self.extras.tftp.push("Stoppad".into(), "info");
            self.set_status("TFTP-servern stoppad");
        }
        self.extras.tftp.events = None;
        self.emit_tftp();
        self.tftp_view()
    }

    pub fn tftp_clear_log(&mut self) -> TftpView {
        self.extras.tftp.log.clear();
        self.emit_tftp();
        self.tftp_view()
    }

    /// Hämtar serverhändelser till loggen. Anropas varje pumpvarv.
    pub fn tftp_pump(&mut self) {
        let mut lines = Vec::new();
        if let Some(rx) = &mut self.extras.tftp.events {
            while let Ok(ev) = rx.try_recv() {
                if matches!(ev, TftpEvent::TransferCompleted { .. }) {
                    self.extras.tftp.transfers += 1;
                }
                lines.push(describe(&ev));
            }
        }
        if lines.is_empty() {
            return;
        }
        for (text, tone) in lines {
            self.extras.tftp.push(text, tone);
        }
        self.emit_tftp();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn events_are_described() {
        let peer: std::net::SocketAddr = "10.0.0.5:5000".parse().unwrap();
        let (t, tone) = describe(&TftpEvent::TransferCompleted { peer, file: "cfg.txt".into(), write: false, bytes: 10 });
        assert_eq!(t, "10.0.0.5:5000: get cfg.txt klar (10 byte)");
        assert_eq!(tone, "success");
        let (t, tone) = describe(&TftpEvent::RequestRejected { peer, file: "../x".into(), reason: "utanför roten".into() });
        assert!(t.contains("nekad"));
        assert_eq!(tone, "error");
    }

    #[test]
    fn log_is_bounded() {
        let mut p = TftpPanel::new(Path::new("C:\\"));
        for i in 0..600 {
            p.push(format!("rad {i}"), "info");
        }
        assert_eq!(p.log.len(), 500);
        assert_eq!(p.log[0].text, "rad 100");
        assert!(p.view().running.is_none());
    }
}
