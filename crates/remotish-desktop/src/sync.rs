//! Synkmappar: Active Directory (LDAP) → anslutningsmapp och KeePass → mapp med
//! inloggningsuppgifter. Hämtningen sker utan kontrollerns lås; resultatet tillämpas och sparas.
//!
//! **Synka nu**: på en mapp med en synkroll (`Sync_ActiveDirectory`, `Sync_Csv`,
//! `Virtualization_VMware`, `Virtualization_HyperV`) körs mappens synk igen med de sparade
//! inställningarna; menyvalet syns bara på sådana mappar och kräver `SyncRun` på mappen.
//!
//! * **Synkmappar i Rockets format** (blocken i `remotish_core::rocket_sync`): CSV körs med
//!   `remotish_sync::csv`, AD med `remotish_sync::rocket_ad` (
//!   Windows LDAP med Negotiate, lösenordsfrågan för uppgifter utan sparat lösenord); VMware och Hyper-V läses och
//!   ändras men kräver vSphere-/Hyper-V-API:erna, så "Synka nu" svarar med vad som krävs. Mappen är en synkmapp när
//!   den har rollen (`ItemRoles`); nya synkmappar skapas med roll och block ([`rocket_sync_folder_create`]) och
//!   rollerna visas/ändras med [`item_roles_get`]/[`item_role_add`]/[`item_role_remove`]. Efter en lyckad synk
//!   skriver Remotish tillbaka blocket med `LastSync` och ändringsloggens "SyncSuccessful".
//! * **Remotish synkmappar** (AD och KeePass): källan sparas i ett eget block på mappen
//!   ([`SYNC_SOURCE_BLOCK`], lösenordet DPAPI-skyddat) och samma synk körs igen.

use crate::commands::Shared;
use crate::controller::Controller;
use remotish_core::rocket_sync::{self, AdSyncSettings, CsvSyncSettings, DeleteOption, RocketSync};
use remotish_core::{Protocol, ids};
use remotish_sync::SyncReport;
use remotish_sync::ad::{AdSource, AdSyncOptions};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use tauri::State;
use uuid::Uuid;

type R<T> = Result<T, String>;

/// Remotish block med synkmappens källa (delad rad på mappen).
pub const SYNC_SOURCE_BLOCK: Uuid = uuid::uuid!("5A3C1E2B-7F40-4D2B-9B61-52454D4F5404");

/// Källan som "Synka nu" kör igen. Lösenorden är DPAPI-skyddade för Windows-användaren.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum SyncSource {
    #[serde(rename_all = "camelCase")]
    Ad {
        url: String,
        user: String,
        password: Option<String>,
        base_dn: String,
        include_disabled: bool,
        no_tls_verify: bool,
        ou_subfolders: bool,
        protocol: Option<Protocol>,
    },
    #[serde(rename_all = "camelCase")]
    KeePass { path: String, password: Option<String>, keyfile: String },
}

impl SyncSource {
    pub fn kind(&self) -> &'static str {
        match self {
            SyncSource::Ad { .. } => "ad",
            SyncSource::KeePass { .. } => "keepass",
        }
    }
}

fn protect(pw: &str) -> Option<String> {
    (!pw.is_empty()).then(|| remotish_core::secret::protect_password(pw).ok()).flatten()
}

fn unprotect(pw: &Option<String>) -> R<String> {
    match pw {
        Some(p) => remotish_core::secret::unprotect_password(p).map_err(|e| format!("Det sparade lösenordet för synken kunde inte läsas: {e}")),
        None => Ok(String::new()),
    }
}

/// Synkmappens sparade källa.
pub fn sync_source(snapshot: &remotish_core::Snapshot, folder: Uuid) -> Option<SyncSource> {
    snapshot
        .properties
        .iter()
        .find(|p| p.item_id == folder && p.user_id.is_nil() && p.role_property_id == SYNC_SOURCE_BLOCK)
        .and_then(|p| serde_json::from_str(&p.data).ok())
}

