//! Appens tillstånd och logik utan gränssnitt: miljö, träd, sessioner och terminaler.
//!
//! Gränssnittet (webbvyn) anropar kommandon (`commands.rs`) som låser [`Controller`]. Data från
//! sessionerna hämtas av pumptråden (`pump.rs`) och skickas till webbvyn via händelser och
//! binära kanaler per terminal.

use remotish_core::secret;
use remotish_core::settings::parse_quick_connect;
use remotish_core::{ConnectionSettings, NodeType, Protocol, Snapshot};
use remotish_session::manager::{SendTarget, SessionId};
use remotish_session::{ConnectParams, SessionManager};
use remotish_store_local::LocalStore;
use remotish_store_rocket_sql::RocketSqlStore;
use remotish_term::Terminal;
use serde::Serialize;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use tauri::ipc::{Channel, InvokeResponseBody};
use tauri::{AppHandle, Emitter};
use uuid::Uuid;

/// Var miljön lagras.
pub enum Backend {
    Local { store: LocalStore, path: PathBuf },
    /// Rocket-databas. `offline` är databasen som offlinekopian och återanslutningen gäller.
    RocketSql { store: Arc<tokio::sync::Mutex<RocketSqlStore>>, offline: Option<crate::offline::OfflineTarget> },
    RocketFile { store: remotish_store_rocket_file::RocketFileStore },
    /// Offlinekopia av en Rocket-databas (se `offline.rs`). `cached` är databasens läge vid senaste
    /// kontakt; ändringar köas i `OfflineChanges` och synkas när databasen nås igen.
    RocketSqlOffline { target: crate::offline::OfflineTarget, cached: Box<Snapshot> },
}

impl Backend {
    pub fn kind(&self) -> &'static str {
        match self {
            Backend::Local { .. } => "local",
            Backend::RocketSql { .. } | Backend::RocketSqlOffline { .. } => "rocket-sql",
            Backend::RocketFile { .. } => "rocket-file",
        }
    }
}

/// En terminalsession: emulator i backenden (för skript, inloggningsåtgärder och svar på
/// terminalfrågor) och en kanal till xterm.js i webbvyn som ritar samma byteström.
pub struct TermSession {
    pub term: Terminal,
    pub title: String,
    pub status: String,
    pub closed: bool,
    pub connected: bool,
    pub connection: Option<Uuid>,
    pub protocol: Protocol,
    pub logon: remotish_session::logon::LogonScript,
    pub keymap: Vec<(String, String)>,
    pub font_size: f32,
    /// Kanal till webbvyns terminal; data buffras tills den kopplats.
    pub channel: Option<Channel<InvokeResponseBody>>,
    pub pending: Vec<u8>,
    /// ZMODEM-överföring (rz/sz) i sessionen, se `zmodem.rs`.
    pub zmodem: crate::zmodem::ZmodemState,
    /// Sessionsloggens fil när loggen är på.
    pub log_path: Option<String>,
    /// Inställningar och lösenord för återanslutning i samma flik (bara i minnet).
    pub settings: ConnectionSettings,
    pub password: Option<String>,
    /// Terminalalternativ per session (lås, kodning, rålogg, anti-idle, återanslutning,
    /// inspelning …), se `term_options.rs`.
    pub ext: crate::term_options::TermExt,
}

impl TermSession {
    /// Skickar data till webbvyn (eller buffrar tills terminalen kopplats).
    pub fn output(&mut self, data: &[u8]) {
        match &self.channel {
            Some(ch) => {
                if ch.send(InvokeResponseBody::Raw(data.to_vec())).is_err() {
                    self.channel = None;
                    self.pending.extend_from_slice(data);
                }
            }
            None => {
                self.pending.extend_from_slice(data);
                // Begränsa bufferten (en terminal som aldrig visas).
                if self.pending.len() > 4 << 20 {
                    let cut = self.pending.len() - (2 << 20);
                    self.pending.drain(..cut);
                }
            }
        }
    }
}

