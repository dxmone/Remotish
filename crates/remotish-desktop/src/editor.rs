//! Redigering av objekt: anslutningar (alla `ConnectionSettings`-fält), inloggningsuppgifter
//! (lösenord skyddat med DPAPI) och externa program, samt egenskapsvyn med miljöns behörigheter,
//! miljövariabler, tangentmappningar och flytt i trädet.

use crate::commands::{Shared, node_kind};
use crate::controller::Controller;
use remotish_core::extapp::ExtAppSettings;
use remotish_core::security::{self, CurrentUser, ItemPermissions, NewItemRights, Rights};
use remotish_core::settings::{PortForward, REMOTISH_CONNECTION_BLOCK, REMOTISH_CREDENTIAL_BLOCK};
use remotish_core::properties::SectionSource;
use remotish_core::{Change, ConnectionSettings, NodeType, PropertyUsage, Protocol, Section, Snapshot, ids, secret};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use tauri::State;
use uuid::Uuid;

type R<T> = Result<T, String>;

/// Protokoll som går att välja i redigeraren (samma som i det gamla gränssnittet).
pub const EDITABLE_PROTOCOLS: [Protocol; 8] =
    [Protocol::Ssh, Protocol::Telnet, Protocol::Rdp, Protocol::Serial, Protocol::LocalShell, Protocol::Raw, Protocol::Vnc, Protocol::Http];

// ---------- hjälpfunktioner ----------

/// Mappväg till ett objekt (utan objektet självt), t.ex. `Connections / Kunder`.
pub fn folder_path(s: &Snapshot, id: Uuid) -> String {
    let mut parts = Vec::new();
    let mut cur = s.item(id).map(|i| i.parent_id);
    while let Some(p) = cur.filter(|p| !p.is_nil()) {
        let Some(item) = s.item(p) else { break };
        // Rotmapparna heter likadant i alla miljöer; visa svenska namn som trädet gör.
        let root = match item.node_type {
            _ if !item.parent_id.is_nil() => None,
            NodeType::FolderConnections => Some("Anslutningar"),
            NodeType::FolderCredentials => Some("Inloggningsuppgifter"),
            NodeType::FolderApplications => Some("Program"),
            NodeType::FolderFavorites => Some("Favoriter"),
            NodeType::FolderLayouts => Some("Layouter"),
            NodeType::FolderViews => Some("Vyer"),
            _ => None,
        };
        parts.push(root.map(str::to_string).unwrap_or_else(|| item.text.clone()));
        cur = Some(item.parent_id);
        if parts.len() > 64 {
            break;
        }
    }
    parts.reverse();
    parts.join(" / ")
}

/// Vilken sorts mapp ett objekt hör hemma i (mappars typ följer rotmappen).
pub fn folder_family(t: NodeType) -> Option<NodeType> {
    Some(match t {
        NodeType::Connection | NodeType::Session | NodeType::FolderConnections => NodeType::FolderConnections,
        NodeType::Credential | NodeType::KeyFile | NodeType::FolderCredentials => NodeType::FolderCredentials,
        NodeType::Application | NodeType::FolderApplications => NodeType::FolderApplications,
        NodeType::FavoritesLink | NodeType::FolderLink | NodeType::FolderFavorites => NodeType::FolderFavorites,
        NodeType::Layout | NodeType::FolderLayouts => NodeType::FolderLayouts,
        NodeType::View | NodeType::FolderViews => NodeType::FolderViews,
        _ => return None,
    })
}

/// Kontrollerar att `parent` är en mapp av rätt sort för en nodtyp.
pub fn check_parent(s: &Snapshot, parent: Uuid, child: NodeType) -> R<()> {
    let p = s.item(parent).ok_or("Mappen finns inte")?;
    if !p.node_type.is_folder() {
        return Err("Målet är ingen mapp".into());
    }
    if folder_family(child) != Some(p.node_type) {
        let what = match folder_family(child) {
            Some(NodeType::FolderConnections) => "Anslutningar",
            Some(NodeType::FolderCredentials) => "Inloggningsuppgifter",
            Some(NodeType::FolderApplications) => "Program",
            Some(NodeType::FolderFavorites) => "Favoriter",
            _ => "rätt rotmapp",
        };
        return Err(format!("Objektet kan bara ligga under {what}"));
    }
    Ok(())
}

/// Flyttar ett objekt, men bara inom sin egen rotmapp (en anslutning hamnar aldrig bland
/// inloggningsuppgifterna).
pub fn move_checked(s: &mut Snapshot, id: Uuid, parent: Uuid) -> R<()> {
    let item = s.item(id).ok_or("Objektet finns inte")?;
    if item.parent_id == parent {
        return Ok(());
    }
    check_parent(s, parent, item.node_type)?;
    s.move_item(id, parent).map_err(|e| e.to_string())
}

fn set_external_id(s: &mut Snapshot, id: Uuid, external_id: Option<String>) -> R<()> {
    let ext = external_id.map(|e| e.trim().to_string()).filter(|e| !e.is_empty());
    let shared = s.items.iter().any(|i| i.id == id && i.user_id.is_nil());
    let Some(item) = s.items.iter_mut().find(|i| i.id == id && (i.user_id.is_nil() || !shared)) else {
        return Err("Objektet finns inte".into());
    };
    if item.external_id != ext {
        item.external_id = ext;
        let item = item.clone();
        s.changes.push(Change::UpsertItem(item));
    }
    Ok(())
}

/// Tangentnamn som webbvyns terminal känner igen (`KeyboardEvent.key`).
fn key_name(k: &str) -> Option<String> {
    let lower = k.to_ascii_lowercase();
    let named = [
        "ArrowUp", "ArrowDown", "ArrowLeft", "ArrowRight", "PageUp", "PageDown", "Home", "End", "Insert", "Delete", "Tab", "Enter",
        "Escape", "Backspace", "Space",
    ];
    if let Some(n) = named.iter().find(|n| n.eq_ignore_ascii_case(k)) {
        return Some(n.to_string());
    }
    let alias = match lower.as_str() {
        "up" => Some("ArrowUp"),
        "down" => Some("ArrowDown"),
        "left" => Some("ArrowLeft"),
        "right" => Some("ArrowRight"),
        "esc" => Some("Escape"),
        "del" => Some("Delete"),
        "ins" => Some("Insert"),
        "pgup" => Some("PageUp"),
        "pgdn" => Some("PageDown"),
        "return" => Some("Enter"),
        _ => None,
    };
    if let Some(a) = alias {
        return Some(a.into());
    }
    if let Some(n) = lower.strip_prefix('f').and_then(|n| n.parse::<u8>().ok()).filter(|n| (1..=24).contains(n)) {
        return Some(format!("F{n}"));
    }
    (k.len() == 1 && k.chars().all(|c| c.is_ascii_alphanumeric())).then(|| k.to_ascii_uppercase())
}

/// Normaliserar en tangentkombination ("ctrl + shift + f5" → "Ctrl+Shift+F5").
pub fn normalize_combo(s: &str) -> Option<String> {
    let (mut ctrl, mut alt, mut shift, mut key) = (false, false, false, None);
    for part in s.split('+').map(str::trim).filter(|p| !p.is_empty()) {
        match part.to_ascii_lowercase().as_str() {
            "ctrl" | "control" => ctrl = true,
            "alt" => alt = true,
            "shift" => shift = true,
            _ if key.is_none() => key = Some(key_name(part)?),
            _ => return None,
        }
    }
    let mut out = String::new();
    for (on, label) in [(ctrl, "Ctrl+"), (alt, "Alt+"), (shift, "Shift+")] {
        if on {
            out.push_str(label);
        }
    }
    out.push_str(&key?);
    Some(out)
}

/// Mappar SecureCRT:s VK-namn till webbvyns tangentnamn.
fn vk_name(vk: &str) -> Option<String> {
    let v = vk.strip_prefix("VK_")?;
    Some(match v {
        "PRIOR" => "PageUp".into(),
        "NEXT" => "PageDown".into(),
        "HOME" => "Home".into(),
        "END" => "End".into(),
        "INSERT" => "Insert".into(),
        "DELETE" => "Delete".into(),
        "UP" => "ArrowUp".into(),
        "DOWN" => "ArrowDown".into(),
        "LEFT" => "ArrowLeft".into(),
        "RIGHT" => "ArrowRight".into(),
        "TAB" => "Tab".into(),
        "RETURN" => "Enter".into(),
        "ESCAPE" => "Escape".into(),
        "BACK" => "Backspace".into(),
        f if f.starts_with('F') && f[1..].parse::<u8>().is_ok() => f.to_string(),
        c if c.len() == 1 && c.chars().all(|c| c.is_ascii_alphanumeric()) => c.to_string(),
        _ => return None,
    })
}

