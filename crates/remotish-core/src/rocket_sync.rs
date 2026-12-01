//! Rockets synkroller på mappar (Active Directory, CSV, VMware och Hyper-V) och deras inställningsblock,
//! i Rocket-formatet (fältnamn och standardvärden kontrollerade mot Rockets egen klient):
//!
//! * **Rollerna** (`NodeRoleIds`): `Sync_ActiveDirectory`, `Sync_Csv` (`PlugInSync.GetPlugInNodeRoles`),
//!   `Virtualization_VMware`, `Virtualization_HyperV`. "Sync now" (`PlugInBase.ButtonItemSyncNow_Click`)
//!   anropar `PlugInAccessor.SyncSilent(mapp, "AD"/"CSV"/"VM"/"HV")`.
//! * **Blocken** (`NodeRolePropertyIds`, delad rad på mappen, `AllowedUsageType` 0): AD
//!   `Sync_Folder_ActiveDirectory` (`ActiveDirectoryProperties`), CSV `Sync_Folder_Csv` (`CsvProperties`),
//!   VMware `VMware_Folder_Sync` (`EsxSyncProperties`) och `VMware_Folder_Access` (`EsxAccessProperties`),
//!   Hyper-V `HyperV_Folder_Sync` (`HyperVSyncProperties`). Kodade som Rockets övriga block:
//!   base64(UTF-8(JSON)) med Newtonsoft (`SerializerFunctions.GetXmlStringForObject`; uppräkningar som
//!   heltal, `Delimiter` som en teckensträng, `LastSync` som `"0001-01-01T00:00:00"`).
//! * **`PlugInSync.SyncSilent(typ, mapp, parametrar, undantag)`**: `BaseItemGet(mapp)` (saknas: -71),
//!   `PropertiesItemGet` + `PropertiesHelper.GetPropertyObjectFromList` för blocket (saknas: -71), sedan
//!   `SyncHelper.SyncAD`/`SyncCsv`; lyckas synken skrivs blocket tillbaka med `LastSync = DateTime.UtcNow`
//!   (`PropertiesSet`), annars -100. Med `Guid.Empty` synkas alla mappar som har blocket
//!   (`PropertiesGetAllByType`).
//! * **`SyncDeleteOptions`**: Delete 0, ShowIcon 1 (bilden `DeletedServer`/`DeletedFolder`), Nothing 2.
//!
//! En mapp är en Rocket-synkmapp när den har rollen (`ItemRoles`, se [`crate::roles`]), som i Rockets
//! meny (`ButtonItemSyncNow_Click`); [`folder_sync`] ger samma ordning som Rockets meny (AD, CSV,
//! VMware, Hyper-V). En ny synkmapp skapas som Rockets egenskapsdialog gör det ([`create_sync_folder`]):
//! mappen, rollens rad och rollens block med Rockets standardvärden (konstruktorerna, se [`template`])
//! och det användaren fyllt i.

use crate::{Protocol, Snapshot};
use chrono::{DateTime, Utc};
use serde::Serialize;
use serde_json::{Map, Value};
use uuid::{Uuid, uuid};

/// Rockets `NodeRoleIds` för synkrollerna.
pub mod roles {
    use uuid::{Uuid, uuid};
    pub const SYNC_ACTIVE_DIRECTORY: Uuid = uuid!("44D6D3EB-F22E-48CD-B5AD-B20A9F09EE83");
    pub const SYNC_CSV: Uuid = uuid!("672A00BA-4FEB-4EBD-BEB5-DE1BAEB339CD");
    pub const VIRTUALIZATION_VMWARE: Uuid = uuid!("821D20FE-FAD3-466B-AF21-1E52EEE67238");
    pub const VIRTUALIZATION_HYPERV: Uuid = uuid!("4971E26E-0508-425E-B1CB-DE593C53E046");
}

/// Rockets `NodeRolePropertyIds` för synkmapparnas block.
pub mod blocks {
    use uuid::{Uuid, uuid};
    pub const SYNC_FOLDER_ACTIVE_DIRECTORY: Uuid = uuid!("DBA2D051-05DB-4CBC-826A-D4370562D3DF");
    pub const SYNC_FOLDER_CSV: Uuid = uuid!("FF0A76E6-8E37-45DD-B407-35FC622E477D");
    pub const VMWARE_FOLDER_SYNC: Uuid = uuid!("1D40B289-C6AE-4C7E-A10B-BFD1A975538D");
    pub const VMWARE_FOLDER_ACCESS: Uuid = uuid!("7731B161-5B88-4C01-ABDE-9E6339FC3B33");
    pub const HYPERV_FOLDER_SYNC: Uuid = uuid!("37AF349F-BD29-48FD-A042-748DA81FD9B6");
}

/// Rockets `ImageIds` som synken sätter (`ConnectionSyncHelper`) och objektstatusens bilder.
pub mod images {
    use uuid::{Uuid, uuid};
    pub const DELETED_SERVER: Uuid = uuid!("F156388C-4DDE-4BFB-AF43-2A80B4D85FE0");
    pub const DELETED_FOLDER: Uuid = uuid!("1FD37717-2A18-4539-8237-B7B6D9EA65CE");
    pub const FOLDER: Uuid = uuid!("D00A394F-D3E9-4349-8277-EA68DE7C57AB");
    /// `ImageIds.Connection`: standardanslutningens bild när miljön inte har en egen rad för den.
    pub const CONNECTION: Uuid = uuid!("A118CF0D-C47D-47DB-B03B-F50BEF1F6C0A");
    /// `GlobalIds.ID_DEFAULT_CONNECTION`: standardanslutningen (`SqlDataAccessor.ReadPropsForGlobalItem`).
    pub const DEFAULT_CONNECTION_ITEM: Uuid = uuid!("00000000-0000-0000-0000-000000000001");
    pub const CONNECTION_CONNECTED: Uuid = uuid!("D2540E21-F9FF-4A80-8611-998D26FDEE45");
    pub const CONNECTION_FORBIDDEN: Uuid = uuid!("E0AA1087-134E-4C5F-8EB5-0BD9E9AFDA75");
    pub const CONNECTION_CHECKED_OUT: Uuid = uuid!("42311FF0-381D-44EC-A7F6-0222BDF15F49");
    pub const CONNECTION_OTHER_USER: Uuid = uuid!("EB895675-86A7-48FC-ADB6-9EBB9C402D69");
}