/// En anslutning som väntar på lösenord från användaren.
pub struct PendingConnect {
    pub title: String,
    pub settings: ConnectionSettings,
    pub connection: Option<Uuid>,
    /// Ett skript (`crt.Session.Connect`) som väntar på att användaren anger lösenordet.
    pub script_reply: Option<std::sync::mpsc::Sender<Result<SessionId, String>>>,
    /// Var sessionen visas när lösenordet angetts (`ConnectionOptions.Place`, 1 = eget fönster).
    pub place: Option<u8>,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionInfo {
    pub id: SessionId,
    pub kind: &'static str,
    pub title: String,
    pub status: String,
    pub connected: bool,
    pub closed: bool,
    pub protocol: Protocol,
    pub connection: Option<Uuid>,
    pub font_size: f32,
    /// Sessionen visas i ett eget fönster ("Anslut i separat fönster"): fönstrets etikett.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub window: Option<String>,
}

/// "Anslut med alternativ" (IP-adress, port, konsol, helskärm, flik) och "Anslut som".
#[derive(Debug, Clone, Default)]
pub struct ConnectOptions {
    /// Anslut till `ConnectionProperties.IpAddress` i stället för målet.
    pub use_ip: bool,
    /// Annan port (anslutningsparametern `CustomPort`).
    pub port: Option<u16>,
    /// "Anslut som" (en annan inloggningsuppgift, eller en tillfällig inloggning ur
    /// inloggningsdialogen).
    pub connect_as: Option<crate::tree_actions::ConnectAs>,
    /// "Konsol" (`ConnectionOptions.SetConsole` → `SpecialParameters["Console"]`).
    pub console: bool,
    /// Var sessionen visas (`ConnectionOptions.Place`: 0 helskärm, 1 eget fönster, 2 flik).
    pub place: Option<u8>,
    /// Inloggning som ersätter anslutningens (LAPS: användare, domän, lösenord).
    pub login: Option<(String, Option<String>, String)>,
    /// "Anslut utan PAM" (`ConnectionOptions.WithoutPlugin`): hoppar över insticksprogram som byter
    /// ut anslutningens inloggning (t.ex. lösenordsvalv). Remotish har inga sådana, så anslutningen
    /// blir som vanligt.
    pub without_plugin: bool,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PasswordRequest {
    pub request_id: u64,
    pub title: String,
    pub username: Option<String>,
    pub host: String,
    pub protocol: Protocol,
}

pub struct Controller {
    pub app: AppHandle,
    pub snapshot: Snapshot,
    pub backend: Backend,
    pub environment: String,
    pub runtime: tokio::runtime::Runtime,
    pub sessions: SessionManager,
    pub terminals: HashMap<SessionId, TermSession>,
    pub pending: HashMap<u64, PendingConnect>,
    next_request: u64,
    pub data_dir: PathBuf,
    pub known_hosts: PathBuf,
    pub status: String,
    /// Grafiska sessioner (VNC, inbäddad RDP), se `remote.rs`.
    pub remotes: crate::remote::Remotes,
    /// Terminaltillägg, filöverföring och skript, se `term_extras.rs`.
    pub extras: crate::term_extras::Extras,
    /// Den egna delade referensen, för bakgrundsarbete som återupptar kontrollern (sätts i main).
    pub this: std::sync::Weak<std::sync::Mutex<Controller>>,
    /// Ändringar från offlinetiden som väntar på synkdialogen (se `offline.rs`).
    pub offline_sync: Option<crate::offline::PendingSync>,
    /// Lösenfraser för nyckelfiler ur miljön, per nyckelfil på disk (bara i minnet, se rocket_connect.rs).
    pub key_passphrases: HashMap<String, String>,
    /// Ångra (se `remotish_core::undo`): åtgärderna i sessionen och läget
    /// efter den senaste sparningen, som nästa åtgärd jämförs med.
    pub undo: remotish_core::undo::UndoStack,
    pub undo_base: Option<Box<Snapshot>>,
    /// Ångra pågår: återställningen läggs inte själv i listan.
    pub undoing: bool,
    /// Anslutningen som programmet startades för (`-connect:<id>`, se shortcut.rs).
    pub startup_connect: Option<Uuid>,
    /// Objektstatus (`ItemState`, se `checkout.rs`): raderna som klienten känner till, om databasen
    /// har tabellen, och anslutningar där användaren redan
    /// svarat ja på varningen "redan ansluten/utcheckad av …".
    pub item_states: HashMap<Uuid, remotish_core::item_state::ItemState>,
    pub item_state_supported: bool,
    pub lock_ack: std::collections::HashSet<Uuid>,
    /// Var nästa session som startas ska visas (`ConnectionOptions.Place`, se `windows.rs`).
    pub launch_place: Option<u8>,
    /// Sessioner i egna fönster: fönstrets etikett per session.
    pub session_windows: HashMap<SessionId, String>,
    /// SSH-dialoger, spårning och sessionsinformation (se `ssh_ui.rs`).
    pub ssh: crate::ssh_ui::SshUi,
}

pub fn data_dir() -> PathBuf {
    // Portabel version: data bredvid programfilen (se portable.rs).
    if let Some(d) = crate::portable::portable_data_dir() {
        return d;
    }
    if let Some(d) = std::env::var_os("REMOTISH_DATA_DIR") {
        return PathBuf::from(d);
    }
    std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or_else(std::env::temp_dir).join("Remotish")
}


impl Controller {
    /// Sessionsloggens sökväg: först anslutningsvariablerna (`%Name%`, `%ComputerName%` …, se
    /// `remotish_core::extapp::expand_variables_with`), sedan Remotish egna `%H`/`%Y`/`%M`/`%D`.
    /// `%Password%` blir tomt (ett lösenord hamnar aldrig i ett filnamn).
    pub fn session_log_path(&self, template: &str, settings: &ConnectionSettings, connection: Option<Uuid>) -> String {
        let s = &self.snapshot;
        let item = connection.and_then(|c| s.item(c));
        let extra = self.extra_variables(connection, settings);
        let vars = s.variables();
        let ctx = remotish_core::extapp::VariableContext {
            name: item.map(|i| i.text.as_str()).unwrap_or(""),
            description: item.and_then(|i| i.description.as_deref()).unwrap_or(""),
            external_id: item.and_then(|i| i.external_id.as_deref()).unwrap_or(""),
            settings: Some(settings),
            password: Some(""),
            custom: Some(&vars),
        };
        // Loggfilens ersättningskoder (%H %S %Y %y %M %D %P %h %m %s %t %F %% %miljövariabel%), se term_options.rs.
        let vars = self.log_vars(settings, connection);
        crate::term_options::expand_log_template(&remotish_core::extapp::expand_variables_with(template, &ctx, &extra), &vars, crate::term_options::local_now())
    }

