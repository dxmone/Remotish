//! Egenskapsdialog för anslutningar och inloggningsuppgifter.

use remotish_core::settings::{FlowControl, Parity, PortForward};
use remotish_core::{ConnectionSettings, CredentialSettings, NodeType, Protocol, Snapshot};
use remotish_core::extapp::ExtAppSettings;
use uuid::Uuid;

pub const EDITABLE_PROTOCOLS: [Protocol; 8] = [
    Protocol::Ssh,
    Protocol::Telnet,
    Protocol::Rdp,
    Protocol::Serial,
    Protocol::LocalShell,
    Protocol::Raw,
    Protocol::Vnc,
    Protocol::Http,
];

pub enum EditTarget {
    NewConnection { parent: Uuid },
    Connection(Uuid),
    NewCredential { parent: Uuid },
    Credential(Uuid),
    NewApplication { parent: Uuid },
    Application(Uuid),
}

pub enum EditResult {
    Connection { id: Option<Uuid>, parent: Uuid, name: String, description: String, settings: Box<ConnectionSettings> },
    Credential { id: Option<Uuid>, parent: Uuid, name: String, settings: CredentialSettings, new_password: Option<String> },
    Application { id: Option<Uuid>, parent: Uuid, name: String, settings: ExtAppSettings },
}

pub struct Editor {
    target: EditTarget,
    name: String,
    description: String,
    conn: ConnectionSettings,
    cred: CredentialSettings,
    app: ExtAppSettings,
    port_text: String,
    shell_args: String,
    password: String,
    forward_text: String,
    logon_text: String,
    keymap_text: String,
    parent: Uuid,
    error: Option<String>,
}

