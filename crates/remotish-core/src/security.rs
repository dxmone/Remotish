//! Behörigheter: säkerhetsgrupper, medlemmar och tilldelningar per objekt.
//!
//! Tabellerna `SecurityGroups`, `SecurityGroupUsers` och `SecurityAssignment` (en rad per behörighet,
//! t.ex. `_Read_`, `_Edit_`, `_Delete_`, `_EditPer_`, `_CreateSubItems_`, `_Private_`,
//! `ChangeOfCreds`), plus raden för säkerhetsblocket i `ItemPropertiesUsage` och miljöns
//! behörighetsinställningar (ett block på det globala inställningsobjektet). Tabellerna och
//! procedurerna hör till det kompatibla databasformatet (Rocket-formatet); reglerna nedan tolkar dem
//! så att en miljö ger samma behörigheter oavsett vilket program som läser den. Varje regel har ett
//! eget enhetstest längre ned. Kortfattat:
//!
//! 1. **Behörigheter avstängda** (`PermissionsSettings.ActivatePermissions` falskt, standard) ⇒ alla
//!    får allt. Filmiljöer behandlas likadant.
//! 2. **Gruppmedlemskap** (procedurerna `SecuritySelectGroupsForSids`/
//!    `SecuritySelectGroupsForUsername`): domänanvändare matchas på SID mot användarens egen SID och
//!    alla gruppers SID; fristående inloggning matchas på användarnamn bland rader med tom SID,
//!    utan hänsyn till domän. `UserType` påverkar inte matchningen. Endast grupper som finns i
//!    `SecurityGroups` räknas (procedurerna gör en LEFT JOIN och rader utan grupp hoppas över).
//! 3. **Administratör** = medlem i gruppen Administrators (raden i `SecurityGroups` skapas av
//!    proceduren `Initialize`) ⇒ allt tillåtet.
//! 4. **Vilket objekts tilldelningar gäller**: gå uppåt från objektet så länge dess säkerhetsblock
//!    (`NodeRolePropertyIds.BaseSecurity`) saknar användningsrad eller har användning 1 (ärv). Stanna
//!    vid första objekt med annan användning (0 = egna), vid en rot eller om föräldern saknas.
//!    Tilldelningsrader på ett ärvande objekt ignoreras alltså helt.
//! 5. **Effektiva rättigheter**: unionen av behörigheterna för användarens grupper på det objektet.
//!    Det finns inga nekanden. Behörigheter med kolon (`_Read_:NoInherit`, `Extended:…`) gäller bara
//!    när objektet har egna tilldelningar; `X:NoInherit` ger då `X`, `Extended:…` behålls hela.
//! 6. **Inga tilldelningar** ⇒ inga rättigheter (det finns inget "öppet" standardläge när
//!    behörigheterna är aktiverade).
//! 7. **Synlighet**: rötter syns om `ShowRootItems` (standard sant), privata objekt syns alltid för
//!    ägaren, övriga kräver `_Read_`. Bara de synliga objekten behålls, så ett dolt objekt har inga
//!    rättigheter alls.
//!
//! Reglerna är dessutom jämförda mot en riktig databas i formatet (integrationstestet
//! `rocket_permissions_sql`); där fastställdes också vilka grupp-SID:er som används
//! ([`identity_groups`], [`CurrentUser::with_rocket_sid_source`]).
//! 8. **Globala rättigheter**: t.ex. `QuickConnect`, `MoveItems`, `ExportImport`. Tilldelningarna
//!    ligger på objekt-id `Guid.Empty` (`SecurityAssignmentsGetAll`), utan arv. Avstängt/admin ⇒ allt.
//! 9. **Åtgärder i trädet**: byta namn/egenskaper/dra kräver `_Edit_`, ta bort `_Delete_` (privata
//!    objekt `_Private_`), nya objekt och släpp `_CreateSubItems_`; att ansluta kräver bara att
//!    objektet syns, men en delad inloggningsuppgift utan `_Read_` används inte och ett externt
//!    program kräver `_Read_`.
//! 10. **Entra ID**: objekt-id + direkta grupper/roller från `/me/memberOf` matchas som SID:er. Okta
//!     är bara en andra faktor (`TfaSettings.Method` = 1) och ändrar inte identiteten.
//! 11. **Privata objekt** (`Items.Private` = 1, `Items.UserId` = ägarens id i `Users`): proceduren
//!     `BaseItemGetAll(@UserId)` läser bara delade objekt (`UserId` nil) och användarens egna, så
//!     andras privata objekt läses aldrig in ([`loaded_for`]). Om ett nytt objekt blir privat avgörs
//!     av [`Security::new_item_rights`]; ägaren sätts när objektet sparas (`UserId` = användarens id,
//!     annars `Guid.Empty`). Egenskapsdialogen kräver `_Private_` för namn och beskrivning på ett
//!     privat objekt, och "gör delat" kräver den globala `AllowPrivateToPublic`.
//! 12. **Fältnivå** i egenskapsdialogen: inloggningskopplingen (`CredAssignment`) kräver
//!     `ChangeOfCreds` och `ChangeOfDefaultCreds` (personliga värden `ChangeOfPersonalCreds`),
//!     personliga värden `_EditPer_`; privata objekt är undantagna. Lösenordet i en delad
//!     inloggningsuppgift får visas med den globala `ShowHidePublicPwd` och kopieras med
//!     miljöinställningen `AllowParsingPublicPwd` plus den globala `AllowCopyPublicPwd`; i privata
//!     uppgifter alltid.

use crate::{Item, ids};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashMap, HashSet};
use uuid::{Uuid, uuid};

pub const READ: &str = "_Read_";
pub const EDIT: &str = "_Edit_";
pub const DELETE: &str = "_Delete_";
pub const EDIT_PERSONAL: &str = "_EditPer_";
pub const CREATE_SUB_ITEMS: &str = "_CreateSubItems_";
pub const PRIVATE: &str = "_Private_";

/// Tillägg som behörighetsdialogen (kolumnen "Do not inherit") sätter på en
/// behörighet som bara ska gälla på objektet självt.
pub const NO_INHERIT_SUFFIX: &str = ":NoInherit";

/// Formatets `NodeRolePropertyIds.BaseSecurity`: egenskapsblocket vars rad i `ItemPropertiesUsage`
/// avgör om ett objekt har egna behörigheter (0) eller ärver (1).
pub const BASE_SECURITY: Uuid = uuid!("AC6BCB25-281B-4304-AF85-0583CF7F689C");

/// Formatets `NodeRolePropertyIds.EnvironmentSettings_Permissions`: blocket med `PermissionsSettings`
/// på det globala inställningsobjektet (`ids::GLOBAL_SETTINGS_ITEM`).
pub const PERMISSIONS_SETTINGS: Uuid = uuid!("2924F6D4-8AB0-4EA4-8FE7-1BB078EC86B7");

/// Formatets `NodeRolePropertyIds.EnvironmentSettings_Common`: blocket med `CommonEnvSettings`
/// (bl.a. `HideOptionsToShowPwd`) på det globala inställningsobjektet.
pub const COMMON_ENV_SETTINGS: Uuid = uuid!("D26BE8F5-DD84-4846-832C-1A9EF8EE1ABF");

/// Läser ett booleskt fält ur ett av miljöns inställningsblock i Rocket-formatet: base64(UTF-8(JSON))
/// som i aktuella versioner av formatet, äldre XML eller okodad text.
pub fn rocket_setting_flag(data: &str, name: &str) -> Option<bool> {
    rocket_setting_value(data, name).and_then(|v| match v {
        serde_json::Value::Bool(b) => Some(b),
        serde_json::Value::String(s) => s.trim().parse().ok(),
        _ => None,
    })
}

/// Läser ett fält ur ett av miljöns inställningsblock (se [`rocket_setting_flag`]).
pub fn rocket_setting_value(data: &str, name: &str) -> Option<serde_json::Value> {
    use base64::Engine as _;
    let text = base64::engine::general_purpose::STANDARD
        .decode(data.trim())
        .ok()
        .and_then(|b| String::from_utf8(b).ok())
        .unwrap_or_else(|| data.to_string());
    let text = text.trim_start_matches('\u{feff}');
    if let Ok(v) = serde_json::from_str::<serde_json::Value>(text) {
        return v.get(name).cloned();
    }
    let open = format!("<{name}>");
    let start = text.find(&open)? + open.len();
    let end = text[start..].find('<')? + start;
    Some(serde_json::Value::String(text[start..end].trim().to_string()))
}

/// Behörigheter som går att tilldela per objekt.
pub const ITEM_IDENTS: [&str; 9] = [READ, EDIT, DELETE, EDIT_PERSONAL, CREATE_SUB_ITEMS, PRIVATE, "ChangeOfCreds", "ChangeOfDefaultCreds", "ChangeOfPersonalCreds"];

/// Det globala säkerhetsobjektet. I en databasmiljö är det ett tomt `BaseItem` med id
/// `Guid.Empty` när tilldelningarna läses (`SecurityAssignmentsGetAll`): globala rättigheter är alltså raderna i
/// `SecurityAssignment` med `ItemId = 00000000-0000-0000-0000-000000000000`. Objektet har ingen
/// förälder, så utvärderingen stannar direkt på det (inget arv).
pub const GLOBAL_SECURITY_ITEM: Uuid = Uuid::nil();

// Globala behörigheter (kontrolleras mot det globala objektet).
pub const QUICK_CONNECT: &str = "QuickConnect";
pub const MOVE_ITEMS: &str = "MoveItems";
pub const COPY_ITEMS: &str = "CopyItems";
pub const EXPORT_IMPORT: &str = "ExportImport";
pub const EDIT_DEFAULT_CONNECTION: &str = "EditDefaultConnection";
pub const CONNECTION_HISTORY_READ: &str = "ConnectionHistoryRead";
pub const ENVIRONMENT_MANAGER_READ: &str = "EnvironmentManagerRead";
pub const ENVIRONMENT_MANAGER_EDIT: &str = "EnvironmentManagerEdit";
pub const SECURITY_GROUPS_ADMIN: &str = "SecurityGroupsAdmin";
pub const SECURITY_ITEM_ADMIN: &str = "SecurityItemAdmin";
pub const RECORD_VIDEOS: &str = "RecordVideos";
pub const SHOW_HIDE_PUBLIC_PWD: &str = "ShowHidePublicPwd";
pub const ALLOW_COPY_PUBLIC_PWD: &str = "AllowCopyPublicPwd";
pub const ALLOW_PRIVATE_TO_PUBLIC: &str = "AllowPrivateToPublic";
pub const CHANGE_LOG_READ: &str = "ChangeLogRead";
pub const ERROR_LOG_READ: &str = "ErrorLogRead";
pub const SECURITY_LOG_READ: &str = "SecurityLogRead";
pub const LOGBOOK_READ: &str = "LogbookRead";
/// Redigera flera objekt samtidigt (`XtraTreeBase.MenuItemProperties_Click`).
pub const ALLOW_MULTI_EDIT: &str = "AllowMultiEdit";
/// Skapa en portabel version (`RDConsole.Desktop.SetGlobalSecurity` → `barButtonItemPortableVersion`).
pub const PORTABLE_VERSION: &str = "PortableVersion";
/// Växla till offlineläge (`SetGlobalSecurity` → `barButtonItemOffline`).
pub const OFFLINE_MODE: &str = "OfflineMode";
/// "Connect all" på mappar och flera markerade objekt (kontrolleras per objekt).
pub const CONNECT_ALL: &str = "ConnectAll";

// Behörigheter på anslutningar och mappar som kontrolleras för snabbmenyn.
/// "Connect As" (`SecurityIdents.ConnectAs`).
pub const CONNECT_AS: &str = "ConnectAs";
/// "Connect with options" (`SecurityIdents.ConnectWithOptions`).
pub const CONNECT_WITH_OPTIONS: &str = "ConnectWithOptions";
/// "Connect with protocols" (`SecurityIdents.ConnectWithProtocols`).
pub const CONNECT_WITH_PROTOCOLS: &str = "ConnectWithProtocols";
/// Menyn "Administration" (`SecurityIdents.AdministrationMenu`).
pub const ADMINISTRATION_MENU: &str = "AdministrationMenu";
/// "Reboot all"/"Shut down all" på mappar (`SecurityIdents.RebootAll`).
pub const REBOOT_ALL: &str = "RebootAll";
/// "Connect with multiple options…" (`SecurityIdents.ConnectWithMultipleOptions`).
pub const CONNECT_WITH_MULTIPLE_OPTIONS: &str = "ConnectWithMultipleOptions";
/// "Ext. Applications…" på anslutningar och mappar (`SecurityIdents.ConnectExtApp`).
pub const CONNECT_EXT_APP: &str = "ConnectExtApp";
/// "Sync now" på synkmappar (`SecurityIdents.SyncRun`).
pub const SYNC_RUN: &str = "SyncRun";

