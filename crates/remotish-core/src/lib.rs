//! Remotish datamodell.
//!
//! Modellen följer lagringsmodellen i det kompatibla miljöformatet (Rocket-formatet), så att samma
//! miljöer kan läsas och skrivas: ett träd av [`Item`] där varje objekts inställningar ligger i [`PropertyBlock`] identifierade av
//! en "role property"-GUID. Delade poster har `user_id == Uuid::nil()`, personliga poster har
//! användarens id.

pub mod extapp;
pub mod ids;
pub mod item_state;
pub mod laps;
pub mod ops;
pub mod order;
pub mod ping;
pub mod properties;
pub mod rocket_internal;
pub mod rocket_log;
pub mod rocket_native;
pub mod rocket_sync;
pub mod roles;
pub mod secret;
pub mod security;
pub mod settings;
pub mod tree;
pub mod undo;
pub mod wol;

pub use ops::Change;
pub use properties::{Section, UsageRow};
pub use settings::{ConnectionSettings, CredentialSettings};

use serde::{Deserialize, Serialize};
use uuid::Uuid;

pub use tree::{Tree, TreeNode};

/// Typ av datakälla för en miljö. Värdena matchar Rockets `EnvironmentTypes`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum EnvironmentType {
    File = 0,
    Database = 1,
    Http = 2,
}

/// Inloggningssätt mot SQL Server. Värdena matchar Rockets `SqlAuthTypes`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SqlAuthType {
    WindowsAuthentication = 0,
    SqlUsernamePassword = 1,
    AzurePassword = 2,
    AzureIntegrated = 3,
    AzureInteractive = 4,
    AzureSqlPassword = 5,
    AzureManagedIdentity = 6,
    AzureServicePrincipal = 7,
}

impl SqlAuthType {
    pub const ALL: [SqlAuthType; 8] = [
        Self::WindowsAuthentication,
        Self::SqlUsernamePassword,
        Self::AzurePassword,
        Self::AzureIntegrated,
        Self::AzureInteractive,
        Self::AzureSqlPassword,
        Self::AzureManagedIdentity,
        Self::AzureServicePrincipal,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::WindowsAuthentication => "Windows-autentisering",
            Self::SqlUsernamePassword => "SQL-användare och lösenord",
            Self::AzurePassword => "Entra ID-lösenord",
            Self::AzureIntegrated => "Entra ID integrerad",
            Self::AzureInteractive => "Entra ID interaktiv",
            Self::AzureSqlPassword => "Azure SQL-lösenord",
            Self::AzureManagedIdentity => "Entra ID managed identity",
            Self::AzureServicePrincipal => "Entra ID service principal",
        }
    }
}

/// Nodtyp för ett objekt i trädet.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum NodeType {
    Settings,
    FolderConnections,
    Connection,
    Session,
    FolderApplications,
    Application,
    FolderCredentials,
    Credential,
    KeyFile,
    FolderFavorites,
    FavoritesLink,
    FolderLink,
    FolderLayouts,
    Layout,
    FolderViews,
    View,
    /// Okänd nodtyp; GUID:en bevaras så att den kan skrivas tillbaka oförändrad.
    Unknown(Uuid),
}

impl NodeType {
    pub fn from_guid(id: Uuid) -> Self {
        ids::NODE_TYPES
            .iter()
            .find(|(_, g)| *g == id)
            .map(|(t, _)| *t)
            .unwrap_or(NodeType::Unknown(id))
    }

    pub fn guid(self) -> Uuid {
        match self {
            NodeType::Unknown(id) => id,
            t => ids::NODE_TYPES
                .iter()
                .find(|(nt, _)| *nt == t)
                .map(|(_, g)| *g)
                .expect("alla kända nodtyper har en GUID"),
        }
    }

    pub fn is_folder(self) -> bool {
        matches!(
            self,
            NodeType::FolderConnections
                | NodeType::FolderApplications
                | NodeType::FolderCredentials
                | NodeType::FolderFavorites
                | NodeType::FolderLayouts
                | NodeType::FolderViews
        )
    }
}

/// Anslutningsprotokoll. Värden 0–12 är de lagrade värdena i det kompatibla formatet
/// (`ConnectionProtocols`); värden från 100 är Remotish egna tillägg och finns inte i det formatet.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Protocol {
    Rdp,
    Ica,
    Vnc,
    Ssh,
    Telnet,
    Http,
    ExtApp,
    FreeRdp,
    Default,
    VMware,
    Explorer,
    OpenSsh,
    Sftp,
    Serial,
    LocalShell,
    Rlogin,
    Raw,
    TelnetTls,
    Ssh1,
}

