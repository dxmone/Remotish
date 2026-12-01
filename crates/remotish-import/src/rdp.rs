//! Microsofts `.rdp`-filer: en inställning per rad i formatet `namn:typ:värde`
//! där typ är `s` (sträng), `i` (heltal) eller `b` (binär).

use crate::{ImportError, ImportedConnection, Result, is_secret_key};
use remotish_core::{ConnectionSummary, Protocol};
use std::collections::BTreeMap;
use std::path::Path;

pub fn parse_rdp(text: &str) -> BTreeMap<String, String> {
    text.trim_start_matches('\u{feff}')
        .lines()
        .filter_map(|line| {
            let mut parts = line.trim_end_matches('\r').splitn(3, ':');
            let key = parts.next()?.trim().to_ascii_lowercase();
            let _kind = parts.next()?;
            let value = parts.next()?.to_string();
            (!key.is_empty()).then_some((key, value))
        })
        .collect()
}

/// Delar `värd[:port]`, även IPv6 inom hakparenteser.
fn split_host_port(addr: &str) -> (String, Option<u16>) {
    if let Some(rest) = addr.strip_prefix('[')
        && let Some((host, tail)) = rest.split_once(']') {
            let port = tail.strip_prefix(':').and_then(|p| p.parse().ok());
            return (host.to_string(), port);
        }
    match addr.rsplit_once(':') {
        Some((h, p)) if !h.contains(':') => match p.parse() {
            Ok(port) => (h.to_string(), Some(port)),
            Err(_) => (addr.to_string(), None),
        },
        _ => (addr.to_string(), None),
    }
}

pub fn to_connection(name: String, settings: &BTreeMap<String, String>) -> ImportedConnection {
    let (host, mut port) = settings
        .get("full address")
        .map(|a| split_host_port(a))
        .map(|(h, p)| (Some(h), p))
        .unwrap_or((None, None));
    if port.is_none() {
        port = settings.get("server port").and_then(|p| p.parse().ok());
    }

    let (domain, username) = match settings.get("username") {
        Some(u) => match u.split_once('\\') {
            Some((d, user)) => (Some(d.to_string()), Some(user.to_string())),
            None => (settings.get("domain").cloned(), Some(u.clone())),
        },
        None => (settings.get("domain").cloned(), None),
    };

    let kept = settings
        .iter()
        .filter(|(k, v)| !is_secret_key(k) && !v.is_empty())
        .filter(|(k, _)| !matches!(k.as_str(), "full address" | "username" | "domain" | "server port"))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();

    ImportedConnection {
        folder: Vec::new(),
        name,
        summary: ConnectionSummary {
            protocol: Some(Protocol::Rdp),
            host,
            port,
            username,
            domain,
            url: None,
            ..Default::default()
        },
        settings: kept,
        description: None,
    }
}

pub fn import_file(path: &Path) -> Result<ImportedConnection> {
    let bytes = std::fs::read(path).map_err(|e| ImportError::Io { path: path.display().to_string(), source: e })?;
    // .rdp sparas ofta som UTF-16 LE med BOM.
    let text = if bytes.starts_with(&[0xFF, 0xFE]) {
        let units: Vec<u16> = bytes[2..].as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
        String::from_utf16_lossy(&units)
    } else {
        String::from_utf8_lossy(&bytes).into_owned()
    };
    let name = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    Ok(to_connection(name, &parse_rdp(&text)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_address_user_and_drops_password() {
        let text = "full address:s:srv01.domain.local:3390\r\nusername:s:DOMAIN\\thomas\r\npassword 51:b:01000000D08C\r\nscreen mode id:i:2\r\n";
        let c = to_connection("srv01".into(), &parse_rdp(text));
        assert_eq!(c.summary.host.as_deref(), Some("srv01.domain.local"));
        assert_eq!(c.summary.port, Some(3390));
        assert_eq!(c.summary.domain.as_deref(), Some("DOMAIN"));
        assert_eq!(c.summary.username.as_deref(), Some("thomas"));
        assert!(!c.settings.contains_key("password 51"));
        assert_eq!(c.settings.get("screen mode id").map(String::as_str), Some("2"));
    }

    #[test]
    fn ipv6_address() {
        assert_eq!(split_host_port("[fe80::1]:3389"), ("fe80::1".into(), Some(3389)));
        assert_eq!(split_host_port("fe80::1"), ("fe80::1".into(), None));
    }
}
