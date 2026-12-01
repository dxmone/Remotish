//! Externa program ("Ext. Applications"), lagrade i det kompatibla miljöformatet så att de delas
//! med andra program som använder samma miljö:
//!
//! - nodtyp `Application` under rotmappen `Ext. Applications`
//! - block `ExtAppProperties` (`B7B483E8-7407-4A28-8B67-E72CF57AD7BC`) = base64(JSON) med fälten
//!   nedan (Rocket-formatets fältnamn och standardvärden)
//! - en anslutning pekar på program via `PreStartAppId`/`PostStartAppId` i `ConnectionProperties`
//!
//! Argument kan innehålla variabler, t.ex. `%ComputerName%` (se [`expand_variables`]).

use crate::secret::{b64_decode, b64_encode};
use crate::{ConnectionSettings, Error, Item, NodeType, PropertyBlock, Result, Snapshot, ids};
use serde::{Deserialize, Serialize};
use uuid::{Uuid, uuid};

pub const EXTAPP_BLOCK: Uuid = uuid!("B7B483E8-7407-4A28-8B67-E72CF57AD7BC");

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct ExtAppSettings {
    pub filename: String,
    pub working_dir: String,
    pub arguments: String,
    pub std_in: String,
    pub wait_for_exit: bool,
    pub try_to_integrate: bool,
    pub start_as_shell_process: bool,
    /// Sekunder.
    pub max_wait_time_exit: u32,
    pub min_wait_time_integrate: u32,
    pub max_wait_time_integrate: u32,
    pub title: String,
}

impl Default for ExtAppSettings {
    fn default() -> Self {
        Self {
            filename: String::new(),
            working_dir: String::new(),
            arguments: String::new(),
            std_in: String::new(),
            wait_for_exit: false,
            try_to_integrate: false,
            start_as_shell_process: false,
            max_wait_time_exit: 15,
            min_wait_time_integrate: 0,
            max_wait_time_integrate: 15,
            title: String::new(),
        }
    }
}

/// Avkodar blockdata (base64-JSON, eller ren JSON).
fn decode(data: &str) -> Option<String> {
    let t = data.trim();
    if t.starts_with('{') {
        return Some(t.to_string());
    }
    b64_decode(t).ok().and_then(|b| String::from_utf8(b).ok())
}

/// Kontext för variabler i argument.
pub struct VariableContext<'a> {
    pub name: &'a str,
    pub description: &'a str,
    pub external_id: &'a str,
    pub settings: Option<&'a ConnectionSettings>,
    pub password: Option<&'a str>,
    /// Miljöns egna variabler (`%CUSTOM_NAMN%`).
    pub custom: Option<&'a std::collections::BTreeMap<String, String>>,
}

/// Värden för variabler som kräver mer än anslutningens inställningar: mappen ovanför
/// (`%ConnectionFolderName%`, `%ConnectionFolderDescription%`) och den kopplade inloggningsuppgiftens
/// beskrivning (`%CredentialsDescription%`) och egna fält (`%CustomCred1%`–`%CustomCred3%`,
/// `CredentialsProperties.Custom1–3`).
#[derive(Debug, Clone, Default)]
pub struct ExtraVariables {
    pub folder_name: String,
    pub folder_description: String,
    pub credentials_description: String,
    pub credential_custom: [String; 3],
}

/// Ersätter variabler (skiftlägesokänsligt). Okända variabler lämnas orörda.
/// `%Password%` ersätts bara om ett lösenord finns.
pub fn expand_variables(text: &str, ctx: &VariableContext) -> String {
    expand_variables_with(text, ctx, &ExtraVariables::default())
}

