//! Åtgärder i anslutningens snabbmeny i trädet utöver ansluta/redigera:
//!
//! * "Kopiera mål", "Kopiera IP-adress", "Kopiera användarnamn" (menyvalen visas enligt
//!   `ContextMenuSettings.ShowCopyDestination`/`ShowCopyIp`/`ShowCopyUsername`).
//! * "Anslut med alternativ" → "IP-adress" och "Port…" (porten ger anslutningsparametern
//!   `CustomPort`).
//! * "Administration" → "Wake On LAN" (se [`remotish_core::wol`]).

use crate::commands::Shared;
use crate::controller::{Backend, ConnectOptions, Controller, PasswordRequest};
use remotish_core::{NodeType, secret, security};
use remotish_core::wol::{self, WolMethod};
use serde::{Deserialize, Serialize};
use tauri::{Emitter, State};
use uuid::Uuid;

type R<T> = Result<T, String>;

/// Fältet som kopieras ur anslutningen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CopyField {
    /// `ConnectionProperties.Destination` (värd och port som i målet).
    Destination,
    /// `ConnectionProperties.IpAddress`.
    Ip,
    /// Användarnamnet (anslutningens eller den kopplade inloggningsuppgiftens, med domän).
    Username,
}

/// Wake-on-LAN-inställningar (miljöinställningen `NetworkSettings`: `WOLMethod`, `WOLPort`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct WolSettings {
    pub method: WolMethod,
    pub port: u16,
    /// Inställningen kommer från miljöns `NetworkSettings` i stället för Remotish inställningar.
    pub from_environment: bool,
}

impl Default for WolSettings {
    fn default() -> Self {
        Self { method: WolMethod::Standard, port: wol::DEFAULT_PORT, from_environment: false }
    }
}

impl WolSettings {
    /// Miljöns `NetworkSettings` (`ConfigDataAccessor.NetworkSettings`): `WOLMethod` 0 = Standard,
    /// annat = Subnät; `WOLPort` (0 eller ogiltig ger standardporten 7).
    pub fn from_rocket(method: i64, port: i64) -> Self {
        Self {
            method: if method == 0 { WolMethod::Standard } else { WolMethod::Subnet },
            port: u16::try_from(port).ok().filter(|p| *p > 0).unwrap_or(wol::DEFAULT_PORT),
            from_environment: true,
        }
    }
}

impl Controller {
    /// Wake-on-LAN-inställningen: miljöns `NetworkSettings` när miljön har blocket, annars
    /// Remotish inställningar.
    pub fn wol_settings(&self) -> WolSettings {
        match remotish_core::rocket_sync::network_settings(self.snapshot.environment_block(remotish_core::rocket_sync::NETWORK_SETTINGS)) {
            Some((m, p)) => WolSettings::from_rocket(m, p),
            None => crate::prefs::load(&self.data_dir).wake_on_lan.map(|w| WolSettings { from_environment: false, ..w }).unwrap_or_default(),
        }
    }
}

/// Utfallet av Wake-on-LAN för de markerade anslutningarna.
#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WolOutcome {
    /// Anslutningar som paketet skickades för.
    pub sent: Vec<String>,
    /// Fel per anslutning (ogiltig eller saknad MAC-adress, nätverksfel).
    pub errors: Vec<String>,
}

impl Controller {
    /// Anslutningen bakom en nod (favoriter pekar på sitt mål), med läsbehörighet (`_Read_`).
    pub fn readable_connection(&self, id: Uuid, what: &str) -> R<(Uuid, String)> {
        let id = self.snapshot.resolve_link(id).ok_or("Favoritens mål finns inte längre")?;
        let item = self.snapshot.item(id).cloned().ok_or("Objektet finns inte")?;
        self.require_read(id, what)?;
        if item.node_type != NodeType::Connection {
            return Err("Objektet är ingen anslutning".into());
        }
        Ok((id, item.text))
    }

    /// Texten som "Kopiera …" lägger i urklipp.
    pub fn connection_field(&self, id: Uuid, field: CopyField) -> R<String> {
        let (id, name) = self.readable_connection(id, "läsa")?;
        let s = self.effective_settings(id).ok_or("Anslutningen saknar inställningar")?;
        let text = match field {
            CopyField::Destination => match s.port.filter(|p| Some(*p) != s.protocol.default_port()) {
                Some(p) => format!("{}:{p}", s.host),
                None => s.host.clone(),
            },
            CopyField::Ip => s.ip_address.clone().unwrap_or_default(),
            CopyField::Username => {
                let cred = s.credential_id.or(s.rocket_inline_credential).and_then(|c| self.snapshot.effective_credential(c, self.user_id()));
                let user = s.username.clone().filter(|u| !u.is_empty()).or_else(|| cred.as_ref().map(|c| c.username.clone()).filter(|u| !u.is_empty()));
                let domain = s.domain.clone().or_else(|| cred.and_then(|c| c.domain));
                match (user, domain.filter(|d| !d.is_empty())) {
                    (Some(u), Some(d)) => format!("{d}\\{u}"),
                    (Some(u), None) => u,
                    (None, _) => String::new(),
                }
            }
        };
        if text.trim().is_empty() {
            let what = match field {
                CopyField::Destination => "mål",
                CopyField::Ip => "IP-adress",
                CopyField::Username => "användarnamn",
            };
            return Err(format!("”{name}” har inget {what} att kopiera."));
        }
        Ok(text)
    }

