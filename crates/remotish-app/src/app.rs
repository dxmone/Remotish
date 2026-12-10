//! Huvudfönstret: miljö, navigationsträd, flikar (objekt, terminaler), kommandofönster och snabbanslutning.

use crate::editor::{EditResult, EditTarget, Editor};
use crate::smoke::Smoke;
use crate::sql_dialog::SqlDialog;
use egui_dock::tab_viewer::OnCloseResponse;
use egui_dock::{DockArea, DockState, Style, TabViewer};
use remotish_core::secret;
use remotish_core::settings::parse_quick_connect;
use remotish_core::{ConnectionSettings, ConnectionSummary, Item, NodeType, Protocol, Snapshot, Tree, TreeNode, ids};
use remotish_import::rocket::{ConnectionTarget, RocketEnvironment};
use remotish_session::manager::{SendTarget, SessionId};
use remotish_session::{ConnectParams, SessionEvent, SessionManager};
use remotish_store_local::LocalStore;
use remotish_store_rocket_sql::{RocketSqlStore, SqlTarget};
use remotish_term::Terminal;
use remotish_term::widget::{Palette, TerminalView};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};
use uuid::Uuid;

/// Resultat från bakgrundsarbete.
enum Event {
    SqlLoaded { name: String, store: Arc<tokio::sync::Mutex<RocketSqlStore>>, snapshot: Box<Snapshot> },
    SqlSaved(Result<usize, String>),
    Failed(String),
}

#[derive(Clone, PartialEq)]
pub enum Tab {
    Start,
    Item(Uuid),
    RocketEnvironments,
    Terminal(SessionId),
    Remote(SessionId),
    Sftp(SessionId),
}

/// Var miljön lagras.
pub enum Backend {
    Local { store: LocalStore, path: PathBuf },
    RocketSql { store: Arc<tokio::sync::Mutex<RocketSqlStore>> },
    RocketFile { store: remotish_store_rocket_file::RocketFileStore },
}

pub struct TermTab {
    pub term: Terminal,
    pub title: String,
    pub status: String,
    pub closed: bool,
    pub connection: Option<Uuid>,
    pub font_size: f32,
    /// Inloggningsåtgärder (vänta på text, skicka svar).
    pub logon: remotish_session::logon::LogonScript,
    /// Tangentmappning (tangentkombination → text).
    pub keymap: Vec<(String, String)>,
    /// ZMODEM-överföring (rz/sz) i sessionen.
    pub zmodem: crate::zmodem_view::ZmodemState,
}

/// Väntande anslutning som behöver lösenord innan den startas.
struct PasswordPrompt {
    title: String,
    settings: ConnectionSettings,
    connection: Option<Uuid>,
    password: String,
}

enum Dialog {
    None,
    Rename { id: Uuid, text: String },
    NewFolder { parent: Uuid, text: String },
    ConfirmDelete { id: Uuid, text: String },
}

pub struct RemotishApp {
    pub snapshot: Snapshot,
    tree: Tree,
    pub backend: Backend,
    environment: String,
    filter: String,
    selected: Option<Uuid>,
    pub dock: DockState<Tab>,
    pub status: String,
    busy: bool,
    sql_dialog: SqlDialog,
    /// Rocket-filmiljö som väntar på lösenord.
    file_prompt: Option<(PathBuf, String)>,
    editor: Option<Editor>,
    dialog: Dialog,
    prompt: Option<PasswordPrompt>,
    cut: Option<Uuid>,
    rocket_envs: Vec<RocketEnvironment>,
    pub runtime: tokio::runtime::Runtime,
    tx: Sender<Event>,
    rx: Receiver<Event>,
    pub sessions: SessionManager,
    pub terminals: HashMap<SessionId, TermTab>,
    pub remotes: HashMap<SessionId, crate::remote_view::RemoteTab>,
    next_remote: u64,
    pub sftps: HashMap<SessionId, crate::sftp_view::SftpTab>,
    pub buttons: Vec<crate::buttons::CommandButton>,
    pub sync: crate::sync_view::SyncDialogs,
    pub download_dir: PathBuf,
    pub tftp: crate::tftp_view::TftpWindow,
    /// Spela in alla grafiska sessioner automatiskt.
    pub auto_record: bool,
    variables_open: bool,
    variables_text: String,
    pub record_dir: PathBuf,
    /// Körande skript (session, körning).
    pub scripts: Vec<(SessionId, crate::script::ScriptRun)>,
    pub script_log: Vec<String>,
    /// Körande Python-skript (crt-skript-API:t).
    pub py_runs: Vec<PyRun>,
    pub py_dialogs: Vec<crate::pyhost::PyDialog>,
    pub button_bar: bool,
    buttons_editor: bool,
    buttons_path: PathBuf,
    palette: Palette,
    pub quick: String,
    pub command_window: bool,
    pub command: String,
    pub send_to_all: bool,
    pub active_terminal: Option<SessionId>,
    known_hosts: PathBuf,
    user: remotish_core::security::CurrentUser,
    smoke: Option<Smoke>,
}

pub fn data_dir() -> PathBuf {
    std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or_else(std::env::temp_dir).join("Remotish")
}

/// Ersätter `%H` med värd och `%Y`, `%M`, `%D` med datum i ett loggfilnamn.
pub fn expand_log_path(template: &str, host: &str) -> String {
    let now = chrono::Local::now();
    template
        .replace("%H", host)
        .replace("%Y", &now.format("%Y").to_string())
        .replace("%M", &now.format("%m").to_string())
        .replace("%D", &now.format("%d").to_string())
}

impl RemotishApp {
    pub fn new(_cc: &eframe::CreationContext<'_>) -> Self {
        let smoke = Smoke::from_env();
        let dir = match &smoke {
            Some(s) => s.dir.clone(),
            None => data_dir(),
        };
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("default.remotish");
        let (tx, rx) = channel();
        let (backend, snapshot, status) = match LocalStore::open(&path).and_then(|s| s.load().map(|snap| (s, snap))) {
            Ok((store, snapshot)) => (Backend::Local { store, path: path.clone() }, snapshot, format!("Öppnade {}", path.display())),
            Err(e) => {
                let store = LocalStore::in_memory().expect("SQLite i minnet");
                let snap = store.load().expect("tom miljö");
                (Backend::Local { store, path: PathBuf::new() }, snap, format!("Kunde inte öppna {}: {e} – använder tillfällig miljö", path.display()))
            }
        };
        let mut app = Self {
            tree: Tree::default(),
            snapshot,
            backend,
            environment: "Lokal".into(),
            filter: String::new(),
            selected: None,
            dock: DockState::new(vec![Tab::Start]),
            status,
            busy: false,
            sql_dialog: SqlDialog::default(),
            file_prompt: None,
            editor: None,
            dialog: Dialog::None,
            prompt: None,
            cut: None,
            rocket_envs: Vec::new(),
            runtime: tokio::runtime::Builder::new_multi_thread().worker_threads(4).enable_all().build().expect("tokio-runtime"),
            tx,
            rx,
            sessions: SessionManager::default(),
            terminals: HashMap::new(),
            remotes: HashMap::new(),
            next_remote: 0,
            sftps: HashMap::new(),
            buttons: crate::buttons::load(&dir.join("buttons.json")),
            scripts: Vec::new(),
            sync: Default::default(),
            tftp: Default::default(),
            auto_record: false,
            variables_open: false,
            variables_text: String::new(),
            record_dir: crate::zmodem_view::default_download_dir().join("Remotish-inspelningar"),
            download_dir: std::env::var_os("REMOTISH_DOWNLOAD_DIR").map(PathBuf::from).unwrap_or_else(crate::zmodem_view::default_download_dir),
            script_log: Vec::new(),
            py_runs: Vec::new(),
            py_dialogs: Vec::new(),
            button_bar: true,
            buttons_editor: false,
            buttons_path: dir.join("buttons.json"),
            palette: Palette::default(),
            quick: String::new(),
            command_window: false,
            command: String::new(),
            send_to_all: true,
            active_terminal: None,
            known_hosts: dir.join("known_hosts"),
            user: remotish_core::security::CurrentUser::windows(),
            smoke,
        };
        app.rebuild_tree();
        app
    }

    pub fn rebuild_tree(&mut self) {
        self.tree = self.snapshot.tree(Uuid::nil());
    }

    /// Sparar väntande ändringar till miljöns lagring.
    pub fn persist(&mut self) {
        self.rebuild_tree();
        match &mut self.backend {
            Backend::Local { store, .. } => {
                if let Err(e) = store.save(&mut self.snapshot) {
                    self.status = format!("Kunde inte spara: {e}");
                }
            }
            Backend::RocketFile { store } => {
                let changes = self.snapshot.take_changes();
                if changes.is_empty() {
                    return;
                }
                store.apply(&changes);
                match store.save() {
                    Ok(()) => self.status = format!("Sparade {} ändringar i Rocket-filmiljön", changes.len()),
                    Err(e) => self.status = format!("Kunde inte spara Rocket-filmiljön: {e}"),
                }
            }
            Backend::RocketSql { store } => {
                let changes = self.snapshot.take_changes();
                if changes.is_empty() {
                    return;
                }
                let store = store.clone();
                let tx = self.tx.clone();
                self.busy = true;
                self.runtime.spawn(async move {
                    let n = changes.len();
                    let res = store.lock().await.apply(&changes).await.map(|_| n).map_err(|e| e.to_string());
                    let _ = tx.send(Event::SqlSaved(res));
                });
            }
        }
    }

