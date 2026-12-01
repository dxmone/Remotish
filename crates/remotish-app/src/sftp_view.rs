//! SFTP-flik: fjärrfiler med upp-/nedladdning.

use remotish_session::ConnectParams;
use remotish_session::sftp::{RemoteEntry, SftpClient, join, parent};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};

enum SftpEvent {
    Connected(Arc<SftpClient>, String),
    Listed(String, Vec<RemoteEntry>),
    Done(String),
    Failed(String),
}

pub struct SftpTab {
    pub title: String,
    client: Option<Arc<SftpClient>>,
    pub path: String,
    path_edit: String,
    pub entries: Vec<RemoteEntry>,
    selected: Option<String>,
    pub status: String,
    pub busy: bool,
    rename_to: Option<String>,
    new_dir: Option<String>,
    tx: Sender<SftpEvent>,
    rx: Receiver<SftpEvent>,
    runtime: tokio::runtime::Handle,
}

fn human_size(n: u64) -> String {
    match n {
        n if n >= 1 << 30 => format!("{:.1} GB", n as f64 / (1u64 << 30) as f64),
        n if n >= 1 << 20 => format!("{:.1} MB", n as f64 / (1u64 << 20) as f64),
        n if n >= 1 << 10 => format!("{:.1} kB", n as f64 / 1024.0),
        n => format!("{n} B"),
    }
}

impl SftpTab {
    pub fn open(runtime: tokio::runtime::Handle, title: String, params: ConnectParams) -> Self {
        let (tx, rx) = channel();
        let t = tx.clone();
        runtime.spawn(async move {
            let ev = match SftpClient::connect(&params).await {
                Ok(c) => match c.home().await {
                    Ok(home) => SftpEvent::Connected(Arc::new(c), home),
                    Err(e) => SftpEvent::Failed(e),
                },
                Err(e) => SftpEvent::Failed(e),
            };
            let _ = t.send(ev);
        });
        Self {
            title,
            client: None,
            path: String::new(),
            path_edit: String::new(),
            entries: Vec::new(),
            selected: None,
            status: "Ansluter…".into(),
            busy: true,
            rename_to: None,
            new_dir: None,
            tx,
            rx,
            runtime,
        }
    }

    pub fn is_connected(&self) -> bool {
        self.client.is_some()
    }

    /// Startar en operation i bakgrunden. `then_list` läser om mappen efteråt.
    fn run<F, Fut>(&mut self, label: &str, f: F)
    where
        F: FnOnce(Arc<SftpClient>) -> Fut + Send + 'static,
        Fut: std::future::Future<Output = Result<String, String>> + Send,
    {
        let Some(client) = self.client.clone() else { return };
        self.busy = true;
        self.status = label.to_string();
        let tx = self.tx.clone();
        let dir = self.path.clone();
        self.runtime.spawn(async move {
            let res = f(client.clone()).await;
            let _ = tx.send(match res {
                Ok(msg) => SftpEvent::Done(msg),
                Err(e) => SftpEvent::Failed(e),
            });
            if let Ok(list) = client.list(&dir).await {
                let _ = tx.send(SftpEvent::Listed(dir, list));
            }
        });
    }

    pub fn navigate(&mut self, path: String) {
        let Some(client) = self.client.clone() else { return };
        self.busy = true;
        self.status = format!("Läser {path}…");
        let tx = self.tx.clone();
        self.runtime.spawn(async move {
            let _ = tx.send(match client.list(&path).await {
                Ok(list) => SftpEvent::Listed(path, list),
                Err(e) => SftpEvent::Failed(e),
            });
        });
    }

    pub fn upload(&mut self, local: PathBuf) {
        let remote = join(&self.path, &local.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default());
        self.run(&format!("Laddar upp {}…", local.display()), move |c| async move {
            let n = c.upload(&local, &remote).await?;
            Ok(format!("Laddade upp {remote} ({})", human_size(n)))
        });
    }

    pub fn download(&mut self, name: &str, local: PathBuf) {
        let remote = join(&self.path, name);
        self.run(&format!("Laddar ned {remote}…"), move |c| async move {
            let n = c.download(&remote, &local).await?;
            Ok(format!("Laddade ned till {} ({})", local.display(), human_size(n)))
        });
    }

    /// Hämtar resultat. Returnerar true om något ändrats.
    pub fn poll(&mut self) -> bool {
        let mut any = false;
        while let Ok(ev) = self.rx.try_recv() {
            any = true;
            match ev {
                SftpEvent::Connected(c, home) => {
                    self.client = Some(c);
                    self.status = "Ansluten".into();
                    self.navigate(home);
                }
                SftpEvent::Listed(path, entries) => {
                    self.busy = false;
                    self.path_edit = path.clone();
                    self.path = path;
                    self.entries = entries;
                    if !self.status.starts_with("Laddade") && !self.status.starts_with("Klart") {
                        self.status = format!("{} objekt", self.entries.len());
                    }
                }
                SftpEvent::Done(msg) => {
                    self.busy = false;
                    self.status = msg;
                }
                SftpEvent::Failed(e) => {
                    self.busy = false;
                    self.status = format!("Fel: {e}");
                }
            }
        }
        any
    }

