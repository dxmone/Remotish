//! Remotish egna inställningsblock.
//!
//! Inställningarna lagras som JSON i ett eget egenskapsblock (`ItemProperties`) med en
//! Remotish-specifik `RolePropertyId`. Rocket-formatet ignorerar okända block, så samma databas
//! kan användas av andra program som läser formatet.

use crate::Protocol;
use serde::{Deserialize, Serialize};
use uuid::{Uuid, uuid};

/// Block med [`ConnectionSettings`] för en anslutning.
pub const REMOTISH_CONNECTION_BLOCK: Uuid = uuid!("5A3C1E2B-7F40-4D2B-9B61-52454D4F5401");
/// Block med [`CredentialSettings`] för en inloggningsuppgift.
pub const REMOTISH_CREDENTIAL_BLOCK: Uuid = uuid!("5A3C1E2B-7F40-4D2B-9B61-52454D4F5402");

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum Parity {
    #[default]
    None,
    Odd,
    Even,
    Mark,
    Space,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum FlowControl {
    #[default]
    None,
    Software,
    Hardware,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SerialSettings {
    pub port: String,
    pub baud_rate: u32,
    pub data_bits: u8,
    pub parity: Parity,
    pub stop_bits: u8,
    pub flow_control: FlowControl,
}

impl Default for SerialSettings {
    fn default() -> Self {
        Self { port: "COM1".into(), baud_rate: 9600, data_bits: 8, parity: Parity::None, stop_bits: 1, flow_control: FlowControl::None }
    }
}

/// Lokal portforward (`-L`), fjärrforward (`-R`) eller dynamisk SOCKS (`-D`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum PortForward {
    Local { bind_port: u16, host: String, port: u16 },
    Remote { bind_port: u16, host: String, port: u16 },
    Dynamic { bind_port: u16 },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TerminalSettings {
    pub emulation: String,
    pub cols: u16,
    pub rows: u16,
    pub scrollback: usize,
    /// Loggfil; `%H` ersätts med värd, `%Y-%M-%D` med datum.
    pub log_file: Option<String>,
    pub log_timestamps: bool,
    pub font_size: f32,
    /// Tangentmappning: tangentkombination (t.ex. "F5", "Ctrl+Alt+K") → text med escape-sekvenser (backslash-r = Enter).
    pub keymap: Vec<(String, String)>,
    // ---- Terminal: utseende ----
    /// Färgschema, t.ex. "Solarized Dark"; `None` = appens tema.
    pub color_scheme: Option<String>,
    /// Typsnitt; `None` = appens monospace.
    pub font_family: Option<String>,
    /// Markörens stil: `block`, `underline` eller `bar`.
    pub cursor_style: Option<String>,
    /// Blinkande markör.
    pub cursor_blink: Option<bool>,
    /// Teckenkodning för fjärrsidan: `UTF-8` (standard),
    /// `ISO-8859-1`, `ISO-8859-15`, `Windows-1252` eller `CP437`.
    pub encoding: Option<String>,
    // ---- Terminal: emulering ----
    /// Svar på ENQ; escape som i knappar.
    pub answerback: Option<String>,
    /// Backsteg skickar `BS` (^H) i stället för `DEL`.
    pub backspace_sends_bs: bool,
    /// Enter skickar CR LF.
    pub new_line_mode: bool,
    /// Lokalt eko av inmatning.
    pub local_echo: bool,
    /// Radbrytning vid högermarginalen; `false` stänger av DECAWM från början.
    pub line_wrap: bool,
    // ---- Terminal: nyckelordsmarkering ----
    /// Nyckelord som markeras i terminalen.
    pub keywords: Vec<Keyword>,
    /// Skiftlägeskänslig matchning av nyckelorden.
    pub keywords_match_case: bool,
    // ---- Terminal: loggfil ----
    /// Skriv över en befintlig loggfil i stället för att lägga till.
    pub log_overwrite: bool,
    /// Rålogg: alla mottagna bytes inklusive escape-sekvenser.
    pub log_raw: bool,
    /// Ny loggfil vid midnatt.
    pub log_new_at_midnight: bool,
    /// Egen text vid anslutning, vid frånkoppling och på varje rad (med
    /// samma variabler som filnamnet och `%e` = radbrytning).
    pub log_on_connect: Option<String>,
    pub log_on_disconnect: Option<String>,
    pub log_each_line: Option<String>,
    /// Logga bara den egna texten.
    pub log_only_custom: bool,
    // ---- Terminal ----
    /// Återanslut automatiskt när anslutningen bryts.
    pub auto_reconnect: bool,
    /// Sekunder mellan återanslutningsförsök; 0 = 5 s.
    pub reconnect_interval: u32,
    /// Skicka text med jämna mellanrum när sessionen är tyst.
    pub anti_idle: Option<String>,
    /// Sekunder mellan anti-idle-sändningar (0 = av).
    pub anti_idle_interval: u32,
    /// Stäng fliken när anslutningen bryts.
    pub close_on_disconnect: bool,
    /// Töm skärmen och bufferten när anslutningen bryts.
    pub clear_on_disconnect: bool,
    // ---- Terminal: avancerad emulering och lägen (remotish-term::emulation) ----
    /// Ljudsignal när servern skickar BEL (på som standard).
    pub bell_audible: bool,
    /// Fönstret blinkar när servern skickar BEL.
    pub bell_visual: bool,
    /// Text som visas i stället för ett tabbtecken.
    pub tab_display: Option<String>,
    /// Ignorera den åttonde biten i mottagna bytes.
    pub strip_8th_bit: bool,
    /// Lägesväxlingar som servern får göra.
    pub mode_switch: ModeSwitch,
}

/// Lägesväxlingar: vilka lägesväxlingar från servern som tolkas.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ModeSwitch {
    /// "Enable 80/132 column switching" (DECCOLM).
    pub columns_132: bool,
    /// "Enable cursor key mode switching" (DECCKM).
    pub cursor_keys: bool,
    /// "Enable keypad mode switching" (DECKPAM/DECKPNM).
    pub keypad: bool,
    /// "Enable line wrap mode switching" (DECAWM).
    pub line_wrap: bool,
    /// "Enable alternate screen switching".
    pub alt_screen: bool,
}

impl Default for ModeSwitch {
    fn default() -> Self {
        Self { columns_132: true, cursor_keys: true, keypad: true, line_wrap: true, alt_screen: true }
    }
}

/// Ett nyckelord i nyckelordsmarkeringen.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Keyword {
    /// Ordet eller det reguljära uttrycket (ECMAScript).
    pub text: String,
    pub regex: bool,
    /// Färg (CSS-färg, t.ex. `#ff5555`); `None` = standardmarkering.
    pub color: Option<String>,
}

