//! Miljöns behörigheter i det nya gränssnittet. När miljön har aktiverade behörigheter
//! (`PermissionsSettings.ActivatePermissions`, bara Rocket-databaser) vägrar backenden åtgärder som
//! behörigheterna inte tillåter, och trädet och den globala rättighetslistan talar om för webbvyn
//! vilka knappar och menyrader som ska döljas eller vara avstängda. Lokala miljöer och filmiljöer
//! påverkas inte (användaren av en filmiljö är alltid administratör).
//!
//! Reglerna kommer från `remotish_core::security` (se `ItemPermissions` och `Security::global_rights`).

use crate::commands::Shared;
use crate::controller::{Controller, data_dir};
use remotish_core::security::{self, CurrentUser, ItemPermissions, Rights};
use remotish_core::{NodeType, Snapshot};
use serde::{Deserialize, Serialize};
use std::sync::OnceLock;
use tauri::State;
use uuid::Uuid;

type R<T> = Result<T, String>;

/// Användarens Entra ID-identitet, som användaren själv anger i `desktop-settings.json`
/// (`entraIdentity`): objekt-id och grupper (som Microsoft Graph ger vid Entra-inloggning,
/// `/me/memberOf`); Remotish anropar inte Graph.
#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct EntraIdentity {
    pub user_principal_name: String,
    pub object_id: String,
    /// Objekt-id för de grupper och katalogroller användaren är direkt medlem i.
    pub member_of: Vec<String>,
}

/// Den inloggade Windows-användaren med tokenets grupp-SID:er (hämtas en gång).
fn windows_user() -> &'static CurrentUser {
    static USER: OnceLock<CurrentUser> = OnceLock::new();
    USER.get_or_init(CurrentUser::windows)
}

/// Entra-identiteten ur inställningarna (läses en gång; ändringar gäller efter omstart).
fn entra_identity() -> Option<&'static EntraIdentity> {
    static ENTRA: OnceLock<Option<EntraIdentity>> = OnceLock::new();
    ENTRA.get_or_init(|| crate::prefs::load(&data_dir()).entra_identity.filter(|e| !e.object_id.trim().is_empty())).as_ref()
}

/// Den inloggade användaren: Entra-identiteten om den angetts, annars Windows-användaren,
/// med sitt id i tabellen `Users` om miljön har en sådan rad (ägaren av privata objekt).
pub fn current_user(snapshot: &Snapshot) -> CurrentUser {
    let mut user = match entra_identity() {
        Some(e) => entra_user(e, snapshot.security.settings.use_windows_identity, &windows_user().group_sids),
        // Tokenets grupper används bara med miljöinställningen `UseWindowsIdentity`.
        None => {
            let w = windows_user().clone();
            let local = w.is_local_windows_account();
            w.with_rocket_sid_source(snapshot.security.settings.use_windows_identity, local)
        }
    };
    user.user_id = snapshot.security.user_id_for(&user).unwrap_or_default();
    user
}

/// Argumenten till databasens procedur `UserGetId` vid inloggning (Rockets format):
/// Windows: användarnamnet, datorns DNS-domän (eller `DATORNAMN.domain.local` när datorn
/// inte är med i en domän), typ 0 och användarens SID; Entra: namn och
/// domän ur UPN, typ 5 och objekt-id.
pub fn rocket_login_identity(user: &CurrentUser) -> (String, String, i32, String) {
    if entra_identity().is_some() {
        return (user.username.clone(), user.domain.clone(), security::USER_TYPE_ENTRA, user.sid.clone());
    }
    let machine = std::env::var("COMPUTERNAME").unwrap_or_default();
    let domain = std::env::var("USERDNSDOMAIN")
        .ok()
        .filter(|d| !d.trim().is_empty())
        .map(|d| d.to_lowercase())
        .unwrap_or_else(|| format!("{machine}.domain.local"));
    (user.username.clone(), domain, security::USER_TYPE_WINDOWS, user.sid.clone())
}

/// Entra-användaren, med Windows-tokenets grupper när miljön har `UseWindowsIdentity`.
fn entra_user(e: &EntraIdentity, use_windows_identity: bool, token_groups: &[String]) -> CurrentUser {
    let user = CurrentUser::entra(&e.user_principal_name, &e.object_id, e.member_of.iter().cloned());
    if use_windows_identity { user.with_windows_token_groups(token_groups) } else { user }
}

/// Felmeddelandet när en åtgärd vägras.
pub fn denied(what: &str, ident: &str) -> String {
    format!("Behörighet saknas: du får inte {what} (kräver behörigheten {ident}).")
}