    /// Wake-on-LAN för markerade anslutningar (mappar ger sina anslutningar, som "Anslut alla").
    pub fn wake_on_lan(&mut self, ids: &[Uuid], settings: WolSettings) -> R<WolOutcome> {
        let mut out = WolOutcome::default();
        for id in self.connect_targets(ids) {
            let (id, name) = match self.readable_connection(id, "väcka") {
                Ok(v) => v,
                Err(e) => {
                    out.errors.push(e);
                    continue;
                }
            };
            let Some(s) = self.effective_settings(id) else { continue };
            // `OnWakeOnLan`: `-` och `:` tas bort och det ska bli 12 tecken (`WakeOnLanMACAddressNotValid`).
            let Some(mac) = s.mac_address.as_deref().and_then(wol::parse_mac) else {
                out.errors.push(format!("”{name}”: MAC-adressen saknas eller är ogiltig (12 hexadecimala tecken, t.ex. 00-11-22-33-44-55)."));
                continue;
            };
            match wol::wake(mac, settings.method, settings.port, &s.host) {
                Ok(_) => {
                    // `OnWakeOnLan`: `AddChangeLogItem(anslutningen, "WakeOnLAN", [namn])` per skickat paket.
                    self.log_change(id, &name, "WakeOnLAN", &[&name]);
                    out.sent.push(name)
                }
                Err(e) => out.errors.push(format!("”{name}”: {e}")),
            }
        }
        let msg = match (out.sent.len(), out.errors.len()) {
            (0, 0) => "Inga anslutningar att väcka".to_string(),
            (n, 0) => format!("Wake-on-LAN skickades till {n} anslutning{}", if n == 1 { "" } else { "ar" }),
            (n, e) => format!("Wake-on-LAN skickades till {n}; {e} fel"),
        };
        self.set_status(msg);
        Ok(out)
    }
}

/// Kopierar ett fält ur anslutningen till Windows urklipp och returnerar texten.
#[tauri::command]
pub fn item_copy_field(state: State<Shared>, id: Uuid, field: CopyField) -> R<String> {
    let text = state.lock().connection_field(id, field)?;
    crate::remote::set_local_clipboard(&text)?;
    Ok(text)
}


#[tauri::command]
pub fn items_wake_on_lan(state: State<Shared>, ids: Vec<Uuid>) -> R<WolOutcome> {
    let mut c = state.lock();
    let settings = c.wol_settings();
    c.wake_on_lan(&ids, settings)
}

#[tauri::command]
pub fn settings_wake_on_lan(state: State<Shared>) -> WolSettings {
    state.lock().wol_settings()
}

/// Sparar inställningen: i miljöns `NetworkSettings` (Rockets format) när miljön har blocket, annars i
/// Remotish inställningar.
#[tauri::command]
pub fn settings_set_wake_on_lan(state: State<Shared>, settings: WolSettings) -> R<()> {
    let mut c = state.lock();
    let port = if settings.port == 0 { wol::DEFAULT_PORT } else { settings.port };
    let block = remotish_core::rocket_sync::NETWORK_SETTINGS;
    if let Some(existing) = c.snapshot.environment_block(block).map(str::to_string) {
        c.require_writable()?;
        let method = if settings.method == WolMethod::Standard { 0 } else { 1 };
        let data = remotish_core::rocket_sync::encode_network_settings(Some(&existing), method, port as i64);
        c.snapshot.record(remotish_core::Change::UpsertProperty(remotish_core::PropertyBlock { item_id: remotish_core::ids::GLOBAL_SETTINGS_ITEM, user_id: Uuid::nil(), role_property_id: block, data }));
        c.persist();
        return Ok(());
    }
    let mut prefs = crate::prefs::load(&c.data_dir);
    prefs.wake_on_lan = Some(WolSettings { port, from_environment: false, ..settings });
    crate::prefs::save(&c.data_dir, &prefs)
}

// ---------- Anslut som, alternativ, återanslut och koppla från ----------

/// "Anslut som" (`ContextMenuBuilder.BuildConnectAsMenu`): ingen inloggning (`None`, `Guid.Empty`),
/// en inloggningsuppgift ur Credentials, eller en tillfällig inloggning (`Custom`, dialogen
/// `UsernamePwdDialog`; menyvalets id `99999999-…-999999999999`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum ConnectAs {
    None,
    Credential {
        id: Uuid,
    },
    Custom {
        username: String,
        /// Lösenordet sparas aldrig (inte heller i "senast använda").
        #[serde(default, skip_serializing)]
        password: Option<String>,
    },
}

/// `domän\användare` delat i domän och användare (`användare@domän` lämnas hel).
pub fn split_user(s: &str) -> (Option<String>, String) {
    let s = s.trim();
    match s.split_once('\\') {
        Some((d, u)) if !d.is_empty() => (Some(d.to_string()), u.to_string()),
        _ => (None, s.to_string()),
    }
}

/// En post i "Anslut som → Senast använda": `InternalSettings.LastUsedCredsItems` i miljön (Rockets
/// format, `LastUsedCredsParameter` med `Id`, `DisplayName` och `Props`; högst 10, senaste först), se
/// `remotish_core::rocket_internal`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LastUsed {
    pub label: String,
    pub connect_as: ConnectAs,
}