/// Som [`expand_variables`], med alla variabler (skiftlägesokänslig ersättning): `%Name%`, `%ComputerName%` och `%Destination%` (målet),
/// `%IpAddress%`, `%Protocol%`, `%ExternalId%`, `%Port%` och portarna per protokoll (`%RdpPort%`,
/// `%IcaPort%`, `%VncPort%`, `%SshPort%`, `%TelnetPort%`, `%ExtAppPort%`), `%Username%`, `%Password%`,
/// `%Domain%`, `%CredentialsDescription%`, `%WindowsUsername%`/`%WindowsDomain%` (den inloggade
/// Windows-användaren), `%LocalUsername%`, `%LocalDomain%`, `%LocalComputerName%`, `%Description%`,
/// `%MacAddress%`, `%WebUrl%`, `%Custom1–3%`, `%CustomCred1–3%`, `%ConnectionFolderName%`,
/// `%ConnectionFolderDescription%` och miljöns `%CUSTOM_NAMN%`. `%IpAddress%`, `%MacAddress%` och
/// `%Custom1–3%` kommer från anslutningens `ConnectionProperties.IpAddress`/`MacAddress`/`Custom1–3`
/// och `%CustomCred1–3%` från inloggningsuppgiftens `CredentialsProperties.Custom1–3`; tomma fält blir
/// tomma.
pub fn expand_variables_with(text: &str, ctx: &VariableContext, extra: &ExtraVariables) -> String {
    let s = ctx.settings;
    let port = s.and_then(|s| s.effective_port()).map(|p| p.to_string()).unwrap_or_default();
    let port_for = |p: crate::Protocol| s.filter(|s| s.protocol == p).and_then(|s| s.effective_port()).map(|p| p.to_string()).unwrap_or_default();
    let value = |name: &str| -> Option<String> {
        Some(match name.to_ascii_lowercase().as_str() {
            "computername" | "destination" => s.map(|s| s.host.clone()).unwrap_or_default(),
            "name" => ctx.name.to_string(),
            "description" => ctx.description.to_string(),
            "externalid" => ctx.external_id.to_string(),
            "username" => s.and_then(|s| s.username.clone()).unwrap_or_default(),
            "domain" => s.and_then(|s| s.domain.clone()).unwrap_or_default(),
            "port" => port.clone(),
            "protocol" => s.map(|s| s.protocol.label().to_string()).unwrap_or_default(),
            "weburl" => s.and_then(|s| s.url.clone()).unwrap_or_default(),
            "rdpport" => port_for(crate::Protocol::Rdp),
            "sshport" => port_for(crate::Protocol::Ssh),
            "telnetport" => port_for(crate::Protocol::Telnet),
            "vncport" => port_for(crate::Protocol::Vnc),
            "httpport" => port_for(crate::Protocol::Http),
            "icaport" => port_for(crate::Protocol::Ica),
            "extappport" => port_for(crate::Protocol::ExtApp),
            "ipaddress" => s.and_then(|s| s.ip_address.clone()).unwrap_or_default(),
            "macaddress" => s.and_then(|s| s.mac_address.clone()).unwrap_or_default(),
            "custom1" => s.and_then(|s| s.custom1.clone()).unwrap_or_default(),
            "custom2" => s.and_then(|s| s.custom2.clone()).unwrap_or_default(),
            "custom3" => s.and_then(|s| s.custom3.clone()).unwrap_or_default(),
            "customcred1" => extra.credential_custom[0].clone(),
            "customcred2" => extra.credential_custom[1].clone(),
            "customcred3" => extra.credential_custom[2].clone(),
            "connectionfoldername" => extra.folder_name.clone(),
            "connectionfolderdescription" => extra.folder_description.clone(),
            "credentialsdescription" => extra.credentials_description.clone(),
            // `WindowsIdentity.GetCurrent().Name` delat i domän och användare.
            "windowsusername" => std::env::var("USERNAME").unwrap_or_default(),
            "windowsdomain" => std::env::var("USERDOMAIN").unwrap_or_default(),
            "localcomputername" => std::env::var("COMPUTERNAME").unwrap_or_default(),
            "localdomain" => std::env::var("USERDOMAIN").unwrap_or_default(),
            "localusername" => std::env::var("USERNAME").unwrap_or_default(),
            "password" => ctx.password?.to_string(),
            n if n.starts_with("custom_") => ctx.custom?.iter().find(|(k, _)| k.eq_ignore_ascii_case(&name[7..])).map(|(_, v)| v.clone())?,
            _ => return None,
        })
    };
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find('%') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        match after.find('%') {
            Some(end) => {
                let name = &after[..end];
                match value(name).filter(|_| !name.is_empty() && !name.contains(' ')) {
                    Some(v) => {
                        out.push_str(&v);
                        rest = &after[end + 1..];
                    }
                    None => {
                        out.push('%');
                        rest = after;
                    }
                }
            }
            None => {
                out.push_str(&rest[start..]);
                rest = "";
            }
        }
    }
    out.push_str(rest);
    out
}