    fn set_environment(&mut self, name: String, backend: Backend, snapshot: Snapshot) {
        self.sessions.close_all();
        self.terminals.clear();
        self.backend = backend;
        self.snapshot = snapshot;
        self.environment = name;
        self.selected = None;
        self.cut = None;
        self.dock = DockState::new(vec![Tab::Start]);
        self.rebuild_tree();
    }

    fn open_local_file(&mut self, path: PathBuf) {
        match LocalStore::open(&path).and_then(|s| s.load().map(|snap| (s, snap))) {
            Ok((store, snapshot)) => {
                let name = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "Lokal".into());
                self.set_environment(name, Backend::Local { store, path: path.clone() }, snapshot);
                self.status = format!("Öppnade {}", path.display());
            }
            Err(e) => self.status = format!("Kunde inte öppna {}: {e}", path.display()),
        }
    }

    fn open_sql(&mut self, target: SqlTarget, ctx: &egui::Context) {
        self.busy = true;
        self.status = format!("Ansluter till {}…", target.server);
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        self.runtime.spawn(async move {
            let name = format!("{} / {}", target.server, target.database);
            let event = match RocketSqlStore::connect(&target).await {
                Ok(mut store) => match store.load().await {
                    Ok(snapshot) => Event::SqlLoaded { name, store: Arc::new(tokio::sync::Mutex::new(store)), snapshot: Box::new(snapshot) },
                    Err(e) => Event::Failed(e.to_string()),
                },
                Err(e) => Event::Failed(e.to_string()),
            };
            let _ = tx.send(event);
            ctx.request_repaint();
        });
    }

    // ---------- anslutningar ----------

    /// Ansluter till ett objekt i trädet.
    pub fn connect_item(&mut self, id: Uuid) {
        self.connect_item_as(id, None);
    }

    /// Ansluter, eventuellt med annat protokoll (t.ex. SFTP mot en SSH-anslutning).
    pub fn connect_item_as(&mut self, id: Uuid, protocol: Option<Protocol>) {
        // En favoritlänk ansluter till sitt mål.
        let Some(id) = self.snapshot.resolve_link(id) else {
            self.status = "Favoritens mål finns inte längre".into();
            return;
        };
        let Some(item) = self.snapshot.item(id).cloned() else { return };
        if item.node_type != NodeType::Connection {
            return;
        }
        let Some(mut settings) = self.snapshot.connection_settings(id) else {
            self.status = "Anslutningen saknar inställningar".into();
            return;
        };
        if let Some(p) = protocol {
            settings.protocol = p;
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
        if let Some(cred_id) = settings.credential_id {
            match self.snapshot.credential_settings(cred_id) {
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
                                self.status = format!("Kunde inte läsa sparat lösenord: {e}");
                                prompt = true;
                            }
                        },
                        _ => prompt = true,
                    }
                }
                None => self.status = "Den länkade inloggningsuppgiften finns inte längre".into(),
            }
        }
        let embedded_rdp = matches!(settings.protocol, Protocol::Rdp | Protocol::FreeRdp) && !settings.rdp.external_client;
        let needs_password = password.is_none()
            && (((settings.protocol == Protocol::Ssh || settings.protocol == Protocol::Sftp) && settings.identity_file.is_none()) || settings.protocol == Protocol::Vnc || embedded_rdp);
        if (prompt || needs_password) && (settings.protocol == Protocol::Ssh || settings.protocol == Protocol::Sftp || settings.protocol == Protocol::Vnc || embedded_rdp) {
            self.prompt = Some(PasswordPrompt { title: item.text.clone(), settings, connection: Some(id), password: String::new() });
            return;
        }
        let (pre, post) = (settings.pre_start_app, settings.post_start_app);
        if let Some(app) = pre {
            self.run_app_for(app, &item, &settings, password.as_deref());
        }
        self.log_connection(id, &item.text, &settings);
        let conn_settings = settings.clone();
        self.start(item.text.clone(), settings, password.clone(), Some(id));
        if let Some(app) = post {
            self.run_app_for(app, &item, &conn_settings, password.as_deref());
        }
    }

    /// Startar ett externt program fristående (variabler utan anslutning).
    pub fn run_app(&mut self, id: Uuid, _conn: Option<Uuid>) {
        let Some(item) = self.snapshot.item(id).cloned() else { return };
        let ctx = remotish_core::extapp::VariableContext { name: &item.text, description: item.description.as_deref().unwrap_or(""), external_id: item.external_id.as_deref().unwrap_or(""), settings: None, password: None, custom: Some(&self.snapshot.variables()) };
        self.launch_app(id, &ctx);
    }

    /// Startar ett externt program för en anslutning (före/efter), med anslutningens variabler.
    fn run_app_for(&mut self, app: Uuid, conn: &Item, settings: &ConnectionSettings, password: Option<&str>) {
        let ctx = remotish_core::extapp::VariableContext { name: &conn.text, description: conn.description.as_deref().unwrap_or(""), external_id: conn.external_id.as_deref().unwrap_or(""), settings: Some(settings), password, custom: Some(&self.snapshot.variables()) };
        self.launch_app(app, &ctx);
    }

    fn launch_app(&mut self, id: Uuid, ctx: &remotish_core::extapp::VariableContext) {
        let Some(s) = self.snapshot.ext_app_settings(id) else {
            self.status = "Programmet saknar inställningar".into();
            return;
        };
        let name = self.snapshot.item(id).map(|i| i.text.clone()).unwrap_or_default();
        self.status = match remotish_core::extapp::launch(&s, ctx) {
            Ok(Some(code)) => format!("{name} avslutades ({code})"),
            Ok(None) => format!("Startade {name}"),
            Err(e) => format!("Kunde inte starta {name}: {e}"),
        };
    }

    /// Skriver en historikpost i miljödatabasen (Logs → History) vid anslutning.
    fn log_connection(&mut self, id: Uuid, name: &str, settings: &ConnectionSettings) {
        let Backend::RocketSql { store } = &self.backend else { return };
        let store = store.clone();
        let user = std::env::var("USERNAME").unwrap_or_default();
        let computer = std::env::var("COMPUTERNAME").unwrap_or_default();
        let (name, details) = (name.to_string(), format!("Ansluten med Remotish ({}) till {}", settings.protocol.label(), settings.host));
        let tx = self.tx.clone();
        self.runtime.spawn(async move {
            if let Err(e) = store.lock().await.log_history(id, &name, &user, &computer, &details).await {
                let _ = tx.send(Event::Failed(format!("kunde inte skriva Rocket-historik: {e}")));
            }
        });
    }

    /// Lägger till en grafisk session (VNC/RDP) som flik. Id:n delas med terminalerna men
    /// ligger i ett eget intervall så att de aldrig krockar.
    pub fn add_remote(&mut self, handle: remotish_session::graphic::GraphicHandle, title: String, connection: Option<Uuid>) -> SessionId {
        self.next_remote += 1;
        let id = (1 << 40) + self.next_remote;
        self.remotes.insert(id, crate::remote_view::RemoteTab::new(handle, title, connection));
        self.open_tab(Tab::Remote(id));
        id
    }

    /// Startar en session eller extern klient.
    pub fn start(&mut self, title: String, settings: ConnectionSettings, password: Option<String>, connection: Option<Uuid>) -> Option<SessionId> {
        match settings.protocol {
            Protocol::Rdp | Protocol::FreeRdp if settings.rdp.external_client || remotish_session::rdp_helper::helper_path().is_none() => {
                match remotish_session::rdp::launch(&settings) {
                    Ok(path) => self.status = format!("Startade fjärrskrivbord i eget fönster ({})", path.display()),
                    Err(e) => self.status = format!("Kunde inte starta mstsc: {e}"),
                }
                None
            }
            Protocol::Rdp | Protocol::FreeRdp => {
                let kh = self.known_hosts.with_file_name("rdp_known_hosts");
                let handle = remotish_session::rdp_helper::spawn(self.runtime.handle(), settings, password, &kh, 1280, 800);
                Some(self.add_remote(handle, title, connection))
            }
            Protocol::Http => {
                let url = settings.url.clone().unwrap_or_else(|| format!("https://{}", settings.host));
                match std::process::Command::new("cmd").args(["/C", "start", "", &url]).spawn() {
                    Ok(_) => self.status = format!("Öppnade {url}"),
                    Err(e) => self.status = format!("Kunde inte öppna {url}: {e}"),
                }
                None
            }
            Protocol::Sftp => {
                let jump = self.jump_params(&settings);
                let params = ConnectParams { settings, password, passphrase: None, known_hosts: self.known_hosts.clone(), cols: 80, rows: 24, jump, hooks: Default::default() };
                self.next_remote += 1;
                let id = (2 << 40) + self.next_remote;
                self.sftps.insert(id, crate::sftp_view::SftpTab::open(self.runtime.handle().clone(), title, params));
                self.open_tab(Tab::Sftp(id));
                Some(id)
            }
            Protocol::Vnc => {
                let handle = remotish_session::vnc::spawn(self.runtime.handle(), settings, password);
                Some(self.add_remote(handle, title, connection))
            }
            _ => {
                let (cols, rows) = (settings.terminal.cols, settings.terminal.rows);
                let jump = self.jump_params(&settings);
                let params = ConnectParams { settings: settings.clone(), password, passphrase: None, known_hosts: self.known_hosts.clone(), cols, rows, jump, hooks: Default::default() };
                let handle = match remotish_session::spawn(self.runtime.handle(), params) {
                    Ok(h) => h,
                    Err(e) => {
                        self.status = e;
                        return None;
                    }
                };
                let sid = self.sessions.add(title.clone(), handle);
                let mut term = Terminal::with_scrollback(cols, rows, settings.terminal.scrollback);
                if let Some(template) = settings.terminal.log_file.as_deref().filter(|t| !t.is_empty()) {
                    let path = expand_log_path(template, &settings.host);
                    match remotish_term::LogWriter::create(&path, settings.terminal.log_timestamps) {
                        Ok(w) => {
                            term.set_logger(Some(w));
                        }
                        Err(e) => self.status = format!("Kunde inte öppna loggfil {path}: {e}"),
                    }
                }
                self.terminals.insert(
                    sid,
                    TermTab {
                        term,
                        title,
                        status: "Ansluter…".into(),
                        closed: false,
                        connection,
                        font_size: settings.terminal.font_size,
                        logon: remotish_session::logon::LogonScript::new(&settings.logon_actions),
                        keymap: settings.terminal.keymap.clone(),
                        zmodem: Default::default(),
                    },
                );
                self.open_tab(Tab::Terminal(sid));
                self.active_terminal = Some(sid);
                Some(sid)
            }
        }
    }

    /// Löser upp anslutningens hopp-värd (och dess hopp-värdar) till anslutningsparametrar.
    /// Inloggningsuppgifter hämtas från länkade objekt; en loop i kedjan bryts.
    pub fn jump_params(&self, settings: &ConnectionSettings) -> Option<Box<ConnectParams>> {
        let mut chain = Vec::new();
        let mut next = settings.jump_host;
        while let Some(id) = next {
            if chain.iter().any(|(i, _)| *i == id) || chain.len() >= 8 {
                break;
            }
            let mut s = self.snapshot.connection_settings(id)?;
            let mut password = None;
            if let Some(cred) = s.credential_id.and_then(|c| self.snapshot.credential_settings(c)) {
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
            result = Some(Box::new(ConnectParams {
                cols: s.terminal.cols,
                rows: s.terminal.rows,
                settings: s,
                password,
                passphrase: None,
                known_hosts: self.known_hosts.clone(),
                jump: result,
                hooks: Default::default(),
            }));
        }
        result
    }

    pub fn quick_connect(&mut self) {
        match parse_quick_connect(&self.quick) {
            Some(settings) => {
                if settings.protocol == Protocol::Ssh && settings.username.is_none() {
                    self.status = "Ange användare: användare@värd".into();
                    return;
                }
                let title = self.quick.trim().to_string();
                if settings.protocol == Protocol::Ssh {
                    self.prompt = Some(PasswordPrompt { title, settings, connection: None, password: String::new() });
                } else {
                    self.start(title, settings, None, None);
                }
            }
            None => self.status = "Okänd adress. Exempel: admin@router:22, telnet://switch, rdp://server, COM3".into(),
        }
    }

    /// Hittar eller skapar en mapp med namnet `name` direkt under `root`.
    fn sync_folder(&mut self, root: Uuid, name: &str) -> Result<Uuid, String> {
        if let Some(i) = self.snapshot.items.iter().find(|i| i.parent_id == root && i.text == name && i.node_type.is_folder()) {
            return Ok(i.id);
        }
        self.snapshot.add_folder(root, name).map_err(|e| e.to_string())
    }

    /// Tillämpar ett synkresultat (AD eller KeePass) och sparar miljön.
    pub fn apply_sync(&mut self, result: crate::sync_view::SyncResult) -> Result<remotish_sync::SyncReport, String> {
        use crate::sync_view::SyncResult;
        let report = match result {
            SyncResult::Ad(list) => {
                let list = list?;
                let name = self.sync.ad.folder_name.clone();
                let folder = self.sync_folder(ids::ROOT_CONNECTIONS, &name)?;
                let base = Some(self.sync.ad.base_dn.clone()).filter(|b| !b.is_empty());
                let opts = remotish_sync::ad::AdSyncOptions { protocol: Protocol::Rdp, ou_subfolders: self.sync.ad.ou_subfolders, base_dn: base };
                remotish_sync::ad::apply_ad_sync_with_options(&mut self.snapshot, folder, &list, &opts).map_err(|e| e.to_string())?
            }
            SyncResult::KeePass(list) => {
                let list = list?;
                let name = self.sync.keepass.folder_name.clone();
                let folder = self.sync_folder(ids::ROOT_CREDENTIALS, &name)?;
                remotish_sync::keepass::apply_vault_sync(&mut self.snapshot, folder, &list).map_err(|e| e.to_string())?
            }
        };
        self.persist();
        Ok(report)
    }

    /// Kör ett skript mot en session (Skript → Kör).
    pub fn run_script(&mut self, sid: SessionId, name: String, source: String) {
        let run = crate::script::ScriptRun::start(name.clone(), source);
        if let Some(t) = self.terminals.get(&sid) {
            run.feed("", Some(t.term.screen_text()));
        }
        self.scripts.push((sid, run));
        self.status = format!("Kör skriptet {name}");
    }

    /// Kör ett skript med crt-skript-API:t i Python eller VBScript.
    /// Språket väljs med rubriken `# $language = "…"`, annars filändelsen.
    pub fn run_python(&mut self, name: String, path: PathBuf, source: String, args: Vec<String>) {
        let (tx, rx) = channel();
        let host = Arc::new(crate::pyhost::AppHost::new(tx));
        self.refresh_py_host(&host);
        let script_tab = self.active_terminal.and_then(|sid| host.index_of(sid));
        let run = remotish_pyscript::ScriptRun::start_auto(
            remotish_pyscript::ScriptOptions { source, path, args, script_tab, ..Default::default() },
            host.clone(),
        );
        self.status = format!("Kör skriptet {name}");
        self.py_runs.push(PyRun { name, run, host, rx });
    }

    /// Uppdaterar skriptvärdens bild av flikarna (1-baserade i skripten, sorterade efter öppningsordning).
    fn refresh_py_host(&self, host: &crate::pyhost::AppHost) {
        let mut sids: Vec<SessionId> = self.terminals.keys().copied().collect();
        sids.sort();
        let tabs: Vec<crate::pyhost::TabInfo> = sids
            .iter()
            .filter_map(|sid| {
                let t = self.terminals.get(sid)?;
                Some(crate::pyhost::TabInfo {
                    sid: *sid,
                    caption: t.title.clone(),
                    connected: !t.closed && self.sessions.get(*sid).is_some_and(|s| s.connected),
                    screen: t.term.screen_text(),
                    rows: t.term.rows(),
                    cols: t.term.cols(),
                    cursor: (t.term.cursor_row() + 1, t.term.cursor_col() + 1),
                })
            })
            .collect();
        if let Some(i) = self.active_terminal.and_then(|a| tabs.iter().position(|t| t.sid == a)) {
            *host.active.lock().unwrap() = i;
        }
        *host.tabs.lock().unwrap() = tabs;
    }

    /// Utför Python-skriptens begäran och städar färdiga skript. Returnerar true om något hände.
    pub fn pump_python(&mut self, ctx: &egui::Context) -> bool {
        use crate::pyhost::{ConnectSpec, HostRequest, parse_connect_spec};
        let mut any = false;
        let runs = std::mem::take(&mut self.py_runs);
        let mut keep = Vec::new();
        for pr in runs {
            self.refresh_py_host(&pr.host);
            while let Ok(req) = pr.rx.try_recv() {
                any = true;
                match req {
                    HostRequest::Send(sid, b) => {
                        self.sessions.send(&SendTarget::One(sid), &b);
                    }
                    HostRequest::Log(m) => {
                        self.status = format!("{}: {m}", pr.name);
                        self.script_log.push(format!("{}: {m}", pr.name));
                    }
                    HostRequest::Clipboard(t) => ctx.copy_text(t),
                    HostRequest::Activate(sid) => {
                        self.active_terminal = Some(sid);
                        self.open_tab(Tab::Terminal(sid));
                    }
                    HostRequest::Disconnect(sid) => self.sessions.close(sid),
                    HostRequest::MessageBox(msg, title, buttons, reply) => self.py_dialogs.push(crate::pyhost::PyDialog::Message { title, msg, buttons, reply }),
                    HostRequest::Prompt(msg, title, value, password, reply) => self.py_dialogs.push(crate::pyhost::PyDialog::Prompt { title, msg, value, password, reply }),
                    HostRequest::Connect(spec, reply) => {
                        let before: std::collections::HashSet<SessionId> = self.terminals.keys().copied().collect();
                        let result = match parse_connect_spec(&spec) {
                            ConnectSpec::Saved(name) => {
                                let id = self.snapshot.items.iter().find(|i| i.node_type == NodeType::Connection && i.text.eq_ignore_ascii_case(&name)).map(|i| i.id);
                                match id {
                                    Some(id) => {
                                        self.connect_item(id);
                                        Ok(())
                                    }
                                    None => Err(format!("Sessionen \"{name}\" finns inte")),
                                }
                            }
                            ConnectSpec::Quick(q) => match parse_quick_connect(&q) {
                                Some(s) => {
                                    self.start(q.clone(), s, None, None);
                                    Ok(())
                                }
                                None => Err(format!("Ogiltig anslutning: {spec}")),
                            },
                        };
                        let new_sid = self.terminals.keys().copied().find(|k| !before.contains(k));
                        let status = self.status.clone();
                        let _ = reply.send(result.and_then(|_| new_sid.ok_or_else(|| format!("Kunde inte ansluta: {status}"))));
                        self.refresh_py_host(&pr.host);
                    }
                }
            }
            match pr.run.finished() {
                Some(res) => {
                    any = true;
                    let msg = match res {
                        Ok(()) => format!("Skriptet {} är klart", pr.name),
                        Err(e) => format!("Skriptet {} misslyckades: {e}", pr.name),
                    };
                    self.status = msg.clone();
                    self.script_log.push(msg);
                }
                None => keep.push(pr),
            }
        }
        keep.append(&mut self.py_runs);
        self.py_runs = keep;
        any
    }

    /// Hanterar skriptens begäran. Returnerar true om något hände.
    pub fn pump_scripts(&mut self) -> bool {
        let mut any = false;
        for (sid, run) in &mut self.scripts {
            for req in run.poll() {
                any = true;
                match req {
                    crate::script::ScriptRequest::Send(b) => {
                        self.sessions.send(&SendTarget::One(*sid), &b);
                    }
                    crate::script::ScriptRequest::SendAll(b) => {
                        self.sessions.send(&SendTarget::All, &b);
                    }
                    crate::script::ScriptRequest::Log(m) => {
                        self.status = format!("{}: {m}", run.name);
                        self.script_log.push(format!("{}: {m}", run.name));
                    }
                    crate::script::ScriptRequest::Finished(res) => {
                        let msg = match res {
                            Ok(()) => format!("Skriptet {} är klart", run.name),
                            Err(e) => format!("Skriptet {} misslyckades: {e}", run.name),
                        };
                        self.status = msg.clone();
                        self.script_log.push(msg);
                    }
                }
            }
        }
        self.scripts.retain(|(_, r)| r.finished.is_none());
        any
    }

    /// Trycker på en knapp i knappfältet. Returnerar antal sessioner som fick texten.
    pub fn press_button(&mut self, index: usize) -> usize {
        let Some(b) = self.buttons.get(index).cloned() else { return 0 };
        let target = if b.to_all {
            SendTarget::All
        } else {
            match self.active_terminal {
                Some(sid) => SendTarget::One(sid),
                None => {
                    self.status = "Ingen aktiv session".into();
                    return 0;
                }
            }
        };
        let n = self.sessions.send(&target, &crate::buttons::expand(&b.text));
        self.status = format!("{}: skickat till {n} session(er)", b.label);
        n
    }

    /// Skickar kommandofönstrets text till aktiv session eller alla.
    pub fn send_command(&mut self) {
        let text = format!("{}\r", self.command);
        let target = if self.send_to_all {
            SendTarget::All
        } else {
            match self.active_terminal {
                Some(sid) => SendTarget::One(sid),
                None => {
                    self.status = "Ingen aktiv session".into();
                    return;
                }
            }
        };
        let n = self.sessions.send(&target, text.as_bytes());
        self.status = format!("Skickade till {n} session(er)");
        self.command.clear();
    }

    /// Tar emot sessionshändelser och matar terminalerna.
    pub fn pump_sessions(&mut self) -> bool {
        for (sid, tab) in self.terminals.iter_mut() {
            let z = tab.zmodem.tick();
            if !z.to_remote.is_empty() {
                self.sessions.send(&SendTarget::One(*sid), &z.to_remote);
            }
        }
        let events = self.sessions.poll();
        let any = !events.is_empty();
        for (sid, ev) in events {
            let Some(tab) = self.terminals.get_mut(&sid) else { continue };
            match ev {
                SessionEvent::Data(d) => {
                    // ZMODEM: protokolldata går till överföringen, resten till terminalen.
                    let z = tab.zmodem.process(&d, &self.download_dir, || {
                        rfd::FileDialog::new().set_title("Välj filer att skicka (ZMODEM)").pick_files()
                    });
                    if !z.to_remote.is_empty() {
                        self.sessions.send(&SendTarget::One(sid), &z.to_remote);
                    }
                    if let Some(m) = z.messages.last() {
                        tab.status = m.clone();
                        self.status = m.clone();
                    }
                    let d = z.to_terminal;
                    if d.is_empty() {
                        continue;
                    }
                    tab.term.feed(&d);
                    if !self.py_runs.is_empty() {
                        let text = String::from_utf8_lossy(&d).into_owned();
                        for pr in &self.py_runs {
                            if let Some(i) = pr.host.index_of(sid) {
                                pr.run.feed(i, &text);
                            }
                        }
                    }
                    if self.scripts.iter().any(|(s, _)| *s == sid) {
                        let text = String::from_utf8_lossy(&d).into_owned();
                        let screen = tab.term.screen_text();
                        for (_, run) in self.scripts.iter().filter(|(s, _)| *s == sid) {
                            run.feed(&text, Some(screen.clone()));
                        }
                    }
                    let reply = tab.term.take_responses();
                    if !reply.is_empty() {
                        self.sessions.send(&SendTarget::One(sid), &reply);
                    }
                    for answer in tab.logon.feed(&String::from_utf8_lossy(&d)) {
                        self.sessions.send(&SendTarget::One(sid), answer.as_bytes());
                    }
                }
                SessionEvent::Status(s) => tab.status = s,
                SessionEvent::Connected => {
                    tab.status = "Ansluten".into();
                    for answer in tab.logon.on_connected() {
                        self.sessions.send(&SendTarget::One(sid), answer.as_bytes());
                    }
                }
                SessionEvent::Closed(err) => {
                    tab.closed = true;
                    tab.status = match err {
                        Some(e) => format!("Frånkopplad: {e}"),
                        None => "Frånkopplad".into(),
                    };
                    let line = format!("\r\n\x1b[33m[{}]\x1b[0m\r\n", tab.status);
                    tab.term.feed(line.as_bytes());
                }
                SessionEvent::RemoteClipboard(_) | SessionEvent::ResizeUnsupported(..) | SessionEvent::LoggedOff => {}
            }
        }
        any
    }

    pub fn open_tab(&mut self, tab: Tab) {
        if let Some(found) = self.dock.find_tab(&tab) {
            let _ = self.dock.set_active_tab(found);
        } else {
            self.dock.push_to_focused_leaf(tab);
        }
    }

    // ---------- import ----------

    fn import_securecrt(&mut self) {
        let start = std::env::var_os("APPDATA").map(|a| PathBuf::from(a).join("VanDyke").join("Config").join("Sessions"));
        let mut dialog = rfd::FileDialog::new().set_title("Välj SecureCRT:s sessionskatalog");
        if let Some(dir) = start.filter(|d| d.exists()) {
            dialog = dialog.set_directory(dir);
        }
        let Some(dir) = dialog.pick_folder() else { return };
        match remotish_import::securecrt::import_dir(&dir) {
            Ok(conns) => self.import(conns, "SecureCRT"),
            Err(e) => self.status = format!("Import misslyckades: {e}"),
        }
    }

    fn import_rdp(&mut self) {
        let Some(files) = rfd::FileDialog::new().add_filter("RDP-fil", &["rdp"]).pick_files() else { return };
        let mut conns = Vec::new();
        for f in &files {
            match remotish_import::rdp::import_file(f) {
                Ok(c) => conns.push(c),
                Err(e) => {
                    self.status = format!("Import misslyckades: {e}");
                    return;
                }
            }
        }
        self.import(conns, "RDP-filer");
    }

    pub fn import(&mut self, conns: Vec<remotish_import::ImportedConnection>, folder_name: &str) {
        let folder = self
            .snapshot
            .items
            .iter()
            .find(|i| i.parent_id == ids::ROOT_CONNECTIONS && i.text == folder_name && i.node_type.is_folder())
            .map(|i| i.id);
        let folder = match folder {
            Some(f) => f,
            None => match self.snapshot.add_folder(ids::ROOT_CONNECTIONS, folder_name) {
                Ok(f) => f,
                Err(e) => {
                    self.status = e.to_string();
                    return;
                }
            },
        };
        match remotish_import::into_snapshot(&conns, folder, &mut self.snapshot) {
            Ok(n) => {
                self.persist();
                self.status = format!("Importerade {n} anslutningar till {folder_name} (utan lösenord)");
            }
            Err(e) => self.status = format!("Import misslyckades: {e}"),
        }
    }

    fn load_rocket_environments(&mut self) {
        match remotish_import::rocket::default_environments_path() {
            Some(p) if p.exists() => match remotish_import::rocket::read_environments(&p) {
                Ok(envs) => {
                    self.rocket_envs = envs;
                    self.open_tab(Tab::RocketEnvironments);
                }
                Err(e) => self.status = e.to_string(),
            },
            _ => self.status = "Hittade ingen Rocket-miljölista för den här användaren".into(),
        }
    }

    // ---------- redigering ----------

    pub fn apply_edit(&mut self, result: EditResult) -> Result<Uuid, String> {
        let r = (|| -> remotish_core::Result<Uuid> {
            match result {
                EditResult::Connection { id: Some(id), name, description, settings, .. } => {
                    self.snapshot.rename(id, &name)?;
                    self.snapshot.set_description(id, Some(description))?;
                    self.snapshot.set_connection_settings(id, &settings)?;
                    Ok(id)
                }
                EditResult::Connection { id: None, parent, name, description, settings } => {
                    let id = self.snapshot.add_connection(parent, &name, &settings)?;
                    self.snapshot.set_description(id, Some(description))?;
                    Ok(id)
                }
                EditResult::Application { id: Some(id), name, settings, .. } => {
                    self.snapshot.rename(id, &name)?;
                    self.snapshot.set_ext_app_settings(id, &settings)?;
                    Ok(id)
                }
                EditResult::Application { id: None, parent, name, settings } => self.snapshot.add_application(parent, &name, &settings),
                EditResult::Credential { id, parent, name, mut settings, new_password } => {
                    if let Some(p) = new_password {
                        settings.protected_password = Some(secret::protect_password(&p)?);
                    }
                    match id {
                        Some(id) => {
                            self.snapshot.rename(id, &name)?;
                            self.snapshot.set_credential_settings(id, &settings)?;
                            Ok(id)
                        }
                        None => self.snapshot.add_credential(parent, &name, &settings),
                    }
                }
            }
        })();
        match r {
            Ok(id) => {
                self.persist();
                Ok(id)
            }
            Err(e) => Err(e.to_string()),
        }
    }

    fn run_dialog(&mut self, ctx: &egui::Context) {
        let mut close = false;
        let mut action: Option<DialogAction> = None;
        match &mut self.dialog {
            Dialog::None => {}
            Dialog::Rename { id, text } => {
                egui::Window::new("Byt namn").collapsible(false).resizable(false).show(ctx, |ui| {
                    let r = ui.text_edit_singleline(text);
                    r.request_focus();
                    ui.horizontal(|ui| {
                        if ui.button("OK").clicked() || (r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter))) {
                            let (id, text) = (*id, text.clone());
                            action = Some(Box::new(move |app: &mut Self| app.snapshot.rename(id, &text)));
                        }
                        if ui.button("Avbryt").clicked() {
                            close = true;
                        }
                    });
                });
            }
            Dialog::NewFolder { parent, text } => {
                egui::Window::new("Ny mapp").collapsible(false).resizable(false).show(ctx, |ui| {
                    let r = ui.text_edit_singleline(text);
                    r.request_focus();
                    ui.horizontal(|ui| {
                        if ui.button("Skapa").clicked() || (r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter))) {
                            let (parent, text) = (*parent, text.clone());
                            action = Some(Box::new(move |app: &mut Self| app.snapshot.add_folder(parent, &text).map(|_| ())));
                        }
                        if ui.button("Avbryt").clicked() {
                            close = true;
                        }
                    });
                });
            }
            Dialog::ConfirmDelete { id, text } => {
                egui::Window::new("Ta bort").collapsible(false).resizable(false).show(ctx, |ui| {
                    ui.label(format!("Ta bort \"{text}\" och allt under?"));
                    ui.horizontal(|ui| {
                        if ui.button("Ta bort").clicked() {
                            let id = *id;
                            action = Some(Box::new(move |app: &mut Self| app.snapshot.delete(id).map(|_| ())));
                        }
                        if ui.button("Avbryt").clicked() {
                            close = true;
                        }
                    });
                });
            }
        }
        if let Some(a) = action {
            match a(self) {
                Ok(()) => self.persist(),
                Err(e) => self.status = e.to_string(),
            }
            close = true;
        }
        if close {
            self.dialog = Dialog::None;
        }
    }

    /// Öppnar en Rocket-filmiljö med dess miljölösenord.
    pub fn open_rocket_file(&mut self, path: PathBuf, password: &str) -> Result<(), String> {
        let store = remotish_store_rocket_file::RocketFileStore::open(&path, password).map_err(|e| e.to_string())?;
        let snapshot = store.load();
        let n = snapshot.items.len();
        let name = path.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        self.set_environment(format!("Rocket: {name}"), Backend::RocketFile { store }, snapshot);
        self.status = format!("Öppnade Rocket-filmiljön {}: {n} objekt", path.display());
        Ok(())
    }

    fn run_file_prompt(&mut self, ctx: &egui::Context) {
        let Some((path, password)) = &mut self.file_prompt else { return };
        let mut go = false;
        let mut cancel = false;
        egui::Window::new("Öppna Rocket-filmiljö").collapsible(false).resizable(false).show(ctx, |ui| {
            ui.label(path.display().to_string());
            ui.label("Miljölösenord:");
            let r = ui.add(egui::TextEdit::singleline(password).password(true));
            r.request_focus();
            if r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                go = true;
            }
            ui.horizontal(|ui| {
                go |= ui.button("Öppna").clicked();
                cancel = ui.button("Avbryt").clicked();
            });
        });
        if go {
            let (path, password) = self.file_prompt.take().unwrap();
            if let Err(e) = self.open_rocket_file(path.clone(), &password) {
                self.status = e;
                self.file_prompt = Some((path, String::new()));
            }
        } else if cancel {
            self.file_prompt = None;
        }
    }

    fn run_prompt(&mut self, ctx: &egui::Context) {
        let Some(p) = &mut self.prompt else { return };
        let mut go = false;
        let mut cancel = false;
        egui::Window::new(format!("Lösenord för {}", p.title)).collapsible(false).resizable(false).show(ctx, |ui| {
            ui.label(format!("{}@{}", p.settings.username.as_deref().unwrap_or(""), p.settings.host));
            let r = ui.add(egui::TextEdit::singleline(&mut p.password).password(true));
            r.request_focus();
            if r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                go = true;
            }
            ui.horizontal(|ui| {
                go |= ui.button("Anslut").clicked();
                cancel = ui.button("Avbryt").clicked();
            });
        });
        if go {
            let p = self.prompt.take().unwrap();
            let password = Some(p.password).filter(|s| !s.is_empty());
            self.start(p.title, p.settings, password, p.connection);
        } else if cancel {
            self.prompt = None;
        }
    }

    // ---------- UI ----------

    fn menu_bar(&mut self, ui: &mut egui::Ui) {
        egui::MenuBar::new().ui(ui, |ui| {
            ui.menu_button("Miljö", |ui| {
                if ui.button("Öppna lokal miljöfil…").clicked() {
                    if let Some(p) = rfd::FileDialog::new().add_filter("Remotish-miljö", &["remotish"]).pick_file() {
                        self.open_local_file(p);
                    }
                    ui.close();
                }
                if ui.button("Ny lokal miljöfil…").clicked() {
                    if let Some(p) = rfd::FileDialog::new().add_filter("Remotish-miljö", &["remotish"]).set_file_name("miljö.remotish").save_file() {
                        self.open_local_file(p);
                    }
                    ui.close();
                }
                if ui.button("Standardmiljö").clicked() {
                    self.open_local_file(data_dir().join("default.remotish"));
                    ui.close();
                }
                ui.separator();
                if ui.button("Öppna Rocket-filmiljö (settings.json / .rde)…").clicked() {
                    if let Some(p) = rfd::FileDialog::new().add_filter("Rocket-miljö", &["json", "rde"]).pick_file() {
                        self.file_prompt = Some((p, String::new()));
                    }
                    ui.close();
                }
                if ui.button("Öppna Rocket-miljö på SQL Server…").clicked() {
                    self.sql_dialog.open = true;
                    ui.close();
                }
                if ui.button("Visa Rocket-miljöer på den här datorn").clicked() {
                    self.load_rocket_environments();
                    ui.close();
                }
            });
            ui.menu_button("Importera", |ui| {
                if ui.button("SecureCRT-sessioner…").clicked() {
                    self.import_securecrt();
                    ui.close();
                }
                if ui.button(".rdp-filer…").clicked() {
                    self.import_rdp();
                    ui.close();
                }
            });
            ui.menu_button("Visa", |ui| {
                if ui.checkbox(&mut self.command_window, "Kommandofönster").clicked() {
                    ui.close();
                }
                if ui.checkbox(&mut self.button_bar, "Knappfält").clicked() {
                    ui.close();
                }
                if ui.button("Redigera knappar…").clicked() {
                    self.buttons_editor = true;
                    ui.close();
                }
                if ui.button("Startsida").clicked() {
                    self.open_tab(Tab::Start);
                    ui.close();
                }
            });
            ui.menu_button("Synk", |ui| {
                if ui.button("Från Active Directory…").clicked() {
                    self.sync.ad.open = true;
                    ui.close();
                }
                if ui.button("Från KeePass…").clicked() {
                    self.sync.keepass.open = true;
                    ui.close();
                }
            });
            ui.menu_button("Skript", |ui| {
                if ui.button("Kör skript…").clicked() {
                    match self.active_terminal {
                        Some(sid) => {
                            if let Some(p) = rfd::FileDialog::new().add_filter("Skript (Python, VBScript, Rhai)", &["py", "vbs", "rhai"]).pick_file() {
                                let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                                match std::fs::read_to_string(&p) {
                                    // Skript (Python/VBScript) körs med crt-skript-API:t.
                                    Ok(src) if remotish_pyscript::ScriptLanguage::detect(&src, &p).is_some() => {
                                        self.run_python(name, p.clone(), src, Vec::new());
                                    }
                                    Ok(src) => self.run_script(sid, name, src),
                                    Err(e) => self.status = format!("Kunde inte läsa skriptet: {e}"),
                                }
                            }
                        }
                        None => self.status = "Välj en terminalflik först".into(),
                    }
                    ui.close();
                }
                if ui.add_enabled(!self.scripts.is_empty() || !self.py_runs.is_empty(), egui::Button::new("Stoppa skript")).clicked() {
                    for pr in &self.py_runs {
                        pr.run.stop();
                    }
                    for (_, r) in &self.scripts {
                        r.stop();
                    }
                    ui.close();
                }
            });
            ui.menu_button("Session", |ui| {
                if ui.button("Lokalt skal").clicked() {
                    let s = ConnectionSettings { protocol: Protocol::LocalShell, ..Default::default() };
                    self.start("Lokalt skal".into(), s, None, None);
                    ui.close();
                }
                if ui.button("Avbryt ZMODEM-överföring").clicked() {
                    if let Some(sid) = self.active_terminal
                        && let Some(t) = self.terminals.get_mut(&sid)
                    {
                        let bytes = t.zmodem.cancel();
                        self.sessions.send(&SendTarget::One(sid), &bytes);
                        self.status = "ZMODEM avbruten".into();
                    }
                    ui.close();
                }
                ui.checkbox(&mut self.auto_record, "Spela in RDP/VNC automatiskt");
                if ui.button("Variabler…").clicked() {
                    self.variables_text = self.snapshot.variables().iter().map(|(k, v)| format!("{k} = {v}")).collect::<Vec<_>>().join("
");
                    self.variables_open = true;
                    ui.close();
                }
                if ui.button("TFTP-server…").clicked() {
                    self.tftp.open = true;
                    ui.close();
                }
                if ui.button("Stäng alla sessioner").clicked() {
                    self.sessions.close_all();
                    ui.close();
                }
            });
            ui.separator();
            ui.label("Snabbanslut:");
            let r = ui.add(egui::TextEdit::singleline(&mut self.quick).hint_text("admin@router:22, rdp://server, COM3").desired_width(260.0));
            if (r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter))) || ui.button("Anslut").clicked() {
                self.quick_connect();
            }
        });
    }

    fn navigation(&mut self, ui: &mut egui::Ui) {
        ui.heading("Navigation");
        ui.add(egui::TextEdit::singleline(&mut self.filter).hint_text("Sök namn, värd, användare…").desired_width(f32::INFINITY));
        ui.separator();
        let mut actions = Vec::new();
        egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            if self.filter.trim().is_empty() {
                for node in &self.tree.roots {
                    tree_ui(ui, node, self.selected, self.cut.is_some(), &mut actions);
                }
            } else {
                for item in self.snapshot.search(&self.filter) {
                    let r = ui.selectable_label(self.selected == Some(item.id), label(item));
                    item_interactions(&r, item, self.cut.is_some(), &mut actions);
                }
            }
        });
        for a in actions {
            self.nav_action(a);
        }
    }

    fn nav_action(&mut self, a: NavAction) {
        match a {
            NavAction::Select(id) => {
                self.selected = Some(id);
                self.open_tab(Tab::Item(id));
            }
            NavAction::Connect(id) => {
                self.selected = Some(id);
                self.connect_item(id);
            }
            NavAction::NewFolder(parent) => self.dialog = Dialog::NewFolder { parent, text: "Ny mapp".into() },
            NavAction::NewConnection(parent) => self.editor = Some(Editor::new(EditTarget::NewConnection { parent }, &self.snapshot)),
            NavAction::NewCredential(parent) => self.editor = Some(Editor::new(EditTarget::NewCredential { parent }, &self.snapshot)),
            NavAction::Properties(id) => {
                let target = match self.snapshot.item(id).map(|i| i.node_type) {
                    Some(NodeType::Credential) => EditTarget::Credential(id),
                    Some(NodeType::Application) => EditTarget::Application(id),
                    _ => EditTarget::Connection(id),
                };
                self.editor = Some(Editor::new(target, &self.snapshot));
            }
            NavAction::Rename(id) => {
                let text = self.snapshot.item(id).map(|i| i.text.clone()).unwrap_or_default();
                self.dialog = Dialog::Rename { id, text };
            }
            NavAction::Delete(id) => {
                let text = self.snapshot.item(id).map(|i| i.text.clone()).unwrap_or_default();
                self.dialog = Dialog::ConfirmDelete { id, text };
            }
            NavAction::OpenSftp(id) => self.connect_item_as(id, Some(Protocol::Sftp)),
            NavAction::NewApplication(parent) => self.editor = Some(Editor::new(EditTarget::NewApplication { parent }, &self.snapshot)),
            NavAction::RunApp(id) => self.run_app(id, None),
            NavAction::AddFavorite(id) => match self.snapshot.add_favorite(id) {
                Ok(_) => {
                    self.persist();
                    self.status = "Tillagd i favoriter".into();
                }
                Err(e) => self.status = e.to_string(),
            },
            NavAction::Cut(id) => {
                self.cut = Some(id);
                self.status = "Välj en mapp och Klistra in för att flytta".into();
            }
            NavAction::Paste(folder) => {
                if let Some(id) = self.cut.take() {
                    match self.snapshot.move_item(id, folder) {
                        Ok(()) => self.persist(),
                        Err(e) => self.status = e.to_string(),
                    }
                }
            }
        }
    }

    fn command_panel(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.label("Kommando:");
            let r = ui.add(egui::TextEdit::singleline(&mut self.command).desired_width(ui.available_width() - 260.0).hint_text("Skickas med Enter"));
            if r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                self.send_command();
                r.request_focus();
            }
            egui::ComboBox::from_id_salt("send-target")
                .selected_text(if self.send_to_all { "Alla sessioner" } else { "Aktiv session" })
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut self.send_to_all, true, "Alla sessioner");
                    ui.selectable_value(&mut self.send_to_all, false, "Aktiv session");
                });
            if ui.button("Skicka").clicked() {
                self.send_command();
            }
        });
    }
}