/// Sorten för trädet: synkroller i Rockets format ("rocket-ad", "rocket-csv", "rocket-vmware",
/// "rocket-hyperv") före Remotish egna källor ("ad"/"keepass").
pub fn sync_source_kind(snapshot: &remotish_core::Snapshot, folder: Uuid) -> Option<&'static str> {
    if let Some(r) = rocket_sync::folder_sync(snapshot, folder) {
        return Some(match r {
            RocketSync::Ad(_) => "rocket-ad",
            RocketSync::Csv(_) => "rocket-csv",
            RocketSync::VMware(_) => "rocket-vmware",
            RocketSync::HyperV(_) => "rocket-hyperv",
        });
    }
    sync_source(snapshot, folder).map(|s| s.kind())
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct AdForm {
    pub url: String,
    pub user: String,
    pub password: String,
    pub base_dn: String,
    pub include_disabled: bool,
    pub no_tls_verify: bool,
    pub ou_subfolders: bool,
    pub folder: String,
    /// Protokoll för nya anslutningar (standard RDP).
    pub protocol: Option<Protocol>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct KeePassForm {
    pub path: String,
    pub password: String,
    pub keyfile: String,
    pub folder: String,
}

#[derive(Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct SyncOutcome {
    /// AD-synken behöver lösenordet för inloggningsuppgiften (namnet); inget har synkats.
    pub password_for: Option<String>,
    pub folder: Uuid,
    pub found: usize,
    pub added: usize,
    pub updated: usize,
    pub removed: usize,
    /// CSV: radnummer som hoppades över (fel antal fält).
    pub skipped: Vec<usize>,
}

impl Controller {
    /// Hittar eller skapar en mapp med namnet `name` direkt under `root`.
    pub fn sync_folder(&mut self, root: Uuid, name: &str) -> R<Uuid> {
        if let Some(i) = self.snapshot.items.iter().find(|i| i.parent_id == root && i.text == name && i.node_type.is_folder()) {
            return Ok(i.id);
        }
        self.snapshot.add_folder(root, name).map_err(|e| e.to_string())
    }

    /// Sparar mappens källa för "Synka nu".
    fn save_sync_source(&mut self, folder: Uuid, source: &SyncSource) {
        let block = remotish_core::PropertyBlock { item_id: folder, user_id: Uuid::nil(), role_property_id: SYNC_SOURCE_BLOCK, data: serde_json::to_string(source).unwrap_or_default() };
        if sync_source(&self.snapshot, folder).as_ref() != Some(source) {
            self.snapshot.record(remotish_core::Change::UpsertProperty(block));
        }
    }

    fn finish_sync(&mut self, what: &str, folder: Uuid, found: usize, r: SyncReport) -> SyncOutcome {
        self.persist();
        self.set_status(format!("{what}: {found} hittade, {} nya, {} ändrade, {} borttagna", r.added, r.updated, r.removed));
        SyncOutcome { folder, found, added: r.added, updated: r.updated, removed: r.removed, ..Default::default() }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Källan sparas i Remotish block på mappen; lösenordet är DPAPI-skyddat och syns inte i blocket.
    #[test]
    fn sync_source_block_round_trip() {
        let mut s = remotish_core::Snapshot::with_rocket_roots();
        let folder = s.add_folder(ids::ROOT_CREDENTIALS, "KeePass").unwrap();
        let src = SyncSource::KeePass { path: "C:\\x.kdbx".into(), password: protect("Hemligt-1"), keyfile: String::new() };
        s.record(remotish_core::Change::UpsertProperty(remotish_core::PropertyBlock { item_id: folder, user_id: Uuid::nil(), role_property_id: SYNC_SOURCE_BLOCK, data: serde_json::to_string(&src).unwrap() }));
        assert_eq!(sync_source(&s, folder), Some(src.clone()));
        assert_eq!(sync_source_kind(&s, folder), Some("keepass"));
        assert_eq!(sync_source_kind(&s, ids::ROOT_CREDENTIALS), None);
        let json = serde_json::to_string(&src).unwrap();
        assert!(!json.contains("Hemligt-1"), "{json}");
        let SyncSource::KeePass { password, .. } = src else { unreachable!() };
        assert_eq!(unprotect(&password).unwrap(), "Hemligt-1");
        assert_eq!(protect(""), None);
    }
}

fn folder_name(name: &str, default: &str) -> String {
    Some(name.trim()).filter(|n| !n.is_empty()).unwrap_or(default).to_string()
}

#[tauri::command]
pub async fn sync_ad(state: State<'_, Shared>, form: AdForm) -> R<SyncOutcome> {
    let source = SyncSource::Ad {
        url: form.url.trim().to_string(),
        user: form.user.trim().to_string(),
        password: protect(&form.password),
        base_dn: form.base_dn.trim().to_string(),
        include_disabled: form.include_disabled,
        no_tls_verify: form.no_tls_verify,
        ou_subfolders: form.ou_subfolders,
        protocol: form.protocol,
    };
    run_ad(&state, &form, None, source).await
}

/// AD-synken: till mappen `folder` ("Synka nu") eller mappen med formulärets namn.
async fn run_ad(state: &Shared, form: &AdForm, folder: Option<Uuid>, source: SyncSource) -> R<SyncOutcome> {
    state.lock().require_writable()?;
    if !form.url.trim().starts_with("ldap://") && !form.url.trim().starts_with("ldaps://") {
        return Err("Servern ska börja med ldap:// eller ldaps://".into());
    }
    let mut src = AdSource::new(form.url.trim(), form.user.trim(), &form.password, form.base_dn.trim());
    src.include_disabled = form.include_disabled;
    src.no_tls_verify = form.no_tls_verify;
    state.lock().set_status(format!("Hämtar datorer från {}…", form.url.trim()));
    let computers = tokio::task::spawn_blocking(move || remotish_sync::ad::fetch_computers(&src))
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())?;
    let mut c = state.lock();
    c.require_create(ids::ROOT_CONNECTIONS)?;
    let folder = match folder {
        Some(f) => f,
        None => c.sync_folder(ids::ROOT_CONNECTIONS, &folder_name(&form.folder, "Active Directory"))?,
    };
    let opts = AdSyncOptions {
        protocol: form.protocol.unwrap_or(Protocol::Rdp),
        ou_subfolders: form.ou_subfolders,
        base_dn: Some(form.base_dn.trim().to_string()).filter(|b| !b.is_empty()),
    };
    let report = remotish_sync::ad::apply_ad_sync_with_options(&mut c.snapshot, folder, &computers, &opts).map_err(|e| e.to_string())?;
    c.save_sync_source(folder, &source);
    Ok(c.finish_sync("Active Directory", folder, computers.len(), report))
}