/// Posten som valet i "Anslut som".
pub fn last_used_view(l: &remotish_core::rocket_internal::LastUsed) -> LastUsed {
    use remotish_core::rocket_internal::LastUsed as L;
    match l {
        L::Credential { id, name } => LastUsed { label: name.clone(), connect_as: ConnectAs::Credential { id: *id } },
        L::Custom { username, domain } => {
            let user = if domain.is_empty() { username.clone() } else { format!("{domain}\\{username}") };
            LastUsed { label: format!("{user} (Anpassad)"), connect_as: ConnectAs::Custom { username: user, password: None } }
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CredentialChoice {
    pub id: Uuid,
    pub name: String,
    /// Mapparna ovanför i Credentials ("Drift / Servrar").
    pub folder: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectAsOptions {
    pub credentials: Vec<CredentialChoice>,
    pub last_used: Vec<LastUsed>,
}

/// Felet när miljön döljer lösenorden (`CommonEnvSettings.HideOptionsToShowPwd`).
pub const HIDDEN_PASSWORD: &str = "Miljön döljer lösenorden (miljöinställningen HideOptionsToShowPwd): de kan inte visas eller kopieras.";

/// Vad "Kopiera lösenord" ska lägga i urklipp.
pub enum PasswordCopy {
    Copy { password: String, credential: Uuid, name: String },
    /// Inget att kopiera (ingen uppgift, inget sparat lösenord, "fråga alltid").
    Nothing(String),
}

/// Resultatet av Ping för en anslutning.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PingResult {
    pub id: Uuid,
    pub name: String,
    pub host: String,
    pub ok: bool,
    pub address: Option<String>,
    pub round_trip_ms: Option<u32>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AdminOutcome {
    pub done: Vec<String>,
    pub errors: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UndoInfo {
    pub count: usize,
    pub label: Option<String>,
}

impl Controller {
    fn require_item_ident(&self, id: Uuid, ident: &str, what: &str) -> R<()> {
        if self.guard().item_allows(id, ident) {
            Ok(())
        } else {
            let name = self.snapshot.item(id).map(|i| format!("”{}”", i.text)).unwrap_or_else(|| "objektet".into());
            Err(crate::rights::denied(&format!("{what} {name}"), ident))
        }
    }

    /// Valen i "Anslut som": inloggningsuppgifterna som användaren får läsa (`_Read_` eller privata,
    /// som `BuildConnectAsMenu`) och de senast använda.
    pub fn connect_as_options(&self, id: Uuid) -> R<ConnectAsOptions> {
        self.readable_connection(id, "ansluta till")?;
        let g = self.guard();
        let s = &self.snapshot;
        let mut credentials: Vec<CredentialChoice> = s
            .items
            .iter()
            .filter(|i| i.node_type == NodeType::Credential && (!g.active() || g.item(i.id).read) && self.credential_usable(i.id))
            .map(|i| {
                let mut path = Vec::new();
                let mut p = s.item(i.parent_id);
                while let Some(f) = p.filter(|f| !f.parent_id.is_nil() && path.len() < 32) {
                    path.push(f.text.clone());
                    p = s.item(f.parent_id);
                }
                path.reverse();
                CredentialChoice { id: i.id, name: i.text.clone(), folder: path.join(" / ") }
            })
            .collect();
        credentials.sort_by(|a, b| a.folder.to_lowercase().cmp(&b.folder.to_lowercase()).then(a.name.to_lowercase().cmp(&b.name.to_lowercase())));
        credentials.dedup_by_key(|c| c.id);
        // Senast använda (miljöns `InternalSettings`): uppgifter som inte längre finns eller syns visas inte.
        let last_used = remotish_core::rocket_internal::last_used(&self.snapshot, self.user_id())
            .iter()
            .map(last_used_view)
            .filter(|l| match &l.connect_as {
                ConnectAs::Credential { id } => credentials.iter().any(|c| c.id == *id),
                _ => true,
            })
            .collect();
        Ok(ConnectAsOptions { credentials, last_used })
    }

    /// Användaren vars `InternalSettings` gäller: i Rocket-databaser raden i `Users` (registreras vid
    /// behov), annars nil.
    pub fn internal_settings_user(&mut self) -> R<Uuid> {
        match self.backend {
            crate::controller::Backend::RocketSql { .. } => self.rocket_user_id(),
            _ => Ok(self.user_id()),
        }
    }

    /// Sparar valet i "Senast använda" (`InternalSettings` i
    /// miljön; "ingen" sparas inte, en tillfällig inloggning utan lösenord).
    pub fn remember_connect_as(&mut self, ca: &ConnectAs) {
        use remotish_core::rocket_internal::LastUsed as L;
        let entry = match ca {
            ConnectAs::None => return,
            ConnectAs::Credential { id } => match self.snapshot.item(*id) {
                Some(i) => L::Credential { id: *id, name: i.text.clone() },
                None => return,
            },
            ConnectAs::Custom { username, .. } => {
                let (domain, user) = split_user(username);
                L::Custom { username: user, domain: domain.unwrap_or_default() }
            }
        };
        if self.require_writable().is_err() {
            return;
        }
        // Registreringen i `Users` (en databasfråga) görs inte inifrån en asynkron åtgärd.
        let user = if tokio::runtime::Handle::try_current().is_ok() { Ok(self.user_id()) } else { self.internal_settings_user() };
        let Ok(user) = user else { return };
        if user.is_nil() && matches!(self.backend, crate::controller::Backend::RocketSql { .. }) {
            return;
        }
        remotish_core::rocket_internal::add_last_used(&mut self.snapshot, user, entry);
        self.persist();
    }

    /// Öppna sessioner för en anslutning (terminaler, grafiska och SFTP).
    pub fn sessions_of(&self, conn: Uuid) -> Vec<remotish_session::manager::SessionId> {
        let mut v: Vec<_> = self.terminals.iter().filter(|(_, t)| t.connection == Some(conn)).map(|(k, _)| *k).collect();
        v.extend(self.remotes.sessions.iter().filter(|(_, r)| r.connection == Some(conn)).map(|(k, _)| *k));
        v.extend(self.extras.sftp.tabs.iter().filter(|(_, t)| t.connection == Some(conn)).map(|(k, _)| *k));
        v.sort();
        v
    }

    /// "Koppla från"/"Koppla från alla": öppna sessioner för
    /// anslutningarna kopplas ner. Flikarna finns kvar för "Anslut igen". Returnerar antalet.
    pub fn disconnect_items(&mut self, ids: &[Uuid]) -> usize {
        let mut n = 0;
        for id in self.connect_targets(ids) {
            let Some(conn) = self.snapshot.resolve_link(id) else { continue };
            for sid in self.sessions_of(conn) {
                if let Some(t) = self.terminals.get(&sid) {
                    if !t.closed {
                        self.disconnect(sid);
                        n += 1;
                    }
                } else if self.disconnect_remote(sid) || self.close_sftp(sid) {
                    n += 1;
                }
            }
            // Objektstatus när anslutningen kopplats från (terminaler följer när de stängts).
            self.connection_closed(conn);
        }
        self.set_status(format!("Kopplade från {n} session(er)"));
        n
    }

    /// "Anslut igen": en öppen session kopplas ner och ansluts
    /// igen med samma inställningar; finns ingen öppen ansluts objektet. Med `connect_as` ("Reconnect
    /// As") stängs öppna sessioner och anslutningen startas med den nya inloggningen.
    pub fn reconnect_items(&mut self, ids: &[Uuid], connect_as: Option<ConnectAs>) -> R<Vec<PasswordRequest>> {
        let mut reqs = Vec::new();
        for id in self.connect_targets(ids) {
            let (conn, _) = self.readable_connection(id, "ansluta till")?;
            let open = self.sessions_of(conn);
            if connect_as.is_none() && !open.is_empty() {
                for sid in open {
                    if self.terminals.contains_key(&sid) {
                        self.reconnect(sid)?;
                    } else if self.remotes.sessions.contains_key(&sid) {
                        self.reconnect_remote(sid, None, None)?;
                    }
                }
                continue;
            }
            if connect_as.is_some() {
                self.require_item_ident(conn, security::CONNECT_AS, "ansluta som annan användare till")?;
                for sid in open {
                    self.close_session(sid);
                    let _ = self.app.emit("session-closed", sid);
                }
            }
            let opts = ConnectOptions { connect_as: connect_as.clone(), ..Default::default() };
            if let Some(r) = self.connect_item_opts(id, None, &opts)? {
                reqs.push(r);
            }
        }
        Ok(reqs)
    }

    /// "Kopiera lösenord" på en anslutning: lösenordet i den
    /// kopplade inloggningsuppgiften. Menyvalet kräver att uppgiften är privat eller att miljön tillåter
    /// det (`AllowParsingPublicPwd`), den globala `AllowCopyPublicPwd` och att miljöns
    /// `HideOptionsToShowPwd` inte är satt. Bara lösenord som Remotish sparat kan kopieras –
    /// lösenord krypterade i Rockets format dekrypteras aldrig. Saknas inloggningsuppgift eller
    /// sparat lösenord blir det [`PasswordCopy::Nothing`] (urklippet töms då).
    pub fn connection_password(&self, id: Uuid) -> R<PasswordCopy> {
        let (conn, name) = self.readable_connection(id, "läsa")?;
        if self.snapshot.security.settings.hide_options_to_show_pwd {
            return Err(HIDDEN_PASSWORD.into());
        }
        let s = self.effective_settings(conn).ok_or("Anslutningen saknar inställningar")?;
        let Some(cred_id) = s.credential_id.or(s.rocket_inline_credential) else {
            return Ok(PasswordCopy::Nothing(format!("”{name}” har ingen inloggningsuppgift.")));
        };
        let Some(cred_item) = self.snapshot.item(cred_id).cloned() else {
            return Ok(PasswordCopy::Nothing("Inloggningsuppgiften finns inte längre.".into()));
        };
        let g = self.guard();
        if g.active() {
            let allowed = (cred_item.private || self.snapshot.security.settings.allow_parsing_public_pwd) && g.global().allows(security::ALLOW_COPY_PUBLIC_PWD);
            if !allowed {
                return Err(format!(
                    "Behörighet saknas: du får inte kopiera lösenordet för ”{name}” (kräver en privat inloggningsuppgift eller miljöinställningen AllowParsingPublicPwd, och den globala behörigheten {}).",
                    security::ALLOW_COPY_PUBLIC_PWD
                ));
            }
        }
        if !self.credential_usable(cred_id) {
            return Err(crate::rights::denied(&format!("läsa ”{}”", cred_item.text), security::READ));
        }
        let Some(cred) = self.snapshot.effective_credential(cred_id, self.user_id()) else {
            return Ok(PasswordCopy::Nothing("Inloggningsuppgiften saknar inställningar.".into()));
        };
        if cred.always_prompt {
            return Ok(PasswordCopy::Nothing(format!("”{}” frågar alltid efter lösenordet – det finns inget att kopiera.", cred_item.text)));
        }
        let Some(protected) = cred.protected_password else {
            return Ok(PasswordCopy::Nothing(format!("Inget lösenord är sparat i Remotish för ”{}”.", cred_item.text)));
        };
        let password = secret::unprotect_password(&protected).map_err(|e| format!("Lösenordet kunde inte läsas (det är skyddat för en annan Windows-användare eller dator): {e}"))?;
        Ok(PasswordCopy::Copy { password, credential: cred_id, name: cred_item.text })
    }

    /// Lägger lösenordet i urklipp och skriver ändringsloggposten "PasswordCopied" (uppgiften och
    /// dess namn), eller tömmer urklippet när det inte finns något att kopiera.
    pub fn copy_password_to_clipboard(&mut self, copy: PasswordCopy) -> R<()> {
        match copy {
            PasswordCopy::Copy { password, credential, name } => {
                crate::remote::set_local_clipboard(&password)?;
                self.log_change(credential, &name, "PasswordCopied", &[&name]);
                Ok(())
            }
            PasswordCopy::Nothing(why) => {
                crate::remote::clear_local_clipboard()?;
                Err(format!("{why} Urklippet tömdes."))
            }
        }
    }

    /// En post i ändringsloggen (`LogTypes.Change`) i en Rocket-databas, om miljöns
    /// `LogSettings` tillåter det (`ActivateChangeLog`; privata objekt inte med `IgnorePrivateChanges`).
    pub fn log_change(&mut self, item: Uuid, name: &str, resource: &str, params: &[&str]) {
        let Backend::RocketSql { store, .. } = &self.backend else { return };
        let settings = remotish_core::rocket_log::log_settings(self.snapshot.environment_block(remotish_core::rocket_log::LOG_SETTINGS));
        let private = self.snapshot.item(item).is_some_and(|i| i.private);
        if !settings.activate_change_log || (private && settings.ignore_private_changes) {
            return;
        }
        let store = store.clone();
        let app = self.app.clone();
        let details = remotish_core::rocket_log::change_log_details(resource, params);
        let (name, user, computer) = (name.to_string(), std::env::var("USERNAME").unwrap_or_default(), std::env::var("COMPUTERNAME").unwrap_or_default());
        self.runtime.spawn(async move {
            if let Err(e) = store.lock().await.log_add(remotish_core::rocket_log::LOG_CHANGE, item, &name, &user, &computer, &details).await {
                let _ = app.emit("status", format!("Kunde inte skriva ändringsloggen: {e}"));
            }
        });
    }

    /// Värdarna som Ping ska nå: anslutningarna (mappar ger sina, som `PingFolderLevel`).
    pub fn ping_targets(&self, ids: &[Uuid]) -> Vec<(Uuid, String, Option<String>)> {
        self.connect_targets(ids)
            .into_iter()
            .filter_map(|id| {
                let (conn, name) = self.readable_connection(id, "pinga").ok()?;
                let s = self.effective_settings(conn)?;
                Some((id, name, remotish_core::ping::ping_target(&s.host, s.ip_address.as_deref())))
            })
            .collect()
    }

    /// "Sortera alfabetiskt" på en mapp (`BaseItemSortSet`).
    pub fn set_folder_sort(&mut self, folder: Uuid, sort: bool) -> R<()> {
        let item = self.snapshot.item(folder).cloned().ok_or("Mappen finns inte")?;
        if !item.node_type.is_folder() {
            return Err("Objektet är ingen mapp".into());
        }
        self.require_edit(folder, "ändra ordningen i")?;
        let mut order = self.snapshot.folder_order(folder);
        if order.sort == sort {
            return Ok(());
        }
        if !sort {
            // Den nuvarande (alfabetiska) ordningen blir utgångspunkten för Flytta upp/ned.
            order.order = self.children_in_order(folder);
        }
        order.sort = sort;
        self.snapshot.set_folder_order(folder, &order);
        self.persist();
        Ok(())
    }

    fn children_in_order(&self, folder: Uuid) -> Vec<Uuid> {
        fn find(nodes: &[remotish_core::TreeNode], id: Uuid) -> Option<&remotish_core::TreeNode> {
            nodes.iter().find_map(|n| if n.item.id == id { Some(n) } else { find(&n.children, id) })
        }
        let tree = self.snapshot.tree(self.user_id());
        find(&tree.roots, folder).map(|n| n.children.iter().map(|c| c.item.id).collect()).unwrap_or_default()
    }

    /// "Flytta upp"/"Flytta ned": bara när mappen inte sorteras alfabetiskt.
    pub fn move_step(&mut self, id: Uuid, dir: remotish_core::order::Direction) -> R<bool> {
        let item = self.snapshot.item(id).cloned().ok_or("Objektet finns inte")?;
        if item.parent_id.is_nil() {
            return Err("Rotmappar kan inte flyttas".into());
        }
        self.require_edit(id, "flytta")?;
        let mut order = self.snapshot.folder_order(item.parent_id);
        if order.sort {
            return Err("Mappen sorteras alfabetiskt – stäng av ”Sortera alfabetiskt” för att ordna själv.".into());
        }
        let siblings = self.children_in_order(item.parent_id);
        let Some(next) = remotish_core::order::moved(&siblings, id, dir) else { return Ok(false) };
        order.order = next;
        self.snapshot.set_folder_order(item.parent_id, &order);
        self.persist();
        Ok(true)
    }

    /// Meddelandet för en post i Ångra (objektets namn, även när objektet är borttaget).
    pub fn undo_label(&self, e: &remotish_core::undo::UndoEntry) -> String {
        let name = self.snapshot.item(e.item_id).map(|i| i.text.clone()).or_else(|| {
            e.inverse.iter().find_map(|c| match c {
                remotish_core::Change::UpsertItem(i) if i.id == e.item_id => Some(i.text.clone()),
                _ => None,
            })
        });
        e.message(name.as_deref().unwrap_or("objektet"))
    }

    /// "Ångra": den senaste raden (en tabellrad) återställs; är listan tom blir det ett fel.
    pub fn undo_last(&mut self) -> R<String> {
        self.require_writable()?;
        let entry = self.undo.pop().ok_or(remotish_core::undo::EMPTY)?;
        let label = self.undo_label(&entry);
        self.undoing = true;
        for c in entry.inverse {
            self.snapshot.record(c);
        }
        self.snapshot.refresh_summaries();
        self.persist();
        self.undoing = false;
        self.set_status(format!("Ångra: {label}"));
        Ok(label)
    }

    /// Planerna för Administration (kontrollerna: behörigheten och sparad inloggning).
    pub fn admin_plans(&self, ids: &[Uuid], op: crate::admin::AdminOp, message: Option<(&str, &str)>) -> (Vec<(String, crate::admin::AdminPlan)>, Vec<String>) {
        let mut plans = Vec::new();
        let mut errors = Vec::new();
        let mut allowed = Vec::new();
        for id in ids {
            // Mappar: "Reboot all"/"Shut down all" kräver AdministrationMenu och RebootAll på mappen.
            if self.snapshot.item(*id).is_some_and(|i| i.node_type.is_folder()) {
                if !matches!(op, crate::admin::AdminOp::Reboot | crate::admin::AdminOp::Shutdown) {
                    errors.push("Mappar kan bara startas om eller stängas av.".into());
                    continue;
                }
                if let Err(e) = self.require_item_ident(*id, security::ADMINISTRATION_MENU, "administrera").and_then(|_| self.require_item_ident(*id, security::REBOOT_ALL, "starta om allt i")) {
                    errors.push(e);
                    continue;
                }
            }
            allowed.push(*id);
        }
        for id in self.connect_targets(&allowed) {
            let (conn, name) = match self.readable_connection(id, "administrera") {
                Ok(v) => v,
                Err(e) => {
                    errors.push(e);
                    continue;
                }
            };
            if let Err(e) = self.require_item_ident(conn, security::ADMINISTRATION_MENU, "administrera") {
                errors.push(e);
                continue;
            }
            let Some(s) = self.effective_settings(conn) else { continue };
            let cred_id = s.credential_id.or(s.rocket_inline_credential).filter(|c| self.credential_usable(*c));
            let cred = cred_id.and_then(|c| self.snapshot.effective_credential(c, self.user_id()));
            let password = cred.as_ref().filter(|c| !c.always_prompt).and_then(|c| c.protected_password.as_deref()).and_then(|p| secret::unprotect_password(p).ok());
            let login = cred.as_ref().map(|c| (c.username.as_str(), c.domain.as_deref(), password.as_deref()));
            match crate::admin::plan(op, &name, &s.host, login, message) {
                Ok(p) => plans.push((name, p)),
                Err(e) => errors.push(e),
            }
        }
        (plans, errors)
    }

    /// Underlaget för LAPS: blocket `RDP_LAPS` (standardvärden utan block), målet och inloggningarna.
    pub fn laps_request(&self, id: Uuid) -> R<remotish_core::laps::LapsRequest> {
        let (conn, name) = self.readable_connection(id, "ansluta till")?;
        let s = self.effective_settings(conn).ok_or("Anslutningen saknar inställningar")?;
        if !matches!(s.protocol, remotish_core::Protocol::Rdp | remotish_core::Protocol::FreeRdp) {
            return Err(format!("”{name}”: LAPS gäller bara RDP-anslutningar."));
        }
        let props = self.laps_properties(conn).unwrap_or_default();
        let cred = |cid: Uuid| -> Option<remotish_core::laps::LapsCredential> {
            if !self.credential_usable(cid) {
                return None;
            }
            let c = self.snapshot.effective_credential(cid, self.user_id())?;
            let password = c.protected_password.as_deref().and_then(|p| secret::unprotect_password(p).ok()).unwrap_or_default();
            Some(remotish_core::laps::LapsCredential { username: c.username, domain: c.domain, password })
        };
        let credential = s.credential_id.or(s.rocket_inline_credential).and_then(cred);
        let decrypt = Some(props.decrypt_credentials_id).filter(|d| !d.is_nil()).and_then(cred);
        Ok(remotish_core::laps::LapsRequest { props, destination: s.host.clone(), credential, decrypt, entra: None })
    }

    fn laps_properties(&self, conn: Uuid) -> Option<remotish_core::laps::LapsProperties> {
        // Blocket som gäller (personligt, ärvt eller delat; `RDP_LAPS` tillåter alla tre).
        let r = self.snapshot.resolve_block(conn, remotish_core::properties::blocks::RDP_LAPS, self.user_id())?;
        let block = remotish_core::rocket_native::decode(&r.block.data)?;
        serde_json::from_value(serde_json::Value::Object(block)).ok()
    }

    /// Ska en vanlig anslutning gå via LAPS (`ActivateLAPS` i blocket, RDP)?
    pub fn laps_wanted(&self, id: Uuid) -> bool {
        let Some(conn) = self.snapshot.resolve_link(id) else { return false };
        let Some(s) = self.effective_settings(conn) else { return false };
        matches!(s.protocol, remotish_core::Protocol::Rdp | remotish_core::Protocol::FreeRdp) && self.laps_properties(conn).is_some_and(|p| p.activate)
    }
}

/// Öppnar en adress i standardwebbläsaren utan konsolfönster.
fn open_url(url: &str) -> R<()> {
    let mut cmd = std::process::Command::new("cmd");
    cmd.args(["/C", "start", "", url]);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    cmd.spawn().map(|_| ()).map_err(|e| format!("Kunde inte öppna {url}: {e}"))
}

/// Öppnar en webbadress (http/https) i standardwebbläsaren, t.ex. länkarna i Om-rutan.
#[tauri::command]
pub fn open_external(url: String) -> R<()> {
    let ok = (url.starts_with("https://") || url.starts_with("http://"))
        && !url.chars().any(|c| c.is_whitespace() || c.is_control() || matches!(c, '"' | '&' | '|' | '<' | '>' | '^' | '%'));
    if !ok {
        return Err(format!("Ogiltig webbadress: {url}"));
    }
    open_url(&url)
}

/// En giltig webbadress, med försöket `http://` + adress ("Öppna i webbläsaren").
pub fn browser_url(url: &str) -> Option<String> {
    let u = url.trim();
    if u.is_empty() || u.contains(char::is_whitespace) {
        return None;
    }
    let valid = |s: &str| {
        let lower = s.to_ascii_lowercase();
        (lower.starts_with("http://") || lower.starts_with("https://") || lower.starts_with("ftp://")) && s.split("://").nth(1).is_some_and(|h| !h.is_empty())
    };
    if valid(u) {
        Some(u.to_string())
    } else if u.contains('.') && valid(&format!("http://{u}")) {
        Some(format!("http://{u}"))
    } else {
        None
    }
}

#[tauri::command]
pub fn connect_as_options(state: State<Shared>, id: Uuid) -> R<ConnectAsOptions> {
    state.lock().connect_as_options(id)
}

/// "Anslut som" (`ButtonItemConnectAs_Click`): kräver behörigheten `ConnectAs` på anslutningen.
#[tauri::command]
pub fn connect_as(state: State<Shared>, id: Uuid, connect_as: ConnectAs, protocol: Option<remotish_core::Protocol>) -> R<Option<PasswordRequest>> {
    let mut c = state.lock();
    let (conn, _) = c.readable_connection(id, "ansluta till")?;
    c.require_item_ident(conn, security::CONNECT_AS, "ansluta som annan användare till")?;
    // `protocol`: t.ex. SFTP för en SSH-anslutning (Filöverföring → Sparad server).
    c.connect_item_opts(id, protocol, &ConnectOptions { connect_as: Some(connect_as), ..Default::default() })
}

/// "Anslut som" för flera markerade (anslutningar och mappar): samma inloggning – t.ex. användarnamn
/// och lösenord som angavs en gång – används för alla. Lösenordsfrågor returneras för dem som ändå
/// behöver en.
#[tauri::command]
pub fn connect_many_as(state: State<Shared>, ids: Vec<Uuid>, connect_as: ConnectAs) -> R<Vec<PasswordRequest>> {
    let mut c = state.lock();
    let targets = c.connect_targets(&ids);
    if targets.is_empty() {
        return Err("Det finns inga anslutningar i markeringen.".into());
    }
    for t in &targets {
        let (conn, _) = c.readable_connection(*t, "ansluta till")?;
        c.require_item_ident(conn, security::CONNECT_AS, "ansluta som annan användare till")?;
    }
    let opts = ConnectOptions { connect_as: Some(connect_as), ..Default::default() };
    let mut reqs = Vec::new();
    for t in targets {
        if let Some(r) = c.connect_item_opts(t, None, &opts)? {
            reqs.push(r);
        }
    }
    Ok(reqs)
}

/// "Anslut med alternativ": IP-adress, port, konsol och visning (`ConnectWithOptions`).
/// `place`: 0 helskärm, 1 eget fönster ("Connect in Separate Window"), 2 flik; `without_plugin`:
/// "Anslut utan PAM" (`ConnectionOptions.WithoutPlugin`).
#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub fn connect_with_options(state: State<Shared>, id: Uuid, use_ip: bool, port: Option<u16>, console: Option<bool>, place: Option<u8>, without_plugin: Option<bool>) -> R<Option<PasswordRequest>> {
    let mut c = state.lock();
    let (conn, _) = c.readable_connection(id, "ansluta till")?;
    c.require_item_ident(conn, security::CONNECT_WITH_OPTIONS, "ansluta med alternativ till")?;
    c.connect_item_opts(id, None, &ConnectOptions { use_ip, port, console: console.unwrap_or(false), place, without_plugin: without_plugin.unwrap_or(false), ..Default::default() })
}

/// "Anslut med protokoll" (`ConnectWithProtocols`).
#[tauri::command]
pub fn connect_with_protocol(state: State<Shared>, id: Uuid, protocol: remotish_core::Protocol) -> R<Option<PasswordRequest>> {
    let mut c = state.lock();
    let (conn, _) = c.readable_connection(id, "ansluta till")?;
    c.require_item_ident(conn, security::CONNECT_WITH_PROTOCOLS, "ansluta med ett annat protokoll till")?;
    c.connect_item(id, Some(protocol))
}

/// "Anslut med alternativ → Standardwebbläsare": anslutningens webbadress (`ConnectionProperties.Url`).
#[tauri::command]
pub fn connect_default_browser(state: State<Shared>, id: Uuid) -> R<String> {
    let c = state.lock();
    let (conn, name) = c.readable_connection(id, "ansluta till")?;
    c.require_item_ident(conn, security::CONNECT_WITH_OPTIONS, "ansluta med alternativ till")?;
    let s = c.effective_settings(conn).ok_or("Anslutningen saknar inställningar")?;
    // Fel när adressen saknas eller inte är giltig.
    let url = s.url.as_deref().and_then(browser_url).ok_or_else(|| format!("”{name}” har ingen giltig webbadress."))?;
    open_url(&url)?;
    Ok(url)
}

#[tauri::command]
pub fn items_disconnect(state: State<Shared>, ids: Vec<Uuid>) -> usize {
    state.lock().disconnect_items(&ids)
}

#[tauri::command]
pub fn items_reconnect(state: State<Shared>, ids: Vec<Uuid>, connect_as: Option<ConnectAs>) -> R<Vec<PasswordRequest>> {
    state.lock().reconnect_items(&ids, connect_as)
}

/// Kopierar lösenordet i anslutningens inloggningsuppgift till Windows urklipp (skickas inte till webbvyn).
#[tauri::command]
pub fn connection_copy_password(state: State<Shared>, id: Uuid) -> R<()> {
    let mut c = state.lock();
    let copy = c.connection_password(id)?;
    c.copy_password_to_clipboard(copy)
}

/// Ping: ett ICMP-eko per anslutning, parallellt.
#[tauri::command]
pub async fn items_ping(state: State<'_, Shared>, ids: Vec<Uuid>) -> R<Vec<PingResult>> {
    let targets = state.lock().ping_targets(&ids);
    let job = tauri::async_runtime::spawn_blocking(move || {
        let handles: Vec<_> = targets
            .into_iter()
            .map(|(id, name, host)| {
                std::thread::spawn(move || match host {
                    None => PingResult { id, name, host: String::new(), ok: false, address: None, round_trip_ms: None, error: Some("Anslutningen har inget mål eller IP-adress.".into()) },
                    Some(h) => match remotish_core::ping::ping(&h, remotish_core::ping::DEFAULT_TIMEOUT_MS) {
                        Ok(r) => PingResult { id, name, host: h, ok: true, address: Some(r.address), round_trip_ms: Some(r.round_trip_ms), error: None },
                        Err(e) => PingResult { id, name, host: h, ok: false, address: None, round_trip_ms: None, error: Some(e) },
                    },
                })
            })
            .collect();
        handles.into_iter().filter_map(|h| h.join().ok()).collect::<Vec<_>>()
    });
    let results = job.await.map_err(|e| e.to_string())?;
    let ok = results.iter().filter(|r| r.ok).count();
    state.lock().set_status(format!("Ping: {ok} av {} svarade", results.len()));
    Ok(results)
}

/// "Anslutningshistorik" för ett objekt: historikloggen (`LogTypes.History`) för anslutningen, eller för
/// alla anslutningar i mappen. Kräver `ConnectionHistoryRead`.
#[tauri::command]
pub async fn item_history(state: State<'_, Shared>, id: Uuid) -> R<Vec<remotish_store_rocket_sql::LogEntry>> {
    let (job, ids) = {
        let c = state.lock();
        c.require_read(id, "läsa historiken för")?;
        c.guard().require_global(security::CONNECTION_HISTORY_READ, "läsa anslutningshistoriken")?;
        let crate::controller::Backend::RocketSql { store, .. } = &c.backend else {
            return Err("Anslutningshistoriken finns bara i Rocket-databaser.".into());
        };
        let mut ids: std::collections::HashSet<Uuid> = c.connect_targets(&[id]).into_iter().filter_map(|i| c.snapshot.resolve_link(i)).collect();
        ids.insert(c.snapshot.resolve_link(id).unwrap_or(id));
        let store = store.clone();
        (c.runtime.spawn(async move { store.lock().await.logs(2, 5000).await.map_err(|e| e.to_string()) }), ids)
    };
    let rows = job.await.map_err(|e| e.to_string())??;
    Ok(rows.into_iter().filter(|r| ids.contains(&r.item_id)).collect())
}

/// "Skapa genväg": en genväg per objekt på skrivbordet. Returnerar filerna.
#[tauri::command]
pub async fn items_create_shortcut(state: State<'_, Shared>, ids: Vec<Uuid>) -> R<Vec<String>> {
    let items: Vec<(Uuid, String)> = {
        let c = state.lock();
        let mut v = Vec::new();
        for id in &ids {
            c.require_read(*id, "skapa en genväg till")?;
            let item = c.snapshot.item(*id).ok_or("Objektet finns inte")?;
            v.push((*id, item.text.clone()));
        }
        v
    };
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let job = tauri::async_runtime::spawn_blocking(move || {
        let dir = crate::shortcut::target_dir();
        items.iter().map(|(id, text)| crate::shortcut::create(dir.as_deref(), text, *id, &exe).map(|p| p.display().to_string())).collect::<R<Vec<_>>>()
    });
    job.await.map_err(|e| e.to_string())?
}

/// Anslutningen ur `-connect:<id>` (genvägen), en gång när webbvyn startat.
#[tauri::command]
pub fn startup_connect(state: State<Shared>) -> R<Option<PasswordRequest>> {
    let mut c = state.lock();
    let Some(id) = c.startup_connect.take() else { return Ok(None) };
    c.connect_item(id, None)
}

#[tauri::command]
pub fn folder_set_sort(state: State<Shared>, id: Uuid, sort: bool) -> R<()> {
    state.lock().set_folder_sort(id, sort)
}

#[tauri::command]
pub fn folder_sort_get(state: State<Shared>, id: Uuid) -> bool {
    state.lock().snapshot.folder_order(id).sort
}

#[tauri::command]
pub fn item_move_step(state: State<Shared>, id: Uuid, direction: remotish_core::order::Direction) -> R<bool> {
    state.lock().move_step(id, direction)
}

#[tauri::command]
pub fn undo_info(state: State<Shared>) -> UndoInfo {
    let c = state.lock();
    let label = c.undo.peek().map(|e| c.undo_label(e));
    UndoInfo { count: c.undo.len(), label }
}

#[tauri::command]
pub fn undo_last(state: State<Shared>) -> R<String> {
    state.lock().undo_last()
}

/// Administration: starta om, stäng av, logga ut alla eller skicka meddelande (se `admin.rs`).
#[tauri::command]
pub async fn items_admin(state: State<'_, Shared>, ids: Vec<Uuid>, op: crate::admin::AdminOp, title: Option<String>, message: Option<String>) -> R<AdminOutcome> {
    let (plans, errors) = state.lock().admin_plans(&ids, op, message.as_deref().map(|m| (title.as_deref().unwrap_or("Remotish"), m)));
    let job = tauri::async_runtime::spawn_blocking(move || {
        let mut out = AdminOutcome { errors, ..Default::default() };
        for (name, p) in plans {
            match crate::admin::execute(&p) {
                Ok(what) => out.done.push(format!("{name}: {what}")),
                Err(e) => out.errors.push(format!("”{name}”: {e}")),
            }
        }
        out
    });
    let out = job.await.map_err(|e| e.to_string())?;
    state.lock().set_status(format!("{}: {} klara, {} fel", op.label(), out.done.len(), out.errors.len()));
    Ok(out)
}

/// "Connect via LAPS" (`ButtonItemConnectViaLAPS_Click`): RDP med det lokala administratörslösenordet
/// ur katalogen (se `remotish_core::laps`). Även en vanlig anslutning med `ActivateLAPS` går hit.
#[tauri::command]
pub async fn connect_via_laps(state: State<'_, Shared>, id: Uuid) -> R<Option<PasswordRequest>> {
    laps_connect(&state, id).await
}

pub async fn laps_connect(state: &Shared, id: Uuid) -> R<Option<PasswordRequest>> {
    let req = state.lock().laps_request(id)?;
    let local_admin = req.props.local_admin.clone();
    let destination = req.destination.clone();
    let script = remotish_core::laps::script(&req)?;
    let job = tauri::async_runtime::spawn_blocking(move || remotish_core::laps::run(&script, std::time::Duration::from_secs(60)));
    let out = job.await.map_err(|e| e.to_string())??;
    let r = remotish_core::laps::parse_output(&out, &local_admin)?;
    // Användaren ur svaret, domänen = målet (lokalt konto på datorn), lösenordet.
    let opts = ConnectOptions { login: Some((r.account, Some(remotish_core::laps::computer_name(&destination)), r.password)), ..Default::default() };
    state.lock().connect_item_opts(id, None, &opts)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn browser_url_validation() {
        assert_eq!(browser_url("https://intra.local/x").as_deref(), Some("https://intra.local/x"));
        assert_eq!(browser_url("intra.local").as_deref(), Some("http://intra.local"));
        assert_eq!(browser_url("inte en adress"), None);
        assert_eq!(browser_url(""), None);
    }

    #[test]
    fn wol_settings_from_network_settings() {
        assert_eq!(WolSettings::from_rocket(0, 7), WolSettings { method: WolMethod::Standard, port: 7, from_environment: true });
        assert_eq!(WolSettings::from_rocket(1, 4000), WolSettings { method: WolMethod::Subnet, port: 4000, from_environment: true });
        assert_eq!(WolSettings::from_rocket(2, 0).port, wol::DEFAULT_PORT);
        assert_eq!(WolSettings::from_rocket(1, 70000).port, wol::DEFAULT_PORT);
    }

    #[test]
    fn wol_settings_default() {
        let d = WolSettings::default();
        assert_eq!((d.method, d.port), (WolMethod::Standard, 7), "NetworkSettings: WOLMethod 0, WOLPort 7");
        let s: WolSettings = serde_json::from_str(r#"{"method":"Subnet"}"#).unwrap();
        assert_eq!((s.method, s.port), (WolMethod::Subnet, 7));
    }
}