impl Default for TerminalSettings {
    fn default() -> Self {
        Self {
            emulation: "xterm-256color".into(),
            cols: 80,
            rows: 24,
            scrollback: 10_000,
            log_file: None,
            log_timestamps: true,
            font_size: 14.0,
            keymap: Vec::new(),
            color_scheme: None,
            font_family: None,
            cursor_style: None,
            cursor_blink: None,
            encoding: None,
            answerback: None,
            backspace_sends_bs: false,
            new_line_mode: false,
            local_echo: false,
            line_wrap: true,
            keywords: Vec::new(),
            keywords_match_case: false,
            log_overwrite: false,
            log_raw: false,
            log_new_at_midnight: false,
            log_on_connect: None,
            log_on_disconnect: None,
            log_each_line: None,
            log_only_custom: false,
            auto_reconnect: false,
            reconnect_interval: 0,
            anti_idle: None,
            anti_idle_interval: 0,
            close_on_disconnect: false,
            clear_on_disconnect: false,
            bell_audible: true,
            bell_visual: false,
            tab_display: None,
            strip_8th_bit: false,
            mode_switch: ModeSwitch::default(),
        }
    }
}

/// Proxy/brandvägg för anslutningen (SOCKS4, SOCKS5, HTTP CONNECT).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct ProxySettings {
    /// `socks4`, `socks5` eller `http`.
    pub kind: String,
    pub host: String,
    pub port: u16,
    /// Användarnamn (SOCKS4-användar-id, SOCKS5- och HTTP-inloggning).
    pub username: Option<String>,
    /// Lösenord för SOCKS5/HTTP, DPAPI-skyddat (base64) som inloggningsuppgifter.
    pub protected_password: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct RdpSettings {
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub fullscreen: bool,
    pub multimon: bool,
    pub admin_console: bool,
    pub redirect_clipboard: bool,
    pub redirect_drives: bool,
    pub redirect_printers: bool,
    /// Öppna i Windows egen klient (mstsc) i eget fönster i stället för i en flik.
    pub external_client: bool,
    pub gateway: Option<String>,
    /// Färgdjup i bitar per bildpunkt (Rockets `RDP_Experience.ColorDepth`); skrivs i `.rdp`-filen.
    pub color_depth: Option<u8>,
}