// Behörigheter som kontrolleras per objekt i egenskapsdialogen.
pub const CHANGE_OF_CREDS: &str = "ChangeOfCreds";
pub const CHANGE_OF_DEFAULT_CREDS: &str = "ChangeOfDefaultCreds";
pub const CHANGE_OF_PERSONAL_CREDS: &str = "ChangeOfPersonalCreds";
pub const CHANGE_OF_ROLES: &str = "ChangeOfRoles";
/// "Använd för alla användare" i egenskapsdialogen (`CustomPropertiesDialog.SetButtons`): skriva
/// blockets gemensamma rad i `ItemPropertiesUsage`.
pub const SET_USE_FOR_ALL: &str = "SetUseForAll";

/// Loggtyperna (`LogTypes` i formatet) och den globala behörighet som krävs för att läsa dem.
/// `ItemState` (5) har ingen egen loggvy.
pub const LOG_TYPES: [(i32, &str, &str); 5] = [
    (0, "Fellogg", ERROR_LOG_READ),
    (1, "Ändringslogg", CHANGE_LOG_READ),
    (2, "Anslutningshistorik", CONNECTION_HISTORY_READ),
    (3, "Säkerhetslogg", SECURITY_LOG_READ),
    (4, "Loggbok", LOGBOOK_READ),
];

/// Behörigheterna som kontrolleras mot det globala objektet, med var de används.
pub const GLOBAL_IDENTS: [(&str, &str); 28] = [
    (QUICK_CONNECT, "Snabbanslutning"),
    (EXPORT_IMPORT, "Import och export"),
    (PORTABLE_VERSION, "Skapa portabel version"),
    (OFFLINE_MODE, "Arbeta offline"),
    ("UserAccountsAdmin", "Användarkonton"),
    ("ChangeLoginType", "Byta inloggningstyp"),
    (SECURITY_GROUPS_ADMIN, "Säkerhetsgrupper"),
    (SECURITY_ITEM_ADMIN, "Behörigheter på objekt"),
    ("ChangeLogRead", "Läsa ändringslogg"),
    ("ChangeLogDelete", "Rensa ändringslogg"),
    ("ErrorLogRead", "Läsa fellogg"),
    ("ErrorLogDelete", "Rensa fellogg"),
    ("SecurityLogRead", "Läsa säkerhetslogg"),
    (CONNECTION_HISTORY_READ, "Läsa anslutningshistorik"),
    ("ConnectionHistoryDelete", "Rensa anslutningshistorik"),
    ("LogbookRead", "Läsa loggbok"),
    ("LogbookEdit", "Skriva i loggbok"),
    ("LogbookDelete", "Rensa loggbok"),
    (ENVIRONMENT_MANAGER_READ, "Miljöhanteraren"),
    (ENVIRONMENT_MANAGER_EDIT, "Ändra miljöer"),
    (EDIT_DEFAULT_CONNECTION, "Standardanslutningens egenskaper"),
    (MOVE_ITEMS, "Flytta objekt (klipp ut)"),
    (COPY_ITEMS, "Kopiera objekt"),
    (ALLOW_MULTI_EDIT, "Redigera flera objekt"),
    (RECORD_VIDEOS, "Spela in sessioner"),
    ("ShowHidePublicPwd", "Visa delade lösenord"),
    ("AllowCopyPublicPwd", "Kopiera delade lösenord"),
    ("AllowPrivateToPublic", "Göra privata objekt delade"),
];

/// Användartyperna i `SecurityGroupUsers.UserType` (`SecurityGroupUserTypes`).
/// Typen är beskrivande; matchningen använder bara SID respektive användarnamn.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum UserType {
    ActiveDirectory,
    LocalAccount,
    Internal,
    EntraIdUser,
    EntraIdGroup,
    Other(i32),
}

impl UserType {
    pub fn from_code(c: i32) -> Self {
        match c {
            0 => Self::ActiveDirectory,
            1 => Self::LocalAccount,
            2 => Self::Internal,
            3 => Self::EntraIdUser,
            4 => Self::EntraIdGroup,
            o => Self::Other(o),
        }
    }
    pub fn code(self) -> i32 {
        match self {
            Self::ActiveDirectory => 0,
            Self::LocalAccount => 1,
            Self::Internal => 2,
            Self::EntraIdUser => 3,
            Self::EntraIdGroup => 4,
            Self::Other(o) => o,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SecurityGroup {
    pub id: Uuid,
    pub name: String,
    pub description: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GroupMember {
    pub group_id: Uuid,
    pub username: String,
    pub domain: String,
    pub sid: String,
    pub user_type: UserType,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Assignment {
    pub item_id: Uuid,
    pub group_id: Uuid,
    pub ident: String,
}

/// En rad i `ItemPropertiesUsage` för säkerhetsblocket (`BASE_SECURITY`).
/// `usage`: 0 = egna behörigheter, 1 = ärv (övriga värden behandlas som "egna").
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SecurityUsage {
    pub item_id: Uuid,
    pub user_id: Uuid,
    pub usage: i32,
}

/// Användningsvärdet för "ärv" (`PropertiesItemUsage.UsageType`).
pub const USAGE_INHERIT: i32 = 1;
/// Användningsvärdet för "egna" (det som skrivs när en grupps behörigheter sätts).
pub const USAGE_OWN: i32 = 0;

/// En rad i tabellen `Users` (konton som loggat in i databasmiljön). `UserId` är ägaren av privata
/// objekt och personliga rader.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RocketUser {
    pub id: Uuid,
    /// `Users.Type`: inloggningssättet som `DataAccessor.InitializeUser` skickar (0 = Windows,
    /// 1 = fristående konto i miljön, 5 = Entra ID).
    pub user_type: i32,
    pub name: String,
    pub domain: String,
    pub sid: String,
}

/// `Users.Type` för Windows-inloggning (`UserLogin.InitPassThrough` → `InitializeUser(0)`).
pub const USER_TYPE_WINDOWS: i32 = 0;
/// `Users.Type` för fristående inloggning med ett konto i miljön.
pub const USER_TYPE_STANDALONE: i32 = 1;
/// `Users.Type` för Entra ID-inloggning (`UserLogin.Login` → `InitializeUser(5)`).
pub const USER_TYPE_ENTRA: i32 = 5;

/// Miljöns behörighetsinställningar (`PermissionsSettings`, de fält som påverkar utvärderingen).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PermissionSettings {
    /// Behörigheter aktiverade. Standard (inget block) är `false`: alla får allt.
    pub activate_permissions: bool,
    /// Rotobjekt visas alltid. Standard är `true`.
    pub show_root_items: bool,
    /// Grupp-SID:erna tas ur Windows-tokenet i stället för en AD-uppslagning. Standard är `false`.
    /// Gäller även vid Entra-inloggning: då läggs den lokala Windows-processens grupper till Entra-listan.
    #[serde(default)]
    pub use_windows_identity: bool,
    /// Lösenord i delade inloggningsuppgifter får kopieras ut, om användaren dessutom har
    /// den globala `AllowCopyPublicPwd`. Standard är `false`.
    #[serde(default)]
    pub allow_parsing_public_pwd: bool,
    /// `CommonEnvSettings.HideOptionsToShowPwd` (blocket [`COMMON_ENV_SETTINGS`]): knappen som visar
    /// lösenordet i inloggningsuppgiften tas bort och "Kopiera lösenord" är avstängt på anslutningar
    /// och inloggningsuppgifter, även med avstängda behörigheter. Standard är `false`.
    #[serde(default)]
    pub hide_options_to_show_pwd: bool,
}

impl Default for PermissionSettings {
    fn default() -> Self {
        Self { activate_permissions: false, show_root_items: true, use_windows_identity: false, allow_parsing_public_pwd: false, hide_options_to_show_pwd: false }
    }
}

/// Den inloggade användaren, som behörighetsreglerna ser den.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CurrentUser {
    pub username: String,
    pub domain: String,
    /// Användarens egen SID (Entra: objekt-id).
    pub sid: String,
    /// SID för användarens grupper (AD-grupper inkl. nästlade, Entra-grupper). Medlemsrader
    /// matchas mot den egna SID:en och alla dessa.
    pub group_sids: Vec<String>,
    /// Fristående inloggning med en användare i miljön (användarnamn och lösenord):
    /// medlemskap avgörs då på användarnamn i stället för SID.
    pub standalone: bool,
    /// Användarens id i tabellen `Users` (för personliga rader i `ItemPropertiesUsage`); nil = okänt.
    pub user_id: Uuid,
}

impl CurrentUser {
    /// Den inloggade Windows-användaren: namn och domän från miljön, egen SID och tokenets grupp-SID
    /// som .NET:s `WindowsIdentity.GetCurrent().Groups` ger dem ([`identity_groups`]), alltså de
    /// SID:er som läggs till i läget `UseWindowsIdentity`.
    /// Vilka av dem som faktiskt används beror på miljöns inställningar, se
    /// [`CurrentUser::with_rocket_sid_source`].
    pub fn windows() -> Self {
        let (sid, groups) = token_sids().unwrap_or_default();
        Self {
            username: std::env::var("USERNAME").unwrap_or_default(),
            domain: std::env::var("USERDOMAIN").unwrap_or_default(),
            sid,
            group_sids: identity_groups(&groups),
            ..Default::default()
        }
    }

    /// Om Windows-kontot är ett lokalt konto (inloggningsdomänen är datorns namn), som inte
    /// kan slås upp i AD.
    pub fn is_local_windows_account(&self) -> bool {
        let machine = std::env::var("COMPUTERNAME").unwrap_or_default();
        !self.standalone && !machine.is_empty() && self.domain.eq_ignore_ascii_case(&machine)
    }

    /// Grupp-SID:erna som används för en Windows-inloggning (fastställt mot en riktig miljö
    /// 2026-11-24): med `ActivatePermissions` och `UseWindowsIdentity`
    /// läggs `WindowsIdentity.Groups` till (tokenets grupper, se [`CurrentUser::windows`]); därefter
    /// görs alltid en AD-uppslagning (nästlade grupper, hela skogen), som för ett lokalt konto inte ger något. Utan `UseWindowsIdentity` gäller
    /// alltså bara AD-grupperna: lokala grupper, inbyggda (`S-1-5-32-…`) och välkända SID:er
    /// (Everyone, Authenticated Users, INTERACTIVE …) räknas inte. Remotish gör ingen AD-uppslagning
    /// och närmar sig den med tokenets grupper i användarens egen domän (samma SID-prefix); för ett
    /// lokalt konto blir listan tom.
    pub fn with_rocket_sid_source(mut self, use_windows_identity: bool, local_account: bool) -> Self {
        if use_windows_identity || self.standalone {
            return self;
        }
        if local_account {
            self.group_sids.clear();
            return self;
        }
        let prefix = domain_prefix(&self.sid);
        self.group_sids.retain(|g| prefix.as_deref().is_some_and(|p| domain_prefix(g).as_deref() == Some(p)));
        self
    }

    /// Användaren efter inloggning med Entra ID: Graphs
    /// objekt-id för användaren blir användarens "SID" och listan fylls med användarens objekt-id
    /// följt av id:na för de grupper och katalogroller (`Group`, `DirectoryRole`) som Graph
    /// returnerar för `/me/memberOf` – bara direkta medlemskap, inte nästlade. Namn och domän tas
    /// ur UPN (`namn@domän`). Listan räknas som förladdad (`m_SIDsExternallyInitialized`), så
    /// `ConsolePrincipal.InitializeSIDs` gör ingen AD-uppslagning så länge `CheckForestDomains` är
    /// av; med `UseWindowsIdentity` läggs den lokala Windows-processens grupp-SID:er till (se
    /// [`CurrentUser::with_windows_token_groups`]). Matchningen mot `SecurityGroupUsers` sker sedan
    /// i SID-läge (`SecuritySelectGroupsForSids`), där raderna för Entra-användare (typ 3) har
    /// användarens objekt-id i `Sid` och UPN i `Username`, och raderna för Entra-grupper (typ 4)
    /// gruppens objekt-id i `Sid` och visningsnamnet i `Username`
    /// (`SecurityGroupsAdministration.BarButtonItemEntraIDUser_ItemClick`).
    pub fn entra(upn: &str, object_id: &str, member_of_ids: impl IntoIterator<Item = String>) -> Self {
        let upn = upn.trim();
        let (username, domain) = match upn.split_once('@') {
            Some((u, d)) => (u.to_string(), d.to_string()),
            None => (upn.to_string(), String::new()),
        };
        let object_id = object_id.trim().to_string();
        let mut group_sids: Vec<String> = Vec::new();
        for id in member_of_ids {
            let id = id.trim().to_string();
            if !id.is_empty() && id != object_id && !group_sids.contains(&id) {
                group_sids.push(id);
            }
        }
        Self { username, domain, sid: object_id, group_sids, standalone: false, user_id: Uuid::nil() }
    }

    /// Lägger till den lokala Windows-processens grupp-SID:er (`UseWindowsIdentity`, som även gäller
    /// efter en Entra-inloggning).
    pub fn with_windows_token_groups(mut self, token_groups: &[String]) -> Self {
        for g in token_groups {
            if !g.is_empty() && *g != self.sid && !self.group_sids.contains(g) {
                self.group_sids.push(g.clone());
            }
        }
        self
    }

    fn sids(&self) -> impl Iterator<Item = &str> {
        std::iter::once(self.sid.as_str()).chain(self.group_sids.iter().map(String::as_str)).filter(|s| !s.trim().is_empty())
    }
}

/// `SE_GROUP_ENABLED`, `SE_GROUP_USE_FOR_DENY_ONLY` och `SE_GROUP_LOGON_ID` i `TOKEN_GROUPS`.
pub const SE_GROUP_ENABLED: u32 = 0x0000_0004;
pub const SE_GROUP_USE_FOR_DENY_ONLY: u32 = 0x0000_0010;
pub const SE_GROUP_LOGON_ID: u32 = 0xC000_0000;

/// Grupperna som .NET:s `WindowsIdentity.Groups` returnerar (och som därför används i läget
/// `UseWindowsIdentity`): bara aktiverade grupper som inte är "deny only" och inte inloggnings-SID:en.
/// Integritetsetiketten (`S-1-16-…`) har inte `SE_GROUP_ENABLED` och faller också bort. Fastställt mot
/// en riktig miljö: BUILTIN\Administrators som "Group used for deny only" i ett icke-förhöjt token och
/// `S-1-16-8192` ger inget medlemskap, medan Users, Everyone, INTERACTIVE och lokala grupper gör det.
pub fn identity_groups(groups: &[(String, u32)]) -> Vec<String> {
    let mask = SE_GROUP_ENABLED | SE_GROUP_USE_FOR_DENY_ONLY | SE_GROUP_LOGON_ID;
    let mut out: Vec<String> = Vec::new();
    for (sid, attrs) in groups {
        if attrs & mask == SE_GROUP_ENABLED && !sid.is_empty() && !out.contains(sid) {
            out.push(sid.clone());
        }
    }
    out
}

/// Domändelen av en konto-SID (`S-1-5-21-a-b-c` ur `S-1-5-21-a-b-c-rid`); `None` för andra SID:er.
fn domain_prefix(sid: &str) -> Option<String> {
    let parts: Vec<&str> = sid.split('-').collect();
    (parts.len() == 8 && parts[..4].join("-").eq_ignore_ascii_case("S-1-5-21")).then(|| parts[..7].join("-").to_uppercase())
}

/// Processens användar-SID och tokenets grupper med attribut (`GetTokenInformation`).
#[cfg(windows)]
fn token_sids() -> Option<(String, Vec<(String, u32)>)> {
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, LocalFree};
    use windows_sys::Win32::Security::Authorization::ConvertSidToStringSidW;
    use windows_sys::Win32::Security::{
        GetTokenInformation, PSID, SID_AND_ATTRIBUTES, TOKEN_GROUPS, TOKEN_INFORMATION_CLASS, TOKEN_QUERY, TOKEN_USER, TokenGroups, TokenUser,
    };
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    // SAFETY: standardanrop mot den egna processens token; buffertarna har den storlek
    // GetTokenInformation begär (u64-justerade) och strängar från ConvertSidToStringSidW frigörs.
    unsafe {
        let mut token: HANDLE = std::ptr::null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            return None;
        }
        let info = |class: TOKEN_INFORMATION_CLASS| -> Vec<u64> {
            let mut len = 0u32;
            GetTokenInformation(token, class, std::ptr::null_mut(), 0, &mut len);
            let mut buf = vec![0u64; (len as usize).div_ceil(8)];
            if len == 0 || GetTokenInformation(token, class, buf.as_mut_ptr().cast(), len, &mut len) == 0 {
                buf.clear();
            }
            buf
        };
        let sid_string = |sid: PSID| -> String {
            let mut p: *mut u16 = std::ptr::null_mut();
            if sid.is_null() || ConvertSidToStringSidW(sid, &mut p) == 0 || p.is_null() {
                return String::new();
            }
            let len = (0..).take_while(|&i| *p.add(i) != 0).count();
            let s = String::from_utf16_lossy(std::slice::from_raw_parts(p, len));
            LocalFree(p.cast());
            s
        };
        let user_buf = info(TokenUser);
        let user = if user_buf.is_empty() { String::new() } else { sid_string((*(user_buf.as_ptr() as *const TOKEN_USER)).User.Sid) };
        let groups_buf = info(TokenGroups);
        let mut groups = Vec::new();
        if !groups_buf.is_empty() {
            let tg = groups_buf.as_ptr() as *const TOKEN_GROUPS;
            let first = std::ptr::addr_of!((*tg).Groups) as *const SID_AND_ATTRIBUTES;
            for g in std::slice::from_raw_parts(first, (*tg).GroupCount as usize) {
                groups.push((sid_string(g.Sid), g.Attributes));
            }
        }
        CloseHandle(token);
        Some((user, groups))
    }
}