impl Protocol {
    pub fn rocket_code(self) -> Option<i32> {
        Some(match self {
            Protocol::Rdp => 0,
            Protocol::Ica => 1,
            Protocol::Vnc => 2,
            Protocol::Ssh => 3,
            Protocol::Telnet => 4,
            Protocol::Http => 5,
            Protocol::ExtApp => 6,
            Protocol::FreeRdp => 7,
            Protocol::Default => 8,
            Protocol::VMware => 9,
            Protocol::Explorer => 10,
            Protocol::OpenSsh => 11,
            Protocol::Sftp => 12,
            _ => return None,
        })
    }

    pub fn from_rocket_code(code: i32) -> Option<Self> {
        Some(match code {
            0 => Protocol::Rdp,
            1 => Protocol::Ica,
            2 => Protocol::Vnc,
            3 => Protocol::Ssh,
            4 => Protocol::Telnet,
            5 => Protocol::Http,
            6 => Protocol::ExtApp,
            7 => Protocol::FreeRdp,
            8 => Protocol::Default,
            9 => Protocol::VMware,
            10 => Protocol::Explorer,
            11 => Protocol::OpenSsh,
            12 => Protocol::Sftp,
            _ => return None,
        })
    }

    /// Standardport för protokollet, om det finns en.
    pub fn default_port(self) -> Option<u16> {
        match self {
            Protocol::Rdp | Protocol::FreeRdp => Some(3389),
            Protocol::Vnc => Some(5900),
            Protocol::Ssh | Protocol::OpenSsh | Protocol::Sftp | Protocol::Ssh1 => Some(22),
            Protocol::Telnet => Some(23),
            Protocol::TelnetTls => Some(992),
            Protocol::Rlogin => Some(513),
            Protocol::Http => Some(443),
            Protocol::Ica => Some(1494),
            _ => None,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Protocol::Rdp => "RDP",
            Protocol::Ica => "ICA",
            Protocol::Vnc => "VNC",
            Protocol::Ssh => "SSH",
            Protocol::Telnet => "Telnet",
            Protocol::Http => "HTTP",
            Protocol::ExtApp => "Extern app",
            Protocol::FreeRdp => "FreeRDP",
            Protocol::Default => "Standard",
            Protocol::VMware => "VMware",
            Protocol::Explorer => "Utforskaren",
            Protocol::OpenSsh => "OpenSSH",
            Protocol::Sftp => "SFTP",
            Protocol::Serial => "Seriell",
            Protocol::LocalShell => "Lokalt skal",
            Protocol::Rlogin => "RLogin",
            Protocol::Raw => "Raw",
            Protocol::TelnetTls => "Telnet/TLS",
            Protocol::Ssh1 => "SSH1",
        }
    }
}

/// En rad i Rockets `Items`-tabell.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Item {
    pub id: Uuid,
    pub parent_id: Uuid,
    /// `Uuid::nil()` för delade objekt.
    pub user_id: Uuid,
    pub node_type: NodeType,
    pub text: String,
    pub description: Option<String>,
    pub image_id: Option<Uuid>,
    pub external_id: Option<String>,
    pub private: bool,
}

impl Item {
    pub fn is_shared(&self) -> bool {
        self.user_id.is_nil()
    }
}

/// Hur ett egenskapsblock används. Matchar Rockets `ItemPropertiesUsage.Usage`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PropertyUsage {
    Invalid,
    Default,
    Inherit,
    Personal,
}

impl PropertyUsage {
    pub fn from_code(code: i32) -> Self {
        match code {
            0 => Self::Default,
            1 => Self::Inherit,
            2 => Self::Personal,
            _ => Self::Invalid,
        }
    }
}

/// En rad i Rockets `ItemProperties`-tabell. `data` bevaras ordagrant.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PropertyBlock {
    pub item_id: Uuid,
    pub user_id: Uuid,
    pub role_property_id: Uuid,
    pub data: String,
}

/// En rad i Rockets `ItemRoles` (`ItemId`, `RoleId`; procedurerna `BaseItemRolesAdd`/`…Remove`, i
/// filmiljön objektets `RoleIds`). Rollen styr vilka egenskapsblock objektet har, t.ex. en synkmapp
/// (se [`roles`] och [`rocket_sync`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ItemRole {
    pub item_id: Uuid,
    pub role_id: Uuid,
}

