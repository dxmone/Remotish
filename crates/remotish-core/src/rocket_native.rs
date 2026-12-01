//! Rockets egna egenskapsblock för anslutningar och inloggningsuppgifter.
//!
//! Formatet är fastställt ur rader som Rockets egen klient-API (RD-PSAPI) skrivit i en testmiljö:
//!
//! * `Data` = `Base64(UTF8(JSON))` från Newtonsoft, som serialiserar blockklassens publika fält med
//!   fältnamnen som nycklar och uppräkningar som heltal; äldre data är `Base64(UTF8(XML))`.
//! * `CredAssignment` (`CloudAdminCommon.DataObjects.AssignedCredentialsProperties`):
//!   `{"UseMainCredentials":true,"CredentialsId":"<guid>","SSO":false}` – `CredentialsId` pekar på en
//!   inloggningsuppgift i trädet (nil = ingen).
//! * `CredentialProperties` (inloggningsuppgiften): `Username`, `Domain`, `Password` (krypterat med Rockets
//!   nyckel, `CryptoVersion`/`KeyScope`; läses aldrig), `AlwaysPromptForPassword`, `UseLocalComputer` m.fl.
//! * `ConnectionPrePostApp` (`ConnectionPrePostAppProperties`): `ConnectReason`, `PreStartAppId`,
//!   `PostStartAppId`, `ContinueExitCode`. `UpgradeHelper.UpgradePrePostAppSettings` (körs av
//!   `RunDatabaseUpgrade`) flyttar `PreStartAppId`/`PostStartAppId` från `ConnectionProperties` hit.
//! * `SSH_Connection` (`PlugInSSHTelnet.DataObjects.SSHConnectionProperties`): `Port` (text), `Compression`,
//!   `PuTTYSession`, `Logfile`, `RemoteCommand`, `PseudoTerminal`, `LogMode`. `Telnet_Connection`: `Port`
//!   (text), `PuTTYSession`. `SFTP_Connection`: `Port`, `InitialPath`, `KeyFileId`. `OpenSSH_Connection`
//!   (`PlugInOpenSSH.DataObjects.OpenSSHConnectionProperties`): `Port`, `KeyFileId`, `AdditionalArguments`,
//!   `DefaultUsername`.
//! * `RDP_Connection` (`PlugInRDP.DataObjects.RDPConnectionProperties`): `Port` (heltal), `ConnectToConsole`,
//!   `Compression`, `UseMultiMonitor`, `ReconnectIfConnectionDroped`, `DisableCredSSP`, `ClientProtocolSpec`,
//!   `Authentication`, `PluginsEnabled`, `RestrictedAdmin`, `RemoteCredentialGuard`, `LoadBalancerInfo`.
//! * `ConnectionProperties`: `Destination` (`värd` eller `värd:port`), `Protocol` (`ConnectionProtocols`),
//!   `IpAddress`, `Url`, `PreStartAppId`, `PostStartAppId` m.fl.
//!
//! Blocken löses upp med Rockets regler i [`crate::properties`]; här finns avkodningen, hur fälten
//! motsvarar Remotish inställningar ([`apply_block`], [`apply_aux`]) och återskrivningen i Rockets format
//! ([`write_block`], som utgår från det befintliga blocket så att okända fält bevaras).

use crate::properties::blocks;
use crate::settings::ConnectionSettings;
use crate::{CredentialSettings, Protocol};
use serde_json::{Map, Value};
use uuid::Uuid;

/// Avkodar Rockets `Data` till ett objekt med fälten. JSON (nuvarande format) eller platt XML (äldre
/// format: varje underelement blir en textnyckel). Text som inte är base64 tolkas som den är.
pub fn decode(data: &str) -> Option<Map<String, Value>> {
    let text = decode_text(data);
    let t = text.trim_start_matches('\u{feff}').trim();
    if t.starts_with('{') {
        return match serde_json::from_str::<Value>(t).ok()? {
            Value::Object(m) => Some(m),
            _ => None,
        };
    }
    t.starts_with('<').then(|| xml_fields(t))
}

fn decode_text(data: &str) -> String {
    let t = data.trim();
    if t.starts_with(['{', '<']) || t.is_empty() {
        return t.to_string();
    }
    match crate::secret::b64_decode(t).ok().and_then(|b| String::from_utf8(b).ok()) {
        Some(s) if s.trim_start_matches('\u{feff}').trim_start().starts_with(['{', '<']) => s,
        _ => t.to_string(),
    }
}

/// Underelementen `<Namn>text</Namn>` i ett platt XML-block (Rockets äldre `XmlSerializer`-format).
fn xml_fields(xml: &str) -> Map<String, Value> {
    let mut out = Map::new();
    let mut rest = xml;
    while let Some(start) = rest.find('<') {
        rest = &rest[start + 1..];
        let Some(end) = rest.find('>') else { break };
        let tag = &rest[..end];
        rest = &rest[end + 1..];
        if tag.starts_with(['/', '?', '!']) || tag.ends_with('/') {
            continue;
        }
        let name = tag.split_whitespace().next().unwrap_or_default();
        let close = format!("</{name}>");
        if let Some(pos) = rest.find(&close)
            && !rest[..pos].contains('<')
        {
            out.entry(name.to_string()).or_insert_with(|| Value::String(unescape_xml(rest[..pos].trim())));
            rest = &rest[pos + close.len()..];
        }
    }
    out
}

fn unescape_xml(s: &str) -> String {
    s.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&apos;", "'").replace("&amp;", "&")
}

