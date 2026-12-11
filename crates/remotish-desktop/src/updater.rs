//! Uppdateringar från projektets releaser på GitHub.
//!
//! Inställningar → Uppdateringar: "Sök efter uppdateringar" hämtar den senaste releasen och jämför
//! versionen med appens. Med automatisk uppdatering påslagen söker appen själv (strax efter starten
//! och sedan var sjätte timme), laddar ner installationsprogrammet och frågar om det ska installeras
//! nu eller senare (händelsen `update-ready`). "Installera nu" startar installationsprogrammet och
//! stänger appen; det startar Remotish igen när det är klart.
//!
//! Filen hämtas till `<datakatalog>/updates/` och kontrolleras mot releasens SHA-256 (när GitHub
//! anger den) och storlek innan den kan installeras. Den portabla versionen uppdateras inte
//! automatiskt (installationsprogrammet installerar en vanlig version); där visas releasesidan.
//!
//! `REMOTISH_UPDATE_URL` ersätter GitHub-adressen (testerna använder en lokal server).

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tauri::{AppHandle, Emitter};

type R<T> = Result<T, String>;

/// Releaselistan (nyaste först). Releaserna kan vara märkta som förhandsversioner, som
/// `releases/latest` hoppar över, så den högsta versionen väljs ur listan.
const RELEASES_URL: &str = "https://api.github.com/repos/dxmone/Remotish/releases?per_page=20";
const CURRENT: &str = env!("CARGO_PKG_VERSION");
/// Hur ofta den automatiska uppdateringen söker.
const INTERVAL: Duration = Duration::from_secs(6 * 60 * 60);
/// Första sökningen efter starten (appen hinner starta klart först).
const FIRST_CHECK: Duration = Duration::from_secs(20);

#[derive(Serialize, Deserialize, Default, Clone)]
#[serde(rename_all = "camelCase", default)]
struct Prefs {
    auto: bool,
}

/// En nyare version än den som körs.
#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct Available {
    pub version: String,
    pub notes: String,
    /// Releasesidan på GitHub.
    pub page: String,
    pub asset: String,
    pub size: u64,
    /// Installationsprogrammet är nedladdat och kontrollerat.
    pub downloaded: bool,
}

/// Läget som inställningssidan visar.
#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct UpdateState {
    pub current: &'static str,
    pub auto: bool,
    pub portable: bool,
    /// Installerat för hela datorn utan skrivrätt (se [`managed`]).
    pub managed: bool,
    /// Användaren kan installera uppdateringen: installerat för bara användaren, eller för hela
    /// datorn och användaren är lokal administratör (Windows frågar då via UAC).
    pub can_install: bool,
    pub checking: bool,
    pub downloading: bool,
    /// Nedladdat hittills (byte), medan `downloading`.
    pub received: u64,
    /// En sökning har gjorts (utan `available` fanns ingen nyare version).
    pub checked: bool,
    pub available: Option<Available>,
    pub error: Option<String>,
}

#[derive(Default)]
struct Inner {
    checking: bool,
    downloading: bool,
    received: u64,
    checked: bool,
    available: Option<Available>,
    download_url: String,
    sha256: Option<String>,
    error: Option<String>,
    /// "Senare" valt för versionen: frågan visas inte igen förrän nästa start.
    postponed: Option<String>,
    last_auto: Option<Instant>,
}

static STATE: Mutex<Option<Inner>> = Mutex::new(None);

fn with<T>(f: impl FnOnce(&mut Inner) -> T) -> T {
    let mut g = STATE.lock().unwrap_or_else(|e| e.into_inner());
    f(g.get_or_insert_with(Inner::default))
}

fn prefs_path() -> PathBuf {
    crate::controller::data_dir().join("update.json")
}

