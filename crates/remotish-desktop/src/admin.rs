//! "Administration" i anslutningens meny (starta om, stäng av, logga ut alla, skicka meddelande
//! till alla; för mappar starta om/stäng av alla):
//!
//! 1. Servern är anslutningens mål. Anslutningen ska ha en inloggningsuppgift med sparat lösenord
//!    (annars ett fel om saknad inloggningsuppgift respektive saknat lösenord, även när lösenordet
//!    alltid ska frågas efter).
//! 2. `WNetAddConnection2` till `\\server\IPC$` med uppgiftens användare och lösenord
//!    (`NETRESOURCE.dwType` 1); fel 1219 (redan ansluten med en annan användare) godtas utan att
//!    anslutningen tas bort efteråt.
//! 3. Stäng av/starta om: `InitiateSystemShutdownEx(server, "… shut down", 0, true, starta om,
//!    SHTDN_REASON_FLAG_PLANNED)`. Logga ut alla/skicka meddelande till alla: sessionerna på servern
//!    (`WTSOpenServer`, `WTSEnumerateSessions`), sedan `WTSLogoffSession(…, true)` respektive
//!    `WTSSendMessage(titel, text, MB_OK, 0, false)` (meddelandet ur meddelandedialogen).
//! 4. `WNetCancelConnection2`.
//!
//! Remotish använder Windows-API direkt (ingen `shutdown.exe`/`msg.exe`, inga fönster) och tar
//! sessionerna som har en inloggad användare (`WTSUserName`).

use serde::{Deserialize, Serialize};

/// Åtgärden (`SMConnectionItem.Operation`: 0 stäng av, 1 starta om, 2 logga ut, 3 meddelande).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AdminOp {
    Shutdown,
    Reboot,
    LogOffAll,
    SendMessageAll,
}

impl AdminOp {
    pub fn label(self) -> &'static str {
        match self {
            AdminOp::Shutdown => "Stäng av",
            AdminOp::Reboot => "Starta om",
            AdminOp::LogOffAll => "Logga ut alla",
            AdminOp::SendMessageAll => "Skicka meddelande till alla",
        }
    }
}

/// Meddelandet som visas vid avstängning.
pub const SHUTDOWN_MESSAGE: &str = "Remotish shut down";
/// `SHTDN_REASON_FLAG_PLANNED`.
pub const REASON_PLANNED: u32 = 0x8000_0000;
/// `ERROR_SESSION_CREDENTIAL_CONFLICT`.
pub const ERROR_SESSION_CREDENTIAL_CONFLICT: u32 = 1219;

/// Allt som anropen behöver för en server, byggt innan något skickas.
#[derive(Debug, Clone, PartialEq)]
pub struct AdminPlan {
    pub op: AdminOp,
    /// Servern utan port och utan inledande `\\`.
    pub server: String,
    /// `\\server\IPC$`.
    pub ipc: String,
    /// `domän\användare` (eller användaren som den är).
    pub username: String,
    pub password: String,
    /// `InitiateSystemShutdownEx`: meddelande, tidsgräns, tvinga, starta om, orsak.
    pub shutdown: Option<(String, u32, bool, bool, u32)>,
    /// `WTSSendMessage`: titel och text.
    pub message: Option<(String, String)>,
    /// Bara dessa sessioner (sessionsvyns "Log off"/"Send message", `SessionLogOffOrSendMessage`);
    /// annars alla med en inloggad användare.
    pub sessions: Option<Vec<u32>>,
}