#[tauri::command]
pub async fn sync_keepass(state: State<'_, Shared>, form: KeePassForm) -> R<SyncOutcome> {
    let source = SyncSource::KeePass { path: form.path.trim().to_string(), password: protect(&form.password), keyfile: form.keyfile.trim().to_string() };
    run_keepass(&state, &form, None, source).await
}

async fn run_keepass(state: &Shared, form: &KeePassForm, folder: Option<Uuid>, source: SyncSource) -> R<SyncOutcome> {
    state.lock().require_writable()?;
    let path = PathBuf::from(form.path.trim());
    if form.path.trim().is_empty() {
        return Err("Välj en KeePass-databas (.kdbx)".into());
    }
    let keyfile = Some(PathBuf::from(form.keyfile.trim())).filter(|p| !p.as_os_str().is_empty());
    let password = form.password.clone();
    let entries = tokio::task::spawn_blocking(move || remotish_sync::keepass::read(&path, &password, keyfile.as_deref()))
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())?;
    let mut c = state.lock();
    c.require_create(ids::ROOT_CREDENTIALS)?;
    let folder = match folder {
        Some(f) => f,
        None => c.sync_folder(ids::ROOT_CREDENTIALS, &folder_name(&form.folder, "KeePass"))?,
    };
    let report = remotish_sync::keepass::apply_vault_sync(&mut c.snapshot, folder, &entries).map_err(|e| e.to_string())?;
    c.save_sync_source(folder, &source);
    Ok(c.finish_sync("KeePass", folder, entries.len(), report))
}

/// Källan för en synkmapp (utan lösenord), för webbvyn.
#[tauri::command]
pub fn sync_source_get(state: State<Shared>, id: Uuid) -> Option<serde_json::Value> {
    let c = state.lock();
    let mut v = serde_json::to_value(sync_source(&c.snapshot, id)?).ok()?;
    if let Some(o) = v.as_object_mut() {
        let has = o.get("password").is_some_and(|p| !p.is_null());
        o.remove("password");
        o.insert("hasPassword".into(), has.into());
    }
    Some(v)
}

/// "Synka nu" på en synkmapp: kör den sparade synken igen (kräver `SyncRun` på mappen).
#[tauri::command]
pub async fn sync_now(state: State<'_, Shared>, id: Uuid, password: Option<String>) -> R<SyncOutcome> {
    let source = {
        let c = state.lock();
        let item = c.snapshot.item(id).cloned().ok_or("Mappen finns inte")?;
        if !c.guard().item_allows(id, remotish_core::security::SYNC_RUN) {
            return Err(crate::rights::denied(&format!("synka ”{}”", item.text), remotish_core::security::SYNC_RUN));
        }
        match rocket_sync::folder_sync(&c.snapshot, id) {
            Some(r) => Err((item.text.clone(), r)),
            None => Ok(sync_source(&c.snapshot, id).ok_or_else(|| format!("”{}” är ingen synkmapp (ingen sparad källa).", item.text))?),
        }
    };
    // Synkroller i Rockets format går före Remotish egna källor.
    let source = match source {
        Ok(s) => s,
        Err((name, r)) => return run_rocket(&state, id, &name, r, password).await,
    };
    match &source {
        SyncSource::Ad { url, user, password, base_dn, include_disabled, no_tls_verify, ou_subfolders, protocol } => {
            let form = AdForm {
                url: url.clone(),
                user: user.clone(),
                password: unprotect(password)?,
                base_dn: base_dn.clone(),
                include_disabled: *include_disabled,
                no_tls_verify: *no_tls_verify,
                ou_subfolders: *ou_subfolders,
                folder: String::new(),
                protocol: *protocol,
            };
            run_ad(&state, &form, Some(id), source.clone()).await
        }
        SyncSource::KeePass { path, password, keyfile } => {
            let form = KeePassForm { path: path.clone(), password: unprotect(password)?, keyfile: keyfile.clone(), folder: String::new() };
            run_keepass(&state, &form, Some(id), source.clone()).await
        }
    }
}