/// Behörighetskontrollerna för en miljö och användare. Allt tillåts när behörigheterna inte är
/// aktiverade i miljön.
pub struct Guard<'a> {
    s: &'a Snapshot,
    user: CurrentUser,
    /// Skrivskyddat läge: allt som ändrar miljön vägras. Gäller medan ändringar från offlinetiden väntar
    /// på synkdialogen (som är modal), så att inget ändras under tiden.
    read_only: bool,
}

/// Felmeddelandet för ändringar medan offlineändringar väntar på synk.
pub const READ_ONLY: &str = "Ändringar från offlinetiden väntar på synk. Synka eller kasta dem först (dialogen Synka offlinedata).";

impl<'a> Guard<'a> {
    pub fn new(s: &'a Snapshot, user: CurrentUser) -> Self {
        Self { s, user, read_only: false }
    }

    /// Skrivskyddat läge (offline): allt som ändrar miljön vägras, läsa och ansluta fungerar.
    pub fn read_only(mut self, read_only: bool) -> Self {
        self.read_only = read_only;
        self
    }

    pub fn is_read_only(&self) -> bool {
        self.read_only
    }

    /// Tar bort alla rättigheter som ändrar miljön (offline).
    fn mask(&self, mut p: ItemPermissions) -> ItemPermissions {
        // `CommonEnvSettings.HideOptionsToShowPwd` gäller även med avstängda behörigheter.
        if self.s.security.settings.hide_options_to_show_pwd {
            p.reveal_password = false;
            p.copy_password = false;
        }
        if self.read_only {
            // Ansluta (även "anslut som"/med alternativ) och administrera ändrar inte miljön.
            ItemPermissions {
                read: p.read,
                reveal_password: p.reveal_password,
                copy_password: p.copy_password,
                connect_as: p.connect_as,
                connect_with_options: p.connect_with_options,
                connect_with_protocols: p.connect_with_protocols,
                administration: p.administration,
                reboot_all: p.reboot_all,
                connect_multiple_options: p.connect_multiple_options,
                connect_ext_app: p.connect_ext_app,
                ..ItemPermissions::default()
            }
        } else {
            p
        }
    }

    /// Vägrar ändringar när miljön är öppen offline.
    pub fn require_writable(&self) -> R<()> {
        if self.read_only { Err(READ_ONLY.into()) } else { Ok(()) }
    }

    /// Har användaren en behörighet som kontrolleras per objekt (t.ex. `ConnectAll` för
    /// "Anslut alla")? Privata objekt är undantagna som i trädet.
    pub fn item_allows(&self, id: Uuid, ident: &str) -> bool {
        let t = self.target(id);
        if !self.active() {
            return true;
        }
        if self.s.item(t).is_some_and(|i| i.private) {
            return self.item(t).read;
        }
        self.item(t).read && self.s.security.effective(&self.s.items, t, &self.user).allows(ident)
    }

    pub fn active(&self) -> bool {
        self.s.security.settings.activate_permissions
    }

    pub fn user(&self) -> &CurrentUser {
        &self.user
    }

    /// Rättigheterna på ett objekt.
    pub fn item(&self, id: Uuid) -> ItemPermissions {
        if !self.active() {
            return self.mask(ItemPermissions::ALL);
        }
        self.mask(self.s.security.item_permissions(&self.s.items, id, &self.user))
    }

    pub fn global(&self) -> Rights {
        self.s.security.global_rights(&self.user)
    }

    fn text(&self, id: Uuid) -> String {
        self.s.item(id).map(|i| format!("”{}”", i.text)).unwrap_or_else(|| "objektet".into())
    }

    /// Favoritlänkar kontrolleras mot sitt mål.
    fn target(&self, id: Uuid) -> Uuid {
        self.s.resolve_link(id).filter(|t| self.s.item(*t).is_some()).unwrap_or(id)
    }

    /// Objektet syns för användaren (krävs för att ansluta och lägga till som favorit).
    pub fn require_read(&self, id: Uuid, what: &str) -> R<()> {
        if self.item(id).read { Ok(()) } else { Err(denied(&format!("{what} {}", self.text(id)), security::READ)) }
    }

    /// Byta namn eller ändra egenskaper (`_Edit_`).
    pub fn require_edit(&self, id: Uuid, what: &str) -> R<()> {
        self.require_writable()?;
        let t = self.target(id);
        if self.item(t).edit { Ok(()) } else { Err(denied(&format!("{what} {}", self.text(t)), security::EDIT)) }
    }