/// Bygger planen. `Err` med ett felmeddelande när inloggning eller meddelande saknas.
pub fn plan(op: AdminOp, name: &str, destination: &str, login: Option<(&str, Option<&str>, Option<&str>)>, message: Option<(&str, &str)>) -> Result<AdminPlan, String> {
    let server = server_name(destination);
    if server.is_empty() {
        return Err(format!("”{name}” har inget mål."));
    }
    let Some((user, domain, password)) = login.filter(|(u, _, _)| !u.trim().is_empty()) else {
        return Err(format!("”{name}”: kommandot kan inte köras – anslutningen har ingen inloggningsuppgift."));
    };
    let Some(password) = password.filter(|p| !p.is_empty()) else {
        return Err(format!("”{name}”: kommandot kan inte köras – inloggningsuppgiften har inget sparat lösenord."));
    };
    let username = match domain.filter(|d| !d.is_empty()) {
        Some(d) if !user.contains('\\') && !user.contains('@') => format!("{d}\\{user}"),
        _ => user.to_string(),
    };
    let message = match op {
        AdminOp::SendMessageAll => {
            let (t, m) = message.filter(|(_, m)| !m.trim().is_empty()).ok_or("Skriv ett meddelande.")?;
            Some((t.to_string(), m.to_string()))
        }
        _ => None,
    };
    let shutdown = matches!(op, AdminOp::Shutdown | AdminOp::Reboot).then(|| (SHUTDOWN_MESSAGE.to_string(), 0, true, op == AdminOp::Reboot, REASON_PLANNED));
    Ok(AdminPlan { op, ipc: format!("\\\\{server}\\IPC$"), server, username, password: password.to_string(), shutdown, message, sessions: None })
}

/// Servernamnet ur målet: utan `\\`, port och sökväg.
pub fn server_name(destination: &str) -> String {
    let d = destination.trim().trim_start_matches('\\');
    let d = d.split(['\\', '/']).next().unwrap_or(d);
    match d.rsplit_once(':') {
        Some((h, p)) if !h.contains(':') && p.chars().all(|c| c.is_ascii_digit()) => h.to_string(),
        _ => d.to_string(),
    }
}

/// Kör planen mot servern. Returnerar en kort text om vad som gjordes.
#[cfg(windows)]
pub fn execute(p: &AdminPlan) -> Result<String, String> {
    use windows_sys::Win32::NetworkManagement::WNet::{NETRESOURCEW, WNetAddConnection2W, WNetCancelConnection2W};
    use windows_sys::Win32::System::RemoteDesktop::{
        WTS_SESSION_INFOW, WTSCloseServer, WTSEnumerateSessionsW, WTSFreeMemory, WTSLogoffSession, WTSOpenServerW, WTSQuerySessionInformationW, WTSSendMessageW, WTSUserName,
    };
    use windows_sys::Win32::System::Shutdown::InitiateSystemShutdownExW;
    let w = |s: &str| s.encode_utf16().chain(std::iter::once(0)).collect::<Vec<u16>>();
    let (mut remote, user, password, server) = (w(&p.ipc), w(&p.username), w(&p.password), w(&p.server));
    // SAFETY: alla strängar är nollterminerade och lever under anropen; minne från WTS frigörs med
    // WTSFreeMemory och serverhandtaget stängs.
    unsafe {
        let mut res: NETRESOURCEW = std::mem::zeroed();
        res.dwType = 1;
        res.lpRemoteName = remote.as_mut_ptr();
        let rc = WNetAddConnection2W(&res, password.as_ptr(), user.as_ptr(), 0);
        if rc != 0 && rc != ERROR_SESSION_CREDENTIAL_CONFLICT {
            return Err(format!("Kunde inte logga in på {} (WNetAddConnection2: {})", p.server, std::io::Error::from_raw_os_error(rc as i32)));
        }
        let cancel = rc == 0;
        let result = (|| -> Result<String, String> {
            if let Some((msg, timeout, force, reboot, reason)) = &p.shutdown {
                let m = w(msg);
                if InitiateSystemShutdownExW(server.as_ptr(), m.as_ptr(), *timeout, *force as i32, *reboot as i32, *reason) == 0 {
                    return Err(std::io::Error::last_os_error().to_string());
                }
                return Ok(if *reboot { "omstart begärd".into() } else { "avstängning begärd".into() });
            }
            let h = WTSOpenServerW(server.as_ptr());
            if h.is_null() {
                return Err(format!("WTSOpenServer: {}", std::io::Error::last_os_error()));
            }
            let mut info: *mut WTS_SESSION_INFOW = std::ptr::null_mut();
            let mut count = 0u32;
            if WTSEnumerateSessionsW(h, 0, 1, &mut info, &mut count) == 0 {
                let e = std::io::Error::last_os_error();
                WTSCloseServer(h);
                return Err(format!("WTSEnumerateSessions: {e}"));
            }
            let mut sessions = std::slice::from_raw_parts(info, count as usize).iter().map(|s| s.SessionId).collect::<Vec<_>>();
            WTSFreeMemory(info.cast());
            if let Some(only) = &p.sessions {
                sessions.retain(|s| only.contains(s));
                if sessions.is_empty() {
                    WTSCloseServer(h);
                    return Err("sessionen finns inte längre på servern".into());
                }
            }
            let mut done = 0;
            let mut errors = Vec::new();
            for sid in sessions {
                let mut buf: windows_sys::core::PWSTR = std::ptr::null_mut();
                let mut len = 0u32;
                let has_user = WTSQuerySessionInformationW(h, sid, WTSUserName, &mut buf, &mut len) != 0 && !buf.is_null() && *buf != 0;
                if !buf.is_null() {
                    WTSFreeMemory(buf.cast());
                }
                if !has_user {
                    continue;
                }
                let ok = match (&p.op, &p.message) {
                    (AdminOp::SendMessageAll, Some((t, m))) => {
                        let (tw, mw) = (w(t), w(m));
                        let mut resp = 0;
                        WTSSendMessageW(h, sid, tw.as_ptr(), ((tw.len() - 1) * 2) as u32, mw.as_ptr(), ((mw.len() - 1) * 2) as u32, 0, 0, &mut resp, 0) != 0
                    }
                    _ => WTSLogoffSession(h, sid, 1) != 0,
                };
                if ok {
                    done += 1;
                } else {
                    errors.push(format!("session {sid}: {}", std::io::Error::last_os_error()));
                }
            }
            WTSCloseServer(h);
            if !errors.is_empty() {
                return Err(errors.join("; "));
            }
            Ok(format!("{done} session(er)"))
        })();
        if cancel {
            WNetCancelConnection2W(remote.as_ptr(), 0, 1);
        }
        result
    }
}

