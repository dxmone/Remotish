//! LAPS (lokalt administratörslösenord ur katalogen): blocket `RDP_LAPS` på RDP-anslutningar.
//!
//! Lösenordet hämtas när en RDP-anslutning startas med "Anslut via LAPS", eller när blocket har
//! `ActivateLAPS` och anslutningen inte startas med "Anslut som" (som sätter `OverrideLAPS`).
//! Datornamnet är målet fram till första punkten. Tre metoder (`Version`):
//!
//! * 0 – LAPS v1 i Active Directory: LDAP-sökning `(&(objectClass=computer)(name=<dator>))` efter
//!   attributet `ms-Mcs-AdmPwd` (med den inloggades identitet när
//!   `UseWindowsIdentity` är satt, annars med anslutningens inloggningsuppgift). Användaren är
//!   `LocalAdminLAPS` (standard "Administrator").
//! * 1 – Windows LAPS i AD: PowerShell `Get-LAPSAdPassword -Identity <dator> -AsPlainText`, med
//!   `-Domain`/`-DomainController` ur inloggningsuppgiftens domän (`UseDomainParameter`,
//!   `UseDomainControllerParameter`) och `-DecryptionCredential` ur `DecryptCredentialsId`; svaret
//!   (`ConvertTo-Json`) ger `Account` och `Password`.
//! * 2 – Windows LAPS i Entra ID: `Connect-MgGraph -TenantId … -ClientId …` (miljöns Entra-app) och
//!   `Get-LapsAADPassword -DeviceId '<dator>'`, som ger `AccountName` och `Password`.
//!
//! RDP-klienten får sedan användaren, domänen = målet (lokalt konto på datorn) och lösenordet, och
//! frågar inte efter inloggning.
//!
//! Remotish kör skripten med `powershell.exe` (dolt, utan konsolfönster) och skickar skriptet på
//! standard in, så att inga lösenord hamnar på kommandoraden. LDAP-sökningen (metod 0) görs med
//! `[adsisearcher]` i samma PowerShell. Begränsningar: `RunAsCredentialsId` (att starta PowerShell som
//! en annan användare) stöds inte, och för Entra lägger Remotish till
//! `-IncludePasswords -AsPlainText`, som cmdleten kräver för att lämna ut lösenordet.

use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Blocket `RDP_LAPS` (fältnamnen i det lagrade JSON-formatet; `Default` ger formatets standardvärden).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LapsProperties {
    #[serde(rename = "ActivateLAPS")]
    pub activate: bool,
    /// 0 = LAPS v1 (AD), 1 = Windows LAPS i AD, 2 = Windows LAPS i Entra ID.
    #[serde(rename = "Version")]
    pub version: i32,
    #[serde(rename = "LocalAdminLAPS")]
    pub local_admin: String,
    #[serde(rename = "UseWindowsIdentity")]
    pub use_windows_identity: bool,
    #[serde(rename = "UseDomainParameter")]
    pub use_domain_parameter: bool,
    #[serde(rename = "UseDomainControllerParameter")]
    pub use_domain_controller_parameter: bool,
    #[serde(rename = "DecryptCredentialsId")]
    pub decrypt_credentials_id: Uuid,
    #[serde(rename = "RunAsCredentialsId")]
    pub run_as_credentials_id: Uuid,
}

impl Default for LapsProperties {
    fn default() -> Self {
        Self {
            activate: false,
            version: 0,
            local_admin: "Administrator".into(),
            use_windows_identity: false,
            use_domain_parameter: false,
            use_domain_controller_parameter: false,
            decrypt_credentials_id: Uuid::nil(),
            run_as_credentials_id: Uuid::nil(),
        }
    }
}

impl LapsProperties {
    pub fn from_json(data: &str) -> Option<Self> {
        serde_json::from_str(data).ok()
    }
}

/// Inloggningen som LAPS-frågan görs med (anslutningens uppgift, eller avkrypteringsuppgiften).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LapsCredential {
    pub username: String,
    pub domain: Option<String>,
    pub password: String,
}

impl LapsCredential {
    /// `domän\användare` (namnet i `PSCredential`), eller bara användaren.
    pub fn qualified(&self) -> String {
        match self.domain.as_deref().filter(|d| !d.is_empty()) {
            Some(d) if !self.username.contains('\\') && !self.username.contains('@') => format!("{d}\\{}", self.username),
            _ => self.username.clone(),
        }
    }
}