impl Snapshot {
    pub fn ext_app_settings(&self, id: Uuid) -> Option<ExtAppSettings> {
        let block = self.properties.iter().find(|p| p.item_id == id && p.role_property_id == EXTAPP_BLOCK)?;
        serde_json::from_str(&decode(&block.data)?).ok()
    }

    pub fn set_ext_app_settings(&mut self, id: Uuid, s: &ExtAppSettings) -> Result<()> {
        if self.item(id).is_none() {
            return Err(Error::Invalid("objektet finns inte".into()));
        }
        let json = serde_json::to_string(s).map_err(|e| Error::Invalid(e.to_string()))?;
        let block = PropertyBlock { item_id: id, user_id: Uuid::nil(), role_property_id: EXTAPP_BLOCK, data: b64_encode(json.as_bytes()) };
        match self.properties.iter_mut().find(|p| p.item_id == id && p.user_id.is_nil() && p.role_property_id == EXTAPP_BLOCK) {
            Some(existing) => *existing = block.clone(),
            None => self.properties.push(block.clone()),
        }
        self.changes.push(crate::Change::UpsertProperty(block));
        Ok(())
    }

    /// Skapar ett externt program under `parent` (en mapp under Ext. Applications).
    pub fn add_application(&mut self, parent: Uuid, text: &str, s: &ExtAppSettings) -> Result<Uuid> {
        let p = self.item(parent).ok_or_else(|| Error::Invalid("föräldern finns inte".into()))?;
        if p.node_type != NodeType::FolderApplications {
            return Err(Error::Invalid("program skapas under Ext. Applications".into()));
        }
        let item = Item {
            id: Uuid::new_v4(),
            parent_id: parent,
            user_id: Uuid::nil(),
            node_type: NodeType::Application,
            text: text.chars().take(100).collect(),
            description: None,
            image_id: None,
            external_id: None,
            private: false,
        };
        let id = item.id;
        self.items.push(item.clone());
        self.changes.push(crate::Change::UpsertItem(item));
        self.set_ext_app_settings(id, s)?;
        Ok(id)
    }

    /// Alla externa program (för val i egenskapsdialogen).
    pub fn applications(&self) -> Vec<&Item> {
        let mut v: Vec<&Item> = self.items.iter().filter(|i| i.node_type == NodeType::Application).collect();
        v.sort_by_key(|i| i.text.to_lowercase());
        v
    }
}

/// Startar ett externt program med expanderade argument. Väntar om `WaitForExit` är satt
/// (högst `MaxWaitTimeExit` sekunder). Returnerar processens avslutskod om den väntades in.
pub fn launch(s: &ExtAppSettings, ctx: &VariableContext) -> std::io::Result<Option<i32>> {
    launch_with(s, ctx, &ExtraVariables::default())
}

/// Som [`launch`], med variablerna som kräver mer än anslutningens inställningar (mappen,
/// inloggningsuppgiftens beskrivning och egna fält, se [`ExtraVariables`]).
pub fn launch_with(s: &ExtAppSettings, ctx: &VariableContext, extra: &ExtraVariables) -> std::io::Result<Option<i32>> {
    let expand_variables = |t: &str, ctx: &VariableContext| expand_variables_with(t, ctx, extra);
    let args = expand_variables(&s.arguments, ctx);
    let mut cmd = std::process::Command::new(expand_variables(&s.filename, ctx));
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        if !args.is_empty() {
            cmd.raw_arg(&args);
        }
        // Helhetstesterna (REMOTISH_BACKGROUND_WINDOW=1) startar konsolprogram utan fönster så att
        // de inte hamnar framför användarens fönster. Vanliga körningar visar programmet som vanligt.
        if std::env::var_os("REMOTISH_BACKGROUND_WINDOW").is_some_and(|v| v == "1") {
            cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        }
    }
    #[cfg(not(windows))]
    cmd.args(args.split_whitespace());
    if !s.working_dir.is_empty() {
        cmd.current_dir(expand_variables(&s.working_dir, ctx));
    }
    if !s.std_in.is_empty() {
        cmd.stdin(std::process::Stdio::piped());
    }
    let mut child = cmd.spawn()?;
    if !s.std_in.is_empty()
        && let Some(mut stdin) = child.stdin.take()
    {
        use std::io::Write;
        let _ = stdin.write_all(expand_variables(&s.std_in, ctx).as_bytes());
    }
    if !s.wait_for_exit {
        return Ok(None);
    }
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(u64::from(s.max_wait_time_exit.max(1)));
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(status.code());
        }
        if std::time::Instant::now() > deadline {
            return Ok(None);
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}

