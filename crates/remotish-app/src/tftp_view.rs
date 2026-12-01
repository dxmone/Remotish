//! Inbyggd TFTP-server för nätverksutrustning: rotmapp, port,
//! skrivrätt, start/stopp och logg.

use remotish_transfer::tftp::{TftpConfig, TftpEvent, TftpServer, TftpServerHandle};
use std::path::PathBuf;

pub struct TftpWindow {
    pub open: bool,
    pub root: String,
    pub port: u16,
    pub allow_write: bool,
    pub single_port: bool,
    handle: Option<TftpServerHandle>,
    events: Option<tokio::sync::mpsc::UnboundedReceiver<TftpEvent>>,
    pub log: Vec<String>,
}

impl Default for TftpWindow {
    fn default() -> Self {
        Self {
            open: false,
            root: crate::zmodem_view::default_download_dir().display().to_string(),
            port: 69,
            allow_write: true,
            single_port: false,
            handle: None,
            events: None,
            log: Vec::new(),
        }
    }
}

impl TftpWindow {
    pub fn running(&self) -> Option<std::net::SocketAddr> {
        self.handle.as_ref().map(|h| h.local_addr())
    }

    /// Startar servern på `runtime` (bindningen sker direkt, överföringarna i bakgrunden).
    pub fn start(&mut self, runtime: &tokio::runtime::Handle) -> Result<std::net::SocketAddr, String> {
        let mut cfg = TftpConfig::new(PathBuf::from(&self.root));
        cfg.bind = std::net::SocketAddr::from(([0, 0, 0, 0], self.port));
        cfg.allow_write = self.allow_write;
        cfg.single_port = self.single_port;
        let mut h = runtime.block_on(TftpServer::start(cfg)).map_err(|e| format!("Kunde inte starta TFTP-servern: {e}"))?;
        self.events = h.take_events();
        let addr = h.local_addr();
        self.handle = Some(h);
        self.log.push(format!("Startad på {addr}, rot {}", self.root));
        Ok(addr)
    }

    pub fn stop(&mut self, runtime: &tokio::runtime::Handle) {
        if let Some(h) = self.handle.take() {
            runtime.spawn(h.stop());
            self.log.push("Stoppad".into());
        }
        self.events = None;
    }

    /// Hämtar händelser till loggen.
    pub fn poll(&mut self) -> bool {
        let mut any = false;
        if let Some(rx) = &mut self.events {
            while let Ok(ev) = rx.try_recv() {
                any = true;
                self.log.push(format!("{ev:?}"));
            }
        }
        if self.log.len() > 500 {
            let n = self.log.len() - 500;
            self.log.drain(..n);
        }
        any
    }

    pub fn show(&mut self, ctx: &egui::Context, runtime: &tokio::runtime::Handle) {
        if !self.open {
            return;
        }
        let mut open = true;
        egui::Window::new("TFTP-server").open(&mut open).default_width(480.0).show(ctx, |ui| {
            let running = self.running();
            ui.add_enabled_ui(running.is_none(), |ui| {
                egui::Grid::new("tftp").num_columns(2).show(ui, |ui| {
                    ui.label("Rotmapp");
                    ui.horizontal(|ui| {
                        ui.text_edit_singleline(&mut self.root);
                        if ui.button("…").clicked()
                            && let Some(d) = rfd::FileDialog::new().pick_folder()
                        {
                            self.root = d.display().to_string();
                        }
                    });
                    ui.end_row();
                    ui.label("Port");
                    ui.add(egui::DragValue::new(&mut self.port).range(1..=65535));
                    ui.end_row();
                    ui.label("");
                    ui.checkbox(&mut self.allow_write, "Tillåt uppladdning (put)");
                    ui.end_row();
                    ui.label("");
                    ui.checkbox(&mut self.single_port, "Svara från samma port (NAT/brandvägg)");
                    ui.end_row();
                });
            });
            ui.horizontal(|ui| match running {
                None => {
                    if ui.button("Starta").clicked()
                        && let Err(e) = self.start(runtime)
                    {
                        self.log.push(e);
                    }
                }
                Some(addr) => {
                    ui.label(format!("Körs på {addr}"));
                    if ui.button("Stoppa").clicked() {
                        self.stop(runtime);
                    }
                }
            });
            ui.separator();
            egui::ScrollArea::vertical().max_height(200.0).stick_to_bottom(true).show(ui, |ui| {
                for l in &self.log {
                    ui.small(l);
                }
            });
        });
        self.open = open;
    }
}