pub fn text(m: &Map<String, Value>, key: &str) -> Option<String> {
    match m.get(key)? {
        Value::String(s) if !s.trim().is_empty() => Some(s.trim().to_string()),
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

pub fn flag(m: &Map<String, Value>, key: &str) -> Option<bool> {
    match m.get(key)? {
        Value::Bool(b) => Some(*b),
        Value::String(s) => s.trim().parse::<bool>().ok().or_else(|| s.trim().eq_ignore_ascii_case("true").then_some(true)),
        Value::Number(n) => n.as_i64().map(|v| v != 0),
        _ => None,
    }
}

/// Ett id som inte är nil.
pub fn id(m: &Map<String, Value>, key: &str) -> Option<Uuid> {
    text(m, key).and_then(|s| Uuid::parse_str(&s).ok()).filter(|u| !u.is_nil())
}

/// En port (heltal eller text, som Rockets `Port`-fält); 0 och tomt = ingen.
pub fn port(m: &Map<String, Value>, key: &str) -> Option<u16> {
    text(m, key).and_then(|s| s.parse::<u16>().ok()).filter(|p| *p > 0)
}

/// `ConnectionProtocols` som heltal eller namn (äldre XML).
pub fn parse_protocol(v: &str) -> Option<Protocol> {
    if let Ok(code) = v.trim().parse::<i32>() {
        return Protocol::from_rocket_code(code);
    }
    Some(match v.trim().to_ascii_uppercase().as_str() {
        "RDP" => Protocol::Rdp,
        "ICA" => Protocol::Ica,
        "VNC" => Protocol::Vnc,
        "SSH" => Protocol::Ssh,
        "TELNET" => Protocol::Telnet,
        "HTTP" => Protocol::Http,
        "EXTAPP" => Protocol::ExtApp,
        "FREERDP" => Protocol::FreeRdp,
        "DEFAULT" => Protocol::Default,
        "VMWARE" => Protocol::VMware,
        "EXPLORER" => Protocol::Explorer,
        "OPENSSH" => Protocol::OpenSsh,
        "SFTP" => Protocol::Sftp,
        _ => return None,
    })
}

/// Delar `värd:port` (IPv6 inom hakparenteser) i värd och port.
pub fn split_destination(dest: &str) -> (String, Option<u16>) {
    let d = dest.trim();
    if let Some(inner) = d.strip_prefix('[')
        && let Some((h, tail)) = inner.split_once(']')
    {
        return (h.to_string(), tail.strip_prefix(':').and_then(|p| p.parse().ok()));
    }
    match d.rsplit_once(':') {
        Some((h, p)) if !h.contains(':') => match p.parse() {
            Ok(port) => (h.to_string(), Some(port)),
            Err(_) => (d.to_string(), None),
        },
        _ => (d.to_string(), None),
    }
}

/// Målet ur `ConnectionProperties` (alltid standard i Rocket): protokoll, värd, port ur `Destination`,
/// URL och programmen före/efter (äldre plats, se [`ConnectionPrePostApp`](blocks::CONNECTION_PRE_POST_APP)).
pub fn connection_base(m: &Map<String, Value>) -> ConnectionSettings {
    let mut s = ConnectionSettings { protocol: text(m, "Protocol").and_then(|p| parse_protocol(&p)).unwrap_or(Protocol::Ssh), ..Default::default() };
    if let Some(dest) = text(m, "Destination").or_else(|| text(m, "IpAddress")) {
        let (h, p) = split_destination(&dest);
        s.host = h;
        s.port = p;
    }
    s.url = text(m, "Url");
    s.pre_start_app = id(m, "PreStartAppId");
    s.post_start_app = id(m, "PostStartAppId");
    apply_connection_extras(m, &mut s);
    s
}

/// Fälten i `ConnectionProperties` som Remotish har utöver målet: `IpAddress`, `MacAddress` och de egna
/// fälten `Custom1–3` (som `VariableParser.ParseArgs` sätter in för `%IpAddress%`, `%MacAddress%` och
/// `%Custom1%`–`%Custom3%`).
pub fn apply_connection_extras(m: &Map<String, Value>, s: &mut ConnectionSettings) {
    s.ip_address = text(m, "IpAddress");
    s.mac_address = text(m, "MacAddress");
    s.custom1 = text(m, "Custom1");
    s.custom2 = text(m, "Custom2");
    s.custom3 = text(m, "Custom3");
}

/// Rocket-blocket som bär data för en del av Remotish anslutningsinställningar (`None` = protokoll
/// utan Rocket-block).
pub fn native_role(role: Uuid) -> Option<Uuid> {
    use blocks::*;
    matches!(
        role,
        CRED_ASSIGNMENT | CONNECTION_PRE_POST_APP | SSH_CONNECTION | TELNET_CONNECTION | SFTP_CONNECTION | OPENSSH_CONNECTION | RDP_CONNECTION | FREERDP_CONNECTION | VNC_CONNECTION
    )
    .then_some(role)
}

/// Rockets övriga block som ger värden för protokollets inställningar (utöver protokollblocket):
/// `BaseDisplay` och RDP:s `RDP_Experience`, `RDP_Resources` och `RDP_Gateway`, för FreeRDP
/// `FreeRDP_Experience`, `FreeRDP_Resources` och `FreeRDP_Gateway` (registrerade i
/// `PlugInFreeRDP.PlugInFreeRDP.GetPlugInNodeRoleProperties`). Vart och ett löses upp med sin egen
/// användning (Rocket har en användningsrad per block). `FreeRDP_Program`
/// (`FreeRdpStartProgramProperties`: `StartProgram`, `RemoteApp`, `WorkingDirectory`,
/// `CommandLineArgs`) har ingen motsvarighet i Remotish och lämnas orört.
pub fn aux_roles(protocol: Protocol) -> &'static [Uuid] {
    use blocks::*;
    match protocol {
        Protocol::Rdp => &[BASE_DISPLAY, RDP_EXPERIENCE, RDP_RESOURCES, RDP_GATEWAY],
        // Efter `BaseDisplay`: FreeRDP:s egen upplösning (`FreeRDP_Experience`) går före.
        Protocol::FreeRdp => &[BASE_DISPLAY, FREERDP_EXPERIENCE, FREERDP_RESOURCES, FREERDP_GATEWAY],
        _ => &[],
    }
}

/// Lägger in ett Rocket-blocks värden i inställningarna. `dest_port` är porten ur målet; Rockets
/// protokollblock har en egen port som gäller när målet saknar port.
pub fn apply_block(role: Uuid, m: &Map<String, Value>, dest_port: Option<u16>, out: &mut ConnectionSettings) {
    use blocks::*;
    match role {
        CRED_ASSIGNMENT => {
            out.credential_id = id(m, "CredentialsId");
            // `SSO`: RDP loggar in med den inloggade Windows-användaren (`RdpClientControl.SetParams`).
            // `UseMainCredentials` läses aldrig av Rocket (bara `.ctor` och `Equals`) och används inte.
            out.sso = flag(m, "SSO").unwrap_or(false);
            out.username = None;
            out.domain = None;
        }
        CONNECTION_PRE_POST_APP => {
            out.pre_start_app = id(m, "PreStartAppId");
            out.post_start_app = id(m, "PostStartAppId");
        }
        SSH_CONNECTION | TELNET_CONNECTION | SFTP_CONNECTION | OPENSSH_CONNECTION | RDP_CONNECTION | FREERDP_CONNECTION | VNC_CONNECTION => {
            if dest_port.is_none() {
                out.port = port(m, "Port");
            }
            match role {
                SSH_CONNECTION => {
                    // `SSHTelnetClientControlPutty.SetParamsForPuTTY`: `-load "<PuTTYSession>" -ssh
                    // [-m "<RemoteCommand>"] [-t] -l … -P <port> [-sessionlog|-sshlog|-sshrawlog <Logfile>] [-C]`.
                    // Remotish loggar terminalens utdata (motsvarar `LogMode` 0, sessionslogg).
                    out.terminal.log_file = text(m, "Logfile");
                    out.ssh.compression = flag(m, "Compression").unwrap_or(false);
                    out.ssh.remote_command = text(m, "RemoteCommand");
                    out.ssh.pseudo_terminal = flag(m, "PseudoTerminal").unwrap_or(false);
                    out.ssh.putty_session = text(m, "PuTTYSession");
                }
                TELNET_CONNECTION => out.ssh.putty_session = text(m, "PuTTYSession"),
                SFTP_CONNECTION => {
                    out.ssh.initial_path = text(m, "InitialPath");
                    out.ssh.key_file_id = id(m, "KeyFileId");
                }
                OPENSSH_CONNECTION => {
                    out.ssh.key_file_id = id(m, "KeyFileId");
                    out.ssh.additional_args = text(m, "AdditionalArguments");
                    // `OpenSSHClientControl.BuildSshArguments`: inloggningsuppgiftens användarnamn,
                    // annars `DefaultUsername`, annars nyckelfilens (tillämpas vid anslutning).
                    out.ssh.default_username = text(m, "DefaultUsername");
                }
                RDP_CONNECTION | FREERDP_CONNECTION => {
                    out.rdp.admin_console = flag(m, "ConnectToConsole").unwrap_or(false);
                    out.rdp.multimon = flag(m, "UseMultiMonitor").unwrap_or(false);
                }
                _ => {}
            }
        }
        _ => {}
    }
}

/// Lägger in värden ur ett av [`aux_roles`] (Rocket-formatets fält):
///
/// * `BaseDisplay` (`DisplayProperties`): `ConnectionPlace` 0 = helskärm, 1 = eget fönster, 2 = flik;
///   med `AutoSize` falskt gäller `ResolutionX`/`ResolutionY` (`RdpClientControl.SetParams`).
/// * `RDP_Experience` (`RDPExperienceProperties`): `ColorDepth`.
/// * `RDP_Resources` (`RDPLocalResourcesProperties`): `ClipBoard`, `Printer`, `LocalDrives`.
/// * `RDP_Gateway` (`RDPGatewayProperties`): `UsageType` (`RDGatewayUsageTypes`: 0 AutoDetect,
///   1 UseThese, 2 DoNotUse) och `Servername`.
/// * `FreeRDP_Experience` (`FreeRdpExperienceProperties`): `ColorDepth` (`ColorDepthTypes` 8/15/16/24/32,
///   standard 32), och med `UseCustomResolution` `ResolutionWidth`/`ResolutionHeight`
///   (`FreeRdpHelper.GetCommandLineForRdpProps`: ` /w:` ` /h:`, annars ` /dynamic-resolution`).
/// * `FreeRDP_Resources` (`FreeRdpLocalResourcesProperties`) och `FreeRDP_Gateway`
///   (`FreeRdpGatewayProperties`): samma fältnamn som RDP:s block.
pub fn apply_aux(role: Uuid, m: &Map<String, Value>, out: &mut ConnectionSettings) {
    use blocks::*;
    let num = |k: &str| text(m, k).and_then(|v| v.parse::<i64>().ok());
    match role {
        BASE_DISPLAY => {
            let place = num("ConnectionPlace").unwrap_or(2);
            out.rdp.fullscreen = place == 0;
            let auto = flag(m, "AutoSize").unwrap_or(true);
            let (w, h) = (num("ResolutionX").filter(|v| *v > 0), num("ResolutionY").filter(|v| *v > 0));
            (out.rdp.width, out.rdp.height) = match (auto, w, h) {
                (false, Some(w), Some(h)) => (u32::try_from(w).ok(), u32::try_from(h).ok()),
                _ => (None, None),
            };
        }
        RDP_EXPERIENCE => out.rdp.color_depth = num("ColorDepth").and_then(|v| u8::try_from(v).ok()).filter(|v| *v > 0),
        FREERDP_EXPERIENCE => {
            out.rdp.color_depth = num("ColorDepth").and_then(|v| u8::try_from(v).ok()).filter(|v| *v > 0);
            let (w, h) = (num("ResolutionWidth").filter(|v| *v > 0), num("ResolutionHeight").filter(|v| *v > 0));
            (out.rdp.width, out.rdp.height) = match (flag(m, "UseCustomResolution").unwrap_or(false), w, h) {
                (true, Some(w), Some(h)) => (u32::try_from(w).ok(), u32::try_from(h).ok()),
                _ => (None, None),
            };
        }
        RDP_RESOURCES | FREERDP_RESOURCES => {
            out.rdp.redirect_clipboard = flag(m, "ClipBoard").unwrap_or(true);
            out.rdp.redirect_printers = flag(m, "Printer").unwrap_or(false);
            out.rdp.redirect_drives = flag(m, "LocalDrives").unwrap_or(false);
        }
        RDP_GATEWAY | FREERDP_GATEWAY => {
            out.rdp.gateway = if num("UsageType") == Some(1) { text(m, "Servername") } else { None };
        }
        _ => {}
    }
}

/// Rockets nyckelfil (`KeyFileProperties` på ett `KeyFile`-objekt). Rocket sparar den privata nyckeln
/// som text i miljön (`KeyFilePropertiesControl.GetProperties`), annars en sökväg i `Filename`.
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct KeyFile {
    pub filename: Option<String>,
    pub passphrase: Option<String>,
    pub username: Option<String>,
    pub private_key: Option<String>,
    pub public_key: Option<String>,
}

/// Fält i `KeyFileProperties` där Remotish (utanför Rocket-miljöer) sparar lösenfrasen skyddad med
/// DPAPI i stället för i klartext (`Passphrase`, som Rocket gör).
pub const PROTECTED_PASSPHRASE: &str = "RemotishPassphraseDpapi";

pub fn key_file(m: &Map<String, Value>) -> KeyFile {
    let raw = |k: &str| match m.get(k) {
        Some(Value::String(s)) if !s.trim().is_empty() => Some(s.clone()),
        _ => None,
    };
    let passphrase = raw("Passphrase").or_else(|| raw(PROTECTED_PASSPHRASE).and_then(|p| crate::secret::unprotect_password(&p).ok()));
    KeyFile { filename: text(m, "Filename"), passphrase, username: text(m, "Username"), private_key: raw("PrivateKey"), public_key: raw("PublicKey") }
}

/// Skriver en nyckelfil i Rockets `KeyFileProperties` (`Filename`, `Passphrase`, `Username`, `PrivateKey`,
/// `PublicKey`, publika egenskaper som Newtonsoft skriver med namnen som nycklar). Det befintliga
/// blocket är grunden så att okända fält bevaras. `rocket` = Rocket-miljö: lösenfrasen i klartext i
/// `Passphrase` som Rocket kräver; annars DPAPI-skyddad i [`PROTECTED_PASSPHRASE`]. `None` om det
/// befintliga blocket inte är JSON (lämnas orört).
pub fn write_key_file(existing: Option<&str>, k: &KeyFile, rocket: bool) -> Option<String> {
    let mut m = match existing {
        Some(d) => decode_for_write(d)?,
        None => Map::new(),
    };
    let opt = |v: &Option<String>| Value::from(v.clone().unwrap_or_default());
    m.insert("Filename".into(), opt(&k.filename));
    m.insert("Username".into(), opt(&k.username));
    m.insert("PrivateKey".into(), opt(&k.private_key));
    m.insert("PublicKey".into(), opt(&k.public_key));
    match (&k.passphrase, rocket) {
        (Some(p), false) if !p.is_empty() => {
            m.insert("Passphrase".into(), Value::from(""));
            m.insert(PROTECTED_PASSPHRASE.into(), Value::from(crate::secret::protect_password(p).ok()?));
        }
        (p, _) => {
            m.insert("Passphrase".into(), opt(p));
            m.remove(PROTECTED_PASSPHRASE);
        }
    }
    Some(encode(&m))
}

/// Vad en importerad nyckelfil innehåller, som Rockets `KeyFilePropertiesControl.ButtonEditFile_ButtonClick`:
/// text med `PRIVATE KEY` eller `PuTTY-User-Key-File` är en privat nyckel, text som börjar med `ssh-`
/// eller innehåller `PUBLIC KEY` en publik nyckel, allt annat räknas som privat nyckel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyText {
    Private,
    Public,
}