/// Importerar en SecureCRT-tangentfil (`.key`). Returnerar mappningar och antal rader som inte
/// kunde tas med (t.ex. VT-funktioner som `VT_KEYPAD_5`).
pub fn import_securecrt_keymap(text: &str) -> (Vec<(String, String)>, usize) {
    let mut out = Vec::new();
    let mut skipped = 0;
    for line in text.lines().map(|l| l.trim_end_matches('\r')) {
        let fields: Vec<&str> = line.split(['\t', ' ']).filter(|f| !f.is_empty()).collect();
        if fields.len() < 3 || fields[0].starts_with("Version") {
            continue;
        }
        let action = line.find('"').and_then(|start| line.rfind('"').filter(|end| *end > start).map(|end| &line[start + 1..end]));
        let (Some(name), Some(action)) = (vk_name(fields[1]), action) else {
            skipped += 1;
            continue;
        };
        let mut combo = String::new();
        for (flag, label) in [('C', "Ctrl+"), ('A', "Alt+"), ('S', "Shift+")] {
            if fields[0].contains(flag) {
                combo.push_str(label);
            }
        }
        combo.push_str(&name);
        out.push((combo, action.to_string()));
    }
    (out, skipped)
}

fn none_if_blank(v: &mut Option<String>) {
    match v.as_deref().map(str::trim) {
        Some("") => *v = None,
        Some(t) if t.len() != v.as_deref().map_or(0, str::len) => *v = Some(t.to_string()),
        _ => {}
    }
}

/// Kontrollerar och städar inställningar innan de sparas.
pub fn normalize_connection(mut s: ConnectionSettings, self_id: Option<Uuid>) -> R<ConnectionSettings> {
    s.host = s.host.trim().to_string();
    for opt in [&mut s.username, &mut s.domain, &mut s.identity_file, &mut s.shell_path, &mut s.url, &mut s.terminal.log_file, &mut s.rdp.gateway, &mut s.ip_address, &mut s.mac_address, &mut s.custom1, &mut s.custom2, &mut s.custom3] {
        none_if_blank(opt);
    }
    match s.protocol {
        Protocol::Serial => {
            s.serial.port = s.serial.port.trim().to_string();
            if s.serial.port.is_empty() {
                return Err("Ange serieport (t.ex. COM3)".into());
            }
            if !(5..=8).contains(&s.serial.data_bits) {
                return Err("Databitar ska vara 5–8".into());
            }
            if !(1..=2).contains(&s.serial.stop_bits) {
                return Err("Stoppbitar ska vara 1 eller 2".into());
            }
            if !(50..=4_000_000).contains(&s.serial.baud_rate) {
                return Err("Ogiltig överföringshastighet".into());
            }
        }
        Protocol::LocalShell => {
            if s.host.is_empty() {
                s.host = "localhost".into();
            }
        }
        Protocol::Http => {
            let url = s.url.clone().unwrap_or_default();
            if url.is_empty() && s.host.is_empty() {
                return Err("Ange en URL".into());
            }
            if s.host.is_empty() {
                s.host = url.split("://").nth(1).unwrap_or(&url).split(['/', ':']).next().unwrap_or_default().to_string();
            }
        }
        _ if s.host.is_empty() => return Err("Ange värd".into()),
        _ => {}
    }
    if s.port == Some(0) {
        return Err("Porten ska vara 1–65535".into());
    }
    if s.jump_host.is_some() && s.jump_host == self_id {
        return Err("En anslutning kan inte vara sin egen hopp-värd".into());
    }
    s.shell_args.retain(|a| !a.trim().is_empty());
    for f in &s.port_forwards {
        match f {
            PortForward::Local { bind_port, host, port } | PortForward::Remote { bind_port, host, port } => {
                if *bind_port == 0 || *port == 0 || host.trim().is_empty() {
                    return Err("Portforward: ange lokal port, värd och port".into());
                }
            }
            PortForward::Dynamic { bind_port } if *bind_port == 0 => return Err("Portforward: ange lokal port".into()),
            PortForward::Dynamic { .. } => {}
        }
    }
    let t = &mut s.terminal;
    if !(20..=1000).contains(&t.cols) || !(5..=500).contains(&t.rows) {
        return Err("Terminalstorlek: 20–1000 kolumner och 5–500 rader".into());
    }
    t.scrollback = t.scrollback.min(1_000_000);
    if !(6.0..=48.0).contains(&t.font_size) {
        return Err("Teckenstorlek ska vara 6–48".into());
    }
    if t.emulation.trim().is_empty() {
        t.emulation = "xterm-256color".into();
    }
    // Answerback med ersättningskoderna; äldre %-variabler konverteras (answerback.rs).
    if let Some(a) = t.answerback.as_mut() {
        *a = crate::answerback::convert_legacy(a);
    }
    let mut keymap = Vec::new();
    for (combo, text) in std::mem::take(&mut t.keymap) {
        if combo.trim().is_empty() && text.is_empty() {
            continue;
        }
        let c = normalize_combo(&combo).ok_or_else(|| format!("Okänd tangentkombination: {combo}"))?;
        keymap.push((c, text));
    }
    t.keymap = keymap;
    s.logon_actions.retain(|(w, a)| !(w.trim().is_empty() && a.trim().is_empty()));
    for (w, _) in &mut s.logon_actions {
        *w = w.trim().to_string();
    }
    Ok(s)
}

/// Variabelnamn: bokstäver, siffror och understreck.
pub fn normalize_variables(vars: Vec<(String, String)>) -> R<BTreeMap<String, String>> {
    let mut out = BTreeMap::new();
    for (k, v) in vars {
        let k = k.trim().to_string();
        if k.is_empty() && v.is_empty() {
            continue;
        }
        let k = k.strip_prefix("CUSTOM_").map(str::to_string).unwrap_or(k);
        if k.is_empty() || !k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
            return Err(format!("Ogiltigt variabelnamn: \"{k}\" (bara A–Z, 0–9 och _)"));
        }
        if out.keys().any(|e: &String| e.eq_ignore_ascii_case(&k)) {
            return Err(format!("Variabeln {k} finns redan"));
        }
        out.insert(k, v);
    }
    Ok(out)
}

// ---------- DTO:er ----------

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CredentialView {
    pub username: String,
    pub domain: Option<String>,
    pub has_password: bool,
    pub always_prompt: bool,
    /// Egna fält `Custom1–3` (`%CustomCred1%`–`%CustomCred3%`).
    pub custom: [String; 3],
}

/// En nyckelfil i redigeraren. Lösenfrasen skickas inte till
/// webbvyn; den sätts eller tas bort som ett lösenord.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct KeyFileView {
    pub filename: String,
    pub username: String,
    pub private_key: String,
    pub public_key: String,
    pub has_passphrase: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ItemDetails {
    pub id: Uuid,
    pub parent_id: Uuid,
    pub kind: &'static str,
    pub name: String,
    pub description: String,
    pub external_id: String,
    pub path: String,
    pub connection: Option<ConnectionSettings>,
    pub credential: Option<CredentialView>,
    pub key_file: Option<KeyFileView>,
    pub application: Option<ExtAppSettings>,
    /// Privat objekt (`Items.Private`).
    pub private: bool,
    /// Vad användaren får ändra i redigeraren (se `ItemPermissions`).
    pub rights: ItemPermissions,
    /// Behörigheterna är aktiverade i miljön (för förklaringarna i redigeraren).
    pub restricted: bool,
    /// Anslutningsmapp: `connection` är mappens standardvärden som anslutningar under den kan ärva.
    pub folder: bool,
    /// Var varje del av anslutningens inställningar kommer ifrån och dess användning (standard,
    /// ärvd, personlig), se `remotish_core::properties`.
    pub usage: Vec<SectionView>,
    /// Personliga värden finns (användaren har ett id i tabellen `Users`, alltså en Rocket-databas).
    pub personal_available: bool,
}

/// En del av anslutningsinställningarna i redigeraren.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SectionView {
    #[serde(flatten)]
    pub source: SectionSource,
    /// Namnet på mappen värdena ärvs från.
    pub from_name: Option<String>,
    /// Mappen som delen skulle ärva från (föräldern), om den är en anslutningsmapp.
    pub parent_name: Option<String>,
}

/// Användningen för en del som redigeraren sparar: användarens egen rad (`usage`, -1 = ta bort)
/// och, med `SetUseForAll`, den gemensamma raden (`for_all`, -1 = ta bort, utelämnad = orörd).
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageChoice {
    pub section: Section,
    pub usage: i32,
    #[serde(default)]
    pub for_all: Option<i32>,
}