#[cfg(not(windows))]
fn token_sids() -> Option<(String, Vec<(String, u32)>)> {
    None
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Security {
    pub groups: Vec<SecurityGroup>,
    pub members: Vec<GroupMember>,
    pub assignments: Vec<Assignment>,
    /// Säkerhetsblockets rader i `ItemPropertiesUsage`.
    #[serde(default)]
    pub usage: Vec<SecurityUsage>,
    #[serde(default)]
    pub settings: PermissionSettings,
    /// Tabellen `Users` (för att hitta den inloggades `UserId`, ägaren av privata objekt).
    #[serde(default)]
    pub users: Vec<RocketUser>,
}

/// Om objektet finns i användarens data, som proceduren `BaseItemGetAll(@UserId)` läser dem: delade
/// objekt (`UserId` nil) och användarens egna. Andras privata objekt läses aldrig in.
pub fn loaded_for(item: &Item, user: &CurrentUser) -> bool {
    item.user_id.is_nil() || (!user.user_id.is_nil() && item.user_id == user.user_id)
}

/// Vad användaren får när ett nytt objekt skapas i en mapp (egenskapsdialogen i läget "skapa").
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NewItemRights {
    /// Menyraden "Nytt" är tillgänglig (`NewEnabled`: `_CreateSubItems_` eller `_Private_`, eller privat mapp).
    pub allowed: bool,
    /// Objektet blir privat om användaren inte ändrar valet.
    pub private_default: bool,
    /// Användaren får välja privat/delat (annars är `private_default` tvingande).
    pub private_choosable: bool,
    /// Inloggningskopplingen får sättas (`ChangeOfCreds` och `ChangeOfDefaultCreds` på mappen, eller privat mapp).
    pub credentials: bool,
}

/// Effektiva rättigheter för en användare på ett objekt.
#[derive(Debug, Clone, PartialEq)]
pub enum Rights {
    /// Behörigheterna är inte aktiverade i miljön: alla får göra allt.
    Unrestricted,
    /// Användaren är administratör.
    Admin,
    /// Tilldelade behörigheter och objektet vars tilldelningar gäller (objektet självt eller den
    /// förfader det ärver från). Tom mängd = inga rättigheter.
    Granted { idents: BTreeSet<String>, from: Uuid },
}

impl Rights {
    pub fn allows(&self, ident: &str) -> bool {
        match self {
            Rights::Unrestricted | Rights::Admin => true,
            Rights::Granted { idents, .. } => idents.contains(ident),
        }
    }
}

/// Lägger till en behörighet i resultatet: behörigheter med
/// kolon gäller bara på objekt med egna tilldelningar; `X:NoInherit` ger `X`, `Extended:…` behålls.
fn add_ident(ident: &str, inherited: bool, out: &mut BTreeSet<String>) {
    let mut name = ident;
    let mut parts = ident.split(':');
    let first = parts.next().unwrap_or_default();
    if parts.next().is_some() {
        if inherited {
            return;
        }
        if first != "Extended" {
            name = first;
        }
    }
    out.insert(name.to_string());
}

impl Security {
    pub fn is_empty(&self) -> bool {
        self.groups.is_empty() && self.assignments.is_empty()
    }

    pub fn group(&self, id: Uuid) -> Option<&SecurityGroup> {
        self.groups.iter().find(|g| g.id == id)
    }

    /// Grupper som användaren är medlem i, som procedurerna `SecuritySelectGroupsForSids` (SID-läge) och
    /// `SecuritySelectGroupsForUsername` (fristående läge). Bara grupper som finns i `groups` räknas.
    pub fn groups_of(&self, user: &CurrentUser) -> BTreeSet<Uuid> {
        let existing: HashSet<Uuid> = self.groups.iter().map(|g| g.id).collect();
        self.members
            .iter()
            .filter(|m| existing.contains(&m.group_id))
            .filter(|m| {
                if user.standalone {
                    m.sid.is_empty() && m.username.eq_ignore_ascii_case(&user.username)
                } else {
                    !m.sid.is_empty() && user.sids().any(|s| s.eq_ignore_ascii_case(&m.sid))
                }
            })
            .map(|m| m.group_id)
            .collect()
    }

    /// Tilldelningar direkt på objektet, grupperade per grupp.
    pub fn assignments_of(&self, item: Uuid) -> Vec<(Uuid, Vec<String>)> {
        let mut map: HashMap<Uuid, Vec<String>> = HashMap::new();
        for a in self.assignments.iter().filter(|a| a.item_id == item) {
            map.entry(a.group_id).or_default().push(a.ident.clone());
        }
        let mut v: Vec<_> = map
            .into_iter()
            .map(|(g, mut idents)| {
                idents.sort();
                (g, idents)
            })
            .collect();
        v.sort_by_key(|(g, _)| self.group(*g).map(|g| g.name.to_lowercase()).unwrap_or_default());
        v
    }

    /// Säkerhetsblockets användning för objektet:
    /// den gemensamma raden (nil-användare) går före användarens personliga rad.
    pub fn usage_of(&self, item: Uuid, user: &CurrentUser) -> Option<i32> {
        let rows = || self.usage.iter().filter(move |u| u.item_id == item);
        rows()
            .find(|u| u.user_id.is_nil())
            .or_else(|| rows().find(|u| !user.user_id.is_nil() && u.user_id == user.user_id))
            .map(|u| u.usage)
    }

    /// Objektet vars tilldelningar gäller och om de är ärvda (`DataAccessor.SecurityAssignmentsItemActiveGet`).
    /// `None` om objektet inte finns.
    pub fn assignment_source(&self, items: &[Item], item: Uuid, user: &CurrentUser) -> Option<(Uuid, bool)> {
        let mut result = None;
        let mut inherited = false;
        let mut current = item;
        for step in 0..256 {
            if step > 0 {
                inherited = true;
            }
            let Some(it) = items.iter().find(|i| i.id == current) else { break };
            result = Some(it.id);
            if it.parent_id.is_nil() || it.parent_id == it.id {
                break;
            }
            match self.usage_of(it.id, user) {
                None | Some(USAGE_INHERIT) => current = it.parent_id,
                Some(_) => break,
            }
        }
        result.map(|r| (r, inherited))
    }

    pub fn effective(&self, items: &[Item], item: Uuid, user: &CurrentUser) -> Rights {
        if !self.settings.activate_permissions {
            return Rights::Unrestricted;
        }
        let mine = self.groups_of(user);
        if mine.contains(&ids::ADMINISTRATORS_GROUP) {
            return Rights::Admin;
        }
        let mut idents = BTreeSet::new();
        let Some((from, inherited)) = self.assignment_source(items, item, user) else {
            return Rights::Granted { idents, from: item };
        };
        for a in self.assignments.iter().filter(|a| a.item_id == from && mine.contains(&a.group_id)) {
            add_ident(&a.ident, inherited, &mut idents);
        }
        Rights::Granted { idents, from }
    }

    /// Om objektet syns i trädet.
    pub fn is_visible(&self, items: &[Item], item: Uuid, user: &CurrentUser) -> bool {
        // Andras privata objekt läses aldrig in (`BaseItemGetAll(@UserId)`), oavsett behörigheter.
        let Some(it) = Self::find(items, item, user) else { return false };
        if !loaded_for(it, user) {
            return false;
        }
        let rights = self.effective(items, item, user);
        if matches!(rights, Rights::Unrestricted | Rights::Admin) {
            return true;
        }
        (it.parent_id.is_nil() && self.settings.show_root_items) || it.private || rights.allows(READ)
    }

    /// Objektet med id, användarens egen rad före en delad (samma val som trädet gör).
    fn find<'i>(items: &'i [Item], id: Uuid, user: &CurrentUser) -> Option<&'i Item> {
        items
            .iter()
            .find(|i| i.id == id && !user.user_id.is_nil() && i.user_id == user.user_id)
            .or_else(|| items.iter().find(|i| i.id == id && i.user_id.is_nil()))
            .or_else(|| items.iter().find(|i| i.id == id))
    }

    /// Den inloggades id i tabellen `Users`, som proceduren `UserGetId` hittar det: Windows-/Entra-inloggning på SID (Entra: objekt-id) och typ 0
    /// respektive 5, fristående inloggning på namn med tom SID och typ 1. Proceduren matchar även namn
    /// och domän; Remotish nöjer sig med SID:en (namnet kan skrivas olika) och föredrar typ 0 före 5.
    pub fn user_id_for(&self, user: &CurrentUser) -> Option<Uuid> {
        if user.standalone {
            return self
                .users
                .iter()
                .find(|u| u.user_type == USER_TYPE_STANDALONE && u.sid.is_empty() && u.name.eq_ignore_ascii_case(&user.username))
                .map(|u| u.id);
        }
        if user.sid.trim().is_empty() {
            return None;
        }
        let by_type = |t: i32| self.users.iter().find(|u| u.user_type == t && u.sid.eq_ignore_ascii_case(&user.sid)).map(|u| u.id);
        by_type(USER_TYPE_WINDOWS).or_else(|| by_type(USER_TYPE_ENTRA))
    }

    /// Rättigheter för ett nytt objekt av typen `node_type` i mappen `parent`:
    ///
    /// 1. `NewItemClick`: en inloggningsuppgift blir privat, men delad om mappen saknar `_Private_`;
    ///    andra objekt blir delade (bara favoritmappar blir privata).
    /// 2. `LoadData` (skapa): saknar mappen `_CreateSubItems_` blir objektet privat.
    /// 3. `SetValues` (skapa): saknar mappen `_Private_` blir objektet delat och valet låst; är det
    ///    privat och mappen saknar `_CreateSubItems_` är valet låst; i en privat mapp blir allt privat.
    ///
    /// Valet finns bara i databasmiljöer (`EnvironmentType` > 0); det avgör anroparen.
    pub fn new_item_rights(&self, items: &[Item], parent: Uuid, node_type: crate::NodeType, user: &CurrentUser) -> NewItemRights {
        let Some(p) = Self::find(items, parent, user) else { return NewItemRights::default() };
        if !self.is_visible(items, parent, user) {
            return NewItemRights::default();
        }
        let rights = self.effective(items, parent, user);
        let (csi, private) = (rights.allows(CREATE_SUB_ITEMS), rights.allows(PRIVATE));
        let mut v = node_type == crate::NodeType::Credential && private;
        if !csi {
            v = true;
        }
        if !private {
            v = false;
        }
        if p.private {
            v = true;
        }
        NewItemRights {
            allowed: p.private || csi || private,
            private_default: v,
            private_choosable: csi && private && !p.private,
            credentials: p.private || (rights.allows(CHANGE_OF_CREDS) && rights.allows(CHANGE_OF_DEFAULT_CREDS)),
        }
    }

    /// Globala rättigheter (`DataAccessor.SecurityItemIsAllowedForIdent(string)` →
    /// `GlobalSecurityBaseItem`): avstängda behörigheter och administratörer får allt
    /// (`InitializeUserSecurity` sätter då `m_IsAdministrator`); annars unionen av användarens
    /// gruppers behörigheter på det globala objektet (`GLOBAL_SECURITY_ITEM`). Objektet saknar
    /// förälder, så det finns inget arv och behörigheter med kolon räknas som på ett objekt med
    /// egna tilldelningar (`GetSecurityIdentsForItem` → `CheckAndAddExtendedIdent`). Saknas rader
    /// blir resultatet tomt – det finns inget öppet standardläge.
    pub fn global_rights(&self, user: &CurrentUser) -> Rights {
        if !self.settings.activate_permissions {
            return Rights::Unrestricted;
        }
        let mine = self.groups_of(user);
        if mine.contains(&ids::ADMINISTRATORS_GROUP) {
            return Rights::Admin;
        }
        let mut idents = BTreeSet::new();
        for a in self.assignments.iter().filter(|a| a.item_id == GLOBAL_SECURITY_ITEM && mine.contains(&a.group_id)) {
            add_ident(&a.ident, false, &mut idents);
        }
        Rights::Granted { idents, from: GLOBAL_SECURITY_ITEM }
    }

    /// Vad användaren får göra med ett objekt i trädet, med reglerna för trädets snabbmeny
    /// och dialoger (se [`ItemPermissions`]).
    pub fn item_permissions(&self, items: &[Item], item: Uuid, user: &CurrentUser) -> ItemPermissions {
        let mut p = self.item_permissions_inner(items, item, user);
        // `HideOptionsToShowPwd` stänger av visa/kopiera lösenord för alla, även administratörer.
        if self.settings.hide_options_to_show_pwd {
            p.reveal_password = false;
            p.copy_password = false;
        }
        p
    }

    fn item_permissions_inner(&self, items: &[Item], item: Uuid, user: &CurrentUser) -> ItemPermissions {
        let Some(it) = Self::find(items, item, user) else { return ItemPermissions::default() };
        if !loaded_for(it, user) {
            return ItemPermissions::default();
        }
        let rights = self.effective(items, item, user);
        let global = self.global_rights(user);
        let is_root = it.parent_id.is_nil() || it.parent_id == it.id;
        let favorites = matches!(it.node_type, crate::NodeType::FolderFavorites | crate::NodeType::FavoritesLink);
        // "Convert to public" (`BaseProperties.SetValues`): privat objekt, global `AllowPrivateToPublic`,
        // `_CreateSubItems_` på föräldern och en förälder som inte själv är privat.
        let parent = (!is_root).then(|| Self::find(items, it.parent_id, user)).flatten();
        let make_public = it.private
            && global.allows(ALLOW_PRIVATE_TO_PUBLIC)
            && parent.is_some_and(|p| !p.private && self.effective(items, p.id, user).allows(CREATE_SUB_ITEMS));
        // Kopiera lösenord (`GetPlugInNodeTypeExtensionMenus`): privat, eller miljön tillåter det och
        // användaren har `AllowCopyPublicPwd`. Gäller även administratörer.
        let copy_password = it.private || (self.settings.allow_parsing_public_pwd && global.allows(ALLOW_COPY_PUBLIC_PWD));
        if matches!(rights, Rights::Unrestricted | Rights::Admin) {
            return ItemPermissions { delete: !is_root, make_public, copy_password, ..ItemPermissions::ALL };
        }
        let read = self.is_visible(items, item, user);
        // Snabbmenyns val (`GetPlugInNodeTypeExtensionMenus`): behörigheterna på objektet.
        let menu = ItemPermissions {
            connect_as: rights.allows(CONNECT_AS),
            connect_with_options: rights.allows(CONNECT_WITH_OPTIONS),
            connect_with_protocols: rights.allows(CONNECT_WITH_PROTOCOLS),
            administration: rights.allows(ADMINISTRATION_MENU),
            reboot_all: rights.allows(ADMINISTRATION_MENU) && rights.allows(REBOOT_ALL),
            connect_multiple_options: rights.allows(CONNECT_WITH_MULTIPLE_OPTIONS),
            connect_ext_app: rights.allows(CONNECT_EXT_APP),
            sync_run: rights.allows(SYNC_RUN),
            ..ItemPermissions::default()
        };
        if !read {
            // Bara synliga objekt behålls; för ett dolt objekt saknas tilldelningarna och
            // svaret är nej på allt, t.ex. `_Edit_` utan `_Read_` (fastställt mot en riktig
            // databas med `rocket_permissions_sql`).
            return ItemPermissions::default();
        }
        if it.private {
            // `TreeList_SelectionChanged` hoppar över kontrollerna för privata objekt (byta namn, dra,
            // skapa och släppa tillåts), men `IsDeleteAllowed` kräver `_Private_` för att ta bort dem och
            // egenskapsdialogen likaså för namn och beskrivning (`LoadData`). Övriga egenskapssidor,
            // inloggningskopplingen och lösenordet är öppna för ägaren (`LoadProperties`,
            // `CustomizeControls`).
            return ItemPermissions {
                read,
                edit: true,
                delete: !is_root && rights.allows(PRIVATE),
                create: true,
                create_private: true,
                drop_target: true,
                properties: rights.allows(PRIVATE),
                settings: true,
                credentials: true,
                edit_personal: true,
                personal_credentials: true,
                set_use_for_all: true,
                make_public,
                reveal_password: true,
                copy_password,
                // Snabbmenyns behörigheter gäller även privata objekt (`GetPlugInNodeTypeExtensionMenus`).
                ..menu
            };
        }
        let edit = rights.allows(EDIT);
        ItemPermissions {
            read,
            edit,
            // Favoriter tas alltid bort (`IsDeleteAllowed`), rötter aldrig.
            delete: !is_root && (favorites || rights.allows(DELETE)),
            create: rights.allows(CREATE_SUB_ITEMS),
            create_private: rights.allows(PRIVATE),
            drop_target: rights.allows(CREATE_SUB_ITEMS),
            properties: edit,
            settings: edit,
            credentials: edit && rights.allows(CHANGE_OF_CREDS) && rights.allows(CHANGE_OF_DEFAULT_CREDS),
            edit_personal: rights.allows(EDIT_PERSONAL),
            personal_credentials: rights.allows(EDIT_PERSONAL) && rights.allows(CHANGE_OF_CREDS) && rights.allows(CHANGE_OF_PERSONAL_CREDS),
            set_use_for_all: rights.allows(SET_USE_FOR_ALL),
            make_public: false,
            reveal_password: edit && global.allows(SHOW_HIDE_PUBLIC_PWD),
            copy_password,
            ..menu
        }
    }
}

