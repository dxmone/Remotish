//! RDP i 0.1: Remotish skapar en `.rdp`-fil och startar Windows egen klient (`mstsc.exe`),
//! samma klient som RDP-kontrollen (ActiveX) bygger på. Inget lösenord skrivs till filen.

use remotish_core::ConnectionSettings;
use std::fmt::Write;

/// Skapar innehållet i en `.rdp`-fil.
pub fn rdp_file(s: &ConnectionSettings) -> String {
    let mut out = String::new();
    let port = s.effective_port().unwrap_or(3389);
    let address = if s.host.contains(':') && !s.host.starts_with('[') { format!("[{}]", s.host) } else { s.host.clone() };
    let _ = writeln!(out, "full address:s:{address}:{port}");
    if let Some(user) = s.username.as_deref().filter(|u| !u.is_empty()) {
        match s.domain.as_deref().filter(|d| !d.is_empty()) {
            Some(domain) => {
                let _ = writeln!(out, "username:s:{domain}\\{user}");
            }
            None => {
                let _ = writeln!(out, "username:s:{user}");
            }
        }
    }
    let r = &s.rdp;
    let _ = writeln!(out, "screen mode id:i:{}", if r.fullscreen { 2 } else { 1 });
    if let (Some(w), Some(h)) = (r.width, r.height) {
        let _ = writeln!(out, "desktopwidth:i:{w}");
        let _ = writeln!(out, "desktopheight:i:{h}");
    }
    if let Some(bpp) = r.color_depth {
        // Anslutningens färgdjup (bitar per bildpunkt).
        let _ = writeln!(out, "session bpp:i:{bpp}");
    }
    let _ = writeln!(out, "use multimon:i:{}", u8::from(r.multimon));
    let _ = writeln!(out, "administrative session:i:{}", u8::from(r.admin_console));
    let _ = writeln!(out, "redirectclipboard:i:{}", u8::from(r.redirect_clipboard));
    let _ = writeln!(out, "redirectprinters:i:{}", u8::from(r.redirect_printers));
    if r.redirect_drives {
        let _ = writeln!(out, "drivestoredirect:s:*");
    }
    if let Some(gw) = r.gateway.as_deref().filter(|g| !g.is_empty()) {
        let _ = writeln!(out, "gatewayhostname:s:{gw}");
        let _ = writeln!(out, "gatewayusagemethod:i:1");
        let _ = writeln!(out, "gatewayprofileusagemethod:i:1");
    }
    let _ = writeln!(out, "prompt for credentials:i:0");
    let _ = writeln!(out, "authentication level:i:2");
    out
}

/// Skriver `.rdp`-filen till en temporär plats och startar `mstsc.exe`.
pub fn launch(s: &ConnectionSettings) -> std::io::Result<std::path::PathBuf> {
    launch_child(s).map(|(p, _)| p)
}

/// Behöver anslutningen en `.rdp`-fil? Gateway och omdirigering av enheter/skrivare går inte att
/// ange på mstsc:s kommandorad. Windows 11 visar då sin säkerhetsvarning för `.rdp`-filer, som
/// användaren godkänner.
pub fn needs_rdp_file(s: &ConnectionSettings) -> bool {
    s.rdp.gateway.as_deref().is_some_and(|g| !g.is_empty()) || s.rdp.redirect_drives || s.rdp.redirect_printers
}

/// Argument till `mstsc.exe` när ingen fil behövs.
pub fn mstsc_args(s: &ConnectionSettings) -> Vec<String> {
    let port = s.effective_port().unwrap_or(3389);
    let address = if s.host.contains(':') && !s.host.starts_with('[') { format!("[{}]", s.host) } else { s.host.clone() };
    let mut args = vec![format!("/v:{address}:{port}")];
    if s.rdp.fullscreen {
        args.push("/f".into());
    } else if let (Some(w), Some(h)) = (s.rdp.width, s.rdp.height) {
        args.push(format!("/w:{w}"));
        args.push(format!("/h:{h}"));
    }
    if s.rdp.multimon {
        args.push("/multimon".into());
    }
    if s.rdp.admin_console {
        args.push("/admin".into());
    }
    args
}

