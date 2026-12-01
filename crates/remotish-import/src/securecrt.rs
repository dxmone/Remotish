//! SecureCRT-sessioner.
//!
//! ```text
//! S:"Hostname"=srv01          sträng
//! D:"[SSH2] Port"=00000016    32-bitars hex
//! B:"Normal Font v2"=00000060 binär, följt av rader med hexbytes (inledande mellanslag)
//! Z:"Description"=00000002    strängvektor, följt av N rader (inledande mellanslag)
//! ```

use crate::{ImportError, ImportedConnection, Result, is_secret_key};
use remotish_core::{ConnectionSummary, Protocol};
use std::collections::BTreeMap;
use std::path::Path;

#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Str(String),
    Dword(u32),
    Binary(Vec<u8>),
    Lines(Vec<String>),
}

impl Value {
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Value::Str(s) => Some(s),
            _ => None,
        }
    }
    pub fn as_u32(&self) -> Option<u32> {
        match self {
            Value::Dword(d) => Some(*d),
            _ => None,
        }
    }
    pub fn as_lines(&self) -> Option<&[String]> {
        match self {
            Value::Lines(l) => Some(l),
            _ => None,
        }
    }
}

/// Tolkar en SecureCRT `.ini`-fil till nyckel → värde.
pub fn parse_ini(text: &str, path: &str) -> Result<BTreeMap<String, Value>> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut lines = text.lines().map(|l| l.trim_end_matches('\r')).peekable();
    let mut out = BTreeMap::new();
    let err = |message: String| ImportError::Format { path: path.to_string(), message };

    while let Some(line) = lines.next() {
        if line.trim().is_empty() {
            continue;
        }
        let Some((kind, rest)) = line.split_once(':') else {
            return Err(err(format!("rad saknar typprefix: {line:?}")));
        };
        let rest = rest.strip_prefix('"').ok_or_else(|| err(format!("nyckel saknar citattecken: {line:?}")))?;
        let (key, value) = rest
            .split_once("\"=")
            .ok_or_else(|| err(format!("rad saknar \"=: {line:?}")))?;
        let parse_hex = |v: &str| {
            u32::from_str_radix(v.trim(), 16).map_err(|_| err(format!("ogiltigt hexvärde för {key}: {v:?}")))
        };

        let value = match kind {
            "S" => Value::Str(value.to_string()),
            "D" => Value::Dword(parse_hex(value)?),
            "Z" => {
                let count = parse_hex(value)? as usize;
                let mut v = Vec::with_capacity(count);
                for _ in 0..count {
                    let l = lines.next().ok_or_else(|| err(format!("{key}: för få rader")))?;
                    v.push(l.strip_prefix(' ').unwrap_or(l).to_string());
                }
                Value::Lines(v)
            }
            "B" => {
                let count = parse_hex(value)? as usize;
                let mut bytes = Vec::with_capacity(count);
                while bytes.len() < count {
                    let l = lines.next().ok_or_else(|| err(format!("{key}: för få byte")))?;
                    for b in l.split_whitespace() {
                        bytes.push(u8::from_str_radix(b, 16).map_err(|_| err(format!("{key}: ogiltig byte {b:?}")))?);
                    }
                }
                Value::Binary(bytes)
            }
            other => return Err(err(format!("okänt typprefix {other:?}"))),
        };
        out.insert(key.to_string(), value);
    }
    Ok(out)
}

/// Översätter SecureCRT:s `Protocol Name` till Remotish-protokoll.
pub fn map_protocol(name: &str) -> Option<Protocol> {
    Some(match name.trim().to_ascii_lowercase().as_str() {
        "ssh2" => Protocol::Ssh,
        "ssh1" => Protocol::Ssh1,
        "telnet" => Protocol::Telnet,
        "telnet/ssl" | "telnet/tls" => Protocol::TelnetTls,
        "rlogin" => Protocol::Rlogin,
        "serial" => Protocol::Serial,
        "raw" => Protocol::Raw,
        "rdp" => Protocol::Rdp,
        "local shell" => Protocol::LocalShell,
        _ => return None,
    })
}

/// Inställningar som tas med som läsbar text vid import.
const KEPT_SETTINGS: &[&str] = &[
    "Emulation",
    "Firewall Name",
    "Identity Filename V2",
    "SSH2 Authentications V2",
    "Color Scheme",
    "Keyword Set",
    "Log Filename V2",
    "Com Port",
    "Baud Rate",
    "Shell Path",
    "Shell Arguments",
    "Credential Title",
];

/// Gör om en tolkad session till en importerad anslutning.
pub fn to_connection(folder: Vec<String>, name: String, ini: &BTreeMap<String, Value>) -> ImportedConnection {
    let get_str = |k: &str| ini.get(k).and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_string);
    let protocol = get_str("Protocol Name").and_then(|p| map_protocol(&p));

    let port_key = match protocol {
        Some(Protocol::Ssh | Protocol::Ssh1) => "[SSH2] Port",
        _ => "Port",
    };
    let port = ini
        .get(port_key)
        .or_else(|| ini.get("Port"))
        .and_then(Value::as_u32)
        .filter(|p| *p > 0 && *p <= u16::MAX as u32)
        .map(|p| p as u16);

    let mut settings = BTreeMap::new();
    for key in KEPT_SETTINGS {
        if is_secret_key(key) {
            continue;
        }
        match ini.get(*key) {
            Some(Value::Str(s)) if !s.is_empty() => {
                settings.insert(key.to_string(), s.clone());
            }
            Some(Value::Dword(d)) => {
                settings.insert(key.to_string(), d.to_string());
            }
            _ => {}
        }
    }
    for key in ["Port Forward Table V3", "Reverse Forward Table V3"] {
        if let Some(lines) = ini.get(key).and_then(Value::as_lines).filter(|l| !l.is_empty()) {
            settings.insert(key.to_string(), lines.join("\n"));
        }
    }

    let description = ini
        .get("Description")
        .and_then(Value::as_lines)
        .filter(|l| !l.is_empty())
        .map(|l| l.join("\n"));

    ImportedConnection {
        folder,
        name,
        summary: ConnectionSummary {
            protocol,
            host: get_str("Hostname"),
            port,
            username: get_str("Username"),
            domain: None,
            url: None,
            ..Default::default()
        },
        settings,
        description,
    }
}