fn load_prefs() -> Prefs {
    std::fs::read(prefs_path()).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

fn save_prefs(p: &Prefs) -> R<()> {
    let path = prefs_path();
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    std::fs::write(&path, serde_json::to_vec_pretty(p).map_err(|e| e.to_string())?).map_err(|e| format!("Kunde inte spara inställningen: {e}"))
}

fn portable() -> bool {
    crate::portable::portable_root().is_some()
}

/// Installerat för hela datorn (t.ex. Program Files på en RDS-värd): användaren kan inte skriva i
/// programkatalogen. Uppdateringen kräver då administratör (se [`can_install`]).
/// `REMOTISH_UPDATE_MANAGED=0|1` ersätter kontrollen i testerna.
fn managed() -> bool {
    static MANAGED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *MANAGED.get_or_init(|| {
        if let Some(v) = std::env::var_os("REMOTISH_UPDATE_MANAGED") {
            return v == "1";
        }
        let Some(dir) = std::env::current_exe().ok().and_then(|p| p.parent().map(Path::to_path_buf)) else { return false };
        let probe = dir.join(format!(".remotish-write-{}", std::process::id()));
        match std::fs::File::create(&probe) {
            Ok(_) => {
                let _ = std::fs::remove_file(&probe);
                false
            }
            Err(_) => true,
        }
    })
}

const NEEDS_ADMIN: &str = "Remotish är installerat för alla användare på datorn, så uppdateringen måste installeras av en lokal administratör.";

/// Får användaren installera? En installation för hela datorn kräver lokal administratör; utan
/// den söks, laddas ner och visas inga uppdateringar automatiskt.
fn can_install() -> bool {
    !portable() && (!managed() || is_admin())
}

/// Är användaren lokal administratör? Med UAC kör appen med en begränsad token även för
/// administratörer, så det avgörs av tokenens höjningstyp: "full" eller "begränsad" betyder en
/// administratör (UAC-dialogen kan höja), annars avgör medlemskapet i Administratörer.
/// `REMOTISH_UPDATE_ADMIN=0|1` ersätter kontrollen i testerna.
pub fn is_admin() -> bool {
    if let Some(v) = std::env::var_os("REMOTISH_UPDATE_ADMIN") {
        return v == "1";
    }
    static ADMIN: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ADMIN.get_or_init(admin_token)
}

#[cfg(windows)]
fn admin_token() -> bool {
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::Security::{
        CheckTokenMembership, CreateWellKnownSid, GetTokenInformation, TokenElevationType, TokenElevationTypeFull, TokenElevationTypeLimited, WinBuiltinAdministratorsSid,
        SECURITY_MAX_SID_SIZE, TOKEN_QUERY,
    };
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    // SAFETY: Win32-anrop med lokala buffertar av rätt storlek; tokenhandtaget stängs.
    unsafe {
        let mut token: HANDLE = std::ptr::null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) != 0 {
            let mut kind = 0i32;
            let mut len = 0u32;
            let ok = GetTokenInformation(token, TokenElevationType, (&mut kind as *mut i32).cast(), std::mem::size_of::<i32>() as u32, &mut len) != 0;
            CloseHandle(token);
            if ok && (kind == TokenElevationTypeFull || kind == TokenElevationTypeLimited) {
                return true;
            }
        }
        // Ingen delad token (UAC av, eller ingen administratör): medlemskapet i den egna tokenen.
        let mut sid = [0u8; SECURITY_MAX_SID_SIZE as usize];
        let mut size = sid.len() as u32;
        if CreateWellKnownSid(WinBuiltinAdministratorsSid, std::ptr::null_mut(), sid.as_mut_ptr().cast(), &mut size) == 0 {
            return false;
        }
        let mut member = 0;
        CheckTokenMembership(std::ptr::null_mut(), sid.as_mut_ptr().cast(), &mut member) != 0 && member != 0
    }
}

#[cfg(not(windows))]
fn admin_token() -> bool {
    false
}

fn state() -> UpdateState {
    let auto = load_prefs().auto;
    with(|i| UpdateState {
        current: CURRENT,
        auto,
        portable: portable(),
        managed: managed(),
        can_install: can_install(),
        checking: i.checking,
        downloading: i.downloading,
        received: i.received,
        checked: i.checked,
        available: i.available.clone(),
        error: i.error.clone(),
    })
}

