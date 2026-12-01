//! Flera markerade objekt: redigera gemensamma egenskaper ("Multi-Edit") och massåtgärder
//! i trädet (ta bort, flytta, favoriter, anslut alla).
//!
//! Beteende:
//! * Med fler än ett markerat objekt krävs den globala `AllowMultiEdit`, inga favoritlänkar och samma
//!   nodtyp för alla. Därefter öppnas egenskapsdialogen i multi-edit-läge.
//! * Fälten som går att multi-redigera har taggar (`MultiEdit:<tagg>`); varje fält har en kryssruta
//!   och bara ikryssade fält skrivs. Namnet (`Text`) finns inte bland dem.
//! * Sparningen gör allt i en transaktion, hoppar över objekt där användaren saknar både `_Edit_` och
//!   `_EditPer_`, och skriver bara de ikryssade fälten i varje objekts befintliga block. I fältet
//!   Destination ersätts `%Destination%` och `%Text%` med objektets gamla värden.
//! * "Redigera underobjekt" redigerar alla underobjekt av en vald sort i markerade mappar.
//!
//! * Samma dialog har "Remove Default Properties" och "Remove Personal Properties" (`PropertiesRemove`
//!   för valda block med `UserId` nil respektive användarens id; standardvärden bara med `_Edit_`),
//!   "Set Usage" (`PropertiesUsageSet` med användarens id, för `BaseRoles`/`BaseSecurity` och block i
//!   "Set Usage for all users" med nil) och "Set Usage for all users" (gemensam rad; "Ingen" tar bort den
//!   med `PropertiesUsageRemove`). Användningar som blocket inte tillåter hoppas över
//!   (`AllowedUsage::multi_edit_accepts`).
//!
//! Anropet använder fältnamnen (taggarna). Taggar för fält som Remotish inte har
//! (t.ex. `BaseTags`, `BaseIcon`, `RdpCompression`) vägras med ett tydligt fel.

use crate::commands::Shared;
use crate::controller::{Controller, PasswordRequest};
use crate::editor::{check_parent, normalize_connection};
use remotish_core::security::{self, ItemPermissions};
use remotish_core::settings::REMOTISH_CONNECTION_BLOCK;
use remotish_core::{ConnectionSettings, NodeType, PropertyUsage, Protocol, Section, Snapshot, secret};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use tauri::State;
use uuid::Uuid;

type R<T> = Result<T, String>;

/// Vilken rättighet en tagg kräver på varje objekt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Need {
    /// Namn och beskrivning (`ItemPermissions::properties`).
    Properties,
    /// Övriga inställningar (`ItemPermissions::settings`).
    Settings,
    /// Anslutningens inloggningskoppling (`ItemPermissions::credentials`).
    Credentials,
}

/// Taggar per nodtyp som Remotish kan multi-redigera (`MultiEdit:<tagg>`).
pub const CONNECTION_TAGS: [&str; 40] = [
    "BaseDescription",
    "BaseProtocol",
    "BaseDestination",
    "BaseUrl",
    "BaseIPAddress",
    "BaseMACAddress",
    "Custom1",
    "Custom2",
    "Custom3",
    "BasePreStartAppId",
    "BasePostStartAppId",
    "AssignedCredentialsId",
    "CredUsername",
    "CredDomain",
    "Port",
    "RdpPort",
    "SshPort",
    "TelnetPort",
    "VncPort",
    "DisplayWidth",
    "DisplayHeight",
    "DisplayLocation",
    "RdpMultiMonitor",
    "RdpConnectConsole",
    "RdpClipboard",
    "RdpLocalDrives",
    "RdpPrinter",
    "RdpGatewayServer",
    "RdpColorDepth",
    // `PlugInFreeRDP`s taggar (gäller bara FreeRDP-anslutningar).
    "FreeRdpPort",
    "FreeRdpConsole",
    "FreeRdpMultiMonitor",
    "FreeRdpClipboard",
    "FreeRdpLocalDrives",
    "FreeRdpPrinter",
    "FreeRdpGatewayServername",
    "FreeRdpColorDepth",
    "OpenSSHKeyFile",
    "OpenSSHPort",
    "SshLogfile",
];
pub const CREDENTIAL_TAGS: [&str; 5] = ["BaseDescription", "CredUsername", "CredDomain", "CredPassword", "CredPromptPassword"];
pub const APPLICATION_TAGS: [&str; 12] = [
    "BaseDescription",
    "ExtAppFilename",
    "ExtAppWorkingDir",
    "ExtAppArguments",
    "ExtAppStdIn",
    "ExtAppWaitForExit",
    "ExtAppMaxWaitForExit",
    "ExtAppIntegrate",
    "ExtAppMinIntegrate",
    "ExtAppMaxIntegrate",
    "ExtAppShell",
    "ExtAppTitle",
];
pub const FOLDER_TAGS: [&str; 1] = ["BaseDescription"];

/// Sorten objekt som multi-redigeras (kräver samma typ för alla).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum EditKind {
    Connection,
    Credential,
    Application,
    Folder,
}

impl EditKind {
    fn of(t: NodeType) -> Option<Self> {
        match t {
            NodeType::Connection => Some(Self::Connection),
            NodeType::Credential => Some(Self::Credential),
            NodeType::Application => Some(Self::Application),
            t if t.is_folder() && t != NodeType::FolderFavorites => Some(Self::Folder),
            _ => None,
        }
    }

    pub fn tags(self) -> &'static [&'static str] {
        match self {
            Self::Connection => &CONNECTION_TAGS,
            Self::Credential => &CREDENTIAL_TAGS,
            Self::Application => &APPLICATION_TAGS,
            Self::Folder => &FOLDER_TAGS,
        }
    }
}

fn need(kind: EditKind, tag: &str) -> Need {
    match (kind, tag) {
        (_, "BaseDescription") => Need::Properties,
        (EditKind::Connection, "AssignedCredentialsId" | "CredUsername" | "CredDomain") => Need::Credentials,
        _ => Need::Settings,
    }
}

// ---------- värden ----------

fn as_text(tag: &str, v: &Value) -> R<Option<String>> {
    match v {
        Value::Null => Ok(None),
        Value::String(s) => Ok(Some(s.trim().to_string()).filter(|s| !s.is_empty())),
        Value::Number(n) => Ok(Some(n.to_string())),
        _ => Err(format!("{tag}: förväntade text")),
    }
}

fn as_bool(tag: &str, v: &Value) -> R<bool> {
    v.as_bool().ok_or_else(|| format!("{tag}: förväntade sant eller falskt"))
}