/// Läser alla sessioner under `sessions_dir` (t.ex. `%APPDATA%\VanDyke\Config\Sessions`).
/// Mallarna `Default` och `Default_*` i roten hoppas över.
pub fn import_dir(sessions_dir: &Path) -> Result<Vec<ImportedConnection>> {
    let mut out = Vec::new();
    walk(sessions_dir, &mut Vec::new(), &mut out)?;
    out.sort_by(|a, b| a.folder.cmp(&b.folder).then_with(|| a.name.cmp(&b.name)));
    Ok(out)
}

fn walk(dir: &Path, folder: &mut Vec<String>, out: &mut Vec<ImportedConnection>) -> Result<()> {
    let io = |e: std::io::Error| ImportError::Io { path: dir.display().to_string(), source: e };
    let mut entries: Vec<_> = std::fs::read_dir(dir).map_err(io)?.collect::<std::io::Result<_>>().map_err(io)?;
    entries.sort_by_key(|e| e.file_name());

    for entry in entries {
        let path = entry.path();
        let file_type = entry.file_type().map_err(io)?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if file_type.is_dir() {
            folder.push(name);
            walk(&path, folder, out)?;
            folder.pop();
            continue;
        }
        let Some(stem) = name.strip_suffix(".ini").or_else(|| name.strip_suffix(".INI")) else {
            continue;
        };
        if stem == "__FolderData__" {
            continue;
        }
        if folder.is_empty() && (stem == "Default" || stem.starts_with("Default_")) {
            continue;
        }
        let text = std::fs::read_to_string(&path)
            .map_err(|e| ImportError::Io { path: path.display().to_string(), source: e })?;
        let ini = parse_ini(&text, &path.display().to_string())?;
        if ini.get("Is Session").and_then(Value::as_u32) == Some(0) {
            continue;
        }
        out.push(to_connection(folder.clone(), stem.to_string(), &ini));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "\u{feff}S:\"Protocol Name\"=SSH2\n\
S:\"Hostname\"=router01.example.local\n\
S:\"Username\"=admin\n\
S:\"Password V2\"=02:abcdef\n\
D:\"[SSH2] Port\"=00000016\n\
S:\"Emulation\"=Xterm\n\
Z:\"Description\"=00000002\n Kärnrouter\n Rack 4\n\
B:\"ANSI Color RGB\"=00000008\n 00 01 02 03 04 05 06 07\n\
Z:\"Port Forward Table V3\"=00000000\n\
D:\"Is Session\"=00000001\n";

    #[test]
    fn parses_all_value_kinds() {
        let ini = parse_ini(SAMPLE, "test").unwrap();
        assert_eq!(ini["Hostname"], Value::Str("router01.example.local".into()));
        assert_eq!(ini["[SSH2] Port"], Value::Dword(22));
        assert_eq!(ini["Description"], Value::Lines(vec!["Kärnrouter".into(), "Rack 4".into()]));
        assert_eq!(ini["ANSI Color RGB"], Value::Binary((0..8).collect()));
        assert_eq!(ini["Port Forward Table V3"], Value::Lines(vec![]));
    }

    #[test]
    fn crlf_folder_data() {
        let text = "\u{feff}Z:\"Session List V2\"=00000002\r\n a\r\n b\r\nD:\"Is Expanded\"=00000000\r\n";
        let ini = parse_ini(text, "t").unwrap();
        assert_eq!(ini["Session List V2"], Value::Lines(vec!["a".into(), "b".into()]));
    }

    #[test]
    fn connection_has_no_password() {
        let ini = parse_ini(SAMPLE, "test").unwrap();
        let c = to_connection(vec!["Nät".into()], "router01".into(), &ini);
        assert_eq!(c.summary.protocol, Some(Protocol::Ssh));
        assert_eq!(c.summary.port, Some(22));
        assert_eq!(c.summary.username.as_deref(), Some("admin"));
        assert_eq!(c.description.as_deref(), Some("Kärnrouter\nRack 4"));
        assert!(c.settings.keys().all(|k| !is_secret_key(k)));
        assert_eq!(c.settings.get("Emulation").map(String::as_str), Some("Xterm"));
    }

    #[test]
    fn walks_folders_and_skips_templates() {
        let dir = std::env::temp_dir().join(format!("remotish-scrt-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(dir.join("Kunder")).unwrap();
        std::fs::write(dir.join("Default.ini"), SAMPLE).unwrap();
        std::fs::write(dir.join("Default_RDP.ini"), SAMPLE).unwrap();
        std::fs::write(dir.join("__FolderData__.ini"), "Z:\"Session List V2\"=00000000\n").unwrap();
        std::fs::write(dir.join("Kunder").join("router01.ini"), SAMPLE).unwrap();
        let conns = import_dir(&dir).unwrap();
        std::fs::remove_dir_all(&dir).ok();
        assert_eq!(conns.len(), 1);
        assert_eq!(conns[0].folder, vec!["Kunder".to_string()]);
        assert_eq!(conns[0].name, "router01");
    }
}