// ---------- synkroller i Rockets format ----------

/// Vad Remotish behöver för att köra en synk mot VMware/Hyper-V.
fn virtualization_required(name: &str, r: &RocketSync) -> String {
    match r {
        RocketSync::VMware(v) => format!(
            "”{name}” synkas mot VMware ”{}” (vSphere-API:t). Det kräver en vCenter-/ESXi-server och VMware-synk, som Remotish inte har – synka mappen med ett program som har det.",
            if v.host.is_empty() { "(ingen värd angiven)" } else { &v.host }
        ),
        RocketSync::HyperV(h) => format!(
            "”{name}” synkas mot Hyper-V-värden ”{}” (WMI/PowerShell). Det kräver en Hyper-V-värd och Hyper-V-synk, som Remotish inte har – synka mappen med ett program som har det.",
            if h.host.is_empty() { "(ingen värd angiven)" } else { &h.host }
        ),
        _ => String::new(),
    }
}

/// Inloggningen för AD-synken: utan
/// `CredentialsId` den inloggades Windows-identitet (`None`); med uppgift dess användare och lösenord.
/// Lösenordet frågas efter när uppgiften har `AlwaysPromptForPassword`, och även när lösenordet
/// bara finns krypterat i Rockets format.
pub enum AdLogin {
    Identity,
    Credential(remotish_sync::rocket_ad::Credential),
    /// Lösenordet behövs: uppgiftens namn.
    NeedPassword(String),
}

fn ad_login(c: &Controller, s: &AdSyncSettings, name: &str, prompted: Option<String>) -> R<AdLogin> {
    let Some(cred_id) = s.credentials_id else { return Ok(AdLogin::Identity) };
    let Some(cred_name) = c.snapshot.item(cred_id).map(|i| i.text.clone()) else {
        return Err(format!("”{name}”: inloggningsuppgiften för synken finns inte."));
    };
    let Some(cred) = c.snapshot.effective_credential(cred_id, c.user_id()) else {
        return Err(format!("”{name}”: inloggningsuppgiften ”{cred_name}” kunde inte läsas."));
    };
    let password = match prompted {
        Some(p) => p,
        None if cred.always_prompt => return Ok(AdLogin::NeedPassword(cred_name)),
        None => match cred.protected_password {
            Some(p) => remotish_core::secret::unprotect_password(&p).map_err(|e| format!("Lösenordet för ”{cred_name}” kunde inte läsas: {e}"))?,
            None => return Ok(AdLogin::NeedPassword(cred_name)),
        },
    };
    // Domänen tas bara ur namnet (`domän\namn`, `namn@domän`), annars
    // domänen som synken ansluter till; uppgiftens domänfält används inte (se `rocket_ad::connect`).
    Ok(AdLogin::Credential(remotish_sync::rocket_ad::Credential { user: cred.username, domain: String::new(), password }))
}

/// Servern för en domän: Remotish källa på mappen (`ldap(s)://värd[:port]`, t.ex. en domänkontrollant som
/// inte nås via domännamnet) eller domänen ur DN:et (`värd[:636]`). Returnerar (server, LDAPS).
fn ad_server(override_url: Option<&str>, domain: &str) -> (String, bool) {
    if let Some(url) = override_url.map(str::trim).filter(|u| !u.is_empty()) {
        let ssl = url.to_ascii_lowercase().starts_with("ldaps://");
        let host = url.split_once("://").map(|x| x.1).unwrap_or(url).trim_end_matches('/');
        return (host.to_string(), ssl);
    }
    match domain.strip_suffix(":636") {
        Some(d) => (d.to_string(), true),
        None => (domain.to_string(), false),
    }
}