/// Rotmappen för externa program.
pub const ROOT: Uuid = ids::ROOT_APPLICATIONS;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Protocol;

    #[test]
    fn variables_expand() {
        let s = ConnectionSettings { protocol: Protocol::Rdp, host: "srv01".into(), port: Some(3390), username: Some("adm".into()), ..Default::default() };
        let ctx = VariableContext { name: "Filserver", description: "", external_id: "", settings: Some(&s), password: None, custom: None };
        assert_eq!(expand_variables("mstsc /v %ComputerName%:%RDPPORT%", &ctx), "mstsc /v srv01:3390");
        assert_eq!(expand_variables("%Name% %username% %Port% %Protocol%", &ctx), "Filserver adm 3390 RDP");
        assert_eq!(expand_variables("\\\\%Destination%\\C$", &ctx), "\\\\srv01\\C$");
        assert_eq!(expand_variables("%Password% 100% %okänd%", &ctx), "%Password% 100% %okänd%", "okända och saknade lämnas");
        assert_eq!(expand_variables("%SshPort%", &ctx), "", "port för annat protokoll är tom");
        let extra = ExtraVariables { folder_name: "Kunder".into(), folder_description: "Alla kunder".into(), credentials_description: "drift".into(), ..Default::default() };
        assert_eq!(
            expand_variables_with("%CONNECTIONFOLDERNAME%-%ConnectionFolderDescription%-%CredentialsDescription%-%IpAddress%-%Custom1%-%IcaPort%", &ctx, &extra),
            "Kunder-Alla kunder-drift---"
        );
        // IP-/MAC-adress och egna fält (`ConnectionProperties`, `CredentialsProperties.Custom1–3`).
        let s2 = ConnectionSettings {
            ip_address: Some("10.1.2.3".into()),
            mac_address: Some("00:11:22:33:44:55".into()),
            custom1: Some("rack 4".into()),
            custom3: Some("ägare".into()),
            ..s.clone()
        };
        let ctx2 = VariableContext { settings: Some(&s2), ..ctx };
        let extra2 = ExtraVariables { credential_custom: ["k1".into(), String::new(), "k3".into()], ..Default::default() };
        assert_eq!(
            expand_variables_with("%IpAddress%|%MACADDRESS%|%Custom1%|%Custom2%|%Custom3%|%CustomCred1%|%CustomCred2%|%customcred3%", &ctx2, &extra2),
            "10.1.2.3|00:11:22:33:44:55|rack 4||ägare|k1||k3"
        );
        assert_eq!(expand_variables_with("%WindowsUsername%", &ctx, &extra), std::env::var("USERNAME").unwrap_or_default());
    }

    #[test]
    fn rocket_block_roundtrip() {
        let mut snap = Snapshot::with_rocket_roots();
        let s = ExtAppSettings { filename: "ping.exe".into(), arguments: "-n 1 %ComputerName%".into(), wait_for_exit: true, ..Default::default() };
        let id = snap.add_application(ROOT, "Ping", &s).unwrap();
        assert_eq!(snap.ext_app_settings(id), Some(s));
        // Det kompatibla formatet (Rocket): fältnamn och standardvärden.
        let rocket = r#"{"Filename":"ping.exe","WorkingDir":"C:\\Temp","Arguments":"-n 1 %ComputerName%","StdIn":"","WaitForExit":true,"TryToIntegrate":false,"StartAsShellProcess":false,"MaxWaitTimeExit":15,"MinWaitTimeIntegrate":0,"MaxWaitTimeIntegrate":15,"Title":""}"#;
        snap.properties.iter_mut().find(|p| p.item_id == id).unwrap().data = b64_encode(rocket.as_bytes());
        let back = snap.ext_app_settings(id).unwrap();
        assert_eq!((back.working_dir.as_str(), back.max_wait_time_exit), ("C:\\Temp", 15));
        assert!(snap.add_application(crate::ids::ROOT_CONNECTIONS, "fel", &back).is_err());
    }

    #[cfg(windows)]
    #[test]
    fn launch_waits_and_expands() {
        let out = std::env::temp_dir().join(format!("remotish-extapp-{}.txt", std::process::id()));
        let s = ExtAppSettings {
            filename: "cmd.exe".into(),
            arguments: format!("/c echo %ComputerName%> \"{}\"", out.display()),
            wait_for_exit: true,
            ..Default::default()
        };
        let conn = ConnectionSettings { host: "srv42".into(), ..Default::default() };
        let ctx = VariableContext { name: "x", description: "", external_id: "", settings: Some(&conn), password: None, custom: None };
        assert_eq!(launch(&s, &ctx).unwrap(), Some(0));
        assert_eq!(std::fs::read_to_string(&out).unwrap().trim(), "srv42");
        std::fs::remove_file(out).unwrap();
    }
}