pub fn classify_key_text(text: &str) -> Option<KeyText> {
    if text.trim().is_empty() {
        return None;
    }
    if text.contains("PRIVATE KEY") || text.contains("PuTTY-User-Key-File") {
        return Some(KeyText::Private);
    }
    if text.starts_with("ssh-") || text.contains("PUBLIC KEY") {
        return Some(KeyText::Public);
    }
    Some(KeyText::Private)
}

/// Skriver Remotish värden i ett av [`aux_roles`] (RDP:s `BaseDisplay`, `RDP_Experience`,
/// `RDP_Resources`, `RDP_Gateway`). Bara fälten Remotish redigerar ändras; det befintliga blocket är
/// grunden (okända fält bevaras). Saknas blocket skrivs bara dessa fält – Newtonsoft skapar
/// blockklassen med sin konstruktor och sätter bara fälten som finns, så övriga får Rockets
/// standardvärden. `None` = inget att skriva: okänt block, äldre XML-block, eller ett nytt block där
/// Remotish värden är Rockets standardvärden.
pub fn write_aux(role: Uuid, existing: Option<&str>, s: &ConnectionSettings) -> Option<String> {
    use blocks::*;
    let mut m = match existing {
        Some(d) => decode_for_write(d)?,
        None => Map::new(),
    };
    if existing.is_none() {
        // Ett nytt block behövs bara om värdena skiljer sig från blockets standardvärden.
        let mut def = s.clone();
        apply_aux(role, &Map::new(), &mut def);
        let differs = match role {
            BASE_DISPLAY => (def.rdp.fullscreen, def.rdp.width, def.rdp.height) != (s.rdp.fullscreen, s.rdp.width, s.rdp.height),
            RDP_EXPERIENCE => s.rdp.color_depth.is_some(),
            FREERDP_EXPERIENCE => s.rdp.color_depth.is_some() || (s.rdp.width.is_some() && s.rdp.height.is_some()),
            RDP_RESOURCES | FREERDP_RESOURCES => {
                (def.rdp.redirect_clipboard, def.rdp.redirect_printers, def.rdp.redirect_drives) != (s.rdp.redirect_clipboard, s.rdp.redirect_printers, s.rdp.redirect_drives)
            }
            RDP_GATEWAY | FREERDP_GATEWAY => s.rdp.gateway.is_some(),
            _ => return None,
        };
        if !differs {
            return None;
        }
    }
    let num = |m: &Map<String, Value>, k: &str| text(m, k).and_then(|v| v.parse::<i64>().ok());
    match role {
        BASE_DISPLAY => {
            // `ConnectionPlace`: 0 helskärm, 1 eget fönster, 2 flik (`DisplayProperties`, standard 2).
            let place = num(&m, "ConnectionPlace").unwrap_or(2);
            let place = match (s.rdp.fullscreen, place) {
                (true, _) => 0,
                (false, 0) => 2,
                (false, p) => p,
            };
            m.insert("ConnectionPlace".into(), Value::from(place));
            match (s.rdp.width, s.rdp.height) {
                (Some(w), Some(h)) => {
                    m.insert("AutoSize".into(), Value::Bool(false));
                    m.insert("ResolutionX".into(), Value::from(w));
                    m.insert("ResolutionY".into(), Value::from(h));
                }
                _ => {
                    m.insert("AutoSize".into(), Value::Bool(true));
                }
            }
        }
        RDP_EXPERIENCE => {
            if let Some(d) = s.rdp.color_depth {
                m.insert("ColorDepth".into(), Value::from(d));
            }
        }
        FREERDP_EXPERIENCE => {
            if let Some(d) = s.rdp.color_depth {
                m.insert("ColorDepth".into(), Value::from(d));
            }
            match (s.rdp.width, s.rdp.height) {
                (Some(w), Some(h)) => {
                    m.insert("UseCustomResolution".into(), Value::Bool(true));
                    m.insert("ResolutionWidth".into(), Value::from(w));
                    m.insert("ResolutionHeight".into(), Value::from(h));
                }
                _ => {
                    m.insert("UseCustomResolution".into(), Value::Bool(false));
                }
            }
        }
        RDP_RESOURCES | FREERDP_RESOURCES => {
            m.insert("ClipBoard".into(), Value::Bool(s.rdp.redirect_clipboard));
            m.insert("Printer".into(), Value::Bool(s.rdp.redirect_printers));
            m.insert("LocalDrives".into(), Value::Bool(s.rdp.redirect_drives));
        }
        RDP_GATEWAY | FREERDP_GATEWAY => match &s.rdp.gateway {
            // `RDGatewayUsageTypes`: 0 AutoDetect, 1 UseThese, 2 DoNotUse (standard).
            Some(gw) => {
                m.insert("UsageType".into(), Value::from(1));
                m.insert("Servername".into(), Value::from(gw.clone()));
            }
            None => {
                if num(&m, "UsageType") == Some(1) {
                    m.insert("UsageType".into(), Value::from(2));
                }
            }
        },
        _ => return None,
    }
    Some(encode(&m))
}