/// Rockets AD-synk (`SyncHelper.SyncAD`, se `remotish_sync::rocket_ad`).
async fn run_rocket_ad(state: &Shared, id: Uuid, name: &str, s: &AdSyncSettings, password: Option<String>) -> R<SyncOutcome> {
    let (login, url) = {
        let c = state.lock();
        c.require_writable()?;
        if s.ou.is_empty() {
            return Err(format!("”{name}”: ingen OU är angiven. Synken kan inte köras."));
        }
        let login = ad_login(&c, s, name, password)?;
        let url = match sync_source(&c.snapshot, id) {
            Some(SyncSource::Ad { url, .. }) => Some(url),
            _ => None,
        };
        (login, url)
    };
    let cred = match login {
        AdLogin::NeedPassword(cred) => return Ok(SyncOutcome { folder: id, password_for: Some(cred), ..Default::default() }),
        AdLogin::Identity => None,
        AdLogin::Credential(c) => Some(c),
    };
    state.lock().set_status(format!("AD-synk för ”{name}”…"));
    let settings = s.clone();
    let source = tokio::task::spawn_blocking(move || {
        let mut open = |domain: &str| {
            let (server, ssl) = ad_server(url.as_deref(), domain);
            remotish_sync::rocket_ad::connect(&server, ssl, cred.as_ref())
        };
        remotish_sync::rocket_ad::build_source(&mut open, &settings)
    })
    .await
    .map_err(|e| e.to_string())?
    .map_err(|e| format!("”{name}”: fel vid läsning från Active Directory, synken avbröts: {e}"))?;
    let mut c = state.lock();
    let report = remotish_sync::rocket_ad::apply(&mut c.snapshot, id, s, &source).map_err(|e| e.to_string())?;
    Ok(c.finish_rocket_sync(id, name, rocket_sync::blocks::SYNC_FOLDER_ACTIVE_DIRECTORY, "Active Directory", remotish_sync::rocket_ad::count(&source), report))
}

/// CSV-synken.
async fn run_rocket_csv(state: &Shared, id: Uuid, name: &str, s: &CsvSyncSettings) -> R<SyncOutcome> {
    state.lock().require_writable()?;
    let (path, delimiter) = (s.source_file.clone(), s.delimiter);
    let src = tokio::task::spawn_blocking(move || remotish_sync::csv::read(&path, delimiter)).await.map_err(|e| e.to_string())?.map_err(|e| format!("”{name}”: {e}"))?;
    let mut c = state.lock();
    let report = remotish_sync::csv::apply_csv_sync(&mut c.snapshot, id, &src, s.delete_option).map_err(|e| e.to_string())?;
    let mut out = c.finish_rocket_sync(id, name, rocket_sync::blocks::SYNC_FOLDER_CSV, "CSV", src.rows.len(), report);
    out.skipped = src.skipped;
    if !out.skipped.is_empty() {
        c.set_status(format!("CSV: {} rader hoppades över (fel antal fält): {:?}", out.skipped.len(), out.skipped));
    }
    Ok(out)
}

async fn run_rocket(state: &Shared, id: Uuid, name: &str, r: RocketSync, password: Option<String>) -> R<SyncOutcome> {
    // Utan blocket kan synken inte köras.
    if !rocket_sync::has_block(&state.lock().snapshot, id, &r) {
        return Err(format!("”{name}” saknar synkens inställningar. Öppna synkinställningarna och spara dem."));
    }
    match &r {
        RocketSync::Csv(s) => run_rocket_csv(state, id, name, s).await,
        RocketSync::Ad(s) => run_rocket_ad(state, id, name, s, password).await,
        RocketSync::VMware(_) | RocketSync::HyperV(_) => Err(virtualization_required(name, &r)),
    }
}

impl Controller {
    /// Efter synken: blocket får `LastSync`, ändringsloggen
    /// "SyncSuccessful" och miljön sparas.
    fn finish_rocket_sync(&mut self, id: Uuid, name: &str, block: Uuid, what: &str, found: usize, r: SyncReport) -> SyncOutcome {
        if let Some(data) = rocket_sync::folder_block(&self.snapshot, id, block).and_then(|d| rocket_sync::with_last_sync(d, chrono::Utc::now())) {
            self.snapshot.record(remotish_core::Change::UpsertProperty(remotish_core::PropertyBlock { item_id: id, user_id: Uuid::nil(), role_property_id: block, data }));
        }
        self.log_change(id, name, "SyncSuccessful", &[]);
        self.finish_sync(what, id, found, r)
    }
}

/// Synkinställningarna för mappen (Rockets format, utan lösenord), för webbvyn.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RocketSyncInfo {
    pub sync: RocketSync,
    /// Inloggningsuppgiftens namn (AD, VMware, Hyper-V).
    pub credential_name: Option<String>,
    /// Vad som krävs när Remotish inte kan köra synken (VMware, Hyper-V).
    pub requires: Option<String>,
}

