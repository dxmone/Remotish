//! Användarinställningar i en Rocket-miljö (lagringsformatets fältnamn och standardvärden,
//! kontrollerade mot rader som Rockets klient skrivit):
//!
//! * **`InternalSettings`** (`ConfigDataAccessor.InternalSettings`): blocket
//!   `NodeRolePropertyIds.UserSettings_Internal` på det globala inställningsobjektet
//!   (`GlobalIds.ID_FOR_SETTINGS`) med `UserId` = den inloggade (`DataAccessor.UserId`; nil i
//!   filmiljöer) – alltså i miljön, per användare, inte i `profile.json`. Läses med
//!   `PropertiesGet` + `GetObjectFromXmlString` (saknas blocket: en ny `InternalSettings`), skrivs med
//!   `PropertiesSet` (base64-JSON som övriga block). Här finns bl.a.
//!   - `LastUsedCredsItems` (`DataAccessor.AddLastUsedCredentialsItem`): `LastUsedCredsParameter`
//!     (`Id`, `DisplayName`, `Props`); en inloggningsuppgift ger `Id` + `DisplayName` (namnet) och
//!     `Props` null, en tillfällig inloggning `Id` = `Guid.Empty` och `Props` (`CredentialsProperties`).
//!     Posten tas bort (`Remove`, `LastUsedCredsParameter.Equals`) och läggs först (`Insert(0)`),
//!     högst 10 (`RemoveRange`).
//!   - `MultipleConnectionOptions` (`ConnectMultipleOptions`): `Name` + `ConnectionOptions`; "Save as"
//!     gör `Remove` (objektlikhet – `MultipleConnectionOptions` har ingen egen `Equals`, så en profil
//!     med samma namn tas inte bort) + `Insert(0)`, högst 15.
//! * **`ConnectionSettings`** (`ConfigDataAccessor.ConnectionSettings`): blocket
//!   `UserSettings_Connections` på samma objekt; `SessionRefreshInterval` (ms, 0 = av) styr
//!   `SessionWatcher`s timer.

use crate::{PropertyBlock, Snapshot, ids};
use serde_json::{Map, Value, json};
use uuid::{Uuid, uuid};

/// `NodeRolePropertyIds.UserSettings_Internal`.
pub const INTERNAL_SETTINGS: Uuid = uuid!("AE7C7018-9DE0-4861-B53C-6D7B8AD8836F");
/// `NodeRolePropertyIds.UserSettings_Connections`.
pub const CONNECTION_SETTINGS: Uuid = uuid!("CBCBEDD6-258B-4CA3-A149-075EB1D8EC16");

/// Rockets gränser.
pub const MAX_LAST_USED: usize = 10;
pub const MAX_PROFILES: usize = 15;

/// Användarens block (personlig rad för `user`, annars den delade).
pub fn user_block(s: &Snapshot, role: Uuid, user: Uuid) -> Option<&str> {
    let find = |u: Uuid| s.properties.iter().find(|p| p.item_id == ids::GLOBAL_SETTINGS_ITEM && p.user_id == u && p.role_property_id == role).map(|p| p.data.as_str());
    find(user).or_else(|| find(Uuid::nil()))
}

/// `InternalSettings` för användaren (tomt objekt utan block).
pub fn internal_settings(s: &Snapshot, user: Uuid) -> Map<String, Value> {
    s.properties
        .iter()
        .find(|p| p.item_id == ids::GLOBAL_SETTINGS_ITEM && p.user_id == user && p.role_property_id == INTERNAL_SETTINGS)
        .and_then(|p| crate::rocket_native::decode(&p.data))
        .unwrap_or_default()
}

/// Skriver `InternalSettings` för användaren (`ConfigDataAccessor.set_InternalSettings`: `PropertiesSet`
/// med `UserId` = användaren). Fält som Remotish inte känner till lämnas som de var.
pub fn set_internal_settings(s: &mut Snapshot, user: Uuid, m: &Map<String, Value>) {
    let data = crate::rocket_native::encode(m);
    s.record(crate::Change::UpsertProperty(PropertyBlock { item_id: ids::GLOBAL_SETTINGS_ITEM, user_id: user, role_property_id: INTERNAL_SETTINGS, data }));
}