/// Åtgärd från en dialog som körs mot appen när dialogen stängs.
type DialogAction = Box<dyn FnOnce(&mut RemotishApp) -> remotish_core::Result<()>>;

/// Inmatning från en terminalflik: session, data att skicka och eventuell ny storlek.
type TermIo = (SessionId, Vec<u8>, Option<(u16, u16)>);

/// Ett körande skript (Python eller VBScript) med sin värd och begärandekö.
pub struct PyRun {
    pub name: String,
    pub run: remotish_pyscript::ScriptRun,
    pub host: Arc<crate::pyhost::AppHost>,
    rx: Receiver<crate::pyhost::HostRequest>,
}

pub enum NavAction {
    Select(Uuid),
    Connect(Uuid),
    NewFolder(Uuid),
    NewConnection(Uuid),
    NewCredential(Uuid),
    Properties(Uuid),
    Rename(Uuid),
    Delete(Uuid),
    Cut(Uuid),
    AddFavorite(Uuid),
    OpenSftp(Uuid),
    NewApplication(Uuid),
    RunApp(Uuid),
    Paste(Uuid),
}

fn item_interactions(r: &egui::Response, item: &Item, can_paste: bool, actions: &mut Vec<NavAction>) {
    if r.clicked() {
        actions.push(NavAction::Select(item.id));
    }
    if r.double_clicked() && item.node_type == NodeType::Application {
        actions.push(NavAction::RunApp(item.id));
    }
    if r.double_clicked() && matches!(item.node_type, NodeType::Connection | NodeType::FavoritesLink) {
        actions.push(NavAction::Connect(item.id));
    }
    let id = item.id;
    let is_root = item.parent_id.is_nil();
    let folder = item.node_type.is_folder();
    r.context_menu(|ui| {
        if item.node_type == NodeType::FavoritesLink && ui.button("Anslut").clicked() {
            actions.push(NavAction::Connect(id));
        }
        if item.node_type == NodeType::Connection && ui.button("Anslut").clicked() {
            actions.push(NavAction::Connect(id));
        }
        if item.node_type == NodeType::Connection && ui.button("Öppna SFTP").clicked() {
            actions.push(NavAction::OpenSftp(id));
        }
        if item.node_type == NodeType::Connection && ui.button("Lägg till i favoriter").clicked() {
            actions.push(NavAction::AddFavorite(id));
        }
        if folder {
            if ui.button("Ny mapp…").clicked() {
                actions.push(NavAction::NewFolder(id));
            }
            match item.node_type {
                NodeType::FolderCredentials => {
                    if ui.button("Ny inloggningsuppgift…").clicked() {
                        actions.push(NavAction::NewCredential(id));
                    }
                }
                NodeType::FolderConnections if ui.button("Ny anslutning…").clicked() => {
                    actions.push(NavAction::NewConnection(id));
                }
                NodeType::FolderApplications if ui.button("Nytt externt program…").clicked() => {
                    actions.push(NavAction::NewApplication(id));
                }
                _ => {}
            }
            if can_paste && ui.button("Klistra in (flytta hit)").clicked() {
                actions.push(NavAction::Paste(id));
            }
        }
        if item.node_type == NodeType::Application && ui.button("Starta").clicked() {
            actions.push(NavAction::RunApp(id));
        }
        if matches!(item.node_type, NodeType::Connection | NodeType::Credential | NodeType::Application) && ui.button("Egenskaper…").clicked() {
            actions.push(NavAction::Properties(id));
        }
        if !is_root {
            ui.separator();
            if ui.button("Byt namn…").clicked() {
                actions.push(NavAction::Rename(id));
            }
            if ui.button("Klipp ut").clicked() {
                actions.push(NavAction::Cut(id));
            }
            if ui.button("Ta bort…").clicked() {
                actions.push(NavAction::Delete(id));
            }
        }
    });
}

