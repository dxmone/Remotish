//! Import till Remotish från andra verktyg.
//!
//! - [`securecrt`]: SecureCRT-sessioner (`Config\Sessions\**\*.ini`).
//! - [`rocket`]: Rocket Remote Desktops miljölista (`environments.json`).
//! - [`rdp`]: Microsofts `.rdp`-filer.
//!
//! Inga lösenord importeras eller dekrypteras.

pub mod rdp;
pub mod rocket;
pub mod securecrt;

use remotish_core::{ConnectionSettings, ConnectionSummary, Protocol, Snapshot};
use std::collections::{BTreeMap, HashMap};
use uuid::Uuid;

#[derive(Debug, thiserror::Error)]
pub enum ImportError {
    #[error("kunde inte läsa {path}: {source}")]
    Io {
        path: String,
        #[source]
        source: std::io::Error,
    },
    #[error("felaktigt format i {path}: {message}")]
    Format { path: String, message: String },
}

pub type Result<T> = std::result::Result<T, ImportError>;

/// En importerad anslutning, oberoende av källformat.
#[derive(Debug, Clone, PartialEq)]
pub struct ImportedConnection {
    /// Mappväg från importens rot, t.ex. `["Kunder", "Borås"]`.
    pub folder: Vec<String>,
    pub name: String,
    pub summary: ConnectionSummary,
    /// Övriga icke-hemliga inställningar, med källformatets nyckelnamn.
    pub settings: BTreeMap<String, String>,
    pub description: Option<String>,
}

impl ImportedConnection {
    /// Fullständiga Remotish-inställningar utifrån det importerade.
    pub fn to_settings(&self) -> ConnectionSettings {
        let s = &self.summary;
        let get = |k: &str| self.settings.get(k).filter(|v| !v.is_empty()).cloned();
        let mut out = ConnectionSettings {
            protocol: s.protocol.unwrap_or(Protocol::Ssh),
            host: s.host.clone().unwrap_or_default(),
            port: s.port,
            username: s.username.clone(),
            domain: s.domain.clone(),
            url: s.url.clone(),
            identity_file: get("Identity Filename V2"),
            shell_path: get("Shell Path"),
            shell_args: get("Shell Arguments").map(|a| a.split_whitespace().map(str::to_string).collect()).unwrap_or_default(),
            ..Default::default()
        };
        if let Some(e) = get("Emulation") {
            out.terminal.emulation = match e.to_ascii_lowercase().as_str() {
                "xterm" => "xterm-256color".into(),
                other => other.to_string(),
            };
        }
        if let Some(log) = get("Log Filename V2") {
            out.terminal.log_file = Some(log);
        }
        if let Some(port) = get("Com Port") {
            out.serial.port = port;
        }
        if let Some(baud) = get("Baud Rate").and_then(|b| b.parse().ok()) {
            out.serial.baud_rate = baud;
        }
        // .rdp-inställningar
        if let Some(mode) = get("screen mode id") {
            out.rdp.fullscreen = mode == "2";
        }
        out.rdp.redirect_clipboard = get("redirectclipboard").is_none_or(|v| v == "1");
        out.rdp.redirect_printers = get("redirectprinters").is_some_and(|v| v == "1");
        out.rdp.redirect_drives = get("drivestoredirect").is_some();
        out.rdp.gateway = get("gatewayhostname");
        out.rdp.width = get("desktopwidth").and_then(|v| v.parse().ok());
        out.rdp.height = get("desktopheight").and_then(|v| v.parse().ok());
        out
    }
}

/// Gör om importerade anslutningar till objekt under `parent` i en [`Snapshot`].
/// Mappar skapas efter behov och återanvänds om de redan finns. Ändringarna hamnar i
/// snapshotens ändringslogg och sparas med miljön.
pub fn into_snapshot(conns: &[ImportedConnection], parent: Uuid, snapshot: &mut Snapshot) -> remotish_core::Result<usize> {
    let mut folders: HashMap<Vec<String>, Uuid> = HashMap::new();
    let mut count = 0;
    for conn in conns {
        let mut current = parent;
        for depth in 1..=conn.folder.len() {
            let key = conn.folder[..depth].to_vec();
            current = match folders.get(&key) {
                Some(id) => *id,
                None => {
                    let name = &conn.folder[depth - 1];
                    let existing = snapshot
                        .items
                        .iter()
                        .find(|i| i.parent_id == current && i.node_type.is_folder() && &i.text == name)
                        .map(|i| i.id);
                    let id = match existing {
                        Some(id) => id,
                        None => snapshot.add_folder(current, name)?,
                    };
                    folders.insert(key, id);
                    id
                }
            };
        }
        let id = snapshot.add_connection(current, &conn.name, &conn.to_settings())?;
        if conn.description.is_some() {
            snapshot.set_description(id, conn.description.clone())?;
        }
        count += 1;
    }
    Ok(count)
}

/// Nyckelnamn som aldrig får importeras (lösenord, lösenfraser och liknande).
pub(crate) fn is_secret_key(key: &str) -> bool {
    let k = key.to_ascii_lowercase();
    ["password", "passphrase", "secret", "token", "private key"]
        .iter()
        .any(|s| k.contains(s))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folders_are_shared_between_connections() {
        let conn = |folder: &[&str], name: &str| ImportedConnection {
            folder: folder.iter().map(|s| s.to_string()).collect(),
            name: name.into(),
            summary: ConnectionSummary::default(),
            settings: BTreeMap::new(),
            description: None,
        };
        let mut snap = Snapshot::with_rocket_roots();
        snap.take_changes();
        let root = remotish_core::ids::ROOT_CONNECTIONS;
        let n = into_snapshot(&[conn(&["A", "B"], "x"), conn(&["A", "B"], "y"), conn(&["A"], "z")], root, &mut snap).unwrap();
        assert_eq!(n, 3);
        let folders = snap.items.iter().filter(|i| i.node_type.is_folder() && !i.parent_id.is_nil()).count();
        assert_eq!(folders, 2);
        // En andra import återanvänder mapparna.
        into_snapshot(&[conn(&["A", "B"], "w")], root, &mut snap).unwrap();
        assert_eq!(snap.items.iter().filter(|i| i.node_type.is_folder() && !i.parent_id.is_nil()).count(), 2);
        assert!(!snap.take_changes().is_empty(), "importen ska kunna sparas");
    }

    #[test]
    fn securecrt_settings_carry_over() {
        let mut settings = BTreeMap::new();
        settings.insert("Emulation".to_string(), "Xterm".to_string());
        settings.insert("Identity Filename V2".to_string(), "C:\\keys\\id".to_string());
        let c = ImportedConnection {
            folder: vec![],
            name: "r1".into(),
            summary: ConnectionSummary { protocol: Some(Protocol::Ssh), host: Some("r1".into()), port: Some(2222), ..Default::default() },
            settings,
            description: None,
        };
        let s = c.to_settings();
        assert_eq!((s.host.as_str(), s.port, s.terminal.emulation.as_str()), ("r1", Some(2222), "xterm-256color"));
        assert_eq!(s.identity_file.as_deref(), Some("C:\\keys\\id"));
    }

    #[test]
    fn secret_keys_are_detected() {
        assert!(is_secret_key("Password V2"));
        assert!(is_secret_key("Config Passphrase"));
        assert!(!is_secret_key("Hostname"));
    }
}