fn emit(app: &AppHandle) {
    let _ = app.emit("update-state", state());
}

// ---------- GitHub ----------

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    html_url: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    assets: Vec<Asset>,
}

/// Svaret: releaselistan, eller en enda release (`releases/latest`).
#[derive(Deserialize)]
#[serde(untagged)]
enum Releases {
    Many(Vec<Release>),
    One(Box<Release>),
}

#[derive(Deserialize)]
struct Asset {
    name: String,
    browser_download_url: String,
    #[serde(default)]
    size: u64,
    /// "sha256:<hex>" (GitHub anger den för nyare uppladdningar).
    #[serde(default)]
    digest: Option<String>,
}

fn agent() -> ureq::Agent {
    // Windows egna certifikatlager (SChannel), så att även företagsproxyer med egen rot-CA fungerar.
    let tls = ureq::tls::TlsConfig::builder().provider(ureq::tls::TlsProvider::NativeTls).root_certs(ureq::tls::RootCerts::PlatformVerifier).build();
    ureq::Agent::config_builder().tls_config(tls).timeout_connect(Some(Duration::from_secs(15))).timeout_recv_response(Some(Duration::from_secs(30))).build().into()
}

fn latest_url() -> String {
    std::env::var("REMOTISH_UPDATE_URL").ok().filter(|s| !s.is_empty()).unwrap_or_else(|| RELEASES_URL.into())
}

fn parse_version(s: &str) -> Option<semver::Version> {
    semver::Version::parse(s.trim().trim_start_matches(['v', 'V'])).ok()
}

/// Installationsprogrammet (NSIS) i releasen.
fn pick_asset(assets: &[Asset]) -> Option<&Asset> {
    assets.iter().find(|a| a.name.starts_with("Remotish_") && a.name.ends_with("-setup.exe"))
}

/// Den högsta versionen bland releaserna som inte är utkast och har ett installationsprogram.
fn newest(list: Vec<Release>) -> Option<(semver::Version, Release)> {
    list.into_iter()
        .filter(|r| !r.draft && pick_asset(&r.assets).is_some())
        .filter_map(|r| parse_version(&r.tag_name).filter(|v| v.pre.is_empty()).map(|v| (v, r)))
        .max_by(|a, b| a.0.cmp(&b.0))
}

fn fetch_latest() -> R<Option<(semver::Version, Release)>> {
    let url = latest_url();
    let mut resp = agent()
        .get(&url)
        .header("User-Agent", "Remotish-updater")
        .header("Accept", "application/vnd.github+json")
        .call()
        .map_err(|e| match e {
            ureq::Error::StatusCode(404) => "Hittade ingen release (förrådet saknar releaser eller är inte publikt).".to_string(),
            ureq::Error::StatusCode(403) | ureq::Error::StatusCode(429) => "GitHub begränsar antalet sökningar just nu. Försök igen om en stund.".to_string(),
            e => format!("Kunde inte nå GitHub: {e}"),
        })?;
    let list = match resp.body_mut().with_config().limit(16 << 20).read_json::<Releases>().map_err(|e| format!("Oväntat svar från GitHub: {e}"))? {
        Releases::Many(v) => v,
        Releases::One(r) => vec![*r],
    };
    Ok(newest(list))
}