/// SSH-inställningar som motsvarar Rockets `SSH_Connection`, `OpenSSH_Connection` och
/// `SFTP_Connection` (se `remotish_core::rocket_native`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct SshSettings {
    /// zlib-komprimering (PuTTY `-C`, OpenSSH `-C`).
    pub compression: bool,
    /// Kommando som körs i stället för skalet (exec-kanal). Rockets `RemoteCommand` är, som PuTTY:s
    /// `-m`, en fil med kommandot; finns filen läses kommandot ur den, annars används texten.
    pub remote_command: Option<String>,
    /// Begär alltid en pseudoterminal (PuTTY `-t`).
    pub pseudo_terminal: bool,
    /// Sparad PuTTY-session som ger standardvärden (`HKCU\Software\SimonTatham\PuTTY\Sessions`).
    pub putty_session: Option<String>,
    /// Nyckelfil (ett `KeyFile`-objekt i trädet).
    pub key_file_id: Option<Uuid>,
    /// Extra argument till OpenSSH (efter målet): flaggor och kommando.
    pub additional_args: Option<String>,
    /// Användarnamn när inloggningsuppgiften saknar ett (OpenSSH:s `DefaultUsername`).
    pub default_username: Option<String>,
    /// Startkatalog i SFTP-fliken.
    pub initial_path: Option<String>,
    /// Ingen pseudoterminal (PuTTY-sessionens "Don't allocate a pseudo-terminal"); sätts vid
    /// anslutning och sparas inte.
    #[serde(skip)]
    pub no_pty: bool,
    // ---- SSH2 och avancerade SSH2-inställningar ----
    /// Vidarebefordra X11.
    pub x11_forwarding: bool,
    /// Lokal X-server, `värd:skärm`; `None` = `localhost:0`.
    pub x11_display: Option<String>,
    /// Logga in med nycklar i SSH-agenten (Pageant eller OpenSSH-agenten).
    pub agent_auth: bool,
    /// Vidarebefordra agenten till servern.
    pub agent_forwarding: bool,
    /// Tillåtna algoritmer i önskad ordning (chiffer, MAC, nyckelutbyte och
    /// värdnyckelalgoritmer); tomma listor = standard.
    pub ciphers: Vec<String>,
    pub macs: Vec<String>,
    pub kex: Vec<String>,
    pub host_key_algorithms: Vec<String>,
    /// Lyssna på den här adressen för lokala och dynamiska portforwards ("tillåt
    /// anslutningar från andra datorer" = `0.0.0.0`); `None` = `127.0.0.1`.
    pub forward_bind_address: Option<String>,
    /// Begär inget skal, bara portforward.
    pub no_shell: bool,
    /// Sekunder mellan SSH-keepalive; 0 = 30 s.
    pub keepalive_interval: u32,
    /// Filter för lokala och dynamiska forwards: poster
    /// `allow|deny,adress[/mask],port` åtskilda av blanksteg; första träffen gäller och ingen träff
    /// nekar. `None` = inget filter (alla som når lyssnaradressen släpps in).
    pub forward_filter: Option<String>,
    /// Filter för fjärrforwards (adressen som anslöt till servern).
    pub reverse_forward_filter: Option<String>,
    /// Program som startas när en lokal forward börjar lyssna (program och
    /// argument i forwardens inställningar), kopplat till forwardens lokala port.
    pub forward_applications: Vec<ForwardApplication>,
    /// PKCS #11-leverantörens DLL för inloggning med nyckel på smartkort/token/HSM; PIN frågas vid anslutning.
    pub pkcs11_provider: Option<String>,
    /// Använd certifikat i Windows personliga certifikatarkiv (CAPI/CNG `CurrentUser\My`) som rå SSH2-nyckel
    /// (`capi::rawkey::my`).
    pub capi_store: bool,
    /// Välj en enda nyckel/ett certifikat: etikett eller
    /// CKA_ID (hex) på PKCS #11-token, tumavtryck (SHA-1, hex) eller del av ämnesnamnet i CAPI. Tomt = prova alla.
    pub key_selector: Option<String>,
    /// Skicka certifikatet (X.509, RFC 6187 eller `x509v3-sign-rsa`) i stället för den råa nyckeln
    /// ("använd certifikatet som rå SSH2-nyckel" avstängt); den råa nyckeln provas sedan.
    pub x509: bool,
    /// CA-certifikat (PEM) som serverns X.509-värdcertifikat (`x509v3-*`) ska vara utfärdat av; med en
    /// CA (här eller globalt i inställningarna) erbjuds X.509-värdnycklar och kedjan kontrolleras.
    pub host_ca_file: Option<String>,
    // ---- GSSAPI (inloggningsmetoden "GSSAPI" och dess inställningar) ----
    /// Logga in med GSSAPI/Kerberos (`gssapi-with-mic`, RFC 4462).
    pub gssapi: bool,
    /// GSSAPI-leverantör: `None`/`auto` = Windows SSPI ("MS Kerberos") och, om det
    /// misslyckas och en KDC angetts, den inbyggda Kerberos-klienten; `sspi` = bara Windows SSPI;
    /// `builtin` = bara den inbyggda Kerberos-klienten (sspi-rs, för datorer utanför domänen).
    pub gssapi_method: Option<String>,
    /// Delegering: `full`, `limited` eller `None`/`none`.
    pub gssapi_delegation: Option<String>,
    /// Manuell SPN, med `$(HOST)` och `$(PORT)`; `None` = `host@$(HOST)`.
    pub gssapi_spn: Option<String>,
    /// Kerberos-principal (`användare@REALM`) som loggar in med sessionens lösenord; `None` = den inloggade
    /// Windows-användarens biljetter (SSPI).
    pub gssapi_principal: Option<String>,
    /// KDC för den inbyggda Kerberos-klienten (`värd[:port]`, `tcp://värd:port` eller `udp://värd:port`).
    pub gssapi_kdc: Option<String>,
    /// Kerberos-nyckelutbyte (`gss-*-toWM5Slw5Ew8Mqkay+al2g==`, RFC 4462 2) och inloggningen `gssapi-keyex`
    /// (Kerberos-algoritmerna i listan över nyckelutbyten).
    pub gssapi_keyex: bool,
}

