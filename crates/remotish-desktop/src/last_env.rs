//! Senast öppnade miljö: sparas i `desktop-settings.json` när en miljö öppnas och öppnas igen
//! vid nästa start, så att valet (lokal fil, Rocket-filmiljö eller Rocket-databas) inte behöver
//! göras om varje gång.
//!
//! * Lokal fil öppnas direkt när kontrollern skapas ([`startup_local_path`]).
//! * Rocket-databas och Rocket-filmiljö öppnas när webbvyn startat ([`env_restore`]): med
//!   Windows-inloggning, eller med ett sparat lösenord, utan frågor; annars visas dialogen
//!   förifylld. Kan databasen inte nås visas dialogen med felet (och erbjudandet om offlinekopia).
//! * Lösenord och token sparas bara om användaren kryssat i "Kom ihåg lösenordet", skyddade med
//!   DPAPI för den inloggade Windows-användaren (`remotish_core::secret`).

use crate::commands::Shared;
use crate::controller::data_dir;
use crate::envs::SqlForm;
use remotish_core::secret;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use tauri::State;

type R<T> = Result<T, String>;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum LastEnvironment {
    Local {
        path: String,
    },
    RocketFile {
        path: String,
        /// Miljölösenordet, DPAPI-skyddat (bara med "Kom ihåg lösenordet").
        #[serde(default, skip_serializing_if = "Option::is_none")]
        secret: Option<String>,
    },
    Sql {
        /// Databasen utan lösenord och token.
        form: SqlForm,
        /// Lösenord eller token, DPAPI-skyddat (bara med "Kom ihåg lösenordet").
        #[serde(default, skip_serializing_if = "Option::is_none")]
        secret: Option<String>,
    },
}

fn protect(text: &str) -> Option<String> {
    if text.is_empty() {
        return None;
    }
    match secret::protect_password(text) {
        Ok(p) => Some(p),
        Err(e) => {
            eprintln!("Remotish: kunde inte skydda lösenordet: {e}");
            None
        }
    }
}

fn unprotect(p: &Option<String>) -> Option<String> {
    p.as_deref().and_then(|p| secret::unprotect_password(p).ok())
}

impl LastEnvironment {
    /// Sparad form för en databas, utan hemligheter (hemligheten skyddas separat om `remember`).
    pub fn sql(form: &SqlForm, remember: bool) -> Self {
        let secret = match form.auth {
            _ if !remember => None,
            0 => None,
            a if uses_password(a) => protect(&form.password),
            _ => protect(form.token.trim()),
        };
        let form = SqlForm { password: String::new(), token: String::new(), ..form.clone() };
        Self::Sql { form, secret }
    }

    pub fn rocket_file(path: &Path, password: &str, remember: bool) -> Self {
        Self::RocketFile { path: path.display().to_string(), secret: if remember { protect(password) } else { None } }
    }

    /// Databasformen med ett sparat lösenord/token ifyllt, och om ett sådant fanns.
    pub fn sql_form(&self) -> Option<(SqlForm, bool)> {
        let Self::Sql { form, secret } = self else { return None };
        let mut form = form.clone();
        let Some(s) = unprotect(secret) else { return Some((form, false)) };
        if uses_password(form.auth) {
            form.password = s;
        } else if form.auth != 0 {
            form.token = s;
        }
        Some((form, true))
    }
}

/// Rockets `SqlAuthTypes` med lösenord (SQL-inloggning, Entra ID-lösenord, Azure SQL-lösenord);
/// 0 = Windows, övriga tar en token. Samma indelning som dialogen.
fn uses_password(auth: i32) -> bool {
    matches!(auth, 1 | 2 | 5)
}

/// Kan databasen öppnas utan att fråga användaren?
fn sql_ready(form: &SqlForm) -> bool {
    match form.auth {
        0 => true,
        a if uses_password(a) => !form.username.trim().is_empty() && !form.password.is_empty(),
        _ => !form.token.trim().is_empty(),
    }
}