fn as_num<T: TryFrom<u64>>(tag: &str, v: &Value) -> R<Option<T>> {
    let n = match v {
        Value::Null => return Ok(None),
        Value::String(s) if s.trim().is_empty() => return Ok(None),
        Value::String(s) => s.trim().parse::<u64>().map_err(|_| format!("{tag}: ogiltigt tal {s:?}"))?,
        Value::Number(n) => n.as_u64().ok_or_else(|| format!("{tag}: ogiltigt tal {n}"))?,
        _ => return Err(format!("{tag}: förväntade ett tal")),
    };
    T::try_from(n).map(Some).map_err(|_| format!("{tag}: talet {n} är för stort"))
}

fn as_id(tag: &str, v: &Value) -> R<Option<Uuid>> {
    match as_text(tag, v)? {
        None => Ok(None),
        Some(s) => Uuid::parse_str(&s).map(Some).map_err(|_| format!("{tag}: ogiltigt id {s:?}")),
    }
}

/// Fältet Destination: `%Destination%` och `%Text%` ersätts med objektets gamla värden
/// (skiftlägeskänsligt).
pub fn expand_destination(template: &str, old_destination: &str, text: &str) -> String {
    template.replace("%Destination%", old_destination).replace("%Text%", text)
}

fn port_tag_applies(tag: &str, p: Protocol) -> bool {
    match tag {
        "Port" => true,
        "RdpPort" => matches!(p, Protocol::Rdp | Protocol::FreeRdp),
        "SshPort" => matches!(p, Protocol::Ssh | Protocol::Sftp | Protocol::Ssh1),
        "OpenSSHPort" => p == Protocol::OpenSsh,
        "TelnetPort" => matches!(p, Protocol::Telnet | Protocol::TelnetTls),
        "VncPort" => p == Protocol::Vnc,
        "FreeRdpPort" => p == Protocol::FreeRdp,
        _ => false,
    }
}

fn protocol_of(tag: &str, v: &Value) -> R<Protocol> {
    serde_json::from_value::<Protocol>(v.clone()).map_err(|_| format!("{tag}: okänt protokoll {v}"))
}

/// Skriver en tagg i en anslutnings inställningar. `text` är objektets namn (för `%Text%`).
pub fn apply_connection_tag(s: &mut ConnectionSettings, tag: &str, v: &Value, text: &str) -> R<()> {
    match tag {
        "BaseProtocol" => s.protocol = protocol_of(tag, v)?,
        "BaseDestination" => {
            let t = as_text(tag, v)?.unwrap_or_default();
            s.host = expand_destination(&t, &s.host, text);
        }
        "BaseUrl" => s.url = as_text(tag, v)?,
        "BaseIPAddress" => s.ip_address = as_text(tag, v)?,
        "BaseMACAddress" => s.mac_address = as_text(tag, v)?,
        "Custom1" => s.custom1 = as_text(tag, v)?,
        "Custom2" => s.custom2 = as_text(tag, v)?,
        "Custom3" => s.custom3 = as_text(tag, v)?,
        "BasePreStartAppId" => s.pre_start_app = as_id(tag, v)?,
        "BasePostStartAppId" => s.post_start_app = as_id(tag, v)?,
        "AssignedCredentialsId" => s.credential_id = as_id(tag, v)?,
        "CredUsername" => s.username = as_text(tag, v)?,
        "CredDomain" => s.domain = as_text(tag, v)?,
        "Port" | "RdpPort" | "SshPort" | "OpenSSHPort" | "TelnetPort" | "VncPort" | "FreeRdpPort" => {
            if port_tag_applies(tag, s.protocol) {
                s.port = as_num::<u16>(tag, v)?;
            }
        }
        "DisplayWidth" => s.rdp.width = as_num(tag, v)?,
        "DisplayHeight" => s.rdp.height = as_num(tag, v)?,
        // `ConnectionPlace`: FullScreen, SeparateWindow eller TabView.
        "DisplayLocation" => match v.as_str().unwrap_or_default() {
            "FullScreen" => (s.rdp.fullscreen, s.rdp.external_client) = (true, false),
            "SeparateWindow" => (s.rdp.fullscreen, s.rdp.external_client) = (false, true),
            "TabView" => (s.rdp.fullscreen, s.rdp.external_client) = (false, false),
            other => return Err(format!("{tag}: okänt läge {other:?} (FullScreen, SeparateWindow eller TabView)")),
        },
        "RdpMultiMonitor" => s.rdp.multimon = as_bool(tag, v)?,
        "RdpConnectConsole" => s.rdp.admin_console = as_bool(tag, v)?,
        "RdpClipboard" => s.rdp.redirect_clipboard = as_bool(tag, v)?,
        "RdpLocalDrives" => s.rdp.redirect_drives = as_bool(tag, v)?,
        "RdpPrinter" => s.rdp.redirect_printers = as_bool(tag, v)?,
        "RdpGatewayServer" => s.rdp.gateway = as_text(tag, v)?,
        "RdpColorDepth" => s.rdp.color_depth = as_num(tag, v)?,
        // FreeRDP:s fält ändrar bara FreeRDP-anslutningar (de ligger i `FreeRDP_*`-blocken).
        "FreeRdpConsole" | "FreeRdpMultiMonitor" | "FreeRdpClipboard" | "FreeRdpLocalDrives" | "FreeRdpPrinter" | "FreeRdpGatewayServername" | "FreeRdpColorDepth" => {
            if s.protocol == Protocol::FreeRdp {
                match tag {
                    "FreeRdpConsole" => s.rdp.admin_console = as_bool(tag, v)?,
                    "FreeRdpMultiMonitor" => s.rdp.multimon = as_bool(tag, v)?,
                    "FreeRdpClipboard" => s.rdp.redirect_clipboard = as_bool(tag, v)?,
                    "FreeRdpLocalDrives" => s.rdp.redirect_drives = as_bool(tag, v)?,
                    "FreeRdpPrinter" => s.rdp.redirect_printers = as_bool(tag, v)?,
                    "FreeRdpGatewayServername" => s.rdp.gateway = as_text(tag, v)?,
                    _ => s.rdp.color_depth = as_num(tag, v)?,
                }
            }
        }
        "OpenSSHKeyFile" => s.identity_file = as_text(tag, v)?,
        "SshLogfile" => s.terminal.log_file = as_text(tag, v)?,
        _ => return Err(unknown_tag(tag)),
    }
    Ok(())
}

fn unknown_tag(tag: &str) -> String {
    format!("Fältet {tag} kan inte redigeras för flera objekt i Remotish.")
}

/// Ändringarna: taggar och nya värden (bara ikryssade fält skickas).
pub type Fields = BTreeMap<String, Value>;