/// Vad användaren får göra med ett objekt:
///
/// * `read` – objektet syns och kan anslutas (det finns ingen egen behörighet för själva
///   anslutningen).
/// * `edit` – byta namn, ändra egenskaper och dra objektet: `_Edit_` (`TreeList_SelectionChanged` →
///   `RenameEnabled`, `TreeList_BeforeDragNode`, `CustomPropertiesDialog.LoadData`).
/// * `delete` – `_Delete_`; privata objekt kräver `_Private_` (`XtraTreeBase.IsDeleteAllowed`).
/// * `create` – nya objekt under objektet: `_CreateSubItems_` (`NewItemClick`, `NewEnabled`).
///   Med bara `_Private_` (`create_private`) skapas objektet som privat.
/// * `drop_target` – släppa/klistra in objekt här: `_CreateSubItems_` (`TreeList_DragOver`).
///
/// Privata objekt får byta namn, få barn och ta emot släpp utan kontroll.
///
/// Fältnivå i egenskapsdialogen (`CustomPropertiesDialog`):
///
/// * `properties` – namn och beskrivning: `_Edit_`, för privata objekt `_Private_` (`LoadData`).
/// * `settings` – övriga egenskapssidor: `_Edit_`; privata objekt alltid (`LoadProperties`).
/// * `credentials` – inloggningskopplingen (standardvärden): `_Edit_` + `ChangeOfCreds` +
///   `ChangeOfDefaultCreds`; privata alltid (`LoadProperties`, `TreeList1_SelectionChanged`).
/// * `edit_personal` – personliga värden: `_EditPer_` (`m_SecurityReadOnlyPersonal` i `LoadProperties`).
/// * `personal_credentials` – personlig inloggningskoppling: `_EditPer_` + `ChangeOfCreds` +
///   `ChangeOfPersonalCreds` (`TreeList1_SelectionChanged`).
/// * `set_use_for_all` – "använd för alla användare" (blockets gemensamma användningsrad):
///   `SetUseForAll` (`SetButtons`).
/// * `make_public` – "Convert to public" (`BaseProperties.SetValues`).
/// * `reveal_password` – visa sparat lösenord: privat, annars `_Edit_` + global `ShowHidePublicPwd`
///   (`CredentialsPropertiesControls.CustomizeControls`).
/// * `copy_password` – kopiera lösenordet: privat, annars `AllowParsingPublicPwd` + global
///   `AllowCopyPublicPwd` (`PlugInBase.GetPlugInNodeTypeExtensionMenus`).
/// * `connect_as`, `connect_with_options`, `connect_with_protocols`, `administration`, `reboot_all`,
///   `connect_multiple_options`, `connect_ext_app`, `sync_run` – snabbmenyns val, som
///   kontrolleras med objektets behörigheter `ConnectAs`, `ConnectWithOptions`,
///   `ConnectWithProtocols`, `AdministrationMenu`, `RebootAll`, `ConnectWithMultipleOptions`,
///   `ConnectExtApp` och `SyncRun`.
///
/// `CommonEnvSettings.HideOptionsToShowPwd` stänger av `reveal_password` och `copy_password` för alla.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ItemPermissions {
    pub read: bool,
    pub edit: bool,
    pub delete: bool,
    pub create: bool,
    pub create_private: bool,
    pub drop_target: bool,
    pub properties: bool,
    pub settings: bool,
    pub credentials: bool,
    pub edit_personal: bool,
    pub personal_credentials: bool,
    pub set_use_for_all: bool,
    pub make_public: bool,
    pub reveal_password: bool,
    pub copy_password: bool,
    /// "Anslut som" (`ConnectAs`).
    #[serde(default)]
    pub connect_as: bool,
    /// "Anslut med alternativ" (`ConnectWithOptions`).
    #[serde(default)]
    pub connect_with_options: bool,
    /// "Anslut med protokoll" (`ConnectWithProtocols`).
    #[serde(default)]
    pub connect_with_protocols: bool,
    /// Menyn Administration (`AdministrationMenu`).
    #[serde(default)]
    pub administration: bool,
    /// "Starta om/Stäng av alla" i mappar (`AdministrationMenu` + `RebootAll`).
    #[serde(default)]
    pub reboot_all: bool,
    /// "Anslut med flera alternativ…" (`ConnectWithMultipleOptions`).
    #[serde(default)]
    pub connect_multiple_options: bool,
    /// "Externa program" på anslutningar och mappar (`ConnectExtApp`).
    #[serde(default)]
    pub connect_ext_app: bool,
    /// "Synka nu" på synkmappar (`SyncRun`).
    #[serde(default)]
    pub sync_run: bool,
}