/// Program som startas med en lokal portforward.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct ForwardApplication {
    /// Den lokala porten för forwarden som programmet hör till.
    pub port: u16,
    pub application: String,
    pub arguments: Option<String>,
}

/// Fullständiga inställningar för en anslutning. Innehåller aldrig lösenord;
/// de ligger i ett länkat [`CredentialSettings`]-objekt.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ConnectionSettings {
    pub protocol: Protocol,
    pub host: String,
    pub port: Option<u16>,
    pub username: Option<String>,
    pub domain: Option<String>,
    /// Länkad inloggningsuppgift (ett `Credential`-objekt i trädet).
    pub credential_id: Option<Uuid>,
    /// Logga in med den inloggade Windows-användaren (Rockets `CredAssignment.SSO`, används för RDP).
    pub sso: bool,
    pub identity_file: Option<String>,
    /// Hopp-värd: id för en annan SSH-anslutning.
    pub jump_host: Option<Uuid>,
    pub port_forwards: Vec<PortForward>,
    pub terminal: TerminalSettings,
    pub serial: SerialSettings,
    pub shell_path: Option<String>,
    pub shell_args: Vec<String>,
    pub rdp: RdpSettings,
    pub ssh: SshSettings,
    pub url: Option<String>,
    /// Rockets `ConnectionProperties.IpAddress`: variabeln `%IpAddress%` och "Anslut till IP-adress".
    /// Hör till målet (alltid gemensamt).
    pub ip_address: Option<String>,
    /// Rockets `ConnectionProperties.MacAddress`: `%MacAddress%` och Wake-on-LAN
    /// (`WindowsShutdownRestartHelper.OnWakeOnLan`).
    pub mac_address: Option<String>,
    /// Egna fält, lagrade i `ConnectionProperties.Custom1–3` (`%Custom1%`–`%Custom3%`).
    pub custom1: Option<String>,
    pub custom2: Option<String>,
    pub custom3: Option<String>,
    /// Externt program före och efter anslutning (`PreStartAppId`/`PostStartAppId` i formatet).
    pub pre_start_app: Option<Uuid>,
    pub post_start_app: Option<Uuid>,
    /// Kommandon att skicka efter inloggning (expect/send-par).
    pub logon_actions: Vec<(String, String)>,
    /// Rocket-formatmiljöer: inloggningsuppgiften som bär användarnamnet när anslutningen har
    /// användare/domän direkt i Remotish utan länkad inloggningsuppgift. Formatets `CredAssignment`
    /// har inget användarfält, så användaren måste ligga i en egen inloggningsuppgift; Remotish
    /// skriver dess id i `CredAssignment.CredentialsId`. Sparas inte
    /// i Remotish block (sätts när anslutningen sparas).
    #[serde(skip)]
    pub rocket_inline_credential: Option<Uuid>,
    /// Proxy för anslutningen; gäller SSH, Telnet, Raw och Rlogin.
    pub proxy: Option<ProxySettings>,
    /// Övriga inloggningsåtgärder (initial vagnretur, dolda svar, inloggningsskript).
    pub logon: LogonOptions,
    /// Certifikatkontroll för Telnet/TLS: `standard` (tomt),
    /// `manual` (fråga om certifikat som inte godkänns) eller `disabled`.
    pub tls_validation: Option<String>,
    /// Telnet "Will LFLOW" (RFC 1372, lokal flödeskontroll); `None` = på.
    pub telnet_lflow: Option<bool>,
    /// Telnet "Enable NTLM authentication" (RFC 2941/MS-TNAP); `None` = på.
    pub telnet_ntlm: Option<bool>,
}