/// Remotish-block med miljöns egna variabler ("Variables"), lagrat på rotmappen Connections.
pub const VARIABLES_BLOCK: Uuid = uuid!("5A3C1E2B-7F40-4D2B-9B61-52454D4F5403");

impl Snapshot {
    /// Miljöns variabler (namn → värde), för `%CUSTOM_NAMN%`.
    pub fn variables(&self) -> std::collections::BTreeMap<String, String> {
        self.properties
            .iter()
            .find(|p| p.item_id == ids::ROOT_CONNECTIONS && p.user_id.is_nil() && p.role_property_id == VARIABLES_BLOCK)
            .and_then(|p| serde_json::from_str(&p.data).ok())
            .unwrap_or_default()
    }

    pub fn set_variables(&mut self, vars: &std::collections::BTreeMap<String, String>) -> Result<()> {
        if self.item(ids::ROOT_CONNECTIONS).is_none() {
            return Err(Error::Invalid("miljön saknar rotmappen Connections".into()));
        }
        let data = serde_json::to_string(vars).map_err(|e| Error::Invalid(e.to_string()))?;
        let block = PropertyBlock { item_id: ids::ROOT_CONNECTIONS, user_id: Uuid::nil(), role_property_id: VARIABLES_BLOCK, data };
        match self.properties.iter_mut().find(|p| p.item_id == ids::ROOT_CONNECTIONS && p.user_id.is_nil() && p.role_property_id == VARIABLES_BLOCK) {
            Some(existing) => *existing = block.clone(),
            None => self.properties.push(block.clone()),
        }
        self.changes.push(crate::Change::UpsertProperty(block));
        Ok(())
    }
}

/// Ersätter bara `%CUSTOM_NAMN%` (för anslutningsfält som värd och användare).
pub fn expand_custom(text: &str, vars: &std::collections::BTreeMap<String, String>) -> String {
    let ctx = VariableContext { name: "", description: "", external_id: "", settings: None, password: None, custom: Some(vars) };
    // Bara CUSTOM-variabler ska ersättas här; skydda övriga genom att expandera och jämföra per token.
    let mut out = String::new();
    let mut rest = text;
    while let Some(start) = rest.to_ascii_uppercase().find("%CUSTOM_") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        match after.find('%') {
            Some(end) => {
                let token = &rest[start..start + end + 2];
                out.push_str(&expand_variables(token, &ctx));
                rest = &rest[start + end + 2..];
            }
            None => {
                out.push_str(&rest[start..]);
                rest = "";
            }
        }
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod variable_tests {
    use super::*;

    #[test]
    fn custom_variables_stored_and_expanded() {
        let mut snap = Snapshot::with_rocket_roots();
        let mut vars = std::collections::BTreeMap::new();
        vars.insert("SAP_ID".to_string(), "4711".to_string());
        vars.insert("JUMP".to_string(), "bastion.example.com".to_string());
        snap.set_variables(&vars).unwrap();
        assert_eq!(snap.variables(), vars);
        let v = snap.variables();
        let ctx = VariableContext { name: "x", description: "", external_id: "", settings: None, password: None, custom: Some(&v) };
        assert_eq!(expand_variables("sap.exe /id=%CUSTOM_SAP_ID% %custom_jump%", &ctx), "sap.exe /id=4711 bastion.example.com");
        assert_eq!(expand_variables("%CUSTOM_SAKNAS%", &ctx), "%CUSTOM_SAKNAS%");
        assert_eq!(expand_custom("%CUSTOM_JUMP%:22 %Name%", &v), "bastion.example.com:22 %Name%", "bara CUSTOM ersätts");
    }
}