/// Datornamnet som söks i katalogen: målet fram till första punkten, utan port.
pub fn computer_name(destination: &str) -> String {
    let d = destination.trim();
    let d = d.split(':').next().unwrap_or(d);
    d.split('.').next().unwrap_or(d).to_string()
}

/// LDAP-filtret för LAPS v1 (`"(&(objectClass=computer)(name=" + dator + "))"`), med
/// specialtecknen skyddade enligt RFC 4515.
pub fn ldap_filter(computer: &str) -> String {
    let mut esc = String::new();
    for ch in computer.chars() {
        match ch {
            '*' => esc.push_str("\\2a"),
            '(' => esc.push_str("\\28"),
            ')' => esc.push_str("\\29"),
            '\\' => esc.push_str("\\5c"),
            '\0' => esc.push_str("\\00"),
            c => esc.push(c),
        }
    }
    format!("(&(objectClass=computer)(name={esc}))")
}

/// Text i ett PowerShell-uttryck med enkla citattecken.
pub fn ps_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "''"))
}

/// Miljöns Entra-app (miljöinställningen `EntraIdSettings.AppSettings`: `TenantId`, `ClientId`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct EntraApp {
    pub tenant_id: String,
    pub client_id: String,
}

/// Allt som behövs för att hämta lösenordet.
#[derive(Debug, Clone, Default)]
pub struct LapsRequest {
    pub props: LapsProperties,
    pub destination: String,
    /// Anslutningens inloggningsuppgift (domänen till `-Domain`, inloggningen för LDAP utan
    /// `UseWindowsIdentity`).
    pub credential: Option<LapsCredential>,
    /// `DecryptCredentialsId` upplöst (metod 1).
    pub decrypt: Option<LapsCredential>,
    pub entra: Option<EntraApp>,
}

/// PowerShell-skriptet som ger `{"Account": …, "Password": …}` på standard ut.
pub fn script(req: &LapsRequest) -> Result<String, String> {
    let p = &req.props;
    let computer = computer_name(&req.destination);
    if computer.is_empty() {
        return Err("Anslutningen saknar mål att hämta LAPS-lösenordet för.".into());
    }
    if !p.use_windows_identity && !p.run_as_credentials_id.is_nil() && p.version == 1 {
        return Err("LAPS-inställningen ”kör som” (RunAs) stöds inte i Remotish – använd Windows-identiteten eller anslutningens inloggning.".into());
    }
    let mut s = String::from("$ErrorActionPreference = 'Stop'; [Console]::OutputEncoding = [Text.Encoding]::UTF8;\n");
    match p.version {
        0 => {
            s.push_str(&format!("$s = [adsisearcher]{};\n", ps_quote(&ldap_filter(&computer))));
            // Sök med den inloggades identitet (UseWindowsIdentity) eller med inloggningen.
            if !p.use_windows_identity
                && let Some(c) = &req.credential
            {
                let root = c.domain.as_deref().filter(|d| !d.is_empty()).map(|d| format!("LDAP://{d}")).unwrap_or_default();
                s.push_str(&format!("$s.SearchRoot = New-Object DirectoryServices.DirectoryEntry({}, {}, {});\n", ps_quote(&root), ps_quote(&c.qualified()), ps_quote(&c.password)));
            }
            s.push_str("[void]$s.PropertiesToLoad.Add('ms-Mcs-AdmPwd');\n$r = $s.FindOne();\n");
            s.push_str("if (-not $r) { throw 'ErrorReadLAPSComputer' }\n$p = $r.Properties['ms-mcs-admpwd'];\n");
            s.push_str("if (-not $p -or $p.Count -eq 0) { throw 'ErrorReadLAPSPwd' }\n");
            s.push_str(&format!("@{{ Account = {}; Password = [string]$p[0] }} | ConvertTo-Json -Compress\n", ps_quote(&p.local_admin)));
        }
        1 => {
            let mut cmd = format!("Get-LAPSAdPassword -Identity {} -AsPlainText", ps_quote(&computer));
            let domain = req.credential.as_ref().and_then(|c| c.domain.clone()).filter(|d| !d.is_empty());
            if p.use_domain_parameter && let Some(d) = &domain {
                cmd.push_str(&format!(" -Domain {}", ps_quote(d)));
            } else if p.use_domain_controller_parameter && let Some(d) = &domain {
                cmd.push_str(&format!(" -DomainController {}", ps_quote(d)));
            }
            if let Some(d) = &req.decrypt {
                cmd.push_str(&format!(
                    " -DecryptionCredential (New-Object System.Management.Automation.PSCredential ({}, (ConvertTo-SecureString {} -AsPlainText -Force)))",
                    ps_quote(&d.qualified()),
                    ps_quote(&d.password)
                ));
            }
            s.push_str(&format!("$pwdObj = {cmd} -ErrorAction Stop;\n"));
            s.push_str("@{ Account = [string]$pwdObj.Account; Password = [string]$pwdObj.Password } | ConvertTo-Json -Compress\n");
        }
        2 => {
            let app = req.entra.as_ref().filter(|a| !a.tenant_id.is_empty() && !a.client_id.is_empty()).ok_or("LAPS i Entra ID kräver miljöns Entra-app (TenantId och ClientId).")?;
            s.push_str(&format!("Connect-MgGraph -TenantId {} -ClientId {} -NoWelcome;\n", ps_quote(&app.tenant_id), ps_quote(&app.client_id)));
            s.push_str(&format!("$r = Get-LapsAADPassword -DeviceIds {} -IncludePasswords -AsPlainText | Select-Object -First 1;\n", ps_quote(&computer)));
            s.push_str("if (-not $r) { throw 'ErrorReadLAPSPwd' }\n");
            s.push_str("@{ Account = [string]$r.AccountName; Password = [string]$r.Password } | ConvertTo-Json -Compress\n");
        }
        v => return Err(format!("Okänd LAPS-version {v}")),
    }
    Ok(s)
}