fn list<'a>(m: &'a mut Map<String, Value>, key: &str) -> &'a mut Vec<Value> {
    let v = m.entry(key).or_insert_with(|| Value::Array(Vec::new()));
    if !v.is_array() {
        *v = Value::Array(Vec::new());
    }
    v.as_array_mut().expect("lista")
}

/// En post i `LastUsedCredsItems`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LastUsed {
    /// En inloggningsuppgift (`Id`, `DisplayName`).
    Credential { id: Uuid, name: String },
    /// En tillfällig inloggning (`Props`: `Username`, `Domain`; lösenordet sparas inte av Remotish).
    Custom { username: String, domain: String },
}

impl LastUsed {
    fn to_json(&self) -> Value {
        match self {
            LastUsed::Credential { id, name } => json!({ "Id": id.to_string(), "DisplayName": name, "Props": null }),
            LastUsed::Custom { username, domain } => json!({
                "Id": Uuid::nil().to_string(),
                "DisplayName": null,
                "Props": {
                    "Username": username, "Domain": domain, "Password": null, "AlwaysPromptForPassword": false,
                    "UseLocalComputer": false, "PwLastModified": "0001-01-01T00:00:00", "ResolveCredExternal": "",
                    "Custom1": "", "Custom2": "", "Custom3": "", "TwoFaUsage": 0, "CryptoVersion": 1, "KeyScope": 0,
                    "KeyVersion": 0, "MigrationStampUtc": "0001-01-01T00:00:00"
                }
            }),
        }
    }

    fn from_json(v: &Value) -> Option<Self> {
        let id = v.get("Id").and_then(Value::as_str).and_then(|s| Uuid::parse_str(s).ok()).unwrap_or_default();
        if !id.is_nil() {
            return Some(LastUsed::Credential { id, name: v.get("DisplayName").and_then(Value::as_str).unwrap_or_default().to_string() });
        }
        let p = v.get("Props")?.as_object()?;
        let username = p.get("Username").and_then(Value::as_str).unwrap_or_default().to_string();
        let domain = p.get("Domain").and_then(Value::as_str).unwrap_or_default().to_string();
        Some(LastUsed::Custom { username, domain })
    }

    /// `LastUsedCredsParameter.Equals`: samma uppgift, eller samma tillfälliga användare.
    fn same(&self, o: &LastUsed) -> bool {
        match (self, o) {
            (LastUsed::Credential { id: a, .. }, LastUsed::Credential { id: b, .. }) => a == b,
            (LastUsed::Custom { username: a, domain: d }, LastUsed::Custom { username: b, domain: e }) => a.eq_ignore_ascii_case(b) && d.eq_ignore_ascii_case(e),
            _ => false,
        }
    }
}

/// `LastUsedCredsItems` för användaren, senaste först.
pub fn last_used(s: &Snapshot, user: Uuid) -> Vec<LastUsed> {
    internal_settings(s, user).get("LastUsedCredsItems").and_then(Value::as_array).into_iter().flatten().filter_map(LastUsed::from_json).collect()
}

/// `AddLastUsedCredentialsItem`: posten först, samma post flyttas upp, högst 10.
pub fn add_last_used(s: &mut Snapshot, user: Uuid, entry: LastUsed) {
    let mut m = internal_settings(s, user);
    let items = list(&mut m, "LastUsedCredsItems");
    items.retain(|v| !LastUsed::from_json(v).is_some_and(|x| x.same(&entry)));
    items.insert(0, entry.to_json());
    items.truncate(MAX_LAST_USED);
    set_internal_settings(s, user, &m);
}

/// Valen i en profil (Rockets `ConnectionOptions`; bara de val Remotish dialog har).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProfileOptions {
    /// `SetProtocol` + `Protocol` (Rockets protokollkod).
    pub protocol: Option<i32>,
    /// `SetCreds` + `CredentialsId` (`Guid.Empty` = ingen inloggning).
    pub credentials: Option<Uuid>,
    /// `SetPlace` + `Place`.
    pub place: Option<i64>,
    /// `SetConsole`/`Console`.
    pub console: bool,
    /// `SetConnectIP`.
    pub via_ip: bool,
}