#[tauri::command]
pub fn rocket_sync_get(state: State<Shared>, id: Uuid) -> Option<RocketSyncInfo> {
    let c = state.lock();
    let sync = rocket_sync::folder_sync(&c.snapshot, id)?;
    let name = c.snapshot.item(id).map(|i| i.text.clone()).unwrap_or_default();
    let cred = match &sync {
        RocketSync::Ad(s) => s.credentials_id,
        RocketSync::VMware(s) => s.cred_id,
        RocketSync::HyperV(s) => s.cred_id,
        RocketSync::Csv(_) => None,
    };
    let requires = matches!(sync, RocketSync::VMware(_) | RocketSync::HyperV(_)).then(|| virtualization_required(&name, &sync));
    Some(RocketSyncInfo { credential_name: cred.and_then(|cr| c.snapshot.item(cr).map(|i| i.text.clone())), sync, requires })
}

/// Inställningarna för en synkmapp i Rockets format (en sida per roll).
#[derive(Deserialize, Debug)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum RocketSyncForm {
    #[serde(rename_all = "camelCase")]
    Csv { source_file: String, delimiter: String, delete_option: i64, import_only: bool, message_import: bool },
    #[serde(rename_all = "camelCase")]
    Ad {
        #[serde(default)]
        sync_type: i64,
        ou: String,
        exclude_ou: String,
        credentials_id: Option<Uuid>,
        use_ssl: bool,
        protocol: Protocol,
        include_structure: bool,
        sync_deactivated_objects: bool,
        delete_option: i64,
        sync_only_os_type: i64,
        #[serde(default)]
        name_mapping: i64,
        #[serde(default)]
        flat_sync: bool,
        #[serde(default)]
        no_description: bool,
        #[serde(default)]
        no_destination: bool,
        #[serde(default)]
        create_root_node: bool,
        #[serde(default)]
        ignore_destination: bool,
        #[serde(default)]
        custom: [String; 3],
    },
    #[serde(rename = "vmware", rename_all = "camelCase")]
    VMware { host: String, cred_id: Option<Uuid>, sync_type: i64, delete_option: i64, flat_sync: bool },
    #[serde(rename = "hyperV", rename_all = "camelCase")]
    HyperV { host: String, cred_id: Option<Uuid>, delete_option: i64, ignore_destination: bool, flat_sync: bool },
}

/// Formulärets synk; `existing` ger fält som formuläret inte visar (t.ex. `LastSync`).
pub fn form_sync(existing: Option<&RocketSync>, form: &RocketSyncForm) -> R<RocketSync> {
    Ok(match form {
        RocketSyncForm::Csv { source_file, delimiter, delete_option, import_only, message_import } => {
            let old = match existing {
                Some(RocketSync::Csv(o)) => o.clone(),
                _ => CsvSyncSettings::default(),
            };
            let delimiter = match delimiter.as_str() {
                "\\t" | "tab" => '\t',
                d => d.chars().next().ok_or("Ange en avgränsare")?,
            };
            RocketSync::Csv(CsvSyncSettings { source_file: source_file.trim().to_string(), delimiter, delete_option: DeleteOption::from_code(*delete_option), import_only: *import_only, message_import: *message_import, ..old })
        }
        RocketSyncForm::Ad {
            sync_type,
            ou,
            exclude_ou,
            credentials_id,
            use_ssl,
            protocol,
            include_structure,
            sync_deactivated_objects,
            delete_option,
            sync_only_os_type,
            name_mapping,
            flat_sync,
            no_description,
            no_destination,
            create_root_node,
            ignore_destination,
            custom,
        } => {
            let old = match existing {
                Some(RocketSync::Ad(o)) => o.clone(),
                _ => AdSyncSettings::default(),
            };
            // Gruppernas DN står på var sin rad (CRLF i formatet).
            let ou = if *sync_type == 1 { ou.trim().lines().map(str::trim).filter(|l| !l.is_empty()).collect::<Vec<_>>().join("\r\n") } else { ou.trim().to_string() };
            RocketSync::Ad(AdSyncSettings {
                sync_type: *sync_type,
                single_ou: !ou.contains("||"),
                ou,
                exclude_ou: exclude_ou.trim().to_string(),
                credentials_id: credentials_id.filter(|c| !c.is_nil()),
                use_ssl: *use_ssl,
                protocol: *protocol,
                include_structure: *include_structure,
                sync_deactivated_objects: *sync_deactivated_objects,
                delete_option: DeleteOption::from_code(*delete_option),
                sync_only_os_type: *sync_only_os_type,
                name_mapping: *name_mapping,
                flat_sync: *flat_sync,
                no_description: *no_description,
                no_destination: *no_destination,
                create_root_node: *create_root_node,
                ignore_destination: *ignore_destination,
                custom: custom.clone().map(|c| c.trim().to_string()),
                ..old
            })
        }
        RocketSyncForm::VMware { host, cred_id, sync_type, delete_option, flat_sync } => {
            let old = match existing {
                Some(RocketSync::VMware(o)) => o.clone(),
                _ => Default::default(),
            };
            RocketSync::VMware(rocket_sync::VmwareSyncSettings { host: host.trim().to_string(), cred_id: cred_id.filter(|c| !c.is_nil()), sync_type: *sync_type, delete_option: DeleteOption::from_code(*delete_option), flat_sync: *flat_sync, ..old })
        }
        RocketSyncForm::HyperV { host, cred_id, delete_option, ignore_destination, flat_sync } => {
            let old = match existing {
                Some(RocketSync::HyperV(o)) => o.clone(),
                _ => Default::default(),
            };
            RocketSync::HyperV(rocket_sync::HyperVSyncSettings {
                host: host.trim().to_string(),
                cred_id: cred_id.filter(|c| !c.is_nil()),
                delete_option: DeleteOption::from_code(*delete_option),
                ignore_destination: *ignore_destination,
                flat_sync: *flat_sync,
                ..old
            })
        }
    })
}