    pub fn require_delete(&self, id: Uuid) -> R<()> {
        self.require_writable()?;
        if self.rights_for_tree(id).delete {
            return Ok(());
        }
        let private = self.s.item(id).is_some_and(|i| i.private);
        Err(denied(&format!("ta bort {}", self.text(id)), if private { security::PRIVATE } else { security::DELETE }))
    }

    /// Skapa ett objekt i mappen `parent`: `_CreateSubItems_`, eller bara `_Private_` (då blir
    /// objektet privat), eller en privat mapp (`XtraTreeBase.TreeList_SelectionChanged` → `NewEnabled`).
    pub fn require_create(&self, parent: Uuid) -> R<()> {
        self.require_writable()?;
        if !self.active() || self.new_item(parent, NodeType::FolderConnections).allowed {
            return Ok(());
        }
        Err(denied(&format!("skapa objekt i {}", self.text(parent)), security::CREATE_SUB_ITEMS))
    }

    /// Rättigheterna för ett nytt objekt i mappen (privat/delat, inloggningskoppling).
    pub fn new_item(&self, parent: Uuid, node_type: NodeType) -> security::NewItemRights {
        if self.read_only {
            return security::NewItemRights { allowed: false, private_default: false, private_choosable: false, credentials: false };
        }
        if !self.active() {
            return security::NewItemRights { allowed: true, private_default: false, private_choosable: true, credentials: true };
        }
        self.s.security.new_item_rights(&self.s.items, parent, node_type, &self.user)
    }

    /// Avgör om ett nytt objekt ska bli privat.
    /// `requested` är användarens val; det gäller bara när valet är fritt. Privata objekt finns bara
    /// i Rocket-databaser (`private_available`); med avstängda behörigheter blir objektet privat
    /// bara om användaren valt det.
    pub fn decide_private(&self, parent: Uuid, node_type: NodeType, requested: Option<bool>, private_available: bool) -> R<bool> {
        if !private_available {
            return match requested {
                Some(true) => Err("Privata objekt finns bara i Rocket-databaser.".into()),
                _ => Ok(false),
            };
        }
        let r = self.new_item(parent, node_type);
        if !r.allowed {
            return Err(denied(&format!("skapa objekt i {}", self.text(parent)), security::CREATE_SUB_ITEMS));
        }
        match requested {
            Some(v) if r.private_choosable => Ok(v),
            Some(v) if v != r.private_default => Err(if r.private_default {
                format!(
                    "Behörighet saknas: i {} får du bara skapa privata objekt (kräver {} för delade objekt).",
                    self.text(parent),
                    security::CREATE_SUB_ITEMS
                )
            } else {
                denied(&format!("skapa privata objekt i {}", self.text(parent)), security::PRIVATE)
            }),
            _ => Ok(r.private_default),
        }
    }

    /// Spela in en grafisk session (`ConnectionControl.FixAdminMenu`: global `RecordVideos`).
    pub fn may_record(&self) -> bool {
        self.global().allows(security::RECORD_VIDEOS)
    }

    /// Flytta (dra och släpp eller klipp ut/klistra in): objektet ska få redigeras och målet ta
    /// emot objekt (`TreeList_BeforeDragNode`, `TreeList_DragOver`).
    pub fn require_move(&self, id: Uuid, parent: Uuid) -> R<()> {
        self.require_writable()?;
        if !self.item(id).edit {
            return Err(denied(&format!("flytta {}", self.text(id)), security::EDIT));
        }
        if !self.item(parent).drop_target {
            return Err(denied(&format!("flytta objekt till {}", self.text(parent)), security::CREATE_SUB_ITEMS));
        }
        Ok(())
    }

    /// Import till anslutningsträdet: den globala `ExportImport` och rätt att skapa objekt i
    /// rotmappen där importmappen hamnar.
    pub fn require_import(&self) -> R<()> {
        self.require_global(security::EXPORT_IMPORT, "importera")?;
        self.require_create(remotish_core::ids::ROOT_CONNECTIONS)
    }

    pub fn require_global(&self, ident: &str, what: &str) -> R<()> {
        if self.global().allows(ident) { Ok(()) } else { Err(denied(what, ident)) }
    }

    /// `SecurityItemIsAllowedForIdent(objekt, "_Read_")`: effektiv `_Read_` (eller avstängt/admin).
    fn allows_read(&self, id: Uuid) -> bool {
        self.s.security.effective(&self.s.items, id, &self.user).allows(security::READ)
    }