/// Rockets `ConnectionOptions` med standardvärdena (konstruktorn).
fn connection_options_template() -> Map<String, Value> {
    serde_json::from_str(
        r#"{"SetProtocol":false,"Protocol":0,"SetMonitor":false,"Monitor":-1,"SetPlace":false,"Place":0,"SetCreds":false,"CredentialsId":"00000000-0000-0000-0000-000000000000","CredsAlreadySet":false,"SetPort":false,"Port":0,"SetLAPS":false,"LAPS":false,"SetConsole":false,"Console":false,"SetConnectIP":false,"SetHyperVConsole":false,"HyperVConsole":false,"DoNotSetLocation":false,"TabId":"00000000-0000-0000-0000-000000000000","DelayConnect":false,"StartPseudoConnApp":false,"ExtAppId":"00000000-0000-0000-0000-000000000000","ConnectUsingHtml":false,"WithoutPlugin":false,"SpecialParams":null}"#,
    )
    .unwrap_or_default()
}

impl ProfileOptions {
    fn to_json(&self) -> Value {
        let mut m = connection_options_template();
        if let Some(p) = self.protocol {
            m.insert("SetProtocol".into(), Value::Bool(true));
            m.insert("Protocol".into(), Value::from(p));
        }
        if let Some(c) = self.credentials {
            m.insert("SetCreds".into(), Value::Bool(true));
            m.insert("CredentialsId".into(), Value::String(c.to_string()));
        }
        if let Some(p) = self.place {
            m.insert("SetPlace".into(), Value::Bool(true));
            m.insert("Place".into(), Value::from(p));
        }
        m.insert("SetConsole".into(), Value::Bool(self.console));
        m.insert("Console".into(), Value::Bool(self.console));
        m.insert("SetConnectIP".into(), Value::Bool(self.via_ip));
        Value::Object(m)
    }

    fn from_json(v: &Value) -> Self {
        let b = |k: &str| v.get(k).and_then(Value::as_bool).unwrap_or(false);
        let i = |k: &str| v.get(k).and_then(Value::as_i64).unwrap_or(0);
        ProfileOptions {
            protocol: b("SetProtocol").then(|| i("Protocol") as i32),
            credentials: b("SetCreds").then(|| v.get("CredentialsId").and_then(Value::as_str).and_then(|s| Uuid::parse_str(s).ok()).unwrap_or_default()),
            place: b("SetPlace").then(|| i("Place")),
            console: b("SetConsole") && b("Console"),
            via_ip: b("SetConnectIP"),
        }
    }
}

/// `MultipleConnectionOptions` för användaren, senaste först (samma namn kan finnas flera gånger).
pub fn profiles(s: &Snapshot, user: Uuid) -> Vec<(String, ProfileOptions)> {
    internal_settings(s, user)
        .get("MultipleConnectionOptions")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(|p| (p.get("Name").and_then(Value::as_str).unwrap_or_default().to_string(), ProfileOptions::from_json(p.get("ConnectionOptions").unwrap_or(&Value::Null))))
        .collect()
}

/// "Save as" i `ConnectMultipleOptions`: profilen först, högst 15 (en äldre profil med samma namn
/// ligger kvar, som i Rocket).
pub fn add_profile(s: &mut Snapshot, user: Uuid, name: &str, o: &ProfileOptions) {
    let mut m = internal_settings(s, user);
    let items = list(&mut m, "MultipleConnectionOptions");
    items.insert(0, json!({ "Name": name, "ConnectionOptions": o.to_json() }));
    items.truncate(MAX_PROFILES);
    set_internal_settings(s, user, &m);
}

/// Knappen "Remove" bredvid "Load values from": den valda profilen (plats `index`) tas bort.
pub fn remove_profile(s: &mut Snapshot, user: Uuid, index: usize) -> bool {
    let mut m = internal_settings(s, user);
    let items = list(&mut m, "MultipleConnectionOptions");
    if index >= items.len() {
        return false;
    }
    items.remove(index);
    set_internal_settings(s, user, &m);
    true
}

