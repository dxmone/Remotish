//! Personliga värden och arv av egenskapsblock (tabellen `ItemPropertiesUsage` i det kompatibla
//! miljöformatet). Reglerna nedan är formatets, så att samma miljö ger samma värden oavsett vilket
//! program som läser den:
//!
//! * Varje blocktyp har en tillåten användning (`PropertiesAllowedUsageTypes`, per block): `Default` 0,
//!   `DefaultInherit` 1, `DefaultInheritPersonal` 2, `DefaultPersonal` 3, `Personal` 4.
//!   `ConnectionProperties` och `ExtAppProperties` är bara standard, `CredAssignment`,
//!   `ConnectionPrePostApp`, `BaseDisplay` och protokollblocken (`SSH_Connection`, `Telnet_Connection`,
//!   `SFTP_Connection`, `OpenSSH_Connection`, `VNC_*`) tillåter standard, ärvt och personligt,
//!   `CredentialProperties` standard och personligt, `FolderConnection`, `AutoRecording`, `BaseRoles`
//!   och `BaseSecurity` standard och ärvt.
//! * Användningen läses per objekt och block: den gemensamma raden
//!   (`UserId` nil) går före användarens egen rad.
//! * Effektiva data går igenom objektets rader för blocket (bara delade och användarens egna läses
//!   in, `PropertiesGetByList(@UserId)`):
//!   utan användningsrad tas användarens rad om blocket tillåter `Personal`/`DefaultPersonal` och den
//!   delade raden om blocket tillåter standard; `Default` (0) tar den delade raden, `Personal` (2)
//!   användarens rad och `Inherit` (1) samma block på föräldern (rekursivt), eller inget om föräldern
//!   saknas eller är roten. Hittas ingen rad blir resultatet tomt, alltså blockets standardvärden – även
//!   när användningen är personlig men inga personliga värden sparats, eller när objektet ärver men
//!   själv saknar rader för blocket.
//! * Egenskapsdialogen: knapparna Standard/Ärvd/Personlig skriver användarens egen användningsrad
//!   (för `BaseSecurity` den gemensamma). Rutan "använd för alla" (kräver `SetUseForAll` och ett block
//!   som inte är `Default`) skriver den gemensamma raden; urkryssad tas den bort. Ärvda värden visas
//!   skrivskyddade, standardvärden kräver `_Edit_` och personliga `_EditPer_` (privata objekt
//!   undantagna).
//!
//! Remotish lagrar sina inställningar i ett eget block ([`REMOTISH_CONNECTION_BLOCK`]) som innehåller
//! alla fält. Varje del av det ([`Section`]) motsvarar ett block i Rocket-formatet och löses upp med
//! användningen för det blocket, så att samma val gäller oavsett vilket program som läser miljön:
//! inloggningen följer
//! `CredAssignment`, protokollinställningarna protokollets block och programmen före/efter
//! `ConnectionPrePostApp`. Målet (protokoll, värd, port, URL) följer `ConnectionProperties` och är
//! därför alltid gemensamt.

use crate::settings::{ConnectionSettings, CredentialSettings, REMOTISH_CONNECTION_BLOCK};
use crate::{Change, Error, Item, NodeType, PropertyBlock, PropertyUsage, Protocol, Result, Snapshot};
use serde::{Deserialize, Serialize};
use uuid::{Uuid, uuid};

/// Block-GUID:er i det kompatibla formatet (`NodeRolePropertyIds`).
pub mod blocks {
    use uuid::{Uuid, uuid};
    pub const CONNECTION_PROPERTIES: Uuid = uuid!("ECBEDED6-E62E-452C-84B7-697D5834D53D");
    pub const CREDENTIAL_PROPERTIES: Uuid = uuid!("5B5AA970-E8EA-4162-BECE-6A366E150C92");
    pub const EXTAPP_PROPERTIES: Uuid = uuid!("B7B483E8-7407-4A28-8B67-E72CF57AD7BC");
    pub const FOLDER_CONNECTION: Uuid = uuid!("0D6B6153-0174-4B41-B18D-6DA6E63614C2");
    pub const BASE_DISPLAY: Uuid = uuid!("CE36404D-A563-4258-8CBE-3CC7A23E8194");
    pub const AUTO_RECORDING: Uuid = uuid!("FCCDE0AD-62C0-40B3-B487-A74A410185F3");
    pub const BASE_ROLES: Uuid = uuid!("74F13BFD-E521-4B73-B943-8CE892EC287A");
    pub const CONNECTION_PRE_POST_APP: Uuid = uuid!("335C0E02-612D-4FB7-8B1D-FB9EDFB96335");
    pub const ITEM_ADD_CUSTOM_FIELDS: Uuid = uuid!("C6466B94-EB28-4009-9B0C-9780084A7D33");
    pub const CRED_ASSIGNMENT: Uuid = uuid!("DE830943-8687-4C45-AADE-1FC83C5BEDB6");
    pub const RDP_CONNECTION: Uuid = uuid!("C86F7236-CAF8-46C9-8CE8-5752993E1746");
    pub const FREERDP_CONNECTION: Uuid = uuid!("6A2B8C1E-3F4D-4A2B-9E5C-1D2F3A4B5C6D");
    /// FreeRDP:s övriga block (`PlugInFreeRDP.DataObjects.FreeRdpExperienceProperties`,
    /// `FreeRdpLocalResourcesProperties`, `FreeRdpStartProgramProperties`, `FreeRdpGatewayProperties`).
    pub const FREERDP_EXPERIENCE: Uuid = uuid!("7B3C9D2F-4A5E-4B3C-8F6D-2E3F4B5C6D7E");
    pub const FREERDP_RESOURCES: Uuid = uuid!("8C4DAE30-5B6F-4C4D-907E-3F4A5C6D7E8F");
    pub const FREERDP_PROGRAM: Uuid = uuid!("9D5EBF41-6C70-4D5E-A18F-405B6D7E8FA0");
    pub const FREERDP_GATEWAY: Uuid = uuid!("AE6FC052-7D81-4E6F-B29A-516C7E8FA9B1");
    pub const SFTP_CONNECTION: Uuid = uuid!("3C7D5F2A-8B1E-4A6C-9D0F-2E4B7C8A1D5F");
    pub const SSH_CONNECTION: Uuid = uuid!("1B44BCDD-AB0B-4CA2-BE24-937729BB1842");
    pub const OPENSSH_CONNECTION: Uuid = uuid!("3B1B1C84-9D23-4556-9B3B-8C4599A0F612");
    pub const TELNET_CONNECTION: Uuid = uuid!("23797310-F1E5-49DD-AF87-9A34681C3BFD");
    pub const VNC_CONNECTION: Uuid = uuid!("8EFCF313-3093-4534-9BA4-B33255B97DB7");
    pub const BASE_SECURITY: Uuid = uuid!("AC6BCB25-281B-4304-AF85-0583CF7F689C");
    pub const RDP_EXPERIENCE: Uuid = uuid!("F5162146-15CF-466F-8F49-CA8D34E6F693");
    pub const RDP_RESOURCES: Uuid = uuid!("A0AD0593-DF13-43A5-B02B-4C73915BCC9A");
    pub const RDP_PROGRAM: Uuid = uuid!("BD19E6AF-A5E3-4E82-977B-689036428385");
    pub const RDP_GATEWAY: Uuid = uuid!("403C2495-5673-46C6-9FD4-3A25F4D68669");
    pub const RDP_SEND_KEYS: Uuid = uuid!("D487574D-A71C-4686-8B2F-D39CA5800452");
    pub const RDP_LAPS: Uuid = uuid!("B11033FB-8067-4CE5-839B-606B463968F8");
    pub const VNC_EXPERIENCE: Uuid = uuid!("14048347-BFDE-47B8-9A15-5DD901967FF4");
    pub const VNC_RESOURCES: Uuid = uuid!("4EE72D25-564B-4FDE-A078-9EFD6D7CC5F1");
    /// Nyckelfilens block (`PlugInSSHTelnet.DataObjects.KeyFileProperties`) på `KeyFile`-objekt.
    pub const KEY_FILE_PROPERTIES: Uuid = uuid!("ADEC8EB8-5907-441D-A5DF-69B7C72BDBA9");
}

/// Remotish-protokoll utan Rocket-block (lokalt skal, seriell, Raw …) får ett eget användningsblock.
pub const REMOTISH_PROTOCOL_SECTION: Uuid = uuid!("5A3C1E2B-7F40-4D2B-9B61-52454D4F5410");

/// Formatets `PropertiesAllowedUsageTypes`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AllowedUsage {
    Default,
    DefaultInherit,
    DefaultInheritPersonal,
    DefaultPersonal,
    Personal,
}

impl AllowedUsage {
    pub fn code(self) -> i32 {
        match self {
            Self::Default => 0,
            Self::DefaultInherit => 1,
            Self::DefaultInheritPersonal => 2,
            Self::DefaultPersonal => 3,
            Self::Personal => 4,
        }
    }

    /// Valen i egenskapsdialogen (`CustomPropertiesDialog.SetUsageComboContent`). Personligt för
    /// block som bara tillåter personligt erbjuds bara i databasmiljöer.
    pub fn offers(self, usage: PropertyUsage, database: bool) -> bool {
        match usage {
            PropertyUsage::Default => self != Self::Personal,
            PropertyUsage::Inherit => matches!(self, Self::DefaultInherit | Self::DefaultInheritPersonal),
            PropertyUsage::Personal => matches!(self, Self::DefaultInheritPersonal | Self::DefaultPersonal) || (self == Self::Personal && database),
            PropertyUsage::Invalid => false,
        }
    }

    /// Multi-Edit hoppar över användningar som blocket inte tillåter
    /// (`CustomPropertiesDialog.SaveMultiEditData`: `Default` aldrig, `DefaultInherit` inte personligt,
    /// `Personal` inte standard eller ärvt).
    pub fn multi_edit_accepts(self, usage: PropertyUsage) -> bool {
        match self {
            Self::Default => false,
            Self::DefaultInherit => usage != PropertyUsage::Personal,
            Self::Personal => !matches!(usage, PropertyUsage::Inherit | PropertyUsage::Default),
            _ => true,
        }
    }
}

/// Tillåten användning per block. Remotish egna block för protokoll utan motsvarighet i
/// Rocket-formatet tillåter allt som protokollblocken. Alla sju RDP-block och FreeRDP:s fem block
/// (`FreeRDP_Connection`, `FreeRDP_Experience`, `FreeRDP_Resources`, `FreeRDP_Program` och
/// `FreeRDP_Gateway`) är `DefaultInheritPersonal` (2).
pub fn allowed_usage(role: Uuid) -> Option<AllowedUsage> {
    use AllowedUsage::*;
    use blocks::*;
    Some(match role {
        CONNECTION_PROPERTIES | EXTAPP_PROPERTIES => Default,
        FOLDER_CONNECTION | AUTO_RECORDING | BASE_ROLES | BASE_SECURITY => DefaultInherit,
        BASE_DISPLAY | CONNECTION_PRE_POST_APP | ITEM_ADD_CUSTOM_FIELDS | CRED_ASSIGNMENT | SSH_CONNECTION | TELNET_CONNECTION
        | SFTP_CONNECTION | OPENSSH_CONNECTION | VNC_CONNECTION | RDP_CONNECTION | FREERDP_CONNECTION | REMOTISH_PROTOCOL_SECTION
        | RDP_EXPERIENCE | RDP_RESOURCES | RDP_PROGRAM | RDP_GATEWAY | RDP_SEND_KEYS | RDP_LAPS | VNC_EXPERIENCE | VNC_RESOURCES
        | FREERDP_EXPERIENCE | FREERDP_RESOURCES | FREERDP_PROGRAM | FREERDP_GATEWAY => {
            DefaultInheritPersonal
        }
        CREDENTIAL_PROPERTIES | KEY_FILE_PROPERTIES => DefaultPersonal,
        _ => return None,
    })
}