#[cfg(not(windows))]
pub fn execute(_p: &AdminPlan) -> Result<String, String> {
    Err("Administration stöds bara i Windows".into())
}

/// En session på servern som sessionsvyn visar den.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerSession {
    pub id: u32,
    pub user: String,
    /// `WTSClientName`; tomt blir "console" (`SessionWatcher_PhysicalConsole_Text`).
    pub client: String,
    /// `WTSClientProtocolType`: 0 konsol, 1 ICA, 2 RDP (-1 okänt).
    pub protocol: i16,
    /// `WTSActive` (annars frånkopplad).
    pub active: bool,
    /// Texten i trädet ("{användare} på {klient}[ via {protokoll}] ({tillstånd})").
    pub text: String,
}

/// Urval och text: sessioner som är aktiva (`WTSActive`, 0) eller frånkopplade
/// (`WTSDisconnected`, 4) och har en användare.
pub fn server_session(id: u32, state: i32, user: &str, client: &str, protocol: i16) -> Option<ServerSession> {
    if (state != 0 && state != 4) || user.is_empty() {
        return None;
    }
    let client = if client.is_empty() { "console".to_string() } else { client.to_string() };
    let via = match protocol {
        1 => " via ICA",
        2 => " via RDP",
        _ => "",
    };
    let active = state == 0;
    let text = format!("{user} på {client}{via} ({})", if active { "Aktiv" } else { "Frånkopplad" });
    Some(ServerSession { id, user: user.to_string(), client, protocol, active, text })
}

