//! Rockets egna egenskapsblock i `ItemProperties`.
//!
//! **Format** (från anropsgrafen i Rockets `CommonHelper.SerializerFunctions`, utan dekompilering):
//! - skrivning: `Data = Base64(UTF8(JsonConvert.SerializeObject(objekt)))`
//! - äldre skrivning: `Base64(UTF8(XmlSerializer-XML))`
//! - läsning: base64-avkoda; börjar texten med `<` tolkas den som XML, annars som JSON.
//!
//! **Block-GUID:er** (`CloudAdminAPI.BaseIds.NodeRolePropertyIds`, parade ur metadata och bekräftade
//! mot GUID:erna i Rockets uppgraderingsskript `_2024Patch11`).

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use remotish_core::security::PermissionSettings;
use remotish_core::{ConnectionSettings, Protocol};
use std::borrow::Cow;
use uuid::{Uuid, uuid};

pub const CONNECTION_PROPERTIES: Uuid = uuid!("ECBEDED6-E62E-452C-84B7-697D5834D53D");
pub const EXTAPP_PROPERTIES: Uuid = uuid!("B7B483E8-7407-4A28-8B67-E72CF57AD7BC");
pub const CREDENTIAL_PROPERTIES: Uuid = uuid!("5B5AA970-E8EA-4162-BECE-6A366E150C92");
pub const FOLDER_CONNECTION: Uuid = uuid!("0D6B6153-0174-4B41-B18D-6DA6E63614C2");
pub const CRED_ASSIGNMENT: Uuid = uuid!("DE830943-8687-4C45-AADE-1FC83C5BEDB6");
pub const RDP_CONNECTION: Uuid = uuid!("C86F7236-CAF8-46C9-8CE8-5752993E1746");
pub const RDP_GATEWAY: Uuid = uuid!("403C2495-5673-46C6-9FD4-3A25F4D68669");
/// Rockets SSH-block (`SSH_Connection`, Rocket 2027 / 20.0.9061; GUID ur Rockets egen metadata).
pub const SSH_CONNECTION: Uuid = uuid!("1B44BCDD-AB0B-4CA2-BE24-937729BB1842");
/// Rockets OpenSSH-block (`OpenSSH_Connection`).
pub const OPENSSH_CONNECTION: Uuid = uuid!("3B1B1C84-9D23-4556-9B3B-8C4599A0F612");
/// Rockets Telnet- och VNC-block. Rättat 2026-11-24: i `NodeRolePropertyIds`-konstruktorn föregår
/// GUID-strängen sitt fält (`ldstr` → `newobj Guid` → `stsfld`), så `Telnet_Connection` är `23797310-…`
/// och `VNC_Connection` `8EFCF313-…` (tidigare förskjutna ett steg).
pub const TELNET_CONNECTION: Uuid = remotish_core::properties::blocks::TELNET_CONNECTION;
pub const VNC_CONNECTION: Uuid = remotish_core::properties::blocks::VNC_CONNECTION;

/// Avkodar Rockets `Data`. Text som inte är base64 (t.ex. Remotish egna JSON-block) lämnas orörd.
pub fn decode_data(data: &str) -> Cow<'_, str> {
    let t = data.trim();
    if t.starts_with('{') || t.starts_with('<') || t.is_empty() {
        return Cow::Borrowed(data);
    }
    match STANDARD.decode(t).ok().and_then(|b| String::from_utf8(b).ok()) {
        Some(s) if s.trim_start().starts_with(['{', '<', '[']) => Cow::Owned(s),
        _ => Cow::Borrowed(data),
    }
}

/// Kodar ett block som Rocket gör: base64 av UTF-8-JSON.
pub fn encode_json(value: &serde_json::Value) -> String {
    STANDARD.encode(value.to_string().as_bytes())
}

/// Ett nytt ConnectionProperties-objekt med samma fält som Rocket själv skriver (observerat med
/// Rockets egen API: `Set-RDPropertiesConnection`).
pub fn default_connection_properties() -> serde_json::Map<String, serde_json::Value> {
    let nil = "00000000-0000-0000-0000-000000000000";
    match serde_json::json!({
        "Destination": "", "Protocol": 0, "IpAddress": "", "IpAddressDescription": "", "AdditionalIp": [],
        "MacAddress": "", "Url": "", "PreStartAppId": nil, "PostStartAppId": nil, "Tags": "",
        "Custom1": "", "Custom2": "", "Custom3": ""
    }) {
        serde_json::Value::Object(m) => m,
        _ => unreachable!(),
    }
}

/// Uppdaterar Rockets `ConnectionProperties`-block med Remotish inställningar.
///
/// Befintliga fält som Remotish inte känner till (taggar, egna fält, MAC-adress …) bevaras.
/// Returnerar `None` om protokollet inte finns i Rocket, eller om det befintliga blocket är i
/// äldre XML-format (då skrivs inget, så att Rockets data aldrig skadas).
pub fn merge_connection_properties(existing: Option<&str>, s: &ConnectionSettings) -> Option<String> {
    let code = s.protocol.rocket_code()?;
    let mut obj = match existing.map(decode_data) {
        None => default_connection_properties(),
        Some(text) if text.trim_start().starts_with('{') => match serde_json::from_str::<serde_json::Value>(&text) {
            Ok(serde_json::Value::Object(m)) => m,
            _ => return None,
        },
        Some(text) if text.trim().is_empty() => serde_json::Map::new(),
        Some(_) => return None,
    };
    let destination = match (s.port, s.protocol.default_port()) {
        (Some(p), Some(d)) if p != d => format!("{}:{p}", s.host),
        (Some(p), None) => format!("{}:{p}", s.host),
        _ => s.host.clone(),
    };
    obj.insert("Destination".into(), destination.into());
    obj.insert("Protocol".into(), code.into());
    let nil = Uuid::nil().to_string();
    obj.insert("PreStartAppId".into(), s.pre_start_app.map(|u| u.to_string()).unwrap_or_else(|| nil.clone()).into());
    obj.insert("PostStartAppId".into(), s.post_start_app.map(|u| u.to_string()).unwrap_or(nil).into());
    if s.protocol == Protocol::Http {
        obj.insert("Url".into(), s.url.clone().unwrap_or_default().into());
    }
    // IP- och MAC-adress och egna fält (`VariableParser`: `%IpAddress%`, `%MacAddress%`, `%Custom1–3%`).
    for (k, v) in [("IpAddress", &s.ip_address), ("MacAddress", &s.mac_address), ("Custom1", &s.custom1), ("Custom2", &s.custom2), ("Custom3", &s.custom3)] {
        obj.insert(k.into(), v.clone().unwrap_or_default().into());
    }
    Some(encode_json(&serde_json::Value::Object(obj)))
}