fn tree_ui(ui: &mut egui::Ui, node: &TreeNode, selected: Option<Uuid>, can_paste: bool, actions: &mut Vec<NavAction>) {
    if node.item.node_type.is_folder() {
        let resp = egui::CollapsingHeader::new(label(&node.item))
            .id_salt(node.item.id)
            .default_open(node.item.parent_id.is_nil())
            .show(ui, |ui| {
                for child in &node.children {
                    tree_ui(ui, child, selected, can_paste, actions);
                }
            });
        item_interactions(&resp.header_response, &node.item, can_paste, actions);
    } else {
        let r = ui.selectable_label(selected == Some(node.item.id), label(&node.item));
        item_interactions(&r, &node.item, can_paste, actions);
    }
}

fn icon(t: NodeType) -> &'static str {
    match t {
        NodeType::FolderConnections | NodeType::FolderApplications | NodeType::FolderCredentials => "📁",
        NodeType::FolderFavorites | NodeType::FavoritesLink => "⭐",
        NodeType::Connection | NodeType::Session => "🖥",
        NodeType::Credential => "🔑",
        NodeType::KeyFile => "🗝",
        NodeType::Application => "▶",
        NodeType::FolderLayouts | NodeType::Layout => "▦",
        NodeType::FolderViews | NodeType::View => "👁",
        _ => "•",
    }
}