/// Söker efter en nyare version. `Ok(true)` när en sådan finns.
fn check(app: &AppHandle) -> R<bool> {
    with(|i| {
        i.checking = true;
        i.error = None;
    });
    emit(app);
    let result = fetch_latest().and_then(|found| {
        let current = parse_version(CURRENT).ok_or("Ogiltig appversion")?;
        let Some((latest, rel)) = found else { return Ok(None) };
        if latest <= current {
            return Ok(None);
        }
        let asset = pick_asset(&rel.assets).ok_or_else(|| format!("Release {latest} saknar installationsprogram."))?;
        let sha256 = asset.digest.as_deref().and_then(|d| d.strip_prefix("sha256:")).map(str::to_ascii_lowercase);
        let available = Available {
            version: latest.to_string(),
            notes: rel.body.unwrap_or_default(),
            page: rel.html_url,
            asset: asset.name.clone(),
            size: asset.size,
            downloaded: false,
        };
        let downloaded = verify(&download_path(&available.asset), available.size, sha256.as_deref()).is_ok();
        Ok(Some((Available { downloaded, ..available }, asset.browser_download_url.clone(), sha256)))
    });
    let found = with(|i| {
        i.checking = false;
        i.checked = true;
        match result {
            Ok(Some((a, url, sha))) => {
                i.available = Some(a);
                i.download_url = url;
                i.sha256 = sha;
                Ok(true)
            }
            Ok(None) => {
                i.available = None;
                Ok(false)
            }
            Err(e) => {
                i.error = Some(e.clone());
                Err(e)
            }
        }
    });
    emit(app);
    found
}

fn updates_dir() -> PathBuf {
    crate::controller::data_dir().join("updates")
}

fn download_path(asset: &str) -> PathBuf {
    // Namnet kommer från GitHub: bara själva filnamnet används.
    let name = Path::new(asset).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "Remotish-setup.exe".into());
    updates_dir().join(name)
}