/// Skriver användarnamn och domän i Rockets `CredentialProperties` för en inloggningsuppgift, så att
/// Rocket visar samma användare. Lösenordet och krypteringsfälten (`Password`, `CryptoVersion`,
/// `KeyScope`, `KeyVersion`, `UseBase64Secure`) rörs aldrig: Rocket krypterar lösenordet med sin egen
/// nyckel. Ett nytt block får inget lösenord och `AlwaysPromptForPassword` satt, så att Rocket frågar
/// efter lösenordet (Remotish DPAPI-skyddade lösenord kan Rocket inte läsa). `None` för äldre XML-block.
pub fn write_credential(existing: Option<&str>, c: &CredentialSettings) -> Option<String> {
    let mut m = match existing {
        Some(d) => decode_for_write(d)?,
        None => Map::new(),
    };
    let has_rocket_password = matches!(m.get("Password"), Some(Value::String(p)) if !p.is_empty());
    m.insert("Username".into(), Value::from(c.username.clone()));
    m.insert("Domain".into(), Value::from(c.domain.clone().unwrap_or_default()));
    m.insert("AlwaysPromptForPassword".into(), Value::Bool(c.always_prompt || !has_rocket_password));
    // Egna fält (`CredentialsProperties.Custom1–3`, `%CustomCred1%`–`%CustomCred3%`).
    for (k, v) in [("Custom1", &c.custom1), ("Custom2", &c.custom2), ("Custom3", &c.custom3)] {
        if v.is_some() || m.contains_key(k) {
            m.insert(k.into(), Value::from(v.clone().unwrap_or_default()));
        }
    }
    Some(encode(&m))
}

/// Rockets standardvärden för ett nytt block (formatets standardvärden), med alla
/// publika fält som Newtonsoft skriver dem.
fn defaults(role: Uuid) -> Option<Map<String, Value>> {
    use blocks::*;
    let nil = Uuid::nil().to_string();
    let v = match role {
        CRED_ASSIGNMENT => serde_json::json!({ "UseMainCredentials": true, "CredentialsId": nil, "SSO": false }),
        CONNECTION_PRE_POST_APP => serde_json::json!({ "ConnectReason": 0, "PreStartAppId": nil, "PostStartAppId": nil, "ContinueExitCode": "" }),
        SSH_CONNECTION => serde_json::json!({
            "Port": "22", "Compression": false, "PuTTYSession": "Default Settings", "Logfile": "", "RemoteCommand": "",
            "PseudoTerminal": false, "LogMode": 0
        }),
        TELNET_CONNECTION => serde_json::json!({ "Port": "23", "PuTTYSession": "Default Settings" }),
        SFTP_CONNECTION => serde_json::json!({ "Port": "22", "InitialPath": "/", "KeyFileId": nil }),
        OPENSSH_CONNECTION => serde_json::json!({ "Port": "22", "KeyFileId": nil, "AdditionalArguments": "", "DefaultUsername": "" }),
        RDP_CONNECTION => serde_json::json!({
            "Port": 3389, "ConnectToConsole": false, "Compression": false, "UseMultiMonitor": false, "ReconnectIfConnectionDroped": true,
            "DisableCredSSP": false, "ClientProtocolSpec": 2, "Authentication": 2, "PluginsEnabled": false, "RestrictedAdmin": false,
            "RemoteCredentialGuard": false, "LoadBalancerInfo": ""
        }),
        FREERDP_CONNECTION => serde_json::json!({
            "Port": 3389, "ConnectToConsole": false, "UseMultiMonitor": false, "AutoReconnect": true, "AutoNetworkDetect": true,
            "CertSecurity": 0, "LoadBalancerInfo": ""
        }),
        VNC_CONNECTION => serde_json::json!({
            "Port": "5900", "AuthenticationMode": 0, "Encoding": 3, "CopyRect": false, "SharedConnection": false,
            "EnableAutoReconnect": true, "ProxyType": 0, "ProxyIP": "", "ProxyPort": 0, "ProxyCredentialsId": nil
        }),
        _ => return None,
    };
    match v {
        Value::Object(m) => Some(m),
        _ => None,
    }
}

/// Avkodar ett befintligt block för återskrivning: bara JSON. Äldre XML-block (och data som inte
/// går att tolka) ger `None` – de skrivs inte om, så att Rockets data aldrig skadas.
fn decode_for_write(data: &str) -> Option<Map<String, Value>> {
    let text = decode_text(data);
    let t = text.trim_start_matches('\u{feff}').trim();
    if t.is_empty() {
        return Some(Map::new());
    }
    if !t.starts_with('{') {
        return None;
    }
    match serde_json::from_str::<Value>(t) {
        Ok(Value::Object(m)) => Some(m),
        _ => None,
    }
}

/// Kodar ett block som Rocket (`SerializerFunctions`): `Base64(UTF8(JSON))`.
pub fn encode(m: &Map<String, Value>) -> String {
    crate::secret::b64_encode(Value::Object(m.clone()).to_string().as_bytes())
}

/// Sätter `Port` med samma typ som blocket redan har (text i SSH/Telnet/SFTP/OpenSSH/VNC, heltal i RDP).
fn put_port(m: &mut Map<String, Value>, p: u16) {
    let numeric = matches!(m.get("Port"), Some(Value::Number(_)));
    m.insert("Port".into(), if numeric { Value::from(p) } else { Value::from(p.to_string()) });
}

fn is_protocol_block(role: Uuid) -> bool {
    use blocks::*;
    matches!(role, SSH_CONNECTION | TELNET_CONNECTION | SFTP_CONNECTION | OPENSSH_CONNECTION | RDP_CONNECTION | FREERDP_CONNECTION | VNC_CONNECTION)
}