fn label(item: &Item) -> String {
    format!("{} {}", icon(item.node_type), item.text)
}

struct Viewer<'a> {
    snapshot: &'a Snapshot,
    user: &'a remotish_core::security::CurrentUser,
    rocket_envs: &'a [RocketEnvironment],
    terminals: &'a mut HashMap<SessionId, TermTab>,
    remotes: &'a mut HashMap<SessionId, crate::remote_view::RemoteTab>,
    sftps: &'a mut HashMap<SessionId, crate::sftp_view::SftpTab>,
    palette: &'a Palette,
    open_sql: &'a mut Option<String>,
    open_file: &'a mut Option<String>,
    connect: &'a mut Option<Uuid>,
    /// (session, data att skicka, ny storlek)
    io: &'a mut Vec<TermIo>,
    closed: &'a mut Vec<SessionId>,
    active: &'a mut Option<SessionId>,
}

impl TabViewer for Viewer<'_> {
    type Tab = Tab;

    fn id(&mut self, tab: &mut Tab) -> egui::Id {
        match tab {
            Tab::Start => egui::Id::unique("tab-start"),
            Tab::RocketEnvironments => egui::Id::unique("tab-rocket-envs"),
            Tab::Item(id) => egui::Id::unique(("tab-item", *id)),
            Tab::Terminal(sid) => egui::Id::unique(("tab-term", *sid)),
            Tab::Remote(id) => egui::Id::unique(("tab-remote", *id)),
            Tab::Sftp(id) => egui::Id::unique(("tab-sftp", *id)),
        }
    }

    fn title(&mut self, tab: &mut Tab) -> egui::WidgetText {
        match tab {
            Tab::Start => "Start".into(),
            Tab::RocketEnvironments => "Rocket-miljöer".into(),
            Tab::Item(id) => self.snapshot.item(*id).map(|i| i.text.clone()).unwrap_or_else(|| "?".into()).into(),
            Tab::Terminal(sid) => match self.terminals.get(sid) {
                Some(t) if t.closed => format!("⏹ {}", t.title).into(),
                Some(t) => format!("▶ {}", t.title).into(),
                None => "Session".into(),
            },
            Tab::Sftp(id) => format!("📂 {}", self.sftps.get(id).map(|s| s.title.as_str()).unwrap_or("SFTP")).into(),
            Tab::Remote(id) => match self.remotes.get(id) {
                Some(t) if t.closed => format!("⏹ {}", t.title).into(),
                Some(t) => format!("🖵 {}", t.title).into(),
                None => "Fjärrskrivbord".into(),
            },
        }
    }

    fn on_close(&mut self, tab: &mut Tab) -> OnCloseResponse {
        if let Tab::Terminal(sid) | Tab::Remote(sid) | Tab::Sftp(sid) = tab {
            self.closed.push(*sid);
        }
        OnCloseResponse::Close
    }

    fn ui(&mut self, ui: &mut egui::Ui, tab: &mut Tab) {
        match tab {
            Tab::Start => {
                ui.heading("Remotish");
                ui.label("Anslutningshanterare med delbara miljöer och terminal.");
                ui.add_space(8.0);
                ui.label("• Högerklicka i trädet för att skapa mappar, anslutningar och inloggningsuppgifter.");
                ui.label("• Dubbelklicka på en anslutning för att ansluta.");
                ui.label("• Snabbanslut i menyraden: admin@router:22, telnet://switch, rdp://server, COM3.");
                ui.label("• Visa → Kommandofönster skickar kommandon till alla öppna sessioner.");
                ui.label("• Miljö → Öppna Rocket-miljö på SQL Server arbetar mot en befintlig Rocket-databas.");
            }
            Tab::RocketEnvironments => {
                if self.rocket_envs.is_empty() {
                    ui.label("Inga miljöer hittades.");
                }
                egui::Grid::new("envs").striped(true).num_columns(4).show(ui, |ui| {
                    ui.strong("Namn");
                    ui.strong("Typ");
                    ui.strong("Skydd");
                    ui.strong("Mål");
                    ui.end_row();
                    for env in self.rocket_envs {
                        ui.label(&env.name);
                        ui.label(format!("{:?}", env.kind));
                        ui.label(&env.protection);
                        match &env.target {
                            ConnectionTarget::File(p) => {
                                if ui.button("Öppna i Remotish").clicked() {
                                    *self.open_file = Some(p.clone());
                                }
                            }
                            ConnectionTarget::Sql(cs) => {
                                if ui.button("Öppna i Remotish").clicked() {
                                    *self.open_sql = Some(cs.clone());
                                }
                            }
                            ConnectionTarget::Protected => {
                                ui.label("Skyddad – ange server manuellt");
                            }
                        }
                        ui.end_row();
                    }
                });
            }
            Tab::Item(id) => {
                if item_view(ui, self.snapshot, *id, self.user) {
                    *self.connect = Some(*id);
                }
            }
            Tab::Sftp(id) => match self.sftps.get_mut(id) {
                Some(t) => t.ui(ui),
                None => {
                    ui.label("Sessionen finns inte längre.");
                }
            },
            Tab::Remote(id) => {
                let Some(t) = self.remotes.get_mut(id) else {
                    ui.label("Sessionen finns inte längre.");
                    return;
                };
                if t.closed
                    && let Some(conn) = t.connection
                    && ui.small_button("Återanslut").clicked()
                {
                    *self.connect = Some(conn);
                }
                t.ui(ui);
            }
            Tab::Terminal(sid) => {
                let Some(t) = self.terminals.get_mut(sid) else {
                    ui.label("Sessionen finns inte längre.");
                    return;
                };
                ui.horizontal(|ui| {
                    ui.small(&t.status);
                    if t.closed
                        && let Some(conn) = t.connection
                        && ui.small_button("Återanslut").clicked()
                    {
                        *self.connect = Some(conn);
                    }
                });
                // Mappade tangenter fångas innan terminalen ser dem (bara i aktiv flik).
                let mapped = if *self.active == Some(*sid) && !t.closed { crate::keymap::intercept(ui, &t.keymap) } else { Vec::new() };
                if !mapped.is_empty() {
                    self.io.push((*sid, mapped, None));
                }
                let out = TerminalView::new(&mut t.term).font_size(t.font_size).palette(self.palette).id_salt(*sid).show(ui);
                if out.response.has_focus() || out.response.clicked() || !out.input.is_empty() {
                    *self.active = Some(*sid);
                }
                if let Some(text) = out.copied {
                    ui.ctx().copy_text(text);
                }
                if !t.closed && (!out.input.is_empty() || out.resized) {
                    self.io.push((*sid, out.input, out.resized.then_some(out.size)));
                }
            }
        }
    }
}