/// Läsbar sammanfattning av en anslutning, utvunnen ur egenskapsblocken eller en import.
/// Innehåller aldrig lösenord.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ConnectionSummary {
    pub protocol: Option<Protocol>,
    pub host: Option<String>,
    pub port: Option<u16>,
    pub username: Option<String>,
    pub domain: Option<String>,
    pub url: Option<String>,
    /// `PreStartAppId`/`PostStartAppId` i det lagrade formatet.
    #[serde(default)]
    pub pre_start_app: Option<Uuid>,
    #[serde(default)]
    pub post_start_app: Option<Uuid>,
}

/// Allt innehåll i en miljö, inläst i minnet.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Snapshot {
    pub items: Vec<Item>,
    pub properties: Vec<PropertyBlock>,
    /// Remotish-utvunna sammanfattningar per objekt.
    pub summaries: std::collections::HashMap<Uuid, ConnectionSummary>,
    /// Miljöns behörigheter (grupper, medlemmar, tilldelningar), om miljön har sådana.
    #[serde(default)]
    pub security: security::Security,
    /// Alla rader i `ItemPropertiesUsage` (personliga värden och arv, se [`properties`]).
    #[serde(default)]
    pub usage: Vec<UsageRow>,
    /// Miljön är i Rocket-formatet (fil eller databas): när Remotish sparar en anslutning skrivs även
    /// formatets egna block (se [`Snapshot::write_rocket_sections`]).
    #[serde(default)]
    pub rocket_native_blocks: bool,
    /// Objektens roller (Rockets `ItemRoles`).
    #[serde(default)]
    pub roles: Vec<ItemRole>,
    /// Ändringar som ännu inte sparats till lagringen.
    #[serde(skip)]
    pub changes: Vec<Change>,
}

impl Snapshot {
    /// En tom miljö med de rotmappar som det kompatibla formatet förutsätter.
    pub fn with_rocket_roots() -> Self {
        let roots = [
            (ids::ROOT_CONNECTIONS, "Connections", NodeType::FolderConnections),
            (ids::ROOT_CREDENTIALS, "Credentials", NodeType::FolderCredentials),
            (ids::ROOT_APPLICATIONS, "Ext. Applications", NodeType::FolderApplications),
            (ids::ROOT_FAVORITES, "Favorites", NodeType::FolderFavorites),
            (ids::ROOT_LAYOUTS, "Layouts", NodeType::FolderLayouts),
            (ids::ROOT_VIEWS, "Views", NodeType::FolderViews),
        ];
        let mut s = Snapshot::default();
        for (id, text, node_type) in roots {
            let item = Item {
                id,
                parent_id: Uuid::nil(),
                user_id: Uuid::nil(),
                node_type,
                text: text.into(),
                description: None,
                image_id: None,
                external_id: None,
                private: false,
            };
            s.changes.push(Change::UpsertItem(item.clone()));
            s.items.push(item);
        }
        s
    }

    /// Fyller `summaries` för anslutningar som har Remotish-inställningar.
    /// Ett av miljöns inställningsblock på det globala inställningsobjektet (`ids::GLOBAL_SETTINGS_ITEM`,
    /// delad rad), t.ex. `LockStatusSettings` eller `CommonEnvSettings`.
    pub fn environment_block(&self, role_property_id: Uuid) -> Option<&str> {
        self.properties
            .iter()
            .find(|p| p.item_id == ids::GLOBAL_SETTINGS_ITEM && p.user_id.is_nil() && p.role_property_id == role_property_id)
            .map(|p| p.data.as_str())
    }

    /// Läser miljöinställningar som Remotish följer ur miljöns block: `CommonEnvSettings.
    /// HideOptionsToShowPwd` (se [`security::PermissionSettings::hide_options_to_show_pwd`]).
    pub fn refresh_environment_settings(&mut self) {
        let hide = self.environment_block(security::COMMON_ENV_SETTINGS).and_then(|d| security::rocket_setting_flag(d, "HideOptionsToShowPwd")).unwrap_or(false);
        self.security.settings.hide_options_to_show_pwd = hide;
    }

    /// `LockStatusSettings` för miljön (standardvärden utan block).
    pub fn lock_status_settings(&self) -> item_state::LockStatusSettings {
        item_state::lock_status_settings(self.environment_block(item_state::LOCK_STATUS_SETTINGS))
    }