    pub fn ui(&mut self, ui: &mut egui::Ui) {
        if self.client.is_none() {
            ui.horizontal(|ui| {
                if self.busy {
                    ui.spinner();
                }
                ui.label(&self.status);
            });
            return;
        }
        ui.horizontal(|ui| {
            if ui.button("⬆ Upp").clicked() {
                let p = parent(&self.path);
                self.navigate(p);
            }
            if ui.button("⟳").on_hover_text("Uppdatera").clicked() {
                let p = self.path.clone();
                self.navigate(p);
            }
            let r = ui.add(egui::TextEdit::singleline(&mut self.path_edit).desired_width(ui.available_width() - 360.0));
            if r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                let p = self.path_edit.clone();
                self.navigate(p);
            }
            if ui.button("Ladda upp…").clicked()
                && let Some(files) = rfd::FileDialog::new().pick_files()
            {
                for f in files {
                    self.upload(f);
                }
            }
            let sel_file = self.selected.clone().filter(|s| self.entries.iter().any(|e| &e.name == s && !e.is_dir));
            if ui.add_enabled(sel_file.is_some(), egui::Button::new("Ladda ned…")).clicked()
                && let Some(name) = sel_file
                && let Some(dest) = rfd::FileDialog::new().set_file_name(&name).save_file()
            {
                self.download(&name, dest);
            }
            if ui.button("Ny mapp").clicked() {
                self.new_dir = Some("ny mapp".into());
            }
            let has_sel = self.selected.is_some();
            if ui.add_enabled(has_sel, egui::Button::new("Byt namn")).clicked() {
                self.rename_to = self.selected.clone();
            }
            if ui.add_enabled(has_sel, egui::Button::new("Ta bort")).clicked()
                && let Some(name) = self.selected.clone()
            {
                let is_dir = self.entries.iter().any(|e| e.name == name && e.is_dir);
                let p = join(&self.path, &name);
                self.run(&format!("Tar bort {p}…"), move |c| async move { c.remove(&p, is_dir).await.map(|_| "Klart: borttaget".to_string()) });
                self.selected = None;
            }
        });
        if let Some(name) = &mut self.new_dir {
            let mut go = false;
            let mut cancel = false;
            ui.horizontal(|ui| {
                ui.label("Ny mapp:");
                let r = ui.text_edit_singleline(name);
                go = ui.button("Skapa").clicked() || (r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)));
                cancel = ui.button("Avbryt").clicked();
            });
            if go {
                let p = join(&self.path, name);
                self.new_dir = None;
                self.run("Skapar mapp…", move |c| async move { c.mkdir(&p).await.map(|_| "Klart: mapp skapad".to_string()) });
            } else if cancel {
                self.new_dir = None;
            }
        }
        if let Some(to) = &mut self.rename_to {
            let mut go = false;
            let mut cancel = false;
            ui.horizontal(|ui| {
                ui.label("Nytt namn:");
                let r = ui.text_edit_singleline(to);
                go = ui.button("OK").clicked() || (r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)));
                cancel = ui.button("Avbryt").clicked();
            });
            if go && let Some(from) = self.selected.clone() {
                let (a, b) = (join(&self.path, &from), join(&self.path, to));
                self.rename_to = None;
                self.selected = None;
                self.run("Byter namn…", move |c| async move { c.rename(&a, &b).await.map(|_| "Klart: namn bytt".to_string()) });
            } else if cancel {
                self.rename_to = None;
            }
        }
        ui.separator();
        let mut open_dir = None;
        egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            egui::Grid::new(("sftp", &self.title)).striped(true).num_columns(3).show(ui, |ui| {
                ui.strong("Namn");
                ui.strong("Storlek");
                ui.strong("Ändrad");
                ui.end_row();
                for e in &self.entries {
                    let label = if e.is_dir { format!("📁 {}", e.name) } else { format!("📄 {}", e.name) };
                    let r = ui.selectable_label(self.selected.as_deref() == Some(e.name.as_str()), label);
                    if r.clicked() {
                        self.selected = Some(e.name.clone());
                    }
                    if r.double_clicked() && e.is_dir {
                        open_dir = Some(join(&self.path, &e.name));
                    }
                    ui.label(if e.is_dir { String::new() } else { human_size(e.size) });
                    ui.label(
                        e.modified
                            .and_then(|t| chrono::DateTime::from_timestamp(i64::from(t), 0))
                            .map(|d| d.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M").to_string())
                            .unwrap_or_default(),
                    );
                    ui.end_row();
                }
            });
        });
        if let Some(d) = open_dir {
            self.selected = None;
            self.navigate(d);
        }
        ui.horizontal(|ui| {
            if self.busy {
                ui.spinner();
            }
            ui.small(&self.status);
        });
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn sizes() {
        assert_eq!(super::human_size(512), "512 B");
        assert_eq!(super::human_size(2048), "2.0 kB");
        assert_eq!(super::human_size(5 << 20), "5.0 MB");
    }
}