    /// Variabler som kräver mer än anslutningens inställningar:
    /// mappen ovanför anslutningen och den kopplade inloggningsuppgiftens beskrivning och egna fält
    /// (`CredentialsProperties.Custom1–3`, med användarens personliga värden).
    pub fn extra_variables(&self, connection: Option<Uuid>, settings: &ConnectionSettings) -> remotish_core::extapp::ExtraVariables {
        let s = &self.snapshot;
        let item = connection.and_then(|c| s.item(c));
        let folder = item.and_then(|i| s.item(i.parent_id)).filter(|f| f.node_type == NodeType::FolderConnections && !f.parent_id.is_nil());
        let cred_id = settings.credential_id.or(settings.rocket_inline_credential);
        let cred = cred_id.and_then(|c| s.item(c));
        let cs = cred_id.and_then(|c| s.effective_credential(c, self.user_id())).unwrap_or_default();
        let f = |v: Option<String>| v.unwrap_or_default();
        remotish_core::extapp::ExtraVariables {
            folder_name: folder.map(|f| f.text.clone()).unwrap_or_default(),
            folder_description: folder.and_then(|f| f.description.clone()).unwrap_or_default(),
            credentials_description: cred.and_then(|c| c.description.clone()).unwrap_or_default(),
            credential_custom: [f(cs.custom1), f(cs.custom2), f(cs.custom3)],
        }
    }

    pub fn new(app: AppHandle) -> Self {
        let dir = data_dir();
        let _ = std::fs::create_dir_all(&dir);
        // Senast öppnade lokala miljöfil, annars standardfilen (databaser öppnas av webbvyn, se last_env.rs).
        let path = crate::last_env::startup_local_path(&dir).unwrap_or_else(|| dir.join("default.remotish"));
        let environment = if path == dir.join("default.remotish") {
            "Lokal".to_string()
        } else {
            path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "Lokal".into())
        };
        let (backend, snapshot, status) = match LocalStore::open(&path).and_then(|s| s.load().map(|snap| (s, snap))) {
            Ok((store, snapshot)) => (Backend::Local { store, path: path.clone() }, snapshot, format!("Öppnade {}", path.display())),
            Err(e) => {
                let store = LocalStore::in_memory().expect("SQLite i minnet");
                let snap = store.load().expect("tom miljö");
                (Backend::Local { store, path: PathBuf::new() }, snap, format!("Kunde inte öppna {}: {e} – använder tillfällig miljö", path.display()))
            }
        };
        let mut c = Self {
            app,
            snapshot,
            backend,
            environment,
            runtime: tokio::runtime::Builder::new_multi_thread().worker_threads(4).enable_all().build().expect("tokio-runtime"),
            sessions: SessionManager::default(),
            terminals: HashMap::new(),
            pending: HashMap::new(),
            next_request: 0,
            known_hosts: dir.join("known_hosts"),
            extras: crate::term_extras::Extras::new(&dir),
            data_dir: dir,
            status,
            remotes: Default::default(),
            this: std::sync::Weak::new(),
            offline_sync: None,
            key_passphrases: HashMap::new(),
            undo: Default::default(),
            undo_base: None,
            undoing: false,
            startup_connect: crate::shortcut::startup_connect_arg(std::env::args()),
            item_states: HashMap::new(),
            item_state_supported: false,
            lock_ack: Default::default(),
            launch_place: None,
            session_windows: HashMap::new(),
            ssh: Default::default(),
        };
        c.reset_undo();
        c
    }

    // ---------- händelser till webbvyn ----------

    pub fn set_status(&mut self, s: impl Into<String>) {
        self.status = s.into();
        let _ = self.app.emit("status", &self.status);
    }

    pub fn tree_changed(&self) {
        let _ = self.app.emit("tree-changed", ());
    }

    pub fn session_info(&self, sid: SessionId) -> Option<SessionInfo> {
        let mut info = self.session_info_inner(sid)?;
        info.window = self.session_windows.get(&sid).cloned();
        Some(info)
    }

