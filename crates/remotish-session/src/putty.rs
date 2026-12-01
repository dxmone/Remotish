//! Sparade PuTTY-sessioner (`HKCU\Software\SimonTatham\PuTTY\Sessions\<namn>`), bara läsning.
//!
//! PuTTY startas med `-load "<PuTTYSession>"` och anslutningens egna värden efter på kommandoraden,
//! så sessionen ger standardvärden som anslutningens värden går före. Värd, port, användare, nyckelfil, komprimering,
//! pseudoterminal och fjärrkommando ur sessionen används när anslutningen saknar egna.

use remotish_core::ConnectionSettings;

/// Värdena Remotish använder ur en PuTTY-session.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PuttySession {
    pub host: Option<String>,
    pub port: Option<u16>,
    pub username: Option<String>,
    pub key_file: Option<String>,
    pub compression: bool,
    pub no_pty: bool,
    pub remote_command: Option<String>,
}

/// Registernyckelns namn för en session, kodad som PuTTY (`mungestr`): mellanslag, `\`, `*`, `?`, `%`,
/// styrtecken och tecken utanför ASCII blir `%XX` (UTF-8-byte); en inledande punkt kodas också.
pub fn key_name(session: &str) -> String {
    let mut out = String::new();
    for (i, b) in session.bytes().enumerate() {
        if matches!(b, b' ' | b'\\' | b'*' | b'?' | b'%') || !(b' '..=b'~').contains(&b) || (b == b'.' && i == 0) {
            out.push_str(&format!("%{b:02X}"));
        } else {
            out.push(b as char);
        }
    }
    out
}

/// Lägger in sessionens värden där anslutningen saknar egna (anslutningens kommandorad går före `-load`).
pub fn apply(s: &mut ConnectionSettings, p: &PuttySession) {
    if s.host.trim().is_empty()
        && let Some(h) = &p.host
    {
        s.host = h.clone();
    }
    if s.port.is_none() {
        s.port = p.port;
    }
    if s.username.as_deref().is_none_or(str::is_empty) {
        s.username = p.username.clone();
    }
    if s.identity_file.as_deref().is_none_or(str::is_empty) {
        s.identity_file = p.key_file.clone();
    }
    // Anslutningen lägger bara till `-C` och `-t`, aldrig motsatsen: sessionens val gäller annars.
    s.ssh.compression |= p.compression;
    s.ssh.no_pty = p.no_pty && !s.ssh.pseudo_terminal;
    if s.ssh.remote_command.as_deref().is_none_or(|c| c.trim().is_empty()) {
        s.ssh.remote_command = p.remote_command.clone();
    }
}

/// Läser en sparad session ur registret. `None` om den inte finns.
#[cfg(windows)]
pub fn load(session: &str) -> Option<PuttySession> {
    use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RRF_RT_REG_SZ, RegGetValueW};
    let wide = |s: &str| s.encode_utf16().chain(std::iter::once(0)).collect::<Vec<u16>>();
    let key = wide(&format!(r"Software\SimonTatham\PuTTY\Sessions\{}", key_name(session)));
    let text = |name: &str| -> Option<String> {
        let name = wide(name);
        let mut buf = vec![0u16; 1024];
        let mut len = (buf.len() * 2) as u32;
        // SAFETY: nyckel och värdenamn är NUL-avslutade, bufferten och dess längd i byte stämmer.
        let rc = unsafe { RegGetValueW(HKEY_CURRENT_USER, key.as_ptr(), name.as_ptr(), RRF_RT_REG_SZ, std::ptr::null_mut(), buf.as_mut_ptr().cast(), &mut len) };
        if rc != 0 {
            return None;
        }
        let n = (len as usize / 2).saturating_sub(1).min(buf.len());
        Some(String::from_utf16_lossy(&buf[..n])).filter(|s| !s.trim().is_empty())
    };
    let dword = |name: &str| -> Option<u32> {
        let name = wide(name);
        let mut v = 0u32;
        let mut len = 4u32;
        // SAFETY: som ovan, med en DWORD som mål.
        let rc = unsafe { RegGetValueW(HKEY_CURRENT_USER, key.as_ptr(), name.as_ptr(), RRF_RT_REG_DWORD, std::ptr::null_mut(), (&mut v as *mut u32).cast(), &mut len) };
        (rc == 0).then_some(v)
    };
    // Finns nyckeln? PuTTY skriver alltid `Protocol` i en sparad session.
    let protocol = text("Protocol");
    let port = dword("PortNumber");
    if protocol.is_none() && port.is_none() && text("HostName").is_none() {
        return None;
    }
    Some(PuttySession {
        host: text("HostName"),
        port: port.and_then(|p| u16::try_from(p).ok()).filter(|p| *p > 0),
        username: text("UserName"),
        key_file: text("PublicKeyFile"),
        compression: dword("Compression").unwrap_or(0) != 0,
        no_pty: dword("NoPTY").unwrap_or(0) != 0,
        remote_command: text("RemoteCommand"),
    })
}

#[cfg(not(windows))]
pub fn load(_session: &str) -> Option<PuttySession> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_names_like_putty() {
        assert_eq!(key_name("Default Settings"), "Default%20Settings");
        assert_eq!(key_name("a*b?c%d\\e"), "a%2Ab%3Fc%25d%5Ce");
        assert_eq!(key_name(".dold"), "%2Edold");
        assert_eq!(key_name("växel"), "v%C3%A4xel");
    }

    #[test]
    fn connection_values_win_over_session() {
        let p = PuttySession { host: Some("puttyhost".into()), port: Some(2200), username: Some("pu".into()), key_file: Some("C:\\k.ppk".into()), compression: true, no_pty: true, remote_command: Some("top".into()) };
        let mut s = ConnectionSettings { host: "conn".into(), username: Some("ro".into()), ..Default::default() };
        apply(&mut s, &p);
        assert_eq!((s.host.as_str(), s.port, s.username.as_deref(), s.identity_file.as_deref()), ("conn", Some(2200), Some("ro"), Some("C:\\k.ppk")));
        assert!(s.ssh.compression && s.ssh.no_pty);
        assert_eq!(s.ssh.remote_command.as_deref(), Some("top"));
        let mut t = ConnectionSettings { port: Some(22), ..Default::default() };
        t.ssh.pseudo_terminal = true;
        t.ssh.remote_command = Some("uptime".into());
        apply(&mut t, &p);
        assert_eq!((t.host.as_str(), t.port, t.ssh.no_pty, t.ssh.remote_command.as_deref()), ("puttyhost", Some(22), false, Some("uptime")), "-t och -m går före sessionen");
    }

    /// Läser registret utan att ändra något; en session som inte finns ger `None`.
    #[test]
    fn missing_session_is_none() {
        assert_eq!(load("Remotish finns inte 7f3a"), None);
    }
}