impl ItemPermissions {
    /// Allt tillåtet (behörigheter avstängda).
    pub const ALL: Self = Self {
        read: true,
        edit: true,
        delete: true,
        create: true,
        create_private: true,
        drop_target: true,
        properties: true,
        settings: true,
        credentials: true,
        edit_personal: true,
        personal_credentials: true,
        set_use_for_all: true,
        make_public: true,
        reveal_password: true,
        copy_password: true,
        connect_as: true,
        connect_with_options: true,
        connect_with_protocols: true,
        administration: true,
        reboot_all: true,
        connect_multiple_options: true,
        connect_ext_app: true,
        sync_run: true,
    };
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{NodeType, Snapshot};

    const DRIFT_SID: &str = "S-1-5-21-1-2-3-1001";
    const OPS_GROUP_SID: &str = "S-1-5-21-1-2-3-2000";

    struct Fixture {
        s: Snapshot,
        sec: Security,
        folder: Uuid,
        conn: Uuid,
        drift: Uuid,
        ops: Uuid,
    }

    /// Connections → Drift (egna behörigheter) → srv. Drift-gruppen har en SID-medlem, Ops har en
    /// AD-gruppmedlem (grupp-SID) och en fristående användare i miljön.
    fn fixture() -> Fixture {
        let mut s = Snapshot::with_rocket_roots();
        let folder = s.add_folder(ids::ROOT_CONNECTIONS, "Drift").unwrap();
        let conn = s.add_connection(folder, "srv", &Default::default()).unwrap();
        let (drift, ops) = (Uuid::new_v4(), Uuid::new_v4());
        let member = |group_id, username: &str, domain: &str, sid: &str, user_type| GroupMember {
            group_id,
            username: username.into(),
            domain: domain.into(),
            sid: sid.into(),
            user_type,
        };
        let sec = Security {
            groups: vec![
                SecurityGroup { id: drift, name: "Drift".into(), description: String::new() },
                SecurityGroup { id: ops, name: "Ops".into(), description: String::new() },
                SecurityGroup { id: ids::ADMINISTRATORS_GROUP, name: "Administrators".into(), description: String::new() },
            ],
            members: vec![
                member(drift, "kalle", "EXAMPLE", DRIFT_SID, UserType::ActiveDirectory),
                member(ops, "Ops-gruppen", "EXAMPLE", OPS_GROUP_SID, UserType::ActiveDirectory),
                member(ops, "stina", "", "", UserType::Internal),
                member(ids::ADMINISTRATORS_GROUP, "admin", "", "", UserType::Internal),
            ],
            assignments: vec![
                Assignment { item_id: folder, group_id: drift, ident: READ.into() },
                Assignment { item_id: folder, group_id: drift, ident: EDIT.into() },
            ],
            usage: vec![SecurityUsage { item_id: folder, user_id: Uuid::nil(), usage: USAGE_OWN }],
            settings: PermissionSettings { activate_permissions: true, show_root_items: true, ..Default::default() },
            users: Vec::new(),
        };
        Fixture { s, sec, folder, conn, drift, ops }
    }

    fn sid_user(sid: &str, groups: &[&str]) -> CurrentUser {
        CurrentUser { username: "x".into(), domain: "y".into(), sid: sid.into(), group_sids: groups.iter().map(|g| g.to_string()).collect(), ..Default::default() }
    }

    /// Trädfiltrering: en användare utan läsrätt ser rötterna (ShowRootItems) men inte mappen med
    /// egna behörigheter eller anslutningen under den; en medlem i Drift ser båda.
    #[test]
    fn tree_for_hides_unreadable_items_and_their_children() {
        let mut f = fixture();
        f.sec.settings.activate_permissions = true;
        f.sec.settings.show_root_items = true;
        f.s.security = f.sec.clone();
        let ids_in = |t: &crate::Tree| {
            fn walk(n: &[crate::TreeNode], out: &mut Vec<Uuid>) {
                for x in n {
                    out.push(x.item.id);
                    walk(&x.children, out);
                }
            }
            let mut v = Vec::new();
            walk(&t.roots, &mut v);
            v
        };
        let stranger = sid_user("S-1-5-21-9-9-9-9", &[]);
        let seen = ids_in(&f.s.tree_for(&stranger));
        assert!(seen.contains(&ids::ROOT_CONNECTIONS), "rötterna syns");
        assert!(!seen.contains(&f.folder) && !seen.contains(&f.conn), "mappen och dess barn döljs");
        let kalle = sid_user(DRIFT_SID, &[]);
        let seen = ids_in(&f.s.tree_for(&kalle));
        assert!(seen.contains(&f.folder) && seen.contains(&f.conn));
        // Utan aktiverade behörigheter är trädet ofiltrerat.
        f.s.security.settings.activate_permissions = false;
        assert!(ids_in(&f.s.tree_for(&stranger)).contains(&f.conn));
    }

    fn standalone(name: &str) -> CurrentUser {
        CurrentUser { username: name.into(), standalone: true, ..Default::default() }
    }

    fn idents(r: &Rights) -> Vec<&str> {
        match r {
            Rights::Granted { idents, .. } => idents.iter().map(String::as_str).collect(),
            other => panic!("väntade Granted, fick {other:?}"),
        }
    }

    /// Regel 1 — `DataAccessor.InitializeUserSecurity`: utan `ActivatePermissions` blir alla
    /// administratörer; `PermissionsSettings` saknar block ⇒ standard falskt.
    #[test]
    fn permissions_not_activated_allows_everything() {
        let mut f = fixture();
        f.sec.settings = PermissionSettings::default();
        assert!(!f.sec.settings.activate_permissions && f.sec.settings.show_root_items, "standardvärden");
        let stranger = sid_user("S-1-5-21-9-9-9-9", &[]);
        assert_eq!(f.sec.effective(&f.s.items, f.conn, &stranger), Rights::Unrestricted);
        assert!(f.sec.effective(&f.s.items, f.conn, &stranger).allows(DELETE));
        assert!(f.sec.is_visible(&f.s.items, f.conn, &stranger));
    }

    /// Regel 2 — `ConsolePrincipal.InitializeSIDs` + `SecuritySelectGroupsForSids`: medlemskap via
    /// egen SID eller någon grupp-SID; namn och domän spelar ingen roll i SID-läge.
    #[test]
    fn membership_by_own_sid_or_group_sid() {
        let f = fixture();
        assert_eq!(f.sec.groups_of(&sid_user(DRIFT_SID, &[])), BTreeSet::from([f.drift]));
        assert_eq!(f.sec.groups_of(&sid_user(&DRIFT_SID.to_lowercase(), &[])), BTreeSet::from([f.drift]), "SQL Servers standardkollation är skiftlägesokänslig");
        assert_eq!(f.sec.groups_of(&sid_user("S-1-5-21-1-2-3-1002", &[OPS_GROUP_SID])), BTreeSet::from([f.ops]), "AD-grupp via grupp-SID");
        // Namnet "kalle" ger inget i SID-läge, och raden för den interna användaren (tom SID) matchar aldrig.
        let by_name = CurrentUser { username: "kalle".into(), domain: "EXAMPLE".into(), sid: "S-1-5-21-0".into(), ..Default::default() };
        assert!(f.sec.groups_of(&by_name).is_empty());
        let stina_sid = CurrentUser { username: "stina".into(), sid: "S-1-5-21-5".into(), ..Default::default() };
        assert!(f.sec.groups_of(&stina_sid).is_empty());
    }

    /// Regel 2 — `ConsoleAuthType.StandaloneUsernamePassword` + `SecuritySelectGroupsForUsername`
    /// (`Username = @Username and Sid = ''`): fristående inloggning matchas på namn, domän ignoreras,
    /// rader med SID matchar inte.
    #[test]
    fn standalone_login_matches_username_only() {
        let f = fixture();
        assert_eq!(f.sec.groups_of(&standalone("STINA")), BTreeSet::from([f.ops]));
        let with_domain = CurrentUser { domain: "ANNAN".into(), ..standalone("stina") };
        assert_eq!(f.sec.groups_of(&with_domain), BTreeSet::from([f.ops]), "domänen jämförs inte");
        assert!(f.sec.groups_of(&standalone("kalle")).is_empty(), "kalles rad har SID");
    }

    /// Regel 2 — procedurerna gör `LEFT OUTER JOIN SecurityGroups` och `SqlDataAccessor.
    /// GetAllAssignedGroupsForSids` hoppar över rader där gruppens id blir tomt: medlemskap i en grupp
    /// som saknas i `SecurityGroups` räknas inte. Det gäller även Administrators, vars rad normalt
    /// skapas av proceduren `Initialize` (och som aldrig skrivs om).
    #[test]
    fn membership_requires_existing_group_row() {
        let mut f = fixture();
        f.sec.groups.retain(|g| g.id != ids::ADMINISTRATORS_GROUP);
        assert!(f.sec.groups_of(&standalone("admin")).is_empty());
        assert!(matches!(f.sec.effective(&f.s.items, f.conn, &standalone("admin")), Rights::Granted { .. }));
    }

    /// Regel 3 — `DataAccessor.InitializeUserSecurity`: medlem i `SecurityGroup.AdminGroupId` ⇒ administratör.
    #[test]
    fn administrators_group_grants_everything() {
        let f = fixture();
        assert_eq!(f.sec.effective(&f.s.items, f.conn, &standalone("admin")), Rights::Admin);
        assert!(f.sec.is_visible(&f.s.items, f.conn, &standalone("admin")));
    }

    /// Regel 4 — `DataAccessor.SecurityAssignmentsItemActiveGet`: objekt utan användningsrad ärver
    /// från närmaste förfader med egna behörigheter (användning ≠ 1).
    #[test]
    fn item_without_usage_row_inherits() {
        let f = fixture();
        let r = f.sec.effective(&f.s.items, f.conn, &sid_user(DRIFT_SID, &[]));
        assert!(matches!(&r, Rights::Granted { from, .. } if *from == f.folder), "ärvt från mappen: {r:?}");
        assert_eq!(idents(&r), vec![EDIT, READ]);
        assert_eq!(f.sec.assignment_source(&f.s.items, f.conn, &CurrentUser::default()), Some((f.folder, true)));
        assert_eq!(f.sec.assignment_source(&f.s.items, f.folder, &CurrentUser::default()), Some((f.folder, false)));
    }

    /// Regel 4 — tilldelningar på ett objekt som ärver (ingen rad eller användning 1) ignoreras.
    #[test]
    fn assignments_on_inheriting_item_are_ignored() {
        let mut f = fixture();
        f.sec.assignments.push(Assignment { item_id: f.conn, group_id: f.ops, ident: DELETE.into() });
        let olle = sid_user("S-1-5-21-1-2-3-1002", &[OPS_GROUP_SID]);
        assert_eq!(idents(&f.sec.effective(&f.s.items, f.conn, &olle)), Vec::<&str>::new(), "raden saknar användning ⇒ ärver mappen");
        f.sec.usage.push(SecurityUsage { item_id: f.conn, user_id: Uuid::nil(), usage: USAGE_INHERIT });
        assert_eq!(idents(&f.sec.effective(&f.s.items, f.conn, &olle)), Vec::<&str>::new(), "användning 1 ⇒ ärver mappen");
        f.sec.usage.retain(|u| u.item_id != f.conn);
        f.sec.usage.push(SecurityUsage { item_id: f.conn, user_id: Uuid::nil(), usage: USAGE_OWN });
        assert_eq!(idents(&f.sec.effective(&f.s.items, f.conn, &olle)), vec![DELETE], "användning 0 ⇒ egna");
        assert!(!f.sec.effective(&f.s.items, f.conn, &sid_user(DRIFT_SID, &[])).allows(READ), "egna bryter arvet helt");
    }