/// Inloggningsåtgärder utöver Expect/Send-paren i
/// [`ConnectionSettings::logon_actions`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct LogonOptions {
    /// Skicka en vagnretur innan inloggningsåtgärderna börjar ("Send initial carriage return").
    pub initial_cr: bool,
    /// "Hide" per rad i `logon_actions` (samma index): svaret visas som asterisker.
    pub hide: Vec<bool>,
    /// Skript som körs när anslutningen öppnats, efter inloggningsåtgärderna ("Logon script").
    pub script: Option<String>,
    /// Argument till inloggningsskriptet ("Arguments").
    pub script_args: Option<String>,
}

impl Default for ConnectionSettings {
    fn default() -> Self {
        Self {
            protocol: Protocol::Ssh,
            host: String::new(),
            port: None,
            username: None,
            domain: None,
            credential_id: None,
            sso: false,
            identity_file: None,
            jump_host: None,
            port_forwards: Vec::new(),
            terminal: TerminalSettings::default(),
            serial: SerialSettings::default(),
            shell_path: None,
            shell_args: Vec::new(),
            rdp: RdpSettings::default(),
            ssh: SshSettings::default(),
            url: None,
            ip_address: None,
            mac_address: None,
            custom1: None,
            custom2: None,
            custom3: None,
            pre_start_app: None,
            post_start_app: None,
            logon_actions: Vec::new(),
            rocket_inline_credential: None,
            proxy: None,
            logon: LogonOptions::default(),
            tls_validation: None,
            telnet_lflow: None,
            telnet_ntlm: None,
        }
    }
}