    fn session_info_inner(&self, sid: SessionId) -> Option<SessionInfo> {
        if let Some(info) = self.remote_info(sid) {
            return Some(info);
        }
        if let Some(info) = self.sftp_info(sid) {
            return Some(info);
        }
        let t = self.terminals.get(&sid)?;
        Some(SessionInfo {
            id: sid,
            kind: "terminal",
            title: t.title.clone(),
            status: t.status.clone(),
            connected: t.connected,
            closed: t.closed,
            protocol: t.protocol,
            connection: t.connection,
            font_size: t.font_size,
            window: None,
        })
    }

    pub fn emit_session(&self, sid: SessionId) {
        if let Some(info) = self.session_info(sid) {
            let _ = self.app.emit("session", info);
        }
    }

    // ---------- lagring ----------

    /// Sparar väntande ändringar till miljöns lagring och meddelar webbvyn.
    pub fn persist(&mut self) {
        self.record_undo();
        match &mut self.backend {
            Backend::Local { store, .. } => {
                if let Err(e) = store.save(&mut self.snapshot) {
                    self.set_status(format!("Kunde inte spara: {e}"));
                }
            }
            Backend::RocketFile { store } => {
                let changes = self.snapshot.take_changes();
                if !changes.is_empty() {
                    store.apply(&changes);
                    let msg = match store.save() {
                        Ok(()) => format!("Sparade {} ändringar i Rocket-filmiljön", changes.len()),
                        Err(e) => format!("Kunde inte spara Rocket-filmiljön: {e}"),
                    };
                    self.set_status(msg);
                }
            }
            Backend::RocketSql { store, offline } => {
                let changes = self.snapshot.take_changes();
                if !changes.is_empty() {
                    let store = store.clone();
                    let app = self.app.clone();
                    // Offlinekopian uppdateras när databasen tagit emot ändringarna.
                    let copy = offline.clone().map(|t| (t, self.data_dir.clone(), self.snapshot.clone()));
                    self.runtime.spawn(async move {
                        let n = changes.len();
                        let msg = match store.lock().await.apply(&changes).await {
                            Ok(_) => {
                                if let Some((target, dir, snapshot)) = copy
                                    && let Err(e) = crate::offline::save_cache(&dir, &target, &snapshot)
                                {
                                    let _ = app.emit("status", format!("Kunde inte spara offlinekopian: {e}"));
                                }
                                format!("Sparade {n} ändringar i Rocket-databasen")
                            }
                            Err(e) => format!("Kunde inte spara i Rocket-databasen: {e}"),
                        };
                        let _ = app.emit("status", msg);
                    });
                }
            }
            // Offline: ändringen köas lokalt och synkas vid återanslutning.
            Backend::RocketSqlOffline { .. } => self.queue_offline_changes(),
        }
        self.tree_changed();
    }

    /// Lägger åtgärdens motsats i Ångra-listan och sparar läget som nästa åtgärd jämförs med.
    fn record_undo(&mut self) {
        if self.snapshot.changes.is_empty() {
            return;
        }
        if !self.undoing
            && let Some(base) = &self.undo_base
        {
            // En post per tabellrad.
            let entries = remotish_core::undo::entries(base, &self.snapshot.changes);
            self.undo.push_all(entries);
        }
        let mut base = self.snapshot.clone();
        base.changes.clear();
        self.undo_base = Some(Box::new(base));
    }

    /// Miljön lästes in på nytt: Ångra börjar om (listan gäller bara sessionen).
    pub fn reset_undo(&mut self) {
        self.undo.clear();
        let mut base = self.snapshot.clone();
        base.changes.clear();
        self.undo_base = Some(Box::new(base));
    }

    // ---------- anslutningar ----------

    /// Ansluter till ett objekt i trädet (favoritlänkar följs). Kan returnera en lösenordsfråga.
    pub fn connect_item(&mut self, id: Uuid, protocol: Option<Protocol>) -> Result<Option<PasswordRequest>, String> {
        self.connect_item_opts(id, protocol, &ConnectOptions::default())
    }

