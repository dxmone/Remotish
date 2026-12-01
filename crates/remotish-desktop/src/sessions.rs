//! Sessionsvyn för en anslutning (Administration → "Uppdatera sessioner", sessionsnoderna med
//! "Logga ut", "Skicka meddelande" och "Shadow-session").
//!
//! Inloggningen till servern är densamma som för Administration (`admin.rs`): anslutningens
//! inloggningsuppgift med sparat lösenord, `WNetAddConnection2` till `\\server\IPC$`. Sessionerna
//! läses med `WTSEnumerateSessions`; logga ut och meddelande går till den valda sessionen med
//! `WTSLogoffSession`/`WTSSendMessage`. Shadow startar `mstsc.exe /v:<mål> /shadow:<id> /control`.
//! "Visa sessionsinformation" hämtar `WTSINFOW`/`WTSCLIENTW` för sessionen. Webbvyn
//! visar sessionerna som noder under anslutningen i trädet.

use crate::admin::{self, AdminOp, ServerSession};
use crate::commands::Shared;
use crate::tree_actions::AdminOutcome;
use tauri::State;
use uuid::Uuid;

type R<T> = Result<T, String>;

/// Planen för en anslutning (kontrollerna: administrationsbehörighet, inloggning med lösenord).
fn one_plan(state: &Shared, id: Uuid, op: AdminOp, message: Option<(&str, &str)>) -> R<(String, admin::AdminPlan)> {
    let c = state.lock();
    let (conn, _) = c.readable_connection(id, "administrera")?;
    let (mut plans, errors) = c.admin_plans(&[conn], op, message);
    if let Some(e) = errors.into_iter().next() {
        return Err(e);
    }
    plans.pop().ok_or_else(|| "Anslutningen har inget mål.".into())
}

/// Sessionsvyns intervall (`ConnectionSettings.SessionRefreshInterval` i miljöns block
/// `UserSettings_Connections`, ms; 0 = sessionsnoderna uppdateras bara på begäran). Webbvyn uppdaterar
/// sessionerna för de anslutningar som visats med "Uppdatera sessioner" (bevakade anslutningar)
/// med detta intervall; nästa uppdatering väntar tills den förra är klar (timern stoppas under
/// uppdateringen och startas igen efteråt).
#[tauri::command]
pub fn session_refresh_interval(state: State<Shared>) -> u32 {
    let c = state.lock();
    remotish_core::rocket_internal::session_refresh_interval(&c.snapshot, c.user_id())
}

/// Sessionerna på anslutningens server ("Refresh Sessions").
#[tauri::command]
pub async fn server_sessions(state: State<'_, Shared>, id: Uuid) -> R<Vec<ServerSession>> {
    let (name, plan) = one_plan(&state, id, AdminOp::LogOffAll, None)?;
    let list = tauri::async_runtime::spawn_blocking(move || admin::list_sessions(&plan)).await.map_err(|e| e.to_string())?;
    let list = list.map_err(|e| format!("”{name}”: {e}"))?;
    state.lock().set_status(format!("{name}: {} session(er)", list.len()));
    Ok(list)
}

async fn session_op(state: &Shared, id: Uuid, session: u32, op: AdminOp, message: Option<(String, String)>) -> R<AdminOutcome> {
    let (name, mut plan) = one_plan(state, id, op, message.as_ref().map(|(t, m)| (t.as_str(), m.as_str())))?;
    plan.sessions = Some(vec![session]);
    let r = tauri::async_runtime::spawn_blocking(move || admin::execute(&plan)).await.map_err(|e| e.to_string())?;
    Ok(match r {
        Ok(what) => AdminOutcome { done: vec![format!("{name}: {what}")], errors: Vec::new() },
        Err(e) => AdminOutcome { done: Vec::new(), errors: vec![format!("”{name}”: {e}")] },
    })
}

/// "Log Off" för en session (`WTSLogoffSession(…, true)`).
#[tauri::command]
pub async fn server_session_logoff(state: State<'_, Shared>, id: Uuid, session: u32) -> R<AdminOutcome> {
    session_op(&state, id, session, AdminOp::LogOffAll, None).await
}

/// "Send Message" till en session (`WTSSendMessage(titel, text, MB_OK, 0, false)`).
#[tauri::command]
pub async fn server_session_message(state: State<'_, Shared>, id: Uuid, session: u32, title: Option<String>, message: String) -> R<AdminOutcome> {
    session_op(&state, id, session, AdminOp::SendMessageAll, Some((title.unwrap_or_else(|| "Remotish".into()), message))).await
}

/// "Shadow session": `mstsc.exe /v:<mål> /shadow:<id> /control`. Returnerar kommandoraden. I
/// bakgrundsläget (helhetstesterna) startas mstsc inte, eftersom det skulle visa ett fönster.
#[tauri::command]
pub fn server_session_shadow(state: State<Shared>, id: Uuid, session: u32) -> R<String> {
    let c = state.lock();
    let (conn, name) = c.readable_connection(id, "skugga sessionen på")?;
    let s = c.effective_settings(conn).ok_or("Anslutningen saknar inställningar")?;
    if s.host.trim().is_empty() {
        return Err(format!("”{name}” har inget mål."));
    }
    let destination = match s.port.filter(|p| Some(*p) != s.protocol.default_port()) {
        Some(p) => format!("{}:{p}", s.host),
        None => s.host.clone(),
    };
    let (exe, args) = admin::shadow_command(&destination, session);
    let line = format!("{exe} {args}");
    if crate::background_window() {
        return Ok(line);
    }
    let mut cmd = std::process::Command::new(&exe);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.raw_arg(&args);
    }
    #[cfg(not(windows))]
    cmd.args(args.split_whitespace());
    cmd.spawn().map_err(|e| format!("Kunde inte starta {exe}: {e}"))?;
    Ok(line)
}

/// "Visa sessionsinformation": sessionens detaljer som text.
#[tauri::command]
pub async fn server_session_info(state: State<'_, Shared>, id: Uuid, session: u32) -> R<String> {
    let (name, plan) = one_plan(&state, id, AdminOp::LogOffAll, None)?;
    let r = tauri::async_runtime::spawn_blocking(move || admin::session_info(&plan, session)).await.map_err(|e| e.to_string())?;
    r.map(|d| admin::session_info_text(&d)).map_err(|e| format!("”{name}”: {e}"))
}