fn sha256_file(path: &Path) -> R<String> {
    let mut f = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = f.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(h.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

/// Filen finns, har rätt storlek och (när den är känd) rätt SHA-256.
fn verify(path: &Path, size: u64, sha256: Option<&str>) -> R<()> {
    let len = std::fs::metadata(path).map_err(|e| e.to_string())?.len();
    if size > 0 && len != size {
        return Err(format!("Filen har fel storlek ({len} av {size} byte)."));
    }
    if let Some(want) = sha256 {
        let got = sha256_file(path)?;
        if got != want {
            return Err("Filens kontrollsumma (SHA-256) stämmer inte med releasen.".into());
        }
    }
    Ok(())
}

/// Laddar ner installationsprogrammet för den hittade versionen.
fn download(app: &AppHandle) -> R<()> {
    let (avail, url, sha) = with(|i| (i.available.clone(), i.download_url.clone(), i.sha256.clone()));
    let Some(avail) = avail else { return Err("Ingen nyare version att ladda ner.".into()) };
    if avail.downloaded {
        return Ok(());
    }
    with(|i| {
        i.downloading = true;
        i.received = 0;
        i.error = None;
    });
    emit(app);
    let path = download_path(&avail.asset);
    let result = (|| -> R<()> {
        std::fs::create_dir_all(updates_dir()).map_err(|e| e.to_string())?;
        // Äldre nedladdningar behövs inte längre.
        if let Ok(rd) = std::fs::read_dir(updates_dir()) {
            for e in rd.flatten() {
                if e.path() != path {
                    let _ = std::fs::remove_file(e.path());
                }
            }
        }
        let mut resp = agent().get(&url).header("User-Agent", "Remotish-updater").call().map_err(|e| format!("Nedladdningen misslyckades: {e}"))?;
        let mut reader = resp.body_mut().with_config().limit(1 << 30).reader();
        let tmp = path.with_extension("part");
        let mut out = std::fs::File::create(&tmp).map_err(|e| e.to_string())?;
        let mut buf = vec![0u8; 64 * 1024];
        let mut total = 0u64;
        let mut last = Instant::now();
        loop {
            let n = reader.read(&mut buf).map_err(|e| format!("Nedladdningen avbröts: {e}"))?;
            if n == 0 {
                break;
            }
            out.write_all(&buf[..n]).map_err(|e| e.to_string())?;
            total += n as u64;
            if last.elapsed() > Duration::from_millis(250) {
                last = Instant::now();
                with(|i| i.received = total);
                emit(app);
            }
        }
        out.flush().map_err(|e| e.to_string())?;
        drop(out);
        if let Err(e) = verify(&tmp, avail.size, sha.as_deref()) {
            let _ = std::fs::remove_file(&tmp);
            return Err(e);
        }
        std::fs::rename(&tmp, &path).map_err(|e| e.to_string())
    })();
    with(|i| {
        i.downloading = false;
        match &result {
            Ok(()) => {
                if let Some(a) = i.available.as_mut() {
                    a.downloaded = true;
                }
            }
            Err(e) => i.error = Some(e.clone()),
        }
    });
    emit(app);
    result
}

/// Automatisk uppdatering: söker, laddar ner och frågar (en gång per version och start).
fn auto_round(app: &AppHandle) {
    with(|i| i.last_auto = Some(Instant::now()));
    if !can_install() || with(|i| i.checking || i.downloading) {
        return;
    }
    if check(app).unwrap_or(false) && download(app).is_ok() {
        notify_ready(app);
    }
}

fn notify_ready(app: &AppHandle) {
    let ready = with(|i| i.available.clone().filter(|a| a.downloaded && i.postponed.as_deref() != Some(&a.version)));
    if let Some(a) = ready {
        let _ = app.emit("update-ready", a);
    }
}

/// Bakgrundstråden för den automatiska uppdateringen.
pub fn start(app: AppHandle) {
    let _ = std::thread::Builder::new().name("remotish-update".into()).spawn(move || {
        std::thread::sleep(FIRST_CHECK);
        loop {
            let due = with(|i| i.last_auto.is_none_or(|t| t.elapsed() >= INTERVAL));
            if due && load_prefs().auto {
                auto_round(&app);
            }
            std::thread::sleep(Duration::from_secs(60));
        }
    });
}

// ---------- kommandon ----------

#[tauri::command]
pub fn update_state() -> UpdateState {
    state()
}

/// Slår på/av automatisk uppdatering; påslagen söker den direkt.
#[tauri::command]
pub async fn update_set_auto(app: AppHandle, auto: bool) -> R<UpdateState> {
    save_prefs(&Prefs { auto })?;
    if auto && can_install() {
        let a = app.clone();
        tauri::async_runtime::spawn_blocking(move || auto_round(&a));
    }
    Ok(state())
}

#[tauri::command]
pub async fn update_check(app: AppHandle) -> R<UpdateState> {
    let a = app.clone();
    tauri::async_runtime::spawn_blocking(move || check(&a)).await.map_err(|e| e.to_string())??;
    Ok(state())
}

#[tauri::command]
pub async fn update_download(app: AppHandle) -> R<UpdateState> {
    if !portable() && !can_install() {
        return Err(NEEDS_ADMIN.into());
    }
    let a = app.clone();
    tauri::async_runtime::spawn_blocking(move || download(&a)).await.map_err(|e| e.to_string())??;
    Ok(state())
}

/// "Senare": frågan visas inte igen för den här versionen förrän nästa start.
#[tauri::command]
pub fn update_postpone() {
    with(|i| i.postponed = i.available.as_ref().map(|a| a.version.clone()));
}

/// Startar det nedladdade installationsprogrammet (passivt, startar Remotish igen efteråt) och
/// stänger appen så att filerna kan ersättas. Har frågan om delad miljö aldrig besvarats på datorn
/// (ingen `shared-environment.ini`) visar installern den sidan även i passivt läge.
#[tauri::command]
pub fn update_install(app: AppHandle) -> R<()> {
    if portable() {
        return Err("Den portabla versionen uppdateras genom att packa upp den nya versionen.".into());
    }
    if !can_install() {
        return Err(NEEDS_ADMIN.into());
    }
    let (avail, sha) = with(|i| (i.available.clone(), i.sha256.clone()));
    let avail = avail.filter(|a| a.downloaded).ok_or("Ingen nedladdad uppdatering.")?;
    let path = download_path(&avail.asset);
    verify(&path, avail.size, sha.as_deref())?;
    // Via skalet (start), så att Windows kan fråga om administratörsbehörighet när det behövs.
    let mut cmd = std::process::Command::new("cmd");
    cmd.arg("/C").arg("start").arg("").arg(&path).args(installer_args(crate::shared_env::asked(&crate::controller::data_dir())));
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    cmd.spawn().map_err(|e| format!("Kunde inte starta installationen: {e}"))?;
    app.exit(0);
    Ok(())
}

/// Flaggor till installern: passiv (`/P`), starta Remotish efteråt (`/R`) och, om frågan om delad
/// miljö inte har ställts, `/ASKSHARED` (installer/installer.nsi).
fn installer_args(shared_env_asked: bool) -> Vec<&'static str> {
    let mut a = vec!["/P", "/R"];
    if !shared_env_asked {
        a.push("/ASKSHARED");
    }
    a
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn this_process_can_tell_whether_the_user_is_an_administrator() {
        // Kontrollen ska inte krascha; resultatet beror på kontot som kör testerna.
        eprintln!("lokal administratör: {}", admin_token());
    }

    #[test]
    fn the_installer_asks_for_the_shared_environment_until_it_has_been_answered() {
        assert_eq!(installer_args(false), ["/P", "/R", "/ASKSHARED"]);
        assert_eq!(installer_args(true), ["/P", "/R"]);
    }

    #[test]
    fn versions_and_assets() {
        assert!(parse_version("v0.1.4").unwrap() > parse_version("0.1.3").unwrap());
        assert!(parse_version("0.1.10").unwrap() > parse_version("v0.1.9").unwrap());
        assert!(parse_version("nightly").is_none());
        let a = |n: &str| Asset { name: n.into(), browser_download_url: String::new(), size: 0, digest: None };
        let assets = [a("Remotish_0.1.4_x64_en-US.msi"), a("Remotish_0.1.4_x64-setup.exe")];
        assert_eq!(pick_asset(&assets).unwrap().name, "Remotish_0.1.4_x64-setup.exe");
        assert_eq!(download_path("..\\..\\evil.exe").file_name().unwrap(), "evil.exe");
    }

    #[test]
    fn verify_checks_size_and_sha256() {
        let dir = std::env::temp_dir().join(format!("remotish-upd-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("x.exe");
        std::fs::write(&f, b"abc").unwrap();
        let abc = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        assert!(verify(&f, 3, Some(abc)).is_ok());
        assert!(verify(&f, 4, Some(abc)).is_err());
        assert!(verify(&f, 3, Some(&abc.replace('b', "c"))).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn newest_release_from_the_list_includes_prereleases_but_not_drafts() {
        let json = r#"[
          {"tag_name":"v0.1.5","draft":true,"assets":[{"name":"Remotish_0.1.5_x64-setup.exe","browser_download_url":"u"}]},
          {"tag_name":"v0.1.4","prerelease":true,"assets":[{"name":"Remotish_0.1.4_x64-setup.exe","browser_download_url":"u"}]},
          {"tag_name":"v0.1.10-beta","assets":[{"name":"Remotish_0.1.10-beta_x64-setup.exe","browser_download_url":"u"}]},
          {"tag_name":"v0.2.0","assets":[]},
          {"tag_name":"v0.1.3","assets":[{"name":"Remotish_0.1.3_x64-setup.exe","browser_download_url":"u"}]}
        ]"#;
        let Releases::Many(list) = serde_json::from_str(json).unwrap() else { panic!("lista") };
        assert_eq!(newest(list).unwrap().0.to_string(), "0.1.4");
        assert!(matches!(serde_json::from_str::<Releases>(r#"{"tag_name":"v1.0.0"}"#).unwrap(), Releases::One(_)));
    }

    /// Mot riktiga GitHub (nätverk): `cargo test -p remotish-desktop -- --ignored github`.
    #[test]
    #[ignore]
    fn github_is_reachable_over_tls() {
        let found = fetch_latest().expect("GitHub nås över TLS");
        assert!(found.is_some(), "en release med installationsprogram");
    }
}