pub fn load(dir: &Path) -> Option<LastEnvironment> {
    crate::prefs::load(dir).last_environment
}

/// Sparar senast öppnade miljö. Fel loggas bara: miljön är redan öppen.
pub fn remember(dir: &Path, env: LastEnvironment) {
    let mut prefs = crate::prefs::load(dir);
    prefs.last_environment = Some(env);
    if let Err(e) = crate::prefs::save(dir, &prefs) {
        eprintln!("Remotish: kunde inte spara senaste miljön: {e}");
    }
}

/// Den portabla versionen bestämmer själv sin miljö (se portable.rs).
fn portable_environment() -> bool {
    crate::portable::portable_config().is_some_and(|c| c.environment.is_some())
}

/// Lokal miljöfil som ska öppnas vid start i stället för standardfilen, om den senast öppnade
/// miljön var en lokal fil som fortfarande finns.
pub fn startup_local_path(dir: &Path) -> Option<PathBuf> {
    if portable_environment() {
        return None;
    }
    match load(dir)? {
        LastEnvironment::Local { path } => Some(PathBuf::from(path)).filter(|p| p.is_file()),
        _ => None,
    }
}

/// Vad webbvyn ska göra vid start.
#[derive(Debug, Serialize, PartialEq)]
#[serde(tag = "kind", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum RestoreOutcome {
    /// Inget att återställa (eller lokal fil, som redan är öppen).
    None,
    /// Miljön öppnades igen.
    Opened { environment: String },
    /// Databasen behöver lösenord, eller kunde inte nås (`error`): visa dialogen förifylld.
    Sql { form: SqlForm, remember: bool, error: Option<String> },
    /// Rocket-filmiljön behöver lösenordet, eller kunde inte öppnas.
    RocketFile { path: String, error: Option<String> },
}

/// Öppnar den senast använda databasen eller Rocket-filmiljön igen (anropas en gång när webbvyn
/// startat).
#[tauri::command]
pub async fn env_restore(state: State<'_, Shared>) -> R<RestoreOutcome> {
    if portable_environment() {
        return Ok(RestoreOutcome::None);
    }
    let dir = data_dir();
    match load(&dir) {
        // Första starten för användaren: den delade miljön från installationen (shared_env.rs).
        None => Ok(open_shared(&state, &dir).await),
        Some(LastEnvironment::Local { .. }) => Ok(RestoreOutcome::None),
        Some(env @ LastEnvironment::Sql { .. }) => {
            let Some((form, remember)) = env.sql_form() else { return Ok(RestoreOutcome::None) };
            if !sql_ready(&form) {
                return Ok(RestoreOutcome::Sql { form, remember, error: None });
            }
            match crate::envs::open_sql(&state, form.clone()).await {
                Ok(_) => Ok(RestoreOutcome::Opened { environment: state.lock().environment.clone() }),
                Err(e) => Ok(RestoreOutcome::Sql { form, remember, error: Some(e) }),
            }
        }
        Some(LastEnvironment::RocketFile { path, secret }) => {
            if !Path::new(&path).is_file() {
                return Ok(RestoreOutcome::RocketFile { error: Some(format!("Filen finns inte: {path}")), path });
            }
            let Some(password) = unprotect(&secret) else { return Ok(RestoreOutcome::RocketFile { path, error: None }) };
            let mut c = state.lock();
            match c.open_rocket_file(Path::new(&path), &password) {
                Ok(()) => Ok(RestoreOutcome::Opened { environment: c.environment.clone() }),
                Err(e) => Ok(RestoreOutcome::RocketFile { path, error: Some(e) }),
            }
        }
    }
}

