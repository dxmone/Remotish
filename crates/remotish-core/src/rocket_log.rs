//! Posterna som Rocket skriver i sin `Logs`-tabell, i Rockets eget format så att Rockets loggvyer kan
//! läsa dem: `Details` är base64(UTF-8(JSON)) av ett detaljobjekt (`SerializerFunctions.
//! GetXmlStringForObject` serialiserar med Newtonsoft trots namnet).
//!
//! * Ändringsloggen (`LogTypes.Change` = 1, `DataAccessor.AddChangeLogItem`): `ChangeLogDetails`
//!   med `ResourceId` (resursnamnet för texten, t.ex. "PasswordCopied" = "Password of item '{0}' was
//!   copied to clipboard.") och `Parameter` (lista med textargument). Objektets id och namn i
//!   `ItemId`/`ItemName`; inget skrivs för privata objekt när `LogSettings.IgnorePrivateChanges` är satt.
//! * Anslutningshistoriken (`LogTypes.History` = 2, `DataAccessor.AddConnectionHistoryItem`):
//!   `ConnectionLogDetails` med `ActionType` (`ConnectionActionTypes`), `ConnectWithUser`,
//!   `ConnectToComputer` (målet), `ConnectionProtocol` (tomt när protokollet är Default, som vid
//!   check-out/check-in) och `Comment`.

use base64::Engine as _;
use serde::{Deserialize, Serialize};

/// `LogTypes.Change`.
pub const LOG_CHANGE: i32 = 1;
/// `LogTypes.History`.
pub const LOG_HISTORY: i32 = 2;

/// Rockets `NodeRolePropertyIds.EnvironmentSettings_Logs`: blocket med `LogSettings` på det globala
/// inställningsobjektet.
pub const LOG_SETTINGS: uuid::Uuid = uuid::uuid!("866C4579-D05B-4913-8538-57FCA007EFB9");

/// De delar av Rockets `LogSettings` som avgör om en post skrivs (konstruktorn: alla loggar på,
/// `IgnorePrivateChanges` av).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LogSettings {
    pub activate_change_log: bool,
    pub activate_connection_history: bool,
    pub ignore_private_changes: bool,
}

impl Default for LogSettings {
    fn default() -> Self {
        Self { activate_change_log: true, activate_connection_history: true, ignore_private_changes: false }
    }
}

/// Läser blocket [`LOG_SETTINGS`] (standardvärden utan block eller fält).
pub fn log_settings(data: Option<&str>) -> LogSettings {
    let mut s = LogSettings::default();
    let Some(d) = data else { return s };
    let f = |n: &str| crate::security::rocket_setting_flag(d, n);
    if let Some(b) = f("ActivateChangeLog") {
        s.activate_change_log = b;
    }
    if let Some(b) = f("ActivateConnectionHistory") {
        s.activate_connection_history = b;
    }
    if let Some(b) = f("IgnorePrivateChanges") {
        s.ignore_private_changes = b;
    }
    s
}

/// Rockets `ConnectionActionTypes`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ConnectionAction {
    None,
    Connect,
    Disconnect,
    Start,
    Checkout,
    Checkin,
}

impl ConnectionAction {
    pub fn code(self) -> i32 {
        match self {
            ConnectionAction::None => 0,
            ConnectionAction::Connect => 1,
            ConnectionAction::Disconnect => 2,
            ConnectionAction::Start => 3,
            ConnectionAction::Checkout => 4,
            ConnectionAction::Checkin => 5,
        }
    }
}

/// JSON-objekt med fälten i Rockets ordning (Newtonsoft skriver fälten i deklarationsordning).
fn encode(fields: &[(&str, serde_json::Value)]) -> String {
    let body = fields.iter().map(|(k, v)| format!("{}:{}", serde_json::Value::from(*k), v)).collect::<Vec<_>>().join(",");
    base64::engine::general_purpose::STANDARD.encode(format!("{{{body}}}"))
}

/// `ChangeLogDetails` för ändringsloggen.
pub fn change_log_details(resource_id: &str, parameters: &[&str]) -> String {
    // Rocket skickar `null` när posten saknar argument (t.ex. "SyncSuccessful").
    let params = if parameters.is_empty() { serde_json::Value::Null } else { parameters.iter().map(|p| serde_json::Value::from(*p)).collect() };
    encode(&[("ResourceId", resource_id.into()), ("Parameter", params)])
}

/// `ConnectionLogDetails` för anslutningshistoriken.
pub fn history_details(action: ConnectionAction, user: &str, destination: &str, protocol: &str, comment: &str) -> String {
    encode(&[
        ("ActionType", action.code().into()),
        ("ConnectWithUser", user.into()),
        ("ConnectToComputer", destination.into()),
        ("ConnectionProtocol", protocol.into()),
        ("Comment", comment.into()),
    ])
}

/// Läser `Details` ur Rockets logg som JSON (base64-JSON; annars `None`).
pub fn decode_details(details: &str) -> Option<serde_json::Value> {
    let bytes = base64::engine::general_purpose::STANDARD.decode(details.trim()).ok()?;
    serde_json::from_slice(&bytes).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Samma kodning som Rockets egna rader i `Logs` (t.ex. `ItemDeleted` i RocketRemotishWiz).
    #[test]
    fn details_like_rocket() {
        assert_eq!(change_log_details("ItemDeleted", &["C31"]), "eyJSZXNvdXJjZUlkIjoiSXRlbURlbGV0ZWQiLCJQYXJhbWV0ZXIiOlsiQzMxIl19");
        let pw = decode_details(&change_log_details("PasswordCopied", &["Drift"])).unwrap();
        assert_eq!(pw, serde_json::json!({"ResourceId": "PasswordCopied", "Parameter": ["Drift"]}));
        let h = decode_details(&history_details(ConnectionAction::Checkout, "kalle@CORP", "srv01", "", "patch")).unwrap();
        assert_eq!(h["ActionType"], 4);
        assert_eq!(h["ConnectToComputer"], "srv01");
        assert_eq!(h["Comment"], "patch");
        assert_eq!(decode_details("inte base64"), None);
    }

    /// `LogSettings`-konstruktorn: loggarna på, privata ändringar loggas.
    #[test]
    fn log_settings_defaults() {
        assert_eq!(log_settings(None), LogSettings::default());
        let d = base64::engine::general_purpose::STANDARD.encode(r#"{"ActivateChangeLog":false,"IgnorePrivateChanges":true}"#);
        let s = log_settings(Some(&d));
        assert_eq!((s.activate_change_log, s.activate_connection_history, s.ignore_private_changes), (false, true, true));
    }
}