/// Skriver Remotish värden för en del i ett av Rockets block: det befintliga blocket (`existing`,
/// exakt rad) är grunden, så att fält som Remotish inte känner till bevaras; saknas det används
/// Rockets standardvärden. Lösenord skrivs aldrig (inget av blocken har något). `port` är målets port:
/// den skrivs även i protokollblocket så att Rockets klienter får samma port. `None` = skriv inte
/// (okänt block, eller ett äldre XML-block).
pub fn write_block(role: Uuid, existing: Option<&str>, s: &ConnectionSettings, port: Option<u16>) -> Option<String> {
    use blocks::*;
    let mut m = match existing {
        Some(d) => decode_for_write(d)?,
        None => defaults(role)?,
    };
    if m.is_empty() {
        m = defaults(role)?;
    }
    let guid = |v: Option<Uuid>| Value::from(v.unwrap_or_default().to_string());
    let opt = |v: &Option<String>| Value::from(v.clone().unwrap_or_default());
    let session = || Value::from(s.ssh.putty_session.clone().unwrap_or_else(|| "Default Settings".into()));
    match role {
        CRED_ASSIGNMENT => {
            // Utan länkad inloggningsuppgift men med användare direkt i Remotish: inloggningsuppgiften som
            // bär användaren åt Rocket (`ConnectionSettings::rocket_inline_credential`).
            m.insert("CredentialsId".into(), guid(s.credential_id.or(s.rocket_inline_credential)));
            m.insert("SSO".into(), s.sso.into());
            m.entry("UseMainCredentials").or_insert(Value::Bool(true));
        }
        CONNECTION_PRE_POST_APP => {
            m.insert("PreStartAppId".into(), guid(s.pre_start_app));
            m.insert("PostStartAppId".into(), guid(s.post_start_app));
        }
        SSH_CONNECTION => {
            m.insert("Compression".into(), s.ssh.compression.into());
            m.insert("PuTTYSession".into(), session());
            m.insert("Logfile".into(), opt(&s.terminal.log_file));
            m.insert("RemoteCommand".into(), opt(&s.ssh.remote_command));
            m.insert("PseudoTerminal".into(), s.ssh.pseudo_terminal.into());
            m.entry("LogMode").or_insert(Value::from(0));
        }
        TELNET_CONNECTION => {
            m.insert("PuTTYSession".into(), session());
        }
        SFTP_CONNECTION => {
            m.insert("InitialPath".into(), Value::from(s.ssh.initial_path.clone().unwrap_or_else(|| "/".into())));
            m.insert("KeyFileId".into(), guid(s.ssh.key_file_id));
        }
        OPENSSH_CONNECTION => {
            m.insert("KeyFileId".into(), guid(s.ssh.key_file_id));
            m.insert("AdditionalArguments".into(), opt(&s.ssh.additional_args));
            m.insert("DefaultUsername".into(), opt(&s.ssh.default_username));
        }
        RDP_CONNECTION | FREERDP_CONNECTION => {
            m.insert("ConnectToConsole".into(), s.rdp.admin_console.into());
            m.insert("UseMultiMonitor".into(), s.rdp.multimon.into());
        }
        VNC_CONNECTION => {}
        _ => return None,
    }
    if let Some(p) = port.filter(|_| is_protocol_block(role)) {
        put_port(&mut m, p);
    }
    Some(encode(&m))
}

/// Uppdaterar bara `Port` i ett befintligt protokollblock (när målets port ändras).
pub fn write_port(existing: &str, p: u16) -> Option<String> {
    let mut m = decode_for_write(existing).filter(|m| m.contains_key("Port"))?;
    put_port(&mut m, p);
    Some(encode(&m))
}

/// Kommandot som körs i stället för skalet. Rockets `RemoteCommand` går till PuTTY som `-m`, som
/// läser kommandot ur en fil (`ButtonEditRemoteCommand_ButtonClick` väljer en `*.txt`-fil): finns
/// filen används dess innehåll, annars texten själv (som RD-PSAPI:s `-RemoteCommand "uptime"`).
pub fn remote_command_text(value: &str) -> Option<String> {
    let v = value.trim();
    if v.is_empty() {
        return None;
    }
    let path = std::path::Path::new(v);
    if path.is_file()
        && let Ok(text) = std::fs::read_to_string(path)
    {
        let t = text.trim_start_matches('\u{feff}').trim_end();
        return (!t.trim().is_empty()).then(|| t.replace("\r\n", "\n"));
    }
    Some(v.to_string())
}

/// Delar en kommandorad i ord (dubbla citattecken grupperar, som Windows kommandorad).
fn split_args(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let (mut quoted, mut any) = (false, false);
    for c in s.chars() {
        match c {
            '"' => {
                quoted = !quoted;
                any = true;
            }
            c if c.is_whitespace() && !quoted => {
                if any || !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
                any = false;
            }
            c => cur.push(c),
        }
    }
    if any || !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// `[bind:]port:host:hostport` (OpenSSH `-L`/`-R`).
fn forward_spec(spec: &str) -> Option<(u16, String, u16)> {
    let parts: Vec<&str> = spec.rsplitn(3, ':').collect();
    let [hostport, host, rest] = parts.as_slice() else { return None };
    let bind = rest.rsplit(':').next()?;
    Some((bind.parse().ok()?, host.trim_matches(['[', ']']).to_string(), hostport.parse().ok()?))
}

/// Tillämpar Rockets `AdditionalArguments` för OpenSSH. Rocket lägger dem efter målet
/// (`OpenSSHClientControl.BuildSshArguments`: `-o StrictHostKeyChecking=accept-new [-p port] [-i nyckel]
/// [användare@]mål <AdditionalArguments>`), och OpenSSH läser flaggor även efter målet; resten är
/// kommandot som körs i stället för skalet. Remotish förstår `-C`, `-t`, `-T`, `-L`, `-R`, `-D`, `-i`,
/// `-l`, `-p` och `-o Compression/Port/User/IdentityFile/RequestTTY`; övriga flaggor returneras (används inte).
pub fn apply_openssh_arguments(s: &mut ConnectionSettings, args: &str) -> Vec<String> {
    use crate::settings::PortForward;
    let words = split_args(args);
    let mut ignored = Vec::new();
    let mut i = 0;
    const WITH_ARG: &str = "BbcDEeFIiJLlmOoPpQRSWw";
    while i < words.len() {
        let w = &words[i];
        if !w.starts_with('-') || w.len() < 2 {
            if s.ssh.remote_command.as_deref().is_none_or(|c| c.trim().is_empty()) {
                s.ssh.remote_command = Some(words[i..].join(" "));
            } else {
                ignored.push(words[i..].join(" "));
            }
            break;
        }
        let flags: Vec<char> = w[1..].chars().collect();
        let mut j = 0;
        while j < flags.len() {
            let f = flags[j];
            if WITH_ARG.contains(f) {
                // Argumentet är resten av ordet eller nästa ord.
                let inline: String = flags[j + 1..].iter().collect();
                let value = if !inline.is_empty() {
                    inline
                } else {
                    i += 1;
                    words.get(i).cloned().unwrap_or_default()
                };
                match f {
                    'L' | 'R' => match forward_spec(&value) {
                        Some((bind_port, host, port)) if f == 'L' => s.port_forwards.push(PortForward::Local { bind_port, host, port }),
                        Some((bind_port, host, port)) => s.port_forwards.push(PortForward::Remote { bind_port, host, port }),
                        None => ignored.push(format!("-{f} {value}")),
                    },
                    'D' => match value.rsplit(':').next().and_then(|p| p.parse().ok()) {
                        Some(bind_port) => s.port_forwards.push(PortForward::Dynamic { bind_port }),
                        None => ignored.push(format!("-D {value}")),
                    },
                    'i' if s.identity_file.is_none() => s.identity_file = Some(value),
                    'l' => s.username = Some(value),
                    'p' => match value.parse() {
                        Ok(p) => s.port = Some(p),
                        Err(_) => ignored.push(format!("-p {value}")),
                    },
                    'o' => {
                        let (k, v) = value.split_once(['=', ' ']).map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_string())).unwrap_or_default();
                        match k.as_str() {
                            "compression" => s.ssh.compression = v.eq_ignore_ascii_case("yes"),
                            "port" => s.port = v.parse().ok().or(s.port),
                            "user" => s.username = Some(v),
                            "identityfile" if s.identity_file.is_none() => s.identity_file = Some(v),
                            "requesttty" => {
                                s.ssh.pseudo_terminal = matches!(v.to_ascii_lowercase().as_str(), "yes" | "force");
                                s.ssh.no_pty = v.eq_ignore_ascii_case("no");
                            }
                            _ => ignored.push(format!("-o {value}")),
                        }
                    }
                    _ => ignored.push(format!("-{f} {value}")),
                }
                break;
            }
            match f {
                'C' => s.ssh.compression = true,
                't' => s.ssh.pseudo_terminal = true,
                'T' => s.ssh.no_pty = true,
                other => ignored.push(format!("-{other}")),
            }
            j += 1;
        }
        i += 1;
    }
    ignored
}