/// En rad i `ItemPropertiesUsage`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsageRow {
    pub item_id: Uuid,
    /// nil = gemensam rad ("för alla användare"), annars användarens egen.
    pub user_id: Uuid,
    pub role_property_id: Uuid,
    pub usage: i32,
}

impl PropertyUsage {
    pub fn code(self) -> i32 {
        match self {
            Self::Invalid => -1,
            Self::Default => 0,
            Self::Inherit => 1,
            Self::Personal => 2,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Invalid => "Ingen",
            Self::Default => "Standard",
            Self::Inherit => "Ärvd",
            Self::Personal => "Personlig",
        }
    }
}

/// Var ett blocks effektiva data kom ifrån.
#[derive(Debug, Clone, PartialEq)]
pub struct Resolved<'a> {
    pub block: &'a PropertyBlock,
    /// Objekten som ärvdes igenom; tomt om blocket hör till objektet självt.
    pub inherited_via: Vec<Uuid>,
}

/// Del av Remotish anslutningsblock och Rocket-blocket vars användning den följer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Section {
    /// Protokoll, värd, port och URL (`ConnectionProperties`, alltid standard).
    Connection,
    /// Användare, domän och inloggningsuppgift (`CredAssignment`).
    Credentials,
    /// Protokollinställningar: terminal, inloggningsåtgärder, tangenter, SSH-nyckel, hopp-värd,
    /// portforwards, RDP, seriell port och skal (protokollets block).
    Protocol,
    /// Program före och efter anslutningen (`ConnectionPrePostApp`).
    Apps,
}

impl Section {
    pub const ALL: [Section; 4] = [Section::Connection, Section::Credentials, Section::Protocol, Section::Apps];
    /// Delarna som kan vara personliga eller ärvas.
    pub const VARIABLE: [Section; 3] = [Section::Credentials, Section::Protocol, Section::Apps];

    pub fn label(self) -> &'static str {
        match self {
            Section::Connection => "Mål",
            Section::Credentials => "Inloggning",
            Section::Protocol => "Protokollinställningar",
            Section::Apps => "Program före/efter",
        }
    }

    /// Rocket-blocket vars användning delen följer.
    pub fn usage_role(self, protocol: Protocol) -> Uuid {
        use blocks::*;
        match self {
            Section::Connection => CONNECTION_PROPERTIES,
            Section::Credentials => CRED_ASSIGNMENT,
            Section::Apps => CONNECTION_PRE_POST_APP,
            Section::Protocol => match protocol {
                Protocol::Ssh | Protocol::Ssh1 => SSH_CONNECTION,
                Protocol::OpenSsh => OPENSSH_CONNECTION,
                Protocol::Sftp => SFTP_CONNECTION,
                Protocol::Telnet | Protocol::TelnetTls => TELNET_CONNECTION,
                Protocol::Rdp => RDP_CONNECTION,
                Protocol::FreeRdp => FREERDP_CONNECTION,
                Protocol::Vnc => VNC_CONNECTION,
                _ => REMOTISH_PROTOCOL_SECTION,
            },
        }
    }

    pub fn allowed(self, protocol: Protocol) -> AllowedUsage {
        allowed_usage(self.usage_role(protocol)).unwrap_or(AllowedUsage::Default)
    }

    /// Kopierar delens fält från `from` till `to`.
    pub fn copy(self, from: &ConnectionSettings, to: &mut ConnectionSettings) {
        match self {
            Section::Connection => {
                to.protocol = from.protocol;
                to.host = from.host.clone();
                to.port = from.port;
                to.url = from.url.clone();
                to.ip_address = from.ip_address.clone();
                to.mac_address = from.mac_address.clone();
                to.custom1 = from.custom1.clone();
                to.custom2 = from.custom2.clone();
                to.custom3 = from.custom3.clone();
            }
            Section::Credentials => {
                to.username = from.username.clone();
                to.domain = from.domain.clone();
                to.credential_id = from.credential_id;
                to.sso = from.sso;
                to.rocket_inline_credential = from.rocket_inline_credential;
            }
            Section::Protocol => {
                to.identity_file = from.identity_file.clone();
                to.jump_host = from.jump_host;
                to.port_forwards = from.port_forwards.clone();
                to.terminal = from.terminal.clone();
                to.serial = from.serial.clone();
                to.shell_path = from.shell_path.clone();
                to.shell_args = from.shell_args.clone();
                to.rdp = from.rdp.clone();
                to.ssh = from.ssh.clone();
                to.logon_actions = from.logon_actions.clone();
                to.logon = from.logon.clone();
            }
            Section::Apps => {
                to.pre_start_app = from.pre_start_app;
                to.post_start_app = from.post_start_app;
            }
        }
    }

    /// Har `a` och `b` samma värden i delen?
    pub fn same(self, a: &ConnectionSettings, b: &ConnectionSettings) -> bool {
        let mut x = b.clone();
        self.copy(a, &mut x);
        &x == b
    }
}

/// Var en del av inställningarna kommer ifrån (för redigeraren).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SectionSource {
    pub section: Section,
    pub label: &'static str,
    /// Rocket-blocket vars användning gäller.
    pub role: Uuid,
    /// Effektiv användning (gemensam rad före egen rad); `None` = ingen rad (blockets standard).
    pub usage: Option<i32>,
    /// Den gemensamma raden ("för alla användare"), om den finns.
    pub shared_usage: Option<i32>,
    /// Användarens egen rad, om den finns.
    pub personal_usage: Option<i32>,
    pub allowed: i32,
    /// Värdena kom från användarens personliga block.
    pub personal: bool,
    /// Objektet värdena ärvdes från (mappen), om de ärvdes.
    pub inherited_from: Option<Uuid>,
    /// Inga sparade värden hittades (Rocket använder då blockets standardvärden).
    pub defaults: bool,
}

/// Effektiva inställningar för en anslutning och var varje del kommer ifrån.
#[derive(Debug, Clone, PartialEq)]
pub struct Effective {
    pub settings: ConnectionSettings,
    pub sections: Vec<SectionSource>,
}

impl Snapshot {
    /// En exakt rad i `ItemPropertiesUsage`.
    pub fn usage_row(&self, item: Uuid, role: Uuid, user_id: Uuid) -> Option<&UsageRow> {
        self.usage.iter().find(|u| u.item_id == item && u.role_property_id == role && u.user_id == user_id)
    }

    /// Blockets användning för objektet: den gemensamma raden
    /// går före användarens egen.
    pub fn usage_of(&self, item: Uuid, role: Uuid, user: Uuid) -> Option<PropertyUsage> {
        self.usage_row(item, role, Uuid::nil())
            .or_else(|| (!user.is_nil()).then(|| self.usage_row(item, role, user)).flatten())
            .map(|u| PropertyUsage::from_code(u.usage))
    }

