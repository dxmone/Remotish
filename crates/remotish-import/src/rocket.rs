//! Rocket Remote Desktops miljölista (`%APPDATA%\Rocket Remote Desktop\20.0\environments.json`).
//!
//! Filen beskriver varje miljö: typ (fil eller databas), skydd och connection string.
//! För databasmiljöer kan connection string vara DPAPI-skyddad; den returneras då som
//! [`ConnectionTarget::Protected`] och användaren får ange servern själv.

use crate::{ImportError, Result};
use remotish_core::EnvironmentType;
use serde::Deserialize;
use std::path::Path;

#[derive(Debug, Clone, PartialEq)]
pub enum ConnectionTarget {
    /// Sökväg till en filmiljö (`settings.json` eller `.rde`).
    File(String),
    /// En läsbar SQL Server connection string.
    Sql(String),
    /// Skyddad eller okänd text som inte kan tolkas.
    Protected,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RocketEnvironment {
    pub name: String,
    pub kind: EnvironmentType,
    pub protection: String,
    pub target: ConnectionTarget,
    pub crypto_version: i32,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RawEnvironment {
    environment_name: String,
    environment_type: serde_json::Value,
    #[serde(default)]
    environment_protection: Option<serde_json::Value>,
    #[serde(default)]
    connection_string: Option<String>,
    #[serde(default)]
    crypto_version: Option<i32>,
}

fn parse_type(v: &serde_json::Value) -> Option<EnvironmentType> {
    match v {
        serde_json::Value::String(s) => match s.as_str() {
            "File" => Some(EnvironmentType::File),
            "Database" => Some(EnvironmentType::Database),
            "Http" => Some(EnvironmentType::Http),
            _ => None,
        },
        serde_json::Value::Number(n) => match n.as_i64()? {
            0 => Some(EnvironmentType::File),
            1 => Some(EnvironmentType::Database),
            2 => Some(EnvironmentType::Http),
            _ => None,
        },
        _ => None,
    }
}

fn looks_like_sql(s: &str) -> bool {
    let l = s.to_ascii_lowercase();
    (l.contains("server=") || l.contains("data source=")) && l.contains(';')
}

pub fn parse_environments(text: &str, path: &str) -> Result<Vec<RocketEnvironment>> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let raw: Vec<RawEnvironment> = serde_json::from_str(text)
        .map_err(|e| ImportError::Format { path: path.to_string(), message: e.to_string() })?;

    Ok(raw
        .into_iter()
        .filter_map(|r| {
            let kind = parse_type(&r.environment_type)?;
            let cs = r.connection_string.unwrap_or_default();
            let target = match kind {
                EnvironmentType::File if !cs.is_empty() => ConnectionTarget::File(cs),
                EnvironmentType::Database if looks_like_sql(&cs) => ConnectionTarget::Sql(cs),
                _ => ConnectionTarget::Protected,
            };
            Some(RocketEnvironment {
                name: r.environment_name,
                kind,
                protection: r
                    .environment_protection
                    .map(|v| v.as_str().map(str::to_string).unwrap_or_else(|| v.to_string()))
                    .unwrap_or_default(),
                target,
                crypto_version: r.crypto_version.unwrap_or(0),
            })
        })
        .collect())
}

pub fn read_environments(path: &Path) -> Result<Vec<RocketEnvironment>> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| ImportError::Io { path: path.display().to_string(), source: e })?;
    parse_environments(&text, &path.display().to_string())
}

/// Standardplatsen för den inloggade användarens miljölista.
pub fn default_environments_path() -> Option<std::path::PathBuf> {
    let appdata = std::env::var_os("APPDATA")?;
    Some(Path::new(&appdata).join("Rocket Remote Desktop").join("20.0").join("environments.json"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_file_and_database_environments() {
        let json = r#"[
          {"EnvironmentName":"Standard","EnvironmentType":"File","EnvironmentProtection":"EnvironmentPassword",
           "ConnectionString":"C:\\data\\settings.json","CryptoVersion":1},
          {"EnvironmentName":"Drift","EnvironmentType":1,
           "ConnectionString":"Server=sql01;Database=Rocket;Integrated Security=true;"},
          {"EnvironmentName":"Skyddad","EnvironmentType":"Database","ConnectionString":"AQAAANCMnd8BFdER..."}
        ]"#;
        let envs = parse_environments(json, "t").unwrap();
        assert_eq!(envs.len(), 3);
        assert_eq!(envs[0].target, ConnectionTarget::File("C:\\data\\settings.json".into()));
        assert_eq!(envs[1].kind, EnvironmentType::Database);
        assert!(matches!(envs[1].target, ConnectionTarget::Sql(_)));
        assert_eq!(envs[2].target, ConnectionTarget::Protected);
    }
}