/// Sessionerna på servern (`ServerConnectionPool.Connect` + `WTSEnumerateSessions` och
/// `WTSQuerySessionInformation` för `WTSClientName`, `WTSUserName` och `WTSClientProtocolType`).
#[cfg(windows)]
pub fn list_sessions(p: &AdminPlan) -> Result<Vec<ServerSession>, String> {
    use windows_sys::Win32::NetworkManagement::WNet::{NETRESOURCEW, WNetAddConnection2W, WNetCancelConnection2W};
    use windows_sys::Win32::System::RemoteDesktop::{
        WTS_SESSION_INFOW, WTSClientName, WTSClientProtocolType, WTSCloseServer, WTSEnumerateSessionsW, WTSFreeMemory, WTSOpenServerW, WTSQuerySessionInformationW, WTSUserName,
    };
    let w = |s: &str| s.encode_utf16().chain(std::iter::once(0)).collect::<Vec<u16>>();
    let (mut remote, user, password, server) = (w(&p.ipc), w(&p.username), w(&p.password), w(&p.server));
    // SAFETY: som i `execute`: nollterminerade strängar, minne från WTS frigörs, handtaget stängs.
    unsafe {
        let mut res: NETRESOURCEW = std::mem::zeroed();
        res.dwType = 1;
        res.lpRemoteName = remote.as_mut_ptr();
        let rc = WNetAddConnection2W(&res, password.as_ptr(), user.as_ptr(), 0);
        if rc != 0 && rc != ERROR_SESSION_CREDENTIAL_CONFLICT {
            return Err(format!("Kunde inte logga in på {} (WNetAddConnection2: {})", p.server, std::io::Error::from_raw_os_error(rc as i32)));
        }
        let cancel = rc == 0;
        let result = (|| -> Result<Vec<ServerSession>, String> {
            let h = WTSOpenServerW(server.as_ptr());
            if h.is_null() {
                return Err(format!("WTSOpenServer: {}", std::io::Error::last_os_error()));
            }
            let mut info: *mut WTS_SESSION_INFOW = std::ptr::null_mut();
            let mut count = 0u32;
            if WTSEnumerateSessionsW(h, 0, 1, &mut info, &mut count) == 0 {
                let e = std::io::Error::last_os_error();
                WTSCloseServer(h);
                return Err(format!("WTSEnumerateSessions: {e}"));
            }
            let list = std::slice::from_raw_parts(info, count as usize).iter().map(|s| (s.SessionId, s.State)).collect::<Vec<_>>();
            WTSFreeMemory(info.cast());
            let query_string = |sid: u32, class| -> String {
                let mut buf: windows_sys::core::PWSTR = std::ptr::null_mut();
                let mut len = 0u32;
                let mut out = String::new();
                if WTSQuerySessionInformationW(h, sid, class, &mut buf, &mut len) != 0 && !buf.is_null() {
                    let n = (0..).take_while(|&i| *buf.add(i) != 0).count();
                    out = String::from_utf16_lossy(std::slice::from_raw_parts(buf, n));
                }
                if !buf.is_null() {
                    WTSFreeMemory(buf.cast());
                }
                out
            };
            let mut out = Vec::new();
            for (sid, state) in list {
                let client = query_string(sid, WTSClientName);
                let user = query_string(sid, WTSUserName);
                let mut buf: windows_sys::core::PWSTR = std::ptr::null_mut();
                let mut len = 0u32;
                let mut protocol = -1i16;
                if WTSQuerySessionInformationW(h, sid, WTSClientProtocolType, &mut buf, &mut len) != 0 && !buf.is_null() && len >= 2 {
                    protocol = *(buf as *const i16);
                }
                if !buf.is_null() {
                    WTSFreeMemory(buf.cast());
                }
                if let Some(s) = server_session(sid, state, &user, &client, protocol) {
                    out.push(s);
                }
            }
            WTSCloseServer(h);
            Ok(out)
        })();
        if cancel {
            WNetCancelConnection2W(remote.as_ptr(), 0, 1);
        }
        result
    }
}

#[cfg(not(windows))]
pub fn list_sessions(_p: &AdminPlan) -> Result<Vec<ServerSession>, String> {
    Err("Sessionsvyn stöds bara i Windows".into())
}