    /// Effektiva data för ett block.
    pub fn resolve_block(&self, item: Uuid, role: Uuid, user: Uuid) -> Option<Resolved<'_>> {
        self.resolve_with(item, role, role, user)
    }

    /// Som [`Snapshot::resolve_block`], men data ur blocket `data_role` och användningen för
    /// `usage_role` (Remotish anslutningsblock följer Rocket-blockens användning per del).
    pub fn resolve_with(&self, item: Uuid, data_role: Uuid, usage_role: Uuid, user: Uuid) -> Option<Resolved<'_>> {
        self.resolve_any(item, &[data_role], usage_role, user)
    }

    /// Som [`Snapshot::resolve_with`], men ett objekts rader för delen är raderna i något av blocken
    /// `data_roles` (Remotish anslutningsblock och Rockets eget block för delen). Finns båda för samma
    /// användare väljs det som står först i listan.
    pub fn resolve_any(&self, item: Uuid, data_roles: &[Uuid], usage_role: Uuid, user: Uuid) -> Option<Resolved<'_>> {
        let mut via = Vec::new();
        let mut current = item;
        let rank = |p: &PropertyBlock| data_roles.iter().position(|r| *r == p.role_property_id).unwrap_or(usize::MAX);
        for _ in 0..64 {
            let mut rows: Vec<&PropertyBlock> = self
                .properties
                .iter()
                .filter(|p| p.item_id == current && data_roles.contains(&p.role_property_id) && (p.user_id.is_nil() || (!user.is_nil() && p.user_id == user)))
                .collect();
            rows.sort_by_key(|p| (!p.user_id.is_nil(), rank(p)));
            let usage = self.usage_of(current, usage_role, user);
            let mut next = None;
            for row in rows {
                let mine = !user.is_nil() && row.user_id == user;
                match usage {
                    None => {
                        let Some(a) = allowed_usage(usage_role) else { continue };
                        if matches!(a, AllowedUsage::Personal | AllowedUsage::DefaultPersonal) && mine {
                            return Some(Resolved { block: row, inherited_via: via });
                        }
                        if a != AllowedUsage::Personal && row.user_id.is_nil() {
                            return Some(Resolved { block: row, inherited_via: via });
                        }
                    }
                    Some(PropertyUsage::Default) if row.user_id.is_nil() => return Some(Resolved { block: row, inherited_via: via }),
                    Some(PropertyUsage::Personal) if mine => return Some(Resolved { block: row, inherited_via: via }),
                    Some(PropertyUsage::Inherit) => {
                        let it = self.item(current)?;
                        if it.parent_id.is_nil() || it.parent_id == current {
                            return None;
                        }
                        self.item(it.parent_id)?;
                        next = Some(it.parent_id);
                        break;
                    }
                    _ => {}
                }
            }
            let parent = next?;
            via.push(parent);
            current = parent;
        }
        None
    }

    /// Remotish anslutningsblock för en viss användare (nil = det delade), exakt rad.
    pub fn remotish_connection_block(&self, item: Uuid, user_id: Uuid) -> Option<ConnectionSettings> {
        let b = self.properties.iter().find(|p| p.item_id == item && p.user_id == user_id && p.role_property_id == REMOTISH_CONNECTION_BLOCK)?;
        serde_json::from_str(&b.data).ok()
    }

    fn has_remotish_block(&self, item: Uuid) -> bool {
        self.properties.iter().any(|p| p.item_id == item && p.role_property_id == REMOTISH_CONNECTION_BLOCK)
    }

    /// Effektiva inställningar för en anslutning eller anslutningsmapp och användare. Varje del
    /// ([`Section`]) löses upp med användningen för sitt Rocket-block; målet är alltid det delade.
    ///
    /// Ett objekts rader för en del är både Remotish anslutningsblock och Rockets eget block för delen
    /// (`CredAssignment`, protokollblocket, `ConnectionPrePostApp`), så att en anslutning som bara är
    /// inställd i Rocket – med personliga eller ärvda värden – får Rockets värden. Finns båda för samma
    /// användare gäller Remotish block. För ett objekt utan Remotish-block där Rocket varken har rader
    /// eller användning för delen behålls det som utvunnits ur Rockets övriga block.
    pub fn effective_connection(&self, id: Uuid, user: Uuid) -> Option<Effective> {
        let item = self.item(id)?;
        let folder = item.node_type == NodeType::FolderConnections;
        let has_block = self.has_remotish_block(id);
        let mut base = match self.connection_settings(id) {
            Some(s) => s,
            None if folder => ConnectionSettings::default(),
            None => return None,
        };
        if !has_block && let Some(cp) = self.rocket_block(id, blocks::CONNECTION_PROPERTIES, Uuid::nil()) {
            // Porten i målet; protokollblockets port (personlig eller ärvd) gäller annars.
            base.port = crate::rocket_native::connection_base(&cp).port;
        }
        let protocol = base.protocol;
        let dest_port = base.port;
        let row = |role: Uuid, u: Uuid| self.usage_row(id, role, u).map(|r| r.usage);
        let mut sections = Vec::new();
        let mut out = base.clone();
        let mut protocol_from_remotish = false;
        for sec in Section::ALL {
            let role = sec.usage_role(protocol);
            let mut src = SectionSource {
                section: sec,
                label: sec.label(),
                role,
                usage: self.usage_of(id, role, user).map(PropertyUsage::code),
                shared_usage: row(role, Uuid::nil()),
                personal_usage: if user.is_nil() { None } else { row(role, user) },
                allowed: sec.allowed(protocol).code(),
                personal: false,
                inherited_from: None,
                defaults: false,
            };
            if sec == Section::Connection {
                sections.push(src);
                continue;
            }
            let native = crate::rocket_native::native_role(role);
            let roles: Vec<Uuid> = std::iter::once(REMOTISH_CONNECTION_BLOCK).chain(native).collect();
            let rocket_silent = !has_block && src.usage.is_none() && !self.properties.iter().any(|p| p.item_id == id && roles.contains(&p.role_property_id));
            if rocket_silent {
                sections.push(src);
                continue;
            }
            match self.resolve_any(id, &roles, role, user) {
                Some(r) => {
                    if r.block.role_property_id == REMOTISH_CONNECTION_BLOCK {
                        protocol_from_remotish |= sec == Section::Protocol;
                        if let Ok(data) = serde_json::from_str::<ConnectionSettings>(&r.block.data) {
                            sec.copy(&data, &mut out);
                        }
                        // Porten hör till målet i Remotish men till protokollblocket i Rocket: saknar målet
                        // port gäller Rockets protokollblock (löst för användaren).
                        if sec == Section::Protocol
                            && out.port.is_none()
                            && let Some(n) = native
                            && let Some(nr) = self.resolve_block(id, n, user)
                            && let Some(m) = crate::rocket_native::decode(&nr.block.data)
                        {
                            out.port = crate::rocket_native::port(&m, "Port");
                        }
                    } else if let Some(m) = crate::rocket_native::decode(&r.block.data) {
                        // Rockets block: delens övriga fält får standardvärden.
                        sec.copy(&ConnectionSettings::default(), &mut out);
                        crate::rocket_native::apply_block(r.block.role_property_id, &m, dest_port, &mut out);
                    }
                    src.personal = !r.block.user_id.is_nil();
                    src.inherited_from = r.inherited_via.last().copied();
                }
                None => {
                    // Rocket: tomt block ⇒ blockets standardvärden.
                    sec.copy(&ConnectionSettings::default(), &mut out);
                    src.defaults = true;
                }
            }
            sections.push(src);
        }
        // Rockets övriga block för protokollet (visning, RDP-upplevelse, resurser, gateway) löses upp
        // vart och ett med sin egen användning när protokollinställningarna inte kommer från Remotish block.
        if !protocol_from_remotish {
            for aux in crate::rocket_native::aux_roles(protocol) {
                if let Some(r) = self.resolve_block(id, *aux, user)
                    && let Some(m) = crate::rocket_native::decode(&r.block.data)
                {
                    crate::rocket_native::apply_aux(*aux, &m, &mut out);
                }
            }
        }
        Some(Effective { settings: out, sections })
    }

    /// Porten i målet: Remotish delade block, annars `Destination` i Rockets `ConnectionProperties`.
    fn destination_port(&self, id: Uuid) -> Option<u16> {
        match self.remotish_connection_block(id, Uuid::nil()) {
            Some(b) => b.port,
            None => self.rocket_block(id, blocks::CONNECTION_PROPERTIES, Uuid::nil()).and_then(|cp| crate::rocket_native::connection_base(&cp).port),
        }
    }

    /// Ett av Rockets egna block, avkodat (exakt rad).
    pub fn rocket_block(&self, item: Uuid, role: Uuid, user_id: Uuid) -> Option<serde_json::Map<String, serde_json::Value>> {
        let b = self.properties.iter().find(|p| p.item_id == item && p.user_id == user_id && p.role_property_id == role)?;
        crate::rocket_native::decode(&b.data)
    }

    /// Inställningarna i objektets egna Rocket-rader för en användare (nil = de delade), utan arv
    /// och användning: utgångspunkten när Remotish skapar sitt block för ett objekt som hittills bara
    /// funnits i Rocket, så att Rockets värden inte går förlorade.
    pub fn rocket_own_settings(&self, id: Uuid, user_id: Uuid) -> Option<ConnectionSettings> {
        let mut s = self.connection_settings(id)?;
        if let Some(cp) = self.rocket_block(id, blocks::CONNECTION_PROPERTIES, Uuid::nil()) {
            s.port = crate::rocket_native::connection_base(&cp).port;
        }
        let dest_port = s.port;
        for sec in Section::VARIABLE {
            let Some(role) = crate::rocket_native::native_role(sec.usage_role(s.protocol)) else { continue };
            if let Some(m) = self.rocket_block(id, role, user_id) {
                sec.copy(&ConnectionSettings::default(), &mut s);
                // Protokollblockets port stannar i Rockets block (den kan vara personlig eller ärvd).
                crate::rocket_native::apply_block(role, &m, dest_port, &mut s);
                s.port = dest_port;
            }
        }
        for aux in crate::rocket_native::aux_roles(s.protocol) {
            if let Some(m) = self.rocket_block(id, *aux, user_id) {
                crate::rocket_native::apply_aux(*aux, &m, &mut s);
            }
        }
        Some(s)
    }

    /// Effektiv inloggningsuppgift för en användare: Remotish block, annars Rockets
    /// `CredentialProperties` löst med Rockets regler (standard och personligt; utan användningsrad
    /// gäller den delade raden, som står först i Rockets lista). Rockets lösenord läses inte.
    pub fn effective_credential(&self, id: Uuid, user: Uuid) -> Option<CredentialSettings> {
        let r = self.resolve_any(id, &[crate::settings::REMOTISH_CREDENTIAL_BLOCK, blocks::CREDENTIAL_PROPERTIES], blocks::CREDENTIAL_PROPERTIES, user);
        match r {
            Some(r) if r.block.role_property_id == crate::settings::REMOTISH_CREDENTIAL_BLOCK => serde_json::from_str(&r.block.data).ok(),
            Some(r) => crate::rocket_native::decode(&r.block.data).map(|m| crate::rocket_native::credential(&m)),
            None => self.credential_settings(id),
        }
    }


    /// Nyckelfilen för en OpenSSH- eller SFTP-anslutning enligt formatets block: blockets `KeyFileId`; saknas det och är den kopplade
    /// inloggningen själv ett `KeyFile`-objekt används det, och är den en inloggningsuppgift används en
    /// nyckelfil i samma mapp. Nyckelfilens `KeyFileProperties` löses upp för användaren (standard och
    /// personligt, som `CredentialProperties`).
    ///
    /// Remotish egen SSH-klient (protokollet SSH, som i formatet lagras som en PuTTY-anslutning utan
    /// nyckelfil) använder en nyckelfil bara när den är vald uttryckligen (`KeyFileId` i Remotish block).
    pub fn key_file_for(&self, s: &ConnectionSettings, user: Uuid) -> Option<(Uuid, crate::rocket_native::KeyFile)> {
        if matches!(s.protocol, Protocol::Ssh | Protocol::Ssh1) && s.ssh.key_file_id.is_some() {
            let id = s.ssh.key_file_id?;
            self.item(id).filter(|i| i.node_type == NodeType::KeyFile)?;
            let r = self.resolve_block(id, blocks::KEY_FILE_PROPERTIES, user)?;
            return Some((id, crate::rocket_native::key_file(&crate::rocket_native::decode(&r.block.data)?)));
        }
        if !matches!(s.protocol, Protocol::OpenSsh | Protocol::Sftp) {
            return None;
        }
        let id = s.ssh.key_file_id.or_else(|| {
            let cred = self.item(s.credential_id?)?;
            match cred.node_type {
                NodeType::KeyFile => Some(cred.id),
                NodeType::Credential => self.items.iter().find(|i| i.node_type == NodeType::KeyFile && i.parent_id == cred.parent_id).map(|i| i.id),
                _ => None,
            }
        })?;
        self.item(id).filter(|i| i.node_type == NodeType::KeyFile)?;
        let r = self.resolve_block(id, blocks::KEY_FILE_PROPERTIES, user)?;
        let m = crate::rocket_native::decode(&r.block.data)?;
        Some((id, crate::rocket_native::key_file(&m)))
    }
    /// Var redigerade värden för en del sparas, enligt den effektiva användningen: standard → det
    /// delade blocket (`Some(nil)`), personligt → användarens block, ärvt → ingenstans (`None`).
    pub fn section_target(&self, id: Uuid, section: Section, protocol: Protocol, user: Uuid) -> Option<Uuid> {
        if section == Section::Connection {
            return Some(Uuid::nil());
        }
        let role = section.usage_role(protocol);
        match self.usage_of(id, role, user) {
            Some(PropertyUsage::Inherit) => None,
            Some(PropertyUsage::Personal) if !user.is_nil() => Some(user),
            None if section.allowed(protocol) == AllowedUsage::Personal && !user.is_nil() => Some(user),
            _ => Some(Uuid::nil()),
        }
    }

    /// Delarna som ändras när `edited` sparas för objektet och vart de skrivs. Ärvda delar som
    /// ändrats ger ett fel (de visas skrivskyddade).
    pub fn plan_connection_save(&self, id: Uuid, user: Uuid, edited: &ConnectionSettings) -> Result<Vec<(Section, Uuid)>> {
        let current = match self.effective_connection(id, user) {
            Some(e) => e.settings,
            None => return Ok(Section::ALL.iter().map(|s| (*s, Uuid::nil())).collect()),
        };
        let protocol = current.protocol;
        let mut plan = Vec::new();
        for sec in Section::ALL {
            if sec.same(edited, &current) {
                continue;
            }
            match self.section_target(id, sec, protocol, user) {
                Some(t) => plan.push((sec, t)),
                None => return Err(Error::Invalid(format!("{} ärvs från mappen och kan inte ändras här", sec.label()))),
            }
        }
        Ok(plan)
    }

    /// Sparar delarna enligt planen. Ett personligt block som inte finns skapas med de effektiva
    /// värdena som utgångspunkt.
    pub fn apply_connection_save(&mut self, id: Uuid, user: Uuid, edited: &ConnectionSettings, plan: &[(Section, Uuid)]) -> Result<()> {
        if self.item(id).is_none() {
            return Err(Error::Invalid("objektet finns inte".into()));
        }
        let effective = self.effective_connection(id, user).map(|e| e.settings).unwrap_or_else(|| edited.clone());
        let mut targets: Vec<Uuid> = plan.iter().map(|(_, t)| *t).collect();
        targets.sort();
        targets.dedup();
        for target in targets {
            let mut block = match self.remotish_connection_block(id, target) {
                Some(b) => b,
                // Objektet har bara funnits i Rocket: utgå från Rockets egna rader, så att inget går förlorat.
                None if target.is_nil() => self.rocket_own_settings(id, Uuid::nil()).unwrap_or_else(|| edited.clone()),
                None => effective.clone(),
            };
            for (sec, t) in plan {
                if *t == target {
                    sec.copy(edited, &mut block);
                    // En port som bara kom från Rockets protokollblock bakas inte in i målet.
                    if *sec == Section::Connection && edited.port.is_some() && edited.port == effective.port && self.destination_port(id).is_none() {
                        block.port = None;
                    }
                }
            }
            if target.is_nil() {
                self.set_connection_settings(id, &block)?;
            } else {
                // Ett personligt block bär samma mål som det delade (målet är alltid gemensamt).
                if let Some(shared) = self.remotish_connection_block(id, Uuid::nil()) {
                    Section::Connection.copy(&shared, &mut block);
                }
                self.set_connection_block_for(id, target, &block)?;
            }
        }
        self.write_rocket_sections(id, edited, plan);
        Ok(())
    }

    /// Skriver delarnas värden även i Rockets egna block (bara i Rocket-miljöer, se
    /// [`Snapshot::rocket_native_blocks`]), till samma rad som Remotish block för delen (delad eller
    /// användarens): inloggningen i `CredAssignment`, protokollinställningarna i protokollets block
    /// (`SSH_Connection`, `Telnet_Connection`, `SFTP_Connection`, `OpenSSH_Connection`,
    /// `RDP_Connection`, `FreeRDP_Connection`, `VNC_Connection`) och programmen i
    /// `ConnectionPrePostApp`. Befintliga block är grunden (okända fält bevaras, äldre XML-block lämnas
    /// orörda) och inga lösenord skrivs. Målets port speglas i det delade protokollblocket, så att
    /// Rockets klienter (som får `Destination` och blockets port var för sig) använder samma port.
    pub fn write_rocket_sections(&mut self, id: Uuid, s: &ConnectionSettings, plan: &[(Section, Uuid)]) {
        if !self.rocket_native_blocks {
            return;
        }
        let dest_port = self.destination_port(id);
        let protocol_role = crate::rocket_native::native_role(Section::Protocol.usage_role(s.protocol));
        for (sec, target) in plan {
            let (role, data) = match sec {
                Section::Connection => {
                    let (Some(p), Some(role)) = (dest_port, protocol_role) else { continue };
                    let Some(existing) = self.block_data(id, role, Uuid::nil()) else { continue };
                    (role, crate::rocket_native::write_port(&existing, p).filter(|d| *d != existing))
                }
                _ => {
                    let Some(role) = crate::rocket_native::native_role(sec.usage_role(s.protocol)) else { continue };
                    let existing = self.block_data(id, role, *target);
                    let port = if *sec == Section::Protocol { dest_port } else { None };
                    let data = crate::rocket_native::write_block(role, existing.as_deref(), s, port).filter(|d| Some(d) != existing.as_ref());
                    (role, data)
                }
            };
            if let Some(data) = data {
                let user_id = if *sec == Section::Connection { Uuid::nil() } else { *target };
                self.upsert_block(PropertyBlock { item_id: id, user_id, role_property_id: role, data });
            }
            if *sec == Section::Protocol {
                self.write_rocket_aux(id, s, *target);
            }
        }
    }

    /// Skriver RDP:s övriga block (`BaseDisplay`, `RDP_Experience`, `RDP_Resources`, `RDP_Gateway`) med
    /// Remotish värden. Varje block har en egen användningsrad i Rocket (och läses med den, se
    /// [`Snapshot::effective_connection`]), så raden väljs per block: `Inherit` skrivs inte (värdena
    /// kommer från mappen), `Personal` i användarens rad, `Default` i den delade raden. Utan
    /// användningsrad följer blocket protokollinställningarnas rad (`target`); är den personlig får
    /// blocket även användningen Personlig för användaren, eftersom Rocket annars läser den delade
    /// raden (`PropertiesGet` utan användningsrad).
    fn write_rocket_aux(&mut self, id: Uuid, s: &ConnectionSettings, target: Uuid) {
        let user = target;
        for aux in crate::rocket_native::aux_roles(s.protocol) {
            let row = match self.usage_of(id, *aux, user) {
                Some(PropertyUsage::Inherit) => continue,
                Some(PropertyUsage::Personal) if !user.is_nil() => user,
                Some(_) => Uuid::nil(),
                None => target,
            };
            let existing = self.block_data(id, *aux, row);
            let Some(data) = crate::rocket_native::write_aux(*aux, existing.as_deref(), s).filter(|d| Some(d) != existing.as_ref()) else { continue };
            if !row.is_nil() && self.usage_of(id, *aux, user).is_none() {
                let _ = self.set_usage(id, *aux, row, Some(PropertyUsage::Personal));
            }
            self.upsert_block(PropertyBlock { item_id: id, user_id: row, role_property_id: *aux, data });
        }
    }

    /// Inloggningsuppgiften som Remotish skapat för att bära en anslutnings direkt angivna användare i
    /// Rocket (se [`ConnectionSettings::rocket_inline_credential`]), för den delade raden (`user` nil)
    /// eller användarens personliga. Känns igen på `ExternalId` ([`inline_credential_tag`]).
    pub fn inline_credential_of(&self, conn: Uuid, user: Uuid) -> Option<Uuid> {
        let tag = inline_credential_tag(conn, user);
        self.items.iter().find(|i| i.node_type == NodeType::Credential && i.external_id.as_deref() == Some(tag.as_str())).map(|i| i.id)
    }

    /// Data i en exakt rad (objekt, block, användare).
    fn block_data(&self, item: Uuid, role: Uuid, user_id: Uuid) -> Option<String> {
        self.properties.iter().find(|p| p.item_id == item && p.user_id == user_id && p.role_property_id == role).map(|p| p.data.clone())
    }

    /// Skriver Remotish anslutningsblock för en användare (personliga värden).
    pub fn set_connection_block_for(&mut self, id: Uuid, user_id: Uuid, settings: &ConnectionSettings) -> Result<()> {
        if user_id.is_nil() {
            return self.set_connection_settings(id, settings);
        }
        let data = serde_json::to_string(settings).map_err(|e| Error::Invalid(e.to_string()))?;
        self.upsert_block(PropertyBlock { item_id: id, user_id, role_property_id: REMOTISH_CONNECTION_BLOCK, data });
        Ok(())
    }

    pub(crate) fn upsert_block(&mut self, block: PropertyBlock) {
        match self
            .properties
            .iter_mut()
            .find(|p| p.item_id == block.item_id && p.user_id == block.user_id && p.role_property_id == block.role_property_id)
        {
            Some(existing) => *existing = block.clone(),
            None => self.properties.push(block.clone()),
        }
        self.changes.push(Change::UpsertProperty(block));
    }

    /// Sätter (eller tar bort, `None`) en rad i `ItemPropertiesUsage` (Rockets `PropertiesUsageSet`/
    /// `PropertiesUsageRemove`).
    pub fn set_usage(&mut self, item: Uuid, role: Uuid, user_id: Uuid, usage: Option<PropertyUsage>) -> Result<()> {
        if self.item(item).is_none() && !item.is_nil() {
            return Err(Error::Invalid("objektet finns inte".into()));
        }
        let pos = self.usage.iter().position(|u| u.item_id == item && u.role_property_id == role && u.user_id == user_id);
        match (usage.filter(|u| *u != PropertyUsage::Invalid), pos) {
            (Some(u), Some(p)) if self.usage[p].usage == u.code() => {}
            (Some(u), _) => {
                let row = UsageRow { item_id: item, user_id, role_property_id: role, usage: u.code() };
                match pos {
                    Some(p) => self.usage[p] = row.clone(),
                    None => self.usage.push(row.clone()),
                }
                if role == blocks::BASE_SECURITY {
                    self.sync_security_usage();
                }
                self.changes.push(Change::UpsertUsage(row));
            }
            (None, Some(p)) => {
                self.usage.remove(p);
                if role == blocks::BASE_SECURITY {
                    self.sync_security_usage();
                }
                self.changes.push(Change::DeleteUsage { item_id: item, user_id, role_property_id: role });
            }
            (None, None) => {}
        }
        Ok(())
    }

    fn sync_security_usage(&mut self) {
        self.security.usage = self
            .usage
            .iter()
            .filter(|u| u.role_property_id == blocks::BASE_SECURITY)
            .map(|u| crate::security::SecurityUsage { item_id: u.item_id, user_id: u.user_id, usage: u.usage })
            .collect();
    }

    /// Tar bort ett block för en användare (Rockets `PropertiesRemove`).
    pub fn remove_block(&mut self, item: Uuid, role: Uuid, user_id: Uuid) -> bool {
        let before = self.properties.len();
        self.properties.retain(|p| !(p.item_id == item && p.role_property_id == role && p.user_id == user_id));
        if self.properties.len() == before {
            return false;
        }
        self.changes.push(Change::DeleteProperty { item_id: item, user_id, role_property_id: role });
        true
    }

    /// Personliga rader som tillhör andra användare (formatets procedurer läser aldrig in dem:
    /// `PropertiesGetByList(@UserId)`, `PropertiesUsageGetByList(@UserId)`). Används för att hålla
    /// dem utanför offlinekopian.
    pub fn without_other_users(&self, user: Uuid) -> Snapshot {
        let mut s = Snapshot { changes: Vec::new(), ..self.clone() };
        s.properties.retain(|p| p.user_id.is_nil() || p.user_id == user || self.items.iter().any(|i| i.id == p.item_id && i.user_id == p.user_id));
        s.usage.retain(|u| u.user_id.is_nil() || u.user_id == user);
        s
    }

    /// Tar bort det användaren inte ska se alls: andra användares privata objekt med deras block,
    /// användning och roller, och andras personliga rader (som `BaseItemGetAll(@UserId)`). Delade
    /// objekt och användarens egna privata objekt finns kvar.
    pub fn retain_for_user(&mut self, user: Uuid) {
        let mine = |owner: Uuid| owner.is_nil() || (!user.is_nil() && owner == user);
        self.items.retain(|i| mine(i.user_id));
        let ids: std::collections::HashSet<Uuid> = self.items.iter().map(|i| i.id).collect();
        self.properties.retain(|p| ids.contains(&p.item_id) && mine(p.user_id));
        self.usage.retain(|u| ids.contains(&u.item_id) && mine(u.user_id));
        self.roles.retain(|r| ids.contains(&r.item_id));
        self.summaries.retain(|id, _| ids.contains(id));
    }
}