    pub fn refresh_summaries(&mut self) {
        let ids: Vec<Uuid> = self.items.iter().filter(|i| i.node_type == NodeType::Connection).map(|i| i.id).collect();
        for id in ids {
            if let Some(block) = self
                .properties
                .iter()
                .find(|p| p.item_id == id && p.user_id.is_nil() && p.role_property_id == settings::REMOTISH_CONNECTION_BLOCK)
                && let Ok(s) = serde_json::from_str::<ConnectionSettings>(&block.data)
            {
                self.summaries.insert(id, s.summary());
            }
        }
    }

    pub fn tree(&self, user_id: Uuid) -> Tree {
        let mut tree = Tree::build(&self.items, user_id);
        // Mappens ordning (se [`order`]).
        fn arrange(s: &Snapshot, nodes: &mut [TreeNode]) {
            for n in nodes.iter_mut() {
                if n.item.node_type.is_folder() {
                    order::arrange(&mut n.children, &s.folder_order(n.item.id));
                }
                arrange(s, &mut n.children);
            }
        }
        arrange(self, &mut tree.roots);
        // Länkade mappar (`FolderLink` under Favoriter)
        // visar målmappens innehåll.
        fn find(nodes: &[TreeNode], id: Uuid) -> Option<&TreeNode> {
            nodes.iter().find_map(|n| if n.item.id == id { Some(n) } else { find(&n.children, id) })
        }
        fn links(nodes: &[TreeNode], out: &mut Vec<(Uuid, Uuid)>) {
            for n in nodes {
                if n.item.node_type == NodeType::FolderLink
                    && let Some(t) = n.item.external_id.as_deref().and_then(|e| Uuid::parse_str(e).ok())
                {
                    out.push((n.item.id, t));
                }
                links(&n.children, out);
            }
        }
        let mut found = Vec::new();
        links(&tree.roots, &mut found);
        for (link, target) in found {
            let Some(children) = find(&tree.roots, target).map(|t| t.children.clone()) else { continue };
            fn set(nodes: &mut [TreeNode], id: Uuid, children: &[TreeNode]) -> bool {
                for n in nodes.iter_mut() {
                    if n.item.id == id {
                        n.children = children.to_vec();
                        return true;
                    }
                    if set(&mut n.children, id, children) {
                        return true;
                    }
                }
                false
            }
            set(&mut tree.roots, link, &children);
        }
        tree
    }

    /// Mappens ordning (Remotish block [`order::REMOTISH_ORDER_BLOCK`]; utan block alfabetiskt).
    pub fn folder_order(&self, folder: Uuid) -> order::FolderOrder {
        self.properties
            .iter()
            .find(|p| p.item_id == folder && p.user_id.is_nil() && p.role_property_id == order::REMOTISH_ORDER_BLOCK)
            .and_then(|p| serde_json::from_str(&p.data).ok())
            .unwrap_or_default()
    }

    /// Sparar mappens ordning (delad rad).
    pub fn set_folder_order(&mut self, folder: Uuid, value: &order::FolderOrder) {
        let block = PropertyBlock {
            item_id: folder,
            user_id: Uuid::nil(),
            role_property_id: order::REMOTISH_ORDER_BLOCK,
            data: serde_json::to_string(value).unwrap_or_default(),
        };
        self.record(ops::Change::UpsertProperty(block));
    }

    /// Tillämpar en ändring och lägger den i ändringsloggen (t.ex. Ångra).
    pub fn record(&mut self, change: ops::Change) {
        self.apply_change(&change);
        self.changes.push(change);
    }

    /// Trädet som användaren ser enligt miljöns behörigheter:
    /// objekt som inte syns tas bort tillsammans med allt under dem. Utan aktiverade behörigheter
    /// (lokala miljöer, filmiljöer) är det samma som [`Snapshot::tree`].
    pub fn tree_for(&self, user: &security::CurrentUser) -> Tree {
        let mut tree = self.tree(user.user_id);
        if !self.security.settings.activate_permissions {
            return tree;
        }
        fn prune(nodes: &mut Vec<TreeNode>, keep: &dyn Fn(Uuid) -> bool) {
            nodes.retain(|n| keep(n.item.id));
            for n in nodes {
                prune(&mut n.children, keep);
            }
        }
        prune(&mut tree.roots, &|id| self.security.is_visible(&self.items, id, user));
        tree
    }

    pub fn properties_of(&self, item_id: Uuid) -> impl Iterator<Item = &PropertyBlock> {
        self.properties.iter().filter(move |p| p.item_id == item_id)
    }
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("datakällan svarade med fel: {0}")]
    Source(String),
    #[error("ogiltig data: {0}")]
    Invalid(String),
}

pub type Result<T> = std::result::Result<T, Error>;
