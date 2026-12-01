//! Portabel version: Remotish med miljö och inställningar i en katalog (t.ex. ett USB-minne) som
//! körs utan installation.
//!
//! Beteende:
//! * Guiden (menyn Miljö → Portabel version, kräver den globala behörigheten `PortableVersion`)
//!   frågar efter en målkatalog och om programfilerna ska kopieras.
//! * Guiden skapar katalogen och kopierar, om rutan är ikryssad, programfilerna dit.
//! * En filmiljö kopieras och användarens inställningar följer alltid med; en databasmiljö kopieras
//!   inte – den portabla versionen pekar på samma databas.
//! * Guiden informerar om miljöns skydd: lösenordsskyddad filmiljö rekommenderas; standardkryptering,
//!   Windows-konto och databasmiljö rekommenderas inte.
//!
//! Filen `remotish-portable.json` bredvid `remotish-desktop.exe` slår på
//! portabelt läge. Datakatalogen blir då `data` bredvid programmet (eller `dataDir` i filen), och
//! WebView2:s profil hamnar där också. "Skapa portabel version…" kopierar programmet (och
//! `remotish-rdp.exe`), miljön och inställningarna dit.

use crate::commands::Shared;
use crate::controller::{Backend, Controller, data_dir};
use crate::envs::SqlForm;
use remotish_core::{Change, Snapshot, security};
use remotish_store_local::LocalStore;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use tauri::State;

type R<T> = Result<T, String>;

/// Filen som gör en katalog till en portabel Remotish.
pub const MARKER: &str = "remotish-portable.json";

/// Miljön som den portabla versionen öppnar.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum PortableEnvironment {
    /// Lokal Remotish-fil i datakatalogen (öppnas automatiskt vid start).
    Local { file: String },
    /// Rocket-filmiljö (relativ sökväg); lösenordet frågas efter vid start.
    RocketFile { file: String, protection: String },
    /// Rocket-databas (anslutningssträngen): samma databas, lösenordet sparas inte.
    Sql { form: SqlForm },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PortableConfig {
    pub version: u32,
    /// Datakatalog relativt programmet.
    pub data_dir: String,
    pub environment: Option<PortableEnvironment>,
    pub created: String,
    pub created_by: String,
}

impl Default for PortableConfig {
    fn default() -> Self {
        Self { version: 1, data_dir: "data".into(), environment: None, created: String::new(), created_by: String::new() }
    }
}

/// Läser konfigurationen i en katalog, om katalogen är en portabel Remotish.
pub fn read_config(dir: &Path) -> Option<PortableConfig> {
    let text = std::fs::read_to_string(dir.join(MARKER)).ok()?;
    // En tom eller trasig fil räknas ändå som portabel (med standardvärden).
    Some(serde_json::from_str(text.trim_start_matches('\u{feff}')).unwrap_or_default())
}

/// Katalogen med programfilen om appen körs portabelt.
pub fn portable_root() -> Option<&'static PathBuf> {
    static ROOT: OnceLock<Option<PathBuf>> = OnceLock::new();
    ROOT.get_or_init(|| {
        let exe = std::env::current_exe().ok()?;
        let dir = exe.parent()?.to_path_buf();
        dir.join(MARKER).is_file().then_some(dir)
    })
    .as_ref()
}

/// Den portabla versionens konfiguration (läses en gång).
pub fn portable_config() -> Option<&'static PortableConfig> {
    static CFG: OnceLock<Option<PortableConfig>> = OnceLock::new();
    CFG.get_or_init(|| portable_root().and_then(|r| read_config(r))).as_ref()
}

/// Datakatalogen i portabelt läge (går före `REMOTISH_DATA_DIR`, så att en portabel kopia aldrig
/// skriver utanför sin katalog).
pub fn portable_data_dir() -> Option<PathBuf> {
    let root = portable_root()?;
    let rel = portable_config().map(|c| c.data_dir.trim().to_string()).filter(|d| !d.is_empty()).unwrap_or_else(|| "data".into());
    let p = PathBuf::from(&rel);
    Some(if p.is_absolute() { p } else { root.join(p) })
}

