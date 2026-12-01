//! Fler anslutningsval i trädet:
//!
//! * **Anslut med flera alternativ**: för alla markerade anslutningar på en gång – protokoll, inloggning
//!   ("Connect as"), visning (`Place`: helskärm 0, fönster 1, flik 2), konsol och IP-adress, var för
//!   sig ikryssade. Valen kan sparas som profil (`InternalSettings.MultipleConnectionOptions`, högst
//!   15, den senaste först) och läsas in igen ("Load values from", med ta bort-knapp). Kräver
//!   `ConnectWithMultipleOptions`.
//! * **Ext. Applications**: undermeny med programmen under Ext. Applications (mappar
//!   som undermenyer; program med `_Read_` eller privata); valet startar programmet med anslutningens
//!   variabler, för en mapp med varje anslutning i den.
//!   Kräver `ConnectExtApp`.
//! * **Kopiera innehåll från…**: miljöinställningen `ContextMenuSettings`
//!   (`UserSettings_ContextMenu`) avgör om Kopiera lösenord/användare/mål/IP ligger
//!   i en undermeny (`ShowCopyDetailsFor`, standard på) och vilka som visas (`ShowCopy*`).

use crate::commands::Shared;
use crate::controller::{ConnectOptions, Controller, PasswordRequest};
use crate::tree_actions::ConnectAs;
use remotish_core::{NodeType, Protocol, secret, security};
use serde::{Deserialize, Serialize};
use tauri::State;
use uuid::{Uuid, uuid};

type R<T> = Result<T, String>;

/// Egenskapsblocket `UserSettings_ContextMenu` (id i Rockets dataformat).
pub const CONTEXT_MENU_SETTINGS: Uuid = uuid!("06B6B866-00D7-4BF4-9097-BFCF111D5109");

/// Valen i `ConnectMultipleOptions` (bara ikryssade val har ett värde).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct MultipleOptions {
    /// `SetProtocol` + `Protocol`.
    pub protocol: Option<Protocol>,
    /// `SetCreds` + `CredentialsId` ("Ingen" eller en inloggningsuppgift).
    pub connect_as: Option<ConnectAs>,
    /// `SetPlace` + `Place` (0 helskärm, 1 eget fönster, 2 flik).
    pub place: Option<u8>,
    /// `SetConsole`/`Console`.
    pub console: bool,
    /// `SetConnectIP`.
    pub via_ip: bool,
}

/// En sparad profil (`MultipleConnectionOptions`: `Name` och `ConnectionOptions`) i miljöns
/// `InternalSettings` (se `remotish_core::rocket_internal`), i Rockets format.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MultiProfile {
    pub name: String,
    pub options: MultipleOptions,
}

/// Dialogens val som `ConnectionOptions` i Rockets format (protokoll som formatet saknar sparas inte).
pub fn profile_options(o: &MultipleOptions) -> remotish_core::rocket_internal::ProfileOptions {
    remotish_core::rocket_internal::ProfileOptions {
        protocol: o.protocol.and_then(Protocol::rocket_code),
        credentials: match &o.connect_as {
            Some(ConnectAs::None) => Some(Uuid::nil()),
            Some(ConnectAs::Credential { id }) => Some(*id),
            _ => None,
        },
        place: o.place.map(i64::from),
        console: o.console,
        via_ip: o.via_ip,
    }
}

/// `ConnectionOptions` (Rockets format) som dialogens val.
pub fn profile_view(name: &str, p: &remotish_core::rocket_internal::ProfileOptions) -> MultiProfile {
    MultiProfile {
        name: name.to_string(),
        options: MultipleOptions {
            protocol: p.protocol.and_then(Protocol::from_rocket_code),
            connect_as: p.credentials.map(|c| if c.is_nil() { ConnectAs::None } else { ConnectAs::Credential { id: c } }),
            place: p.place.and_then(|v| u8::try_from(v).ok()),
            console: p.console,
            via_ip: p.via_ip,
        },
    }
}

impl Controller {
    fn profiles(&self) -> Vec<MultiProfile> {
        remotish_core::rocket_internal::profiles(&self.snapshot, self.user_id()).iter().map(|(n, p)| profile_view(n, p)).collect()
    }
}

/// Anslutningsvalen för en anslutning ur dialogens val.
pub fn connect_options(o: &MultipleOptions) -> (ConnectOptions, Option<Protocol>) {
    let connect_as = o.connect_as.clone();
    (ConnectOptions { use_ip: o.via_ip, console: o.console, place: o.place, connect_as, ..Default::default() }, o.protocol)
}

/// Ett program eller en mapp i undermenyn "Externa program".
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExtAppEntry {
    pub id: Uuid,
    pub name: String,
    pub folder: bool,
    pub children: Vec<ExtAppEntry>,
}