/// `ConnectionSettings.SessionRefreshInterval` (ms; 0 = sessionsvyn uppdateras inte av sig själv).
pub fn session_refresh_interval(s: &Snapshot, user: Uuid) -> u32 {
    user_block(s, CONNECTION_SETTINGS, user)
        .and_then(crate::rocket_native::decode)
        .and_then(|m| m.get("SessionRefreshInterval").and_then(Value::as_i64))
        .filter(|v| *v > 0)
        .map(|v| v.min(u32::MAX as i64) as u32)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    const USER: Uuid = uuid!("260F9807-316A-42EC-A768-D9812CD6AD02");

    /// Blocket som Rocket skriver det; övriga fält behålls, listorna som Rocket hanterar dem.
    #[test]
    fn internal_settings_like_rocket() {
        let mut s = Snapshot::with_rocket_roots();
        let rocket = r#"{"DockLayout":"x","LastUsedCredsItems":[{"Id":"11111111-2222-3333-4444-555555555555","DisplayName":"Konto","Props":null}],"MultipleConnectionOptions":[],"QuickConnectCloseAfterConnect":true}"#;
        s.properties.push(PropertyBlock { item_id: ids::GLOBAL_SETTINGS_ITEM, user_id: USER, role_property_id: INTERNAL_SETTINGS, data: crate::secret::b64_encode(rocket.as_bytes()) });
        assert_eq!(last_used(&s, USER), vec![LastUsed::Credential { id: uuid!("11111111-2222-3333-4444-555555555555"), name: "Konto".into() }]);
        assert!(last_used(&s, Uuid::nil()).is_empty(), "personligt per användare");
        add_last_used(&mut s, USER, LastUsed::Custom { username: "kalle".into(), domain: "CORP".into() });
        for i in 0..12 {
            add_last_used(&mut s, USER, LastUsed::Credential { id: Uuid::from_u128(i + 1), name: format!("{i}") });
        }
        add_last_used(&mut s, USER, LastUsed::Credential { id: Uuid::from_u128(5), name: "4".into() });
        let l = last_used(&s, USER);
        assert_eq!(l.len(), MAX_LAST_USED);
        assert_eq!(l[0], LastUsed::Credential { id: Uuid::from_u128(5), name: "4".into() });
        assert_eq!(l.iter().filter(|x| matches!(x, LastUsed::Credential { id, .. } if *id == Uuid::from_u128(5))).count(), 1);
        let m = internal_settings(&s, USER);
        assert_eq!((m["DockLayout"].as_str(), m["QuickConnectCloseAfterConnect"].as_bool()), (Some("x"), Some(true)), "okända fält behålls");

        let o = ProfileOptions { protocol: Some(4), credentials: Some(Uuid::nil()), place: Some(2), console: true, via_ip: false };
        add_profile(&mut s, USER, "Telnet", &o);
        add_profile(&mut s, USER, "Telnet", &ProfileOptions::default());
        let p = profiles(&s, USER);
        assert_eq!(p.len(), 2, "samma namn tas inte bort (objektlikhet i Rocket)");
        assert_eq!(p[1], ("Telnet".to_string(), o));
        let raw = &internal_settings(&s, USER)["MultipleConnectionOptions"][1]["ConnectionOptions"];
        assert_eq!((raw["SetProtocol"].as_bool(), raw["Protocol"].as_i64(), raw["Monitor"].as_i64(), raw["SetPlace"].as_bool()), (Some(true), Some(4), Some(-1), Some(true)));
        for i in 0..20 {
            add_profile(&mut s, USER, &format!("p{i}"), &ProfileOptions::default());
        }
        assert_eq!(profiles(&s, USER).len(), MAX_PROFILES);
        assert!(remove_profile(&mut s, USER, 0));
        assert_eq!(profiles(&s, USER)[0].0, "p18");
        assert!(!remove_profile(&mut s, USER, 99));
    }

    #[test]
    fn session_interval_like_rocket() {
        let mut s = Snapshot::with_rocket_roots();
        assert_eq!(session_refresh_interval(&s, USER), 0);
        let put = |s: &mut Snapshot, user: Uuid, v: i64| s.properties.push(PropertyBlock { item_id: ids::GLOBAL_SETTINGS_ITEM, user_id: user, role_property_id: CONNECTION_SETTINGS, data: crate::secret::b64_encode(format!("{{\"SessionRefreshInterval\":{v}}}").as_bytes()) });
        put(&mut s, Uuid::nil(), 30000);
        assert_eq!(session_refresh_interval(&s, USER), 30000);
        put(&mut s, USER, 5000);
        assert_eq!(session_refresh_interval(&s, USER), 5000, "personlig rad före delad");
    }
}
