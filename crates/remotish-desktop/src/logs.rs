//! Loggarna (Logs-tabellen) i en Rocket-databas: anslutningshistorik, ändrings-, fel- och
//! säkerhetslogg samt loggbok. Varje logg kräver sin globala
//! läsbehörighet (`RDConsole.Desktop.SetGlobalSecurity`: `ConnectionHistoryRead`, `ChangeLogRead`,
//! `ErrorLogRead`, `SecurityLogRead`, `LogbookRead`). Lokala miljöer och filmiljöer har ingen loggvy.

use crate::commands::Shared;
use crate::controller::Backend;
use remotish_core::security::{self, Rights};
use remotish_store_rocket_sql::LogEntry;
use serde::Serialize;
use tauri::State;

type R<T> = Result<T, String>;

/// Hur många poster som visas (nyast först).
const LIMIT: usize = 2000;

#[derive(Debug, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct LogKind {
    /// Rockets `LogTypes`.
    pub log_type: i32,
    pub label: &'static str,
    /// Den globala behörighet som krävs.
    pub ident: &'static str,
    pub allowed: bool,
}

/// Loggarna och om användaren får läsa dem.
pub fn log_kinds(global: &Rights) -> Vec<LogKind> {
    security::LOG_TYPES.iter().map(|&(log_type, label, ident)| LogKind { log_type, label, ident, allowed: global.allows(ident) }).collect()
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LogsInfo {
    /// Miljön har Rocket-loggar (Rocket-databas).
    pub available: bool,
    pub kinds: Vec<LogKind>,
}

#[tauri::command]
pub fn logs_info(state: State<Shared>) -> LogsInfo {
    let c = state.lock();
    LogsInfo { available: matches!(c.backend, Backend::RocketSql { .. }), kinds: log_kinds(&c.guard().global()) }
}

/// Poster i en logg, nyast först (Rockets procedur `LogsGet`).
#[tauri::command]
pub async fn logs_get(state: State<'_, Shared>, log_type: i32) -> R<Vec<LogEntry>> {
    let job = {
        let c = state.lock();
        let kind = log_kinds(&c.guard().global()).into_iter().find(|k| k.log_type == log_type).ok_or_else(|| format!("Okänd loggtyp {log_type}"))?;
        if !kind.allowed {
            return Err(format!("Behörighet saknas: du får inte läsa {} (kräver behörigheten {}).", kind.label.to_lowercase(), kind.ident));
        }
        let Backend::RocketSql { store, .. } = &c.backend else {
            return Err("Loggarna finns bara i Rocket-databaser.".into());
        };
        let store = store.clone();
        c.runtime.spawn(async move { store.lock().await.logs(log_type, LIMIT).await.map_err(|e| e.to_string()) })
    };
    job.await.map_err(|e| e.to_string())?
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;
    use uuid::Uuid;

    /// Varje logg kräver sin egen globala läsbehörighet.
    #[test]
    fn each_log_needs_its_read_ident() {
        let all = log_kinds(&Rights::Unrestricted);
        assert_eq!(all.iter().map(|k| k.log_type).collect::<Vec<_>>(), vec![0, 1, 2, 3, 4]);
        assert!(all.iter().all(|k| k.allowed));
        let history_only = Rights::Granted { idents: BTreeSet::from([security::CONNECTION_HISTORY_READ.to_string()]), from: Uuid::nil() };
        let k = log_kinds(&history_only);
        assert_eq!(k.iter().filter(|k| k.allowed).map(|k| k.log_type).collect::<Vec<_>>(), vec![2]);
        assert_eq!(k[1].ident, "ChangeLogRead");
        assert_eq!(k[4].ident, "LogbookRead");
    }
}