    /// Som [`Controller::connect_item`], med "Anslut med alternativ" (`ConnectionOptions`):
    /// IP-adressen i stället för målet och/eller en annan port.
    pub fn connect_item_opts(&mut self, id: Uuid, protocol: Option<Protocol>, opts: &ConnectOptions) -> Result<Option<PasswordRequest>, String> {
        let id = self.snapshot.resolve_link(id).ok_or("Favoritens mål finns inte längre")?;
        let item = self.snapshot.item(id).cloned().ok_or("Objektet finns inte")?;
        // Det finns ingen egen behörighet för att ansluta: objektet ska synas (`_Read_`).
        self.require_read(id, "ansluta till")?;
        if item.node_type != NodeType::Connection {
            return Err("Objektet är ingen anslutning".into());
        }
        // Objektstatus: utcheckad eller ansluten av någon annan.
        self.check_item_state_before_connect(id, &item.text)?;
        // Effektiva inställningar för den inloggade: personliga värden och arv från mappen
        // (se `remotish_core::properties`).
        let mut settings = self.effective_settings(id).ok_or("Anslutningen saknar inställningar")?;
        // Programmet före anslutningen kräver `_Read_`, annars avbryts anslutningen.
        if let Some(app) = settings.pre_start_app.filter(|a| self.snapshot.item(*a).is_some()) {
            self.require_app(app)?;
        }
        // En delad inloggningsuppgift utan `_Read_` används inte (`ConnectionManager.Connect`).
        if settings.credential_id.is_some_and(|c| !self.credential_usable(c)) {
            settings.credential_id = None;
            self.set_status("Inloggningsuppgiften används inte: du saknar läsbehörighet (_Read_) på den");
        }
        if let Some(p) = protocol {
            settings.protocol = p;
        }
        if opts.use_ip {
            settings.host = settings.ip_address.clone().filter(|ip| !ip.trim().is_empty()).ok_or_else(|| format!("”{}” har ingen IP-adress", item.text))?;
        }
        if let Some(p) = opts.port.filter(|p| *p > 0) {
            settings.port = Some(p);
        }
        if opts.console {
            settings.rdp.admin_console = true;
        }
        if opts.without_plugin {
            // Inga insticksprogram att hoppa över: Remotish har inga
            // PAM-insticksprogram som byter ut inloggningen, så anslutningen görs som vanligt.
            self.set_status(format!("Ansluter till {} utan PAM (inga PAM-insticksprogram i Remotish)", item.text));
        }
        match opts.place {
            Some(0) => settings.rdp.fullscreen = true,
            Some(_) => settings.rdp.fullscreen = false,
            None => {}
        }
        // "Anslut som": en annan inloggningsuppgift, ingen, eller en tillfällig (då gäller
        // `DoNotUseSSO`, så SSO används inte).
        let mut adhoc_password = None;
        if let Some(ca) = &opts.connect_as {
            settings.sso = false;
            settings.rocket_inline_credential = None;
            settings.username = None;
            settings.domain = None;
            settings.credential_id = None;
            match ca {
                crate::tree_actions::ConnectAs::None => {}
                crate::tree_actions::ConnectAs::Credential { id: cred } => {
                    if !self.credential_usable(*cred) {
                        return Err("Behörighet saknas: du får inte använda inloggningsuppgiften (kräver behörigheten _Read_).".into());
                    }
                    settings.credential_id = Some(*cred);
                }
                crate::tree_actions::ConnectAs::Custom { username, password } => {
                    let (domain, user) = crate::tree_actions::split_user(username);
                    settings.username = Some(user).filter(|u| !u.is_empty());
                    settings.domain = domain;
                    adhoc_password = password.clone().filter(|p| !p.is_empty());
                }
            }
        }
        // Miljöns egna variabler (%CUSTOM_NAMN%) i värd, användare och URL.
        let vars = self.snapshot.variables();
        if !vars.is_empty() {
            settings.host = remotish_core::extapp::expand_custom(&settings.host, &vars);
            settings.username = settings.username.map(|u| remotish_core::extapp::expand_custom(&u, &vars));
            settings.url = settings.url.map(|u| remotish_core::extapp::expand_custom(&u, &vars));
        }
        let mut password = None;
        let mut prompt = false;
        // En nyckelfil som inloggning (OpenSSH/SFTP) är ingen inloggningsuppgift; SSO för RDP
        // går före den kopplade inloggningsuppgiften (se rocket_connect.rs).
        let key_as_login = settings.credential_id.and_then(|c| self.snapshot.item(c)).is_some_and(|i| i.node_type == NodeType::KeyFile);
        let sso = settings.sso && matches!(settings.protocol, Protocol::Rdp | Protocol::FreeRdp);
        if let Some(cred_id) = settings.credential_id.filter(|_| !key_as_login && !sso) {
            // Remotish block, annars blocket `CredentialProperties` för den inloggade (utan lösenord).
            match self.snapshot.effective_credential(cred_id, self.user_id()) {
                Some(cred) => {
                    if settings.username.as_deref().is_none_or(str::is_empty) {
                        settings.username = Some(cred.username.clone()).filter(|u| !u.is_empty());
                    }
                    if settings.domain.is_none() {
                        settings.domain = cred.domain.clone();
                    }
                    match (&cred.protected_password, cred.always_prompt) {
                        (Some(p), false) => match secret::unprotect_password(p) {
                            Ok(p) => password = Some(p),
                            Err(e) => {
                                self.set_status(format!("Kunde inte läsa sparat lösenord: {e}"));
                                prompt = true;
                            }
                        },
                        _ => prompt = true,
                    }
                }
                None => self.set_status("Den länkade inloggningsuppgiften finns inte längre"),
            }
        }
        self.apply_rocket_connect(&mut settings, &mut password);
        if let Some(p) = adhoc_password {
            password = Some(p);
            prompt = false;
        }
        if let Some((user, domain, pw)) = &opts.login {
            settings.credential_id = None;
            settings.username = Some(user.clone());
            settings.domain = domain.clone();
            password = Some(pw.clone());
            prompt = false;
        }
        if let Some(ca) = &opts.connect_as {
            self.remember_connect_as(ca);
        }
        if (prompt || password.is_none()) && needs_password(&settings) {
            let req = self.request_password(item.text.clone(), settings, Some(id));
            if let Some(p) = self.pending.get_mut(&req.request_id) {
                p.place = opts.place;
            }
            return Ok(Some(req));
        }
        self.launch_placed(item.text.clone(), settings, password, Some(id), opts.place)?;
        Ok(None)
    }