/// Öppnar den delade miljön (Windows-inloggning, kort tidsgräns). Går det inte fortsätter
/// Remotish tyst med den lokala miljön; statusraden säger varför.
async fn open_shared(state: &State<'_, Shared>, dir: &Path) -> RestoreOutcome {
    let Some(shared) = crate::shared_env::find(dir) else { return RestoreOutcome::None };
    let form = shared.form();
    match crate::envs::open_sql_within(state, form.clone(), Some(crate::shared_env::CONNECT_TIMEOUT)).await {
        Ok(_) => {
            remember(dir, LastEnvironment::sql(&form, false));
            RestoreOutcome::Opened { environment: state.lock().environment.clone() }
        }
        Err(e) => {
            state.lock().set_status(format!("Den delade miljön {} kunde inte öppnas ({e}); den lokala miljön används.", shared.name()));
            RestoreOutcome::None
        }
    }
}

/// Senast använda databasen (med sparat lösenord ifyllt), för att förifylla dialogen.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LastSql {
    pub form: SqlForm,
    pub remember: bool,
}

#[tauri::command]
pub fn env_last_sql() -> Option<LastSql> {
    load(&data_dir())?.sql_form().map(|(form, remember)| LastSql { form, remember })
}

/// Senast använda Rocket-filmiljön och om lösenordet är sparat.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LastRocketFile {
    pub path: String,
    pub password: String,
    pub remember: bool,
}

#[tauri::command]
pub fn env_last_rocket_file() -> Option<LastRocketFile> {
    match load(&data_dir())? {
        LastEnvironment::RocketFile { path, secret } => {
            let password = unprotect(&secret);
            Some(LastRocketFile { path, remember: password.is_some(), password: password.unwrap_or_default() })
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp() -> PathBuf {
        let d = std::env::temp_dir().join(format!("remotish-lastenv-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn form(auth: i32) -> SqlForm {
        SqlForm {
            server: "sql01".into(),
            database: "Rocket".into(),
            auth,
            username: "u".into(),
            password: "hemligt".into(),
            trust_cert: true,
            ..Default::default()
        }
    }

    #[test]
    fn sql_is_saved_without_password_unless_remembered() {
        let dir = tmp();
        remember(&dir, LastEnvironment::sql(&form(1), false));
        let text = std::fs::read_to_string(dir.join("desktop-settings.json")).unwrap();
        assert!(!text.contains("hemligt"), "{text}");
        let (f, saved) = load(&dir).unwrap().sql_form().unwrap();
        assert_eq!((f.server.as_str(), f.database.as_str(), f.password.as_str(), saved), ("sql01", "Rocket", "", false));
        assert!(!sql_ready(&f), "SQL-inloggning utan lösenord frågar");
        assert!(sql_ready(&SqlForm { auth: 0, ..f }), "Windows-inloggning öppnas direkt");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn remembered_password_is_protected() {
        let dir = tmp();
        remember(&dir, LastEnvironment::sql(&form(1), true));
        let text = std::fs::read_to_string(dir.join("desktop-settings.json")).unwrap();
        assert!(!text.contains("hemligt"), "{text}");
        let (f, saved) = load(&dir).unwrap().sql_form().unwrap();
        assert_eq!((f.password.as_str(), saved), ("hemligt", true));
        assert!(sql_ready(&f));

        remember(&dir, LastEnvironment::rocket_file(Path::new("C:\\x\\settings.json"), "miljö", true));
        let Some(LastEnvironment::RocketFile { secret, .. }) = load(&dir) else { panic!() };
        assert_eq!(unprotect(&secret).as_deref(), Some("miljö"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn local_file_is_reopened_only_if_it_exists() {
        let dir = tmp();
        let file = dir.join("min.remotish");
        remember(&dir, LastEnvironment::Local { path: file.display().to_string() });
        assert_eq!(startup_local_path(&dir), None);
        std::fs::write(&file, b"").unwrap();
        assert_eq!(startup_local_path(&dir), Some(file));
        // Andra inställningar i filen finns kvar.
        let mut p = crate::prefs::load(&dir);
        p.download_dir = Some("D:\\x".into());
        crate::prefs::save(&dir, &p).unwrap();
        remember(&dir, LastEnvironment::sql(&form(0), false));
        assert_eq!(crate::prefs::load(&dir).download_dir.as_deref(), Some("D:\\x"));
        std::fs::remove_dir_all(dir).unwrap();
    }
}
