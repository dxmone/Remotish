//! Miljöer och import: byta mellan lokal Remotish-fil, Rocket-filmiljö och Rocket-databas, lista
//! Rockets miljöer på datorn, importera från SecureCRT och .rdp-filer samt filväljare.

use crate::commands::Shared;
use crate::controller::{Backend, Controller, data_dir};
use remotish_core::{SqlAuthType, Snapshot, ids};
use remotish_store_local::LocalStore;
use remotish_store_rocket_sql::{RocketSqlStore, SqlCredentials, SqlTarget};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tauri::{Emitter, State};

type R<T> = Result<T, String>;

impl Controller {
    /// Byter miljö: stänger alla sessioner, ersätter lagring och träd och meddelar webbvyn.
    pub fn set_environment(&mut self, name: String, backend: Backend, snapshot: Snapshot) {
        self.sessions.close_all();
        self.terminals.clear();
        self.pending.clear();
        self.offline_sync = None;
        self.backend = backend;
        self.snapshot = snapshot;
        self.reset_undo();
        self.environment = name;
        let _ = self.app.emit("environment-changed", ());
        self.tree_changed();
    }

    /// Öppnar (eller skapar) en lokal Remotish-miljöfil.
    pub fn open_local(&mut self, path: &Path, create: bool) -> R<()> {
        if !create && !path.exists() {
            return Err(format!("Filen finns inte: {}", path.display()));
        }
        if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
            std::fs::create_dir_all(dir).map_err(|e| format!("Kunde inte skapa {}: {e}", dir.display()))?;
        }
        let (store, snapshot) = LocalStore::open(path)
            .and_then(|s| s.load().map(|snap| (s, snap)))
            .map_err(|e| format!("Kunde inte öppna {}: {e}", path.display()))?;
        let name = if path == data_dir().join("default.remotish") {
            "Lokal".to_string()
        } else {
            path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "Lokal".into())
        };
        self.set_environment(name, Backend::Local { store, path: path.to_path_buf() }, snapshot);
        self.set_status(format!("Öppnade {}", path.display()));
        Ok(())
    }

    /// Öppnar en Rocket-filmiljö (`settings.json`/`.rde`) med miljölösenordet.
    pub fn open_rocket_file(&mut self, path: &Path, password: &str) -> R<()> {
        let store = remotish_store_rocket_file::RocketFileStore::open(path, password).map_err(|e| e.to_string())?;
        let snapshot = store.load();
        let n = snapshot.items.len();
        let name = path.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        self.set_environment(format!("Rocket: {name}"), Backend::RocketFile { store }, snapshot);
        self.set_status(format!("Öppnade Rocket-filmiljön {}: {n} objekt", path.display()));
        Ok(())
    }

    /// Importerar anslutningar till en mapp (skapas vid behov) under Connections och sparar.
    pub fn import_connections(&mut self, conns: &[remotish_import::ImportedConnection], folder_name: &str) -> R<usize> {
        let folder = match self
            .snapshot
            .items
            .iter()
            .find(|i| i.parent_id == ids::ROOT_CONNECTIONS && i.text == folder_name && i.node_type.is_folder())
        {
            Some(i) => i.id,
            None => self.snapshot.add_folder(ids::ROOT_CONNECTIONS, folder_name).map_err(|e| e.to_string())?,
        };
        let n = remotish_import::into_snapshot(conns, folder, &mut self.snapshot).map_err(|e| format!("Import misslyckades: {e}"))?;
        self.persist();
        self.set_status(format!("Importerade {n} anslutningar till {folder_name} (utan lösenord)"));
        Ok(n)
    }
}

// ---------- SQL Server ----------

/// Fälten i dialogen för en Rocket-databas. Lösenord och token hålls bara i minnet.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SqlForm {
    pub server: String,
    pub instance: String,
    pub port: String,
    pub database: String,
    /// Rockets `SqlAuthTypes` (0 = Windows, 1 = SQL-inloggning …).
    pub auth: i32,
    pub username: String,
    pub password: String,
    pub token: String,
    pub trust_cert: bool,
}