    /// Som [`Controller::launch`], med var sessionen visas (`ConnectionOptions.Place`).
    pub fn launch_placed(&mut self, title: String, settings: ConnectionSettings, password: Option<String>, connection: Option<Uuid>, place: Option<u8>) -> Result<(), String> {
        self.launch_place = place;
        let r = self.launch(title, settings, password, connection);
        self.launch_place = None;
        r
    }

    /// Användarens id i miljön (tabellen `Users`; nil i lokala miljöer och filmiljöer).
    pub fn user_id(&self) -> Uuid {
        crate::rights::current_user(&self.snapshot).user_id
    }

    /// Effektiva anslutningsinställningar för den inloggade användaren.
    pub fn effective_settings(&self, id: Uuid) -> Option<ConnectionSettings> {
        self.snapshot.effective_connection(id, self.user_id()).map(|e| e.settings)
    }

    pub fn request_password(&mut self, title: String, settings: ConnectionSettings, connection: Option<Uuid>) -> PasswordRequest {
        self.next_request += 1;
        let req = PasswordRequest {
            request_id: self.next_request,
            title: title.clone(),
            username: settings.username.clone(),
            host: settings.host.clone(),
            protocol: settings.protocol,
        };
        self.pending.insert(self.next_request, PendingConnect { title, settings, connection, script_reply: None, place: None });
        req
    }

    /// Fortsätter en anslutning som väntade på lösenord.
    pub fn continue_with_password(&mut self, request_id: u64, username: Option<String>, password: String) -> Result<(), String> {
        let mut p = self.pending.remove(&request_id).ok_or("Anslutningen väntar inte längre")?;
        if let Some(u) = username.filter(|u| !u.is_empty()) {
            p.settings.username = Some(u);
        }
        let before: std::collections::HashSet<SessionId> = self.terminals.keys().copied().collect();
        let result = self.launch_placed(p.title, p.settings, Some(password), p.connection, p.place);
        // Ett väntande skript får terminalfliken (eller felet) som svar.
        if let Some(reply) = p.script_reply {
            let sid = self.terminals.keys().copied().find(|k| !before.contains(k));
            let _ = reply.send(match &result {
                Ok(()) => sid.ok_or_else(|| "Ingen terminalflik öppnades".to_string()),
                Err(e) => Err(e.clone()),
            });
        }
        result
    }

    /// Användaren avbröt en lösenordsfråga.
    pub fn cancel_password(&mut self, request_id: u64) {
        if let Some(p) = self.pending.remove(&request_id)
            && let Some(reply) = p.script_reply
        {
            let _ = reply.send(Err("Inloggningen avbröts".into()));
        }
    }

    /// Snabbanslutning (`användare@värd:port`, `telnet://…`, `COM3`, `cmd` …).
    pub fn quick_connect(&mut self, text: &str) -> Result<Option<PasswordRequest>, String> {
        self.require_global(remotish_core::security::QUICK_CONNECT, "använda snabbanslutning")?;
        let settings = parse_quick_connect(text).ok_or("Okänd adress. Exempel: admin@router:22, telnet://switch, rdp://server, COM3")?;
        // Snabbanslutningen utgår från Default-sessionen (crt_ui.rs).
        let settings = crate::crt_ui::with_default_session(&self.data_dir, settings);
        let title = text.trim().to_string();
        if needs_password(&settings) {
            return Ok(Some(self.request_password(title, settings, None)));
        }
        self.launch(title, settings, None, None)?;
        Ok(None)
    }

    /// Startar program före/efter, loggar historik och startar sessionen.
    pub fn launch(&mut self, title: String, settings: ConnectionSettings, password: Option<String>, connection: Option<Uuid>) -> Result<(), String> {
        // Ett program före anslutningen som ska vänta tills det avslutats körs i en egen tråd, så
        // att gränssnittet och övriga sessioner inte står still medan det körs (se extapps.rs).
        if self.pre_start_waits(&settings) && self.this.upgrade().is_some() {
            return self.launch_after_waiting_app(title, settings, password, connection);
        }
        // Program före/efter och anslutningshistorik: se extapps.rs.
        let item = self.before_connect(connection, &settings, password.as_deref());
        let after = settings.clone();
        self.start(title, settings, password.clone(), connection)?;
        self.after_connect(item.as_ref(), &after, password.as_deref());
        Ok(())
    }