/// Detaljerna för "Show Session Info" (`SessionInfoDialog.GetDetailedSessionInfo`: `WTSINFOW` och
/// `WTSCLIENTW` ur `WTSQuerySessionInformation` med `WTSSessionInfo`/`WTSClientInfo`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionDetails {
    /// `WTS_CONNECTSTATE_CLASS` (0 aktiv, 4 frånkopplad).
    pub state: i32,
    pub session_id: u32,
    pub incoming_bytes: u32,
    pub outgoing_bytes: u32,
    pub incoming_frames: u32,
    pub outgoing_frames: u32,
    pub incoming_compressed_bytes: u32,
    pub outgoing_compressed_bytes: u32,
    pub win_station: String,
    pub domain: String,
    pub user: String,
    /// FILETIME (100 ns sedan 1601, UTC).
    pub connect_time: i64,
    pub disconnect_time: i64,
    pub last_input_time: i64,
    pub logon_time: i64,
    pub client_name: String,
    pub client_domain: String,
    pub client_user: String,
    /// De fyra första byten i `ClientAddress` som IPv4 (byte för byte).
    pub client_address: String,
    pub h_res: u16,
    pub v_res: u16,
    /// `WTSCLIENT.ColorDepth` (flaggor: 1 = 4 bit, 2 = 8, 4 = 16, 8 = 24, 16/32 = 32).
    pub color_depth: u16,
    pub client_directory: String,
    pub client_build: u32,
    /// `SessionItem.ClientProtocolType` (`WTSClientProtocolType`).
    pub protocol: i16,
}