/// Körs först i `main`: i portabelt läge hamnar även WebView2:s profil (lokal lagring, cache) i
/// datakatalogen i stället för i användarens profil.
pub fn prepare_process() {
    if let Some(dir) = portable_data_dir()
        && std::env::var_os("WEBVIEW2_USER_DATA_FOLDER").is_none()
    {
        let _ = std::fs::create_dir_all(&dir);
        // SAFETY: anropas först i main innan några andra trådar har startat.
        unsafe { std::env::set_var("WEBVIEW2_USER_DATA_FOLDER", dir.join("webview2")) };
    }
}

/// Får målkatalogen användas? Inte under programmets egen katalog och inte
/// den egna datakatalogen.
pub fn check_destination(dest: &Path, app_dir: &Path, data: &Path) -> R<()> {
    let norm = |p: &Path| {
        let s = std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf()).display().to_string();
        s.trim_start_matches(r"\\?\").trim_end_matches(['\\', '/']).to_lowercase()
    };
    let d = norm(dest);
    let inside = |base: &str| d == base || d.starts_with(&format!("{base}\\")) || d.starts_with(&format!("{base}/"));
    if inside(&norm(app_dir)) {
        return Err("Målkatalogen kan inte användas eftersom den ligger i programmets egen katalog. Välj en annan katalog.".into());
    }
    if inside(&norm(data)) {
        return Err("Målkatalogen kan inte ligga i Remotish datakatalog. Välj en annan katalog.".into());
    }
    Ok(())
}

/// Skriver hela miljön till en ny lokal Remotish-fil.
pub fn export_local(snapshot: &Snapshot, path: &Path) -> R<usize> {
    if path.exists() {
        std::fs::remove_file(path).map_err(|e| format!("Kunde inte ersätta {}: {e}", path.display()))?;
    }
    let mut store = LocalStore::open(path).map_err(|e| format!("Kunde inte skapa {}: {e}", path.display()))?;
    let mut changes: Vec<Change> = snapshot.items.iter().cloned().map(Change::UpsertItem).collect();
    changes.extend(snapshot.properties.iter().cloned().map(Change::UpsertProperty));
    store.apply(&changes).map_err(|e| format!("Kunde inte skriva {}: {e}", path.display()))?;
    Ok(snapshot.items.len())
}