fn forwards_to_text(f: &[PortForward]) -> String {
    f.iter()
        .map(|f| match f {
            PortForward::Local { bind_port, host, port } => format!("L {bind_port} {host}:{port}"),
            PortForward::Remote { bind_port, host, port } => format!("R {bind_port} {host}:{port}"),
            PortForward::Dynamic { bind_port } => format!("D {bind_port}"),
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Tolkar inloggningsåtgärder, en per rad: `vänta => skicka` (utan `=>` skickas raden direkt).
pub fn parse_logon(text: &str) -> Vec<(String, String)> {
    text.lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| match l.split_once("=>") {
            Some((w, s)) => (w.trim().to_string(), s.trim().to_string()),
            None => (String::new(), l.trim().to_string()),
        })
        .collect()
}

/// Tolkar portforwards, en per rad: `L 8080 värd:80`, `R 9000 värd:22`, `D 1080`.
pub fn parse_forwards(text: &str) -> Result<Vec<PortForward>, String> {
    let mut out = Vec::new();
    for (n, line) in text.lines().enumerate().filter(|(_, l)| !l.trim().is_empty()) {
        let parts: Vec<&str> = line.split_whitespace().collect();
        let err = || format!("Rad {}: förväntade \"L 8080 värd:80\", \"R 9000 värd:22\" eller \"D 1080\"", n + 1);
        let bind: u16 = parts.get(1).and_then(|p| p.parse().ok()).ok_or_else(err)?;
        let target = || -> Result<(String, u16), String> {
            let t = parts.get(2).ok_or_else(err)?;
            let (h, p) = t.rsplit_once(':').ok_or_else(err)?;
            Ok((h.to_string(), p.parse().map_err(|_| err())?))
        };
        out.push(match parts[0].to_ascii_uppercase().as_str() {
            "L" => {
                let (host, port) = target()?;
                PortForward::Local { bind_port: bind, host, port }
            }
            "R" => {
                let (host, port) = target()?;
                PortForward::Remote { bind_port: bind, host, port }
            }
            "D" => PortForward::Dynamic { bind_port: bind },
            _ => return Err(err()),
        });
    }
    Ok(out)
}

impl Editor {
    pub fn new(target: EditTarget, snapshot: &Snapshot) -> Self {
        let mut e = Editor {
            target,
            name: String::new(),
            description: String::new(),
            conn: ConnectionSettings::default(),
            cred: CredentialSettings::default(),
            app: ExtAppSettings::default(),
            port_text: String::new(),
            shell_args: String::new(),
            password: String::new(),
            forward_text: String::new(),
            logon_text: String::new(),
            keymap_text: String::new(),
            parent: Uuid::nil(),
            error: None,
        };
        e.parent = match e.target {
            EditTarget::NewConnection { parent } | EditTarget::NewCredential { parent } | EditTarget::NewApplication { parent } => parent,
            EditTarget::Connection(id) | EditTarget::Credential(id) | EditTarget::Application(id) => snapshot.item(id).map(|i| i.parent_id).unwrap_or_default(),
        };
        match e.target {
            EditTarget::Connection(id) => {
                if let Some(item) = snapshot.item(id) {
                    e.name = item.text.clone();
                    e.description = item.description.clone().unwrap_or_default();
                }
                e.conn = snapshot.connection_settings(id).unwrap_or_default();
            }
            EditTarget::Credential(id) => {
                if let Some(item) = snapshot.item(id) {
                    e.name = item.text.clone();
                }
                e.cred = snapshot.credential_settings(id).unwrap_or_default();
            }
            EditTarget::NewConnection { .. } => e.name = "Ny anslutning".into(),
            EditTarget::NewCredential { .. } => e.name = "Ny inloggning".into(),
            EditTarget::NewApplication { .. } => e.name = "Nytt program".into(),
            EditTarget::Application(id) => {
                if let Some(item) = snapshot.item(id) {
                    e.name = item.text.clone();
                }
                e.app = snapshot.ext_app_settings(id).unwrap_or_default();
            }
        }
        e.port_text = e.conn.port.map(|p| p.to_string()).unwrap_or_default();
        e.keymap_text = crate::keymap::to_text(&e.conn.terminal.keymap);
        e.shell_args = e.conn.shell_args.join(" ");
        e.forward_text = forwards_to_text(&e.conn.port_forwards);
        e.logon_text = e.conn.logon_actions.iter().map(|(w, s)| format!("{w} => {s}")).collect::<Vec<_>>().join("
");
        e
    }

    fn editing_id(&self) -> Option<Uuid> {
        match self.target {
            EditTarget::Connection(id) | EditTarget::Credential(id) | EditTarget::Application(id) => Some(id),
            _ => None,
        }
    }

    fn title(&self) -> &'static str {
        match self.target {
            EditTarget::NewConnection { .. } => "Ny anslutning",
            EditTarget::Connection(_) => "Egenskaper för anslutning",
            EditTarget::NewCredential { .. } => "Ny inloggningsuppgift",
            EditTarget::Credential(_) => "Egenskaper för inloggningsuppgift",
            EditTarget::NewApplication { .. } => "Nytt externt program",
            EditTarget::Application(_) => "Egenskaper för externt program",
        }
    }

    /// Visar dialogen. `Some(Ok)` när användaren sparar, `Some(Err(()))` vid Avbryt.
    pub fn show(&mut self, ctx: &egui::Context, snapshot: &Snapshot) -> Option<Result<EditResult, ()>> {
        let mut outcome = None;
        let mut open = true;
        egui::Window::new(self.title()).open(&mut open).collapsible(false).default_width(460.0).show(ctx, |ui| {
            egui::Grid::new("editor").num_columns(2).spacing([12.0, 6.0]).show(ui, |ui| {
                ui.label("Namn");
                ui.text_edit_singleline(&mut self.name);
                ui.end_row();
                match self.target {
                    EditTarget::NewConnection { .. } | EditTarget::Connection(_) => self.connection_fields(ui, snapshot),
                    EditTarget::NewApplication { .. } | EditTarget::Application(_) => self.app_fields(ui),
                    _ => self.credential_fields(ui),
                }
            });
            if let Some(err) = &self.error {
                ui.colored_label(egui::Color32::from_rgb(200, 60, 60), err);
            }
            ui.separator();
            ui.horizontal(|ui| {
                if ui.button("Spara").clicked() {
                    match self.result() {
                        Ok(r) => outcome = Some(Ok(r)),
                        Err(e) => self.error = Some(e),
                    }
                }
                if ui.button("Avbryt").clicked() {
                    outcome = Some(Err(()));
                }
            });
        });
        if !open {
            outcome = Some(Err(()));
        }
        outcome
    }

    fn connection_fields(&mut self, ui: &mut egui::Ui, snapshot: &Snapshot) {
        ui.label("Beskrivning");
        ui.text_edit_singleline(&mut self.description);
        ui.end_row();
        ui.label("Protokoll");
        egui::ComboBox::from_id_salt("proto").selected_text(self.conn.protocol.label()).show_ui(ui, |ui| {
            for p in EDITABLE_PROTOCOLS {
                ui.selectable_value(&mut self.conn.protocol, p, p.label());
            }
        });
        ui.end_row();

        let p = self.conn.protocol;
        match p {
            Protocol::Serial => {
                ui.label("Port");
                ui.horizontal(|ui| {
                    ui.text_edit_singleline(&mut self.conn.serial.port);
                    egui::ComboBox::from_id_salt("ports").selected_text("Välj…").show_ui(ui, |ui| {
                        for port in remotish_session::serial::available_ports() {
                            if ui.selectable_label(false, &port).clicked() {
                                self.conn.serial.port = port;
                            }
                        }
                    });
                });
                ui.end_row();
                ui.label("Baud");
                ui.add(egui::DragValue::new(&mut self.conn.serial.baud_rate).range(50..=4_000_000));
                ui.end_row();
                ui.label("Databitar / stoppbitar");
                ui.horizontal(|ui| {
                    ui.add(egui::DragValue::new(&mut self.conn.serial.data_bits).range(5..=8));
                    ui.add(egui::DragValue::new(&mut self.conn.serial.stop_bits).range(1..=2));
                });
                ui.end_row();
                ui.label("Paritet");
                egui::ComboBox::from_id_salt("parity").selected_text(format!("{:?}", self.conn.serial.parity)).show_ui(ui, |ui| {
                    for v in [Parity::None, Parity::Odd, Parity::Even] {
                        ui.selectable_value(&mut self.conn.serial.parity, v, format!("{v:?}"));
                    }
                });
                ui.end_row();
                ui.label("Flödeskontroll");
                egui::ComboBox::from_id_salt("flow").selected_text(format!("{:?}", self.conn.serial.flow_control)).show_ui(ui, |ui| {
                    for v in [FlowControl::None, FlowControl::Software, FlowControl::Hardware] {
                        ui.selectable_value(&mut self.conn.serial.flow_control, v, format!("{v:?}"));
                    }
                });
                ui.end_row();
            }
            Protocol::LocalShell => {
                ui.label("Skal");
                ui.add(egui::TextEdit::singleline(self.conn.shell_path.get_or_insert_with(String::new)).hint_text(remotish_session::local::default_shell()));
                ui.end_row();
                ui.label("Argument");
                ui.text_edit_singleline(&mut self.shell_args);
                ui.end_row();
            }
            Protocol::Http => {
                ui.label("URL");
                ui.text_edit_singleline(self.conn.url.get_or_insert_with(String::new));
                ui.end_row();
            }
            _ => {
                ui.label("Värd");
                ui.text_edit_singleline(&mut self.conn.host);
                ui.end_row();
                ui.label("Port");
                ui.add(egui::TextEdit::singleline(&mut self.port_text).hint_text(p.default_port().map(|d| d.to_string()).unwrap_or_default()));
                ui.end_row();
                ui.label("Användare");
                ui.text_edit_singleline(self.conn.username.get_or_insert_with(String::new));
                ui.end_row();
                if p == Protocol::Rdp {
                    ui.label("Domän");
                    ui.text_edit_singleline(self.conn.domain.get_or_insert_with(String::new));
                    ui.end_row();
                }
            }
        }

        if matches!(p, Protocol::Ssh | Protocol::Telnet | Protocol::Rdp | Protocol::Vnc) {
            ui.label("Inloggningsuppgift");
            let current = self
                .conn
                .credential_id
                .and_then(|id| snapshot.item(id))
                .map(|i| i.text.clone())
                .unwrap_or_else(|| "(ingen)".into());
            egui::ComboBox::from_id_salt("cred").selected_text(current).show_ui(ui, |ui| {
                ui.selectable_value(&mut self.conn.credential_id, None, "(ingen)");
                for item in snapshot.items.iter().filter(|i| i.node_type == NodeType::Credential) {
                    ui.selectable_value(&mut self.conn.credential_id, Some(item.id), &item.text);
                }
            });
            ui.end_row();
        }

        if p == Protocol::Ssh {
            ui.label("Privat nyckel");
            ui.horizontal(|ui| {
                ui.text_edit_singleline(self.conn.identity_file.get_or_insert_with(String::new));
                if ui.button("…").clicked()
                    && let Some(f) = rfd::FileDialog::new().pick_file()
                {
                    self.conn.identity_file = Some(f.display().to_string());
                }
            });
            ui.end_row();
            ui.label("Hopp-värd");
            let current = self.conn.jump_host.and_then(|id| snapshot.item(id)).map(|i| i.text.clone()).unwrap_or_else(|| "(ingen)".into());
            egui::ComboBox::from_id_salt("jump").selected_text(current).show_ui(ui, |ui| {
                ui.selectable_value(&mut self.conn.jump_host, None, "(ingen)");
                for item in snapshot.items.iter().filter(|i| i.node_type == NodeType::Connection) {
                    let is_ssh = snapshot.connection_settings(item.id).is_some_and(|s| s.protocol == Protocol::Ssh);
                    if is_ssh && Some(item.id) != self.editing_id() {
                        ui.selectable_value(&mut self.conn.jump_host, Some(item.id), &item.text);
                    }
                }
            });
            ui.end_row();
            ui.label("Portforwards");
            ui.add(egui::TextEdit::multiline(&mut self.forward_text).desired_rows(2).hint_text("L 8080 intern:80"));
            ui.end_row();
        }
        if p == Protocol::Rdp {
            ui.label("Visning");
            ui.checkbox(&mut self.conn.rdp.external_client, "Eget fönster (Windows mstsc) i stället för flik");
            ui.end_row();
            ui.label("Helskärm");
            ui.checkbox(&mut self.conn.rdp.fullscreen, "");
            ui.end_row();
            ui.label("Omdirigera");
            ui.horizontal(|ui| {
                ui.checkbox(&mut self.conn.rdp.redirect_clipboard, "Urklipp");
                ui.checkbox(&mut self.conn.rdp.redirect_drives, "Enheter");
                ui.checkbox(&mut self.conn.rdp.redirect_printers, "Skrivare");
            });
            ui.end_row();
            ui.label("RD Gateway");
            ui.text_edit_singleline(self.conn.rdp.gateway.get_or_insert_with(String::new));
            ui.end_row();
        }
        for (label, slot, salt) in [("Program före", &mut self.conn.pre_start_app, "pre"), ("Program efter", &mut self.conn.post_start_app, "post")] {
            ui.label(label);
            let current = slot.and_then(|id| snapshot.item(id)).map(|i| i.text.clone()).unwrap_or_else(|| "(inget)".into());
            egui::ComboBox::from_id_salt(salt).selected_text(current).show_ui(ui, |ui| {
                ui.selectable_value(slot, None, "(inget)");
                for a in snapshot.applications() {
                    ui.selectable_value(slot, Some(a.id), &a.text);
                }
            });
            ui.end_row();
        }
        if remotish_session::is_terminal_protocol(p) {
            ui.label("Loggfil");
            ui.horizontal(|ui| {
                ui.text_edit_singleline(self.conn.terminal.log_file.get_or_insert_with(String::new));
                ui.checkbox(&mut self.conn.terminal.log_timestamps, "Tidsstämpel per rad");
            });
            ui.end_row();
            ui.label("Tangentmappning");
            ui.vertical(|ui| {
                ui.add(egui::TextEdit::multiline(&mut self.keymap_text).desired_rows(2).hint_text("F5 => show running-config\r"));
                if ui.small_button("Importera SecureCRT-fil (.key)…").clicked()
                    && let Some(p) = rfd::FileDialog::new().add_filter("SecureCRT-tangentfil", &["key"]).pick_file()
                    && let Ok(text) = std::fs::read_to_string(p)
                {
                    let (map, skipped) = crate::keymap::import_securecrt(&text);
                    self.keymap_text = crate::keymap::to_text(&map);
                    self.error = (skipped > 0).then(|| format!("{skipped} VT-funktioner kunde inte importeras (bara text-mappningar stöds)"));
                }
            });
            ui.end_row();
            ui.label("Inloggningsåtgärder");
            ui.add(egui::TextEdit::multiline(&mut self.logon_text).desired_rows(2).hint_text("login: => admin
# => terminal length 0"));
            ui.end_row();
            ui.label("Scrollback (rader)");
            ui.add(egui::DragValue::new(&mut self.conn.terminal.scrollback).range(100..=1_000_000));
            ui.end_row();
        }
    }

    fn app_fields(&mut self, ui: &mut egui::Ui) {
        ui.label("Program");
        ui.horizontal(|ui| {
            ui.text_edit_singleline(&mut self.app.filename);
            if ui.button("…").clicked()
                && let Some(f) = rfd::FileDialog::new().pick_file()
            {
                self.app.filename = f.display().to_string();
            }
        });
        ui.end_row();
        ui.label("Argument");
        ui.add(egui::TextEdit::singleline(&mut self.app.arguments).hint_text("t.ex. /v %ComputerName%"));
        ui.end_row();
        ui.label("Arbetskatalog");
        ui.text_edit_singleline(&mut self.app.working_dir);
        ui.end_row();
        ui.label("Vänta på avslut");
        ui.horizontal(|ui| {
            ui.checkbox(&mut self.app.wait_for_exit, "");
            ui.add(egui::DragValue::new(&mut self.app.max_wait_time_exit).range(1..=3600).suffix(" s"));
        });
        ui.end_row();
        ui.label("");
        ui.small("Variabler: %ComputerName% %Name% %Username% %Domain% %Port% %Protocol% %LocalUsername% m.fl.");
        ui.end_row();
    }

    fn credential_fields(&mut self, ui: &mut egui::Ui) {
        ui.label("Användare");
        ui.text_edit_singleline(&mut self.cred.username);
        ui.end_row();
        ui.label("Domän");
        ui.text_edit_singleline(self.cred.domain.get_or_insert_with(String::new));
        ui.end_row();
        ui.label("Lösenord");
        let hint = if self.cred.protected_password.is_some() { "(oförändrat)" } else { "" };
        ui.add(egui::TextEdit::singleline(&mut self.password).password(true).hint_text(hint));
        ui.end_row();
        ui.label("");
        ui.checkbox(&mut self.cred.always_prompt, "Fråga alltid efter lösenord");
        ui.end_row();
    }

    fn result(&self) -> Result<EditResult, String> {
        let name = self.name.trim().to_string();
        if name.is_empty() {
            return Err("Namn saknas".into());
        }
        match self.target {
            EditTarget::NewConnection { .. } | EditTarget::Connection(_) => {
                let parent = self.parent;
                let id = match self.target {
                    EditTarget::Connection(id) => Some(id),
                    _ => None,
                };
                let mut s = self.conn.clone();
                s.port = if self.port_text.trim().is_empty() {
                    None
                } else {
                    Some(self.port_text.trim().parse().map_err(|_| "Ogiltig port".to_string())?)
                };
                s.shell_args = self.shell_args.split_whitespace().map(str::to_string).collect();
                s.port_forwards = parse_forwards(&self.forward_text)?;
                s.logon_actions = parse_logon(&self.logon_text);
                s.terminal.keymap = crate::keymap::from_text(&self.keymap_text);
                if let Some((combo, _)) = s.terminal.keymap.iter().find(|(c, _)| crate::keymap::parse_combo(c).is_none()) {
                    return Err(format!("Okänd tangentkombination: {combo}"));
                }
                for opt in [&mut s.username, &mut s.domain, &mut s.identity_file, &mut s.shell_path, &mut s.url, &mut s.terminal.log_file, &mut s.rdp.gateway] {
                    if opt.as_deref().is_some_and(|v| v.trim().is_empty()) {
                        *opt = None;
                    }
                }
                let needs_host = !matches!(s.protocol, Protocol::Serial | Protocol::LocalShell | Protocol::Http);
                if needs_host && s.host.trim().is_empty() {
                    return Err("Värd saknas".into());
                }
                s.host = s.host.trim().to_string();
                Ok(EditResult::Connection { id, parent, name, description: self.description.trim().to_string(), settings: Box::new(s) })
            }
            EditTarget::NewApplication { .. } | EditTarget::Application(_) => {
                if self.app.filename.trim().is_empty() {
                    return Err("Program saknas".into());
                }
                let id = match self.target {
                    EditTarget::Application(id) => Some(id),
                    _ => None,
                };
                Ok(EditResult::Application { id, parent: self.parent, name, settings: self.app.clone() })
            }
            EditTarget::NewCredential { .. } | EditTarget::Credential(_) => {
                let parent = self.parent;
                let id = match self.target {
                    EditTarget::Credential(id) => Some(id),
                    _ => None,
                };
                let mut s = self.cred.clone();
                if s.domain.as_deref().is_some_and(|d| d.trim().is_empty()) {
                    s.domain = None;
                }
                Ok(EditResult::Credential {
                    id,
                    parent,
                    name,
                    settings: s,
                    new_password: Some(self.password.clone()).filter(|p| !p.is_empty()),
                })
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn forwards_roundtrip() {
        let f = parse_forwards("L 8080 intern:80\n\nR 9000 localhost:22\nD 1080").unwrap();
        assert_eq!(f.len(), 3);
        assert_eq!(parse_forwards(&forwards_to_text(&f)).unwrap(), f);
        assert!(parse_forwards("X 1 a:2").is_err());
        assert!(parse_forwards("L abc host:1").is_err());
        assert!(parse_forwards("L 1 host").is_err());
    }
}

#[cfg(test)]
mod logon_tests {
    #[test]
    fn parse_logon_lines() {
        let v = super::parse_logon("login: => admin\n\nterminal length 0\n# =>  show ver ");
        assert_eq!(v, vec![("login:".into(), "admin".into()), (String::new(), "terminal length 0".into()), ("#".into(), "show ver".into())]);
    }
}