/// `ExternalId` för inloggningsuppgiften som bär en anslutnings direkt angivna användare i Rocket.
pub fn inline_credential_tag(conn: Uuid, user: Uuid) -> String {
    if user.is_nil() { format!("remotish:inline:{conn}") } else { format!("remotish:inline:{conn}:{user}") }
}

/// Mappen ett objekt ärver från (föräldern), om den kan ha anslutningsinställningar.
pub fn inherit_parent(items: &[Item], id: Uuid) -> Option<Uuid> {
    let it = items.iter().find(|i| i.id == id)?;
    items.iter().find(|p| p.id == it.parent_id).filter(|p| p.node_type == NodeType::FolderConnections).map(|p| p.id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ConnectionSettings, CredentialSettings, ids};

    fn env() -> (Snapshot, Uuid, Uuid) {
        let mut s = Snapshot::with_rocket_roots();
        let folder = s.add_folder(ids::ROOT_CONNECTIONS, "Kunder").unwrap();
        let c = s
            .add_connection(folder, "srv", &ConnectionSettings { protocol: Protocol::LocalShell, host: "localhost".into(), logon_actions: vec![("".into(), "echo DELAD".into())], ..Default::default() })
            .unwrap();
        s.take_changes();
        (s, folder, c)
    }

    fn logon(s: &Snapshot, id: Uuid, user: Uuid) -> String {
        s.effective_connection(id, user).unwrap().settings.logon_actions.first().map(|a| a.1.clone()).unwrap_or_default()
    }

    /// `PropertiesGet` utan användningsrad: blocket tillåter standard, så den delade raden gäller även
    /// när en personlig rad finns.
    #[test]
    fn without_usage_row_shared_values_apply() {
        let (mut s, _, c) = env();
        let me = Uuid::new_v4();
        let mut personal = s.connection_settings(c).unwrap();
        personal.logon_actions = vec![("".into(), "echo PERSONLIG".into())];
        s.set_connection_block_for(c, me, &personal).unwrap();
        assert_eq!(logon(&s, c, me), "echo DELAD");
    }

    /// `Personal` (2) i användarens egen rad: den personliga raden gäller för användaren, inte för andra.
    #[test]
    fn personal_usage_takes_users_block() {
        let (mut s, _, c) = env();
        let (me, other) = (Uuid::new_v4(), Uuid::new_v4());
        let role = Section::Protocol.usage_role(Protocol::LocalShell);
        let mut personal = s.connection_settings(c).unwrap();
        personal.logon_actions = vec![("".into(), "echo PERSONLIG".into())];
        s.set_connection_block_for(c, me, &personal).unwrap();
        s.set_usage(c, role, me, Some(PropertyUsage::Personal)).unwrap();
        assert_eq!(logon(&s, c, me), "echo PERSONLIG");
        assert_eq!(logon(&s, c, other), "echo DELAD", "andra användare ser det delade");
        let e = s.effective_connection(c, me).unwrap();
        assert!(e.sections.iter().any(|x| x.section == Section::Protocol && x.personal && x.usage == Some(2)));
        // Personlig användning utan personligt block: blockets standardvärden.
        let (mut s2, _, c2) = env();
        s2.set_usage(c2, role, me, Some(PropertyUsage::Personal)).unwrap();
        assert_eq!(logon(&s2, c2, me), "");
        assert!(s2.effective_connection(c2, me).unwrap().sections.iter().any(|x| x.section == Section::Protocol && x.defaults));
    }

    /// `PropertiesUsageGet`: den gemensamma raden går före användarens egen.
    #[test]
    fn shared_usage_row_wins() {
        let (mut s, _, c) = env();
        let me = Uuid::new_v4();
        let role = Section::Protocol.usage_role(Protocol::LocalShell);
        let mut personal = s.connection_settings(c).unwrap();
        personal.logon_actions = vec![("".into(), "echo PERSONLIG".into())];
        s.set_connection_block_for(c, me, &personal).unwrap();
        s.set_usage(c, role, me, Some(PropertyUsage::Personal)).unwrap();
        s.set_usage(c, role, Uuid::nil(), Some(PropertyUsage::Default)).unwrap();
        assert_eq!(logon(&s, c, me), "echo DELAD");
        s.set_usage(c, role, Uuid::nil(), None).unwrap();
        assert_eq!(logon(&s, c, me), "echo PERSONLIG");
    }

    /// `Inherit` (1): samma block på föräldern, rekursivt; mappens egen användning gäller där.
    #[test]
    fn inherit_from_folder_chain() {
        let (mut s, folder, c) = env();
        let sub = s.add_folder(folder, "Sub").unwrap();
        s.move_item(c, sub).unwrap();
        let role = Section::Protocol.usage_role(Protocol::LocalShell);
        let f = ConnectionSettings { logon_actions: vec![("".into(), "echo MAPP".into())], ..Default::default() };
        s.set_connection_settings(folder, &f).unwrap();
        // Undermappen har ett eget block men ärver.
        s.set_connection_settings(sub, &ConnectionSettings::default()).unwrap();
        s.set_usage(sub, role, Uuid::nil(), Some(PropertyUsage::Inherit)).unwrap();
        s.set_usage(c, role, Uuid::nil(), Some(PropertyUsage::Inherit)).unwrap();
        assert_eq!(logon(&s, c, Uuid::nil()), "echo MAPP");
        let e = s.effective_connection(c, Uuid::nil()).unwrap();
        assert_eq!(e.sections.iter().find(|x| x.section == Section::Protocol).unwrap().inherited_from, Some(folder));
        // Värden som ärvs kan inte ändras på objektet.
        let mut edited = e.settings.clone();
        edited.logon_actions.clear();
        assert!(s.plan_connection_save(c, Uuid::nil(), &edited).is_err());
        // Ärver mappen utan egna rader: tomt (standardvärden).
        s.remove_block(sub, REMOTISH_CONNECTION_BLOCK, Uuid::nil());
        assert_eq!(logon(&s, c, Uuid::nil()), "");
        // Rotmappen har ingen förälder att ärva från.
        assert!(s.resolve_block(ids::ROOT_CONNECTIONS, role, Uuid::nil()).is_none());
    }

    /// Målet (`ConnectionProperties`) är alltid standard; inloggningen kan vara personlig.
    #[test]
    fn save_plan_writes_sections_to_their_targets() {
        let (mut s, _, c) = env();
        let me = Uuid::new_v4();
        s.set_usage(c, blocks::CRED_ASSIGNMENT, me, Some(PropertyUsage::Personal)).unwrap();
        let mut edited = s.effective_connection(c, me).unwrap().settings;
        edited.username = Some("min".into());
        edited.host = "ny-värd".into();
        let plan = s.plan_connection_save(c, me, &edited).unwrap();
        assert!(plan.contains(&(Section::Credentials, me)) && plan.contains(&(Section::Connection, Uuid::nil())), "{plan:?}");
        s.take_changes();
        s.apply_connection_save(c, me, &edited, &plan).unwrap();
        assert_eq!(s.remotish_connection_block(c, me).unwrap().username.as_deref(), Some("min"));
        assert_eq!(s.remotish_connection_block(c, me).unwrap().host, "ny-värd", "personliga blocket följer målet");
        assert_eq!(s.connection_settings(c).unwrap().username, None, "delade blocket orört");
        assert_eq!(s.connection_settings(c).unwrap().host, "ny-värd");
        let ch = s.take_changes();
        assert!(ch.iter().any(|x| matches!(x, Change::UpsertProperty(p) if p.user_id == me)));
        assert_eq!(s.effective_connection(c, me).unwrap().settings.username.as_deref(), Some("min"));
        assert_eq!(s.effective_connection(c, Uuid::new_v4()).unwrap().settings.username, None);
    }

    #[test]
    fn allowed_usage_per_block() {
        use AllowedUsage::*;
        assert_eq!(allowed_usage(blocks::CONNECTION_PROPERTIES), Some(Default));
        assert_eq!(allowed_usage(blocks::CRED_ASSIGNMENT), Some(DefaultInheritPersonal));
        assert_eq!(allowed_usage(blocks::CREDENTIAL_PROPERTIES), Some(DefaultPersonal));
        assert_eq!(allowed_usage(blocks::BASE_SECURITY), Some(DefaultInherit));
        for b in [blocks::FREERDP_CONNECTION, blocks::FREERDP_EXPERIENCE, blocks::FREERDP_RESOURCES, blocks::FREERDP_PROGRAM, blocks::FREERDP_GATEWAY] {
            assert_eq!(allowed_usage(b), Some(DefaultInheritPersonal), "FreeRDP-blocken tillåter 2");
        }
        assert!(!Default.offers(PropertyUsage::Inherit, true));
        assert!(DefaultPersonal.offers(PropertyUsage::Personal, false) && !DefaultPersonal.offers(PropertyUsage::Inherit, true));
        assert!(Personal.offers(PropertyUsage::Personal, true) && !Personal.offers(PropertyUsage::Personal, false));
        assert!(!DefaultInherit.multi_edit_accepts(PropertyUsage::Personal) && !Default.multi_edit_accepts(PropertyUsage::Default));
        // Utan användningsrad tar ett block som bara tillåter personligt användarens rad.
        let (mut s, _, c) = env();
        let me = Uuid::new_v4();
        s.upsert_block(PropertyBlock { item_id: c, user_id: me, role_property_id: uuid!("72F55479-0000-0000-0000-000000000001"), data: "x".into() });
        assert!(s.resolve_block(c, uuid!("72F55479-0000-0000-0000-000000000001"), me).is_none(), "okänt block utan användning: tomt");
    }

    /// En anslutning som bara har Rocket-formatets egna block (som andra verktyg skriver dem).
    fn rocket_env() -> (Snapshot, Uuid, Uuid, Uuid, Uuid) {
        let mut s = Snapshot::with_rocket_roots();
        let folder = s.add_folder(ids::ROOT_CONNECTIONS, "RF").unwrap();
        let (shared_cred, folder_cred) = (Uuid::new_v4(), Uuid::new_v4());
        let mut c = Snapshot::new_item(folder, NodeType::Connection, "RSSH");
        c.id = Uuid::new_v4();
        let c = { let id = c.id; s.upsert_item(c); id };
        let nil = Uuid::nil();
        let put = |s: &mut Snapshot, item: Uuid, user: Uuid, role: Uuid, data: String| s.upsert_block(PropertyBlock { item_id: item, user_id: user, role_property_id: role, data });
        put(&mut s, c, nil, blocks::CONNECTION_PROPERTIES, r#"{"Destination":"sshhost","Protocol":3,"PreStartAppId":"00000000-0000-0000-0000-000000000000"}"#.into());
        put(&mut s, c, nil, blocks::SSH_CONNECTION, r#"{"Port":"2201","RemoteCommand":"","Logfile":""}"#.into());
        put(&mut s, c, nil, blocks::CRED_ASSIGNMENT, format!(r#"{{"UseMainCredentials":true,"CredentialsId":"{shared_cred}","SSO":false}}"#));
        put(&mut s, folder, nil, blocks::CRED_ASSIGNMENT, format!(r#"{{"UseMainCredentials":true,"CredentialsId":"{folder_cred}","SSO":false}}"#));
        s.summaries.insert(c, crate::ConnectionSummary { protocol: Some(Protocol::Ssh), host: Some("sshhost".into()), port: Some(2201), ..Default::default() });
        s.take_changes();
        (s, folder, c, shared_cred, folder_cred)
    }

    fn cred_of(s: &Snapshot, id: Uuid, user: Uuid) -> Option<Uuid> {
        s.effective_connection(id, user).unwrap().settings.credential_id
    }

    /// Formatets egna block läses med formatets regler: delat, personligt (`Personal` i användarens rad)
    /// och ärvt (`Inherit` med en egen rad, annars standardvärden).
    #[test]
    fn rocket_native_blocks_resolve_per_format() {
        let (mut s, _, c, shared_cred, folder_cred) = rocket_env();
        let (me, other) = (Uuid::new_v4(), Uuid::new_v4());
        let e = s.effective_connection(c, me).unwrap();
        assert_eq!((e.settings.host.as_str(), e.settings.port, e.settings.credential_id), ("sshhost", Some(2201), Some(shared_cred)));
        assert!(!e.sections.iter().any(|x| x.defaults));

        // Personlig inloggningskoppling och personlig SSH-port för `me`.
        let mine = Uuid::new_v4();
        s.upsert_block(PropertyBlock { item_id: c, user_id: me, role_property_id: blocks::CRED_ASSIGNMENT, data: format!(r#"{{"CredentialsId":"{mine}"}}"#) });
        s.upsert_block(PropertyBlock { item_id: c, user_id: me, role_property_id: blocks::SSH_CONNECTION, data: r#"{"Port":"2202"}"#.into() });
        assert_eq!(cred_of(&s, c, me), Some(shared_cred), "utan användningsrad gäller den delade raden");
        s.set_usage(c, blocks::CRED_ASSIGNMENT, me, Some(PropertyUsage::Personal)).unwrap();
        s.set_usage(c, blocks::SSH_CONNECTION, me, Some(PropertyUsage::Personal)).unwrap();
        let e = s.effective_connection(c, me).unwrap();
        assert_eq!((e.settings.credential_id, e.settings.port), (Some(mine), Some(2202)));
        assert!(e.sections.iter().any(|x| x.section == Section::Credentials && x.personal));
        assert_eq!(cred_of(&s, c, other), Some(shared_cred), "andra användare ser det delade");
        assert_eq!(s.effective_connection(c, other).unwrap().settings.port, Some(2201));

        // Porten i målet går före protokollblockets.
        s.upsert_block(PropertyBlock { item_id: c, user_id: Uuid::nil(), role_property_id: blocks::CONNECTION_PROPERTIES, data: r#"{"Destination":"sshhost:2299","Protocol":3}"#.into() });
        assert_eq!(s.effective_connection(c, me).unwrap().settings.port, Some(2299));

        // Ärvd: samma block på mappen.
        s.set_usage(c, blocks::CRED_ASSIGNMENT, Uuid::nil(), Some(PropertyUsage::Inherit)).unwrap();
        let e = s.effective_connection(c, me).unwrap();
        assert_eq!(e.settings.credential_id, Some(folder_cred));
        assert!(e.sections.iter().any(|x| x.section == Section::Credentials && x.inherited_from.is_some()));
        // Utan egna rader ärvs inget (bara objektets egna rader gås igenom).
        s.remove_block(c, blocks::CRED_ASSIGNMENT, Uuid::nil());
        s.remove_block(c, blocks::CRED_ASSIGNMENT, me);
        let e = s.effective_connection(c, me).unwrap();
        assert_eq!(e.settings.credential_id, None);
        assert!(e.sections.iter().any(|x| x.section == Section::Credentials && x.defaults));
    }

    /// Ett Remotish-objekt som ärver inloggningen från en mapp som bara har Rockets block.
    #[test]
    fn remotish_item_inherits_rocket_folder_block() {
        let (mut s, folder, _, _, folder_cred) = rocket_env();
        let r = s.add_connection(folder, "rem", &ConnectionSettings { host: "h".into(), ..Default::default() }).unwrap();
        assert_eq!(cred_of(&s, r, Uuid::nil()), None);
        s.set_usage(r, blocks::CRED_ASSIGNMENT, Uuid::nil(), Some(PropertyUsage::Inherit)).unwrap();
        assert_eq!(cred_of(&s, r, Uuid::nil()), Some(folder_cred));
    }

    /// Remotish skapar sitt block för ett Rocket-objekt med Rockets värden som utgångspunkt.
    #[test]
    fn saving_rocket_item_keeps_rocket_values() {
        let (mut s, _, c, shared_cred, _) = rocket_env();
        let mut edited = s.effective_connection(c, Uuid::nil()).unwrap().settings;
        edited.host = "ny".into();
        let plan = s.plan_connection_save(c, Uuid::nil(), &edited).unwrap();
        assert_eq!(plan, vec![(Section::Connection, Uuid::nil())]);
        s.apply_connection_save(c, Uuid::nil(), &edited, &plan).unwrap();
        let e = s.effective_connection(c, Uuid::nil()).unwrap().settings;
        assert_eq!((e.host.as_str(), e.credential_id, e.port), ("ny", Some(shared_cred), Some(2201)), "porten ur Rockets SSH-block");
        assert_eq!(s.remotish_connection_block(c, Uuid::nil()).unwrap().port, None, "målet har ingen port");
    }


    fn native(s: &Snapshot, item: Uuid, role: Uuid, user: Uuid) -> Option<serde_json::Map<String, serde_json::Value>> {
        s.rocket_block(item, role, user)
    }

    /// Återskrivning i en Rocket-miljö: delarna hamnar i Rockets egna block på samma rad som Remotish
    /// block (delad eller personlig), befintliga okända fält bevaras och formatets regler ger
    /// sedan samma värden.
    #[test]
    fn saving_writes_rocket_blocks_to_the_right_rows() {
        let (mut s, _, c, shared_cred, _) = rocket_env();
        s.rocket_native_blocks = true;
        s.upsert_block(PropertyBlock {
            item_id: c,
            user_id: Uuid::nil(),
            role_property_id: blocks::SSH_CONNECTION,
            data: crate::rocket_native::encode(&serde_json::from_str(r#"{"Port":"2201","RemoteCommand":"","Logfile":"","PuTTYSession":"Default Settings","Okänt":"behålls"}"#).unwrap()),
        });
        s.take_changes();
        let me = Uuid::new_v4();
        s.set_usage(c, blocks::CRED_ASSIGNMENT, me, Some(PropertyUsage::Personal)).unwrap();
        let mine = Uuid::new_v4();
        let mut edited = s.effective_connection(c, me).unwrap().settings;
        edited.credential_id = Some(mine);
        edited.ssh.remote_command = Some("uptime".into());
        edited.ssh.compression = true;
        let plan = s.plan_connection_save(c, me, &edited).unwrap();
        assert!(plan.contains(&(Section::Credentials, me)) && plan.contains(&(Section::Protocol, Uuid::nil())), "{plan:?}");
        s.apply_connection_save(c, me, &edited, &plan).unwrap();

        // Den personliga kopplingen i användarens `CredAssignment`, den delade orörd.
        assert_eq!(native(&s, c, blocks::CRED_ASSIGNMENT, me).unwrap()["CredentialsId"], mine.to_string());
        assert_eq!(native(&s, c, blocks::CRED_ASSIGNMENT, Uuid::nil()).unwrap()["CredentialsId"], shared_cred.to_string());
        // Protokollinställningarna i det delade `SSH_Connection`, okända fält och porten bevarade.
        let ssh = native(&s, c, blocks::SSH_CONNECTION, Uuid::nil()).unwrap();
        assert_eq!((ssh["RemoteCommand"].as_str(), ssh["Compression"].as_bool(), ssh["Port"].as_str(), ssh["Okänt"].as_str()), (Some("uptime"), Some(true), Some("2201"), Some("behålls")));
        assert!(native(&s, c, blocks::SSH_CONNECTION, me).is_none(), "ingen personlig rad för en delad del");

        // Rockets regler på enbart Rockets block ger samma resultat som Remotish.
        let mut rocket_only = s.clone();
        rocket_only.properties.retain(|p| p.role_property_id != REMOTISH_CONNECTION_BLOCK);
        assert_eq!(rocket_only.effective_connection(c, me).unwrap().settings.credential_id, Some(mine));
        assert_eq!(rocket_only.effective_connection(c, Uuid::new_v4()).unwrap().settings.credential_id, Some(shared_cred));
        assert_eq!(rocket_only.effective_connection(c, me).unwrap().settings.ssh.remote_command.as_deref(), Some("uptime"));

        // Målets port speglas i det delade protokollblocket.
        let mut edited = s.effective_connection(c, me).unwrap().settings;
        edited.port = Some(2299);
        let plan = s.plan_connection_save(c, me, &edited).unwrap();
        s.apply_connection_save(c, me, &edited, &plan).unwrap();
        assert_eq!(native(&s, c, blocks::SSH_CONNECTION, Uuid::nil()).unwrap()["Port"], "2299");

        // Utanför Rocket-miljöer skrivs inga Rocket-block.
        let (mut local, _, lc) = env();
        let mut e = local.effective_connection(lc, Uuid::nil()).unwrap().settings;
        e.protocol = Protocol::Ssh;
        let plan = local.plan_connection_save(lc, Uuid::nil(), &e).unwrap();
        local.apply_connection_save(lc, Uuid::nil(), &e, &plan).unwrap();
        assert!(local.properties.iter().all(|p| crate::rocket_native::native_role(p.role_property_id).is_none()));
    }

    /// En ny anslutning i en Rocket-miljö får Rockets block för inloggning, protokoll och program.
    #[test]
    fn new_connection_gets_rocket_blocks() {
        let mut s = Snapshot::with_rocket_roots();
        s.rocket_native_blocks = true;
        let app = Uuid::new_v4();
        let c = s
            .add_connection(ids::ROOT_CONNECTIONS, "ny", &ConnectionSettings { protocol: Protocol::Telnet, host: "sw".into(), port: Some(2323), pre_start_app: Some(app), ..Default::default() })
            .unwrap();
        assert_eq!(native(&s, c, blocks::TELNET_CONNECTION, Uuid::nil()).unwrap()["Port"], "2323");
        assert_eq!(native(&s, c, blocks::CONNECTION_PRE_POST_APP, Uuid::nil()).unwrap()["PreStartAppId"], app.to_string());
        assert_eq!(native(&s, c, blocks::CRED_ASSIGNMENT, Uuid::nil()).unwrap()["UseMainCredentials"], true);
    }

    /// RDP:s övriga block (visning, upplevelse, resurser, gateway) löses upp med sin egen användning.
    #[test]
    fn rdp_aux_blocks_follow_their_own_usage() {
        let mut s = Snapshot::with_rocket_roots();
        let mut it = Snapshot::new_item(ids::ROOT_CONNECTIONS, NodeType::Connection, "RRDP");
        it.id = Uuid::new_v4();
        let c = it.id;
        s.upsert_item(it);
        let put = |s: &mut Snapshot, user: Uuid, role: Uuid, json: &str| {
            s.upsert_block(PropertyBlock { item_id: c, user_id: user, role_property_id: role, data: crate::rocket_native::encode(&serde_json::from_str(json).unwrap()) })
        };
        let me = Uuid::new_v4();
        put(&mut s, Uuid::nil(), blocks::CONNECTION_PROPERTIES, r#"{"Destination":"rdphost","Protocol":0}"#);
        put(&mut s, Uuid::nil(), blocks::RDP_CONNECTION, r#"{"Port":3391,"ConnectToConsole":true}"#);
        put(&mut s, Uuid::nil(), blocks::BASE_DISPLAY, r#"{"AutoSize":false,"ResolutionX":1024,"ResolutionY":768,"ConnectionPlace":2}"#);
        put(&mut s, me, blocks::BASE_DISPLAY, r#"{"AutoSize":true,"ConnectionPlace":0}"#);
        put(&mut s, Uuid::nil(), blocks::RDP_RESOURCES, r#"{"ClipBoard":true,"Printer":true,"LocalDrives":false}"#);
        s.summaries.insert(c, crate::ConnectionSummary { protocol: Some(Protocol::Rdp), host: Some("rdphost".into()), ..Default::default() });
        let e = s.effective_connection(c, me).unwrap().settings;
        assert_eq!((e.port, e.rdp.admin_console, e.rdp.width, e.rdp.fullscreen, e.rdp.redirect_printers), (Some(3391), true, Some(1024), false, true));
        s.set_usage(c, blocks::BASE_DISPLAY, me, Some(PropertyUsage::Personal)).unwrap();
        let e = s.effective_connection(c, me).unwrap().settings;
        assert_eq!((e.rdp.width, e.rdp.fullscreen), (None, true), "personlig visning för användaren");
        assert_eq!(s.effective_connection(c, Uuid::new_v4()).unwrap().settings.rdp.width, Some(1024));
    }
    /// Nyckelfiler: blockets `KeyFileId`, annars en `KeyFile` som inloggning, annars en
    /// nyckelfil i samma mapp som inloggningsuppgiften.
    #[test]
    fn key_files_resolution() {
        let mut s = Snapshot::with_rocket_roots();
        let folder = s.add_folder(ids::ROOT_CREDENTIALS, "Nycklar").unwrap();
        let mut k = Snapshot::new_item(folder, NodeType::KeyFile, "id_ed25519");
        k.id = Uuid::new_v4();
        let key = k.id;
        s.upsert_item(k);
        s.upsert_block(PropertyBlock {
            item_id: key,
            user_id: Uuid::nil(),
            role_property_id: blocks::KEY_FILE_PROPERTIES,
            data: crate::rocket_native::encode(&serde_json::from_str(r#"{"Filename":"","Passphrase":"hemlig","Username":"nyckelanv","PrivateKey":"-----BEGIN OPENSSH PRIVATE KEY-----\nx\n","PublicKey":""}"#).unwrap()),
        });
        let cred = s.add_credential(folder, "uppgift", &CredentialSettings { username: "u".into(), ..Default::default() }).unwrap();
        let mut c = ConnectionSettings { protocol: Protocol::Sftp, ..Default::default() };
        assert!(s.key_file_for(&c, Uuid::nil()).is_none());
        c.credential_id = Some(cred);
        let (id, kf) = s.key_file_for(&c, Uuid::nil()).expect("nyckelfil i samma mapp");
        assert_eq!((id, kf.username.as_deref(), kf.passphrase.as_deref()), (key, Some("nyckelanv"), Some("hemlig")));
        c.credential_id = Some(key);
        assert_eq!(s.key_file_for(&c, Uuid::nil()).map(|k| k.0), Some(key), "nyckelfilen som inloggning");
        c.credential_id = None;
        c.ssh.key_file_id = Some(key);
        c.protocol = Protocol::OpenSsh;
        assert!(s.key_file_for(&c, Uuid::nil()).is_some());
        c.protocol = Protocol::Ssh;
        assert_eq!(s.key_file_for(&c, Uuid::nil()).map(|k| k.0), Some(key), "Remotish SSH med uttryckligen vald nyckelfil");
        c.ssh.key_file_id = None;
        c.credential_id = Some(cred);
        assert!(s.key_file_for(&c, Uuid::nil()).is_none(), "PuTTY-SSH: ingen nyckelfil i samma mapp");
    }

    /// Nyckelfiler skapas och ändras med Rockets block; utanför Rocket-miljöer är lösenfrasen DPAPI-skyddad.
    #[test]
    fn key_files_are_created_and_edited() {
        use crate::rocket_native::KeyFile;
        for rocket in [true, false] {
            let mut s = Snapshot::with_rocket_roots();
            s.rocket_native_blocks = rocket;
            let k = KeyFile { username: Some("drift".into()), passphrase: Some("hemlig".into()), private_key: Some("-----BEGIN OPENSSH PRIVATE KEY-----\nx\n".into()), ..Default::default() };
            let id = s.add_key_file(ids::ROOT_CREDENTIALS, "id_ed25519", &k).unwrap();
            assert_eq!(s.item(id).unwrap().node_type, NodeType::KeyFile);
            assert_eq!(s.key_file_settings(id).unwrap(), k);
            let raw = native(&s, id, blocks::KEY_FILE_PROPERTIES, Uuid::nil()).unwrap();
            assert_eq!(raw["Passphrase"].as_str(), Some(if rocket { "hemlig" } else { "" }), "Rocket kräver klartext; annars DPAPI");
            assert_eq!(raw.contains_key(crate::rocket_native::PROTECTED_PASSPHRASE), !rocket);
            // Okända fält bevaras när nyckelfilen ändras.
            let mut m = raw.clone();
            m.insert("Framtida".into(), serde_json::Value::from(7));
            s.upsert_block(PropertyBlock { item_id: id, user_id: Uuid::nil(), role_property_id: blocks::KEY_FILE_PROPERTIES, data: crate::rocket_native::encode(&m) });
            let k2 = KeyFile { username: Some("root".into()), public_key: Some("ssh-ed25519 AAAA".into()), ..k.clone() };
            s.set_key_file(id, &k2).unwrap();
            assert_eq!(s.key_file_settings(id).unwrap(), k2);
            assert_eq!(native(&s, id, blocks::KEY_FILE_PROPERTIES, Uuid::nil()).unwrap()["Framtida"], 7);
            assert!(s.set_key_file(ids::ROOT_CREDENTIALS, &k2).is_err());
        }
    }

    /// RDP:s övriga block skrivs tillbaka med sin egen användning: delad rad, personlig rad,
    /// ärvd (orörd); okända fält bevaras och nya block skrivs bara när värdena inte är standard.
    #[test]
    fn rdp_aux_blocks_are_written_back() {
        let mut s = Snapshot::with_rocket_roots();
        s.rocket_native_blocks = true;
        let base = ConnectionSettings { protocol: Protocol::Rdp, host: "rdp1".into(), ..Default::default() };
        let mut first = base.clone();
        first.rdp.redirect_clipboard = true; // Rockets standard: inget RDP_Resources-block behövs
        let c = s.add_connection(ids::ROOT_CONNECTIONS, "rdp", &first).unwrap();
        assert!(native(&s, c, blocks::RDP_RESOURCES, Uuid::nil()).is_none(), "standardvärden ger inget nytt block");
        assert!(native(&s, c, blocks::BASE_DISPLAY, Uuid::nil()).is_none());
        s.upsert_block(PropertyBlock {
            item_id: c,
            user_id: Uuid::nil(),
            role_property_id: blocks::BASE_DISPLAY,
            data: crate::rocket_native::encode(&serde_json::from_str(r#"{"AutoSize":true,"ResolutionX":800,"ResolutionY":600,"ConnectionPlace":1,"TabColor":"Red","Monitor":-1}"#).unwrap()),
        });
        let mut edited = s.effective_connection(c, Uuid::nil()).unwrap().settings;
        edited.rdp.width = Some(1600);
        edited.rdp.height = Some(900);
        edited.rdp.color_depth = Some(24);
        edited.rdp.redirect_printers = true;
        edited.rdp.redirect_drives = true;
        edited.rdp.gateway = Some("gw.corp".into());
        let plan = s.plan_connection_save(c, Uuid::nil(), &edited).unwrap();
        s.apply_connection_save(c, Uuid::nil(), &edited, &plan).unwrap();
        let d = native(&s, c, blocks::BASE_DISPLAY, Uuid::nil()).unwrap();
        assert_eq!((d["AutoSize"].as_bool(), d["ResolutionX"].as_i64(), d["ResolutionY"].as_i64(), d["ConnectionPlace"].as_i64(), d["TabColor"].as_str()), (Some(false), Some(1600), Some(900), Some(1), Some("Red")));
        assert_eq!(native(&s, c, blocks::RDP_EXPERIENCE, Uuid::nil()).unwrap()["ColorDepth"], 24);
        let r = native(&s, c, blocks::RDP_RESOURCES, Uuid::nil()).unwrap();
        assert_eq!((r["ClipBoard"].as_bool(), r["Printer"].as_bool(), r["LocalDrives"].as_bool()), (Some(true), Some(true), Some(true)));
        let g = native(&s, c, blocks::RDP_GATEWAY, Uuid::nil()).unwrap();
        assert_eq!((g["UsageType"].as_i64(), g["Servername"].as_str()), (Some(1), Some("gw.corp")));
        // Rockets regler på enbart Rockets block ger samma värden.
        let mut rocket_only = s.clone();
        rocket_only.properties.retain(|p| p.role_property_id != REMOTISH_CONNECTION_BLOCK);
        let e = rocket_only.effective_connection(c, Uuid::nil()).unwrap().settings;
        assert_eq!((e.rdp.width, e.rdp.height, e.rdp.color_depth, e.rdp.redirect_printers, e.rdp.gateway.as_deref()), (Some(1600), Some(900), Some(24), true, Some("gw.corp")));

        // Helskärm och ingen gateway: `ConnectionPlace` 0, `UsageType` DoNotUse.
        let mut edited = s.effective_connection(c, Uuid::nil()).unwrap().settings;
        edited.rdp.fullscreen = true;
        edited.rdp.gateway = None;
        let plan = s.plan_connection_save(c, Uuid::nil(), &edited).unwrap();
        s.apply_connection_save(c, Uuid::nil(), &edited, &plan).unwrap();
        assert_eq!(native(&s, c, blocks::BASE_DISPLAY, Uuid::nil()).unwrap()["ConnectionPlace"], 0);
        assert_eq!(native(&s, c, blocks::RDP_GATEWAY, Uuid::nil()).unwrap()["UsageType"], 2);

        // Personlig visning för användaren: användarens rad, den delade orörd; ärvd gateway skrivs inte.
        let me = Uuid::new_v4();
        s.set_usage(c, blocks::RDP_CONNECTION, me, Some(PropertyUsage::Personal)).unwrap();
        s.set_usage(c, blocks::RDP_GATEWAY, Uuid::nil(), Some(PropertyUsage::Inherit)).unwrap();
        let mut edited = s.effective_connection(c, me).unwrap().settings;
        edited.rdp.width = Some(1024);
        edited.rdp.height = Some(768);
        edited.rdp.fullscreen = false;
        edited.rdp.gateway = Some("annan.gw".into());
        let plan = s.plan_connection_save(c, me, &edited).unwrap();
        assert!(plan.contains(&(Section::Protocol, me)), "{plan:?}");
        s.apply_connection_save(c, me, &edited, &plan).unwrap();
        assert_eq!(native(&s, c, blocks::BASE_DISPLAY, me).unwrap()["ResolutionX"], 1024);
        assert_eq!(native(&s, c, blocks::BASE_DISPLAY, Uuid::nil()).unwrap()["ResolutionX"], 1600);
        assert_eq!(s.usage_of(c, blocks::BASE_DISPLAY, me), Some(PropertyUsage::Personal), "Rocket läser användarens rad");
        assert!(native(&s, c, blocks::RDP_GATEWAY, me).is_none(), "ärvd gateway skrivs inte");
        let mut rocket_only = s.clone();
        rocket_only.properties.retain(|p| p.role_property_id != REMOTISH_CONNECTION_BLOCK);
        assert_eq!(rocket_only.effective_connection(c, me).unwrap().settings.rdp.width, Some(1024));
        assert_eq!(rocket_only.effective_connection(c, Uuid::new_v4()).unwrap().settings.rdp.width, Some(1600));
    }

    /// Användare direkt på anslutningen: Rockets `CredAssignment` pekar på inloggningsuppgiften som bär
    /// användaren, medan Remotish behåller användaren på anslutningen.
    #[test]
    fn inline_user_gets_a_credential_for_rocket() {
        let mut s = Snapshot::with_rocket_roots();
        s.rocket_native_blocks = true;
        let c = s.add_connection(ids::ROOT_CONNECTIONS, "srv", &ConnectionSettings { protocol: Protocol::Ssh, host: "srv".into(), username: Some("kalle".into()), ..Default::default() }).unwrap();
        assert_eq!(native(&s, c, blocks::CRED_ASSIGNMENT, Uuid::nil()).unwrap()["CredentialsId"], Uuid::nil().to_string());
        let cred = s.add_inline_credential(ids::ROOT_CREDENTIALS, c, Uuid::nil(), "srv – kalle", &CredentialSettings { username: "kalle".into(), ..Default::default() }).unwrap();
        assert_eq!(s.inline_credential_of(c, Uuid::nil()), Some(cred));
        assert_eq!(s.inline_credential_of(c, Uuid::new_v4()), None, "personliga hålls isär");
        let mut edited = s.effective_connection(c, Uuid::nil()).unwrap().settings;
        edited.rocket_inline_credential = Some(cred);
        let plan = s.plan_connection_save(c, Uuid::nil(), &edited).unwrap();
        assert_eq!(plan, vec![(Section::Credentials, Uuid::nil())]);
        s.apply_connection_save(c, Uuid::nil(), &edited, &plan).unwrap();
        assert_eq!(native(&s, c, blocks::CRED_ASSIGNMENT, Uuid::nil()).unwrap()["CredentialsId"], cred.to_string());
        assert_eq!(native(&s, cred, blocks::CREDENTIAL_PROPERTIES, Uuid::nil()).unwrap()["Username"], "kalle");
        let e = s.effective_connection(c, Uuid::nil()).unwrap().settings;
        assert_eq!((e.username.as_deref(), e.credential_id), (Some("kalle"), None), "Remotish behåller användaren direkt");
        let mut rocket_only = s.clone();
        rocket_only.properties.retain(|p| p.role_property_id != REMOTISH_CONNECTION_BLOCK && p.role_property_id != crate::settings::REMOTISH_CREDENTIAL_BLOCK);
        let r = rocket_only.effective_connection(c, Uuid::nil()).unwrap().settings;
        assert_eq!(rocket_only.effective_credential(r.credential_id.unwrap(), Uuid::nil()).unwrap().username, "kalle", "Rockets regler ger samma användare");
    }

    /// Inloggningsuppgifter i en Rocket-miljö får användarnamn och domän i Rockets `CredentialProperties`,
    /// aldrig lösenord; Rockets eget krypterade lösenord bevaras.
    #[test]
    fn credentials_write_rocket_username_without_password() {
        let mut s = Snapshot::with_rocket_roots();
        s.rocket_native_blocks = true;
        let protected = Some("DPAPI-BLOB".to_string());
        let id = s.add_credential(ids::ROOT_CREDENTIALS, "c", &CredentialSettings { username: "anna".into(), domain: Some("CORP".into()), protected_password: protected.clone(), always_prompt: false, ..Default::default() }).unwrap();
        let m = native(&s, id, blocks::CREDENTIAL_PROPERTIES, Uuid::nil()).unwrap();
        assert_eq!((m["Username"].as_str(), m["Domain"].as_str(), m["AlwaysPromptForPassword"].as_bool()), (Some("anna"), Some("CORP"), Some(true)));
        assert!(!m.contains_key("Password"), "inget lösenord till Rocket");
        // Rockets eget lösenord (krypterat) och fält bevaras.
        s.upsert_block(PropertyBlock {
            item_id: id,
            user_id: Uuid::nil(),
            role_property_id: blocks::CREDENTIAL_PROPERTIES,
            data: crate::rocket_native::encode(&serde_json::from_str(r#"{"Username":"anna","Password":"gC/otU2X","CryptoVersion":2,"AlwaysPromptForPassword":false}"#).unwrap()),
        });
        s.set_credential_settings(id, &CredentialSettings { username: "bertil".into(), domain: None, protected_password: protected, always_prompt: false, ..Default::default() }).unwrap();
        let m = native(&s, id, blocks::CREDENTIAL_PROPERTIES, Uuid::nil()).unwrap();
        assert_eq!((m["Username"].as_str(), m["Password"].as_str(), m["CryptoVersion"].as_i64(), m["AlwaysPromptForPassword"].as_bool()), (Some("bertil"), Some("gC/otU2X"), Some(2), Some(false)));
        let mut local = Snapshot::with_rocket_roots();
        let l = local.add_credential(ids::ROOT_CREDENTIALS, "c", &CredentialSettings::default()).unwrap();
        assert!(native(&local, l, blocks::CREDENTIAL_PROPERTIES, Uuid::nil()).is_none(), "utanför Rocket-miljöer");
    }

    /// `CredentialProperties` (standard och personligt).
    #[test]
    fn rocket_credential_properties() {
        let mut s = Snapshot::with_rocket_roots();
        let mut it = Snapshot::new_item(ids::ROOT_CREDENTIALS, NodeType::Credential, "RC");
        it.id = Uuid::new_v4();
        let id = it.id;
        s.upsert_item(it);
        let me = Uuid::new_v4();
        s.upsert_block(PropertyBlock { item_id: id, user_id: Uuid::nil(), role_property_id: blocks::CREDENTIAL_PROPERTIES, data: r#"{"Username":"delad","Domain":"CORP","Password":"x","AlwaysPromptForPassword":false}"#.into() });
        assert_eq!(s.credential_settings(id).unwrap().username, "delad");
        assert_eq!(s.effective_credential(id, me).unwrap().protected_password, None, "Rockets lösenord läses inte");
        s.upsert_block(PropertyBlock { item_id: id, user_id: me, role_property_id: blocks::CREDENTIAL_PROPERTIES, data: r#"{"Username":"min"}"#.into() });
        // Utan användningsrad vinner den första raden i Rockets lista; `PropertiesGetByList` sorterar på
        // `UserId`, så den delade (nil) kommer först.
        assert_eq!(s.effective_credential(id, me).unwrap().username, "delad");
        s.set_usage(id, blocks::CREDENTIAL_PROPERTIES, me, Some(PropertyUsage::Personal)).unwrap();
        assert_eq!(s.effective_credential(id, me).unwrap().username, "min");
        assert_eq!(s.effective_credential(id, Uuid::new_v4()).unwrap().username, "delad");
        s.set_usage(id, blocks::CREDENTIAL_PROPERTIES, Uuid::nil(), Some(PropertyUsage::Default)).unwrap();
        assert_eq!(s.effective_credential(id, me).unwrap().username, "delad");
    }

    #[test]
    fn other_users_rows_stay_out_of_copies() {
        let (mut s, _, c) = env();
        let (me, other) = (Uuid::new_v4(), Uuid::new_v4());
        let st = s.connection_settings(c).unwrap();
        s.set_connection_block_for(c, other, &st).unwrap();
        s.set_connection_block_for(c, me, &st).unwrap();
        s.set_usage(c, blocks::CRED_ASSIGNMENT, other, Some(PropertyUsage::Personal)).unwrap();
        let copy = s.without_other_users(me);
        assert!(copy.properties.iter().all(|p| p.user_id != other));
        assert!(copy.properties.iter().any(|p| p.user_id == me));
        assert!(copy.usage.is_empty());
    }

    #[test]
    fn other_users_private_items_are_dropped() {
        let mut s = Snapshot::with_rocket_roots();
        let (me, other) = (Uuid::new_v4(), Uuid::new_v4());
        let shared = s.add_credential(ids::ROOT_CREDENTIALS, "delad", &CredentialSettings { username: "d".into(), ..Default::default() }).unwrap();
        let mut private = |owner: Uuid, name: &str| {
            let id = s.add_credential(ids::ROOT_CREDENTIALS, name, &CredentialSettings { username: name.into(), ..Default::default() }).unwrap();
            let pos = s.items.iter().position(|i| i.id == id).unwrap();
            s.items[pos].user_id = owner;
            s.items[pos].private = true;
            id
        };
        let mine = private(me, "min");
        let theirs = private(other, "annans");
        s.set_usage(shared, crate::settings::REMOTISH_CREDENTIAL_BLOCK, other, Some(PropertyUsage::Personal)).unwrap();
        s.retain_for_user(me);
        assert!(s.item(shared).is_some() && s.item(mine).is_some());
        assert!(s.items.iter().all(|i| i.id != theirs), "andras privata objekt syns inte");
        assert!(s.properties.iter().all(|p| p.item_id != theirs), "inte heller deras block");
        assert!(s.usage.iter().all(|u| u.user_id != other));
        // Okänd användare (inte registrerad): bara delade objekt.
        s.retain_for_user(Uuid::nil());
        assert!(s.item(mine).is_none() && s.item(shared).is_some());
    }
}