impl ConnectionSettings {
    pub fn effective_port(&self) -> Option<u16> {
        self.port.or_else(|| self.protocol.default_port())
    }

    /// De egna fälten (`Custom1–3`) i ordning.
    pub fn custom_fields(&self) -> [Option<&str>; 3] {
        [self.custom1.as_deref(), self.custom2.as_deref(), self.custom3.as_deref()]
    }

    pub fn summary(&self) -> crate::ConnectionSummary {
        crate::ConnectionSummary {
            protocol: Some(self.protocol),
            host: Some(self.host.clone()).filter(|h| !h.is_empty()),
            port: self.port,
            username: self.username.clone(),
            domain: self.domain.clone(),
            url: self.url.clone(),
            pre_start_app: self.pre_start_app,
            post_start_app: self.post_start_app,
        }
    }
}

/// Inloggningsuppgift. Lösenordet är skyddat med Windows DPAPI för den inloggade användaren.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct CredentialSettings {
    pub username: String,
    pub domain: Option<String>,
    /// DPAPI-skyddat lösenord, base64.
    pub protected_password: Option<String>,
    pub always_prompt: bool,
    /// Egna fält på inloggningsuppgiften (`CredentialsProperties.Custom1–3`,
    /// variablerna `%CustomCred1%`–`%CustomCred3%`).
    pub custom1: Option<String>,
    pub custom2: Option<String>,
    pub custom3: Option<String>,
}