/// En inloggningsuppgift ur Rockets `CredentialProperties`. Lösenordet är krypterat med Rockets nyckel
/// och läses inte; Remotish frågar efter det vid anslutning.
pub fn credential(m: &Map<String, Value>) -> CredentialSettings {
    CredentialSettings {
        username: text(m, "Username").unwrap_or_default(),
        domain: text(m, "Domain"),
        protected_password: None,
        always_prompt: flag(m, "AlwaysPromptForPassword").unwrap_or(false),
        custom1: text(m, "Custom1"),
        custom2: text(m, "Custom2"),
        custom3: text(m, "Custom3"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn b64(s: &str) -> String {
        crate::secret::b64_encode(s.as_bytes())
    }

    /// Rader som Rockets RD-PSAPI skrev (`Set-RDPropertiesConnectionSSHConnection`,
    /// `Set-RDPropertiesConnectionAssignedCreds`, `Set-RDPropertiesConnectionRdpConnection`,
    /// `Set-RDPropertiesCredential`).
    #[test]
    fn decodes_blocks_written_by_rocket() {
        let ssh = b64(r#"{"Port":"2201","Compression":false,"PuTTYSession":"Default Settings","Logfile":"","RemoteCommand":"uptime","PseudoTerminal":false,"LogMode":0}"#);
        let m = decode(&ssh).unwrap();
        let mut s = ConnectionSettings::default();
        apply_block(blocks::SSH_CONNECTION, &m, None, &mut s);
        assert_eq!(s.port, Some(2201));
        assert_eq!(s.ssh.remote_command.as_deref(), Some("uptime"), "körs i stället för skalet (exec)");
        assert!(s.logon_actions.is_empty());
        assert_eq!(s.ssh.putty_session.as_deref(), Some("Default Settings"));
        assert_eq!(s.terminal.log_file, None, "tom loggfil");
        let mut s2 = ConnectionSettings::default();
        apply_block(blocks::SSH_CONNECTION, &m, Some(2222), &mut s2);
        assert_eq!(s2.port, None, "porten i målet går före blockets");

        let cred = b64(r#"{"UseMainCredentials":true,"CredentialsId":"9eea6b6c-06ad-44c2-aeb0-823d629efbc3","SSO":false}"#);
        let mut s = ConnectionSettings { username: Some("x".into()), ..Default::default() };
        apply_block(blocks::CRED_ASSIGNMENT, &decode(&cred).unwrap(), None, &mut s);
        assert_eq!(s.credential_id, Some(Uuid::parse_str("9eea6b6c-06ad-44c2-aeb0-823d629efbc3").unwrap()));
        assert_eq!(s.username, None);
        let none = b64(r#"{"UseMainCredentials":true,"CredentialsId":"00000000-0000-0000-0000-000000000000","SSO":false}"#);
        apply_block(blocks::CRED_ASSIGNMENT, &decode(&none).unwrap(), None, &mut s);
        assert_eq!(s.credential_id, None);

        let rdp = b64(r#"{"Port":3390,"ConnectToConsole":true,"Compression":false,"UseMultiMonitor":false,"ReconnectIfConnectionDroped":true}"#);
        let mut s = ConnectionSettings { protocol: Protocol::Rdp, ..Default::default() };
        apply_block(blocks::RDP_CONNECTION, &decode(&rdp).unwrap(), None, &mut s);
        assert_eq!((s.port, s.rdp.admin_console, s.rdp.multimon), (Some(3390), true, false));

        let c = credential(&decode(&b64(r#"{"Username":"rocketuser","Domain":"CORP","Password":"gC/otU2X","AlwaysPromptForPassword":false,"CryptoVersion":2}"#)).unwrap());
        assert_eq!((c.username.as_str(), c.domain.as_deref(), c.protected_password, c.always_prompt), ("rocketuser", Some("CORP"), None, false));

        let cp = b64(r#"{"Destination":"sshhost","Protocol":3,"Url":"","PreStartAppId":"00000000-0000-0000-0000-000000000000"}"#);
        let base = connection_base(&decode(&cp).unwrap());
        assert_eq!((base.host.as_str(), base.port, base.protocol, base.pre_start_app), ("sshhost", None, Protocol::Ssh, None));
    }

    /// Fälten som Remotish nu använder: SSH-komprimering, pseudoterminal, loggfil, PuTTY-session,
    /// SFTP-startkatalog och nyckelfil, OpenSSH-argument, `SSO` och RDP:s övriga block.
    #[test]
    fn decodes_all_used_fields() {
        let key = "1f0c3c55-1a49-4e43-9a77-6f1f2b1c0d11";
        let mut s = ConnectionSettings::default();
        let ssh = b64(r#"{"Port":"22","Compression":true,"PuTTYSession":"jobb","Logfile":"C:\\loggar\\x.log","RemoteCommand":"C:\\cmd.txt","PseudoTerminal":true,"LogMode":1}"#);
        apply_block(blocks::SSH_CONNECTION, &decode(&ssh).unwrap(), None, &mut s);
        assert!(s.ssh.compression && s.ssh.pseudo_terminal);
        assert_eq!((s.ssh.putty_session.as_deref(), s.terminal.log_file.as_deref(), s.ssh.remote_command.as_deref()), (Some("jobb"), Some("C:\\loggar\\x.log"), Some("C:\\cmd.txt")));
        let sftp = b64(&format!(r#"{{"Port":"2022","InitialPath":"/srv/data","KeyFileId":"{key}"}}"#));
        let mut s = ConnectionSettings::default();
        apply_block(blocks::SFTP_CONNECTION, &decode(&sftp).unwrap(), None, &mut s);
        assert_eq!((s.port, s.ssh.initial_path.as_deref(), s.ssh.key_file_id), (Some(2022), Some("/srv/data"), Some(Uuid::parse_str(key).unwrap())));
        let ossh = b64(r#"{"Port":"22","KeyFileId":"00000000-0000-0000-0000-000000000000","AdditionalArguments":"-C -L 8080:intra:80 uptime","DefaultUsername":"drift"}"#);
        let mut s = ConnectionSettings::default();
        apply_block(blocks::OPENSSH_CONNECTION, &decode(&ossh).unwrap(), None, &mut s);
        assert_eq!((s.ssh.key_file_id, s.ssh.additional_args.as_deref(), s.ssh.default_username.as_deref()), (None, Some("-C -L 8080:intra:80 uptime"), Some("drift")));
        let tel = b64(r#"{"Port":"2323","PuTTYSession":"switchar"}"#);
        let mut s = ConnectionSettings::default();
        apply_block(blocks::TELNET_CONNECTION, &decode(&tel).unwrap(), None, &mut s);
        assert_eq!((s.port, s.ssh.putty_session.as_deref()), (Some(2323), Some("switchar")));
        let sso = b64(r#"{"UseMainCredentials":false,"CredentialsId":"00000000-0000-0000-0000-000000000000","SSO":true}"#);
        apply_block(blocks::CRED_ASSIGNMENT, &decode(&sso).unwrap(), None, &mut s);
        assert!(s.sso);

        let mut r = ConnectionSettings { protocol: Protocol::Rdp, ..Default::default() };
        assert_eq!(aux_roles(Protocol::Rdp).len(), 4);
        apply_aux(blocks::BASE_DISPLAY, &decode(&b64(r#"{"AutoSize":false,"ResolutionX":1280,"ResolutionY":800,"ConnectionPlace":2,"TabColor":""}"#)).unwrap(), &mut r);
        assert_eq!((r.rdp.width, r.rdp.height, r.rdp.fullscreen), (Some(1280), Some(800), false));
        apply_aux(blocks::BASE_DISPLAY, &decode(&b64(r#"{"AutoSize":true,"ResolutionX":800,"ResolutionY":600,"ConnectionPlace":0}"#)).unwrap(), &mut r);
        assert_eq!((r.rdp.width, r.rdp.height, r.rdp.fullscreen), (None, None, true));
        apply_aux(blocks::RDP_EXPERIENCE, &decode(&b64(r#"{"ColorDepth":24,"SmartSizing":true}"#)).unwrap(), &mut r);
        apply_aux(blocks::RDP_RESOURCES, &decode(&b64(r#"{"ClipBoard":false,"Printer":true,"LocalDrives":true,"RdpDrives":[]}"#)).unwrap(), &mut r);
        apply_aux(blocks::RDP_GATEWAY, &decode(&b64(r#"{"UsageType":1,"Servername":"gw.corp"}"#)).unwrap(), &mut r);
        assert_eq!((r.rdp.color_depth, r.rdp.redirect_clipboard, r.rdp.redirect_printers, r.rdp.redirect_drives), (Some(24), false, true, true));
        assert_eq!(r.rdp.gateway.as_deref(), Some("gw.corp"));
        apply_aux(blocks::RDP_GATEWAY, &decode(&b64(r#"{"UsageType":2,"Servername":"gw.corp"}"#)).unwrap(), &mut r);
        assert_eq!(r.rdp.gateway, None, "DoNotUse");

        let k = key_file(&decode(&b64(r#"{"Filename":"","Passphrase":"","Username":"nyckel","PrivateKey":"-----BEGIN OPENSSH PRIVATE KEY-----\nabc\n","PublicKey":""}"#)).unwrap());
        assert_eq!((k.filename, k.passphrase, k.username.as_deref()), (None, None, Some("nyckel")));
        assert!(k.private_key.unwrap().starts_with("-----BEGIN"));
    }

    /// Återskrivning: okända fält bevaras, porten behåller sin typ, nya block får Rockets
    /// standardvärden, äldre XML-block skrivs inte och inga lösenord förekommer.
    #[test]
    fn writes_blocks_in_rockets_format() {
        let existing = b64(r#"{"Port":"2201","Compression":false,"PuTTYSession":"Default Settings","Logfile":"","RemoteCommand":"","PseudoTerminal":false,"LogMode":2,"FramtidaFalt":{"x":1}}"#);
        let mut s = ConnectionSettings { protocol: Protocol::Ssh, ..Default::default() };
        s.ssh.compression = true;
        s.ssh.remote_command = Some("uptime".into());
        s.terminal.log_file = Some("C:\\l.log".into());
        let out = write_block(blocks::SSH_CONNECTION, Some(&existing), &s, Some(2222)).unwrap();
        let m = decode(&out).unwrap();
        assert_eq!(m["Port"], "2222");
        assert_eq!((m["Compression"].as_bool(), m["RemoteCommand"].as_str(), m["LogMode"].as_i64()), (Some(true), Some("uptime"), Some(2)));
        assert_eq!(m["FramtidaFalt"]["x"], 1, "okänt fält bevaras");
        assert_eq!(write_block(blocks::SSH_CONNECTION, Some(&existing), &s, None).map(|d| decode(&d).unwrap()["Port"].clone()), Some(Value::from("2201")));

        let rdp_settings = ConnectionSettings { protocol: Protocol::Rdp, rdp: crate::settings::RdpSettings { admin_console: true, ..Default::default() }, ..Default::default() };
        let m = decode(&write_block(blocks::RDP_CONNECTION, None, &rdp_settings, Some(3390)).unwrap()).unwrap();
        assert_eq!((m["Port"].as_i64(), m["ConnectToConsole"].as_bool(), m["ReconnectIfConnectionDroped"].as_bool()), (Some(3390), Some(true), Some(true)));

        let cred = Uuid::new_v4();
        let old = b64(r#"{"UseMainCredentials":false,"CredentialsId":"00000000-0000-0000-0000-000000000000","SSO":false}"#);
        let m = decode(&write_block(blocks::CRED_ASSIGNMENT, Some(&old), &ConnectionSettings { credential_id: Some(cred), ..Default::default() }, None).unwrap()).unwrap();
        assert_eq!((m["CredentialsId"].as_str(), m["UseMainCredentials"].as_bool()), (Some(cred.to_string().as_str()), Some(false)));
        let m = decode(&write_block(blocks::CONNECTION_PRE_POST_APP, None, &ConnectionSettings { pre_start_app: Some(cred), ..Default::default() }, None).unwrap()).unwrap();
        assert_eq!((m["PreStartAppId"].as_str(), m["PostStartAppId"].as_str(), m["ContinueExitCode"].as_str()), (Some(cred.to_string().as_str()), Some("00000000-0000-0000-0000-000000000000"), Some("")));

        let xml = b64("<SSHConnectionProperties><Port>22</Port></SSHConnectionProperties>");
        assert!(write_block(blocks::SSH_CONNECTION, Some(&xml), &s, None).is_none(), "äldre XML lämnas orört");
        assert!(write_block(blocks::CREDENTIAL_PROPERTIES, None, &s, None).is_none(), "inloggningsuppgifter (lösenord) skrivs aldrig");
        assert_eq!(decode(&write_port(&existing, 2300).unwrap()).unwrap()["Port"], "2300");
        assert!(!String::from_utf8(crate::secret::b64_decode(&out).unwrap()).unwrap().contains("Password"));
    }

    /// RDP:s övriga block, inloggningsuppgiftens användare och nyckelfilens typ (som Rocket).
    #[test]
    fn writes_aux_credential_and_classifies_keys() {
        let mut s = ConnectionSettings { protocol: Protocol::Rdp, ..Default::default() };
        s.rdp.redirect_clipboard = true;
        assert!(write_aux(blocks::BASE_DISPLAY, None, &s).is_none(), "standardvärden: inget nytt block");
        assert!(write_aux(blocks::RDP_RESOURCES, None, &s).is_none());
        assert!(write_aux(blocks::RDP_GATEWAY, None, &s).is_none());
        s.rdp.width = Some(1920);
        s.rdp.height = Some(1080);
        let m = decode(&write_aux(blocks::BASE_DISPLAY, None, &s).unwrap()).unwrap();
        assert_eq!((m["AutoSize"].as_bool(), m["ResolutionX"].as_i64(), m["ConnectionPlace"].as_i64(), m.len()), (Some(false), Some(1920), Some(2), 4), "bara Remotish fält");
        let old = b64(r#"{"AutoSize":false,"ResolutionX":800,"ResolutionY":600,"ConnectionPlace":0,"TrySpan":true}"#);
        s.rdp.width = None;
        let m = decode(&write_aux(blocks::BASE_DISPLAY, Some(&old), &s).unwrap()).unwrap();
        assert_eq!((m["AutoSize"].as_bool(), m["ResolutionX"].as_i64(), m["ConnectionPlace"].as_i64(), m["TrySpan"].as_bool()), (Some(true), Some(800), Some(2), Some(true)));
        let gw = b64(r#"{"UsageType":0,"Servername":"auto","LogonType":3}"#);
        let m = decode(&write_aux(blocks::RDP_GATEWAY, Some(&gw), &s).unwrap()).unwrap();
        assert_eq!(m["UsageType"], 0, "AutoDetect lämnas när Remotish saknar gateway");
        s.rdp.gateway = Some("gw".into());
        let m = decode(&write_aux(blocks::RDP_GATEWAY, Some(&gw), &s).unwrap()).unwrap();
        assert_eq!((m["UsageType"].as_i64(), m["Servername"].as_str(), m["LogonType"].as_i64()), (Some(1), Some("gw"), Some(3)));
        assert!(write_aux(blocks::RDP_EXPERIENCE, Some(&b64("<RDPExperienceProperties/>")), &s).is_none(), "XML lämnas orört");

        let c = CredentialSettings { username: "u".into(), domain: None, protected_password: Some("x".into()), always_prompt: false, ..Default::default() };
        let m = decode(&write_credential(None, &c).unwrap()).unwrap();
        assert_eq!((m["Username"].as_str(), m["Domain"].as_str(), m["AlwaysPromptForPassword"].as_bool(), m.contains_key("Password")), (Some("u"), Some(""), Some(true), false));
        assert!(!m.contains_key("Custom1"), "inga tomma egna fält i ett nytt block");
        let c = CredentialSettings { username: "u".into(), custom2: Some("kostnadsställe 7".into()), ..Default::default() };
        let old = b64(r#"{"Username":"x","Password":"gC/o","Custom1":"gammal","Custom3":"kvar","TwoFaUsage":1}"#);
        let m = decode(&write_credential(Some(&old), &c).unwrap()).unwrap();
        assert_eq!((m["Custom1"].as_str(), m["Custom2"].as_str(), m["Custom3"].as_str(), m["Password"].as_str(), m["TwoFaUsage"].as_i64()), (Some(""), Some("kostnadsställe 7"), Some(""), Some("gC/o"), Some(1)));
        let back = credential(&m);
        assert_eq!((back.custom1, back.custom2.as_deref(), back.custom3), (None, Some("kostnadsställe 7"), None));
        let cp = connection_base(&decode(&b64(r#"{"Destination":"srv","Protocol":0,"IpAddress":"10.0.0.5","MacAddress":"00-11-22-33-44-55","Custom1":"rack 4","Custom2":"","Custom3":"ägare"}"#)).unwrap());
        assert_eq!((cp.ip_address.as_deref(), cp.mac_address.as_deref(), cp.custom_fields()), (Some("10.0.0.5"), Some("00-11-22-33-44-55"), [Some("rack 4"), None, Some("ägare")]));

        assert_eq!(classify_key_text("-----BEGIN OPENSSH PRIVATE KEY-----\n"), Some(KeyText::Private));
        assert_eq!(classify_key_text("PuTTY-User-Key-File-3: ssh-ed25519\n"), Some(KeyText::Private));
        assert_eq!(classify_key_text("ssh-ed25519 AAAAC3 a@b"), Some(KeyText::Public));
        assert_eq!(classify_key_text("---- BEGIN SSH2 PUBLIC KEY ----"), Some(KeyText::Public));
        assert_eq!(classify_key_text("något annat"), Some(KeyText::Private));
        assert_eq!(classify_key_text("  "), None);
    }

    /// FreeRDP:s egna block (`FreeRDP_Experience`, `FreeRDP_Resources`, `FreeRDP_Gateway`), lästa och
    /// skrivna med fältnamnen ur `PlugInFreeRDP.DataObjects` (okända fält bevaras).
    #[test]
    fn freerdp_blocks_like_rocket() {
        assert_eq!(aux_roles(Protocol::FreeRdp), &[blocks::BASE_DISPLAY, blocks::FREERDP_EXPERIENCE, blocks::FREERDP_RESOURCES, blocks::FREERDP_GATEWAY]);
        let mut s = ConnectionSettings { protocol: Protocol::FreeRdp, ..Default::default() };
        apply_aux(blocks::BASE_DISPLAY, &decode(&b64(r#"{"AutoSize":false,"ResolutionX":800,"ResolutionY":600,"ConnectionPlace":2}"#)).unwrap(), &mut s);
        let exp = b64(r#"{"ColorDepth":24,"DynamicResolution":true,"UseCustomResolution":true,"ResolutionWidth":1440,"ResolutionHeight":900,"EnableGfx":true,"GfxCodec":0,"GamingMode":false}"#);
        apply_aux(blocks::FREERDP_EXPERIENCE, &decode(&exp).unwrap(), &mut s);
        assert_eq!((s.rdp.color_depth, s.rdp.width, s.rdp.height), (Some(24), Some(1440), Some(900)), "FreeRDP:s upplösning går före BaseDisplay");
        apply_aux(blocks::FREERDP_EXPERIENCE, &decode(&b64(r#"{"ColorDepth":32,"UseCustomResolution":false,"ResolutionWidth":1920}"#)).unwrap(), &mut s);
        assert_eq!((s.rdp.width, s.rdp.height), (None, None), "utan UseCustomResolution: dynamisk upplösning");
        apply_aux(blocks::FREERDP_RESOURCES, &decode(&b64(r#"{"ClipBoard":false,"Printer":true,"LocalDrives":true,"Sound":true}"#)).unwrap(), &mut s);
        apply_aux(blocks::FREERDP_GATEWAY, &decode(&b64(r#"{"UsageType":1,"Servername":"fgw","BypassRDG":true}"#)).unwrap(), &mut s);
        assert_eq!((s.rdp.redirect_clipboard, s.rdp.redirect_printers, s.rdp.redirect_drives, s.rdp.gateway.as_deref()), (false, true, true, Some("fgw")));

        let mut w = ConnectionSettings { protocol: Protocol::FreeRdp, ..Default::default() };
        w.rdp.redirect_clipboard = true;
        for b in [blocks::FREERDP_EXPERIENCE, blocks::FREERDP_RESOURCES, blocks::FREERDP_GATEWAY] {
            assert!(write_aux(b, None, &w).is_none(), "standardvärden: inget nytt block");
        }
        w.rdp.width = Some(1280);
        w.rdp.height = Some(720);
        let m = decode(&write_aux(blocks::FREERDP_EXPERIENCE, None, &w).unwrap()).unwrap();
        assert_eq!((m["UseCustomResolution"].as_bool(), m["ResolutionWidth"].as_i64(), m["ResolutionHeight"].as_i64(), m.contains_key("ColorDepth")), (Some(true), Some(1280), Some(720), false));
        let old = b64(r#"{"ColorDepth":16,"UseCustomResolution":true,"ResolutionWidth":1024,"ResolutionHeight":768,"GamingMode":true}"#);
        w.rdp.width = None;
        w.rdp.color_depth = Some(24);
        let m = decode(&write_aux(blocks::FREERDP_EXPERIENCE, Some(&old), &w).unwrap()).unwrap();
        assert_eq!((m["ColorDepth"].as_i64(), m["UseCustomResolution"].as_bool(), m["ResolutionWidth"].as_i64(), m["GamingMode"].as_bool()), (Some(24), Some(false), Some(1024), Some(true)));
        w.rdp.gateway = Some("gw2".into());
        w.rdp.redirect_printers = true;
        let m = decode(&write_aux(blocks::FREERDP_GATEWAY, Some(&b64(r#"{"UsageType":2,"Servername":"","UseSharedCreds":true}"#)), &w).unwrap()).unwrap();
        assert_eq!((m["UsageType"].as_i64(), m["Servername"].as_str(), m["UseSharedCreds"].as_bool()), (Some(1), Some("gw2"), Some(true)));
        let m = decode(&write_aux(blocks::FREERDP_RESOURCES, None, &w).unwrap()).unwrap();
        assert_eq!((m["ClipBoard"].as_bool(), m["Printer"].as_bool(), m["LocalDrives"].as_bool()), (Some(true), Some(true), Some(false)));
    }

    #[test]
    fn openssh_arguments_and_remote_command_file() {
        use crate::settings::PortForward;
        let mut s = ConnectionSettings { protocol: Protocol::OpenSsh, username: Some("cred".into()), ..Default::default() };
        let ignored = apply_openssh_arguments(&mut s, r#"-C -L 8080:intra:80 -R0.0.0.0:9000:localhost:22 -D 1080 -o "Compression yes" -A -v -p 2222 -i C:\k.pem uptime -a"#);
        assert!(s.ssh.compression);
        assert_eq!(
            s.port_forwards,
            vec![
                PortForward::Local { bind_port: 8080, host: "intra".into(), port: 80 },
                PortForward::Remote { bind_port: 9000, host: "localhost".into(), port: 22 },
                PortForward::Dynamic { bind_port: 1080 }
            ]
        );
        assert_eq!((s.port, s.identity_file.as_deref(), s.ssh.remote_command.as_deref()), (Some(2222), Some("C:\\k.pem"), Some("uptime -a")));
        assert_eq!(ignored, vec!["-A".to_string(), "-v".to_string()]);
        let mut t = ConnectionSettings::default();
        apply_openssh_arguments(&mut t, "-tT -l root -oRequestTTY=force");
        assert_eq!((t.username.as_deref(), t.ssh.pseudo_terminal), (Some("root"), true));

        assert_eq!(remote_command_text("  uptime "), Some("uptime".into()));
        assert_eq!(remote_command_text(""), None);
        let f = std::env::temp_dir().join(format!("remotish-cmd-{}.txt", Uuid::new_v4().simple()));
        std::fs::write(&f, "\u{feff}echo A\r\necho B\r\n").unwrap();
        assert_eq!(remote_command_text(f.to_str().unwrap()), Some("echo A\necho B".into()), "kommandofilen (PuTTY -m)");
        let _ = std::fs::remove_file(f);
    }

    #[test]
    fn decodes_old_xml_and_destinations() {
        let x = b64("<?xml version=\"1.0\"?><ConnectionProperties xmlns:xsi=\"x\"><Destination>a&amp;b:3390</Destination><Protocol>RDP</Protocol><Tags /></ConnectionProperties>");
        let base = connection_base(&decode(&x).unwrap());
        assert_eq!((base.host.as_str(), base.port, base.protocol), ("a&b", Some(3390), Protocol::Rdp));
        assert_eq!(split_destination("[fe80::1]:2222"), ("fe80::1".to_string(), Some(2222)));
        assert_eq!(split_destination("fe80::1"), ("fe80::1".to_string(), None));
        assert!(decode("inte base64!").is_none());
        assert_eq!(decode(r#"{"Port":"22"}"#).and_then(|m| port(&m, "Port")), Some(22));
    }
}