/// FILETIME som lokal tid ("ÅÅÅÅ-MM-DD TT:MM", kort datum och tid).
fn filetime_text(ft: i64) -> String {
    if ft <= 0 {
        return String::new();
    }
    let secs = (ft - 116_444_736_000_000_000) / 10_000_000;
    chrono::DateTime::from_timestamp(secs, 0).map(|t| t.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M").to_string()).unwrap_or_default()
}

/// Texten i "Visa sessionsinformation" (rader och villkor efter sessionens tillstånd).
pub fn session_info_text(d: &SessionDetails) -> String {
    let active = d.state == 0;
    let mut t = String::from("--- Sessionsinformation ---");
    let mut line = |label: &str, value: &str| {
        t.push('\n');
        t.push_str(label);
        t.push_str(value);
    };
    line("Tillstånd: ", if active { "Aktiv" } else if d.state == 4 { "Frånkopplad" } else { "" });
    line("Sessions-id: ", &d.session_id.to_string());
    // `ClientProtocolType` 0/1/2 blir texterna nedan (annars "Unknown").
    let proto = match d.protocol {
        0 => "Transport Layer Security (TLS)",
        1 => "Standard RDP",
        2 => "UDP",
        _ => "Okänd",
    };
    line("Protokolltyp: ", proto);
    line("Domän: ", &d.domain);
    line("Användarnamn: ", &d.user);
    if active {
        line("WinStation-namn: ", &d.win_station);
    }
    line("Anslutningstid: ", &filetime_text(d.connect_time));
    if d.state == 4 {
        line("Frånkopplingstid: ", &filetime_text(d.disconnect_time));
    }
    if active {
        line("Senaste inmatning: ", &filetime_text(d.last_input_time));
    }
    line("Inloggningstid: ", &filetime_text(d.logon_time));
    if active {
        line("Inkommande byte: ", &d.incoming_bytes.to_string());
        line("Inkommande ramar: ", &d.incoming_frames.to_string());
        line("Inkommande komprimerade byte: ", &d.incoming_compressed_bytes.to_string());
        line("Utgående byte: ", &d.outgoing_bytes.to_string());
        line("Utgående ramar: ", &d.outgoing_frames.to_string());
        line("Utgående komprimerade byte: ", &d.outgoing_compressed_bytes.to_string());
    }
    let depth = match d.color_depth {
        1 => "4",
        2 => "8",
        4 => "16",
        8 => "24",
        16 | 32 => "32",
        _ => "",
    };
    t.push_str("\n\n--- Klientinformation ---");
    let mut line = |label: &str, value: &str| {
        t.push('\n');
        t.push_str(label);
        t.push_str(value);
    };
    line("Klientnamn: ", &d.client_name);
    line("Domän: ", &d.client_domain);
    line("Användarnamn: ", &d.client_user);
    line("Klientadress: ", &d.client_address);
    line("Klientupplösning: ", &format!("{} x {}", d.h_res, d.v_res));
    line("Klientens färgdjup: ", &if depth.is_empty() { "Ingen".to_string() } else { format!("{depth} bit") });
    line("Klientkatalog: ", &d.client_directory);
    line("Klientens versionsnummer: ", &d.client_build.to_string());
    t
}

/// Loggar in på servern som Administration (`ServerConnectionPool.Connect`), öppnar WTS och kör `f`.
#[cfg(windows)]
fn with_wts<T>(p: &AdminPlan, f: impl FnOnce(windows_sys::Win32::Foundation::HANDLE) -> Result<T, String>) -> Result<T, String> {
    use windows_sys::Win32::NetworkManagement::WNet::{NETRESOURCEW, WNetAddConnection2W, WNetCancelConnection2W};
    use windows_sys::Win32::System::RemoteDesktop::{WTSCloseServer, WTSOpenServerW};
    let w = |s: &str| s.encode_utf16().chain(std::iter::once(0)).collect::<Vec<u16>>();
    let (mut remote, user, password, server) = (w(&p.ipc), w(&p.username), w(&p.password), w(&p.server));
    // SAFETY: nollterminerade strängar som lever under anropen; handtaget stängs och IPC$ kopplas ner.
    unsafe {
        let mut res: NETRESOURCEW = std::mem::zeroed();
        res.dwType = 1;
        res.lpRemoteName = remote.as_mut_ptr();
        let rc = WNetAddConnection2W(&res, password.as_ptr(), user.as_ptr(), 0);
        if rc != 0 && rc != ERROR_SESSION_CREDENTIAL_CONFLICT {
            return Err(format!("Kunde inte logga in på {} (WNetAddConnection2: {})", p.server, std::io::Error::from_raw_os_error(rc as i32)));
        }
        let h = WTSOpenServerW(server.as_ptr());
        let result = if h.is_null() { Err(format!("WTSOpenServer: {}", std::io::Error::last_os_error())) } else { f(h) };
        if !h.is_null() {
            WTSCloseServer(h);
        }
        if rc == 0 {
            WNetCancelConnection2W(remote.as_ptr(), 0, 1);
        }
        result
    }
}

/// "Show Session Info" för en session (`WTSSessionInfo`, `WTSClientInfo`, `WTSClientProtocolType`).
#[cfg(windows)]
pub fn session_info(p: &AdminPlan, sid: u32) -> Result<SessionDetails, String> {
    use windows_sys::Win32::System::RemoteDesktop::{WTSCLIENTW, WTSClientInfo, WTSClientProtocolType, WTSFreeMemory, WTSINFOW, WTSQuerySessionInformationW, WTSSessionInfo};
    let text = |b: &[u16]| String::from_utf16_lossy(&b[..b.iter().position(|c| *c == 0).unwrap_or(b.len())]);
    with_wts(p, |h| {
        // SAFETY: WTS returnerar strukturer av rätt storlek; minnet frigörs med WTSFreeMemory.
        unsafe {
            let mut d = SessionDetails::default();
            let mut buf: windows_sys::core::PWSTR = std::ptr::null_mut();
            let mut len = 0u32;
            if WTSQuerySessionInformationW(h, sid, WTSSessionInfo, &mut buf, &mut len) == 0 || buf.is_null() || (len as usize) < std::mem::size_of::<WTSINFOW>() {
                return Err(format!("Sessionsinformationen kunde inte hämtas (WTSSessionInfo: {}).", std::io::Error::last_os_error()));
            }
            let i = &*(buf as *const WTSINFOW);
            d.state = i.State;
            d.session_id = i.SessionId;
            d.incoming_bytes = i.IncomingBytes;
            d.outgoing_bytes = i.OutgoingBytes;
            d.incoming_frames = i.IncomingFrames;
            d.outgoing_frames = i.OutgoingFrames;
            d.incoming_compressed_bytes = i.IncomingCompressedBytes;
            d.outgoing_compressed_bytes = i.OutgoingCompressedBytes;
            d.win_station = text(&i.WinStationName);
            d.domain = text(&i.Domain);
            d.user = text(&i.UserName);
            d.connect_time = i.ConnectTime;
            d.disconnect_time = i.DisconnectTime;
            d.last_input_time = i.LastInputTime;
            d.logon_time = i.LogonTime;
            WTSFreeMemory(buf.cast());
            let mut buf: windows_sys::core::PWSTR = std::ptr::null_mut();
            if WTSQuerySessionInformationW(h, sid, WTSClientInfo, &mut buf, &mut len) != 0 && !buf.is_null() && len as usize >= std::mem::size_of::<WTSCLIENTW>() {
                let c = &*(buf as *const WTSCLIENTW);
                d.client_name = text(&c.ClientName);
                d.client_domain = text(&c.Domain);
                d.client_user = text(&c.UserName);
                d.client_address = format!("{}.{}.{}.{}", c.ClientAddress[0] as u8, c.ClientAddress[1] as u8, c.ClientAddress[2] as u8, c.ClientAddress[3] as u8);
                d.h_res = c.HRes;
                d.v_res = c.VRes;
                d.color_depth = c.ColorDepth;
                d.client_directory = text(&c.ClientDirectory);
                d.client_build = c.ClientBuildNumber;
            }
            if !buf.is_null() {
                WTSFreeMemory(buf.cast());
            }
            let mut buf: windows_sys::core::PWSTR = std::ptr::null_mut();
            d.protocol = -1;
            if WTSQuerySessionInformationW(h, sid, WTSClientProtocolType, &mut buf, &mut len) != 0 && !buf.is_null() && len >= 2 {
                d.protocol = *(buf as *const i16);
            }
            if !buf.is_null() {
                WTSFreeMemory(buf.cast());
            }
            Ok(d)
        }
    })
}

#[cfg(not(windows))]
pub fn session_info(_p: &AdminPlan, _sid: u32) -> Result<SessionDetails, String> {
    Err("Sessionsinformation stöds bara i Windows".into())
}

/// Sessionsvyns "Shadow session" (`ButtonItemSessionShadow_Click`): `mstsc.exe` med
/// `/v:<Destination> /shadow:<sessions-id> /control`, startat som ett externt program utan
/// integrering (`TryToIntegrate` falskt).
pub fn shadow_command(destination: &str, session: u32) -> (String, String) {
    ("mstsc.exe".into(), format!("/v:{destination} /shadow:{session} /control"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Planen för omstart: IPC$-anslutning med domän\användare och anropet till
    /// `InitiateSystemShutdownEx` (tvinga, starta om, planerad).
    #[test]
    fn reboot_plan() {
        let p = plan(AdminOp::Reboot, "srv", "srv01.corp.local:3389", Some(("adm", Some("CORP"), Some("pw"))), None).unwrap();
        assert_eq!(p.server, "srv01.corp.local");
        assert_eq!(p.ipc, r"\\srv01.corp.local\IPC$");
        assert_eq!(p.username, r"CORP\adm");
        assert_eq!(p.shutdown, Some((SHUTDOWN_MESSAGE.to_string(), 0, true, true, 0x8000_0000)));
        assert_eq!(p.message, None);
        let s = plan(AdminOp::Shutdown, "srv", r"\\srv02", Some(("adm@corp", Some("CORP"), Some("pw"))), None).unwrap();
        assert_eq!((s.server.as_str(), s.username.as_str()), ("srv02", "adm@corp"));
        assert!(!s.shutdown.unwrap().3, "stäng av startar inte om");
    }

    /// Utan inloggning eller lösenord körs inget.
    #[test]
    fn needs_credential_and_password() {
        assert!(plan(AdminOp::Reboot, "srv", "srv", None, None).unwrap_err().contains("ingen inloggningsuppgift"));
        assert!(plan(AdminOp::Reboot, "srv", "srv", Some(("adm", None, None)), None).unwrap_err().contains("inget sparat lösenord"));
        assert!(plan(AdminOp::Reboot, "srv", "", Some(("adm", None, Some("p"))), None).unwrap_err().contains("inget mål"));
    }

    /// Sessionsvyn: urval, text och mstsc-kommandot för Shadow.
    #[test]
    fn server_sessions_and_shadow() {
        assert_eq!(server_session(2, 0, "kalle", "PC7", 2).unwrap().text, "kalle på PC7 via RDP (Aktiv)");
        let console = server_session(1, 4, "adm", "", 0).unwrap();
        assert_eq!((console.client.as_str(), console.active, console.text.as_str()), ("console", false, "adm på console (Frånkopplad)"));
        assert_eq!(server_session(3, 1, "x", "y", 2), None, "WTSConnected visas inte");
        assert_eq!(server_session(65536, 6, "", "", -1), None, "lyssnaren");
        assert_eq!(server_session(4, 0, "", "PC", 2), None, "utan användare");
        assert_eq!(shadow_command("srv01:3390", 5), ("mstsc.exe".to_string(), "/v:srv01:3390 /shadow:5 /control".to_string()));
        let p = plan(AdminOp::LogOffAll, "srv", "srv", Some(("adm", None, Some("p"))), None).unwrap();
        assert_eq!(p.sessions, None, "logga ut alla");
    }

    /// "Visa sessionsinformation": rader och villkor efter tillståndet.
    #[test]
    fn session_info_text_rows() {
        let mut d = SessionDetails { state: 0, session_id: 3, incoming_bytes: 10, outgoing_frames: 5, win_station: "RDP-Tcp#1".into(), domain: "CORP".into(), user: "kalle".into(), client_name: "PC9".into(), client_address: "10.0.0.9".into(), h_res: 1920, v_res: 1080, color_depth: 8, client_build: 26100, protocol: 1, logon_time: 133_000_000_000_000_000, ..Default::default() };
        let t = session_info_text(&d);
        for want in ["--- Sessionsinformation ---", "Tillstånd: Aktiv", "Sessions-id: 3", "Protokolltyp: Standard RDP", "Användarnamn: kalle", "WinStation-namn: RDP-Tcp#1", "Senaste inmatning: ", "Inkommande byte: 10", "Utgående ramar: 5", "--- Klientinformation ---", "Klientnamn: PC9", "Klientadress: 10.0.0.9", "Klientupplösning: 1920 x 1080", "Klientens färgdjup: 24 bit", "Klientens versionsnummer: 26100"] {
            assert!(t.contains(want), "{want} saknas i\n{t}");
        }
        assert!(t.contains("Inloggningstid: 20"), "FILETIME som datum: {t}");
        assert!(!t.contains("Frånkopplingstid"));
        d.state = 4;
        d.protocol = 7;
        d.color_depth = 3;
        let t = session_info_text(&d);
        assert!(t.contains("Tillstånd: Frånkopplad") && t.contains("Frånkopplingstid: ") && t.contains("Protokolltyp: Okänd") && t.contains("färgdjup: Ingen"));
        assert!(!t.contains("WinStation-namn") && !t.contains("Inkommande byte") && !t.contains("Senaste inmatning"), "bara för aktiva: {t}");
    }

    #[test]
    fn message_plan() {
        assert!(plan(AdminOp::SendMessageAll, "srv", "srv", Some(("adm", None, Some("p"))), None).is_err(), "meddelandet krävs");
        let p = plan(AdminOp::SendMessageAll, "srv", "srv", Some(("adm", None, Some("p"))), Some(("Drift", "Omstart 22.00"))).unwrap();
        assert_eq!(p.message, Some(("Drift".into(), "Omstart 22.00".into())));
        assert_eq!(p.shutdown, None);
        let l = plan(AdminOp::LogOffAll, "srv", "srv", Some(("adm", None, Some("p"))), None).unwrap();
        assert_eq!((l.shutdown.is_none(), l.message.is_none()), (true, true));
    }
}