/// Läser Rockets `PermissionsSettings` (blocket `security::PERMISSIONS_SETTINGS` på det globala
/// inställningsobjektet). JSON (nuvarande format) eller XML (äldre). Saknade fält får Rockets
/// standardvärden (`ActivatePermissions` falskt, `ShowRootItems` sant).
pub fn permission_settings(data: Option<&str>) -> PermissionSettings {
    let mut out = PermissionSettings::default();
    let Some(data) = data else { return out };
    let text = decode_data(data);
    let flag = |name: &str| -> Option<bool> {
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(&text) {
            return v.get(name).and_then(serde_json::Value::as_bool);
        }
        let open = format!("<{name}>");
        let start = text.find(&open)? + open.len();
        let end = text[start..].find('<')? + start;
        text[start..end].trim().parse().ok()
    };
    if let Some(b) = flag("ActivatePermissions") {
        out.activate_permissions = b;
    }
    if let Some(b) = flag("ShowRootItems") {
        out.show_root_items = b;
    }
    if let Some(b) = flag("UseWindowsIdentity") {
        out.use_windows_identity = b;
    }
    if let Some(b) = flag("AllowParsingPublicPwd") {
        out.allow_parsing_public_pwd = b;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_permission_settings_json_xml_and_defaults() {
        let json = encode_json(&serde_json::json!({"ActivatePermissions": true, "ShowRootItems": false, "NestedGroups": true}));
        assert_eq!(permission_settings(Some(&json)), PermissionSettings { activate_permissions: true, show_root_items: false, ..Default::default() });
        let xml = STANDARD.encode("<PermissionsSettings><ActivatePermissions>true</ActivatePermissions></PermissionsSettings>");
        assert_eq!(permission_settings(Some(&xml)), PermissionSettings { activate_permissions: true, show_root_items: true, ..Default::default() });
        assert_eq!(permission_settings(None), PermissionSettings::default());
        let win = encode_json(&serde_json::json!({"ActivatePermissions": true, "UseWindowsIdentity": true}));
        assert!(permission_settings(Some(&win)).use_windows_identity);
    }

    #[test]
    fn decodes_base64_json_and_xml_and_leaves_plain_text() {
        let json = STANDARD.encode(r#"{"Destination":"srv","Protocol":3}"#);
        assert_eq!(decode_data(&json), r#"{"Destination":"srv","Protocol":3}"#);
        let xml = STANDARD.encode("<ConnectionProperties/>");
        assert_eq!(decode_data(&xml), "<ConnectionProperties/>");
        assert_eq!(decode_data(r#"{"host":"x"}"#), r#"{"host":"x"}"#);
        assert_eq!(decode_data("not base64!"), "not base64!");
    }

    #[test]
    fn merge_keeps_unknown_rocket_fields() {
        let existing = encode_json(&serde_json::json!({"Destination":"old","Protocol":0,"MacAddress":"AA-BB","IpAddressDescription":"lab","Tags":["prod"]}));
        let s = ConnectionSettings { protocol: Protocol::Ssh, host: "new".into(), port: Some(2222), mac_address: Some("CC-DD".into()), custom1: Some("c1".into()), ..Default::default() };
        let out = merge_connection_properties(Some(&existing), &s).unwrap();
        let v: serde_json::Value = serde_json::from_str(&decode_data(&out)).unwrap();
        assert_eq!(v["Destination"], "new:2222");
        assert_eq!(v["Protocol"], 3);
        assert_eq!((v["MacAddress"].as_str(), v["IpAddress"].as_str(), v["Custom1"].as_str()), (Some("CC-DD"), Some(""), Some("c1")), "Remotish fält");
        assert_eq!(v["IpAddressDescription"], "lab", "okända fält bevaras");
        assert_eq!(v["Tags"][0], "prod");
    }

    #[test]
    fn merge_refuses_xml_and_non_rocket_protocols() {
        let xml = STANDARD.encode("<ConnectionProperties><Destination>x</Destination></ConnectionProperties>");
        let s = ConnectionSettings { protocol: Protocol::Rdp, host: "h".into(), ..Default::default() };
        assert!(merge_connection_properties(Some(&xml), &s).is_none());
        let serial = ConnectionSettings { protocol: Protocol::Serial, ..Default::default() };
        assert!(merge_connection_properties(None, &serial).is_none());
        let rdp_default_port = ConnectionSettings { protocol: Protocol::Rdp, host: "h".into(), port: Some(3389), ..Default::default() };
        let v: serde_json::Value = serde_json::from_str(&decode_data(&merge_connection_properties(None, &rdp_default_port).unwrap())).unwrap();
        assert_eq!(v["Destination"], "h");
        assert_eq!(v["Protocol"], 0);
    }
}
