//! Kommandon som webbvyn anropar (`invoke`). Varje kommando låser kontrollern kort.

use crate::controller::{Controller, PasswordRequest, SessionInfo};
use remotish_core::{NodeType, Protocol, TreeNode};
use remotish_session::manager::SessionId;
use serde::Serialize;
use std::sync::{Arc, Mutex, MutexGuard};
use tauri::State;
use tauri::ipc::{Channel, InvokeResponseBody};
use uuid::Uuid;

pub struct Shared(pub Arc<Mutex<Controller>>);

impl Shared {
    pub fn lock(&self) -> MutexGuard<'_, Controller> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
}

type R<T> = Result<T, String>;

// ---------- översikt ----------

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AppInfo {
    pub environment: String,
    pub backend: &'static str,
    pub status: String,
    pub version: &'static str,
    pub user: String,
    pub computer: String,
    /// Rocket-databasen är öppen offline (skrivskyddad lokal kopia).
    pub offline: bool,
    /// Appen körs som portabel version (data bredvid programfilen).
    pub portable: bool,
}

#[tauri::command]
pub fn app_info(state: State<Shared>) -> AppInfo {
    let c = state.lock();
    AppInfo {
        environment: c.environment.clone(),
        backend: c.backend.kind(),
        status: c.status.clone(),
        version: env!("CARGO_PKG_VERSION"),
        user: std::env::var("USERNAME").unwrap_or_default(),
        computer: std::env::var("COMPUTERNAME").unwrap_or_default(),
        offline: c.is_offline(),
        portable: crate::portable::portable_root().is_some(),
    }
}

// ---------- träd ----------

/// En nod i navigationsträdet som webbvyn visar.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NodeDto {
    pub id: Uuid,
    pub parent_id: Uuid,
    pub kind: &'static str,
    pub text: String,
    pub description: Option<String>,
    pub protocol: Option<Protocol>,
    pub host: Option<String>,
    pub port: Option<u16>,
    pub username: Option<String>,
    pub shared: bool,
    /// Privat objekt (`Items.Private` i en Rocket-databas; syns bara för ägaren).
    pub private: bool,
    /// Vad användaren får göra med objektet (miljöns behörigheter; allt när de är avstängda).
    pub rights: remotish_core::security::ItemPermissions,
    /// Mappar: barnen sorteras alfabetiskt (mappens sorteringsval); annars Remotish egen ordning.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sort: Option<bool>,
    /// Objektstatus (utcheckad/ansluten), se checkout.rs.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub item_state: Option<crate::checkout::ItemStateDto>,
    /// Menyvalen Checka ut/in (bara anslutningar när spårningen är på).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub check: Option<remotish_core::item_state::CheckMenu>,
    /// Synkmappen har en sparad källa ("Synka nu", se sync.rs).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sync_source: Option<&'static str>,
    pub children: Vec<NodeDto>,
}

pub fn node_kind(t: NodeType) -> &'static str {
    match t {
        NodeType::Settings => "settings",
        NodeType::FolderConnections => "folder-connections",
        NodeType::Connection => "connection",
        NodeType::Session => "session",
        NodeType::FolderApplications => "folder-applications",
        NodeType::Application => "application",
        NodeType::FolderCredentials => "folder-credentials",
        NodeType::Credential => "credential",
        NodeType::KeyFile => "keyfile",
        NodeType::FolderFavorites => "folder-favorites",
        NodeType::FavoritesLink => "favorite",
        NodeType::FolderLink => "folder-link",
        NodeType::FolderLayouts => "folder-layouts",
        NodeType::Layout => "layout",
        NodeType::FolderViews => "folder-views",
        NodeType::View => "view",
        NodeType::Unknown(_) => "unknown",
    }
}

fn to_dto(c: &Controller, g: &crate::rights::Guard, n: &TreeNode) -> NodeDto {
    // Favoritlänkar visar målets protokoll och värd.
    let target = c.snapshot.resolve_link(n.item.id).unwrap_or(n.item.id);
    let s = c.snapshot.summaries.get(&target);
    NodeDto {
        id: n.item.id,
        parent_id: n.item.parent_id,
        kind: node_kind(n.item.node_type),
        text: n.item.text.clone(),
        description: n.item.description.clone(),
        protocol: s.and_then(|s| s.protocol),
        host: s.and_then(|s| s.host.clone()),
        port: s.and_then(|s| s.port),
        username: s.and_then(|s| s.username.clone()),
        shared: n.item.is_shared(),
        private: n.item.private,
        rights: g.rights_for_tree(n.item.id),
        sort: n.item.node_type.is_folder().then(|| c.snapshot.folder_order(n.item.id).sort),
        item_state: matches!(n.item.node_type, NodeType::Connection | NodeType::FavoritesLink).then(|| c.item_state_dto(n.item.id)).flatten(),
        check: (n.item.node_type == NodeType::Connection || (n.item.node_type == NodeType::FavoritesLink && c.snapshot.item(target).is_some_and(|t| t.node_type == NodeType::Connection))).then(|| c.check_menu(n.item.id)).flatten(),
        sync_source: n.item.node_type.is_folder().then(|| crate::sync::sync_source_kind(&c.snapshot, n.item.id)).flatten(),
        children: n.children.iter().map(|ch| to_dto(c, g, ch)).collect(),
    }
}

