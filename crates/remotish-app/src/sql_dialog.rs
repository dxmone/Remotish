//! Dialog för att öppna en Rocket-miljö på SQL Server.

use remotish_core::SqlAuthType;
use remotish_store_rocket_sql::{SqlCredentials, SqlTarget};

pub struct SqlDialog {
    pub open: bool,
    server: String,
    instance: String,
    port: String,
    database: String,
    auth: SqlAuthType,
    username: String,
    password: String,
    token: String,
    trust_cert: bool,
}

impl Default for SqlDialog {
    fn default() -> Self {
        Self {
            open: false,
            server: "localhost".into(),
            instance: String::new(),
            port: String::new(),
            database: String::new(),
            auth: SqlAuthType::WindowsAuthentication,
            username: String::new(),
            password: String::new(),
            token: String::new(),
            trust_cert: true,
        }
    }
}

impl SqlDialog {
    /// Förifyller från en Rocket connection string (`Server=…;Database=…;…`).
    pub fn prefill(&mut self, connection_string: &str) {
        for part in connection_string.split(';') {
            let Some((k, v)) = part.split_once('=') else { continue };
            let v = v.trim().to_string();
            match k.trim().to_ascii_lowercase().as_str() {
                "server" | "data source" | "address" | "addr" => {
                    let v = v.trim_start_matches("tcp:");
                    let (host, port) = match v.split_once(',') {
                        Some((h, p)) => (h, p.trim().to_string()),
                        None => (v, String::new()),
                    };
                    match host.split_once('\\') {
                        Some((h, i)) => {
                            self.server = h.into();
                            self.instance = i.into();
                        }
                        None => {
                            self.server = host.into();
                            self.instance.clear();
                        }
                    }
                    self.port = port;
                }
                "database" | "initial catalog" => self.database = v,
                "user id" | "uid" | "user" => {
                    self.username = v;
                    self.auth = SqlAuthType::SqlUsernamePassword;
                }
                "integrated security" | "trusted_connection" if v.eq_ignore_ascii_case("true") || v.eq_ignore_ascii_case("sspi") => {
                    self.auth = SqlAuthType::WindowsAuthentication;
                }
                _ => {}
            }
        }
        self.open = true;
    }

    /// Visar dialogen. Returnerar ett mål när användaren trycker Anslut.
    pub fn show(&mut self, ctx: &egui::Context) -> Option<SqlTarget> {
        if !self.open {
            return None;
        }
        let mut result = None;
        let mut open = self.open;
        egui::Window::new("Öppna Rocket-miljö (SQL Server)")
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .show(ctx, |ui| {
                egui::Grid::new("sql").num_columns(2).spacing([12.0, 6.0]).show(ui, |ui| {
                    ui.label("Server");
                    ui.text_edit_singleline(&mut self.server);
                    ui.end_row();
                    ui.label("Instans");
                    ui.add(egui::TextEdit::singleline(&mut self.instance).hint_text("t.ex. SQLEXPRESS"));
                    ui.end_row();
                    ui.label("Port");
                    ui.add(egui::TextEdit::singleline(&mut self.port).hint_text("1433"));
                    ui.end_row();
                    ui.label("Databas");
                    ui.text_edit_singleline(&mut self.database);
                    ui.end_row();
                    ui.label("Autentisering");
                    egui::ComboBox::from_id_salt("auth")
                        .selected_text(self.auth.label())
                        .width(240.0)
                        .show_ui(ui, |ui| {
                            for a in SqlAuthType::ALL {
                                ui.selectable_value(&mut self.auth, a, a.label());
                            }
                        });
                    ui.end_row();
                    match self.auth {
                        SqlAuthType::WindowsAuthentication => {}
                        SqlAuthType::SqlUsernamePassword | SqlAuthType::AzurePassword | SqlAuthType::AzureSqlPassword => {
                            ui.label("Användare");
                            ui.text_edit_singleline(&mut self.username);
                            ui.end_row();
                            ui.label("Lösenord");
                            ui.add(egui::TextEdit::singleline(&mut self.password).password(true));
                            ui.end_row();
                        }
                        _ => {
                            ui.label("Åtkomsttoken");
                            ui.add(egui::TextEdit::singleline(&mut self.token).password(true).hint_text("Entra ID-token"));
                            ui.end_row();
                        }
                    }
                    ui.label("");
                    ui.checkbox(&mut self.trust_cert, "Lita på serverns certifikat");
                    ui.end_row();
                });
                ui.add_space(8.0);
                let ready = !self.server.trim().is_empty() && !self.database.trim().is_empty();
                if ui.add_enabled(ready, egui::Button::new("Anslut")).clicked() {
                    let credentials = match self.auth {
                        SqlAuthType::WindowsAuthentication => SqlCredentials::Windows,
                        SqlAuthType::SqlUsernamePassword | SqlAuthType::AzurePassword | SqlAuthType::AzureSqlPassword => {
                            SqlCredentials::SqlLogin { username: self.username.clone(), password: self.password.clone() }
                        }
                        _ => SqlCredentials::AccessToken(self.token.clone()),
                    };
                    result = Some(SqlTarget {
                        server: self.server.trim().into(),
                        instance: Some(self.instance.trim().to_string()).filter(|s| !s.is_empty()),
                        port: self.port.trim().parse().ok(),
                        database: self.database.trim().into(),
                        auth_type: self.auth,
                        credentials,
                        trust_server_certificate: self.trust_cert,
                    });
                }
            });
        self.open = open && result.is_none();
        if result.is_some() {
            self.password.clear();
            self.token.clear();
        }
        result
    }
}