    /// Startar en session. Returnerar sessionens id om den visas i en flik.
    pub fn start(&mut self, title: String, settings: ConnectionSettings, password: Option<String>, connection: Option<Uuid>) -> Result<Option<SessionId>, String> {
        let r = self.start_session(title, settings, password, connection);
        // "Connect in Separate Window" (`ConnectionOptions.Place` 1): sessionen får ett eget fönster.
        if let (Ok(Some(sid)), Some(1)) = (&r, self.launch_place) {
            self.open_session_window(*sid);
        }
        r
    }

    fn start_session(&mut self, title: String, settings: ConnectionSettings, password: Option<String>, connection: Option<Uuid>) -> Result<Option<SessionId>, String> {
        match settings.protocol {
            Protocol::Http => {
                let url = settings.url.clone().unwrap_or_else(|| format!("https://{}", settings.host));
                std::process::Command::new("cmd").args(["/C", "start", "", &url]).spawn().map_err(|e| format!("Kunde inte öppna {url}: {e}"))?;
                self.set_status(format!("Öppnade {url}"));
                Ok(None)
            }
            Protocol::Sftp => self.start_sftp(title, settings, password, connection),
            p if remotish_session::is_terminal_protocol(p) => self.start_terminal(title, settings, password, connection, None),
            Protocol::Rdp | Protocol::FreeRdp | Protocol::Vnc => self.start_remote(title, settings, password, connection),
            p => Err(format!("{} stöds ännu inte i det nya gränssnittet", p.label())),
        }
    }

    /// Löser upp anslutningens hopp-värd (och dess hopp-värdar) till anslutningsparametrar.
    pub fn jump_params(&self, settings: &ConnectionSettings) -> Option<Box<ConnectParams>> {
        let mut chain = Vec::new();
        let mut next = settings.jump_host;
        while let Some(id) = next {
            if chain.iter().any(|(i, _)| *i == id) || chain.len() >= 8 {
                break;
            }
            let mut s = self.effective_settings(id)?;
            let mut password = None;
            if let Some(cred) = s.credential_id.and_then(|c| self.snapshot.effective_credential(c, self.user_id())) {
                if s.username.as_deref().is_none_or(str::is_empty) {
                    s.username = Some(cred.username.clone());
                }
                password = cred.protected_password.as_deref().and_then(|p| secret::unprotect_password(p).ok());
            }
            next = s.jump_host;
            chain.push((id, (s, password)));
        }
        let mut result: Option<Box<ConnectParams>> = None;
        for (_, (s, password)) in chain.into_iter().rev() {
            result = Some(Box::new(ConnectParams { cols: s.terminal.cols, rows: s.terminal.rows, settings: s, password, passphrase: None, known_hosts: self.known_hosts.clone(), jump: result, hooks: Default::default() }));
        }
        result
    }

    // ---------- terminaler ----------

    pub fn attach(&mut self, sid: SessionId, channel: Channel<InvokeResponseBody>) -> Result<(), String> {
        let t = self.terminals.get_mut(&sid).ok_or("Sessionen finns inte")?;
        let pending = std::mem::take(&mut t.pending);
        if !pending.is_empty() {
            let _ = channel.send(InvokeResponseBody::Raw(pending));
        }
        t.channel = Some(channel);
        Ok(())
    }

    pub fn input(&mut self, sid: SessionId, data: &[u8]) {
        if self.terminals.get(&sid).is_some_and(|t| !t.closed) {
            // Lås, kodning, backsteg/radslut, lokalt eko och skriptinspelning (term_options.rs).
            let Some(data) = self.term_ext_input(sid, data) else { return };
            self.sessions.send(&SendTarget::One(sid), &data);
        }
    }

    pub fn resize(&mut self, sid: SessionId, cols: u16, rows: u16) {
        if let Some(t) = self.terminals.get_mut(&sid) {
            t.term.resize(cols, rows);
        }
        if let Some(s) = self.sessions.get(sid) {
            s.handle.resize(cols, rows);
        }
    }

    pub fn close_session(&mut self, sid: SessionId) {
        let conn = self.session_info_inner(sid).and_then(|i| i.connection);
        self.close_remote(sid);
        self.close_sftp(sid);
        self.sessions.close(sid);
        self.terminals.remove(&sid);
        self.close_session_window(sid);
        if let Some(conn) = conn {
            self.connection_closed(conn);
        }
    }