    /// En delad inloggningsuppgift som användaren inte får läsa används inte vid anslutning
    /// (den nollställs då vid anslutning).
    pub fn credential_usable(&self, cred: Uuid) -> bool {
        match self.s.item(cred) {
            None => true,
            // Andras privata uppgifter är aldrig inlästa.
            Some(i) if self.active() && !security::loaded_for(i, &self.user) => false,
            Some(i) => i.private || self.allows_read(cred),
        }
    }

    /// Ett externt program (även program före anslutningen) kräver `_Read_` (`ExtAppManager.Start`).
    pub fn require_app(&self, app: Uuid) -> R<()> {
        if self.allows_read(app) { Ok(()) } else { Err(denied(&format!("starta programmet {}", self.text(app)), security::READ)) }
    }

    /// Rättigheterna för ett objekt i trädet, som webbvyn använder för att dölja eller stänga av
    /// menyrader och knappar. Favoriter visar målets rättighet att redigera, och mappar under
    /// Favoriter får alltid tas bort (`IsDeleteAllowed`).
    pub fn rights_for_tree(&self, id: Uuid) -> ItemPermissions {
        let mut p = self.item(id);
        let t = self.target(id);
        if t != id {
            let target = self.item(t);
            p.edit = target.edit;
            // Favoriter ansluts och administreras med målets behörigheter.
            p.connect_as = target.connect_as;
            p.connect_with_options = target.connect_with_options;
            p.connect_with_protocols = target.connect_with_protocols;
            p.administration = target.administration;
            p.connect_multiple_options = target.connect_multiple_options;
            p.connect_ext_app = target.connect_ext_app;
        }
        if !self.read_only && self.s.item(id).is_some_and(|i| i.node_type == NodeType::FolderFavorites && !i.parent_id.is_nil()) {
            p.delete = true;
        }
        p
    }
}