/// Visar ett objekt. Returnerar true om användaren tryckte Anslut.
fn item_view(ui: &mut egui::Ui, snapshot: &Snapshot, id: Uuid, user: &remotish_core::security::CurrentUser) -> bool {
    let Some(item) = snapshot.item(id) else {
        ui.label("Objektet finns inte längre.");
        return false;
    };
    ui.heading(label(item));
    if let Some(d) = &item.description {
        ui.label(d);
    }
    ui.separator();
    let empty = ConnectionSummary::default();
    let s = snapshot.summaries.get(&id).unwrap_or(&empty);
    egui::Grid::new("props").num_columns(2).spacing([16.0, 4.0]).show(ui, |ui| {
        let row = |ui: &mut egui::Ui, k: &str, v: Option<String>| {
            ui.label(k);
            ui.label(v.unwrap_or_else(|| "–".into()));
            ui.end_row();
        };
        row(ui, "Typ", Some(format!("{:?}", item.node_type)));
        if item.node_type == NodeType::Credential {
            if let Some(c) = snapshot.credential_settings(id) {
                row(ui, "Användare", Some(c.username));
                row(ui, "Domän", c.domain);
                row(ui, "Lösenord", Some(if c.protected_password.is_some() { "sparat (DPAPI)".into() } else { "inte sparat".into() }));
            }
        } else {
            row(ui, "Protokoll", s.protocol.map(|p| p.label().to_string()));
            row(ui, "Värd", s.host.clone());
            row(ui, "Port", s.port.or_else(|| s.protocol.and_then(|p| p.default_port())).map(|p| p.to_string()));
            row(ui, "Användare", s.username.clone());
            row(ui, "Domän", s.domain.clone());
            row(ui, "URL", s.url.clone());
        }
        row(ui, "ID", Some(item.id.to_string()));
    });
    if !snapshot.security.is_empty() {
        use remotish_core::security::Rights;
        ui.separator();
        ui.strong("Behörigheter");
        let direct = snapshot.security.assignments_of(id);
        if direct.is_empty() {
            ui.label("Inga egna tilldelningar (ärver från mappen).");
        }
        for (group, idents) in direct {
            let name = snapshot.security.group(group).map(|g| g.name.clone()).unwrap_or_else(|| group.to_string());
            ui.label(format!("{name}: {}", idents.join(", ")));
        }
        let me = format!("{}\\{}", user.domain, user.username);
        match snapshot.security.effective(&snapshot.items, id, user) {
            Rights::Admin => ui.label(format!("Du ({me}): administratör")),
            Rights::Unrestricted => ui.label(format!("Du ({me}): behörigheter är inte aktiverade i miljön")),
            Rights::Granted { idents, from } => {
                let src = if from == id { String::new() } else { format!(" (ärvt från {})", snapshot.item(from).map(|i| i.text.as_str()).unwrap_or("?")) };
                if idents.is_empty() {
                    ui.colored_label(egui::Color32::from_rgb(200, 80, 80), format!("Du ({me}): inga rättigheter{src}"))
                } else {
                    ui.label(format!("Du ({me}): {}{src}", idents.into_iter().collect::<Vec<_>>().join(", ")))
                }
            }
        };
    }
    let blocks: Vec<_> = snapshot.properties_of(id).collect();
    if !blocks.is_empty() {
        ui.separator();
        ui.collapsing(format!("Egenskapsblock ({})", blocks.len()), |ui| {
            for b in blocks {
                ui.label(format!("{}  •  {} tecken", b.role_property_id, b.data.len()));
            }
        });
    }
    ui.add_space(12.0);
    item.node_type == NodeType::Connection && ui.button("Anslut").clicked()
}