fn auth_from_code(code: i32) -> SqlAuthType {
    SqlAuthType::ALL.into_iter().find(|a| *a as i32 == code).unwrap_or(SqlAuthType::WindowsAuthentication)
}

impl SqlForm {
    /// Förifyller från en Rocket connection string (`Server=…;Database=…;…`).
    pub fn from_connection_string(cs: &str) -> Self {
        let mut f = SqlForm { server: "localhost".into(), trust_cert: true, ..Default::default() };
        for part in cs.split(';') {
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
                            f.server = h.into();
                            f.instance = i.into();
                        }
                        None => {
                            f.server = host.into();
                            f.instance.clear();
                        }
                    }
                    f.port = port;
                }
                "database" | "initial catalog" => f.database = v,
                "user id" | "uid" | "user" => {
                    f.username = v;
                    f.auth = SqlAuthType::SqlUsernamePassword as i32;
                }
                "integrated security" | "trusted_connection" if v.eq_ignore_ascii_case("true") || v.eq_ignore_ascii_case("sspi") => {
                    f.auth = SqlAuthType::WindowsAuthentication as i32;
                }
                "trustservercertificate" => f.trust_cert = v.eq_ignore_ascii_case("true") || v == "1",
                _ => {}
            }
        }
        f
    }

    /// Kontrollerar fälten och bygger ett anslutningsmål.
    pub fn target(&self) -> R<SqlTarget> {
        if self.server.trim().is_empty() {
            return Err("Ange server".into());
        }
        if self.database.trim().is_empty() {
            return Err("Ange databas".into());
        }
        let port = match self.port.trim() {
            "" => None,
            p => Some(p.parse::<u16>().map_err(|_| format!("Ogiltig port: {p}"))?),
        };
        let auth = auth_from_code(self.auth);
        let credentials = match auth {
            SqlAuthType::WindowsAuthentication => SqlCredentials::Windows,
            SqlAuthType::SqlUsernamePassword | SqlAuthType::AzurePassword | SqlAuthType::AzureSqlPassword => {
                if self.username.trim().is_empty() {
                    return Err("Ange användare".into());
                }
                SqlCredentials::SqlLogin { username: self.username.trim().into(), password: self.password.clone() }
            }
            _ => {
                if self.token.trim().is_empty() {
                    return Err("Ange en åtkomsttoken".into());
                }
                SqlCredentials::AccessToken(self.token.trim().into())
            }
        };
        Ok(SqlTarget {
            server: self.server.trim().into(),
            instance: Some(self.instance.trim().to_string()).filter(|s| !s.is_empty()),
            port,
            database: self.database.trim().into(),
            auth_type: auth,
            credentials,
            trust_server_certificate: self.trust_cert,
        })
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthOption {
    pub code: i32,
    pub label: &'static str,
}

#[tauri::command]
pub fn env_sql_auth_types() -> Vec<AuthOption> {
    SqlAuthType::ALL.iter().map(|a| AuthOption { code: *a as i32, label: a.label() }).collect()
}

/// Ansluter till en Rocket-databas och byter miljö; sparas som senaste miljö (med lösenordet om
/// `remember`, se last_env.rs).
#[tauri::command]
pub async fn env_open_sql(state: State<'_, Shared>, form: SqlForm, remember: Option<bool>) -> R<usize> {
    let n = open_sql(&state, form.clone()).await?;
    crate::last_env::remember(&data_dir(), crate::last_env::LastEnvironment::sql(&form, remember.unwrap_or(false)));
    Ok(n)
}

/// Ansluter till en Rocket-databas och byter miljö. Körs i kontrollerns tokio-runtime; låset
/// hålls inte under väntan.
pub async fn open_sql(state: &State<'_, Shared>, form: SqlForm) -> R<usize> {
    open_sql_within(state, form, None).await
}

/// Som [`open_sql`], men anslutningen till servern får ta högst `connect_timeout` (den delade
/// miljön vid start, se shared_env.rs).
pub async fn open_sql_within(state: &State<'_, Shared>, form: SqlForm, connect_timeout: Option<std::time::Duration>) -> R<usize> {
    let target = form.target()?;
    let name = format!("{} / {}", target.server, target.database);
    let offline = crate::offline::OfflineTarget { form: form.clone(), name: name.clone() };
    let job = {
        let mut c = state.lock();
        c.set_status(format!("Ansluter till {}…", target.server));
        let form = form.clone();
        c.runtime.spawn(async move {
            let connect = RocketSqlStore::connect(&target);
            let connected = match connect_timeout {
                Some(t) => tokio::time::timeout(t, connect).await.map_err(|_| format!("servern svarade inte inom {} sekunder", t.as_secs()))?,
                None => connect.await,
            };
            let mut store = connected.map_err(|e| e.to_string())?;
            let snapshot = crate::vault::load_sql(&mut store, &form).await?;
            Ok::<_, String>((store, snapshot))
        })
    };
    match job.await.map_err(|e| e.to_string())? {
        Ok((store, snapshot)) => {
            let n = snapshot.items.len();
            let mut c = state.lock();
            c.set_environment(name.clone(), Backend::RocketSql { store: Arc::new(tokio::sync::Mutex::new(store)), offline: Some(offline) }, snapshot);
            // Lokal kopia för offlineläget.
            c.save_offline_copy();
            c.set_status(format!("Öppnade Rocket-miljön {name}: {n} objekt"));
            // Ändringar från en tidigare offlinetid väntar på synk.
            c.prepare_sync();
            Ok(n)
        }
        Err(e) => {
            state.lock().set_status(format!("Kunde inte öppna Rocket-databasen: {e}"));
            Err(e)
        }
    }
}

// ---------- lokala filer och Rocket-filmiljöer ----------

fn remember_local(path: &Path) {
    let path = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    crate::last_env::remember(&data_dir(), crate::last_env::LastEnvironment::Local { path: path.display().to_string() });
}

#[tauri::command]
pub fn env_open_local(state: State<Shared>, path: String, create: bool) -> R<()> {
    let path = Path::new(path.trim());
    state.lock().open_local(path, create)?;
    remember_local(path);
    Ok(())
}

#[tauri::command]
pub fn env_open_default(state: State<Shared>) -> R<()> {
    let path = data_dir().join("default.remotish");
    state.lock().open_local(&path, true)?;
    remember_local(&path);
    Ok(())
}

#[tauri::command]
pub fn env_open_rocket_file(state: State<Shared>, path: String, password: String, remember: Option<bool>) -> R<()> {
    let path = Path::new(path.trim());
    state.lock().open_rocket_file(path, &password)?;
    crate::last_env::remember(&data_dir(), crate::last_env::LastEnvironment::rocket_file(path, &password, remember.unwrap_or(false)));
    Ok(())
}

// ---------- Rockets miljölista ----------

#[derive(Debug, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct RocketEnvDto {
    pub name: String,
    /// "file", "database" eller "http".
    pub kind: &'static str,
    pub protection: String,
    /// Sökväg för filmiljöer.
    pub path: Option<String>,
    /// Förifyllda fält för databasmiljöer med läsbar connection string.
    pub sql: Option<SqlForm>,
    /// Connection string är skyddad och kan inte läsas.
    pub protected: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RocketEnvList {
    pub path: String,
    pub exists: bool,
    pub environments: Vec<RocketEnvDto>,
}

/// Rockets miljölista: `REMOTISH_ROCKET_ENVIRONMENTS` (tester) eller användarens standardfil.
pub fn rocket_environments_path() -> Option<PathBuf> {
    std::env::var_os("REMOTISH_ROCKET_ENVIRONMENTS").map(PathBuf::from).or_else(remotish_import::rocket::default_environments_path)
}

pub fn env_dto(e: remotish_import::rocket::RocketEnvironment) -> RocketEnvDto {
    use remotish_core::EnvironmentType;
    use remotish_import::rocket::ConnectionTarget;
    let kind = match e.kind {
        EnvironmentType::File => "file",
        EnvironmentType::Database => "database",
        EnvironmentType::Http => "http",
    };
    let (path, sql, protected) = match e.target {
        ConnectionTarget::File(p) => (Some(p), None, false),
        ConnectionTarget::Sql(cs) => (None, Some(SqlForm::from_connection_string(&cs)), false),
        ConnectionTarget::Protected => (None, None, true),
    };
    RocketEnvDto { name: e.name, kind, protection: e.protection, path, sql, protected }
}

#[tauri::command]
pub fn env_rocket_list(state: State<Shared>, path: Option<String>) -> R<RocketEnvList> {
    // Miljöhanteraren kräver den globala `EnvironmentManagerRead` i den öppna miljön. Remotish
    // egna menyval för att öppna en miljö påverkas inte.
    state.lock().require_global(remotish_core::security::ENVIRONMENT_MANAGER_READ, "använda miljöhanteraren")?;
    let p = match path.filter(|p| !p.trim().is_empty()) {
        Some(p) => PathBuf::from(p.trim()),
        None => rocket_environments_path().ok_or("APPDATA saknas")?,
    };
    if !p.exists() {
        return Ok(RocketEnvList { path: p.display().to_string(), exists: false, environments: Vec::new() });
    }
    let envs = remotish_import::rocket::read_environments(&p).map_err(|e| e.to_string())?;
    Ok(RocketEnvList { path: p.display().to_string(), exists: true, environments: envs.into_iter().map(env_dto).collect() })
}

// ---------- import ----------

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportDefaults {
    pub securecrt_dir: Option<String>,
}

#[tauri::command]
pub fn import_defaults() -> ImportDefaults {
    let dir = std::env::var_os("APPDATA").map(|a| PathBuf::from(a).join("VanDyke").join("Config").join("Sessions")).filter(|d| d.exists());
    ImportDefaults { securecrt_dir: dir.map(|d| d.display().to_string()) }
}

#[tauri::command]
pub fn import_securecrt(state: State<Shared>, dir: String, folder: Option<String>) -> R<usize> {
    let conns = remotish_import::securecrt::import_dir(Path::new(dir.trim())).map_err(|e| format!("Import misslyckades: {e}"))?;
    if conns.is_empty() {
        return Err("Hittade inga SecureCRT-sessioner i katalogen".into());
    }
    let folder = folder.filter(|f| !f.trim().is_empty()).unwrap_or_else(|| "SecureCRT".into());
    let mut c = state.lock();
    c.require_import()?;
    c.import_connections(&conns, folder.trim())
}

#[tauri::command]
pub fn import_rdp(state: State<Shared>, files: Vec<String>, folder: Option<String>) -> R<usize> {
    let mut conns = Vec::new();
    for f in files.iter().map(|f| f.trim()).filter(|f| !f.is_empty()) {
        conns.push(remotish_import::rdp::import_file(Path::new(f)).map_err(|e| format!("Import misslyckades: {e}"))?);
    }
    if conns.is_empty() {
        return Err("Välj minst en .rdp-fil".into());
    }
    let folder = folder.filter(|f| !f.trim().is_empty()).unwrap_or_else(|| "RDP-filer".into());
    let mut c = state.lock();
    c.require_import()?;
    c.import_connections(&conns, folder.trim())
}

// ---------- filväljare ----------

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct PickOptions {
    pub title: Option<String>,
    /// (namn, filändelser utan punkt)
    pub filters: Vec<(String, Vec<String>)>,
    /// "open" (standard), "open-many", "save" eller "folder".
    pub mode: String,
    pub directory: Option<String>,
    pub file_name: Option<String>,
}

/// Windows egen fil- eller mappväljare. Returnerar valda sökvägar (tom lista vid Avbryt).
#[tauri::command]
pub async fn pick_path(window: tauri::WebviewWindow, options: PickOptions) -> R<Vec<String>> {
    // Helhetstesterna (bakgrundsläget) visar aldrig en dialog: svaret kommer från testkroken.
    if let Some(answer) = crate::crt_ui::test_dialog_answer() {
        return Ok(answer.map(|a| a.split(';').map(|p| p.trim().to_string()).filter(|p| !p.is_empty()).collect()).unwrap_or_default());
    }
    let mut d = rfd::AsyncFileDialog::new().set_parent(&window);
    if let Some(t) = &options.title {
        d = d.set_title(t);
    }
    for (name, ext) in &options.filters {
        d = d.add_filter(name, ext);
    }
    if let Some(dir) = options.directory.as_deref().filter(|d| Path::new(d).exists()) {
        d = d.set_directory(dir);
    }
    if let Some(f) = &options.file_name {
        d = d.set_file_name(f);
    }
    let paths: Vec<PathBuf> = match options.mode.as_str() {
        "folder" => d.pick_folder().await.into_iter().map(|h| h.path().to_path_buf()).collect(),
        "save" => d.save_file().await.into_iter().map(|h| h.path().to_path_buf()).collect(),
        "open-many" => d.pick_files().await.unwrap_or_default().into_iter().map(|h| h.path().to_path_buf()).collect(),
        _ => d.pick_file().await.into_iter().map(|h| h.path().to_path_buf()).collect(),
    };
    Ok(paths.into_iter().map(|p| p.display().to_string()).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefill_from_rocket_connection_string() {
        let f = SqlForm::from_connection_string("Server=tcp:sql01\\ROCKET,1444;Database=RocketDB;User ID=rocket;Password=x;TrustServerCertificate=False");
        assert_eq!((f.server.as_str(), f.instance.as_str(), f.port.as_str(), f.database.as_str()), ("sql01", "ROCKET", "1444", "RocketDB"));
        assert_eq!((f.auth, f.username.as_str(), f.trust_cert), (1, "rocket", false));
        assert!(f.password.is_empty(), "lösenord ur connection string förifylls inte");
        let w = SqlForm::from_connection_string("Data Source=db;Initial Catalog=R;Integrated Security=SSPI");
        assert_eq!((w.server.as_str(), w.database.as_str(), w.auth, w.trust_cert), ("db", "R", 0, true));
    }

    #[test]
    fn sql_form_validation() {
        let mut f = SqlForm { server: "db".into(), database: "R".into(), port: "14333".into(), auth: 1, username: "sa".into(), password: "p".into(), trust_cert: true, ..Default::default() };
        let t = f.target().unwrap();
        assert_eq!((t.port, t.auth_type, t.instance.is_none()), (Some(14333), SqlAuthType::SqlUsernamePassword, true));
        f.port = "x".into();
        assert!(f.target().is_err());
        f.port.clear();
        f.username.clear();
        assert_eq!(f.target().unwrap_err(), "Ange användare");
        f.auth = 0;
        assert!(matches!(f.target().unwrap().credentials, SqlCredentials::Windows));
        f.database.clear();
        assert!(f.target().is_err());
        f.database = "R".into();
        f.auth = 4;
        assert!(f.target().is_err(), "Entra ID kräver token");
    }

    #[test]
    fn environment_list_dto() {
        let text = r#"[{"EnvironmentName":"Fil","EnvironmentType":0,"ConnectionString":"C:\\r\\settings.json"},
                       {"EnvironmentName":"Db","EnvironmentType":"Database","ConnectionString":"Server=s;Database=d;Integrated Security=true"},
                       {"EnvironmentName":"Skyddad","EnvironmentType":1,"ConnectionString":"AQAAANCMnd8..."}]"#;
        let envs: Vec<RocketEnvDto> = remotish_import::rocket::parse_environments(text, "x").unwrap().into_iter().map(env_dto).collect();
        assert_eq!(envs[0].path.as_deref(), Some("C:\\r\\settings.json"));
        assert_eq!(envs[1].sql.as_ref().map(|s| s.database.as_str()), Some("d"));
        assert!(envs[2].protected && envs[2].kind == "database");
    }
}