impl Controller {
    /// Kontrollerna för den aktuella miljön och användaren.
    pub fn guard(&self) -> Guard<'_> {
        Guard::new(&self.snapshot, current_user(&self.snapshot)).read_only(self.offline_sync.is_some())
    }

    /// Vägrar ändringar när miljön är öppen offline.
    pub fn require_writable(&self) -> R<()> {
        self.guard().require_writable()
    }

    pub fn require_read(&self, id: Uuid, what: &str) -> R<()> {
        self.guard().require_read(id, what)
    }
    pub fn require_edit(&self, id: Uuid, what: &str) -> R<()> {
        self.guard().require_edit(id, what)
    }
    pub fn require_delete(&self, id: Uuid) -> R<()> {
        self.guard().require_delete(id)
    }
    pub fn require_create(&self, parent: Uuid) -> R<()> {
        self.guard().require_create(parent)
    }

    /// Privata objekt kan bara skapas i Rocket-databaser.
    pub fn private_available(&self) -> bool {
        matches!(self.backend, crate::controller::Backend::RocketSql { .. } | crate::controller::Backend::RocketSqlOffline { .. })
    }

    /// Den inloggades `UserId` i databasens `Users`. Saknas raden registreras användaren med
    /// proceduren `UserGetId` (som vid varje inloggning) och läggs till i modellen.
    pub fn rocket_user_id(&mut self) -> R<Uuid> {
        let user = current_user(&self.snapshot);
        if !user.user_id.is_nil() {
            return Ok(user.user_id);
        }
        if self.is_offline() {
            return Err("Du är inte registrerad i Rocket-databasen ännu, och det går inte offline. Återanslut och försök igen.".into());
        }
        let crate::controller::Backend::RocketSql { store, .. } = &self.backend else {
            return Err("Privata objekt finns bara i Rocket-databaser.".into());
        };
        if user.sid.trim().is_empty() {
            return Err("Kunde inte avgöra din identitet (SID) för ett privat objekt.".into());
        }
        let (name, domain, user_type, sid) = rocket_login_identity(&user);
        let store = store.clone();
        let row = self
            .runtime
            .block_on(async move { store.lock().await.ensure_user(&name, &domain, user_type, &sid).await })
            .map_err(|e| format!("Kunde inte registrera dig i Rocket-databasen: {e}"))?;
        let id = row.id;
        self.snapshot.security.users.push(row);
        Ok(id)
    }

    /// Ägaren för ett nytt objekt som ska bli privat (hämtas innan objektet skapas, så att ett fel
    /// inte lämnar ett halvfärdigt objekt).
    pub fn new_item_owner(&mut self, private: bool) -> R<Option<Uuid>> {
        if private { self.rocket_user_id().map(Some) } else { Ok(None) }
    }
    pub fn require_move(&self, id: Uuid, parent: Uuid) -> R<()> {
        self.guard().require_move(id, parent)
    }
    pub fn require_import(&self) -> R<()> {
        // Import är avstängd offline.
        if self.is_offline() {
            return Err("Import är avstängd offline. Återanslut till databasen först.".into());
        }
        self.guard().require_import()
    }
    pub fn require_global(&self, ident: &str, what: &str) -> R<()> {
        self.guard().require_global(ident, what)
    }
    pub fn require_app(&self, app: Uuid) -> R<()> {
        self.guard().require_app(app)
    }
    pub fn credential_usable(&self, cred: Uuid) -> bool {
        self.guard().credential_usable(cred)
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GlobalRightsDto {
    /// Behörigheterna är aktiverade i miljön.
    pub active: bool,
    pub admin: bool,
    /// Varje global behörighet (`SecurityIdents`) och om användaren har den.
    pub idents: std::collections::BTreeMap<String, bool>,
    pub quick_connect: bool,
    pub move_items: bool,
    pub copy_items: bool,
    pub export_import: bool,
    pub record_videos: bool,
    /// Någon av loggvyerna får läsas (loggar finns bara i Rocket-databaser).
    pub logs: bool,
    /// Miljöhanteraren (`EnvironmentManagerRead`): listan över Rocket-miljöer på datorn.
    pub environment_manager: bool,
    /// Privata objekt finns i miljön (Rocket-databas).
    pub private_items: bool,
    /// Redigera flera objekt samtidigt (den globala `AllowMultiEdit`).
    pub multi_edit: bool,
    /// Skapa portabel version (den globala `PortableVersion`).
    pub portable_version: bool,
    /// Växla till offline (den globala `OfflineMode`).
    pub offline_mode: bool,
    /// Miljön är skrivskyddad (offlineändringar väntar på synk).
    pub read_only: bool,
    /// Vem behörigheterna gäller (namn och SID), för felsökning.
    pub user: String,
}

pub fn global_rights_dto(g: &Guard) -> GlobalRightsDto {
    let r = g.global();
    let user = g.user();
    GlobalRightsDto {
        active: g.active(),
        admin: matches!(r, Rights::Admin),
        idents: security::GLOBAL_IDENTS.iter().map(|(i, _)| (i.to_string(), r.allows(i))).collect(),
        quick_connect: r.allows(security::QUICK_CONNECT),
        move_items: r.allows(security::MOVE_ITEMS),
        copy_items: r.allows(security::COPY_ITEMS),
        export_import: r.allows(security::EXPORT_IMPORT),
        record_videos: r.allows(security::RECORD_VIDEOS),
        logs: security::LOG_TYPES.iter().any(|(_, _, i)| r.allows(i)),
        environment_manager: r.allows(security::ENVIRONMENT_MANAGER_READ),
        private_items: false,
        multi_edit: r.allows(security::ALLOW_MULTI_EDIT),
        portable_version: r.allows(security::PORTABLE_VERSION),
        offline_mode: r.allows(security::OFFLINE_MODE),
        read_only: g.is_read_only(),
        user: format!("{}\\{} ({})", user.domain, user.username, user.sid),
    }
}

/// Användarens globala rättigheter i den öppna miljön (snabbanslutning, flytta, import …).
#[tauri::command]
pub fn rights_global(state: State<Shared>) -> GlobalRightsDto {
    let c = state.lock();
    let mut dto = global_rights_dto(&c.guard());
    dto.private_items = c.private_available();
    dto.logs &= c.private_available();
    dto
}

#[cfg(test)]
mod tests {
    use super::*;
    use remotish_core::security::{Assignment, GroupMember, PermissionSettings, SecurityGroup, SecurityUsage, USAGE_OWN, UserType};
    use remotish_core::{ConnectionSettings, ids};

    const ME: &str = "S-1-5-21-1-2-3-1001";

    struct Env {
        s: Snapshot,
        open: Uuid,
        readonly: Uuid,
        conn: Uuid,
        hidden: Uuid,
        cred: Uuid,
    }

    /// Connections → Öppen (alla rättigheter), Läs (bara `_Read_`, med en anslutning), Dold (inget).
    /// Gruppen har också `QuickConnect` globalt.
    fn env() -> Env {
        let mut s = Snapshot::with_rocket_roots();
        let open = s.add_folder(ids::ROOT_CONNECTIONS, "Öppen").unwrap();
        let readonly = s.add_folder(ids::ROOT_CONNECTIONS, "Läs").unwrap();
        let conn = s.add_connection(readonly, "srv", &ConnectionSettings { host: "srv".into(), ..Default::default() }).unwrap();
        let hidden = s.add_folder(ids::ROOT_CONNECTIONS, "Dold").unwrap();
        let cred = s.add_credential(ids::ROOT_CREDENTIALS, "konto", &Default::default()).unwrap();
        let g = Uuid::new_v4();
        let sec = &mut s.security;
        sec.groups.push(SecurityGroup { id: g, name: "Test".into(), description: String::new() });
        sec.members.push(GroupMember { group_id: g, username: "me".into(), domain: "D".into(), sid: ME.into(), user_type: UserType::ActiveDirectory });
        for (item, idents) in [(open, &["_Read_", "_Edit_", "_Delete_", "_CreateSubItems_"][..]), (readonly, &["_Read_"][..]), (security::GLOBAL_SECURITY_ITEM, &["QuickConnect"][..])] {
            for i in idents {
                sec.assignments.push(Assignment { item_id: item, group_id: g, ident: i.to_string() });
            }
            sec.usage.push(SecurityUsage { item_id: item, user_id: Uuid::nil(), usage: USAGE_OWN });
        }
        // Rotmapparna och "Dold" har egna (tomma) behörigheter.
        for item in [hidden, ids::ROOT_CONNECTIONS, ids::ROOT_CREDENTIALS] {
            sec.usage.push(SecurityUsage { item_id: item, user_id: Uuid::nil(), usage: USAGE_OWN });
        }
        sec.settings = PermissionSettings { activate_permissions: true, show_root_items: true, ..Default::default() };
        Env { s, open, readonly, conn, hidden, cred }
    }

    fn me() -> CurrentUser {
        CurrentUser { username: "me".into(), domain: "D".into(), sid: ME.into(), ..Default::default() }
    }

    #[test]
    fn read_only_item_can_be_connected_but_not_changed() {
        let e = env();
        let g = Guard::new(&e.s, me());
        assert!(g.require_read(e.conn, "ansluta till").is_ok());
        let err = g.require_edit(e.conn, "byta namn på").unwrap_err();
        assert!(err.starts_with("Behörighet saknas: du får inte byta namn på ”srv”") && err.contains("_Edit_"), "{err}");
        assert!(g.require_delete(e.conn).unwrap_err().contains("_Delete_"));
        assert!(g.require_create(e.readonly).unwrap_err().contains("_CreateSubItems_"));
        assert!(g.require_move(e.conn, e.open).unwrap_err().contains("_Edit_"), "källan kräver _Edit_");
        let r = g.rights_for_tree(e.conn);
        assert!(r.read && !r.edit && !r.delete && !r.create);
    }

    #[test]
    fn hidden_folder_refuses_everything_and_open_folder_allows_all() {
        let e = env();
        let g = Guard::new(&e.s, me());
        assert!(g.require_read(e.hidden, "ansluta till").unwrap_err().contains("_Read_"));
        assert!(g.require_create(e.hidden).is_err());
        assert!(g.require_create(e.open).is_ok() && g.require_edit(e.open, "ändra").is_ok() && g.require_delete(e.open).is_ok());
        // Den öppna mappen får dras (_Edit_), men inte släppas i den skrivskyddade (_CreateSubItems_ saknas där).
        assert!(g.require_move(e.open, e.readonly).unwrap_err().contains("_CreateSubItems_"));
        // Rötter kan aldrig tas bort.
        assert!(g.require_delete(ids::ROOT_CONNECTIONS).is_err());
    }

    #[test]
    fn global_rights_and_shared_credentials() {
        let mut e = env();
        let g = Guard::new(&e.s, me());
        assert!(g.require_global(security::QUICK_CONNECT, "använda snabbanslutning").is_ok());
        let err = g.require_global(security::EXPORT_IMPORT, "importera").unwrap_err();
        assert_eq!(err, "Behörighet saknas: du får inte importera (kräver behörigheten ExportImport).");
        assert!(g.require_import().is_err());
        let dto = global_rights_dto(&g);
        assert!(dto.active && !dto.admin && dto.quick_connect && !dto.move_items && dto.idents["QuickConnect"] && !dto.idents["ExportImport"]);
        // Delad inloggningsuppgift utan _Read_ används inte; privat används alltid.
        assert!(!g.credential_usable(e.cred));
        assert!(g.require_app(e.cred).is_err());
        let i = e.s.items.iter().position(|i| i.id == e.cred).unwrap();
        e.s.items[i].private = true;
        assert!(Guard::new(&e.s, me()).credential_usable(e.cred));
    }

    /// Lokala miljöer och filmiljöer (behörigheter inte aktiverade) beter sig som förut.
    #[test]
    fn inactive_permissions_allow_everything() {
        let mut e = env();
        e.s.security.settings.activate_permissions = false;
        let g = Guard::new(&e.s, CurrentUser::default());
        assert_eq!(g.item(e.hidden), ItemPermissions::ALL);
        assert!(g.require_global(security::QUICK_CONNECT, "x").is_ok() && g.require_import().is_ok() && g.credential_usable(e.cred));
        assert!(g.require_create(e.readonly).is_ok() && g.require_delete(e.conn).is_ok() && g.require_app(e.cred).is_ok());
        let dto = global_rights_dto(&g);
        assert!(!dto.active && dto.idents.values().all(|v| *v));
    }

    #[test]
    fn entra_identity_from_settings() {
        let p: crate::prefs::Prefs =
            serde_json::from_str(r#"{"entraIdentity":{"userPrincipalName":"eva@contoso.com","objectId":"0f0e","memberOf":["g1","g2"]}}"#).unwrap();
        let e = p.entra_identity.unwrap();
        let u = entra_user(&e, false, &["S-1-5-32-545".into()]);
        assert_eq!((u.username.as_str(), u.domain.as_str(), u.sid.as_str()), ("eva", "contoso.com", "0f0e"));
        assert_eq!(u.group_sids, vec!["g1", "g2"]);
        let w = entra_user(&e, true, &["S-1-5-32-545".into()]);
        assert_eq!(w.group_sids, vec!["g1", "g2", "S-1-5-32-545"], "UseWindowsIdentity lägger till tokenets grupper");
        let none: crate::prefs::Prefs = serde_json::from_str("{}").unwrap();
        assert!(none.entra_identity.is_none());
    }

    fn grant(e: &mut Env, item: Uuid, ident: &str) {
        let g = e.s.security.groups[0].id;
        e.s.security.assignments.push(Assignment { item_id: item, group_id: g, ident: ident.into() });
    }

    /// Nya objekt: med bara `_Private_` i mappen får objekt skapas
    /// men blir tvingat privata; ett begärt delat objekt vägras. Utan Rocket-databas finns inga
    /// privata objekt, och med avstängda behörigheter gäller användarens val.
    #[test]
    fn new_items_become_private() {
        let mut e = env();
        let g = Guard::new(&e.s, me());
        assert!(g.require_create(e.readonly).is_err());
        assert!(g.decide_private(e.readonly, NodeType::Connection, None, true).unwrap_err().contains("_CreateSubItems_"));
        let ro = e.readonly;
        grant(&mut e, ro, security::PRIVATE);
        let g = Guard::new(&e.s, me());
        assert!(g.require_create(e.readonly).is_ok(), "bara _Private_ räcker för att skapa");
        assert_eq!(g.decide_private(e.readonly, NodeType::Connection, None, true), Ok(true));
        assert_eq!(g.decide_private(e.readonly, NodeType::Connection, Some(true), true), Ok(true));
        let err = g.decide_private(e.readonly, NodeType::Connection, Some(false), true).unwrap_err();
        assert!(err.contains("bara skapa privata objekt") && err.contains("_CreateSubItems_"), "{err}");
        // Öppen: _CreateSubItems_ utan _Private_ ⇒ delat, privat vägras.
        assert_eq!(g.decide_private(e.open, NodeType::Credential, None, true), Ok(false));
        assert!(g.decide_private(e.open, NodeType::Credential, Some(true), true).unwrap_err().contains("_Private_"));
        // Ingen Rocket-databas: aldrig privat.
        assert_eq!(g.decide_private(e.open, NodeType::Credential, None, false), Ok(false));
        assert!(g.decide_private(e.open, NodeType::Credential, Some(true), false).is_err());
        // Avstängda behörigheter: användarens val (standard delat).
        e.s.security.settings.activate_permissions = false;
        let g = Guard::new(&e.s, me());
        assert_eq!(g.decide_private(e.hidden, NodeType::Connection, None, true), Ok(false));
        assert_eq!(g.decide_private(e.hidden, NodeType::Connection, Some(true), true), Ok(true));
    }

    /// Inspelning kräver den globala `RecordVideos`; loggar och
    /// miljöhanteraren sina läsbehörigheter.
    #[test]
    fn recording_logs_and_environment_manager_are_global_rights() {
        let mut e = env();
        let dto = global_rights_dto(&Guard::new(&e.s, me()));
        assert!(!Guard::new(&e.s, me()).may_record() && !dto.record_videos && !dto.logs && !dto.environment_manager);
        for i in [security::RECORD_VIDEOS, security::CONNECTION_HISTORY_READ, security::ENVIRONMENT_MANAGER_READ] {
            grant(&mut e, security::GLOBAL_SECURITY_ITEM, i);
        }
        let g = Guard::new(&e.s, me());
        let dto = global_rights_dto(&g);
        assert!(g.may_record() && dto.record_videos && dto.logs && dto.environment_manager);
        assert!(g.require_global(security::ENVIRONMENT_MANAGER_READ, "använda miljöhanteraren").is_ok());
    }

    /// Skrivskyddat (offlineändringar väntar på synk): läsa, ansluta och visa lösenord fungerar, allt som
    /// ändrar miljön vägras – även när behörigheterna är avstängda.
    #[test]
    fn read_only_guard_refuses_changes() {
        let mut e = env();
        for active in [true, false] {
            e.s.security.settings.activate_permissions = active;
            let g = Guard::new(&e.s, me()).read_only(true);
            let r = g.rights_for_tree(e.open);
            assert!(r.read && !r.edit && !r.delete && !r.create && !r.drop_target && !r.properties && !r.settings, "{r:?}");
            assert!(g.require_read(e.conn, "ansluta till").is_ok(), "ansluta fungerar offline");
            for err in [g.require_edit(e.open, "ändra").unwrap_err(), g.require_delete(e.open).unwrap_err(), g.require_create(e.open).unwrap_err(), g.require_move(e.open, e.open).unwrap_err()] {
                assert_eq!(err, READ_ONLY);
            }
            assert!(!g.new_item(e.open, NodeType::Connection).allowed);
            assert!(global_rights_dto(&g).read_only);
        }
        // Utan skrivskydd: oförändrat.
        e.s.security.settings.activate_permissions = false;
        assert!(Guard::new(&e.s, me()).require_edit(e.open, "ändra").is_ok());
    }

    /// `ConnectAll` kontrolleras per objekt; avstängda behörigheter tillåter allt.
    #[test]
    fn connect_all_is_checked_per_item() {
        let mut e = env();
        let g = Guard::new(&e.s, me());
        assert!(!g.item_allows(e.conn, security::CONNECT_ALL), "bara _Read_ på mappen");
        assert!(!g.item_allows(e.hidden, security::CONNECT_ALL));
        let ro = e.readonly;
        grant(&mut e, ro, security::CONNECT_ALL);
        assert!(Guard::new(&e.s, me()).item_allows(e.conn, security::CONNECT_ALL), "ärvs från mappen");
        e.s.security.settings.activate_permissions = false;
        assert!(Guard::new(&e.s, me()).item_allows(e.hidden, security::CONNECT_ALL));
    }

    /// Privata objekt syns bara för ägaren, vars id hittas i tabellen `Users` på SID.
    #[test]
    fn owner_resolved_from_users_table() {
        let mut e = env();
        let owner = Uuid::new_v4();
        e.s.security.users.push(security::RocketUser { id: owner, user_type: security::USER_TYPE_WINDOWS, name: "me".into(), domain: "d".into(), sid: ME.into() });
        assert_eq!(e.s.security.user_id_for(&me()), Some(owner));
        let i = e.s.items.iter().position(|i| i.id == e.cred).unwrap();
        e.s.items[i].private = true;
        e.s.items[i].user_id = owner;
        let mine = CurrentUser { user_id: owner, ..me() };
        let g = Guard::new(&e.s, mine.clone());
        let r = g.rights_for_tree(e.cred);
        assert!(r.read && r.reveal_password && r.copy_password && !r.delete, "{r:?}");
        assert!(g.credential_usable(e.cred));
        assert!(!Guard::new(&e.s, me()).item(e.cred).read, "utan ägar-id syns objektet inte");
        assert!(!Guard::new(&e.s, me()).credential_usable(e.cred), "och används inte vid anslutning");
        assert!(e.s.tree_for(&mine).find(e.cred).is_some() && e.s.tree_for(&me()).find(e.cred).is_none());
    }
}