/// Förutsättningarna för ett nytt objekt i en mapp (redigerarens läge "skapa").
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NewItemOptions {
    /// Privata objekt finns i miljön (Rocket-databas).
    pub private_available: bool,
    pub restricted: bool,
    pub rights: NewItemRights,
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum SaveRequest {
    Connection {
        id: Option<Uuid>,
        parent: Option<Uuid>,
        name: String,
        #[serde(default)]
        description: String,
        #[serde(default)]
        external_id: Option<String>,
        settings: Box<ConnectionSettings>,
        /// Nytt objekt: privat (None = standardvalet).
        #[serde(default)]
        private: Option<bool>,
        #[serde(default)]
        usage: Vec<UsageChoice>,
    },
    /// Anslutningsmappens standardvärden (som anslutningar under den kan ärva).
    Folder {
        id: Uuid,
        name: String,
        #[serde(default)]
        description: String,
        settings: Box<ConnectionSettings>,
        #[serde(default)]
        usage: Vec<UsageChoice>,
    },
    Credential {
        id: Option<Uuid>,
        parent: Option<Uuid>,
        name: String,
        #[serde(default)]
        description: String,
        username: String,
        #[serde(default)]
        domain: Option<String>,
        #[serde(default)]
        always_prompt: bool,
        /// Nytt lösenord (None = oförändrat).
        #[serde(default)]
        password: Option<String>,
        #[serde(default)]
        clear_password: bool,
        /// Egna fält `Custom1–3` (None = oförändrade).
        #[serde(default)]
        custom: Option<Vec<String>>,
        #[serde(default)]
        private: Option<bool>,
    },
    Application {
        id: Option<Uuid>,
        parent: Option<Uuid>,
        name: String,
        #[serde(default)]
        description: String,
        settings: ExtAppSettings,
        #[serde(default)]
        private: Option<bool>,
    },
    /// Nyckelfil (`KeyFile`, blocket `KeyFileProperties`).
    #[serde(rename = "keyfile")]
    KeyFile {
        id: Option<Uuid>,
        parent: Option<Uuid>,
        name: String,
        #[serde(default)]
        description: String,
        #[serde(default)]
        filename: String,
        #[serde(default)]
        username: String,
        #[serde(default)]
        private_key: String,
        #[serde(default)]
        public_key: String,
        /// Ny lösenfras (None = oförändrad).
        #[serde(default)]
        passphrase: Option<String>,
        #[serde(default)]
        clear_passphrase: bool,
        #[serde(default)]
        private: Option<bool>,
    },
}

/// Inloggningsfälten i en anslutning (inloggningskopplingen, `CredAssignment`).
fn credential_fields(s: &ConnectionSettings) -> (Option<String>, Option<String>, Option<Uuid>) {
    (s.username.clone(), s.domain.clone(), s.credential_id)
}

/// Mappens standardvärden: inget mål (värd, port, URL), övriga fält kontrolleras som för en anslutning.
pub fn normalize_folder(mut s: ConnectionSettings) -> R<ConnectionSettings> {
    s.host = "mapp".into();
    if s.protocol == Protocol::Serial && s.serial.port.trim().is_empty() {
        s.serial.port = "COM1".into();
    }
    let mut n = normalize_connection(s, None)?;
    n.host = String::new();
    n.port = None;
    n.url = None;
    Ok(n)
}

impl Controller {
    pub fn item_details(&self, id: Uuid) -> R<ItemDetails> {
        let s = &self.snapshot;
        // En favorit redigerar sitt mål.
        let id = s.resolve_link(id).filter(|t| s.item(*t).is_some()).unwrap_or(id);
        let item = s.item(id).ok_or("Objektet finns inte längre")?;
        let user = self.user_id();
        let with_settings = matches!(item.node_type, NodeType::Connection | NodeType::FolderConnections);
        let (effective, usage) = if with_settings { usage_views(s, id, user) } else { (None, Vec::new()) };
        Ok(ItemDetails {
            id,
            parent_id: item.parent_id,
            kind: node_kind(item.node_type),
            name: item.text.clone(),
            description: item.description.clone().unwrap_or_default(),
            external_id: item.external_id.clone().unwrap_or_default(),
            path: folder_path(s, id),
            connection: with_settings.then(|| effective.unwrap_or_default()),
            credential: (item.node_type == NodeType::Credential).then(|| {
                let c = s.credential_settings(id).unwrap_or_default();
                let f = |v: &Option<String>| v.clone().unwrap_or_default();
                CredentialView {
                    custom: [f(&c.custom1), f(&c.custom2), f(&c.custom3)],
                    username: c.username,
                    domain: c.domain,
                    has_password: c.protected_password.is_some(),
                    always_prompt: c.always_prompt,
                }
            }),
            key_file: (item.node_type == NodeType::KeyFile).then(|| {
                let k = s.key_file_settings(id).unwrap_or_default();
                KeyFileView {
                    filename: k.filename.unwrap_or_default(),
                    username: k.username.unwrap_or_default(),
                    private_key: k.private_key.unwrap_or_default(),
                    public_key: k.public_key.unwrap_or_default(),
                    has_passphrase: k.passphrase.is_some(),
                }
            }),
            application: (item.node_type == NodeType::Application).then(|| s.ext_app_settings(id).unwrap_or_default()),
            private: item.private,
            rights: self.guard().rights_for_tree(id),
            restricted: self.guard().active(),
            folder: item.node_type == NodeType::FolderConnections,
            usage,
            personal_available: !user.is_nil() || matches!(self.backend, crate::controller::Backend::RocketSql { .. }),
        })
    }

    /// Sparar anslutningens (eller mappens) inställningar del för del: först användningen (egen rad; gemensam rad med
    /// `SetUseForAll`), sedan varje ändrad del där den hör hemma enligt användningen – standard i
    /// det delade blocket (`_Edit_`, inloggningen dessutom `ChangeOfCreds` + `ChangeOfDefaultCreds`),
    /// personligt i användarens block (`_EditPer_`, inloggningen `ChangeOfCreds` +
    /// `ChangeOfPersonalCreds`). Ärvda delar sparas inte. Allt prövas på en kopia först.
    pub fn save_sections(&mut self, id: Uuid, mut edited: ConnectionSettings, usage: &[UsageChoice]) -> R<()> {
        // Personliga värden kräver ett id i tabellen `Users`; Remotish registrerar användaren
        // (`UserGetId`) först när det behövs.
        if self.user_id().is_nil() && usage.iter().any(|c| c.usage == PropertyUsage::Personal.code()) && matches!(self.backend, crate::controller::Backend::RocketSql { .. }) {
            self.rocket_user_id()?;
        }
        let user = self.user_id();
        let r = self.guard().rights_for_tree(id);
        let text = self.snapshot.item(id).map(|i| format!("”{}”", i.text)).unwrap_or_else(|| "objektet".into());
        let deny = |what: &str, ident: &str| format!("Behörighet saknas: du får inte {what} {text} (kräver behörigheten {ident}).");
        let mut work = self.snapshot.clone();
        work.changes.clear();
        let protocol = work.effective_connection(id, user).map(|e| e.settings.protocol).unwrap_or(edited.protocol);
        for c in usage.iter().filter(|c| c.section != Section::Connection) {
            let role = c.section.usage_role(protocol);
            let allowed = c.section.allowed(protocol);
            let own = (c.usage >= 0).then(|| PropertyUsage::from_code(c.usage));
            if let Some(u) = own {
                if !allowed.offers(u, !user.is_nil()) {
                    return Err(format!("{} kan inte vara {} (blocket tillåter det inte).", c.section.label(), u.label().to_lowercase()));
                }
                if u == PropertyUsage::Personal && user.is_nil() {
                    return Err("Personliga värden finns bara i Rocket-databaser (du saknar ett användar-id i miljön).".into());
                }
            }
            if work.usage_row(id, role, user).map(|u| u.usage) != own.map(PropertyUsage::code) {
                if !(r.settings || r.edit_personal) {
                    return Err(deny("ändra användningen av värdena för", "_Edit_ eller _EditPer_"));
                }
                work.set_usage(id, role, user, own).map_err(|e| e.to_string())?;
            }
            if let Some(fa) = c.for_all.filter(|_| !user.is_nil()) {
                let want = (fa >= 0).then(|| PropertyUsage::from_code(fa));
                if let Some(u) = want.filter(|u| !allowed.offers(*u, true)) {
                    return Err(format!("{} kan inte vara {} för alla användare.", c.section.label(), u.label().to_lowercase()));
                }
                if work.usage_row(id, role, Uuid::nil()).map(|u| u.usage) != want.map(PropertyUsage::code) {
                    if !r.set_use_for_all {
                        return Err(deny("bestämma användningen för alla användare på", security::SET_USE_FOR_ALL));
                    }
                    work.set_usage(id, role, Uuid::nil(), want).map_err(|e| e.to_string())?;
                }
            }
        }
        // Ärvda delar visar mappens värden (skrivskyddade) och sparas inte.
        if let Some(eff) = work.effective_connection(id, user) {
            for sec in Section::VARIABLE {
                if work.section_target(id, sec, protocol, user).is_none() {
                    sec.copy(&eff.settings, &mut edited);
                }
            }
        }
        let plan = work.plan_connection_save(id, user, &edited).map_err(|e| e.to_string())?;
        for (sec, target) in &plan {
            let (ok, ident) = match (sec, target.is_nil()) {
                (Section::Credentials, true) => (r.credentials, if r.settings { "ChangeOfCreds och ChangeOfDefaultCreds" } else { security::EDIT }),
                (_, true) => (r.settings, security::EDIT),
                (Section::Credentials, false) => (r.personal_credentials, "_EditPer_, ChangeOfCreds och ChangeOfPersonalCreds"),
                (_, false) => (r.edit_personal, security::EDIT_PERSONAL),
            };
            if !ok {
                let what = match (sec, target.is_nil()) {
                    (Section::Credentials, true) => "ändra inloggningsuppgifterna för",
                    (_, true) => "ändra inställningarna för",
                    (Section::Credentials, false) => "ändra dina personliga inloggningsuppgifter för",
                    (_, false) => "ändra dina personliga värden för",
                };
                return Err(deny(what, ident));
            }
        }
        work.apply_connection_save(id, user, &edited, &plan).map_err(|e| e.to_string())?;
        let mut changes = std::mem::take(&mut work.changes);
        work.changes = std::mem::take(&mut self.snapshot.changes);
        work.changes.append(&mut changes);
        self.snapshot = work;
        Ok(())
    }


    /// Fältkontrollerna i redigeraren för ett befintligt objekt:
    /// namn/beskrivning, övriga inställningar och inloggningskopplingen var för sig.
    fn require_fields(&self, id: Uuid, properties: bool, settings: bool, credentials: bool) -> R<()> {
        let g = self.guard();
        let r = g.rights_for_tree(id);
        let text = self.snapshot.item(id).map(|i| format!("”{}”", i.text)).unwrap_or_else(|| "objektet".into());
        let private = self.snapshot.item(id).is_some_and(|i| i.private);
        let deny = |what: &str, ident: &str| Err(format!("Behörighet saknas: du får inte {what} {text} (kräver behörigheten {ident})."));
        if properties && !r.properties {
            return deny("ändra namn eller beskrivning på", if private { security::PRIVATE } else { security::EDIT });
        }
        if settings && !r.settings {
            return deny("ändra inställningarna för", security::EDIT);
        }
        if credentials && !r.credentials {
            let ident = if r.settings { "ChangeOfCreds och ChangeOfDefaultCreds" } else { security::EDIT };
            return deny("ändra inloggningsuppgifterna för", ident);
        }
        Ok(())
    }

    /// Kontroller för ett nytt objekt: att det får skapas, om det blir privat och om
    /// inloggningskopplingen får sättas. Returnerar ägaren om objektet ska bli privat.
    fn prepare_new(&mut self, parent: Uuid, node_type: NodeType, private: Option<bool>, sets_credentials: bool) -> R<Option<Uuid>> {
        self.require_create(parent)?;
        let g = self.guard();
        let private = g.decide_private(parent, node_type, private, self.private_available())?;
        if sets_credentials && !g.new_item(parent, node_type).credentials {
            let text = self.snapshot.item(parent).map(|i| format!("”{}”", i.text)).unwrap_or_else(|| "mappen".into());
            return Err(format!(
                "Behörighet saknas: du får inte sätta inloggningsuppgifter på nya objekt i {text} (kräver ChangeOfCreds och ChangeOfDefaultCreds)."
            ));
        }
        self.new_item_owner(private)
    }

    /// Rocket-miljöer: användare/domän direkt på anslutningen utan länkad inloggningsuppgift.
    /// Blocket `CredAssignment` i Rockets format har inget användarfält, så användaren måste bäras av
    /// en kopplad inloggningsuppgift (nodtypen `Credential`, i den första tillåtna mappen under
    /// inloggningsuppgifterna). Remotish skapar en sådan inloggningsuppgift med användare och domän (aldrig lösenord) som
    /// `CredAssignment.CredentialsId` pekar på, medan Remotish behåller användaren direkt på
    /// anslutningen. Den blir privat när inloggningen är personlig (och privata objekt finns), annars
    /// delad så att andra användare ser samma användare.
    /// Inloggningsuppgiften känns igen på sitt `ExternalId` och återanvänds; den tas bort när
    /// anslutningen får en riktig inloggningsuppgift eller ingen användare.
    fn link_inline_credential(&mut self, id: Uuid, conn_name: &str, settings: &mut ConnectionSettings, usage: &[UsageChoice], new: bool) -> R<()> {
        if !self.snapshot.rocket_native_blocks {
            return Ok(());
        }
        let user = self.user_id();
        let current = self.snapshot.effective_connection(id, user).map(|e| e.settings);
        let protocol = current.as_ref().map(|c| c.protocol).unwrap_or(settings.protocol);
        // Raden som inloggningen sparas i, med de användningsval som sparas samtidigt.
        let mut work = self.snapshot.clone();
        let role = Section::Credentials.usage_role(protocol);
        for c in usage.iter().filter(|c| c.section == Section::Credentials) {
            let _ = work.set_usage(id, role, user, (c.usage >= 0).then(|| PropertyUsage::from_code(c.usage)));
            if let Some(fa) = c.for_all.filter(|_| !user.is_nil()) {
                let _ = work.set_usage(id, role, Uuid::nil(), (fa >= 0).then(|| PropertyUsage::from_code(fa)));
            }
        }
        let Some(target) = work.section_target(id, Section::Credentials, protocol, user) else { return Ok(()) };
        let changed = current.as_ref().is_none_or(|c| (&c.username, &c.domain, c.credential_id) != (&settings.username, &settings.domain, settings.credential_id));
        if !changed && !new {
            return Ok(());
        }
        self.link_inline_credential_at(id, conn_name, settings, target)
    }

    /// Skapar, återanvänder eller tar bort inloggningsuppgiften som bär anslutningens direkt angivna
    /// användare i Rockets format för raden `target` (nil = den delade, annars användarens personliga) och sätter
    /// `settings.rocket_inline_credential`. Används av redigeraren och av Multi-Edit (som skriver de
    /// delade blocken).
    pub(crate) fn link_inline_credential_at(&mut self, id: Uuid, conn_name: &str, settings: &mut ConnectionSettings, target: Uuid) -> R<()> {
        if !self.snapshot.rocket_native_blocks {
            return Ok(());
        }
        let existing = self.snapshot.inline_credential_of(id, target);
        match settings.username.clone().filter(|u| !u.is_empty()) {
            Some(username) if settings.credential_id.is_none() => {
                let cs = remotish_core::CredentialSettings { username, domain: settings.domain.clone(), protected_password: None, always_prompt: false, ..Default::default() };
                let cred = match existing {
                    Some(c) => {
                        self.snapshot.set_credential_settings(c, &cs).map_err(|e| e.to_string())?;
                        Some(c)
                    }
                    None => self.create_inline_credential(id, target, conn_name, &cs)?,
                };
                settings.rocket_inline_credential = cred;
            }
            _ => {
                if let Some(c) = existing {
                    let _ = self.snapshot.delete(c);
                }
            }
        }
        Ok(())
    }

    /// Skapar inloggningsuppgiften åt [`Controller::link_inline_credential`] i den första mappen under
    /// inloggningsuppgifterna där användaren får skapa objekt (rotmappen först). `None` om ingen mapp
    /// tillåter det (Rockets format får då ingen användare).
    fn create_inline_credential(&mut self, conn: Uuid, target: Uuid, conn_name: &str, cs: &remotish_core::CredentialSettings) -> R<Option<Uuid>> {
        let available = self.private_available();
        let decision = {
            let s = &self.snapshot;
            let mut folders: Vec<Uuid> = s.items.iter().filter(|i| i.node_type == NodeType::FolderCredentials && !i.parent_id.is_nil()).map(|i| i.id).collect();
            folders.sort_by_key(|f| (folder_path(s, *f).to_lowercase(), s.item(*f).map(|i| i.text.to_lowercase())));
            folders.insert(0, ids::ROOT_CREDENTIALS);
            let g = self.guard();
            match folders.into_iter().find(|f| s.item(*f).is_some() && g.new_item(*f, NodeType::Credential).allowed) {
                Some(folder) => Some((
                    folder,
                    g.decide_private(folder, NodeType::Credential, Some(!target.is_nil() && available), available)
                        .or_else(|_| g.decide_private(folder, NodeType::Credential, None, available))?,
                )),
                None => None,
            }
        };
        let Some((folder, private)) = decision else {
            self.set_status("Användaren kan inte sparas i Rockets format: du får inte skapa inloggningsuppgifter i någon mapp (kräver _CreateSubItems_ eller _Private_).");
            return Ok(None);
        };
        let owner = self.new_item_owner(private)?;
        let user = match &cs.domain {
            Some(d) => format!("{d}\\{}", cs.username),
            None => cs.username.clone(),
        };
        let name = format!("{conn_name} – {user}");
        let id = self.snapshot.add_inline_credential(folder, conn, target, &name, cs).map_err(|e| e.to_string())?;
        self.snapshot.set_description(id, Some(format!("Användaren för anslutningen ”{conn_name}” i Rocket (skapad av Remotish).")))
            .map_err(|e| e.to_string())?;
        self.mark_private(id, owner)?;
        Ok(Some(id))
    }

    fn mark_private(&mut self, id: Uuid, owner: Option<Uuid>) -> R<()> {
        match owner {
            Some(o) => self.snapshot.set_item_private(id, true, o).map_err(|e| e.to_string()),
            None => Ok(()),
        }
    }

    /// Sparar ett objekt från redigeraren och returnerar dess id.
    pub fn save_item(&mut self, req: SaveRequest) -> R<Uuid> {
        self.require_writable()?;
        // Fälten kontrolleras innan något ändras, så ett fel lämnar miljön orörd.
        let id = self.apply_save(req)?;
        self.persist();
        Ok(id)
    }

    fn apply_save(&mut self, req: SaveRequest) -> R<Uuid> {
        let e = |e: remotish_core::Error| e.to_string();
        match req {
            SaveRequest::Connection { id, parent, name, description, external_id, settings, private, usage } => {
                let name = valid_name(&name)?;
                let mut settings = normalize_connection(*settings, id)?;
                let id = match id {
                    Some(id) => {
                        self.expect_type(id, NodeType::Connection)?;
                        let item = self.snapshot.item(id).cloned().ok_or("Objektet finns inte längre")?;
                        let ext = external_id.as_deref().map(str::trim).filter(|e| !e.is_empty()).map(str::to_string);
                        let props = item.text != name || item.description.clone().unwrap_or_default() != description.trim() || item.external_id != ext;
                        self.require_fields(id, props, false, false)?;
                        // Ett fel lämnar miljön orörd (även en inloggningsuppgift som skapats för Rockets format).
                        let backup = self.snapshot.clone();
                        let result = self.link_inline_credential(id, &name, &mut settings, &usage, false).and_then(|()| self.save_sections(id, settings, &usage));
                        if let Err(err) = result {
                            self.snapshot = backup;
                            return Err(err);
                        }
                        self.snapshot.rename(id, &name).map_err(e)?;
                        id
                    }
                    None => {
                        let parent = parent.unwrap_or(ids::ROOT_CONNECTIONS);
                        check_parent(&self.snapshot, parent, NodeType::Connection)?;
                        let sets_creds = credential_fields(&settings) != (None, None, None);
                        let owner = self.prepare_new(parent, NodeType::Connection, private, sets_creds)?;
                        let id = self.snapshot.add_connection(parent, &name, &settings).map_err(e)?;
                        self.mark_private(id, owner)?;
                        if self.snapshot.rocket_native_blocks && settings.credential_id.is_none() && settings.username.is_some() {
                            // Rockets format får användaren via en inloggningsuppgift (se `link_inline_credential`).
                            let backup = self.snapshot.clone();
                            let result = self.link_inline_credential(id, &name, &mut settings, &[], true).and_then(|()| self.save_sections(id, settings, &[]));
                            if let Err(err) = result {
                                self.snapshot = backup;
                                return Err(err);
                            }
                        }
                        id
                    }
                };
                self.snapshot.set_description(id, Some(description.trim().to_string())).map_err(e)?;
                set_external_id(&mut self.snapshot, id, external_id)?;
                Ok(id)
            }
            SaveRequest::Folder { id, name, description, settings, usage } => {
                self.expect_type(id, NodeType::FolderConnections)?;
                let item = self.snapshot.item(id).cloned().ok_or("Objektet finns inte längre")?;
                let root = item.parent_id.is_nil();
                let name = if root { item.text.clone() } else { valid_name(&name)? };
                let props = item.text != name || item.description.clone().unwrap_or_default() != description.trim();
                self.require_fields(id, props, false, false)?;
                let settings = normalize_folder(*settings)?;
                self.save_sections(id, settings, &usage)?;
                if !root {
                    self.snapshot.rename(id, &name).map_err(e)?;
                }
                self.snapshot.set_description(id, Some(description.trim().to_string())).map_err(e)?;
                Ok(id)
            }
            SaveRequest::Credential { id, parent, name, description, username, domain, always_prompt, password, clear_password, custom, private } => {
                let name = valid_name(&name)?;
                let mut settings = id.and_then(|id| self.snapshot.credential_settings(id)).unwrap_or_default();
                let before = settings.clone();
                settings.username = username.trim().to_string();
                settings.domain = domain.map(|d| d.trim().to_string()).filter(|d| !d.is_empty());
                settings.always_prompt = always_prompt;
                if let Some(c) = custom {
                    let v = |i: usize| c.get(i).map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
                    (settings.custom1, settings.custom2, settings.custom3) = (v(0), v(1), v(2));
                }
                if clear_password {
                    settings.protected_password = None;
                }
                if let Some(p) = password.filter(|p| !p.is_empty()) {
                    settings.protected_password = Some(secret::protect_password(&p).map_err(e)?);
                }
                let id = match id {
                    Some(id) => {
                        self.expect_type(id, NodeType::Credential)?;
                        let item = self.snapshot.item(id).cloned().ok_or("Objektet finns inte längre")?;
                        let props = item.text != name || item.description.clone().unwrap_or_default() != description.trim();
                        self.require_fields(id, props, settings != before, false)?;
                        self.snapshot.rename(id, &name).map_err(e)?;
                        self.snapshot.set_credential_settings(id, &settings).map_err(e)?;
                        id
                    }
                    None => {
                        let parent = parent.unwrap_or(ids::ROOT_CREDENTIALS);
                        check_parent(&self.snapshot, parent, NodeType::Credential)?;
                        let owner = self.prepare_new(parent, NodeType::Credential, private, false)?;
                        let id = self.snapshot.add_credential(parent, &name, &settings).map_err(e)?;
                        self.mark_private(id, owner)?;
                        id
                    }
                };
                self.snapshot.set_description(id, Some(description.trim().to_string())).map_err(e)?;
                Ok(id)
            }
            SaveRequest::KeyFile { id, parent, name, description, filename, username, private_key, public_key, passphrase, clear_passphrase, private } => {
                let name = valid_name(&name)?;
                let mut key = id.and_then(|id| self.snapshot.key_file_settings(id)).unwrap_or_default();
                let before = key.clone();
                let text = |v: String| Some(v.trim().to_string()).filter(|v| !v.is_empty());
                key.filename = text(filename);
                key.username = text(username);
                // Nycklar sparas som de klistrats in (radbrytningar betyder något i PEM/PPK).
                key.private_key = Some(private_key).filter(|k| !k.trim().is_empty());
                key.public_key = text(public_key);
                if clear_passphrase {
                    key.passphrase = None;
                }
                if let Some(p) = passphrase.filter(|p| !p.is_empty()) {
                    key.passphrase = Some(p);
                }
                if key.private_key.is_none() && key.filename.is_none() {
                    return Err("Ange den privata nyckeln eller en nyckelfil".into());
                }
                let id = match id {
                    Some(id) => {
                        self.expect_type(id, NodeType::KeyFile)?;
                        let item = self.snapshot.item(id).cloned().ok_or("Objektet finns inte längre")?;
                        let props = item.text != name || item.description.clone().unwrap_or_default() != description.trim();
                        self.require_fields(id, props, key != before, false)?;
                        self.snapshot.rename(id, &name).map_err(e)?;
                        self.snapshot.set_key_file(id, &key).map_err(e)?;
                        id
                    }
                    None => {
                        let parent = parent.unwrap_or(ids::ROOT_CREDENTIALS);
                        check_parent(&self.snapshot, parent, NodeType::KeyFile)?;
                        // Nytt objekt: privat utan `_CreateSubItems_` (med `_Private_`).
                        let owner = self.prepare_new(parent, NodeType::KeyFile, private, false)?;
                        let id = self.snapshot.add_key_file(parent, &name, &key).map_err(e)?;
                        self.mark_private(id, owner)?;
                        id
                    }
                };
                self.snapshot.set_description(id, Some(description.trim().to_string())).map_err(e)?;
                Ok(id)
            }
            SaveRequest::Application { id, parent, name, description, mut settings, private } => {
                let name = valid_name(&name)?;
                settings.filename = settings.filename.trim().to_string();
                if settings.filename.is_empty() {
                    return Err("Ange program (sökväg till .exe)".into());
                }
                settings.max_wait_time_exit = settings.max_wait_time_exit.clamp(1, 3600);
                let id = match id {
                    Some(id) => {
                        self.expect_type(id, NodeType::Application)?;
                        let item = self.snapshot.item(id).cloned().ok_or("Objektet finns inte längre")?;
                        let props = item.text != name || item.description.clone().unwrap_or_default() != description.trim();
                        let other = self.snapshot.ext_app_settings(id).unwrap_or_default() != settings;
                        self.require_fields(id, props, other, false)?;
                        self.snapshot.rename(id, &name).map_err(e)?;
                        self.snapshot.set_ext_app_settings(id, &settings).map_err(e)?;
                        id
                    }
                    None => {
                        let parent = parent.unwrap_or(ids::ROOT_APPLICATIONS);
                        check_parent(&self.snapshot, parent, NodeType::Application)?;
                        let owner = self.prepare_new(parent, NodeType::Application, private, false)?;
                        let id = self.snapshot.add_application(parent, &name, &settings).map_err(e)?;
                        self.mark_private(id, owner)?;
                        id
                    }
                };
                self.snapshot.set_description(id, Some(description.trim().to_string())).map_err(e)?;
                Ok(id)
            }
        }
    }

    fn expect_type(&self, id: Uuid, t: NodeType) -> R<()> {
        match self.snapshot.item(id) {
            Some(i) if i.node_type == t => Ok(()),
            Some(_) => Err("Objektet har en annan typ".into()),
            None => Err("Objektet finns inte längre".into()),
        }
    }
}

fn valid_name(name: &str) -> R<String> {
    let n = name.trim();
    if n.is_empty() {
        return Err("Ange ett namn".into());
    }
    Ok(n.to_string())
}

// ---------- val i redigeraren ----------

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Choice {
    pub id: Uuid,
    pub name: String,
    pub path: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProtocolChoice {
    pub value: Protocol,
    pub label: &'static str,
    pub default_port: Option<u16>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EditorOptions {
    pub protocols: Vec<ProtocolChoice>,
    pub credentials: Vec<Choice>,
    /// Nyckelfilerna (`KeyFile`, alla nyckelfiler i miljön).
    pub key_files: Vec<Choice>,
    pub jump_hosts: Vec<Choice>,
    pub applications: Vec<Choice>,
    pub serial_ports: Vec<String>,
    pub default_shell: String,
    pub variables: Vec<String>,
}

fn choices(s: &Snapshot, pred: impl Fn(&remotish_core::Item) -> bool) -> Vec<Choice> {
    let mut v: Vec<Choice> = s.items.iter().filter(|i| pred(i)).map(|i| Choice { id: i.id, name: i.text.clone(), path: folder_path(s, i.id) }).collect();
    v.sort_by_key(|c| (c.path.to_lowercase(), c.name.to_lowercase()));
    v.dedup_by_key(|c| c.id);
    v
}

#[tauri::command]
pub fn item_get(state: State<Shared>, id: Uuid) -> R<ItemDetails> {
    state.lock().item_details(id)
}

/// Effektiva inställningar och var varje del kommer ifrån.
pub fn usage_views(s: &Snapshot, id: Uuid, user: Uuid) -> (Option<ConnectionSettings>, Vec<SectionView>) {
    let Some(e) = s.effective_connection(id, user) else { return (None, Vec::new()) };
    let parent_name = remotish_core::properties::inherit_parent(&s.items, id).and_then(|p| s.item(p)).map(|p| p.text.clone());
    let views = e
        .sections
        .iter()
        .map(|src| SectionView {
            from_name: src.inherited_from.and_then(|f| s.item(f)).map(|f| f.text.clone()),
            parent_name: parent_name.clone(),
            source: src.clone(),
        })
        .collect();
    (Some(e.settings), views)
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UsagePreview {
    pub connection: Option<ConnectionSettings>,
    pub usage: Vec<SectionView>,
}

/// Förhandsvisning i redigeraren: vilka värden som gäller om användningen ändras (sidan
/// laddas om med de nya värdena när knappen Standard/Ärvd/Personlig väljs). Inget sparas.
#[tauri::command]
pub fn item_usage_preview(state: State<Shared>, id: Uuid, usage: Vec<UsageChoice>) -> R<UsagePreview> {
    let c = state.lock();
    let user = c.user_id();
    let mut work = c.snapshot.clone();
    let protocol = work.effective_connection(id, user).map(|e| e.settings.protocol).ok_or("Objektet har inga anslutningsinställningar")?;
    for ch in usage.iter().filter(|c| c.section != Section::Connection) {
        let role = ch.section.usage_role(protocol);
        let own = (ch.usage >= 0).then(|| PropertyUsage::from_code(ch.usage));
        work.set_usage(id, role, user, own).map_err(|e| e.to_string())?;
        if let Some(fa) = ch.for_all.filter(|_| !user.is_nil()) {
            work.set_usage(id, role, Uuid::nil(), (fa >= 0).then(|| PropertyUsage::from_code(fa))).map_err(|e| e.to_string())?;
        }
    }
    let (connection, usage) = usage_views(&work, id, user);
    Ok(UsagePreview { connection, usage })
}

#[tauri::command]
pub fn item_save(state: State<Shared>, request: SaveRequest) -> R<Uuid> {
    state.lock().save_item(request)
}

fn node_type_of_kind(kind: &str) -> R<NodeType> {
    Ok(match kind {
        "connection" => NodeType::Connection,
        "credential" => NodeType::Credential,
        "application" => NodeType::Application,
        "keyfile" => NodeType::KeyFile,
        "folder" => NodeType::FolderConnections,
        _ => return Err(format!("Okänd objekttyp: {kind}")),
    })
}

/// Förutsättningarna för ett nytt objekt i mappen (privat/delat och inloggningskoppling).
#[tauri::command]
pub fn item_new_options(state: State<Shared>, parent: Uuid, kind: String) -> R<NewItemOptions> {
    let c = state.lock();
    let g = c.guard();
    Ok(NewItemOptions { private_available: c.private_available(), restricted: g.active(), rights: g.new_item(parent, node_type_of_kind(&kind)?) })
}

/// Gör ett privat objekt delat ("Gör delat"):
/// objektet och alla privata objekt under det. Kräver den globala `AllowPrivateToPublic`,
/// `_CreateSubItems_` på föräldern och en förälder som inte är privat.
#[tauri::command]
pub fn item_make_public(state: State<Shared>, id: Uuid) -> R<usize> {
    let mut c = state.lock();
    c.require_writable()?;
    let item = c.snapshot.item(id).cloned().ok_or("Objektet finns inte längre")?;
    if !item.private {
        return Err("Objektet är redan delat.".into());
    }
    if c.guard().active() && !c.guard().rights_for_tree(id).make_public {
        return Err(format!(
            "Behörighet saknas: du får inte göra ”{}” delat (kräver den globala behörigheten {} och {} i mappen ovanför).",
            item.text,
            security::ALLOW_PRIVATE_TO_PUBLIC,
            security::CREATE_SUB_ITEMS
        ));
    }
    let n = c.snapshot.make_public(id).map_err(|e| e.to_string())?;
    c.persist();
    Ok(n)
}

impl Controller {
    /// Det sparade lösenordet i en inloggningsuppgift (Remotish DPAPI-skyddade lösenord; lösenord
    /// krypterade i Rockets format dekrypteras inte). `copy` väljer regeln för att kopiera i stället
    /// för att visa.
    fn credential_password(&self, id: Uuid, copy: bool) -> R<String> {
        let item = self.snapshot.item(id).cloned().ok_or("Objektet finns inte längre")?;
        if item.node_type != NodeType::Credential {
            return Err("Objektet är ingen inloggningsuppgift".into());
        }
        if self.snapshot.security.settings.hide_options_to_show_pwd {
            return Err(crate::tree_actions::HIDDEN_PASSWORD.into());
        }
        let g = self.guard();
        let r = g.rights_for_tree(id);
        if !r.read {
            return Err(format!("Behörighet saknas: du får inte läsa ”{}” (kräver behörigheten {}).", item.text, security::READ));
        }
        if copy && !r.copy_password {
            return Err(format!(
                "Behörighet saknas: du får inte kopiera lösenordet i den delade inloggningsuppgiften ”{}” (kräver miljöinställningen AllowParsingPublicPwd och den globala behörigheten {}).",
                item.text,
                security::ALLOW_COPY_PUBLIC_PWD
            ));
        }
        if !copy && !r.reveal_password {
            return Err(format!(
                "Behörighet saknas: du får inte visa lösenordet i den delade inloggningsuppgiften ”{}” (kräver den globala behörigheten {}).",
                item.text,
                security::SHOW_HIDE_PUBLIC_PWD
            ));
        }
        let protected = self.snapshot.credential_settings(id).and_then(|c| c.protected_password).ok_or("Inget lösenord är sparat i Remotish för den här inloggningsuppgiften.")?;
        secret::unprotect_password(&protected).map_err(|e| format!("Lösenordet kunde inte läsas (det är skyddat för en annan Windows-användare eller dator): {e}"))
    }
}

/// Visar det sparade lösenordet (knappen i lösenordsfältet; `ShowHidePublicPwd` för delade).
#[tauri::command]
pub fn credential_reveal_password(state: State<Shared>, id: Uuid) -> R<String> {
    state.lock().credential_password(id, false)
}

/// Kopierar det sparade lösenordet till Windows urklipp ("Kopiera lösenord"). Lösenordet
/// skickas aldrig till webbvyn.
#[tauri::command]
pub fn credential_copy_password(state: State<Shared>, id: Uuid) -> R<()> {
    let mut c = state.lock();
    let copy = c.credential_copy(id)?;
    c.copy_password_to_clipboard(copy)
}

impl Controller {
    /// "Kopiera lösenord" på en inloggningsuppgift:
    /// med sparat lösenord (och inte "fråga alltid") kopieras det och ändringsloggen får
    /// "PasswordCopied", annars töms urklippet.
    fn credential_copy(&self, id: Uuid) -> R<crate::tree_actions::PasswordCopy> {
        use crate::tree_actions::PasswordCopy;
        let item = self.snapshot.item(id).cloned().ok_or("Objektet finns inte längre")?;
        let cred = self.snapshot.credential_settings(id);
        if cred.as_ref().is_some_and(|c| c.always_prompt) {
            self.credential_password(id, true).map(|_| ()).or_else(|e| if e.contains("Inget lösenord") { Ok(()) } else { Err(e) })?;
            return Ok(PasswordCopy::Nothing(format!("”{}” frågar alltid efter lösenordet – det finns inget att kopiera.", item.text)));
        }
        match self.credential_password(id, true) {
            Ok(password) => Ok(PasswordCopy::Copy { password, credential: id, name: item.text }),
            Err(e) if e.starts_with("Inget lösenord") => Ok(PasswordCopy::Nothing(e)),
            Err(e) => Err(e),
        }
    }
}

#[tauri::command]
pub fn editor_options(state: State<Shared>) -> EditorOptions {
    let c = state.lock();
    let s = &c.snapshot;
    // Med aktiverade behörigheter listas bara objekt som syns för användaren (andras privata
    // objekt och objekt utan `_Read_` är dolda).
    let g = c.guard();
    let seen = |i: &remotish_core::Item| !g.active() || g.item(i.id).read;
    EditorOptions {
        protocols: EDITABLE_PROTOCOLS.iter().map(|p| ProtocolChoice { value: *p, label: p.label(), default_port: p.default_port() }).collect(),
        credentials: choices(s, |i| i.node_type == NodeType::Credential && seen(i)),
        key_files: choices(s, |i| i.node_type == NodeType::KeyFile && seen(i)),
        jump_hosts: choices(s, |i| i.node_type == NodeType::Connection && seen(i) && s.connection_settings(i.id).is_some_and(|c| c.protocol == Protocol::Ssh)),
        applications: choices(s, |i| i.node_type == NodeType::Application && seen(i)),
        serial_ports: remotish_session::serial::available_ports(),
        default_shell: remotish_session::local::default_shell(),
        variables: s.variables().into_keys().collect(),
    }
}

/// En nyckelfil som lästs in från disk (knappen i fältet Filnamn).
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct KeyFileImport {
    pub filename: String,
    pub private_key: Option<String>,
    pub public_key: Option<String>,
}

/// Läser en nyckelfil: sökvägen blir `Filename` och innehållet den privata nyckeln (text med
/// `PRIVATE KEY` eller `PuTTY-User-Key-File`), den publika (börjar med `ssh-` eller innehåller
/// `PUBLIC KEY`) eller annars den privata.
pub fn import_key_file(path: &str) -> R<KeyFileImport> {
    let path = path.trim();
    let bytes = std::fs::read(path).map_err(|e| format!("Kunde inte läsa {path}: {e}"))?;
    if bytes.len() > 1_000_000 {
        return Err("Filen är för stor för att vara en SSH-nyckel".into());
    }
    let text = String::from_utf8_lossy(&bytes).trim_start_matches('\u{feff}').to_string();
    let mut out = KeyFileImport { filename: path.to_string(), private_key: None, public_key: None };
    match remotish_core::rocket_native::classify_key_text(&text) {
        Some(remotish_core::rocket_native::KeyText::Public) => out.public_key = Some(text.trim().to_string()),
        Some(remotish_core::rocket_native::KeyText::Private) => out.private_key = Some(text.replace("\r\n", "\n")),
        None => {}
    }
    Ok(out)
}

#[tauri::command]
pub fn key_file_import(path: String) -> R<KeyFileImport> {
    import_key_file(&path)
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct KeymapImport {
    pub keymap: Vec<(String, String)>,
    pub skipped: usize,
}

#[tauri::command]
pub fn keymap_import(path: String) -> R<KeymapImport> {
    let text = std::fs::read_to_string(path.trim()).map_err(|e| format!("Kunde inte läsa {path}: {e}"))?;
    let (keymap, skipped) = import_securecrt_keymap(&text);
    Ok(KeymapImport { keymap, skipped })
}

/// Flyttar ett objekt (dra och släpp, klipp ut/klistra in) inom samma rotmapp.
#[tauri::command]
pub fn item_move_to(state: State<Shared>, id: Uuid, parent: Uuid) -> R<()> {
    let mut c = state.lock();
    c.require_move(id, parent)?;
    move_checked(&mut c.snapshot, id, parent)?;
    c.persist();
    Ok(())
}

// ---------- variabler ----------

#[tauri::command]
pub fn variables_get(state: State<Shared>) -> Vec<(String, String)> {
    state.lock().snapshot.variables().into_iter().collect()
}

#[tauri::command]
pub fn variables_set(state: State<Shared>, variables: Vec<(String, String)>) -> R<usize> {
    let vars = normalize_variables(variables)?;
    let mut c = state.lock();
    c.require_writable()?;
    c.snapshot.set_variables(&vars).map_err(|e| e.to_string())?;
    c.persist();
    c.set_status(format!("Sparade {} variabler", vars.len()));
    Ok(vars.len())
}

// ---------- egenskaper och behörigheter ----------

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GroupRights {
    pub group: String,
    pub idents: Vec<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SecurityInfo {
    pub direct: Vec<GroupRights>,
    pub me: String,
    /// "admin", "unrestricted" (behörigheter ej aktiverade i miljön) eller "granted".
    pub effective: &'static str,
    pub idents: Vec<String>,
    /// Objektet rättigheterna ärvs från (om inte objektet självt).
    pub inherited_from: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BlockInfo {
    pub role: String,
    pub label: &'static str,
    pub size: usize,
    pub personal: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ItemInfo {
    pub id: Uuid,
    pub kind: &'static str,
    pub path: String,
    pub shared: bool,
    pub private: bool,
    pub external_id: Option<String>,
    pub children: usize,
    pub favorite: bool,
    pub security: Option<SecurityInfo>,
    pub blocks: Vec<BlockInfo>,
}

fn block_label(role: Uuid) -> &'static str {
    use remotish_store_rocket_sql::rocket_blocks as rb;
    match role {
        REMOTISH_CONNECTION_BLOCK => "Remotish-anslutning",
        REMOTISH_CREDENTIAL_BLOCK => "Remotish-inloggning",
        remotish_core::extapp::VARIABLES_BLOCK => "Remotish-variabler",
        rb::CONNECTION_PROPERTIES => "Rocket: anslutning",
        rb::EXTAPP_PROPERTIES => "Rocket: externt program",
        rb::CREDENTIAL_PROPERTIES => "Rocket: inloggning",
        rb::FOLDER_CONNECTION => "Rocket: mappanslutning",
        rb::CRED_ASSIGNMENT => "Rocket: inloggningskoppling",
        rb::RDP_CONNECTION => "Rocket: RDP",
        rb::RDP_GATEWAY => "Rocket: RD Gateway",
        rb::SSH_CONNECTION => "Rocket: SSH",
        rb::OPENSSH_CONNECTION => "Rocket: OpenSSH",
        rb::TELNET_CONNECTION => "Rocket: Telnet",
        rb::VNC_CONNECTION => "Rocket: VNC",
        remotish_core::properties::blocks::BASE_DISPLAY => "Rocket: visning",
        remotish_core::properties::blocks::RDP_EXPERIENCE => "Rocket: RDP-upplevelse",
        remotish_core::properties::blocks::RDP_RESOURCES => "Rocket: RDP-resurser",
        remotish_core::properties::blocks::KEY_FILE_PROPERTIES => "Rocket: nyckelfil",
        remotish_core::properties::blocks::SFTP_CONNECTION => "Rocket: SFTP",
        remotish_core::properties::blocks::CONNECTION_PRE_POST_APP => "Rocket: program före/efter",
        _ => "Okänt block",
    }
}

pub fn item_info(s: &Snapshot, id: Uuid, user: &CurrentUser) -> R<ItemInfo> {
    let item = s.item(id).ok_or("Objektet finns inte längre")?;
    let security = (!s.security.is_empty()).then(|| {
        let direct = s
            .security
            .assignments_of(id)
            .into_iter()
            .map(|(g, idents)| GroupRights { group: s.security.group(g).map(|g| g.name.clone()).unwrap_or_else(|| g.to_string()), idents })
            .collect();
        let me = if user.domain.is_empty() { user.username.clone() } else { format!("{}\\{}", user.domain, user.username) };
        let (effective, idents, inherited_from) = match s.security.effective(&s.items, id, user) {
            Rights::Admin => ("admin", Vec::new(), None),
            Rights::Unrestricted => ("unrestricted", Vec::new(), None),
            Rights::Granted { idents, from } => {
                ("granted", idents.into_iter().collect(), (from != id).then(|| s.item(from).map(|i| i.text.clone()).unwrap_or_else(|| from.to_string())))
            }
        };
        SecurityInfo { direct, me, effective, idents, inherited_from }
    });
    Ok(ItemInfo {
        id,
        kind: node_kind(item.node_type),
        path: folder_path(s, id),
        shared: item.is_shared(),
        private: item.private,
        external_id: item.external_id.clone(),
        children: s.items.iter().filter(|i| i.parent_id == id).count(),
        favorite: s.favorite_of(id).is_some(),
        security,
        blocks: s
            .properties_of(id)
            .map(|b| BlockInfo { role: b.role_property_id.to_string(), label: block_label(b.role_property_id), size: b.data.len(), personal: !b.user_id.is_nil() })
            .collect(),
    })
}

#[tauri::command]
pub fn item_info_get(state: State<Shared>, id: Uuid) -> R<ItemInfo> {
    let c = state.lock();
    item_info(&c.snapshot, id, &crate::rights::current_user(&c.snapshot))
}

#[cfg(test)]
mod tests {
    use super::*;
    use remotish_core::CredentialSettings;

    #[test]
    fn combos_normalized_to_dom_key_names() {
        assert_eq!(normalize_combo("F5").as_deref(), Some("F5"));
        assert_eq!(normalize_combo("shift + ctrl + f12").as_deref(), Some("Ctrl+Shift+F12"));
        assert_eq!(normalize_combo("Alt+k").as_deref(), Some("Alt+K"));
        assert_eq!(normalize_combo("pgup").as_deref(), Some("PageUp"));
        assert_eq!(normalize_combo("Ctrl+").as_deref(), None);
        assert_eq!(normalize_combo("Hyper+X").as_deref(), None);
        assert_eq!(normalize_combo("F5+F6").as_deref(), None);
    }

    #[test]
    fn imports_securecrt_keymap_file() {
        let text = "Version = 1\r\nN\tVK_CLEAR            \tVT_KEYPAD_5\r\nN       VK_F1   \"\\e[M\"\r\nSC\tVK_F5\t\"show run\\r\"\r\nN VK_PRIOR \"x\"\r\n";
        let (map, skipped) = import_securecrt_keymap(text);
        assert_eq!(map, vec![("F1".into(), "\\e[M".into()), ("Ctrl+Shift+F5".into(), "show run\\r".into()), ("PageUp".into(), "x".into())]);
        assert_eq!(skipped, 1);
        for (c, _) in &map {
            assert_eq!(normalize_combo(c).as_deref(), Some(c.as_str()), "importerade kombinationer är giltiga");
        }
    }

    /// Import av en nyckelfil: sökvägen blir `Filename`, innehållet privat eller publik nyckel.
    #[test]
    fn imports_key_files() {
        let dir = std::env::temp_dir().join(format!("remotish-keyimport-{}", Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        let private = dir.join("id_ed25519");
        std::fs::write(&private, "-----BEGIN OPENSSH PRIVATE KEY-----\r\nabc\r\n-----END OPENSSH PRIVATE KEY-----\r\n").unwrap();
        let k = import_key_file(private.to_str().unwrap()).unwrap();
        assert_eq!(k.filename, private.to_str().unwrap());
        assert_eq!(k.private_key.as_deref(), Some("-----BEGIN OPENSSH PRIVATE KEY-----\nabc\n-----END OPENSSH PRIVATE KEY-----\n"));
        assert_eq!(k.public_key, None);
        let public = dir.join("id_ed25519.pub");
        std::fs::write(&public, "ssh-ed25519 AAAAC3Nz a@b\n").unwrap();
        let k = import_key_file(public.to_str().unwrap()).unwrap();
        assert_eq!((k.private_key, k.public_key.as_deref()), (None, Some("ssh-ed25519 AAAAC3Nz a@b")));
        assert!(import_key_file(dir.join("saknas").to_str().unwrap()).is_err());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn connection_validation() {
        let s = ConnectionSettings { host: "  ".into(), ..Default::default() };
        assert_eq!(normalize_connection(s, None).unwrap_err(), "Ange värd");
        let mut s = ConnectionSettings { host: " sw01 ".into(), username: Some(" ".into()), ..Default::default() };
        s.terminal.keymap = vec![("ctrl+f5".into(), "x".into()), (String::new(), String::new())];
        s.logon_actions = vec![("login:".into(), "admin".into()), (" ".into(), "".into())];
        let n = normalize_connection(s, None).unwrap();
        assert_eq!((n.host.as_str(), n.username.as_ref()), ("sw01", None));
        assert_eq!(n.terminal.keymap, vec![("Ctrl+F5".to_string(), "x".to_string())]);
        assert_eq!(n.logon_actions.len(), 1);

        let local = ConnectionSettings { protocol: Protocol::LocalShell, ..Default::default() };
        assert_eq!(normalize_connection(local, None).unwrap().host, "localhost");
        let http = ConnectionSettings { protocol: Protocol::Http, url: Some("https://intra.local/app".into()), ..Default::default() };
        assert_eq!(normalize_connection(http, None).unwrap().host, "intra.local");
        let serial = ConnectionSettings { protocol: Protocol::Serial, serial: remotish_core::settings::SerialSettings { port: " ".into(), ..Default::default() }, ..Default::default() };
        assert!(normalize_connection(serial, None).is_err());

        let id = Uuid::new_v4();
        let jump = ConnectionSettings { host: "h".into(), jump_host: Some(id), ..Default::default() };
        assert!(normalize_connection(jump, Some(id)).is_err());
        let mut fw = ConnectionSettings { host: "h".into(), ..Default::default() };
        fw.port_forwards = vec![PortForward::Local { bind_port: 8080, host: "".into(), port: 80 }];
        assert!(normalize_connection(fw, None).is_err());
        let mut bad = ConnectionSettings { host: "h".into(), ..Default::default() };
        bad.terminal.keymap = vec![("Hyper+Q".into(), "x".into())];
        assert!(normalize_connection(bad.clone(), None).unwrap_err().contains("Hyper+Q"));
        bad.terminal.keymap.clear();
        bad.terminal.cols = 5;
        assert!(normalize_connection(bad, None).is_err());
    }

    #[test]
    fn variables_validated() {
        let v = normalize_variables(vec![("CUSTOM_SAP".into(), "1".into()), ("jump".into(), "b".into()), ("".into(), "".into())]).unwrap();
        assert_eq!(v.keys().cloned().collect::<Vec<_>>(), vec!["SAP".to_string(), "jump".to_string()]);
        assert!(normalize_variables(vec![("a b".into(), "1".into())]).is_err());
        assert!(normalize_variables(vec![("X".into(), "1".into()), ("x".into(), "2".into())]).is_err());
    }

    #[test]
    fn moves_stay_within_their_root() {
        let mut s = Snapshot::with_rocket_roots();
        let folder = s.add_folder(ids::ROOT_CONNECTIONS, "Kunder").unwrap();
        let conn = s.add_connection(ids::ROOT_CONNECTIONS, "srv", &ConnectionSettings { host: "srv".into(), ..Default::default() }).unwrap();
        let cred = s.add_credential(ids::ROOT_CREDENTIALS, "adm", &CredentialSettings::default()).unwrap();
        move_checked(&mut s, conn, folder).unwrap();
        assert_eq!(s.item(conn).unwrap().parent_id, folder);
        assert_eq!(folder_path(&s, conn), "Anslutningar / Kunder");
        assert!(move_checked(&mut s, conn, ids::ROOT_CREDENTIALS).is_err());
        assert!(move_checked(&mut s, cred, folder).is_err());
        assert!(move_checked(&mut s, folder, folder).is_err(), "mapp in i sig själv");
        assert!(move_checked(&mut s, conn, cred).is_err(), "målet är ingen mapp");
    }

    #[test]
    fn item_info_reports_rights() {
        use remotish_core::security::{Assignment, GroupMember, PermissionSettings, SecurityGroup, SecurityUsage, UserType, USAGE_OWN};
        let mut s = Snapshot::with_rocket_roots();
        let folder = s.add_folder(ids::ROOT_CONNECTIONS, "Drift").unwrap();
        let conn = s.add_connection(folder, "srv", &ConnectionSettings { host: "srv".into(), ..Default::default() }).unwrap();
        let g = Uuid::new_v4();
        s.security.groups.push(SecurityGroup { id: g, name: "Drift".into(), description: String::new() });
        s.security.members.push(GroupMember { group_id: g, username: "kalle".into(), domain: "EXAMPLE".into(), sid: String::new(), user_type: UserType::ActiveDirectory });
        s.security.assignments.push(Assignment { item_id: folder, group_id: g, ident: "_Read_".into() });
        // Mappen har egna behörigheter (i Rockets format) och behörigheterna är aktiverade.
        s.security.usage.push(SecurityUsage { item_id: folder, user_id: Uuid::nil(), usage: USAGE_OWN });
        s.security.settings = PermissionSettings { activate_permissions: true, show_root_items: true, ..Default::default() };
        let me = CurrentUser { username: "kalle".into(), domain: "EXAMPLE".into(), standalone: true, ..Default::default() };
        let info = item_info(&s, conn, &me).unwrap();
        let sec = info.security.unwrap();
        assert_eq!((sec.effective, sec.idents.clone(), sec.inherited_from.as_deref()), ("granted", vec!["_Read_".to_string()], Some("Drift")));
        assert!(sec.direct.is_empty());
        assert_eq!(info.blocks.len(), 1);
        assert_eq!(info.blocks[0].label, "Remotish-anslutning");
        let finfo = item_info(&s, folder, &me).unwrap();
        assert_eq!(finfo.security.unwrap().direct[0].group, "Drift");
        assert_eq!(finfo.children, 1);
    }
}