/// Rockets `SyncOptions.SyncDeleteOptions`: vad som händer med objekt som inte längre finns i källan.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub enum DeleteOption {
    /// Tas bort (`BaseItemRemove`, mappar med innehåll).
    #[default]
    Delete,
    /// Får bilden `DeletedServer`/`DeletedFolder` (`BaseItemSet`).
    ShowIcon,
    /// Lämnas orörda.
    Nothing,
}

impl DeleteOption {
    pub fn from_code(c: i64) -> Self {
        match c {
            1 => DeleteOption::ShowIcon,
            2 => DeleteOption::Nothing,
            _ => DeleteOption::Delete,
        }
    }

    pub fn code(self) -> i64 {
        match self {
            DeleteOption::Delete => 0,
            DeleteOption::ShowIcon => 1,
            DeleteOption::Nothing => 2,
        }
    }
}

/// Rockets `CsvProperties` (konstruktorn: tom källa, `Delimiter` = `;`, `LastSync` = `DateTime.MinValue`).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CsvSyncSettings {
    pub source_file: String,
    pub delete_option: DeleteOption,
    pub delimiter: char,
    pub import_only: bool,
    pub message_import: bool,
    /// `LastSync` som Rocket skrev den (tom = `DateTime.MinValue`).
    pub last_sync: String,
}

impl Default for CsvSyncSettings {
    fn default() -> Self {
        Self { source_file: String::new(), delete_option: DeleteOption::Delete, delimiter: ';', import_only: false, message_import: false, last_sync: String::new() }
    }
}

/// Rockets `ActiveDirectoryProperties` (konstruktorn: `IncludeStructure`, `SyncDeactivatedObjects` och
/// `SingleOU` satta, protokoll RDP). `CredPwd` är `[NonSerialized]` och finns aldrig i blocket.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AdSyncSettings {
    /// `ADSyncType`: OU 0, Group 1, Query 2.
    pub sync_type: i64,
    /// En eller flera OU:er (DN, flera skilda med `||`).
    pub ou: String,
    pub exclude_ou: String,
    /// Inloggningsuppgiften (`Guid.Empty` = den inloggades Windows-identitet).
    pub credentials_id: Option<Uuid>,
    pub delete_option: DeleteOption,
    pub include_structure: bool,
    pub import_only: bool,
    pub sync_deactivated_objects: bool,
    pub flat_sync: bool,
    pub no_description: bool,
    pub no_destination: bool,
    pub single_ou: bool,
    /// `SyncOSType`: All 0, Servers 1, Clients 2.
    pub sync_only_os_type: i64,
    pub ignore_destination: bool,
    pub protocol: Protocol,
    pub use_ssl: bool,
    pub last_sync: String,
    /// `SyncNameMapping`: NameName 0, NameFQDN 1, FQDNFQDN 2, NameDescName 3, NameDescFQDN 4.
    pub name_mapping: i64,
    /// Med flera OU:er: varje OU blir en mapp (`CreateADSourceStructureList_MultipleOU`).
    pub create_root_node: bool,
    /// Extra LDAP-attribut som blir anslutningens Custom1–3 (`GetComputerSearchFieldsList`).
    pub custom: [String; 3],
}

impl Default for AdSyncSettings {
    fn default() -> Self {
        Self {
            sync_type: 0,
            ou: String::new(),
            exclude_ou: String::new(),
            credentials_id: None,
            delete_option: DeleteOption::Delete,
            include_structure: true,
            import_only: false,
            sync_deactivated_objects: true,
            flat_sync: false,
            no_description: false,
            no_destination: false,
            single_ou: true,
            sync_only_os_type: 0,
            ignore_destination: false,
            protocol: Protocol::Rdp,
            use_ssl: false,
            last_sync: String::new(),
            name_mapping: 0,
            create_root_node: false,
            custom: Default::default(),
        }
    }
}

/// Rockets `EsxSyncProperties` + `EsxAccessProperties` (bara det Remotish visar).
#[derive(Debug, Clone, PartialEq, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VmwareSyncSettings {
    /// `EsxHost` (vCenter/ESXi).
    pub host: String,
    pub cred_id: Option<Uuid>,
    /// `SyncType`: HostAndClusters 0, VMsAndTemplates 1.
    pub sync_type: i64,
    pub delete_option: DeleteOption,
    pub flat_sync: bool,
    pub last_sync: String,
}

/// Rockets `HyperVSyncProperties`.
#[derive(Debug, Clone, PartialEq, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HyperVSyncSettings {
    /// `HyperVHost`.
    pub host: String,
    pub cred_id: Option<Uuid>,
    pub delete_option: DeleteOption,
    pub ignore_destination: bool,
    pub flat_sync: bool,
    pub last_sync: String,
}

/// En mapps Rocket-synk.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum RocketSync {
    Ad(AdSyncSettings),
    Csv(CsvSyncSettings),
    #[serde(rename = "vmware")]
    VMware(VmwareSyncSettings),
    #[serde(rename = "hyperV")]
    HyperV(HyperVSyncSettings),
}