    /// Regel 4 — `DataAccessor.PropertiesUsageGet`: den gemensamma raden går före en personlig rad,
    /// och personliga rader gäller bara den användare de tillhör.
    #[test]
    fn shared_usage_row_wins_over_personal() {
        let mut f = fixture();
        let me = Uuid::new_v4();
        f.sec.assignments.push(Assignment { item_id: f.conn, group_id: f.drift, ident: DELETE.into() });
        f.sec.usage.push(SecurityUsage { item_id: f.conn, user_id: me, usage: USAGE_OWN });
        let kalle = CurrentUser { user_id: me, ..sid_user(DRIFT_SID, &[]) };
        assert_eq!(idents(&f.sec.effective(&f.s.items, f.conn, &kalle)), vec![DELETE], "personlig rad: egna");
        let other = sid_user(DRIFT_SID, &[]);
        assert_eq!(idents(&f.sec.effective(&f.s.items, f.conn, &other)), vec![EDIT, READ], "annans personliga rad gäller inte");
        f.sec.usage.push(SecurityUsage { item_id: f.conn, user_id: Uuid::nil(), usage: USAGE_INHERIT });
        assert_eq!(idents(&f.sec.effective(&f.s.items, f.conn, &kalle)), vec![EDIT, READ], "gemensam rad går före");
    }

    /// Regel 4 — `SecurityAssignmentsItemActiveGet` stannar vid en rot (tom förälder) och vid ett
    /// objekt som är sin egen förälder; saknas föräldern gäller senast funna objekt (som ärvt).
    #[test]
    fn walk_stops_at_root_and_missing_parent() {
        let mut f = fixture();
        f.sec.usage.clear();
        let kalle = sid_user(DRIFT_SID, &[]);
        let r = f.sec.effective(&f.s.items, f.conn, &kalle);
        assert!(matches!(&r, Rights::Granted { from, idents } if *from == ids::ROOT_CONNECTIONS && idents.is_empty()), "{r:?}");
        let orphan = f.s.items.iter().position(|i| i.id == f.folder).unwrap();
        f.s.items[orphan].parent_id = Uuid::new_v4();
        assert_eq!(f.sec.assignment_source(&f.s.items, f.conn, &kalle), Some((f.folder, true)));
        assert_eq!(idents(&f.sec.effective(&f.s.items, f.conn, &kalle)), vec![EDIT, READ]);
        assert_eq!(f.sec.assignment_source(&f.s.items, Uuid::new_v4(), &kalle), None, "okänt objekt");
        assert_eq!(idents(&f.sec.effective(&f.s.items, Uuid::new_v4(), &kalle)), Vec::<&str>::new());
    }

    /// Regel 5 — `DataAccessor.GetSecurityIdentsForItem`: unionen över användarens grupper, inga nekanden.
    #[test]
    fn rights_are_union_of_groups() {
        let mut f = fixture();
        f.sec.assignments.push(Assignment { item_id: f.folder, group_id: f.ops, ident: DELETE.into() });
        let both = sid_user(DRIFT_SID, &[OPS_GROUP_SID]);
        assert_eq!(idents(&f.sec.effective(&f.s.items, f.conn, &both)), vec![DELETE, EDIT, READ]);
    }

    /// Regel 5 — `DataAccessor.CheckAndAddExtendedIdent` (delar på ':'): `X:NoInherit` gäller bara på objektet självt och ger då `X`;
    /// `Extended:…` behålls hela och ärvs inte heller.
    #[test]
    fn no_inherit_and_extended_idents() {
        let mut f = fixture();
        for ident in [format!("{DELETE}{NO_INHERIT_SUFFIX}"), "Extended:Plugin.Run".to_string()] {
            f.sec.assignments.push(Assignment { item_id: f.folder, group_id: f.drift, ident });
        }
        let kalle = sid_user(DRIFT_SID, &[]);
        assert_eq!(idents(&f.sec.effective(&f.s.items, f.folder, &kalle)), vec!["Extended:Plugin.Run", DELETE, EDIT, READ]);
        assert_eq!(idents(&f.sec.effective(&f.s.items, f.conn, &kalle)), vec![EDIT, READ], "ärvt: kolon-behörigheter faller bort");
    }

    /// Regel 6 — `DataAccessor.SecurityItemIsAllowedForIdent`: aktiverade behörigheter utan
    /// tilldelning ger inget (inget öppet standardläge), även för användare utan grupper.
    #[test]
    fn no_assignments_means_no_rights() {
        let f = fixture();
        let stranger = sid_user("S-1-5-21-7", &[]);
        let r = f.sec.effective(&f.s.items, ids::ROOT_CREDENTIALS, &stranger);
        assert!(matches!(&r, Rights::Granted { from, idents } if *from == ids::ROOT_CREDENTIALS && idents.is_empty()), "{r:?}");
        assert!(!f.sec.effective(&f.s.items, f.conn, &stranger).allows(READ));
        assert_eq!(f.s.item(f.conn).unwrap().node_type, NodeType::Connection);
    }

    /// Regel 7 — `DataAccessor.CheckAllBaseItemsForSecurity`: rötter syns med `ShowRootItems`,
    /// privata objekt syns, övriga kräver `_Read_`.
    #[test]
    fn visibility_rules() {
        let mut f = fixture();
        let stranger = sid_user("S-1-5-21-7", &[]);
        let kalle = sid_user(DRIFT_SID, &[]);
        assert!(f.sec.is_visible(&f.s.items, ids::ROOT_CONNECTIONS, &stranger), "rot med ShowRootItems");
        assert!(!f.sec.is_visible(&f.s.items, f.conn, &stranger));
        assert!(f.sec.is_visible(&f.s.items, f.conn, &kalle));
        let i = f.s.items.iter().position(|i| i.id == f.conn).unwrap();
        f.s.items[i].private = true;
        assert!(f.sec.is_visible(&f.s.items, f.conn, &stranger), "privat objekt");
        f.sec.settings.show_root_items = false;
        assert!(!f.sec.is_visible(&f.s.items, ids::ROOT_CONNECTIONS, &stranger), "rot kräver _Read_ utan ShowRootItems");
    }

    /// Regel 8 — `DataAccessor.SecurityItemIsAllowedForIdent(string)` kontrollerar mot
    /// `GlobalSecurityBaseItem`, vars id är `Guid.Empty` (`SecurityAssignmentsGetAll`): bara rader med
    /// `ItemId` nil räknas, och tilldelningar på vanliga objekt ger inga globala rättigheter.
    #[test]
    fn global_rights_come_from_the_nil_item() {
        let mut f = fixture();
        f.sec.assignments.push(Assignment { item_id: GLOBAL_SECURITY_ITEM, group_id: f.drift, ident: QUICK_CONNECT.into() });
        f.sec.assignments.push(Assignment { item_id: GLOBAL_SECURITY_ITEM, group_id: f.ops, ident: EXPORT_IMPORT.into() });
        // MoveItems på mappen är ingen global rättighet.
        f.sec.assignments.push(Assignment { item_id: f.folder, group_id: f.drift, ident: MOVE_ITEMS.into() });
        let kalle = sid_user(DRIFT_SID, &[]);
        let g = f.sec.global_rights(&kalle);
        assert_eq!(idents(&g), vec![QUICK_CONNECT]);
        assert!(g.allows(QUICK_CONNECT) && !g.allows(MOVE_ITEMS) && !g.allows(EXPORT_IMPORT));
        assert!(matches!(&g, Rights::Granted { from, .. } if from.is_nil()));
        let both = sid_user(DRIFT_SID, &[OPS_GROUP_SID]);
        assert_eq!(idents(&f.sec.global_rights(&both)), vec![EXPORT_IMPORT, QUICK_CONNECT], "union över grupperna");
        assert_eq!(idents(&f.sec.global_rights(&standalone("stina"))), vec![EXPORT_IMPORT], "fristående inloggning via namn");
    }

    /// Regel 8 — `SecurityItemIsAllowedForIdent` returnerar sant direkt när `m_IsAdministrator` är satt,
    /// vilket `InitializeUserSecurity` gör för administratörer och när behörigheterna är avstängda.
    /// Utan rader finns inget öppet standardläge.
    #[test]
    fn global_rights_admin_disabled_and_default() {
        let mut f = fixture();
        assert_eq!(f.sec.global_rights(&standalone("admin")), Rights::Admin);
        let stranger = sid_user("S-1-5-21-7", &[]);
        let r = f.sec.global_rights(&stranger);
        assert!(!r.allows(QUICK_CONNECT) && idents(&r).is_empty(), "inga rader ⇒ inget");
        f.sec.settings.activate_permissions = false;
        assert_eq!(f.sec.global_rights(&stranger), Rights::Unrestricted);
        assert!(GLOBAL_IDENTS.iter().all(|(i, _)| f.sec.global_rights(&stranger).allows(i)));
    }

    /// Regel 8 — det globala objektet saknar förälder, så `SecurityAssignmentsItemActiveGet` stannar
    /// direkt och `CheckAndAddExtendedIdent` behandlar raderna som egna: `X:NoInherit` ger `X`.
    #[test]
    fn global_rights_keep_colon_idents() {
        let mut f = fixture();
        f.sec.assignments.push(Assignment { item_id: GLOBAL_SECURITY_ITEM, group_id: f.drift, ident: format!("{COPY_ITEMS}{NO_INHERIT_SUFFIX}") });
        f.sec.assignments.push(Assignment { item_id: GLOBAL_SECURITY_ITEM, group_id: f.drift, ident: "Extended:Plugin".into() });
        assert_eq!(idents(&f.sec.global_rights(&sid_user(DRIFT_SID, &[]))), vec![COPY_ITEMS, "Extended:Plugin"]);
    }

    /// Regel 9 — `XtraTreeBase.TreeList_SelectionChanged`/`IsDeleteAllowed`/`NewItemClick`/
    /// `TreeList_DragOver`/`TreeList_BeforeDragNode`: byta namn och dra kräver `_Edit_`, ta bort
    /// `_Delete_`, nytt objekt och släpp `_CreateSubItems_`; rötter tas aldrig bort.
    #[test]
    fn item_permissions_follow_tree_menu_rules() {
        let mut f = fixture();
        let kalle = sid_user(DRIFT_SID, &[]);
        // Drift har _Read_ och _Edit_ på mappen (ärvs av anslutningen).
        let p = f.sec.item_permissions(&f.s.items, f.conn, &kalle);
        assert!(p.read && p.edit && !p.delete && !p.create && !p.create_private && !p.drop_target, "{p:?}");
        assert!(p.properties && p.settings && !p.credentials && !p.edit_personal && !p.make_public && !p.reveal_password && !p.copy_password, "{p:?}");
        f.sec.assignments.push(Assignment { item_id: f.folder, group_id: f.drift, ident: DELETE.into() });
        f.sec.assignments.push(Assignment { item_id: f.folder, group_id: f.drift, ident: CREATE_SUB_ITEMS.into() });
        let p = f.sec.item_permissions(&f.s.items, f.folder, &kalle);
        assert!(p.read && p.edit && p.delete && p.create && p.drop_target && !p.create_private);
        // Utan läsrätt syns inget och inget får göras.
        let stranger = sid_user("S-1-5-21-7", &[]);
        let p = f.sec.item_permissions(&f.s.items, f.conn, &stranger);
        assert_eq!(p, ItemPermissions::default());
        // Rotmappen syns (ShowRootItems) men kan aldrig tas bort, inte ens av administratören.
        let root = f.sec.item_permissions(&f.s.items, ids::ROOT_CONNECTIONS, &stranger);
        assert!(root.read && !root.edit && !root.delete);
        assert!(!f.sec.item_permissions(&f.s.items, ids::ROOT_CONNECTIONS, &standalone("admin")).delete);
        assert!(f.sec.item_permissions(&f.s.items, f.conn, &standalone("admin")).delete);
        // Avstängda behörigheter: allt utom att ta bort rötter.
        f.sec.settings.activate_permissions = false;
        // (Kopiera lösenord kräver även då miljöns AllowParsingPublicPwd för delade uppgifter, och
        // bara privata objekt kan göras delade.)
        assert_eq!(f.sec.item_permissions(&f.s.items, f.conn, &stranger), ItemPermissions { make_public: false, copy_password: false, ..ItemPermissions::ALL });
    }

    /// Regel 9 — privata objekt: kontrollerna i `TreeList_SelectionChanged` hoppas över (redigera,
    /// skapa och släppa tillåts), men `IsDeleteAllowed` kräver `_Private_` för att ta bort.
    #[test]
    fn private_items_need_private_ident_to_delete() {
        let mut f = fixture();
        let i = f.s.items.iter().position(|i| i.id == f.conn).unwrap();
        f.s.items[i].private = true;
        let stranger = sid_user("S-1-5-21-7", &[]);
        let p = f.sec.item_permissions(&f.s.items, f.conn, &stranger);
        assert!(p.read && p.edit && p.create && p.drop_target && !p.delete);
        f.sec.assignments.push(Assignment { item_id: f.folder, group_id: f.drift, ident: PRIVATE.into() });
        assert!(f.sec.item_permissions(&f.s.items, f.conn, &sid_user(DRIFT_SID, &[])).delete);
    }