/// Tolkar snabbanslutningstext: `[protokoll://][användare@]värd[:port]`.
/// Utan protokoll väljs SSH. `COM3` tolkas som seriell port.
pub fn parse_quick_connect(input: &str) -> Option<ConnectionSettings> {
    let input = input.trim();
    if input.is_empty() {
        return None;
    }
    let mut s = ConnectionSettings::default();

    // Lokalt skal: `cmd`, `powershell`, `pwsh`, `wsl` eller `local:<program> [argument]`.
    let lower = input.to_ascii_lowercase();
    let local = match lower.as_str() {
        "cmd" | "cmd.exe" | "powershell" | "powershell.exe" | "pwsh" | "pwsh.exe" | "wsl" | "wsl.exe" => Some(input),
        _ => lower.starts_with("local:").then(|| input[6..].trim()),
    };
    if let Some(cmdline) = local.filter(|c| !c.is_empty()) {
        let mut parts = cmdline.split_whitespace();
        s.protocol = Protocol::LocalShell;
        s.shell_path = parts.next().map(str::to_string);
        s.shell_args = parts.map(str::to_string).collect();
        s.host = "localhost".into();
        return Some(s);
    }

    let upper = input.to_ascii_uppercase();
    if upper.starts_with("COM") && upper[3..].chars().all(|c| c.is_ascii_digit()) && upper.len() > 3 {
        s.protocol = Protocol::Serial;
        s.serial.port = upper;
        return Some(s);
    }

    let rest = match input.split_once("://") {
        Some((scheme, rest)) => {
            s.protocol = match scheme.to_ascii_lowercase().as_str() {
                "ssh" => Protocol::Ssh,
                "sftp" => Protocol::Sftp,
                "telnet" => Protocol::Telnet,
                "rdp" => Protocol::Rdp,
                "vnc" => Protocol::Vnc,
                "http" | "https" => {
                    s.protocol = Protocol::Http;
                    s.url = Some(input.to_string());
                    s.host = rest.split(['/', ':']).next().unwrap_or_default().to_string();
                    return Some(s);
                }
                "raw" => Protocol::Raw,
                _ => return None,
            };
            rest
        }
        None => input,
    };
    let rest = rest.trim_end_matches('/');
    let (user, hostport) = match rest.rsplit_once('@') {
        Some((u, h)) => (Some(u.to_string()), h),
        None => (None, rest),
    };
    let (host, port) = if let Some(inner) = hostport.strip_prefix('[') {
        let (h, tail) = inner.split_once(']')?;
        (h.to_string(), tail.strip_prefix(':').map(|p| p.parse::<u16>()).transpose().ok()?)
    } else {
        match hostport.rsplit_once(':') {
            Some((h, p)) if !h.contains(':') => (h.to_string(), Some(p.parse::<u16>().ok()?)),
            _ => (hostport.to_string(), None),
        }
    };
    if host.is_empty() {
        return None;
    }
    if let Some(u) = &user
        && let Some((d, name)) = u.split_once('\\')
    {
        s.domain = Some(d.to_string());
        s.username = Some(name.to_string());
    } else {
        s.username = user;
    }
    s.host = host;
    s.port = port;
    Some(s)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quick_connect_variants() {
        let s = parse_quick_connect("admin@router01:2222").unwrap();
        assert_eq!((s.protocol, s.host.as_str(), s.port, s.username.as_deref()), (Protocol::Ssh, "router01", Some(2222), Some("admin")));
        let s = parse_quick_connect("rdp://EXAMPLE\\thomas@srv01").unwrap();
        assert_eq!((s.protocol, s.domain.as_deref(), s.username.as_deref()), (Protocol::Rdp, Some("EXAMPLE"), Some("thomas")));
        let s = parse_quick_connect("telnet://[fe80::1]:23").unwrap();
        assert_eq!((s.protocol, s.host.as_str(), s.port), (Protocol::Telnet, "fe80::1", Some(23)));
        let s = parse_quick_connect("com3").unwrap();
        assert_eq!((s.protocol, s.serial.port.as_str()), (Protocol::Serial, "COM3"));
        let s = parse_quick_connect("https://intranet.local/app").unwrap();
        assert_eq!((s.protocol, s.host.as_str()), (Protocol::Http, "intranet.local"));
        assert!(parse_quick_connect("").is_none());
        assert!(parse_quick_connect("host:notaport").is_none());
        assert!(parse_quick_connect("gopher://x").is_none());
    }

    #[test]
    fn settings_json_roundtrip_with_defaults() {
        let s: ConnectionSettings = serde_json::from_str(r#"{"protocol":"Telnet","host":"sw01"}"#).unwrap();
        assert_eq!(s.protocol, Protocol::Telnet);
        assert_eq!(s.effective_port(), Some(23));
        assert_eq!(s.terminal.cols, 80);
        let back: ConnectionSettings = serde_json::from_str(&serde_json::to_string(&s).unwrap()).unwrap();
        assert_eq!(back, s);
    }
}

#[cfg(test)]
mod quick_local_tests {
    use super::*;

    #[test]
    fn quick_connect_local_shells() {
        let s = parse_quick_connect("cmd").unwrap();
        assert_eq!((s.protocol, s.shell_path.as_deref()), (Protocol::LocalShell, Some("cmd")));
        let s = parse_quick_connect("PowerShell").unwrap();
        assert_eq!(s.shell_path.as_deref(), Some("PowerShell"));
        let s = parse_quick_connect("local:wsl -d Ubuntu").unwrap();
        assert_eq!((s.shell_path.as_deref(), s.shell_args.clone()), (Some("wsl"), vec!["-d".to_string(), "Ubuntu".to_string()]));
        assert_eq!(parse_quick_connect("cmdserver").unwrap().protocol, Protocol::Ssh, "värdnamn som börjar på cmd är inte lokala");
    }
}