/// Miljöinställningen `ContextMenuSettings` för kopieringsvalen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CopyMenuSettings {
    pub submenu: bool,
    pub password: bool,
    pub username: bool,
    pub destination: bool,
    pub ip: bool,
    /// "Connect as => Browse creds" (`ShowConnectAsBrowse`).
    pub connect_as_browse: bool,
    /// "Connect with multiple options" (`ShowConnectWithMultipleOptions`).
    pub multiple_options: bool,
}

/// Läser blocket (alla val på utan block, som `ContextMenuSettings`-konstruktorn).
pub fn copy_menu_settings_from(data: Option<&str>) -> CopyMenuSettings {
    let f = |n: &str| data.and_then(|d| security::rocket_setting_flag(d, n)).unwrap_or(true);
    CopyMenuSettings {
        submenu: f("ShowCopyDetailsFor"),
        password: f("ShowCopyPassword"),
        username: f("ShowCopyUsername"),
        destination: f("ShowCopyDestination"),
        ip: f("ShowCopyIp"),
        connect_as_browse: f("ShowConnectAsBrowse"),
        multiple_options: f("ShowConnectWithMultipleOptions"),
    }
}

impl Controller {
    fn require_ident(&self, id: Uuid, ident: &str, what: &str) -> R<()> {
        if self.guard().item_allows(id, ident) {
            Ok(())
        } else {
            let name = self.snapshot.item(id).map(|i| format!("”{}”", i.text)).unwrap_or_else(|| "objektet".into());
            Err(crate::rights::denied(&format!("{what} {name}"), ident))
        }
    }

    /// "Anslut med flera alternativ": alla markerade anslutningar (mappar ger sina) med samma val.
    pub fn connect_multiple(&mut self, ids: &[Uuid], options: &MultipleOptions) -> R<Vec<PasswordRequest>> {
        let targets = self.connect_targets(ids);
        if targets.is_empty() {
            return Err("Inga anslutningar att ansluta".into());
        }
        for t in &targets {
            self.require_ident(*t, security::CONNECT_WITH_MULTIPLE_OPTIONS, "ansluta med flera alternativ till")?;
        }
        let (opts, protocol) = connect_options(options);
        let mut reqs = Vec::new();
        for t in targets {
            if let Some(r) = self.connect_item_opts(t, protocol, &opts)? {
                reqs.push(r);
            }
        }
        Ok(reqs)
    }

    /// Programmen under Ext. Applications som användaren får starta (`BuildConnectExtAppMenu`).
    pub fn ext_app_entries(&self) -> Vec<ExtAppEntry> {
        let g = self.guard();
        fn build(c: &Controller, g: &crate::rights::Guard, parent: Uuid, depth: usize) -> Vec<ExtAppEntry> {
            if depth > 16 {
                return Vec::new();
            }
            let mut v: Vec<ExtAppEntry> = c
                .snapshot
                .items
                .iter()
                .filter(|i| i.parent_id == parent && matches!(i.node_type, NodeType::Application | NodeType::FolderApplications))
                .filter(|i| i.private || !g.active() || g.item(i.id).read)
                .map(|i| {
                    let folder = i.node_type == NodeType::FolderApplications;
                    ExtAppEntry { id: i.id, name: i.text.clone(), folder, children: if folder { build(c, g, i.id, depth + 1) } else { Vec::new() } }
                })
                .collect();
            v.sort_by(|a, b| b.folder.cmp(&a.folder).then(a.name.to_lowercase().cmp(&b.name.to_lowercase())));
            v
        }
        build(self, &g, remotish_core::ids::ROOT_APPLICATIONS, 0)
    }

    /// Startar programmet med varje anslutnings variabler (`ExtAppManager.Start(program, anslutning)`).
    pub fn connect_ext_app(&mut self, ids: &[Uuid], app: Uuid) -> R<Vec<String>> {
        let item = self.snapshot.item(app).cloned().ok_or("Programmet finns inte")?;
        if item.node_type != NodeType::Application {
            return Err("Objektet är inget externt program".into());
        }
        self.require_app(app)?;
        for id in ids {
            let t = self.snapshot.resolve_link(*id).unwrap_or(*id);
            self.require_ident(t, security::CONNECT_EXT_APP, "starta externa program för")?;
        }
        let targets = self.connect_targets(ids);
        if targets.is_empty() {
            return Err("Inga anslutningar".into());
        }
        let mut out = Vec::new();
        for t in targets {
            let Some(conn) = self.snapshot.item(t).cloned() else { continue };
            let Some(settings) = self.effective_settings(t) else { continue };
            let password = settings
                .credential_id
                .filter(|c| self.credential_usable(*c))
                .and_then(|c| self.snapshot.effective_credential(c, self.user_id()))
                .filter(|c| !c.always_prompt)
                .and_then(|c| c.protected_password)
                .and_then(|p| secret::unprotect_password(&p).ok());
            out.push(self.run_app_for(app, &conn, &settings, password.as_deref())?);
        }
        Ok(out)
    }
}