impl RocketSync {
    /// Typen som Rocket skickar till `SyncSilent`.
    pub fn code(&self) -> &'static str {
        match self {
            RocketSync::Ad(_) => "AD",
            RocketSync::Csv(_) => "CSV",
            RocketSync::VMware(_) => "VM",
            RocketSync::HyperV(_) => "HV",
        }
    }

    /// Blocket som bär inställningarna.
    pub fn block(&self) -> Uuid {
        match self {
            RocketSync::Ad(_) => blocks::SYNC_FOLDER_ACTIVE_DIRECTORY,
            RocketSync::Csv(_) => blocks::SYNC_FOLDER_CSV,
            RocketSync::VMware(_) => blocks::VMWARE_FOLDER_SYNC,
            RocketSync::HyperV(_) => blocks::HYPERV_FOLDER_SYNC,
        }
    }

    /// Rollen i Rocket (`NodeRoleIds`).
    pub fn role(&self) -> Uuid {
        match self {
            RocketSync::Ad(_) => roles::SYNC_ACTIVE_DIRECTORY,
            RocketSync::Csv(_) => roles::SYNC_CSV,
            RocketSync::VMware(_) => roles::VIRTUALIZATION_VMWARE,
            RocketSync::HyperV(_) => roles::VIRTUALIZATION_HYPERV,
        }
    }

    pub fn last_sync(&self) -> &str {
        match self {
            RocketSync::Ad(s) => &s.last_sync,
            RocketSync::Csv(s) => &s.last_sync,
            RocketSync::VMware(s) => &s.last_sync,
            RocketSync::HyperV(s) => &s.last_sync,
        }
    }
}