/// Användarnamn som mstsc föreslår för värden (samma post som mstsc själv sparar efter inloggning:
/// `HKCU\Software\Microsoft\Terminal Server Client\Servers\<värd>\UsernameHint`).
#[cfg(windows)]
pub fn set_username_hint(host: &str, user: &str) -> std::io::Result<()> {
    let key = format!(r"HKCU\Software\Microsoft\Terminal Server Client\Servers\{host}");
    let mut cmd = std::process::Command::new("reg.exe");
    std::os::windows::process::CommandExt::creation_flags(&mut cmd, 0x0800_0000); // CREATE_NO_WINDOW
    let status = cmd
        .args(["add", &key, "/v", "UsernameHint", "/t", "REG_SZ", "/d", user, "/f"])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()?;
    if status.success() { Ok(()) } else { Err(std::io::Error::other("reg add misslyckades")) }
}

/// Som [`launch`] men returnerar även processen (används av tester för att stänga den).
/// Returnerar sökvägen till `.rdp`-filen, eller en tom sökväg när kommandoraden räckte.
pub fn launch_child(s: &ConnectionSettings) -> std::io::Result<(std::path::PathBuf, std::process::Child)> {
    if !needs_rdp_file(s) {
        #[cfg(windows)]
        if let Some(user) = s.username.as_deref().filter(|u| !u.is_empty()) {
            let full = match s.domain.as_deref().filter(|d| !d.is_empty()) {
                Some(d) => format!("{d}\\{user}"),
                None => user.to_string(),
            };
            set_username_hint(&s.host, &full)?;
        }
        let child = std::process::Command::new("mstsc.exe").args(mstsc_args(s)).spawn()?;
        return Ok((std::path::PathBuf::new(), child));
    }
    let dir = std::env::temp_dir().join("Remotish");
    std::fs::create_dir_all(&dir)?;
    let safe: String = s.host.chars().map(|c| if c.is_ascii_alphanumeric() || c == '.' || c == '-' { c } else { '_' }).collect();
    let path = dir.join(format!("{safe}-{}.rdp", s.effective_port().unwrap_or(3389)));
    std::fs::write(&path, rdp_file(s))?;
    let child = std::process::Command::new("mstsc.exe").arg(&path).spawn()?;
    Ok((path, child))
}

#[cfg(test)]
mod tests {
    use super::*;
    use remotish_core::Protocol;
    use remotish_core::settings::RdpSettings;

    #[test]
    fn rdp_file_contents() {
        let s = ConnectionSettings {
            protocol: Protocol::Rdp,
            host: "srv01.domain.local".into(),
            port: Some(3390),
            username: Some("thomas".into()),
            domain: Some("EXAMPLE".into()),
            rdp: RdpSettings { width: Some(1920), height: Some(1080), redirect_clipboard: true, gateway: Some("gw.example.com".into()), color_depth: Some(24), ..Default::default() },
            ..Default::default()
        };
        let f = rdp_file(&s);
        assert!(f.contains("full address:s:srv01.domain.local:3390\n"));
        assert!(f.contains("username:s:EXAMPLE\\thomas\n"));
        assert!(f.contains("desktopwidth:i:1920\n"));
        assert!(f.contains("redirectclipboard:i:1\n"));
        assert!(f.contains("gatewayhostname:s:gw.example.com\n"));
        assert!(f.contains("session bpp:i:24\n"));
        assert!(!f.to_lowercase().contains("password"));

        // Rundtur genom Remotish egen .rdp-import.
        let v6 = ConnectionSettings { protocol: Protocol::Rdp, host: "fe80::1".into(), ..Default::default() };
        assert!(rdp_file(&v6).contains("full address:s:[fe80::1]:3389"));
    }
}