impl eframe::App for RemotishApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = &ui.ctx().clone();
        while let Ok(event) = self.rx.try_recv() {
            self.busy = false;
            match event {
                Event::SqlLoaded { name, store, snapshot } => {
                    let n = snapshot.items.len();
                    self.set_environment(name.clone(), Backend::RocketSql { store }, *snapshot);
                    self.status = format!("Öppnade Rocket-miljön {name}: {n} objekt");
                }
                Event::SqlSaved(Ok(n)) => self.status = format!("Sparade {n} ändringar i Rocket-databasen"),
                Event::SqlSaved(Err(e)) => self.status = format!("Kunde inte spara i Rocket-databasen: {e}"),
                Event::Failed(e) => self.status = format!("Fel: {e}"),
            }
        }
        if self.pump_sessions() {
            ctx.request_repaint();
        }
        if self.pump_scripts() {
            ctx.request_repaint();
        }
        if !self.py_runs.is_empty() {
            self.pump_python(ctx);
            if let Some(d) = self.py_dialogs.first_mut()
                && crate::pyhost::show_dialog(ctx, d)
            {
                self.py_dialogs.remove(0);
            }
            ctx.request_repaint_after(std::time::Duration::from_millis(30));
        }
        while let Ok(result) = self.sync.rx.try_recv() {
            self.sync.busy = false;
            self.status = match self.apply_sync(result) {
                Ok(r) => format!("Synk klar: {} tillagda, {} uppdaterade, {} borttagna", r.added, r.updated, r.removed),
                Err(e) => format!("Synk misslyckades: {e}"),
            };
        }
        if self.sync.busy {
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
        }
        let mut remote_changed = false;
        for r in self.remotes.values_mut() {
            remote_changed |= r.poll();
            r.capture();
            if r.closed && r.recording() {
                r.stop_recording();
            }
            if self.auto_record && r.connected && !r.recording() && r.last_recording.is_none() {
                let dir = self.record_dir.clone();
                if let Err(e) = r.start_recording(&dir) {
                    self.status = e;
                }
            }
        }
        for s in self.sftps.values_mut() {
            remote_changed |= s.poll();
        }
        if remote_changed {
            ctx.request_repaint();
        }
        // Sessioner skickar data utan att UI:t vet om det; titta efter nytt med jämna mellanrum.
        if !self.terminals.is_empty() || !self.remotes.is_empty() || !self.sftps.is_empty() {
            ctx.request_repaint_after(std::time::Duration::from_millis(30));
        }
        if let Some(mut smoke) = self.smoke.take() {
            smoke.step(self, ctx);
            self.smoke = Some(smoke);
        }

        egui::Panel::top("menu").show(ui, |ui| self.menu_bar(ui));
        if self.button_bar && !self.buttons.is_empty() {
            let mut pressed = None;
            egui::Panel::top("buttonbar").show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    for (i, b) in self.buttons.iter().enumerate() {
                        let hover = if b.to_all { "Skickas till alla sessioner" } else { "Skickas till aktiv session" };
                        if ui.button(&b.label).on_hover_text(hover).clicked() {
                            pressed = Some(i);
                        }
                    }
                });
            });
            if let Some(i) = pressed {
                self.press_button(i);
            }
        }
        if self.buttons_editor {
            let mut open = true;
            let mut changed = false;
            egui::Window::new("Knappfält").open(&mut open).show(ctx, |ui| changed = crate::buttons::editor(ui, &mut self.buttons));
            if changed && let Err(e) = crate::buttons::save(&self.buttons_path, &self.buttons) {
                self.status = format!("Kunde inte spara knappar: {e}");
            }
            self.buttons_editor = open;
        }
        egui::Panel::bottom("status").show(ui, |ui| {
            ui.horizontal(|ui| {
                if self.busy {
                    ui.spinner();
                }
                ui.label(&self.status);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let kind = match self.backend {
                        Backend::Local { .. } => "lokal fil",
                        Backend::RocketSql { .. } => "Rocket SQL",
                        Backend::RocketFile { .. } => "Rocket fil",
                    };
                    ui.label(format!("Miljö: {} ({kind}) • {} sessioner", self.environment, self.sessions.len()));
                });
            });
        });
        if self.command_window {
            egui::Panel::bottom("command").show(ui, |ui| self.command_panel(ui));
        }
        egui::Panel::left("nav").default_size(280.0).show(ui, |ui| self.navigation(ui));

        let mut open_sql = None;
        let mut open_file = None;
        let mut connect = None;
        let mut io = Vec::new();
        let mut closed = Vec::new();
        let mut viewer = Viewer {
            snapshot: &self.snapshot,
            user: &self.user,
            rocket_envs: &self.rocket_envs,
            terminals: &mut self.terminals,
            remotes: &mut self.remotes,
            sftps: &mut self.sftps,
            palette: &self.palette,
            open_sql: &mut open_sql,
            open_file: &mut open_file,
            connect: &mut connect,
            io: &mut io,
            closed: &mut closed,
            active: &mut self.active_terminal,
        };
        DockArea::new(&mut self.dock).style(Style::from_egui(ui.style().as_ref())).show_inside(ui, &mut viewer);

        for (sid, input, size) in io {
            if !input.is_empty() {
                self.sessions.send(&SendTarget::One(sid), &input);
            }
            if let (Some((cols, rows)), Some(s)) = (size, self.sessions.get(sid)) {
                s.handle.resize(cols, rows);
            }
        }
        for sid in closed {
            if let Some(mut r) = self.remotes.remove(&sid) {
                r.stop_recording();
                r.handle.close();
            }
            self.sftps.remove(&sid);
            self.sessions.close(sid);
            self.terminals.remove(&sid);
            if self.active_terminal == Some(sid) {
                self.active_terminal = None;
            }
        }
        if let Some(p) = open_file {
            self.file_prompt = Some((PathBuf::from(p), String::new()));
        }
        if let Some(cs) = open_sql {
            self.sql_dialog.prefill(&cs);
        }
        if let Some(id) = connect {
            self.connect_item(id);
        }
        if let Some(target) = self.sql_dialog.show(ctx) {
            self.open_sql(target, ctx);
        }
        if let Some(editor) = &mut self.editor {
            match editor.show(ctx, &self.snapshot) {
                Some(Ok(result)) => {
                    match self.apply_edit(result) {
                        Ok(id) => {
                            self.selected = Some(id);
                            self.open_tab(Tab::Item(id));
                        }
                        Err(e) => self.status = e,
                    }
                    self.editor = None;
                }
                Some(Err(())) => self.editor = None,
                None => {}
            }
        }
        self.run_dialog(ctx);
        self.run_prompt(ctx);
        self.run_file_prompt(ctx);
        self.sync.show(ctx);
        if self.variables_open {
            let mut open = true;
            let mut save = false;
            egui::Window::new("Variabler").open(&mut open).show(ctx, |ui| {
                ui.label("En per rad: NAMN = värde. Används som %CUSTOM_NAMN% i anslutningar och externa program.");
                ui.add(egui::TextEdit::multiline(&mut self.variables_text).desired_rows(6).desired_width(380.0));
                save = ui.button("Spara").clicked();
            });
            if save {
                let vars = self.variables_text.lines().filter_map(|l| l.split_once('=')).map(|(k, v)| (k.trim().to_string(), v.trim().to_string())).filter(|(k, _)| !k.is_empty()).collect();
                match self.snapshot.set_variables(&vars) {
                    Ok(()) => {
                        self.persist();
                        self.status = "Variablerna sparades".into();
                    }
                    Err(e) => self.status = e.to_string(),
                }
            }
            self.variables_open = open && !save;
        }
        if self.tftp.poll() {
            ctx.request_repaint();
        }
        let rt = self.runtime.handle().clone();
        self.tftp.show(ctx, &rt);
    }

    fn on_exit(&mut self) {
        self.sessions.close_all();
        for r in self.remotes.values() {
            r.handle.close();
        }
    }
}