#[tauri::command]
pub fn tree_get(state: State<Shared>) -> Vec<NodeDto> {
    let c = state.lock();
    // Med aktiverade behörigheter visas bara det användaren får läsa.
    let g = c.guard();
    // Andras privata objekt syns aldrig; den inloggades id i
    // `Users` är nil i lokala miljöer och filmiljöer, så där är trädet som förut.
    let tree = if g.active() { c.snapshot.tree_for(g.user()) } else { c.snapshot.tree(g.user().user_id) };
    tree.roots.iter().map(|n| to_dto(&c, &g, n)).collect()
}

#[tauri::command]
pub fn item_create_folder(state: State<Shared>, parent: Uuid, name: String, private: Option<bool>) -> R<Uuid> {
    let mut c = state.lock();
    c.require_create(parent)?;
    // Med bara `_Private_` i mappen, eller i en privat mapp, blir den nya mappen privat.
    let private = c.guard().decide_private(parent, NodeType::FolderConnections, private, c.private_available())?;
    let owner = c.new_item_owner(private)?;
    let id = c.snapshot.add_folder(parent, name.trim()).map_err(|e| e.to_string())?;
    if let Some(owner) = owner {
        c.snapshot.set_item_private(id, true, owner).map_err(|e| e.to_string())?;
    }
    c.persist();
    Ok(id)
}

#[tauri::command]
pub fn item_rename(state: State<Shared>, id: Uuid, name: String) -> R<()> {
    let mut c = state.lock();
    c.require_edit(id, "byta namn på")?;
    c.snapshot.rename(id, name.trim()).map_err(|e| e.to_string())?;
    c.persist();
    Ok(())
}

#[tauri::command]
pub fn item_move(state: State<Shared>, id: Uuid, parent: Uuid) -> R<()> {
    let mut c = state.lock();
    c.require_move(id, parent)?;
    c.snapshot.move_item(id, parent).map_err(|e| e.to_string())?;
    c.persist();
    Ok(())
}

#[tauri::command]
pub fn item_delete(state: State<Shared>, id: Uuid) -> R<usize> {
    let mut c = state.lock();
    c.require_delete(id)?;
    let n = c.snapshot.delete(id).map_err(|e| e.to_string())?;
    c.persist();
    Ok(n)
}

#[tauri::command]
pub fn item_add_favorite(state: State<Shared>, id: Uuid) -> R<Uuid> {
    let mut c = state.lock();
    c.require_writable()?;
    c.require_read(id, "lägga till som favorit")?;
    let fav = c.snapshot.add_favorite(id).map_err(|e| e.to_string())?;
    c.persist();
    Ok(fav)
}

// ---------- anslutningar och sessioner ----------

/// Ansluter. En RDP-anslutning med `ActivateLAPS` i egenskapsblocket går via LAPS
/// (`RDPLAPSProperties.ActivateLAPS` utan `OverrideLAPS`).
#[tauri::command]
pub async fn connect(state: State<'_, Shared>, id: Uuid, protocol: Option<Protocol>) -> R<Option<PasswordRequest>> {
    let laps = protocol.is_none() && state.lock().laps_wanted(id);
    if laps {
        return crate::tree_actions::laps_connect(&state, id).await;
    }
    state.lock().connect_item(id, protocol)
}

#[tauri::command]
pub fn quick_connect(state: State<Shared>, text: String) -> R<Option<PasswordRequest>> {
    state.lock().quick_connect(&text)
}

#[tauri::command]
pub fn connect_with_password(state: State<Shared>, request_id: u64, username: Option<String>, password: String) -> R<()> {
    state.lock().continue_with_password(request_id, username, password)
}

#[tauri::command]
pub fn cancel_password(state: State<Shared>, request_id: u64) {
    state.lock().cancel_password(request_id);
}

#[tauri::command]
pub fn sessions_list(state: State<Shared>) -> Vec<SessionInfo> {
    let c = state.lock();
    let mut ids: Vec<SessionId> = c.terminals.keys().copied().collect();
    ids.extend(c.remotes.sessions.keys().copied());
    ids.extend(c.extras.sftp.tabs.keys().copied());
    ids.sort();
    ids.into_iter().filter_map(|id| c.session_info(id)).collect()
}

#[tauri::command]
pub fn term_attach(state: State<Shared>, id: SessionId, channel: Channel<InvokeResponseBody>) -> R<()> {
    state.lock().attach(id, channel)
}

#[tauri::command]
pub fn term_input(state: State<Shared>, id: SessionId, data: String) {
    state.lock().input(id, data.as_bytes());
}

/// Skärmens text i backendens terminalemulator (används av skript och helhetstester).
#[tauri::command]
pub fn term_screen(state: State<Shared>, id: SessionId) -> R<String> {
    state.lock().terminals.get(&id).map(|t| t.term.screen_text()).ok_or_else(|| "Sessionen finns inte".into())
}

#[tauri::command]
pub fn term_resize(state: State<Shared>, id: SessionId, cols: u16, rows: u16) {
    state.lock().resize(id, cols, rows);
}

#[tauri::command]
pub fn session_close(state: State<Shared>, id: SessionId) {
    state.lock().close_session(id);
}