fn copy_file(from: &Path, to: &Path, copied: &mut Vec<String>) -> R<()> {
    std::fs::copy(from, to).map_err(|e| format!("Kunde inte kopiera {} till {}: {e}", from.display(), to.display()))?;
    copied.push(to.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default());
    Ok(())
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PortableRequest {
    pub destination: String,
    /// Kopiera programfilerna till målkatalogen.
    pub copy_program: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PortableOutcome {
    pub destination: String,
    pub executable: Option<String>,
    pub files: Vec<String>,
    /// Hur miljön följer med: "local", "rocket-file" eller "sql".
    pub environment: &'static str,
}

impl Controller {
    /// Skapar en portabel version i `req.destination`.
    pub fn create_portable(&mut self, req: &PortableRequest) -> R<PortableOutcome> {
        self.require_global(security::PORTABLE_VERSION, "skapa en portabel version")?;
        let dest = PathBuf::from(req.destination.trim());
        if req.destination.trim().is_empty() {
            return Err("Ange en målkatalog.".into());
        }
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let app_dir = exe.parent().map(Path::to_path_buf).unwrap_or_default();
        check_destination(&dest, &app_dir, &self.data_dir)?;
        std::fs::create_dir_all(&dest)
            .map_err(|_| "Målkatalogen finns inte och kan inte skapas. Kontrollera sökvägen.".to_string())?;
        let cfg_dir = PortableConfig::default().data_dir;
        let data = dest.join(&cfg_dir);
        std::fs::create_dir_all(&data).map_err(|e| format!("Kunde inte skapa {}: {e}", data.display()))?;
        let mut files = Vec::new();
        let mut executable = None;
        if req.copy_program {
            let target = dest.join(exe.file_name().unwrap_or_else(|| "remotish-desktop.exe".as_ref()));
            copy_file(&exe, &target, &mut files)?;
            executable = Some(target.display().to_string());
            if let Some(helper) = remotish_session::rdp_helper::helper_path() {
                copy_file(&helper, &dest.join(helper.file_name().unwrap_or_else(|| "remotish-rdp.exe".as_ref())), &mut files)?;
            }
        }
        // Miljön: filmiljöer kopieras, databaser pekas ut.
        let (environment, kind) = match &self.backend {
            Backend::Local { .. } => {
                self.persist();
                export_local(&self.snapshot, &data.join("default.remotish"))?;
                files.push(format!("{cfg_dir}/default.remotish"));
                (PortableEnvironment::Local { file: "default.remotish".into() }, "local")
            }
            Backend::RocketFile { store } => {
                let from = store.path().to_path_buf();
                let name = from.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "settings.json".into());
                copy_file(&from, &data.join(&name), &mut files)?;
                (PortableEnvironment::RocketFile { file: format!("{cfg_dir}/{name}"), protection: "EnvironmentPassword".into() }, "rocket-file")
            }
            Backend::RocketSql { .. } | Backend::RocketSqlOffline { .. } => {
                let mut form = self.sql_target().map(|t| t.form.clone()).ok_or("Databasens uppgifter saknas.")?;
                form.password.clear();
                form.token.clear();
                (PortableEnvironment::Sql { form }, "sql")
            }
        };
        // Användarens inställningar: appinställningar, kända värdar, knappar.
        for name in ["desktop-settings.json", "known_hosts", "buttons.json"] {
            let from = self.data_dir.join(name);
            if from.is_file() {
                copy_file(&from, &data.join(name), &mut files)?;
            }
        }
        let cfg = PortableConfig {
            environment: Some(environment),
            created: chrono::Local::now().to_rfc3339(),
            created_by: format!("{}\\{}", std::env::var("USERDOMAIN").unwrap_or_default(), std::env::var("USERNAME").unwrap_or_default()),
            ..Default::default()
        };
        let text = serde_json::to_string_pretty(&cfg).map_err(|e| e.to_string())?;
        std::fs::write(dest.join(MARKER), text).map_err(|e| format!("Kunde inte spara {MARKER}: {e}"))?;
        files.push(MARKER.into());
        self.set_status(format!("Portabel version skapad i {}", dest.display()));
        Ok(PortableOutcome { destination: dest.display().to_string(), executable, files, environment: kind })
    }
}

// ---------- kommandon ----------

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PortableInfo {
    /// Appen körs portabelt.
    pub portable: bool,
    pub root: Option<String>,
    pub data_dir: String,
    /// Miljön som ska öppnas vid start (Rocket-filmiljö och databas behöver lösenord).
    pub environment: Option<PortableEnvironment>,
    /// Den öppna miljöns skydd och om den rekommenderas för en portabel version.
    pub current: &'static str,
    pub recommended: bool,
    pub advice: &'static str,
}

#[tauri::command]
pub fn portable_info(state: State<Shared>) -> PortableInfo {
    let c = state.lock();
    let (current, recommended, advice) = match &c.backend {
        // Remotish lösenord är DPAPI-skyddade för Windows-användaren (skyddet "Windows-konto").
        Backend::Local { .. } => (
            "local",
            false,
            "Den lokala miljön kopieras. Sparade lösenord är skyddade för ditt Windows-konto och kan bara användas av dig på den här datorn.",
        ),
        Backend::RocketFile { .. } => (
            "rocket-file",
            true,
            "Rocket-filmiljön kopieras. Den är skyddad med miljölösenordet, som du anger när den portabla versionen startar (rekommenderas).",
        ),
        Backend::RocketSql { .. } | Backend::RocketSqlOffline { .. } => (
            "sql",
            false,
            "Den portabla versionen pekar på samma Rocket-databas och kräver åtkomst till den. Databaslösenordet sparas inte.",
        ),
    };
    PortableInfo {
        portable: portable_root().is_some(),
        root: portable_root().map(|r| r.display().to_string()),
        data_dir: data_dir().display().to_string(),
        environment: portable_config().and_then(|c| c.environment.clone()).map(|e| match e {
            // Relativa sökvägar görs absoluta för webbvyn.
            PortableEnvironment::RocketFile { file, protection } => PortableEnvironment::RocketFile {
                file: portable_root().map(|r| r.join(&file).display().to_string()).unwrap_or(file),
                protection,
            },
            other => other,
        }),
        current,
        recommended,
        advice,
    }
}

#[tauri::command]
pub fn portable_create(state: State<Shared>, request: PortableRequest) -> R<PortableOutcome> {
    state.lock().create_portable(&request)
}

#[cfg(test)]
mod tests {
    use super::*;
    use remotish_core::{ConnectionSettings, Protocol, ids};

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("remotish-portable-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn destination_rules() {
        let base = tmp("dest");
        let app = base.join("app");
        let data = base.join("data");
        std::fs::create_dir_all(&app).unwrap();
        std::fs::create_dir_all(&data).unwrap();
        assert!(check_destination(&app, &app, &data).unwrap_err().contains("programmets egen katalog"));
        assert!(check_destination(&app.join("usb"), &app, &data).is_err(), "under programkatalogen");
        assert!(check_destination(&data.join("x"), &app, &data).unwrap_err().contains("datakatalog"));
        assert!(check_destination(&base.join("app2"), &app, &data).is_ok(), "liknande namn är inte en underkatalog");
        assert!(check_destination(&base.join("usb"), &app, &data).is_ok());
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn config_roundtrip_and_defaults() {
        let d = tmp("cfg");
        assert!(read_config(&d).is_none());
        std::fs::write(d.join(MARKER), "").unwrap();
        assert_eq!(read_config(&d).unwrap(), PortableConfig::default(), "tom fil = portabel med standardvärden");
        let cfg = PortableConfig {
            environment: Some(PortableEnvironment::Sql { form: SqlForm { server: "sql01".into(), database: "R".into(), ..Default::default() } }),
            ..Default::default()
        };
        std::fs::write(d.join(MARKER), serde_json::to_string(&cfg).unwrap()).unwrap();
        let back = read_config(&d).unwrap();
        assert_eq!(back, cfg);
        assert_eq!(back.data_dir, "data");
        let json = std::fs::read_to_string(d.join(MARKER)).unwrap();
        assert!(json.contains("\"kind\":\"sql\"") && json.contains("\"dataDir\":\"data\""), "{json}");
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn local_environment_is_exported_completely() {
        let d = tmp("export");
        let mut s = Snapshot::with_rocket_roots();
        let f = s.add_folder(ids::ROOT_CONNECTIONS, "Kunder").unwrap();
        let c = s.add_connection(f, "srv", &ConnectionSettings { protocol: Protocol::Ssh, host: "srv.kund".into(), ..Default::default() }).unwrap();
        let path = d.join("default.remotish");
        assert_eq!(export_local(&s, &path).unwrap(), s.items.len());
        let back = LocalStore::open(&path).unwrap().load().unwrap();
        assert_eq!(back.items.len(), s.items.len());
        assert_eq!(back.connection_settings(c).unwrap().host, "srv.kund");
        // En andra export ersätter filen.
        export_local(&s, &path).unwrap();
        drop(back);
        std::fs::remove_dir_all(d).ok();
    }
}