    /// Regel 10 — Entra ID (`UserLogin.Login`): objekt-id blir användarens SID och listan består av
    /// objekt-id:t plus id:na för direkta grupper/katalogroller från `/me/memberOf`. Rader av typ 3
    /// (Entra-användare, `Sid` = objekt-id) och typ 4 (Entra-grupp, `Sid` = gruppens objekt-id) matchas
    /// i SID-läge; UPN i `Username` används inte, och nästlade grupper som Graph inte listat räknas inte.
    #[test]
    fn entra_login_matches_object_ids() {
        let mut f = fixture();
        let (eva_oid, grp, nested) = ("0f0e0d0c-aaaa-4bbb-8ccc-123456789abc", "8a1f0c2e-1111-4222-8333-944455556666", "77777777-1111-4222-8333-944455556666");
        let member = |group_id, username: &str, sid: &str, user_type| GroupMember { group_id, username: username.into(), domain: String::new(), sid: sid.into(), user_type };
        f.sec.members.push(member(f.drift, "eva@contoso.com", eva_oid, UserType::EntraIdUser));
        f.sec.members.push(member(f.ops, "Drift-Entra", grp, UserType::EntraIdGroup));
        let (other, nested_group) = (Uuid::new_v4(), Uuid::new_v4());
        f.sec.groups.push(SecurityGroup { id: other, name: "Övrigt".into(), description: String::new() });
        f.sec.groups.push(SecurityGroup { id: nested_group, name: "Nästlad".into(), description: String::new() });
        // En rad med bara UPN (tom SID) matchar bara fristående inloggning med det namnet.
        f.sec.members.push(member(other, "eva", "", UserType::Internal));
        f.sec.members.push(member(nested_group, "Nästlad grupp", nested, UserType::EntraIdGroup));

        let eva = CurrentUser::entra("eva@contoso.com", eva_oid, [grp.to_uppercase(), " ".into(), eva_oid.into()]);
        assert_eq!((eva.username.as_str(), eva.domain.as_str(), eva.sid.as_str()), ("eva", "contoso.com", eva_oid));
        assert_eq!(eva.group_sids, vec![grp.to_uppercase()], "tomma id och användarens eget id tas bort");
        assert!(!eva.standalone);
        assert_eq!(f.sec.groups_of(&eva), BTreeSet::from([f.drift, f.ops]), "objekt-id och grupp-id, skiftlägesokänsligt som SQL Server");
        // Bara UPN:en utan objekt-id ger inget.
        assert!(f.sec.groups_of(&CurrentUser::entra("eva@contoso.com", "", Vec::<String>::new())).is_empty());
        // UseWindowsIdentity: Windows-tokenets grupper läggs till Entra-listan.
        let with_token = eva.clone().with_windows_token_groups(&[OPS_GROUP_SID.to_string(), grp.to_uppercase()]);
        assert_eq!(with_token.group_sids, vec![grp.to_uppercase(), OPS_GROUP_SID.to_string()]);
        // Den nästlade gruppen räknas bara om den finns i listan (memberOf är inte transitiv).
        assert!(!f.sec.groups_of(&eva).contains(&nested_group));
        let eva2 = CurrentUser::entra("eva@contoso.com", eva_oid, [grp.to_string(), nested.to_string()]);
        assert!(f.sec.groups_of(&eva2).contains(&nested_group));
        assert!(!f.sec.groups_of(&eva2).contains(&other));
    }

    fn make_private(f: &mut Fixture, id: Uuid, owner: Uuid) {
        let i = f.s.items.iter().position(|i| i.id == id).unwrap();
        f.s.items[i].private = true;
        f.s.items[i].user_id = owner;
    }

    /// Snabbmenyns val följer objektets behörigheter (`GetPlugInNodeTypeExtensionMenus`:
    /// `ConnectAs`, `ConnectWithOptions`, `ConnectWithProtocols`, `AdministrationMenu`, `RebootAll`).
    #[test]
    fn menu_idents_follow_item_rights() {
        let mut f = fixture();
        let kalle = sid_user(DRIFT_SID, &[]);
        let p = f.sec.item_permissions(&f.s.items, f.conn, &kalle);
        assert!(p.read && !p.connect_as && !p.connect_with_options && !p.connect_with_protocols && !p.administration && !p.reboot_all, "{p:?}");
        f.sec.assignments.push(Assignment { item_id: f.folder, group_id: f.drift, ident: CONNECT_AS.into() });
        f.sec.assignments.push(Assignment { item_id: f.folder, group_id: f.drift, ident: ADMINISTRATION_MENU.into() });
        let p = f.sec.item_permissions(&f.s.items, f.conn, &kalle);
        assert!(p.connect_as && p.administration && !p.connect_with_options && !p.reboot_all, "ärvs från mappen: {p:?}");
        f.sec.assignments.push(Assignment { item_id: f.folder, group_id: f.drift, ident: REBOOT_ALL.into() });
        assert!(f.sec.item_permissions(&f.s.items, f.folder, &kalle).reboot_all);
        // Utan läsrätt: inget; administratören och avstängda behörigheter: allt.
        assert!(!f.sec.item_permissions(&f.s.items, f.conn, &sid_user("S-1-5-21-7", &[])).connect_as);
        assert!(f.sec.item_permissions(&f.s.items, f.conn, &standalone("admin")).connect_with_protocols);
        f.sec.settings.activate_permissions = false;
        assert!(f.sec.item_permissions(&f.s.items, f.conn, &kalle).connect_with_options);
    }

    /// `GetPlugInNodeTypeExtensionMenus`: "Connect with multiple options", "Ext. Applications" och
    /// "Sync now" följer objektets `ConnectWithMultipleOptions`, `ConnectExtApp` och `SyncRun`.
    #[test]
    fn multiple_options_ext_app_and_sync_follow_item_rights() {
        let mut f = fixture();
        let kalle = sid_user(DRIFT_SID, &[]);
        let p = f.sec.item_permissions(&f.s.items, f.conn, &kalle);
        assert!(p.read && !p.connect_multiple_options && !p.connect_ext_app && !p.sync_run, "{p:?}");
        f.sec.assignments.push(Assignment { item_id: f.folder, group_id: f.drift, ident: CONNECT_WITH_MULTIPLE_OPTIONS.into() });
        f.sec.assignments.push(Assignment { item_id: f.folder, group_id: f.drift, ident: SYNC_RUN.into() });
        let p = f.sec.item_permissions(&f.s.items, f.conn, &kalle);
        assert!(p.connect_multiple_options && p.sync_run && !p.connect_ext_app, "ärvs från mappen: {p:?}");
        f.sec.assignments.push(Assignment { item_id: f.folder, group_id: f.drift, ident: CONNECT_EXT_APP.into() });
        assert!(f.sec.item_permissions(&f.s.items, f.conn, &kalle).connect_ext_app);
        f.sec.settings.activate_permissions = false;
        let all = f.sec.item_permissions(&f.s.items, f.conn, &kalle);
        assert!(all.connect_multiple_options && all.connect_ext_app && all.sync_run);
    }

