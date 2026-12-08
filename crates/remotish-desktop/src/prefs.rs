//! Appens inställningar (inställningssidan): nedladdningskatalog och information om var data,
//! known_hosts och miljön ligger. Inställningarna sparas i `desktop-settings.json` i datakatalogen.

use crate::commands::Shared;
use crate::controller::{Backend, data_dir};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use tauri::State;

type R<T> = Result<T, String>;

#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Prefs {
    pub download_dir: Option<String>,
    /// Entra ID-identitet för miljöns behörigheter (se `rights::EntraIdentity`); saknas den används
    /// Windows-användaren.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub entra_identity: Option<crate::rights::EntraIdentity>,
    /// Wake-on-LAN (miljöinställningen `NetworkSettings`: metod och port).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wake_on_lan: Option<crate::tree_actions::WolSettings>,
    /// Globala terminalalternativ: kopiera vid markering, inklistring (se term_options.rs).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub terminal: Option<crate::term_options::TerminalPrefs>,
    /// Global CA (PEM) för SSH-servrarnas X.509-värdcertifikat (se `ssh_ui.rs`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ssh_host_ca: Option<String>,
    /// Skrivare och utdatafil för utskrift (`crt.ActivePrinter`, se crt_ui.rs).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub print: Option<crate::crt_ui::PrintPrefs>,
    /// Huvudfönstrets rubrik satt av ett skript (`crt.Window.Caption`); den gäller
    /// även efter omstart. Se script_more.rs.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub window_caption: Option<String>,
    /// Senast öppnade miljö, som öppnas igen vid start (se last_env.rs).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_environment: Option<crate::last_env::LastEnvironment>,
}

fn prefs_path(dir: &Path) -> PathBuf {
    dir.join("desktop-settings.json")
}

pub fn load(dir: &Path) -> Prefs {
    std::fs::read_to_string(prefs_path(dir)).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

pub fn save(dir: &Path, p: &Prefs) -> R<()> {
    let text = serde_json::to_string_pretty(p).map_err(|e| e.to_string())?;
    std::fs::write(prefs_path(dir), text).map_err(|e| format!("Kunde inte spara inställningarna: {e}"))
}

/// Systemets Hämtade filer-katalog.
pub fn default_download_dir() -> PathBuf {
    std::env::var_os("USERPROFILE").map(|p| PathBuf::from(p).join("Downloads")).unwrap_or_else(std::env::temp_dir)
}

/// Nedladdningskatalog: `REMOTISH_DOWNLOAD_DIR` (tester), annars användarens val, annars Hämtade filer.
pub fn download_dir() -> PathBuf {
    if let Some(d) = std::env::var_os("REMOTISH_DOWNLOAD_DIR") {
        return PathBuf::from(d);
    }
    load(&data_dir()).download_dir.filter(|d| !d.trim().is_empty()).map(PathBuf::from).unwrap_or_else(default_download_dir)
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SettingsInfo {
    pub version: &'static str,
    pub data_dir: String,
    pub environment: String,
    pub backend: &'static str,
    /// Sökväg till miljön (lokal fil eller Rocket-fil); None för databaser.
    pub environment_path: Option<String>,
    pub known_hosts: String,
    pub known_hosts_entries: usize,
    pub download_dir: String,
    pub download_dir_custom: Option<String>,
    pub download_dir_from_env: bool,
    pub rocket_environments: Option<String>,
}

#[tauri::command]
pub fn settings_info(state: State<Shared>) -> SettingsInfo {
    let c = state.lock();
    let environment_path = match &c.backend {
        Backend::Local { path, .. } => Some(path.display().to_string()).filter(|p| !p.is_empty()),
        Backend::RocketFile { store } => Some(store.path().display().to_string()),
        Backend::RocketSql { .. } | Backend::RocketSqlOffline { .. } => None,
    };
    let entries = std::fs::read_to_string(&c.known_hosts)
        .map(|t| t.lines().filter(|l| !l.trim().is_empty() && !l.trim_start().starts_with('#')).count())
        .unwrap_or(0);
    SettingsInfo {
        version: env!("CARGO_PKG_VERSION"),
        data_dir: c.data_dir.display().to_string(),
        environment: c.environment.clone(),
        backend: c.backend.kind(),
        environment_path,
        known_hosts: c.known_hosts.display().to_string(),
        known_hosts_entries: entries,
        download_dir: download_dir().display().to_string(),
        download_dir_custom: load(&c.data_dir).download_dir,
        download_dir_from_env: std::env::var_os("REMOTISH_DOWNLOAD_DIR").is_some(),
        rocket_environments: crate::envs::rocket_environments_path().map(|p| p.display().to_string()),
    }
}

/// Sätter nedladdningskatalogen (tom = standard).
#[tauri::command]
pub fn settings_set_download_dir(state: State<Shared>, path: Option<String>) -> R<()> {
    let c = state.lock();
    let path = path.map(|p| p.trim().to_string()).filter(|p| !p.is_empty());
    if let Some(p) = &path {
        std::fs::create_dir_all(p).map_err(|e| format!("Kunde inte skapa {p}: {e}"))?;
    }
    let mut prefs = load(&c.data_dir);
    prefs.download_dir = path;
    save(&c.data_dir, &prefs)
}

/// Visar en fil eller katalog i Utforskaren.
#[tauri::command]
pub fn reveal_path(path: String) -> R<()> {
    let p = PathBuf::from(path.trim());
    let mut cmd = std::process::Command::new("explorer.exe");
    if p.is_file() {
        cmd.arg(format!("/select,{}", p.display()));
    } else {
        cmd.arg(&p);
    }
    cmd.spawn().map(|_| ()).map_err(|e| format!("Kunde inte öppna Utforskaren: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefs_roundtrip() {
        let dir = std::env::temp_dir().join(format!("remotish-prefs-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(load(&dir), Prefs::default());
        let p = Prefs { download_dir: Some("D:\\Hämtat".into()), ..Default::default() };
        save(&dir, &p).unwrap();
        assert_eq!(load(&dir), p);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