fn int(m: &Map<String, Value>, key: &str) -> Option<i64> {
    match m.get(key)? {
        Value::Number(n) => n.as_i64(),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

fn text(m: &Map<String, Value>, key: &str) -> String {
    match m.get(key) {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

fn flag(m: &Map<String, Value>, key: &str, default: bool) -> bool {
    crate::rocket_native::flag(m, key).unwrap_or(default)
}

/// `LastSync` utan Rockets `DateTime.MinValue`.
fn last_sync(m: &Map<String, Value>) -> String {
    let t = text(m, "LastSync");
    if t.starts_with("0001-01-01") { String::new() } else { t }
}

/// Uppräkningar skrivs som heltal av Newtonsoft; äldre XML har namnen.
fn delete_option(m: &Map<String, Value>) -> DeleteOption {
    match m.get("DeleteOption") {
        Some(Value::String(s)) if s.trim() == "ShowIcon" => DeleteOption::ShowIcon,
        Some(Value::String(s)) if s.trim() == "Nothing" => DeleteOption::Nothing,
        _ => DeleteOption::from_code(int(m, "DeleteOption").unwrap_or(0)),
    }
}

pub fn decode_csv(data: &str) -> Option<CsvSyncSettings> {
    let m = crate::rocket_native::decode(data)?;
    Some(CsvSyncSettings {
        source_file: text(&m, "SourceFile"),
        delete_option: delete_option(&m),
        delimiter: text(&m, "Delimiter").chars().next().unwrap_or(';'),
        import_only: flag(&m, "ImportOnly", false),
        message_import: flag(&m, "MessageImport", false),
        last_sync: last_sync(&m),
    })
}

pub fn decode_ad(data: &str) -> Option<AdSyncSettings> {
    let m = crate::rocket_native::decode(data)?;
    let d = AdSyncSettings::default();
    Some(AdSyncSettings {
        sync_type: int(&m, "SyncType").unwrap_or(0),
        ou: text(&m, "OU"),
        exclude_ou: text(&m, "ExcludeOU"),
        credentials_id: crate::rocket_native::id(&m, "CredentialsId"),
        delete_option: delete_option(&m),
        include_structure: flag(&m, "IncludeStructure", d.include_structure),
        import_only: flag(&m, "ImportOnly", false),
        sync_deactivated_objects: flag(&m, "SyncDeactivatedObjects", d.sync_deactivated_objects),
        flat_sync: flag(&m, "FlatSync", false),
        no_description: flag(&m, "NoDescription", false),
        no_destination: flag(&m, "NoDestination", false),
        single_ou: flag(&m, "SingleOU", d.single_ou),
        sync_only_os_type: int(&m, "SyncOnlyOSType").unwrap_or(0),
        ignore_destination: flag(&m, "IgnoreDestination", false),
        protocol: crate::rocket_native::text(&m, "Protocol").and_then(|p| crate::rocket_native::parse_protocol(&p)).unwrap_or(Protocol::Rdp),
        use_ssl: flag(&m, "UseSsl", false),
        last_sync: last_sync(&m),
        name_mapping: match m.get("NameMapping") {
            Some(Value::String(n)) if n.trim().parse::<i64>().is_err() => NAME_MAPPINGS.iter().position(|x| *x == n.trim()).unwrap_or(0) as i64,
            _ => int(&m, "NameMapping").unwrap_or(0),
        },
        create_root_node: flag(&m, "CreateRootNode", false),
        custom: [text(&m, "Custom1"), text(&m, "Custom2"), text(&m, "Custom3")],
    })
}

/// Rockets `SyncNameMapping` i värdeordning.
pub const NAME_MAPPINGS: [&str; 5] = ["NameName", "NameFQDN", "FQDNFQDN", "NameDescName", "NameDescFQDN"];

pub fn decode_vmware(data: &str, access: Option<&str>) -> Option<VmwareSyncSettings> {
    let m = crate::rocket_native::decode(data)?;
    // `EsxAccessProperties.UseSyncCreds` (standard sant): annars `CredId` ur åtkomstblocket.
    let access = access.and_then(crate::rocket_native::decode);
    let cred = match &access {
        Some(a) if !flag(a, "UseSyncCreds", true) => crate::rocket_native::id(a, "CredId"),
        _ => crate::rocket_native::id(&m, "CredId"),
    };
    Some(VmwareSyncSettings {
        host: text(&m, "EsxHost"),
        cred_id: cred,
        sync_type: int(&m, "SyncType").unwrap_or(0),
        delete_option: delete_option(&m),
        flat_sync: flag(&m, "FlatSync", false),
        last_sync: last_sync(&m),
    })
}

pub fn decode_hyperv(data: &str) -> Option<HyperVSyncSettings> {
    let m = crate::rocket_native::decode(data)?;
    Some(HyperVSyncSettings {
        host: text(&m, "HyperVHost"),
        cred_id: crate::rocket_native::id(&m, "CredId"),
        delete_option: delete_option(&m),
        ignore_destination: flag(&m, "IgnoreDestination", false),
        flat_sync: flag(&m, "FlatSync", false),
        last_sync: last_sync(&m),
    })
}

/// Mappens delade block med `role`.
pub fn folder_block(snapshot: &Snapshot, folder: Uuid, role: Uuid) -> Option<&str> {
    snapshot.properties.iter().find(|p| p.item_id == folder && p.user_id.is_nil() && p.role_property_id == role).map(|p| p.data.as_str())
}

/// Mappens Rocket-synk: den första synkrollen mappen har (AD, CSV, VMware, Hyper-V i Rockets ordning,
/// `ButtonItemSyncNow_Click`) med rollens block. Saknas blocket blir inställningarna Rockets
/// standardvärden (egenskapsdialogen visar dem så; `SyncSilent` svarar -71, se [`has_block`]).
pub fn folder_sync(snapshot: &Snapshot, folder: Uuid) -> Option<RocketSync> {
    let role = crate::roles::SYNC_ROLES.iter().find(|r| snapshot.has_role(folder, r.id))?;
    let block = |id: Uuid| folder_block(snapshot, folder, id);
    Some(match role.id {
        roles::SYNC_ACTIVE_DIRECTORY => RocketSync::Ad(block(blocks::SYNC_FOLDER_ACTIVE_DIRECTORY).and_then(decode_ad).unwrap_or_default()),
        roles::SYNC_CSV => RocketSync::Csv(block(blocks::SYNC_FOLDER_CSV).and_then(decode_csv).unwrap_or_default()),
        roles::VIRTUALIZATION_VMWARE => RocketSync::VMware(block(blocks::VMWARE_FOLDER_SYNC).and_then(|d| decode_vmware(d, block(blocks::VMWARE_FOLDER_ACCESS))).unwrap_or_default()),
        _ => RocketSync::HyperV(block(blocks::HYPERV_FOLDER_SYNC).and_then(decode_hyperv).unwrap_or_default()),
    })
}

/// Har mappen synkens block? (`SyncSilent` svarar annars -71.)
pub fn has_block(snapshot: &Snapshot, folder: Uuid, sync: &RocketSync) -> bool {
    folder_block(snapshot, folder, sync.block()).is_some()
}

/// Rockets standardobjekt för blocket som Rocket serialiserar dem (konstruktorerna i `PlugInSync`,
/// `PlugInVMware` och `PlugInHyperV`, kontrollerat med Rockets `SerializerFunctions`).
pub fn template(block: Uuid) -> Map<String, Value> {
    let json = match block {
        blocks::SYNC_FOLDER_CSV => r#"{"SourceFile":"","DeleteOption":0,"CompareField":0,"Delimiter":";","ImportOnly":false,"MessageImport":false,"LastSync":"0001-01-01T00:00:00"}"#,
        blocks::SYNC_FOLDER_ACTIVE_DIRECTORY => {
            r#"{"SyncType":0,"OU":"","ExcludeOU":"","CredentialsId":"00000000-0000-0000-0000-000000000000","DeleteOption":0,"CompareField":0,"NameMapping":0,"IncludeStructure":true,"ImportOnly":false,"SyncDeactivatedObjects":true,"FlatSync":false,"NoDescription":false,"NoDestination":false,"CreateRootNode":false,"SingleOU":true,"SyncOnlyOSType":0,"IgnoreDestination":false,"Protocol":0,"UseSsl":false,"LastSync":"0001-01-01T00:00:00","Custom1":"","Custom2":"","Custom3":""}"#
        }
        blocks::VMWARE_FOLDER_SYNC => {
            r#"{"EsxHost":"","CredId":"00000000-0000-0000-0000-000000000000","SyncType":0,"CompareField":0,"DeleteOption":0,"Mapping":0,"LastSync":"0001-01-01T00:00:00","ProtocolMapping":1,"FlatSync":false,"IgnoreDestinationStructure":false,"ConnectUsingHtml":false,"Custom1":"","Custom2":"","Custom3":""}"#
        }
        blocks::VMWARE_FOLDER_ACCESS => r#"{"UseSyncCreds":true,"CredId":"00000000-0000-0000-0000-000000000000"}"#,
        blocks::HYPERV_FOLDER_SYNC => r#"{"HyperVHost":"","CredId":"00000000-0000-0000-0000-000000000000","CompareField":0,"DeleteOption":0,"IgnoreDestination":false,"FlatSync":false,"LastSync":"0001-01-01T00:00:00"}"#,
        _ => "{}",
    };
    serde_json::from_str(json).unwrap_or_default()
}

fn base(existing: Option<&str>, block: Uuid) -> Map<String, Value> {
    existing.and_then(decode_json).unwrap_or_else(|| template(block))
}

/// Blocken för synken i Rockets format: synkens block och, för VMware, åtkomstblocket.
pub fn encode(existing: impl Fn(Uuid) -> Option<String>, sync: &RocketSync) -> Vec<(Uuid, String)> {
    match sync {
        RocketSync::Csv(s) => vec![(blocks::SYNC_FOLDER_CSV, encode_csv(existing(blocks::SYNC_FOLDER_CSV).as_deref(), s))],
        RocketSync::Ad(s) => vec![(blocks::SYNC_FOLDER_ACTIVE_DIRECTORY, encode_ad(existing(blocks::SYNC_FOLDER_ACTIVE_DIRECTORY).as_deref(), s))],
        RocketSync::VMware(s) => {
            let access = existing(blocks::VMWARE_FOLDER_ACCESS).unwrap_or_else(|| crate::rocket_native::encode(&template(blocks::VMWARE_FOLDER_ACCESS)));
            vec![(blocks::VMWARE_FOLDER_SYNC, encode_vmware(existing(blocks::VMWARE_FOLDER_SYNC).as_deref(), s)), (blocks::VMWARE_FOLDER_ACCESS, access)]
        }
        RocketSync::HyperV(s) => vec![(blocks::HYPERV_FOLDER_SYNC, encode_hyperv(existing(blocks::HYPERV_FOLDER_SYNC).as_deref(), s))],
    }
}

/// Ger mappen synkrollen med blocken, som Rockets egenskapsdialog när rollen läggs till (eller
/// inställningarna ändras) och dialogen sparas (`BaseItemRolesAdd` + `PropertiesSet`).
pub fn set_sync(snapshot: &mut Snapshot, folder: Uuid, sync: &RocketSync) -> crate::Result<()> {
    snapshot.add_role(folder, sync.role())?;
    let rows = encode(|b| folder_block(snapshot, folder, b).map(str::to_string), sync);
    for (block, data) in rows {
        if folder_block(snapshot, folder, block) != Some(data.as_str()) {
            snapshot.record(crate::Change::UpsertProperty(crate::PropertyBlock { item_id: folder, user_id: Uuid::nil(), role_property_id: block, data }));
        }
    }
    Ok(())
}

/// En ny anslutningsmapp med synkrollen (Rockets "New folder" med rollen i egenskapsdialogen:
/// `BaseItemSet`, `BaseItemRolesAdd`, `PropertiesSet` för rollens block).
pub fn create_sync_folder(snapshot: &mut Snapshot, parent: Uuid, name: &str, sync: &RocketSync) -> crate::Result<Uuid> {
    let id = snapshot.add_folder(parent, name)?;
    set_sync(snapshot, id, sync)?;
    Ok(id)
}

/// Rockets `DateTime.UtcNow` som Newtonsoft skriver den (`2026-11-24T08:15:30.1234567Z`).
pub fn newtonsoft_utc(t: DateTime<Utc>) -> String {
    use chrono::Timelike as _;
    let s = format!("{}.{:07}", t.format("%Y-%m-%dT%H:%M:%S"), t.nanosecond() / 100);
    // Newtonsoft skriver bara de decimaler som behövs.
    let s = s.trim_end_matches('0').trim_end_matches('.').to_string();
    format!("{s}Z")
}

/// Blocket med nytt `LastSync` (Rockets `SyncAD`/`SyncCsv` efter en lyckad synk). Övriga fält, även
/// sådana Remotish inte känner till, lämnas som de är. Äldre XML-block skrivs inte om (`None`).
pub fn with_last_sync(data: &str, now: DateTime<Utc>) -> Option<String> {
    let mut m = decode_json(data)?;
    m.insert("LastSync".into(), Value::String(newtonsoft_utc(now)));
    Some(crate::rocket_native::encode(&m))
}

fn decode_json(data: &str) -> Option<Map<String, Value>> {
    let m = crate::rocket_native::decode(data)?;
    // `decode` tolkar även XML; skriv bara om JSON (Rockets nuvarande format).
    let raw = crate::secret::b64_decode(data.trim()).ok().and_then(|b| String::from_utf8(b).ok()).unwrap_or_else(|| data.to_string());
    raw.trim_start_matches('\u{feff}').trim_start().starts_with('{').then_some(m)
}

/// Skriver CSV-synkens inställningar i Rockets format (fält Remotish inte känner till behålls).
pub fn encode_csv(existing: Option<&str>, s: &CsvSyncSettings) -> String {
    let mut m = base(existing, blocks::SYNC_FOLDER_CSV);
    m.insert("SourceFile".into(), Value::String(s.source_file.clone()));
    m.insert("DeleteOption".into(), Value::from(s.delete_option.code()));
    m.entry("CompareField").or_insert(Value::from(0));
    m.insert("Delimiter".into(), Value::String(s.delimiter.to_string()));
    m.insert("ImportOnly".into(), Value::Bool(s.import_only));
    m.insert("MessageImport".into(), Value::Bool(s.message_import));
    m.insert("LastSync".into(), Value::String(if s.last_sync.is_empty() { "0001-01-01T00:00:00".into() } else { s.last_sync.clone() }));
    crate::rocket_native::encode(&m)
}

/// Skriver AD-synkens inställningar i Rockets format (fält Remotish inte känner till behålls).
pub fn encode_ad(existing: Option<&str>, s: &AdSyncSettings) -> String {
    let mut m = base(existing, blocks::SYNC_FOLDER_ACTIVE_DIRECTORY);
    let nil = Uuid::nil();
    m.insert("SyncType".into(), Value::from(s.sync_type));
    m.insert("OU".into(), Value::String(s.ou.clone()));
    m.insert("ExcludeOU".into(), Value::String(s.exclude_ou.clone()));
    m.insert("CredentialsId".into(), Value::String(s.credentials_id.unwrap_or(nil).to_string()));
    m.insert("DeleteOption".into(), Value::from(s.delete_option.code()));
    m.entry("CompareField").or_insert(Value::from(0));
    m.insert("NameMapping".into(), Value::from(s.name_mapping));
    m.insert("IncludeStructure".into(), Value::Bool(s.include_structure));
    m.insert("ImportOnly".into(), Value::Bool(s.import_only));
    m.insert("SyncDeactivatedObjects".into(), Value::Bool(s.sync_deactivated_objects));
    m.insert("FlatSync".into(), Value::Bool(s.flat_sync));
    m.insert("NoDescription".into(), Value::Bool(s.no_description));
    m.insert("NoDestination".into(), Value::Bool(s.no_destination));
    m.insert("CreateRootNode".into(), Value::Bool(s.create_root_node));
    m.insert("SingleOU".into(), Value::Bool(s.single_ou));
    m.insert("SyncOnlyOSType".into(), Value::from(s.sync_only_os_type));
    m.insert("IgnoreDestination".into(), Value::Bool(s.ignore_destination));
    m.insert("Protocol".into(), Value::from(s.protocol.rocket_code().unwrap_or(0)));
    m.insert("UseSsl".into(), Value::Bool(s.use_ssl));
    m.insert("LastSync".into(), Value::String(if s.last_sync.is_empty() { "0001-01-01T00:00:00".into() } else { s.last_sync.clone() }));
    for (k, v) in ["Custom1", "Custom2", "Custom3"].iter().zip(&s.custom) {
        m.insert((*k).into(), Value::String(v.clone()));
    }
    crate::rocket_native::encode(&m)
}

fn last_sync_value(v: &str) -> Value {
    Value::String(if v.is_empty() { "0001-01-01T00:00:00".into() } else { v.to_string() })
}

/// Skriver VMware-synkens inställningar (`EsxSyncProperties`) i Rockets format.
pub fn encode_vmware(existing: Option<&str>, s: &VmwareSyncSettings) -> String {
    let mut m = base(existing, blocks::VMWARE_FOLDER_SYNC);
    m.insert("EsxHost".into(), Value::String(s.host.clone()));
    m.insert("CredId".into(), Value::String(s.cred_id.unwrap_or_default().to_string()));
    m.insert("SyncType".into(), Value::from(s.sync_type));
    m.insert("DeleteOption".into(), Value::from(s.delete_option.code()));
    m.insert("FlatSync".into(), Value::Bool(s.flat_sync));
    m.insert("LastSync".into(), last_sync_value(&s.last_sync));
    crate::rocket_native::encode(&m)
}

/// Skriver Hyper-V-synkens inställningar (`HyperVSyncProperties`) i Rockets format.
pub fn encode_hyperv(existing: Option<&str>, s: &HyperVSyncSettings) -> String {
    let mut m = base(existing, blocks::HYPERV_FOLDER_SYNC);
    m.insert("HyperVHost".into(), Value::String(s.host.clone()));
    m.insert("CredId".into(), Value::String(s.cred_id.unwrap_or_default().to_string()));
    m.insert("DeleteOption".into(), Value::from(s.delete_option.code()));
    m.insert("IgnoreDestination".into(), Value::Bool(s.ignore_destination));
    m.insert("FlatSync".into(), Value::Bool(s.flat_sync));
    m.insert("LastSync".into(), last_sync_value(&s.last_sync));
    crate::rocket_native::encode(&m)
}

/// Domänen som Rocket ansluter till för en OU (`SyncHelper.GetDirProviderForOU`): DN delas på `,`,
/// delar som börjar med `DC=` (skiftlägeskänsligt, utan trimning) blir domännamnet; med `UseSsl` läggs
/// `:636` till.
pub fn ad_domain(ou: &str, use_ssl: bool) -> String {
    let mut domain: String = ou.split(',').filter(|p| p.starts_with("DC=")).map(|d| format!("{}.", d.replace("DC=", ""))).collect();
    if domain.ends_with('.') {
        domain.pop();
    }
    if use_ssl {
        domain.push_str(":636");
    }
    domain
}

/// OU:erna i blocket (`CreateADSourceStructureList_MultipleOU` delar på `||`; med `SingleOU` en).
pub fn ad_ous(s: &AdSyncSettings) -> Vec<String> {
    if s.single_ou {
        return vec![s.ou.trim().to_string()].into_iter().filter(|o| !o.is_empty()).collect();
    }
    s.ou.split("||").map(|o| o.trim().to_string()).filter(|o| !o.is_empty()).collect()
}

/// LDAP-adressen för Rockets AD-synk: `ldap://<domän>` eller `ldaps://<domän>:636` (Rocket använder
/// .NET:s katalogtjänster mot domänen ur OU:n).
pub fn ad_url(s: &AdSyncSettings) -> Option<String> {
    let first = ad_ous(s).into_iter().next()?;
    let domain = ad_domain(&first, false);
    if domain.is_empty() {
        return None;
    }
    Some(if s.use_ssl { format!("ldaps://{domain}:636") } else { format!("ldap://{domain}") })
}

/// Rockets `ConnectionSyncHelper`: bilden för ett objekt som inte längre finns i källan (ShowIcon).
pub fn deleted_image(folder: bool) -> Uuid {
    if folder { images::DELETED_FOLDER } else { images::DELETED_SERVER }
}

/// Rockets "inte längre borttaget"-bilder (`DeletedFolder` → `Folder`, `DeletedServer` → standard).
pub fn is_deleted_image(id: Option<Uuid>) -> bool {
    matches!(id, Some(i) if i == images::DELETED_SERVER || i == images::DELETED_FOLDER)
}

/// Rockets `NodeRolePropertyIds.EnvironmentSettings_Network` (`NetworkSettings`: `WOLMethod`, `WOLPort`).
pub const NETWORK_SETTINGS: Uuid = uuid!("A36D80ED-11D5-4FBD-B75A-AE966B1F5EBD");

/// Rockets `NetworkSettings` ur miljöns block: `(WOLMethod, WOLPort)` (konstruktorn: 0 och 7).
pub fn network_settings(data: Option<&str>) -> Option<(i64, i64)> {
    let m = crate::rocket_native::decode(data?)?;
    Some((int(&m, "WOLMethod").unwrap_or(0), int(&m, "WOLPort").unwrap_or(7)))
}

/// Skriver `NetworkSettings` i Rockets format (övriga fält behålls).
pub fn encode_network_settings(existing: Option<&str>, method: i64, port: i64) -> String {
    let mut m = existing.and_then(decode_json).unwrap_or_default();
    m.insert("WOLMethod".into(), Value::from(method));
    m.insert("WOLPort".into(), Value::from(port));
    crate::rocket_native::encode(&m)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::PropertyBlock;

    fn b64(s: &str) -> String {
        crate::secret::b64_encode(s.as_bytes())
    }

    /// Blocken som Rockets `SerializerFunctions.GetXmlStringForObject` skriver dem (kontrollerat med
    /// Rockets klient: `CsvProperties` i standardläge).
    #[test]
    fn decodes_rockets_blocks() {
        let csv = b64(r#"{"SourceFile":"","DeleteOption":0,"CompareField":0,"Delimiter":";","ImportOnly":false,"MessageImport":false,"LastSync":"0001-01-01T00:00:00"}"#);
        assert_eq!(decode_csv(&csv), Some(CsvSyncSettings::default()));
        let csv = b64(r#"{"SourceFile":"C:\\x.csv","DeleteOption":1,"Delimiter":",","LastSync":"2026-11-24T08:00:00Z"}"#);
        let c = decode_csv(&csv).unwrap();
        assert_eq!((c.source_file.as_str(), c.delete_option, c.delimiter, c.last_sync.as_str()), ("C:\\x.csv", DeleteOption::ShowIcon, ',', "2026-11-24T08:00:00Z"));
        let ad = b64(r#"{"SyncType":0,"OU":"OU=Servers,DC=corp,DC=local","CredentialsId":"00000000-0000-0000-0000-000000000000","Protocol":3,"UseSsl":true,"SingleOU":false}"#);
        let a = decode_ad(&ad).unwrap();
        assert_eq!((a.protocol, a.credentials_id, a.use_ssl, a.single_ou, a.include_structure), (Protocol::Ssh, None, true, false, true));
        assert_eq!(ad_url(&a).as_deref(), Some("ldaps://corp.local:636"));
        assert_eq!(ad_domain("OU=Servers,DC=corp,DC=local", true), "corp.local:636");
        let hv = b64(r#"{"HyperVHost":"hv01","CredId":"7e570000-0000-0000-0000-000000000001","DeleteOption":2}"#);
        let h = decode_hyperv(&hv).unwrap();
        assert_eq!((h.host.as_str(), h.delete_option, h.cred_id.is_some()), ("hv01", DeleteOption::Nothing, true));
        let vm = b64(r#"{"EsxHost":"vc01","CredId":"7e570000-0000-0000-0000-000000000001","SyncType":1}"#);
        let access = b64(r#"{"UseSyncCreds":false,"CredId":"7e570000-0000-0000-0000-000000000002"}"#);
        let v = decode_vmware(&vm, Some(&access)).unwrap();
        assert_eq!((v.host.as_str(), v.sync_type, v.cred_id.unwrap().to_string().ends_with('2')), ("vc01", 1, true));
    }

    /// Synken avgörs av rollen (`ItemRoles`) i Rockets menyordning; ett block utan roll räknas inte.
    #[test]
    fn folder_sync_follows_rockets_roles() {
        let mut s = Snapshot::with_rocket_roots();
        let f = s.add_folder(crate::ids::ROOT_CONNECTIONS, "Synk").unwrap();
        assert_eq!(folder_sync(&s, f), None);
        let put = |s: &mut Snapshot, role: Uuid, data: &str| s.properties.push(PropertyBlock { item_id: f, user_id: Uuid::nil(), role_property_id: role, data: b64(data) });
        put(&mut s, blocks::HYPERV_FOLDER_SYNC, r#"{"HyperVHost":"hv"}"#);
        assert_eq!(folder_sync(&s, f), None, "block utan roll");
        s.add_role(f, roles::VIRTUALIZATION_HYPERV).unwrap();
        let hv = folder_sync(&s, f).unwrap();
        assert_eq!((hv.code(), has_block(&s, f, &hv)), ("HV", true));
        s.add_role(f, roles::SYNC_CSV).unwrap();
        let csv = folder_sync(&s, f).unwrap();
        assert_eq!((csv.code(), csv.block(), csv.role()), ("CSV", blocks::SYNC_FOLDER_CSV, roles::SYNC_CSV));
        assert!(!has_block(&s, f, &csv), "rollen utan block ger Rockets standardvärden");
        assert_eq!(csv, RocketSync::Csv(CsvSyncSettings::default()));
    }

    fn json_of(data: &str) -> Value {
        serde_json::from_slice(&crate::secret::b64_decode(data).unwrap()).unwrap()
    }

    /// En ny synkmapp som Rockets egenskapsdialog: mappen, rollen och blocken med Rockets standardfält.
    #[test]
    fn creates_sync_folder_like_rockets_dialog() {
        let mut s = Snapshot::with_rocket_roots();
        s.take_changes();
        let sync = RocketSync::Csv(CsvSyncSettings { source_file: "C:\\a.csv".into(), delimiter: ',', ..Default::default() });
        let f = create_sync_folder(&mut s, crate::ids::ROOT_CONNECTIONS, "CSV", &sync).unwrap();
        let ch = s.take_changes();
        assert!(matches!(&ch[0], crate::Change::UpsertItem(i) if i.id == f));
        assert!(matches!(&ch[1], crate::Change::AddRole(r) if r.item_id == f && r.role_id == roles::SYNC_CSV));
        assert!(matches!(&ch[2], crate::Change::UpsertProperty(p) if p.role_property_id == blocks::SYNC_FOLDER_CSV));
        assert_eq!(ch.len(), 3);
        assert_eq!(
            json_of(folder_block(&s, f, blocks::SYNC_FOLDER_CSV).unwrap()),
            serde_json::json!({"SourceFile":"C:\\a.csv","DeleteOption":0,"CompareField":0,"Delimiter":",","ImportOnly":false,"MessageImport":false,"LastSync":"0001-01-01T00:00:00"})
        );
        assert_eq!(folder_sync(&s, f), Some(sync));
        // VMware får även åtkomstblocket med Rockets standard (UseSyncCreds).
        let vm = create_sync_folder(&mut s, crate::ids::ROOT_CONNECTIONS, "VM", &RocketSync::VMware(VmwareSyncSettings { host: "vc".into(), ..Default::default() })).unwrap();
        assert_eq!(json_of(folder_block(&s, vm, blocks::VMWARE_FOLDER_ACCESS).unwrap())["UseSyncCreds"], true);
        let esx = json_of(folder_block(&s, vm, blocks::VMWARE_FOLDER_SYNC).unwrap());
        assert_eq!((esx["EsxHost"].as_str(), esx["ProtocolMapping"].as_i64()), (Some("vc"), Some(1)));
        let hv = create_sync_folder(&mut s, crate::ids::ROOT_CONNECTIONS, "HV", &RocketSync::HyperV(HyperVSyncSettings { host: "hv".into(), delete_option: DeleteOption::Nothing, ..Default::default() })).unwrap();
        assert_eq!(decode_hyperv(folder_block(&s, hv, blocks::HYPERV_FOLDER_SYNC).unwrap()).unwrap().delete_option, DeleteOption::Nothing);
        let ad = AdSyncSettings { ou: "OU=A,DC=x".into(), name_mapping: 2, create_root_node: true, custom: ["location".into(), String::new(), String::new()], ..Default::default() };
        assert_eq!(decode_ad(&encode_ad(None, &ad)).unwrap(), ad);
        assert_eq!(json_of(&encode_ad(None, &AdSyncSettings::default())), Value::Object(template(blocks::SYNC_FOLDER_ACTIVE_DIRECTORY)), "standardblocket som Rocket skriver det");
    }

    /// Återskrivningen behåller okända fält och skriver Rockets typer.
    #[test]
    fn writes_back_in_rockets_format() {
        let original = b64(r#"{"SourceFile":"a.csv","DeleteOption":2,"CompareField":0,"Delimiter":",","ImportOnly":false,"MessageImport":true,"LastSync":"0001-01-01T00:00:00","Okänt":5}"#);
        let now = DateTime::parse_from_rfc3339("2026-11-24T08:15:30.120Z").unwrap().with_timezone(&Utc);
        let out = with_last_sync(&original, now).unwrap();
        let v: Value = serde_json::from_slice(&crate::secret::b64_decode(&out).unwrap()).unwrap();
        assert_eq!(v["LastSync"], "2026-11-24T08:15:30.12Z");
        assert_eq!((v["Okänt"].as_i64(), v["Delimiter"].as_str(), v["DeleteOption"].as_i64()), (Some(5), Some(","), Some(2)));
        assert_eq!(newtonsoft_utc(DateTime::parse_from_rfc3339("2026-01-02T03:04:05Z").unwrap().with_timezone(&Utc)), "2026-01-02T03:04:05Z");
        let c = CsvSyncSettings { source_file: "b.csv".into(), delimiter: '\t', ..Default::default() };
        let enc = encode_csv(Some(&original), &c);
        let back = decode_csv(&enc).unwrap();
        assert_eq!((back.source_file.as_str(), back.delimiter, back.delete_option), ("b.csv", '\t', DeleteOption::Delete));
        let v: Value = serde_json::from_slice(&crate::secret::b64_decode(&enc).unwrap()).unwrap();
        assert_eq!(v["Okänt"], 5);
        let ad = AdSyncSettings { ou: "OU=A,DC=x,DC=y".into(), protocol: Protocol::Ssh, ..Default::default() };
        let enc = encode_ad(None, &ad);
        let v: Value = serde_json::from_slice(&crate::secret::b64_decode(&enc).unwrap()).unwrap();
        assert_eq!((v["Protocol"].as_i64(), v["CredentialsId"].as_str(), v["SingleOU"].as_bool()), (Some(3), Some("00000000-0000-0000-0000-000000000000"), Some(true)));
        assert!(v.get("CredPwd").is_none(), "CredPwd är [NonSerialized]");
        assert_eq!(decode_ad(&enc).unwrap(), ad);
        // Äldre XML skrivs inte om.
        assert_eq!(with_last_sync("<CsvProperties><SourceFile>x</SourceFile></CsvProperties>", now), None);
    }

    #[test]
    fn network_settings_like_rocket() {
        assert_eq!(network_settings(None), None);
        assert_eq!(network_settings(Some(&b64("{}"))), Some((0, 7)));
        let enc = encode_network_settings(Some(&b64(r#"{"Annat":1}"#)), 1, 4000);
        assert_eq!(network_settings(Some(&enc)), Some((1, 4000)));
        assert!(String::from_utf8(crate::secret::b64_decode(&enc).unwrap()).unwrap().contains("Annat"));
    }
}