/// Användningsåtgärderna i multi-edit, per del av anslutningsinställningarna
/// (`Section`, som följer egenskapsblockens användning).
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct MultiUsage {
    /// "Remove Default Properties": de delade värdena för delen återställs (kräver `_Edit_`).
    pub remove_default: Vec<Section>,
    /// "Remove Personal Properties": användarens personliga värden för delen tas bort.
    pub remove_personal: Vec<Section>,
    /// "Set Usage": användarens egen användningsrad (0 standard, 1 ärvd, 2 personlig).
    pub set_usage: Vec<(Section, i32)>,
    /// "Set Usage for all users": den gemensamma raden (-1 = ta bort).
    pub use_for_all: Vec<(Section, i32)>,
}

impl MultiUsage {
    pub fn is_empty(&self) -> bool {
        self.remove_default.is_empty() && self.remove_personal.is_empty() && self.set_usage.is_empty() && self.use_for_all.is_empty()
    }
}

/// Användningsåtgärderna för ett objekt. Returnerar falskt om objektet
/// hoppades över (rätt saknas).
fn apply_multi_usage(work: &mut Snapshot, id: Uuid, r: &ItemPermissions, usage: &MultiUsage, user: Uuid) -> R<bool> {
    if !(r.settings || r.edit_personal) {
        return Ok(false);
    }
    if !usage.use_for_all.is_empty() && !r.set_use_for_all {
        return Ok(false);
    }
    let protocol = work.effective_connection(id, user).map(|e| e.settings.protocol).unwrap_or(Protocol::Ssh);
    let e = |e: remotish_core::Error| e.to_string();
    let defaults = ConnectionSettings::default();
    // "Ta bort standardvärden" (bara med `_Edit_`): det delade egenskapsblocket tas bort och delen i Remotish
    // delade block återställs till standardvärden.
    if r.settings {
        for sec in usage.remove_default.iter().filter(|s| **s != Section::Connection) {
            work.remove_block(id, sec.usage_role(protocol), Uuid::nil());
            if let Some(mut shared) = work.remotish_connection_block(id, Uuid::nil()) {
                sec.copy(&defaults, &mut shared);
                work.set_connection_settings(id, &shared).map_err(e)?;
            }
        }
    }
    // "Remove Personal Properties": användarens rader för blocken tas bort; täcker valet alla delar som
    // kan vara personliga försvinner Remotish personliga block helt.
    if !user.is_nil() && !usage.remove_personal.is_empty() {
        for sec in usage.remove_personal.iter().filter(|s| **s != Section::Connection) {
            work.remove_block(id, sec.usage_role(protocol), user);
        }
        if Section::VARIABLE.iter().all(|s| usage.remove_personal.contains(s)) {
            work.remove_block(id, REMOTISH_CONNECTION_BLOCK, user);
        } else if let Some(mut personal) = work.remotish_connection_block(id, user) {
            for sec in &usage.remove_personal {
                sec.copy(&defaults, &mut personal);
            }
            work.set_connection_block_for(id, user, &personal).map_err(e)?;
        }
    }
    let for_all: Vec<Section> = usage.use_for_all.iter().map(|(s, _)| *s).collect();
    for (sec, code) in usage.set_usage.iter().filter(|(s, _)| *s != Section::Connection) {
        let u = PropertyUsage::from_code(*code);
        if u == PropertyUsage::Invalid || !sec.allowed(protocol).multi_edit_accepts(u) {
            continue;
        }
        let row_user = if for_all.contains(sec) { Uuid::nil() } else { user };
        if u == PropertyUsage::Personal && user.is_nil() {
            continue;
        }
        work.set_usage(id, sec.usage_role(protocol), row_user, Some(u)).map_err(e)?;
    }
    for (sec, code) in usage.use_for_all.iter().filter(|(s, _)| *s != Section::Connection) {
        let u = PropertyUsage::from_code(*code);
        if u != PropertyUsage::Invalid && !sec.allowed(protocol).multi_edit_accepts(u) {
            continue;
        }
        work.set_usage(id, sec.usage_role(protocol), Uuid::nil(), (u != PropertyUsage::Invalid).then_some(u)).map_err(e)?;
    }
    Ok(true)
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MultiEditOutcome {
    pub updated: usize,
    /// Objekt som hoppades över för att behörighet saknades.
    pub skipped: Vec<String>,
    /// Objekten som ändrades.
    #[serde(skip)]
    pub targets: Vec<Uuid>,
}

/// Kontrollerar en markering för multi-edit och returnerar sorten.
pub fn check_selection(s: &Snapshot, ids: &[Uuid]) -> R<EditKind> {
    if ids.is_empty() {
        return Err("Inga objekt är markerade.".into());
    }
    let mut kind = None;
    for id in ids {
        let item = s.item(*id).ok_or("Ett av objekten finns inte längre.")?;
        if matches!(item.node_type, NodeType::FavoritesLink | NodeType::FolderLink | NodeType::FolderFavorites) {
            return Err("Favoriter kan inte redigeras samtidigt.".into());
        }
        if item.parent_id.is_nil() {
            return Err("Rotmappar kan inte redigeras.".into());
        }
        let k = EditKind::of(item.node_type).ok_or_else(|| format!("”{}” kan inte redigeras samtidigt med andra objekt.", item.text))?;
        match kind {
            None => kind = Some(k),
            Some(prev) if prev != k => {
                return Err("Objekt av olika typ är markerade. Flera objekt kan bara redigeras samtidigt om alla har samma typ.".into());
            }
            _ => {}
        }
    }
    Ok(kind.expect("minst ett objekt"))
}

/// Multi-edit på en kopia av miljön: skriver de ikryssade fälten i alla objekt.
/// Objekt där `rights` saknar det som krävs hoppas över; ogiltiga värden avbryter allt (miljön
/// lämnas då orörd). Returnerar den ändrade kopian (med ändringsloggen) och utfallet.
#[cfg(test)]
pub fn multi_edit_snapshot(s: &Snapshot, rights: &dyn Fn(Uuid) -> ItemPermissions, ids: &[Uuid], fields: &Fields) -> R<(Snapshot, MultiEditOutcome)> {
    multi_edit_snapshot_with(s, rights, ids, fields, &MultiUsage::default(), Uuid::nil())
}

/// Som [`multi_edit_snapshot`], med användningsåtgärderna (`MultiUsage`) för användaren `user`.
pub fn multi_edit_snapshot_with(
    s: &Snapshot,
    rights: &dyn Fn(Uuid) -> ItemPermissions,
    ids: &[Uuid],
    fields: &Fields,
    usage: &MultiUsage,
    user: Uuid,
) -> R<(Snapshot, MultiEditOutcome)> {
    let kind = check_selection(s, ids)?;
    if fields.is_empty() && usage.is_empty() {
        return Err("Kryssa i minst ett fält att ändra.".into());
    }
    if !usage.is_empty() && !matches!(kind, EditKind::Connection | EditKind::Folder) {
        return Err("Användning och personliga värden finns bara för anslutningar och anslutningsmappar.".into());
    }
    if !usage.is_empty() && kind == EditKind::Folder && ids.iter().any(|id| s.item(*id).is_some_and(|i| i.node_type != NodeType::FolderConnections)) {
        return Err("Användning och personliga värden finns bara för anslutningsmappar.".into());
    }
    for tag in fields.keys() {
        if !kind.tags().contains(&tag.as_str()) {
            return Err(unknown_tag(tag));
        }
    }
    let mut skipped = Vec::new();
    let mut targets = Vec::new();
    for id in ids {
        let r = rights(*id);
        let ok = fields.keys().all(|t| match need(kind, t) {
            Need::Properties => r.properties,
            Need::Settings => r.settings,
            Need::Credentials => r.credentials,
        }) && (usage.is_empty() || r.settings || r.edit_personal);
        // Utan både `_Edit_` och `_EditPer_` lämnas objektet orört.
        if ok {
            targets.push(*id);
        } else {
            skipped.push(s.item(*id).map(|i| i.text.clone()).unwrap_or_default());
        }
    }
    if targets.is_empty() {
        return Err(format!("Behörighet saknas: du får inte ändra något av de markerade objekten ({}).", skipped.join(", ")));
    }
    {
        let mut work = s.clone();
        let password = match fields.get("CredPassword") {
            Some(v) => match as_text("CredPassword", v)? {
                Some(p) => Some(Some(secret::protect_password(&p).map_err(|e| e.to_string())?)),
                None => Some(None),
            },
            None => None,
        };
        for id in &targets {
            let item = work.item(*id).cloned().ok_or("Ett av objekten finns inte längre.")?;
            let fail = |e: String| format!("”{}”: {e}", item.text);
            if let Some(v) = fields.get("BaseDescription") {
                work.set_description(*id, as_text("BaseDescription", v)?).map_err(|e| fail(e.to_string()))?;
            }
            match kind {
                EditKind::Connection => {
                    let mut s = work.connection_settings(*id).unwrap_or_default();
                    let before = s.clone();
                    for (tag, v) in fields.iter().filter(|(t, _)| t.as_str() != "BaseDescription") {
                        apply_connection_tag(&mut s, tag, v, &item.text).map_err(fail)?;
                    }
                    if s.credential_id.is_some_and(|c| work.item(c).is_none_or(|i| i.node_type != NodeType::Credential)) {
                        return Err(fail("inloggningsuppgiften finns inte".into()));
                    }
                    let s = normalize_connection(s, Some(*id)).map_err(fail)?;
                    work.set_connection_settings(*id, &s).map_err(|e| fail(e.to_string()))?;
                    // Ändrade delar skrivs även i Rockets egna (delade) block i Rocket-miljöer (kompatibilitet).
                    let changed: Vec<(Section, Uuid)> = Section::ALL.iter().filter(|sec| !sec.same(&s, &before)).map(|sec| (*sec, Uuid::nil())).collect();
                    work.write_rocket_sections(*id, &s, &changed);
                }
                EditKind::Credential => {
                    let mut c = work.credential_settings(*id).unwrap_or_default();
                    for (tag, v) in fields {
                        match tag.as_str() {
                            "BaseDescription" => {}
                            "CredUsername" => c.username = as_text(tag, v)?.unwrap_or_default(),
                            "CredDomain" => c.domain = as_text(tag, v)?,
                            "CredPassword" => c.protected_password = password.clone().flatten(),
                            "CredPromptPassword" => c.always_prompt = as_bool(tag, v)?,
                            _ => return Err(unknown_tag(tag)),
                        }
                    }
                    work.set_credential_settings(*id, &c).map_err(|e| fail(e.to_string()))?;
                }
                EditKind::Application => {
                    let mut a = work.ext_app_settings(*id).unwrap_or_default();
                    for (tag, v) in fields {
                        match tag.as_str() {
                            "BaseDescription" => {}
                            "ExtAppFilename" => a.filename = as_text(tag, v)?.unwrap_or_default(),
                            "ExtAppWorkingDir" => a.working_dir = as_text(tag, v)?.unwrap_or_default(),
                            "ExtAppArguments" => a.arguments = v.as_str().unwrap_or_default().to_string(),
                            "ExtAppStdIn" => a.std_in = v.as_str().unwrap_or_default().to_string(),
                            "ExtAppWaitForExit" => a.wait_for_exit = as_bool(tag, v)?,
                            "ExtAppMaxWaitForExit" => a.max_wait_time_exit = as_num::<u32>(tag, v)?.unwrap_or(15).clamp(1, 3600),
                            "ExtAppIntegrate" => a.try_to_integrate = as_bool(tag, v)?,
                            "ExtAppMinIntegrate" => a.min_wait_time_integrate = as_num::<u32>(tag, v)?.unwrap_or(0),
                            "ExtAppMaxIntegrate" => a.max_wait_time_integrate = as_num::<u32>(tag, v)?.unwrap_or(15),
                            "ExtAppShell" => a.start_as_shell_process = as_bool(tag, v)?,
                            "ExtAppTitle" => a.title = as_text(tag, v)?.unwrap_or_default(),
                            _ => return Err(unknown_tag(tag)),
                        }
                    }
                    if a.filename.trim().is_empty() {
                        return Err(fail("ange program (sökväg till .exe)".into()));
                    }
                    work.set_ext_app_settings(*id, &a).map_err(|e| fail(e.to_string()))?;
                }
                EditKind::Folder => {}
            }
            if !usage.is_empty() && !apply_multi_usage(&mut work, *id, &rights(*id), usage, user)? {
                return Err(format!("Behörighet saknas: du får inte bestämma användningen för alla användare på ”{}” (kräver behörigheten {}).", item.text, security::SET_USE_FOR_ALL));
            }
        }
        let n = targets.len();
        Ok((work, MultiEditOutcome { updated: n, skipped, targets }))
    }
}

/// Markeringen utan objekt vars förfader också är markerad (en mapp tar med sig sitt innehåll).
pub fn topmost(s: &Snapshot, ids: &[Uuid]) -> Vec<Uuid> {
    let mut out = Vec::new();
    for id in ids {
        let mut p = s.item(*id).map(|i| i.parent_id);
        let mut covered = false;
        for _ in 0..512 {
            match p {
                Some(pid) if !pid.is_nil() => {
                    if ids.contains(&pid) {
                        covered = true;
                        break;
                    }
                    p = s.item(pid).map(|i| i.parent_id);
                }
                _ => break,
            }
        }
        if !covered && !out.contains(id) {
            out.push(*id);
        }
    }
    out
}

impl Controller {
    /// Multi-edit: global `AllowMultiEdit` för fler än ett objekt, sedan alla objekt i en
    /// transaktion (en sparning; en databasmiljö tillämpar den i en SQL-transaktion).
    pub fn multi_edit_with(&mut self, ids: &[Uuid], fields: &Fields, usage: &MultiUsage) -> R<MultiEditOutcome> {
        self.require_writable()?;
        let mut ids: Vec<Uuid> = ids.iter().map(|id| self.snapshot.resolve_link(*id).unwrap_or(*id)).collect();
        ids.dedup();
        if ids.len() > 1 {
            self.require_global(security::ALLOW_MULTI_EDIT, "redigera flera objekt samtidigt")?;
        }
        let (work, outcome) = {
            let g = self.guard();
            let user = g.user().user_id;
            multi_edit_snapshot_with(&self.snapshot, &|id| g.rights_for_tree(id), &ids, fields, usage, user)?
        };
        let backup = std::mem::replace(&mut self.snapshot, work);
        // Rocket-miljöer: en användare utan inloggningsuppgift får, som i redigeraren, en inloggningsuppgift
        // som bär användaren i Rockets format (`CredAssignment.CredentialsId`), i den delade raden som Multi-Edit skriver.
        if ["CredUsername", "CredDomain", "AssignedCredentialsId"].iter().any(|t| fields.contains_key(*t))
            && let Err(e) = self.link_inline_credentials(&outcome.targets)
        {
            self.snapshot = backup;
            return Err(e);
        }
        self.persist();
        let n = outcome.updated;
        self.set_status(if outcome.skipped.is_empty() {
            format!("Ändrade {n} objekt samtidigt")
        } else {
            format!("Ändrade {n} objekt samtidigt; {} hoppades över (behörighet saknas)", outcome.skipped.len())
        });
        Ok(outcome)
    }

    /// Inloggningsuppgifterna som bär användaren i Rockets format för anslutningar som Multi-Edit ändrat (se
    /// `Controller::link_inline_credential_at`): skapas i den första inloggningsmapp där användaren får
    /// skapa objekt (reglerna för nya objekt), återanvänds på `ExternalId` och tas bort när
    /// anslutningen får en inloggningsuppgift eller ingen användare. `CredAssignment` pekar sedan på den.
    fn link_inline_credentials(&mut self, targets: &[Uuid]) -> R<()> {
        if !self.snapshot.rocket_native_blocks {
            return Ok(());
        }
        for id in targets {
            let Some(item) = self.snapshot.item(*id).filter(|i| i.node_type == NodeType::Connection).cloned() else { continue };
            let Some(mut s) = self.snapshot.connection_settings(*id) else { continue };
            self.link_inline_credential_at(*id, &item.text, &mut s, Uuid::nil())?;
            self.snapshot.write_rocket_sections(*id, &s, &[(Section::Credentials, Uuid::nil())]);
        }
        Ok(())
    }

    /// Tar bort alla markerade objekt (hela markeringen på en gång). Alla kontrolleras först; saknas rätten för något tas inget bort.
    pub fn delete_many(&mut self, ids: &[Uuid]) -> R<usize> {
        self.require_writable()?;
        let ids = topmost(&self.snapshot, ids);
        for id in &ids {
            self.require_delete(*id)?;
        }
        let mut work = self.snapshot.clone();
        let mut n = 0;
        for id in &ids {
            if work.item(*id).is_some() {
                n += work.delete(*id).map_err(|e| e.to_string())?;
            }
        }
        self.snapshot = work;
        self.persist();
        Ok(n)
    }

    /// Flyttar alla markerade objekt till mappen (dra och släpp eller klipp ut/klistra in med flera
    /// objekt). Alla kontrolleras först (`TreeList_BeforeDragNode`/`TreeList_DragOver` per objekt).
    pub fn move_many(&mut self, ids: &[Uuid], parent: Uuid) -> R<usize> {
        self.require_writable()?;
        let ids: Vec<Uuid> = topmost(&self.snapshot, ids).into_iter().filter(|id| self.snapshot.item(*id).is_some_and(|i| i.parent_id != parent)).collect();
        let mut work = self.snapshot.clone();
        for id in &ids {
            self.require_move(*id, parent)?;
            let t = work.item(*id).map(|i| i.node_type).ok_or("Ett av objekten finns inte längre.")?;
            check_parent(&work, parent, t)?;
            work.move_item(*id, parent).map_err(|e| e.to_string())?;
        }
        self.snapshot = work;
        self.persist();
        Ok(ids.len())
    }

    /// Lägger till alla markerade anslutningar som favoriter.
    pub fn favorites_many(&mut self, ids: &[Uuid]) -> R<usize> {
        self.require_writable()?;
        let mut work = self.snapshot.clone();
        let mut n = 0;
        for id in ids {
            let item = work.item(*id).cloned().ok_or("Ett av objekten finns inte längre.")?;
            if item.node_type != NodeType::Connection {
                continue;
            }
            self.require_read(*id, "lägga till som favorit")?;
            if work.favorite_of(*id).is_none() {
                work.add_favorite(*id).map_err(|e| e.to_string())?;
                n += 1;
            }
        }
        self.snapshot = work;
        self.persist();
        Ok(n)
    }

    /// Anslutningarna som "Anslut alla" startar: markerade anslutningar och favoriter samt alla
    /// anslutningar i markerade mappar.
    pub fn connect_targets(&self, ids: &[Uuid]) -> Vec<Uuid> {
        let g = self.guard();
        let mut out: Vec<Uuid> = Vec::new();
        let tree = if g.active() { self.snapshot.tree_for(g.user()) } else { self.snapshot.tree(g.user().user_id) };
        fn walk(n: &remotish_core::TreeNode, out: &mut Vec<Uuid>) {
            if n.item.node_type == NodeType::Connection && !out.contains(&n.item.id) {
                out.push(n.item.id);
            }
            for c in &n.children {
                walk(c, out);
            }
        }
        for id in ids {
            let t = self.snapshot.resolve_link(*id).unwrap_or(*id);
            if let Some(node) = tree.find(t) {
                walk(node, &mut out);
            }
        }
        out
    }

    /// "Anslut alla": kräver behörigheten `ConnectAll` på varje objekt när behörigheterna är aktiverade.
    /// Returnerar lösenordsfrågorna för de anslutningar som behöver lösenord.
    pub fn connect_many(&mut self, ids: &[Uuid]) -> R<Vec<PasswordRequest>> {
        let targets = self.connect_targets(ids);
        if targets.is_empty() {
            return Err("Det finns inga anslutningar i markeringen.".into());
        }
        {
            let g = self.guard();
            for id in ids.iter().chain(targets.iter()) {
                if g.active() && !g.item_allows(*id, security::CONNECT_ALL) {
                    let text = self.snapshot.item(*id).map(|i| i.text.clone()).unwrap_or_default();
                    return Err(format!(
                        "Behörighet saknas: du får inte ansluta till alla i ”{text}” (kräver behörigheten {}).",
                        security::CONNECT_ALL
                    ));
                }
            }
        }
        let mut requests = Vec::new();
        let mut errors = Vec::new();
        for id in targets {
            match self.connect_item(id, None) {
                Ok(Some(r)) => requests.push(r),
                Ok(None) => {}
                Err(e) => errors.push(e),
            }
        }
        if !errors.is_empty() {
            self.set_status(format!("{} anslutningar kunde inte startas: {}", errors.len(), errors.join("; ")));
        }
        Ok(requests)
    }

    /// Underobjekten i markerade mappar som "Redigera underobjekt" ska omfatta
    /// (alla, anslutningar, inloggningsuppgifter, program eller mappar).
    pub fn descendants_of(&self, ids: &[Uuid], filter: &str) -> R<Vec<Uuid>> {
        let wanted = |t: NodeType| match filter {
            "connections" => t == NodeType::Connection,
            "credentials" => t == NodeType::Credential,
            "applications" => t == NodeType::Application,
            "folders" => t.is_folder(),
            _ => !matches!(t, NodeType::FavoritesLink | NodeType::FolderLink),
        };
        let g = self.guard();
        let tree = if g.active() { self.snapshot.tree_for(g.user()) } else { self.snapshot.tree(g.user().user_id) };
        let mut out = Vec::new();
        fn walk(n: &remotish_core::TreeNode, wanted: &dyn Fn(NodeType) -> bool, out: &mut Vec<Uuid>) {
            for c in &n.children {
                if wanted(c.item.node_type) && !out.contains(&c.item.id) {
                    out.push(c.item.id);
                }
                walk(c, wanted, out);
            }
        }
        for id in ids {
            if let Some(node) = tree.find(*id) {
                walk(node, &wanted, &mut out);
            }
        }
        if out.is_empty() {
            return Err("Hittade inga giltiga underobjekt i markeringen.".into());
        }
        Ok(out)
    }
}

// ---------- kommandon ----------

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MultiEditInfo {
    pub kind: EditKind,
    pub count: usize,
    /// Taggarna som går att ändra för sorten.
    pub tags: Vec<&'static str>,
    /// Värden som är lika i alla objekt (för att förifylla fälten), per tagg.
    pub common: BTreeMap<String, Value>,
    pub names: Vec<String>,
}

/// Gemensamma värden för de taggar som Remotish kan läsa tillbaka.
fn tag_values(s: &Snapshot, kind: EditKind, id: Uuid) -> BTreeMap<String, Value> {
    let mut m = BTreeMap::new();
    let Some(item) = s.item(id) else { return m };
    m.insert("BaseDescription".into(), Value::from(item.description.clone().unwrap_or_default()));
    match kind {
        EditKind::Connection => {
            let c = s.connection_settings(id).unwrap_or_default();
            m.insert("BaseProtocol".into(), serde_json::to_value(c.protocol).unwrap_or(Value::Null));
            m.insert("BaseDestination".into(), Value::from(c.host.clone()));
            m.insert("BaseUrl".into(), Value::from(c.url.clone().unwrap_or_default()));
            for (k, v) in [("BaseIPAddress", &c.ip_address), ("BaseMACAddress", &c.mac_address), ("Custom1", &c.custom1), ("Custom2", &c.custom2), ("Custom3", &c.custom3)] {
                m.insert(k.into(), Value::from(v.clone().unwrap_or_default()));
            }
            m.insert("CredUsername".into(), Value::from(c.username.clone().unwrap_or_default()));
            m.insert("CredDomain".into(), Value::from(c.domain.clone().unwrap_or_default()));
            m.insert("AssignedCredentialsId".into(), c.credential_id.map(|i| Value::from(i.to_string())).unwrap_or(Value::Null));
            m.insert("Port".into(), c.port.map(Value::from).unwrap_or(Value::Null));
            m.insert("RdpGatewayServer".into(), Value::from(c.rdp.gateway.clone().unwrap_or_default()));
            m.insert("OpenSSHKeyFile".into(), Value::from(c.identity_file.clone().unwrap_or_default()));
            m.insert("SshLogfile".into(), Value::from(c.terminal.log_file.clone().unwrap_or_default()));
        }
        EditKind::Credential => {
            let c = s.credential_settings(id).unwrap_or_default();
            m.insert("CredUsername".into(), Value::from(c.username));
            m.insert("CredDomain".into(), Value::from(c.domain.unwrap_or_default()));
            m.insert("CredPromptPassword".into(), Value::from(c.always_prompt));
        }
        EditKind::Application => {
            let a = s.ext_app_settings(id).unwrap_or_default();
            m.insert("ExtAppFilename".into(), Value::from(a.filename));
            m.insert("ExtAppArguments".into(), Value::from(a.arguments));
            m.insert("ExtAppWorkingDir".into(), Value::from(a.working_dir));
        }
        EditKind::Folder => {}
    }
    m
}

#[tauri::command]
pub fn items_multi_edit_info(state: State<Shared>, ids: Vec<Uuid>) -> R<MultiEditInfo> {
    let c = state.lock();
    let ids: Vec<Uuid> = ids.iter().map(|id| c.snapshot.resolve_link(*id).unwrap_or(*id)).collect();
    let kind = check_selection(&c.snapshot, &ids)?;
    if ids.len() > 1 {
        c.require_global(security::ALLOW_MULTI_EDIT, "redigera flera objekt samtidigt")?;
    }
    let mut common: Option<BTreeMap<String, Value>> = None;
    for id in &ids {
        let v = tag_values(&c.snapshot, kind, *id);
        common = Some(match common {
            None => v,
            Some(mut prev) => {
                prev.retain(|k, old| v.get(k) == Some(old));
                prev
            }
        });
    }
    let names = ids.iter().filter_map(|id| c.snapshot.item(*id).map(|i| i.text.clone())).collect();
    Ok(MultiEditInfo { kind, count: ids.len(), tags: kind.tags().to_vec(), common: common.unwrap_or_default(), names })
}

#[tauri::command]
pub fn items_multi_edit(state: State<Shared>, ids: Vec<Uuid>, fields: Fields, usage: Option<MultiUsage>) -> R<MultiEditOutcome> {
    state.lock().multi_edit_with(&ids, &fields, &usage.unwrap_or_default())
}

#[tauri::command]
pub fn items_descendants(state: State<Shared>, ids: Vec<Uuid>, filter: String) -> R<Vec<Uuid>> {
    state.lock().descendants_of(&ids, &filter)
}

#[tauri::command]
pub fn items_delete(state: State<Shared>, ids: Vec<Uuid>) -> R<usize> {
    state.lock().delete_many(&ids)
}

#[tauri::command]
pub fn items_move(state: State<Shared>, ids: Vec<Uuid>, parent: Uuid) -> R<usize> {
    state.lock().move_many(&ids, parent)
}

#[tauri::command]
pub fn items_add_favorites(state: State<Shared>, ids: Vec<Uuid>) -> R<usize> {
    state.lock().favorites_many(&ids)
}

#[tauri::command]
pub fn items_connect(state: State<Shared>, ids: Vec<Uuid>) -> R<Vec<PasswordRequest>> {
    state.lock().connect_many(&ids)
}

#[cfg(test)]
mod tests {
    use super::*;
    use remotish_core::{CredentialSettings, ids};
    use serde_json::json;

    fn env() -> (Snapshot, Vec<Uuid>, Uuid) {
        let mut s = Snapshot::with_rocket_roots();
        let f = s.add_folder(ids::ROOT_CONNECTIONS, "Servrar").unwrap();
        let conns = (1..=3)
            .map(|i| s.add_connection(f, &format!("srv{i}"), &ConnectionSettings { protocol: Protocol::Rdp, host: format!("srv{i}"), ..Default::default() }).unwrap())
            .collect();
        s.take_changes();
        (s, conns, f)
    }

    #[test]
    fn destination_variables() {
        assert_eq!(expand_destination("%Destination%.corp.local", "srv1", "Server 1"), "srv1.corp.local");
        assert_eq!(expand_destination("%Text%-mgmt", "10.0.0.1", "sw01"), "sw01-mgmt");
        assert_eq!(expand_destination("%destination%", "a", "b"), "%destination%", "skiftlägeskänsligt");
    }

    #[test]
    fn selection_rules() {
        let (mut s, conns, f) = env();
        assert_eq!(check_selection(&s, &conns).unwrap(), EditKind::Connection);
        let err = check_selection(&s, &[conns[0], f]).unwrap_err();
        assert!(err.contains("olika typ"), "{err}");
        let fav = s.add_favorite(conns[0]).unwrap();
        assert!(check_selection(&s, &[fav, conns[1]]).unwrap_err().contains("Favoriter"));
        assert!(check_selection(&s, &[ids::ROOT_CONNECTIONS]).is_err());
        let cred = s.add_credential(ids::ROOT_CREDENTIALS, "c", &CredentialSettings::default()).unwrap();
        assert_eq!(check_selection(&s, &[cred]).unwrap(), EditKind::Credential);
    }

    #[test]
    fn connection_tags_apply_only_checked_fields() {
        let mut c = ConnectionSettings { protocol: Protocol::Rdp, host: "srv1".into(), port: Some(3389), username: Some("adm".into()), ..Default::default() };
        apply_connection_tag(&mut c, "BaseDestination", &json!("%Destination%.corp"), "srv1").unwrap();
        apply_connection_tag(&mut c, "SshPort", &json!(2222), "srv1").unwrap();
        assert_eq!(c.port, Some(3389), "SshPort gäller inte RDP-anslutningar");
        apply_connection_tag(&mut c, "RdpPort", &json!("3390"), "srv1").unwrap();
        apply_connection_tag(&mut c, "DisplayLocation", &json!("FullScreen"), "srv1").unwrap();
        apply_connection_tag(&mut c, "RdpClipboard", &json!(false), "srv1").unwrap();
        assert_eq!((c.host.as_str(), c.port, c.rdp.fullscreen, c.rdp.redirect_clipboard), ("srv1.corp", Some(3390), true, false));
        assert_eq!(c.username.as_deref(), Some("adm"), "fält som inte skickas lämnas orörda");
        assert!(apply_connection_tag(&mut c, "BaseTags", &json!("x"), "srv1").is_err());
        assert!(apply_connection_tag(&mut c, "RdpPort", &json!("abc"), "srv1").is_err());
        apply_connection_tag(&mut c, "BaseIPAddress", &json!("10.0.0.9"), "srv1").unwrap();
        apply_connection_tag(&mut c, "BaseMACAddress", &json!("00-11-22-33-44-55"), "srv1").unwrap();
        apply_connection_tag(&mut c, "Custom2", &json!("rack 7"), "srv1").unwrap();
        assert_eq!((c.ip_address.as_deref(), c.mac_address.as_deref(), c.custom2.as_deref()), (Some("10.0.0.9"), Some("00-11-22-33-44-55"), Some("rack 7")));
        apply_connection_tag(&mut c, "FreeRdpConsole", &json!(true), "srv1").unwrap();
        assert!(!c.rdp.admin_console, "FreeRDP-taggar gäller bara FreeRDP-anslutningar");
        let mut f = ConnectionSettings { protocol: Protocol::FreeRdp, host: "f".into(), ..Default::default() };
        for (t, v) in [("FreeRdpConsole", json!(true)), ("FreeRdpPort", json!(3391)), ("FreeRdpColorDepth", json!(24)), ("FreeRdpGatewayServername", json!("gw"))] {
            apply_connection_tag(&mut f, t, &v, "f").unwrap();
        }
        assert_eq!((f.rdp.admin_console, f.port, f.rdp.color_depth, f.rdp.gateway.as_deref()), (true, Some(3391), Some(24), Some("gw")));
        apply_connection_tag(&mut c, "BaseProtocol", &json!("Ssh"), "srv1").unwrap();
        assert_eq!(c.protocol, Protocol::Ssh);
    }

    #[test]
    fn topmost_selection_skips_children_of_selected_folders() {
        let (s, conns, f) = env();
        assert_eq!(topmost(&s, &[conns[0], f, conns[1]]), vec![f]);
        assert_eq!(topmost(&s, &[conns[0], conns[2]]), vec![conns[0], conns[2]]);
    }

    /// Tre anslutningar får samma ändring i en ändringslogg; namnen ändras inte, `%Destination%`
    /// tar varje objekts gamla värde och ett objekt utan rättighet hoppas över.
    #[test]
    fn multi_edit_three_connections_atomically() {
        let (s, conns, _) = env();
        let fields: Fields = [("BaseDestination".to_string(), json!("%Destination%.corp")), ("RdpPort".into(), json!(3390)), ("BaseDescription".into(), json!("Drift"))].into();
        let all = |_| ItemPermissions::ALL;
        let (w, out) = multi_edit_snapshot(&s, &all, &conns, &fields).unwrap();
        assert_eq!((out.updated, out.skipped.len(), out.targets.len()), (3, 0, 3));
        for (i, id) in conns.iter().enumerate() {
            let c = w.connection_settings(*id).unwrap();
            assert_eq!((c.host.clone(), c.port), (format!("srv{}.corp", i + 1), Some(3390)));
            assert_eq!(w.item(*id).unwrap().description.as_deref(), Some("Drift"));
            assert_eq!(w.item(*id).unwrap().text, format!("srv{}", i + 1));
        }
        assert!(!w.changes.is_empty() && s.changes.is_empty(), "originalet är orört");
        // Utan _Edit_ på det andra objektet hoppas det över.
        let second = conns[1];
        let some = move |id| if id == second { ItemPermissions::default() } else { ItemPermissions::ALL };
        let (w, out) = multi_edit_snapshot(&s, &some, &conns, &fields).unwrap();
        assert_eq!((out.updated, out.skipped.clone()), (2, vec!["srv2".to_string()]));
        assert_eq!(w.connection_settings(second).unwrap().host, "srv2");
        // Inloggningsfält kräver rätten för inloggningskopplingen.
        let no_creds = |_| ItemPermissions { credentials: false, ..ItemPermissions::ALL };
        let f2: Fields = [("CredUsername".to_string(), json!("drift"))].into();
        assert!(multi_edit_snapshot(&s, &no_creds, &conns, &f2).unwrap_err().contains("Behörighet saknas"));
        // Ett ogiltigt värde avbryter allt.
        let bad: Fields = [("BaseDestination".to_string(), json!(""))].into();
        assert!(multi_edit_snapshot(&s, &all, &conns, &bad).unwrap_err().contains("Ange värd"));
        assert!(multi_edit_snapshot(&s, &all, &conns, &Fields::new()).is_err());
        let name: Fields = [("Text".to_string(), json!("x"))].into();
        assert!(multi_edit_snapshot(&s, &all, &conns, &name).unwrap_err().contains("kan inte redigeras"), "namnet är inte multi-redigerbart");
    }

    /// "Sätt användning", "Sätt användning för alla användare" och "Ta bort personliga värden" på
    /// flera anslutningar.
    #[test]
    fn multi_edit_usage_and_personal_values() {
        let (mut s, conns, f) = env();
        let me = Uuid::new_v4();
        let folder = ConnectionSettings { username: Some("mapp".into()), ..Default::default() };
        s.set_connection_settings(f, &folder).unwrap();
        for c in &conns {
            let mut p = s.connection_settings(*c).unwrap();
            p.username = Some("personlig".into());
            s.set_connection_block_for(*c, me, &p).unwrap();
        }
        s.take_changes();
        let all = |_| ItemPermissions::ALL;
        let usage = MultiUsage { set_usage: vec![(Section::Credentials, 1)], ..Default::default() };
        let (w, out) = multi_edit_snapshot_with(&s, &all, &conns, &Fields::new(), &usage, me).unwrap();
        assert_eq!(out.updated, 3);
        for c in &conns {
            assert_eq!(w.usage_row(*c, remotish_core::properties::blocks::CRED_ASSIGNMENT, me).map(|u| u.usage), Some(1));
            assert_eq!(w.effective_connection(*c, me).unwrap().settings.username.as_deref(), Some("mapp"), "ärvs från mappen");
        }
        // För alla användare: gemensam rad; "Ingen" (-1) tar bort den igen.
        let usage = MultiUsage { use_for_all: vec![(Section::Credentials, 2)], ..Default::default() };
        let (w, _) = multi_edit_snapshot_with(&s, &all, &conns, &Fields::new(), &usage, me).unwrap();
        assert!(conns.iter().all(|c| w.effective_connection(*c, me).unwrap().settings.username.as_deref() == Some("personlig")));
        let none = MultiUsage { use_for_all: vec![(Section::Credentials, -1)], ..Default::default() };
        let (w2, _) = multi_edit_snapshot_with(&w, &all, &conns, &Fields::new(), &none, me).unwrap();
        assert!(w2.usage.is_empty());
        // Utan SetUseForAll vägras "för alla".
        let no = |_| ItemPermissions { set_use_for_all: false, ..ItemPermissions::ALL };
        assert!(multi_edit_snapshot_with(&s, &no, &conns, &Fields::new(), &usage, me).unwrap_err().contains("SetUseForAll"));
        // "Remove Personal Properties" för alla delar tar bort det personliga blocket.
        let rm = MultiUsage { remove_personal: Section::VARIABLE.to_vec(), ..Default::default() };
        let (w, _) = multi_edit_snapshot_with(&s, &all, &conns, &Fields::new(), &rm, me).unwrap();
        assert!(conns.iter().all(|c| w.remotish_connection_block(*c, me).is_none()));
        assert!(w.changes.iter().any(|c| matches!(c, remotish_core::Change::DeleteProperty { user_id, .. } if *user_id == me)));
        // "Set Usage" som blocket inte tillåter (personligt för `ConnectionProperties`) hoppas över.
        let bad = MultiUsage { set_usage: vec![(Section::Connection, 2)], ..Default::default() };
        let (w, _) = multi_edit_snapshot_with(&s, &all, &conns, &Fields::new(), &bad, me).unwrap();
        assert!(w.usage.is_empty());
        // Utan _Edit_ och _EditPer_ hoppas objektet över.
        let none_rights = |_| ItemPermissions::default();
        assert!(multi_edit_snapshot_with(&s, &none_rights, &conns, &Fields::new(), &rm, me).is_err());
    }

    #[test]
    fn multi_edit_credentials_and_folders() {
        let mut s = Snapshot::with_rocket_roots();
        let a = s.add_credential(ids::ROOT_CREDENTIALS, "a", &CredentialSettings { username: "x".into(), ..Default::default() }).unwrap();
        let b = s.add_credential(ids::ROOT_CREDENTIALS, "b", &CredentialSettings { username: "y".into(), always_prompt: true, ..Default::default() }).unwrap();
        let all = |_| ItemPermissions::ALL;
        let f: Fields = [("CredDomain".to_string(), json!("CORP")), ("CredPromptPassword".into(), json!(false))].into();
        let (w, _) = multi_edit_snapshot(&s, &all, &[a, b], &f).unwrap();
        for id in [a, b] {
            let c = w.credential_settings(id).unwrap();
            assert_eq!((c.domain.as_deref(), c.always_prompt), (Some("CORP"), false));
        }
        assert_eq!(w.credential_settings(b).unwrap().username, "y");
        let f1 = s.add_folder(ids::ROOT_CONNECTIONS, "A").unwrap();
        let f2 = s.add_folder(ids::ROOT_CONNECTIONS, "B").unwrap();
        let d: Fields = [("BaseDescription".to_string(), json!("Kund"))].into();
        let (w, _) = multi_edit_snapshot(&s, &all, &[f1, f2], &d).unwrap();
        assert!([f1, f2].iter().all(|f| w.item(*f).unwrap().description.as_deref() == Some("Kund")));
        let bad: Fields = [("BaseDestination".to_string(), json!("x"))].into();
        assert!(multi_edit_snapshot(&s, &all, &[f1, f2], &bad).is_err());
    }
}