/// "Anslut med flera alternativ…"; `save_as` sparar valen som profil.
#[tauri::command]
pub fn connect_multiple_options(state: State<Shared>, ids: Vec<Uuid>, options: MultipleOptions, save_as: Option<String>) -> R<Vec<PasswordRequest>> {
    let mut c = state.lock();
    // "Save as": profilen först i miljöns `InternalSettings.MultipleConnectionOptions` (högst 15).
    if let Some(name) = save_as.map(|n| n.trim().to_string()).filter(|n| !n.is_empty()) {
        c.require_writable()?;
        let user = c.internal_settings_user()?;
        remotish_core::rocket_internal::add_profile(&mut c.snapshot, user, &name, &profile_options(&options));
        c.persist();
    }
    c.connect_multiple(&ids, &options)
}

#[tauri::command]
pub fn multi_options_profiles(state: State<Shared>) -> Vec<MultiProfile> {
    state.lock().profiles()
}

/// Tar bort den valda profilen (knappen bredvid "Load values from"; plats `index` i listan, eftersom
/// flera profiler kan ha samma namn).
#[tauri::command]
pub fn multi_options_profile_delete(state: State<Shared>, index: usize) -> R<Vec<MultiProfile>> {
    let mut c = state.lock();
    c.require_writable()?;
    let user = c.internal_settings_user()?;
    if !remotish_core::rocket_internal::remove_profile(&mut c.snapshot, user, index) {
        return Err("Profilen finns inte".into());
    }
    c.persist();
    Ok(c.profiles())
}

#[tauri::command]
pub fn ext_app_menu(state: State<Shared>) -> Vec<ExtAppEntry> {
    state.lock().ext_app_entries()
}

#[tauri::command]
pub fn connect_ext_app(state: State<Shared>, ids: Vec<Uuid>, app: Uuid) -> R<Vec<String>> {
    state.lock().connect_ext_app(&ids, app)
}

#[tauri::command]
pub fn copy_menu_settings(state: State<Shared>) -> CopyMenuSettings {
    copy_menu_settings_from(state.lock().snapshot.environment_block(CONTEXT_MENU_SETTINGS))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Dialogens val sparas som `ConnectionOptions` (Rockets format) och läses tillbaka.
    #[test]
    fn profiles_map_to_rocket() {
        let o = MultipleOptions { protocol: Some(Protocol::Telnet), connect_as: Some(ConnectAs::Credential { id: Uuid::from_u128(7) }), place: Some(2), console: true, via_ip: true };
        let p = profile_options(&o);
        assert_eq!((p.protocol, p.credentials, p.place), (Some(4), Some(Uuid::from_u128(7)), Some(2)));
        assert_eq!(profile_view("x", &p), MultiProfile { name: "x".into(), options: o });
        let none = MultipleOptions { connect_as: Some(ConnectAs::None), protocol: Some(Protocol::Serial), ..Default::default() };
        let p = profile_options(&none);
        assert_eq!((p.credentials, p.protocol), (Some(Uuid::nil()), None), "Remotish-protokoll finns inte i Rocket");
    }

    /// Dialogens val blir `ConnectionOptions` (Rockets format).
    #[test]
    fn options_map_to_connection_options() {
        let o = MultipleOptions { protocol: Some(Protocol::Telnet), connect_as: Some(ConnectAs::None), place: Some(1), console: true, via_ip: true };
        let (c, p) = connect_options(&o);
        assert_eq!(p, Some(Protocol::Telnet));
        assert!(c.use_ip && c.console);
        assert_eq!((c.place, c.connect_as), (Some(1), Some(ConnectAs::None)));
        let (d, p) = connect_options(&MultipleOptions::default());
        assert_eq!((d.place, d.connect_as, d.use_ip, p), (None, None, false, None));
        let json = serde_json::to_string(&MultiProfile { name: "x".into(), options: MultipleOptions { connect_as: Some(ConnectAs::Custom { username: "u".into(), password: Some("hemligt".into()) }), ..Default::default() } }).unwrap();
        assert!(!json.contains("hemligt"), "{json}");
    }

    /// `ContextMenuSettings`: allt på utan block; `ShowCopyDetailsFor` styr undermenyn.
    #[test]
    fn copy_menu_settings() {
        let d = copy_menu_settings_from(None);
        assert!(d.submenu && d.password && d.username && d.destination && d.ip && d.connect_as_browse && d.multiple_options);
        let s = copy_menu_settings_from(Some(r#"{"ShowCopyDetailsFor":false,"ShowCopyIp":false}"#));
        assert!(!s.submenu && !s.ip && s.password);
    }
}