/// Sparar ändrade inställningar för en Rocket-synkmapp i Rockets format (kräver `_Edit_` på mappen).
#[tauri::command]
pub fn rocket_sync_set(state: State<Shared>, id: Uuid, form: RocketSyncForm) -> R<()> {
    let mut c = state.lock();
    c.require_writable()?;
    c.require_edit(id, "ändra synkinställningarna för")?;
    let existing = rocket_sync::folder_sync(&c.snapshot, id).ok_or("Mappen är ingen Rocket-synkmapp")?;
    let sync = form_sync(Some(&existing), &form)?;
    if sync.role() != existing.role() {
        return Err("Inställningarna hör till en annan synkroll än mappens.".into());
    }
    rocket_sync::set_sync(&mut c.snapshot, id, &sync).map_err(|e| e.to_string())?;
    c.persist();
    c.set_status("Synkinställningarna sparades i Rockets format");
    Ok(())
}

/// "Ny mapp" med en synkroll (mappen, rollen och rollens block).
#[tauri::command]
pub fn rocket_sync_folder_create(state: State<Shared>, parent: Uuid, name: String, form: RocketSyncForm) -> R<Uuid> {
    let mut c = state.lock();
    c.require_writable()?;
    c.require_create(parent)?;
    if c.snapshot.item(parent).map(|i| i.node_type) != Some(remotish_core::NodeType::FolderConnections) {
        return Err("Synkmappar skapas bland anslutningarna.".into());
    }
    let name = name.trim();
    if name.is_empty() {
        return Err("Ange ett namn".into());
    }
    let sync = form_sync(None, &form)?;
    let id = rocket_sync::create_sync_folder(&mut c.snapshot, parent, name, &sync).map_err(|e| e.to_string())?;
    c.persist();
    c.set_status(format!("Synkmappen ”{name}” skapades ({})", remotish_core::roles::info(sync.role()).map(|r| r.name).unwrap_or("synk")));
    Ok(id)
}

/// En roll på ett objekt för webbvyn.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RoleView {
    pub id: Uuid,
    pub name: String,
    pub rocket_name: String,
    /// "ad", "csv", "vmware", "hyperV" eller tomt för roller Remotish inte känner till.
    pub kind: String,
}

/// Objektets roller (`ItemRoles`).
#[tauri::command]
pub fn item_roles_get(state: State<Shared>, id: Uuid) -> R<Vec<RoleView>> {
    let c = state.lock();
    c.require_read(id, "visa rollerna för")?;
    Ok(c.snapshot
        .roles_of(id)
        .into_iter()
        .map(|r| match remotish_core::roles::info(r) {
            Some(i) => RoleView { id: r, name: i.name.into(), rocket_name: i.rocket_name.into(), kind: i.kind.into() },
            None => RoleView { id: r, name: format!("Roll {r}"), rocket_name: String::new(), kind: String::new() },
        })
        .collect())
}

/// Lägger till en synkroll med standardvärden och sparar.
#[tauri::command]
pub fn item_role_add(state: State<Shared>, id: Uuid, kind: String) -> R<()> {
    let mut c = state.lock();
    c.require_writable()?;
    c.require_edit(id, "ändra rollerna för")?;
    if c.snapshot.item(id).map(|i| i.node_type) != Some(remotish_core::NodeType::FolderConnections) {
        return Err("Synkroller finns bara på anslutningsmappar.".into());
    }
    let role = remotish_core::roles::by_kind(&kind).ok_or("Okänd roll")?;
    if let Some(other) = rocket_sync::folder_sync(&c.snapshot, id).filter(|s| s.role() != role.id) {
        let name = remotish_core::roles::info(other.role()).map(|r| r.name).unwrap_or("en synkroll");
        return Err(format!("Mappen har redan rollen {name}."));
    }
    let sync = match role.kind {
        "ad" => RocketSync::Ad(AdSyncSettings::default()),
        "csv" => RocketSync::Csv(CsvSyncSettings::default()),
        "vmware" => RocketSync::VMware(Default::default()),
        _ => RocketSync::HyperV(Default::default()),
    };
    rocket_sync::set_sync(&mut c.snapshot, id, &sync).map_err(|e| e.to_string())?;
    c.persist();
    Ok(())
}