    /// Hämtar data från sessionerna och skickar vidare. Anropas av pumptråden.
    pub fn pump(&mut self) {
        self.remote_pump();
        self.zmodem_tick();
        self.sftp_pump();
        self.tftp_pump();
        self.scripts_pump();
        self.term_ext_tick();
        use remotish_session::SessionEvent;
        for (sid, ev) in self.sessions.poll() {
            if !self.terminals.contains_key(&sid) {
                continue;
            }
            match ev {
                SessionEvent::Data(d) => {
                    // X/Ymodem och Kermit tar all data medan en överföring pågår (term_options.rs).
                    if self.xfer_filter(sid, &d) {
                        continue;
                    }
                    // ZMODEM: protokolldata går till överföringen, resten till terminalen.
                    let d = self.zmodem_filter(sid, &d);
                    if d.is_empty() {
                        continue;
                    }
                    // Rålogg, svar på ENQ och teckenkodning (term_options.rs).
                    let d = self.term_ext_data(sid, d);
                    let Some(tab) = self.terminals.get_mut(&sid) else { continue };
                    tab.term.feed(&d);
                    tab.output(&d);
                    // Wyse 60-sidbyte: webbvyn ritas om från backendens sparade sida (emulation.rs).
                    if tab.term.take_page_switched() {
                        let repaint = tab.term.repaint();
                        tab.output(&repaint);
                    }
                    // Webbvyns terminal svarar inte på terminalfrågor (DSR m.m.); backendens gör det.
                    let reply = tab.term.take_responses();
                    if !reply.is_empty() {
                        self.sessions.send(&SendTarget::One(sid), &reply);
                    }
                    for answer in tab.logon.feed(&String::from_utf8_lossy(&d)) {
                        self.sessions.send(&SendTarget::One(sid), answer.as_bytes());
                    }
                    self.crt_logon_check(sid);
                    self.scripts_feed(sid, &d);
                }
                SessionEvent::Status(s) => {
                    let Some(tab) = self.terminals.get_mut(&sid) else { continue };
                    tab.status = s;
                    self.emit_session(sid);
                }
                SessionEvent::Connected => {
                    let Some(tab) = self.terminals.get_mut(&sid) else { continue };
                    tab.status = "Ansluten".into();
                    tab.connected = true;
                    for answer in tab.logon.on_connected() {
                        self.sessions.send(&SendTarget::One(sid), answer.as_bytes());
                    }
                    self.term_ext_connected(sid);
                    self.emit_session(sid);
                    self.crt_logon_check(sid);
                }
                SessionEvent::Closed(err) => {
                    let Some(tab) = self.terminals.get_mut(&sid) else { continue };
                    tab.closed = true;
                    tab.connected = false;
                    tab.status = match err {
                        Some(e) => format!("Frånkopplad: {e}"),
                        None => "Frånkopplad".into(),
                    };
                    // Egen loggtext vid frånkoppling och automatisk återanslutning (term_options.rs).
                    self.term_ext_closed(sid);
                    let Some(tab) = self.terminals.get_mut(&sid) else { continue };
                    if let Some(l) = tab.term.logger_mut() {
                        let _ = l.flush();
                    }
                    let line = format!("\r\n\x1b[33m[{}]\x1b[0m\r\n", tab.status);
                    tab.term.feed(line.as_bytes());
                    tab.output(line.as_bytes());
                    let conn = tab.connection;
                    self.emit_session(sid);
                    if let Some(conn) = conn {
                        self.connection_closed(conn);
                    }
                    // Close/Clear on disconnect (crt_ui.rs).
                    self.crt_on_closed(sid);
                }
                // Bara grafiska sessioner (se remote.rs).
                SessionEvent::RemoteClipboard(_) | SessionEvent::ResizeUnsupported(..) | SessionEvent::LoggedOff => {}
            }
        }
    }
}

/// Protokoll som behöver lösenord innan anslutning om inget sparat finns.
fn needs_password(s: &ConnectionSettings) -> bool {
    // Med SSO (`CredAssignment.SSO`) loggar den inbäddade klienten in med Windows-kontot
    // (CredSSP med Windows SSPI och Restricted Admin, se tools/remotish-rdp/src/sso.rs).
    let embedded_rdp = matches!(s.protocol, Protocol::Rdp | Protocol::FreeRdp) && !s.rdp.external_client && !s.sso;
    (matches!(s.protocol, Protocol::Ssh | Protocol::Sftp | Protocol::OpenSsh | Protocol::Ssh1) && s.identity_file.is_none() && s.ssh.pkcs11_provider.as_deref().is_none_or(|p| p.trim().is_empty())) || s.protocol == Protocol::Vnc || embedded_rdp
}

#[cfg(test)]
mod tests {
    use super::*;

    /// RDP med SSO i den inbäddade klienten frågar inte efter lösenord (Windows-kontot används);
    /// mstsc och RDP utan SSO gör som förut.
    #[test]
    fn sso_needs_no_password_in_embedded_rdp() {
        let mut s = ConnectionSettings { protocol: Protocol::Rdp, host: "srv".into(), ..Default::default() };
        assert!(needs_password(&s));
        s.sso = true;
        assert!(!needs_password(&s));
        s.sso = false;
        s.rdp.external_client = true;
        assert!(!needs_password(&s));
        assert!(needs_password(&ConnectionSettings { protocol: Protocol::Vnc, ..Default::default() }));
    }
}
