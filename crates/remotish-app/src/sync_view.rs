//! Dialoger för synkmappar: Active Directory (LDAP) → anslutningsmapp och KeePass → inloggningsmapp.

use remotish_sync::ad::{AdComputer, AdSource};
use remotish_sync::keepass::VaultEntry;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender, channel};

pub enum SyncResult {
    Ad(Result<Vec<AdComputer>, String>),
    KeePass(Result<Vec<VaultEntry>, String>),
}

#[derive(Default)]
pub struct AdDialog {
    pub open: bool,
    pub url: String,
    pub user: String,
    pub password: String,
    pub base_dn: String,
    pub include_disabled: bool,
    pub ou_subfolders: bool,
    pub folder_name: String,
}

#[derive(Default)]
pub struct KeePassDialog {
    pub open: bool,
    pub path: String,
    pub password: String,
    pub keyfile: String,
    pub folder_name: String,
}

pub struct SyncDialogs {
    pub ad: AdDialog,
    pub keepass: KeePassDialog,
    pub busy: bool,
    tx: Sender<SyncResult>,
    pub rx: Receiver<SyncResult>,
}

impl Default for SyncDialogs {
    fn default() -> Self {
        let (tx, rx) = channel();
        Self {
            ad: AdDialog { url: "ldap://".into(), folder_name: "Active Directory".into(), ou_subfolders: true, ..Default::default() },
            keepass: KeePassDialog { folder_name: "KeePass".into(), ..Default::default() },
            busy: false,
            tx,
            rx,
        }
    }
}

impl SyncDialogs {
    pub fn show(&mut self, ctx: &egui::Context) {
        if self.ad.open {
            let mut open = true;
            let mut go = false;
            egui::Window::new("Synka från Active Directory").open(&mut open).collapsible(false).show(ctx, |ui| {
                egui::Grid::new("ad").num_columns(2).show(ui, |ui| {
                    let d = &mut self.ad;
                    ui.label("Server");
                    ui.add(egui::TextEdit::singleline(&mut d.url).hint_text("ldaps://dc01.domän.se"));
                    ui.end_row();
                    ui.label("Användare");
                    ui.add(egui::TextEdit::singleline(&mut d.user).hint_text("användare@domän.se"));
                    ui.end_row();
                    ui.label("Lösenord");
                    ui.add(egui::TextEdit::singleline(&mut d.password).password(true));
                    ui.end_row();
                    ui.label("Bas-DN");
                    ui.add(egui::TextEdit::singleline(&mut d.base_dn).hint_text("OU=Servrar,DC=domän,DC=se"));
                    ui.end_row();
                    ui.label("Mapp");
                    ui.text_edit_singleline(&mut d.folder_name);
                    ui.end_row();
                    ui.label("");
                    ui.checkbox(&mut d.ou_subfolders, "OU som undermappar");
                    ui.end_row();
                    ui.label("");
                    ui.checkbox(&mut d.include_disabled, "Ta med inaktiverade datorer");
                    ui.end_row();
                });
                go = ui.add_enabled(!self.busy, egui::Button::new("Synka")).clicked();
            });
            self.ad.open = open;
            if go {
                self.start_ad();
            }
        }
        if self.keepass.open {
            let mut open = true;
            let mut go = false;
            egui::Window::new("Synka från KeePass").open(&mut open).collapsible(false).show(ctx, |ui| {
                egui::Grid::new("kp").num_columns(2).show(ui, |ui| {
                    let d = &mut self.keepass;
                    ui.label("Databas");
                    ui.horizontal(|ui| {
                        ui.text_edit_singleline(&mut d.path);
                        if ui.button("…").clicked()
                            && let Some(p) = rfd::FileDialog::new().add_filter("KeePass", &["kdbx"]).pick_file()
                        {
                            d.path = p.display().to_string();
                        }
                    });
                    ui.end_row();
                    ui.label("Huvudlösenord");
                    ui.add(egui::TextEdit::singleline(&mut d.password).password(true));
                    ui.end_row();
                    ui.label("Nyckelfil");
                    ui.text_edit_singleline(&mut d.keyfile);
                    ui.end_row();
                    ui.label("Mapp");
                    ui.text_edit_singleline(&mut d.folder_name);
                    ui.end_row();
                });
                go = ui.add_enabled(!self.busy, egui::Button::new("Synka")).clicked();
            });
            self.keepass.open = open;
            if go {
                self.start_keepass();
            }
        }
    }

    pub fn start_ad(&mut self) {
        let d = &self.ad;
        let mut src = AdSource::new(d.url.trim(), d.user.trim(), &d.password, d.base_dn.trim());
        src.include_disabled = d.include_disabled;
        let tx = self.tx.clone();
        self.busy = true;
        std::thread::spawn(move || {
            let _ = tx.send(SyncResult::Ad(remotish_sync::ad::fetch_computers(&src).map_err(|e| e.to_string())));
        });
    }

    pub fn start_keepass(&mut self) {
        let d = &self.keepass;
        let (path, password) = (PathBuf::from(d.path.trim()), d.password.clone());
        let keyfile = Some(PathBuf::from(d.keyfile.trim())).filter(|p| !p.as_os_str().is_empty());
        let tx = self.tx.clone();
        self.busy = true;
        std::thread::spawn(move || {
            let _ = tx.send(SyncResult::KeePass(remotish_sync::keepass::read(&path, &password, keyfile.as_deref()).map_err(|e| e.to_string())));
        });
    }
}