/// Lösenordet ur skriptets svar.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct LapsResult {
    #[serde(rename = "Account", default)]
    pub account: String,
    #[serde(rename = "Password", default)]
    pub password: String,
}

/// Tolkar skriptets utdata (sista raden med JSON). `local_admin` är användaren om svaret saknar den.
pub fn parse_output(out: &str, local_admin: &str) -> Result<LapsResult, String> {
    let line = out.lines().rev().map(str::trim).find(|l| l.starts_with('{')).ok_or("LAPS-lösenordet kunde inte läsas (inget svar).")?;
    let mut r: LapsResult = serde_json::from_str(line).map_err(|e| format!("LAPS-svaret kunde inte tolkas: {e}"))?;
    if r.password.is_empty() {
        return Err("LAPS-lösenordet kunde inte läsas (tomt).".into());
    }
    if r.account.trim().is_empty() {
        r.account = local_admin.to_string();
    }
    Ok(r)
}

/// Kör skriptet med Windows PowerShell utan fönster (`CREATE_NO_WINDOW`), med skriptet på standard in.
pub fn run(script: &str, timeout: std::time::Duration) -> Result<String, String> {
    use std::io::{Read, Write};
    use std::process::{Command, Stdio};
    let mut cmd = Command::new("powershell.exe");
    cmd.args(["-NoLogo", "-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-Command", "-"]);
    cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // CREATE_NO_WINDOW: PowerShell är ett konsolprogram och får aldrig visa ett fönster.
        cmd.creation_flags(0x0800_0000);
    }
    let mut child = cmd.spawn().map_err(|e| format!("PowerShell kunde inte startas: {e}"))?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(script.as_bytes()).map_err(|e| e.to_string())?;
    }
    let mut out = child.stdout.take();
    let mut err = child.stderr.take();
    let reader = std::thread::spawn(move || {
        let mut o = String::new();
        let mut e = String::new();
        if let Some(s) = out.as_mut() {
            let _ = s.read_to_string(&mut o);
        }
        if let Some(s) = err.as_mut() {
            let _ = s.read_to_string(&mut e);
        }
        (o, e)
    });
    let start = std::time::Instant::now();
    let status = loop {
        if let Some(s) = child.try_wait().map_err(|e| e.to_string())? {
            break s;
        }
        if start.elapsed() > timeout {
            let _ = child.kill();
            return Err("LAPS-frågan tog för lång tid och avbröts.".into());
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    };
    let (o, e) = reader.join().unwrap_or_default();
    if !status.success() {
        let first = e.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("okänt fel");
        let msg = if first.contains("ErrorReadLAPSComputer") {
            "Datorn hittades inte i katalogen.".to_string()
        } else if first.contains("ErrorReadLAPSPwd") {
            "LAPS-lösenordet kunde inte läsas.".to_string()
        } else {
            first.to_string()
        };
        return Err(format!("LAPS-lösenordet kunde inte hämtas: {msg}"));
    }
    Ok(o)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_and_block_format() {
        let d = LapsProperties::default();
        assert_eq!((d.local_admin.as_str(), d.version, d.activate), ("Administrator", 0, false), "standardvärden");
        let p = LapsProperties::from_json(r#"{"ActivateLAPS":true,"Version":1,"LocalAdminLAPS":"lapsadm","UseDomainParameter":true,"DecryptCredentialsId":"00000000-0000-0000-0000-000000000000"}"#).unwrap();
        assert!(p.activate && p.use_domain_parameter);
        assert_eq!((p.version, p.local_admin.as_str()), (1, "lapsadm"));
    }

    #[test]
    fn computer_and_filter() {
        assert_eq!(computer_name("srv01.corp.local"), "srv01");
        assert_eq!(computer_name("srv01:3390"), "srv01");
        assert_eq!(ldap_filter("srv01"), "(&(objectClass=computer)(name=srv01))");
        assert_eq!(ldap_filter("a*(b)"), "(&(objectClass=computer)(name=a\\2a\\28b\\29))");
        assert_eq!(ps_quote("it's"), "'it''s'");
    }

    fn req(version: i32) -> LapsRequest {
        LapsRequest {
            props: LapsProperties { activate: true, version, ..Default::default() },
            destination: "srv01.corp.local".into(),
            credential: Some(LapsCredential { username: "adm".into(), domain: Some("CORP".into()), password: "p'w".into() }),
            ..Default::default()
        }
    }

    /// Metod 0: LDAP-sökningen efter `ms-Mcs-AdmPwd`, med anslutningens inloggning utan Windows-identitet.
    #[test]
    fn v1_ldap_script() {
        let s = script(&req(0)).unwrap();
        assert!(s.contains("[adsisearcher]'(&(objectClass=computer)(name=srv01))'"), "{s}");
        assert!(s.contains("'ms-Mcs-AdmPwd'"));
        assert!(s.contains("DirectoryEntry('LDAP://CORP', 'CORP\\adm', 'p''w')"), "{s}");
        assert!(s.contains("Account = 'Administrator'"));
        let mut r = req(0);
        r.props.use_windows_identity = true;
        assert!(!script(&r).unwrap().contains("DirectoryEntry"), "den inloggades identitet");
    }

    /// Metod 1: `Get-LAPSAdPassword` med -Domain/-DomainController och -DecryptionCredential.
    #[test]
    fn windows_laps_ad_script() {
        let mut r = req(1);
        let s = script(&r).unwrap();
        assert!(s.contains("Get-LAPSAdPassword -Identity 'srv01' -AsPlainText -ErrorAction Stop"), "{s}");
        r.props.use_domain_parameter = true;
        assert!(script(&r).unwrap().contains("-AsPlainText -Domain 'CORP'"));
        r.props.use_domain_parameter = false;
        r.props.use_domain_controller_parameter = true;
        assert!(script(&r).unwrap().contains("-DomainController 'CORP'"));
        r.decrypt = Some(LapsCredential { username: "dec".into(), domain: Some("CORP".into()), password: "x".into() });
        assert!(script(&r).unwrap().contains("-DecryptionCredential (New-Object System.Management.Automation.PSCredential ('CORP\\dec', (ConvertTo-SecureString 'x' -AsPlainText -Force)))"));
        r.props.run_as_credentials_id = Uuid::new_v4();
        assert!(script(&r).is_err(), "RunAs stöds inte");
    }

    #[test]
    fn entra_script_needs_app() {
        let mut r = req(2);
        assert!(script(&r).is_err());
        r.entra = Some(EntraApp { tenant_id: "t".into(), client_id: "c".into() });
        let s = script(&r).unwrap();
        assert!(s.contains("Connect-MgGraph -TenantId 't' -ClientId 'c'"));
        assert!(s.contains("Get-LapsAADPassword -DeviceIds 'srv01'"));
    }

    #[test]
    fn parse_output_json() {
        let r = parse_output("VARNING\n{\"Account\":\"lapsadmin\",\"Password\":\"S3cret\"}\n", "Administrator").unwrap();
        assert_eq!((r.account.as_str(), r.password.as_str()), ("lapsadmin", "S3cret"));
        assert_eq!(parse_output("{\"Account\":\"\",\"Password\":\"x\"}", "Administrator").unwrap().account, "Administrator");
        assert!(parse_output("{\"Account\":\"a\",\"Password\":\"\"}", "A").is_err());
        assert!(parse_output("", "A").is_err());
    }
}
