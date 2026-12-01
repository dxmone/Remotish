//! Utvinner en läsbar [`ConnectionSummary`] ur Rockets egenskapsblock.
//!
//! Rocket lagrar `ItemProperties.Data` som base64-kodad UTF-8: JSON (aktuellt format) eller XML
//! (äldre format); se [`crate::rocket_blocks`]. Tolkningen avkodar först och letar sedan efter de
//! kända fältnamnen (`Destination`, `IpAddress`, `Protocol`, `Username`, `Domain`, `Url`) och
//! ignorerar allt annat. Lösenordsfält läses aldrig.

use remotish_core::{ConnectionSummary, PropertyBlock, Protocol};

/// Hämtar värdet för `field` som `<field>värde</field>` eller `"field": värde`.
pub fn field<'a>(data: &'a str, field: &str) -> Option<&'a str> {
    let open = format!("<{field}>");
    if let Some(start) = data.find(&open) {
        let rest = &data[start + open.len()..];
        let end = rest.find(&format!("</{field}>"))?;
        let v = rest[..end].trim();
        return (!v.is_empty()).then_some(v);
    }
    let key = format!("\"{field}\"");
    let start = data.find(&key)?;
    let rest = data[start + key.len()..].trim_start().strip_prefix(':')?.trim_start();
    let v = if let Some(s) = rest.strip_prefix('"') {
        &s[..s.find('"')?]
    } else {
        let end = rest.find([',', '}', '\n']).unwrap_or(rest.len());
        rest[..end].trim()
    };
    (!v.is_empty() && v != "null").then_some(v)
}

fn unescape_xml(s: &str) -> String {
    s.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&apos;", "'").replace("&amp;", "&")
}

fn parse_protocol(v: &str) -> Option<Protocol> {
    remotish_core::rocket_native::parse_protocol(v)
}

/// Delar `värd:port` när Destination innehåller port.
fn split_port(host: &str) -> (String, Option<u16>) {
    match host.rsplit_once(':') {
        Some((h, p)) if !h.contains(':') => match p.parse() {
            Ok(port) => (h.to_string(), Some(port)),
            Err(_) => (host.to_string(), None),
        },
        _ => (host.to_string(), None),
    }
}

pub fn summarize<'a>(blocks: impl Iterator<Item = &'a PropertyBlock>) -> ConnectionSummary {
    let mut s = ConnectionSummary::default();
    for block in blocks {
        let decoded = crate::rocket_blocks::decode_data(&block.data);
        let d = decoded.as_ref();
        let get = |f: &str| field(d, f).map(unescape_xml);
        if s.protocol.is_none() {
            s.protocol = get("Protocol").and_then(|p| parse_protocol(&p));
        }
        if s.host.is_none()
            && let Some(dest) = get("Destination").or_else(|| get("IpAddress")) {
                let (h, p) = split_port(&dest);
                s.host = Some(h);
                s.port = s.port.or(p);
            }
        if s.port.is_none() {
            s.port = get("Port").and_then(|p| p.parse().ok()).filter(|p| *p > 0);
        }
        if s.username.is_none() {
            s.username = get("Username");
        }
        if s.domain.is_none() {
            s.domain = get("Domain");
        }
        if s.url.is_none() {
            s.url = get("Url");
        }
        let app = |k: &str| get(k).and_then(|v| uuid::Uuid::parse_str(&v).ok()).filter(|u| !u.is_nil());
        if s.pre_start_app.is_none() {
            s.pre_start_app = app("PreStartAppId");
        }
        if s.post_start_app.is_none() {
            s.post_start_app = app("PostStartAppId");
        }
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    fn block(data: &str) -> PropertyBlock {
        PropertyBlock { item_id: Uuid::nil(), user_id: Uuid::nil(), role_property_id: Uuid::nil(), data: data.into() }
    }

    #[test]
    fn reads_xml_and_json_fields() {
        let xml = block("<ConnectionProperties><Destination>srv01:3390</Destination><Protocol>RDP</Protocol></ConnectionProperties>");
        let json = block(r#"{"Username":"thomas","Domain":"EXAMPLE","Password":"AQAA..."}"#);
        let s = summarize([&xml, &json].into_iter());
        assert_eq!(s.protocol, Some(Protocol::Rdp));
        assert_eq!(s.host.as_deref(), Some("srv01"));
        assert_eq!(s.port, Some(3390));
        assert_eq!(s.username.as_deref(), Some("thomas"));
        assert_eq!(s.domain.as_deref(), Some("EXAMPLE"));
    }

    #[test]
    fn numeric_protocol_and_escaping() {
        let b = block("<Protocol>3</Protocol><Destination>a&amp;b</Destination><Username/>");
        let s = summarize([&b].into_iter());
        assert_eq!(s.protocol, Some(Protocol::Ssh));
        assert_eq!(s.host.as_deref(), Some("a&b"));
        assert_eq!(s.username, None);
    }
}