    /// `CommonEnvSettings.HideOptionsToShowPwd` (`CustomizeControls`, `GetPlugInNodeTypeExtensionMenus`):
    /// visa och kopiera lösenord är avstängda för alla, även med avstängda behörigheter.
    #[test]
    fn hide_options_to_show_pwd_turns_off_reveal_and_copy() {
        let mut f = fixture();
        f.sec.settings.allow_parsing_public_pwd = true;
        let admin = standalone("admin");
        assert!(f.sec.item_permissions(&f.s.items, f.conn, &admin).reveal_password);
        f.sec.settings.hide_options_to_show_pwd = true;
        let p = f.sec.item_permissions(&f.s.items, f.conn, &admin);
        assert!(!p.reveal_password && !p.copy_password && p.edit, "{p:?}");
        f.sec.settings.activate_permissions = false;
        let p = f.sec.item_permissions(&f.s.items, f.conn, &admin);
        assert!(!p.reveal_password && !p.copy_password, "även utan behörigheter: {p:?}");
        // Blocket: JSON (base64) och äldre XML.
        use base64::Engine as _;
        let json = base64::engine::general_purpose::STANDARD.encode(r#"{"HideOptionsToShowPwd":true,"Other":1}"#);
        assert_eq!(rocket_setting_flag(&json, "HideOptionsToShowPwd"), Some(true));
        assert_eq!(rocket_setting_flag("<CommonEnvSettings><HideOptionsToShowPwd>false</HideOptionsToShowPwd></CommonEnvSettings>", "HideOptionsToShowPwd"), Some(false));
        assert_eq!(rocket_setting_flag(&json, "Saknas"), None);
    }

    fn grant(f: &mut Fixture, item: Uuid, idents: &[&str]) {
        for i in idents {
            f.sec.assignments.push(Assignment { item_id: item, group_id: f.drift, ident: i.to_string() });
        }
    }

    /// Regel 11 — `BaseItemGetAll(@UserId)` (`Items.UserId = @UserId or Items.UserId = Guid.Empty`) och
    /// `CheckAllBaseItemsForSecurity`: ägaren ser sitt privata objekt utan `_Read_`; andra ser det
    /// aldrig, inte ens administratörer eller när behörigheterna är avstängda.
    #[test]
    fn private_items_are_loaded_only_for_their_owner() {
        let mut f = fixture();
        let (_folder, conn) = (f.folder, f.conn);
        let owner = Uuid::new_v4();
        make_private(&mut f, conn, owner);
        let me = CurrentUser { user_id: owner, ..sid_user("S-1-5-21-7", &[]) };
        assert!(f.sec.is_visible(&f.s.items, f.conn, &me), "ägaren ser objektet");
        assert!(f.sec.item_permissions(&f.s.items, f.conn, &me).read);
        let kalle = sid_user(DRIFT_SID, &[]);
        assert!(!f.sec.is_visible(&f.s.items, f.conn, &kalle), "annans privata objekt");
        assert_eq!(f.sec.item_permissions(&f.s.items, f.conn, &kalle), ItemPermissions::default());
        assert!(!f.sec.is_visible(&f.s.items, f.conn, &standalone("admin")), "inte heller för administratören");
        f.sec.settings.activate_permissions = false;
        assert!(!f.sec.is_visible(&f.s.items, f.conn, &kalle), "inte heller utan behörigheter");
        // Privat objekt med tom ägare läses in för alla (bara UserId filtreras).
        make_private(&mut f, conn, Uuid::nil());
        assert!(f.sec.is_visible(&f.s.items, f.conn, &kalle));
        assert!(loaded_for(f.s.item(f.conn).unwrap(), &CurrentUser::default()));
    }

    /// Regel 11 — `XtraTreeBase.NewItemClick` → `CustomPropertiesDialog.LoadData` →
    /// `BaseProperties.SetValues` (skapa): bara `_Private_` ⇒ tvingat privat; `_CreateSubItems_`
    /// utan `_Private_` ⇒ tvingat delat; båda ⇒ valfritt med inloggningsuppgifter privata som standard;
    /// i en privat mapp blir allt privat.
    #[test]
    fn new_item_rights_follow_new_item_click() {
        let mut f = fixture();
        let (folder, _conn) = (f.folder, f.conn);
        let kalle = sid_user(DRIFT_SID, &[]);
        let (conn_t, cred_t) = (NodeType::Connection, NodeType::Credential);
        // Mappen har _Read_ och _Edit_: inget får skapas.
        assert!(!f.sec.new_item_rights(&f.s.items, f.folder, conn_t, &kalle).allowed);
        // Bara _Private_: tvingat privat.
        grant(&mut f, folder, &[PRIVATE]);
        let r = f.sec.new_item_rights(&f.s.items, f.folder, conn_t, &kalle);
        assert_eq!(r, NewItemRights { allowed: true, private_default: true, private_choosable: false, credentials: false });
        assert!(f.sec.new_item_rights(&f.s.items, f.folder, cred_t, &kalle).private_default);
        // _Private_ och _CreateSubItems_: valfritt; anslutningar delade och inloggningsuppgifter privata som standard.
        grant(&mut f, folder, &[CREATE_SUB_ITEMS]);
        let r = f.sec.new_item_rights(&f.s.items, f.folder, conn_t, &kalle);
        assert!(r.allowed && !r.private_default && r.private_choosable, "{r:?}");
        let r = f.sec.new_item_rights(&f.s.items, f.folder, cred_t, &kalle);
        assert!(r.allowed && r.private_default && r.private_choosable, "{r:?}");
        // Bara _CreateSubItems_: tvingat delat (även inloggningsuppgifter).
        f.sec.assignments.retain(|a| a.ident != PRIVATE);
        let r = f.sec.new_item_rights(&f.s.items, f.folder, cred_t, &kalle);
        assert!(r.allowed && !r.private_default && !r.private_choosable, "{r:?}");
        // Privat mapp: allt privat och låst, inloggningskopplingen öppen.
        let owner = Uuid::new_v4();
        make_private(&mut f, folder, owner);
        let me = CurrentUser { user_id: owner, ..kalle.clone() };
        let r = f.sec.new_item_rights(&f.s.items, f.folder, conn_t, &me);
        assert_eq!(r, NewItemRights { allowed: true, private_default: true, private_choosable: false, credentials: true });
        // Administratören: valfritt, inloggningsuppgifter privata som standard.
        let r = f.sec.new_item_rights(&f.s.items, ids::ROOT_CREDENTIALS, cred_t, &standalone("admin"));
        assert_eq!(r, NewItemRights { allowed: true, private_default: true, private_choosable: true, credentials: true });
    }

    /// Regel 11 — `CustomPropertiesDialog.LoadData` (`m_SecurityReadOnly = !_Private_` för privata
    /// objekt) och `LoadProperties` (sidorna är skrivskyddade bara för delade objekt): namn och
    /// beskrivning på ett privat objekt kräver `_Private_`, övriga inställningar inte.
    #[test]
    fn private_item_properties_need_private_ident() {
        let mut f = fixture();
        let (folder, conn) = (f.folder, f.conn);
        let owner = Uuid::new_v4();
        make_private(&mut f, conn, owner);
        let me = CurrentUser { user_id: owner, ..sid_user("S-1-5-21-7", &[]) };
        let p = f.sec.item_permissions(&f.s.items, f.conn, &me);
        assert!(p.edit && !p.properties && p.settings && p.credentials && !p.delete, "{p:?}");
        f.sec.members.push(GroupMember { group_id: f.drift, username: "me".into(), domain: String::new(), sid: "S-1-5-21-7".into(), user_type: UserType::ActiveDirectory });
        grant(&mut f, folder, &[PRIVATE]);
        let p = f.sec.item_permissions(&f.s.items, f.conn, &me);
        assert!(p.properties && p.delete, "{p:?}");
    }

    /// Regel 12 — `CustomPropertiesDialog.LoadProperties`/`TreeList1_SelectionChanged`: att ändra
    /// inloggningskopplingen på ett delat objekt kräver `_Edit_`, `ChangeOfCreds` och
    /// `ChangeOfDefaultCreds`; `_EditPer_` styr personliga värden.
    #[test]
    fn credential_assignment_needs_change_of_creds() {
        let mut f = fixture();
        let (folder, _conn) = (f.folder, f.conn);
        let kalle = sid_user(DRIFT_SID, &[]);
        assert!(!f.sec.item_permissions(&f.s.items, f.conn, &kalle).credentials);
        grant(&mut f, folder, &[CHANGE_OF_CREDS]);
        assert!(!f.sec.item_permissions(&f.s.items, f.conn, &kalle).credentials, "ChangeOfDefaultCreds saknas");
        grant(&mut f, folder, &[CHANGE_OF_DEFAULT_CREDS, EDIT_PERSONAL]);
        let p = f.sec.item_permissions(&f.s.items, f.conn, &kalle);
        assert!(p.credentials && p.edit_personal, "{p:?}");
        // Utan _Edit_ är sidan skrivskyddad ändå.
        f.sec.assignments.retain(|a| a.ident != EDIT);
        assert!(!f.sec.item_permissions(&f.s.items, f.conn, &kalle).credentials);
    }

    /// Regel 12 — `CredentialsPropertiesControls.CustomizeControls`: visa-knappen är på för privata
    /// uppgifter, för delade med global `ShowHidePublicPwd` (och skrivbar sida). Kopiera
    /// (`PlugInBase.GetPlugInNodeTypeExtensionMenus`): privat, eller `AllowParsingPublicPwd` +
    /// `AllowCopyPublicPwd` – även för administratörer.
    #[test]
    fn password_reveal_and_copy_rules() {
        let mut f = fixture();
        let (_folder, conn) = (f.folder, f.conn);
        let kalle = sid_user(DRIFT_SID, &[]);
        let p = f.sec.item_permissions(&f.s.items, f.conn, &kalle);
        assert!(!p.reveal_password && !p.copy_password);
        f.sec.assignments.push(Assignment { item_id: GLOBAL_SECURITY_ITEM, group_id: f.drift, ident: SHOW_HIDE_PUBLIC_PWD.into() });
        f.sec.assignments.push(Assignment { item_id: GLOBAL_SECURITY_ITEM, group_id: f.drift, ident: ALLOW_COPY_PUBLIC_PWD.into() });
        let p = f.sec.item_permissions(&f.s.items, f.conn, &kalle);
        assert!(p.reveal_password && !p.copy_password, "AllowParsingPublicPwd saknas: {p:?}");
        assert!(!f.sec.item_permissions(&f.s.items, f.conn, &standalone("admin")).copy_password, "inte heller administratören");
        f.sec.settings.allow_parsing_public_pwd = true;
        assert!(f.sec.item_permissions(&f.s.items, f.conn, &kalle).copy_password);
        // Privat: alltid.
        let owner = Uuid::new_v4();
        make_private(&mut f, conn, owner);
        f.sec.settings.allow_parsing_public_pwd = false;
        let me = CurrentUser { user_id: owner, ..sid_user("S-1-5-21-7", &[]) };
        let p = f.sec.item_permissions(&f.s.items, f.conn, &me);
        assert!(p.reveal_password && p.copy_password, "{p:?}");
    }

    /// Regel 11 — `BaseProperties.SetValues`/`SimpleButtonConvertToPublic_Click`: ett privat objekt
    /// görs delat med global `AllowPrivateToPublic`, `_CreateSubItems_` på föräldern och en förälder
    /// som inte är privat.
    #[test]
    fn make_public_needs_allow_private_to_public() {
        let mut f = fixture();
        let (folder, conn) = (f.folder, f.conn);
        let owner = Uuid::new_v4();
        make_private(&mut f, conn, owner);
        let me = CurrentUser { user_id: owner, ..sid_user(DRIFT_SID, &[]) };
        assert!(!f.sec.item_permissions(&f.s.items, f.conn, &me).make_public);
        f.sec.assignments.push(Assignment { item_id: GLOBAL_SECURITY_ITEM, group_id: f.drift, ident: ALLOW_PRIVATE_TO_PUBLIC.into() });
        assert!(!f.sec.item_permissions(&f.s.items, f.conn, &me).make_public, "_CreateSubItems_ saknas på mappen");
        grant(&mut f, folder, &[CREATE_SUB_ITEMS]);
        assert!(f.sec.item_permissions(&f.s.items, f.conn, &me).make_public);
        make_private(&mut f, folder, owner);
        assert!(!f.sec.item_permissions(&f.s.items, f.conn, &me).make_public, "privat förälder");
        // Delade objekt kan inte "göras delade".
        assert!(!f.sec.item_permissions(&f.s.items, ids::ROOT_CONNECTIONS, &standalone("admin")).make_public);
    }

    /// Regel 7 — `DataAccessor.CheckAllBaseItemsForSecurity` returnerar bara synliga objekt och bara
    /// de behålls; ett dolt delat objekt har därför inga rättigheter alls, även om
    /// gruppen har t.ex. `_Edit_`/`_Delete_` men inte `_Read_` (fastställt mot en riktig databas).
    #[test]
    fn hidden_items_have_no_rights() {
        let mut f = fixture();
        f.sec.assignments.retain(|a| a.ident != READ);
        f.sec.assignments.push(Assignment { item_id: f.folder, group_id: f.drift, ident: DELETE.into() });
        let kalle = sid_user(DRIFT_SID, &[]);
        assert!(f.sec.effective(&f.s.items, f.folder, &kalle).allows(EDIT), "tilldelningen finns");
        assert!(!f.sec.is_visible(&f.s.items, f.folder, &kalle));
        assert_eq!(f.sec.item_permissions(&f.s.items, f.folder, &kalle), ItemPermissions::default());
        assert_eq!(f.sec.item_permissions(&f.s.items, f.conn, &kalle), ItemPermissions::default());
    }

    /// Regel 2 — `ConsolePrincipal.InitializeSIDs` med `UseWindowsIdentity` → `WindowsIdentity.Groups`:
    /// bara aktiverade grupper, inte "deny only", inloggnings-SID eller integritetsetikett (fastställt
    /// mot en riktig databas med `rocket_permissions_sql`: BUILTIN\Administrators som deny-only och
    /// `S-1-16-8192` gav inget medlemskap).
    #[test]
    fn token_groups_are_filtered_like_windows_identity_groups() {
        let g = |sid: &str, attrs: u32| (sid.to_string(), attrs);
        let groups = [
            g("S-1-16-8192", 0x60),                       // Mandatory Label (SE_GROUP_INTEGRITY[_ENABLED])
            g("S-1-1-0", 0x7),                            // Everyone
            g("S-1-5-114", 0x10),                         // deny only
            g("S-1-5-32-544", 0x10),                      // BUILTIN\Administrators, deny only
            g("S-1-5-32-545", 0x7),                       // BUILTIN\Users
            g("S-1-5-5-0-123456", 0xC000_0007),           // logon-SID
            g("S-1-5-21-1-2-3-1003", 0x7),                // lokal grupp
            g("S-1-5-21-1-2-3-1004", 0x3),                // obligatorisk men inte aktiverad
            g("S-1-1-0", 0x7),                            // dubblett
        ];
        assert_eq!(identity_groups(&groups), vec!["S-1-1-0", "S-1-5-32-545", "S-1-5-21-1-2-3-1003"]);
    }

    /// Regel 2 — utan `UseWindowsIdentity` görs bara en AD-uppslagning: ett lokalt konto får inga
    /// grupper (fastställt mot en riktig miljö), ett domänkonto (Remotish närmar sig AD) bara grupperna i den egna domänen.
    #[test]
    fn without_use_windows_identity_only_ad_groups_count() {
        let token = ["S-1-1-0", "S-1-5-32-545", "S-1-5-21-1-2-3-513", "S-1-5-21-9-9-9-1003", "S-1-5-21-1-2-3-4-5"];
        let user = sid_user("S-1-5-21-1-2-3-1001", &token);
        assert_eq!(user.clone().with_rocket_sid_source(true, false).group_sids, token.to_vec(), "UseWindowsIdentity: tokenets grupper");
        assert_eq!(user.clone().with_rocket_sid_source(false, false).group_sids, vec!["S-1-5-21-1-2-3-513"], "domänkonto: egna domänens grupper");
        assert!(user.clone().with_rocket_sid_source(false, true).group_sids.is_empty(), "lokalt konto: inga grupper");
        let alone = CurrentUser { group_sids: vec!["x".into()], ..standalone("stina") };
        assert_eq!(alone.clone().with_rocket_sid_source(false, true), alone, "fristående inloggning påverkas inte");
    }

    /// Den riktiga processens token: användar-SID finns och inga deny-only-grupper eller etiketter tas med.
    #[cfg(windows)]
    #[test]
    fn windows_user_reads_the_process_token() {
        let u = CurrentUser::windows();
        assert!(u.sid.starts_with("S-1-5-"), "{u:?}");
        assert!(u.group_sids.iter().any(|g| g == "S-1-1-0"), "Everyone saknas: {u:?}");
        assert!(!u.group_sids.iter().any(|g| g.starts_with("S-1-16-")), "integritetsetiketten ska inte med: {u:?}");
    }

    /// Regel 11 — `SqlDataAccessor.InitializeUser` (proceduren `UserGetId`): Windows-användaren hittas
    /// på SID och typ 0, Entra på objekt-id och typ 5, fristående på namn med tom SID och typ 1.
    #[test]
    fn rocket_user_id_from_users_table() {
        let mut sec = Security::default();
        let (win, entra, alone) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
        let row = |id, user_type, name: &str, sid: &str| RocketUser { id, user_type, name: name.into(), domain: "D".into(), sid: sid.into() };
        sec.users = vec![row(win, USER_TYPE_WINDOWS, "kalle", DRIFT_SID), row(entra, USER_TYPE_ENTRA, "eva", "0f0e"), row(alone, USER_TYPE_STANDALONE, "stina", "")];
        assert_eq!(sec.user_id_for(&sid_user(&DRIFT_SID.to_lowercase(), &[])), Some(win));
        assert_eq!(sec.user_id_for(&CurrentUser::entra("eva@contoso.com", "0F0E", Vec::<String>::new())), Some(entra));
        assert_eq!(sec.user_id_for(&standalone("STINA")), Some(alone));
        assert_eq!(sec.user_id_for(&sid_user("S-1-5-21-0", &[])), None);
        assert_eq!(sec.user_id_for(&CurrentUser::default()), None);
    }
}