/// Tar bort en roll och dess block (`BaseItemRolesRemove` + `PropertiesRemove`).
#[tauri::command]
pub fn item_role_remove(state: State<Shared>, id: Uuid, role: Uuid) -> R<()> {
    let mut c = state.lock();
    c.require_writable()?;
    c.require_edit(id, "ändra rollerna för")?;
    if !c.snapshot.remove_role(id, role).map_err(|e| e.to_string())? {
        return Err("Objektet har inte rollen.".into());
    }
    c.persist();
    Ok(())
}

#[cfg(test)]
mod rocket_tests {
    use super::*;

    #[test]
    fn helpers() {
        assert_eq!(ad_server(None, "corp.local"), ("corp.local".into(), false));
        assert_eq!(ad_server(None, "corp.local:636"), ("corp.local".into(), true));
        assert_eq!(ad_server(Some("ldaps://dc1:10636/"), "corp.local"), ("dc1:10636".into(), true));
        let hv = RocketSync::HyperV(rocket_sync::HyperVSyncSettings { host: "hv01".into(), ..Default::default() });
        assert!(virtualization_required("Hyper-V", &hv).contains("hv01"));
        assert!(virtualization_required("VM", &RocketSync::VMware(Default::default())).contains("ingen värd"));
    }

    #[test]
    fn form_writes_rockets_settings() {
        let old = RocketSync::Csv(CsvSyncSettings { last_sync: "2026-01-01T00:00:00Z".into(), ..Default::default() });
        let form = RocketSyncForm::Csv { source_file: " C:\\a.csv ".into(), delimiter: "\\t".into(), delete_option: 2, import_only: false, message_import: true };
        let RocketSync::Csv(back) = form_sync(Some(&old), &form).unwrap() else { panic!() };
        assert_eq!((back.source_file.as_str(), back.delimiter, back.delete_option, back.message_import, back.last_sync.as_str()), ("C:\\a.csv", '\t', DeleteOption::Nothing, true, "2026-01-01T00:00:00Z"));
        let form: RocketSyncForm = serde_json::from_value(serde_json::json!({
            "kind": "ad", "syncType": 0, "ou": "OU=A,DC=x,DC=y||OU=B,DC=x,DC=y", "excludeOu": "", "credentialsId": null, "useSsl": true,
            "protocol": "Ssh", "includeStructure": false, "syncDeactivatedObjects": false, "deleteOption": 0, "syncOnlyOsType": 1,
            "nameMapping": 3, "createRootNode": true, "noDescription": true, "custom": ["location", "", ""]
        }))
        .unwrap();
        let RocketSync::Ad(ad) = form_sync(None, &form).unwrap() else { panic!() };
        assert_eq!((ad.single_ou, ad.use_ssl, ad.protocol, ad.sync_only_os_type, ad.name_mapping, ad.create_root_node, ad.no_description), (false, true, Protocol::Ssh, 1, 3, true, true));
        assert_eq!(ad.custom[0], "location");
        let groups: RocketSyncForm = serde_json::from_value(serde_json::json!({
            "kind": "ad", "syncType": 1, "ou": "CN=G1,DC=x\nCN=G2,DC=x\n", "excludeOu": "", "credentialsId": null, "useSsl": false,
            "protocol": "Rdp", "includeStructure": true, "syncDeactivatedObjects": true, "deleteOption": 0, "syncOnlyOsType": 0
        }))
        .unwrap();
        let RocketSync::Ad(g) = form_sync(None, &groups).unwrap() else { panic!() };
        assert_eq!(g.ou, "CN=G1,DC=x\r\nCN=G2,DC=x", "grupperna på var sin rad (Environment.NewLine)");
        let vm: RocketSyncForm = serde_json::from_value(serde_json::json!({ "kind": "vmware", "host": "vc", "credId": null, "syncType": 1, "deleteOption": 1, "flatSync": true })).unwrap();
        assert!(matches!(form_sync(None, &vm).unwrap(), RocketSync::VMware(v) if v.host == "vc" && v.sync_type == 1 && v.flat_sync));
    }
}
