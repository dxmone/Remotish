//! Tvåvägstest med **Rocket Remote Desktops egen klient-API** (RD-PSAPI från den lokala installationen,
//! körd via `tools/rocket-verify`): Rocket läser det Remotish skrivit, och Remotish läser det Rocket skrivit.
//! Kräver `REMOTISH_TEST_ROCKET_FILE=sökväg|lösenord` och ett byggt `rocket-verify.exe`.

use remotish_core::{ConnectionSettings, Protocol, ids};
use remotish_store_rocket_file::RocketFileStore;
use std::path::PathBuf;
use uuid::Uuid;

fn verifier() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("REMOTISH_ROCKET_VERIFY") {
        return Some(PathBuf::from(p));
    }
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tools/rocket-verify/bin/Release/net10.0-windows/rocket-verify.exe");
    p.exists().then_some(p)
}

/// Kör ett PowerShell-skript mot miljön med Rockets egen API. Returnerar stdout-rader.
pub fn run_rocket(env_json: &std::path::Path, env_name: &str, password: &str, script: &str) -> Vec<String> {
    let exe = verifier().expect("rocket-verify.exe saknas (dotnet build -c Release i tools/rocket-verify)");
    let script_path = env_json.with_extension("ps1");
    std::fs::write(&script_path, script).unwrap();
    let out = std::process::Command::new(exe).arg(env_json).arg(env_name).arg(password).arg(&script_path).output().unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    assert!(out.status.success(), "Rocket-API:t misslyckades:\n{}\n{}", stdout, String::from_utf8_lossy(&out.stderr));
    stdout.lines().map(str::to_string).collect()
}

#[test]
fn rocket_client_reads_remotish_and_remotish_reads_rocket() {
    let Some(spec) = std::env::var("REMOTISH_TEST_ROCKET_FILE").ok() else {
        assert!(std::env::var_os("REMOTISH_REQUIRE_INTEGRATION").is_none(), "REMOTISH_TEST_ROCKET_FILE saknas");
        return;
    };
    if verifier().is_none() {
        assert!(std::env::var_os("REMOTISH_REQUIRE_INTEGRATION").is_none(), "rocket-verify.exe saknas");
        return;
    }
    let (path, password) = spec.split_once('|').unwrap();
    let dir = std::env::temp_dir().join(format!("remotish-rocketclient-{}", Uuid::new_v4().simple()));
    std::fs::create_dir_all(&dir).unwrap();
    let copy = dir.join("settings.json");
    std::fs::copy(path, &copy).unwrap();

    // 1. Remotish skriver.
    let mut store = RocketFileStore::open(&copy, password).unwrap();
    let mut snap = store.load();
    let folder = snap.add_folder(ids::ROOT_CONNECTIONS, "Från Remotish").unwrap();
    let s = ConnectionSettings { protocol: Protocol::Ssh, host: "remotish01".into(), port: Some(2222), ..Default::default() };
    let app = snap
        .add_application(
            ids::ROOT_APPLICATIONS,
            "Ping från Remotish",
            &remotish_core::extapp::ExtAppSettings { filename: "ping.exe".into(), arguments: "-n 1 %ComputerName%".into(), wait_for_exit: true, ..Default::default() },
        )
        .unwrap();
    let s = ConnectionSettings { pre_start_app: Some(app), ..s };
    let conn = snap.add_connection(folder, "remotish01", &s).unwrap();
    store.apply(&snap.take_changes());
    store.save().unwrap();

    // 2. Rocket läser det och skriver en egen anslutning.
    let env = dir.join("environments.json");
    let env_json = serde_json::json!([{
        "EnvironmentName": "RemotishVerify", "EnvironmentTypeDisplayText": "File", "AccessAuthType": "NotSet",
        "ProtectionDisplayText": "Environment password", "EnvironmentType": "File", "EnvironmentProtection": "EnvironmentPassword",
        "ConnectionString": copy, "CryptoVersion": 1, "MigrationStampUtc": "0001-01-01T00:00:00"
    }]);
    std::fs::write(&env, env_json.to_string()).unwrap();
    let script = format!(
        r#"
$conn = Get-RDBaseItem -ItemId {conn}
"ITEM:" + $conn.Text + "|" + $conn.ParentItemId
$p = Get-RDPropertiesConnection -ItemId {conn}
"PROPS:" + $p.Destination + "|" + $p.Protocol
$ea = Get-RDPropertiesExtApp -ItemId {app}
"EXTAPP:" + $ea.Filename + "|" + $ea.Arguments + "|" + $ea.WaitForExit
"PRE:" + $p.PreStartAppId
$ra = New-RDBaseItem -ParentItemId 547f8066-bb00-45c0-85b7-98b4f73b9477 -ItemType Application -Text "Från Rocket-app"
Set-RDPropertiesExtApp -ItemId $ra.ItemId -Filename "notepad.exe" -Arguments "%Name%" -WaitForExit $false
"NEWAPP:" + $ra.ItemId
$kids = Get-RDBaseItemChilds -ParentItemId {folder} | ForEach-Object {{ $_.Text }}
"CHILDS:" + ($kids -join ",")
$n = New-RDBaseItem -ParentItemId {folder} -ItemType Connection -Text "Från Rocket" -Description "skapad av Rocket"
Set-RDPropertiesConnection -ItemId $n.ItemId -Destination "rocketsrv:3390" -Protocol RDP
"NEW:" + $n.ItemId
$cr = New-RDBaseItem -ParentItemId 16c28a47-16ad-42b9-85ba-9de886e1a1c9 -ItemType Credential -Text "Rocket-uppgift"
Set-RDPropertiesCredential -ItemId $cr.ItemId -Username "rocketuser" -Domain "CORP" -Password "hemligt"
"CRED:" + $cr.ItemId
$s = New-RDBaseItem -ParentItemId {folder} -ItemType Connection -Text "Rocket-ssh"
Set-RDPropertiesConnection -ItemId $s.ItemId -Destination "sshhost" -Protocol SSH
Set-RDPropertiesConnectionSSHConnection -ItemId $s.ItemId -Port 2201 -RemoteCommand "uptime" -UsageType Default
Set-RDPropertiesConnectionAssignedCreds -ItemId $s.ItemId -CredentialsItemId $cr.ItemId -UsageType Default
"SSH:" + $s.ItemId
$r = New-RDBaseItem -ParentItemId {folder} -ItemType Connection -Text "Rocket-rdp"
Set-RDPropertiesConnection -ItemId $r.ItemId -Destination "rdphost" -Protocol RDP
Set-RDPropertiesConnectionRdpConnection -ItemId $r.ItemId -Port 3391 -ConnectToConsole $true -UsageType Default
"RDP:" + $r.ItemId
$f = New-RDBaseItem -ParentItemId a49ec8a7-829d-4f7b-93cc-45212e2c2a0c -ItemType Folder -Text "Rocket-arv"
Set-RDPropertiesConnectionFolderAssignedCreds -ItemId $f.ItemId -CredentialsItemId $cr.ItemId -UsageType Default
$i = New-RDBaseItem -ParentItemId $f.ItemId -ItemType Connection -Text "Rocket-ärver"
Set-RDPropertiesConnection -ItemId $i.ItemId -Destination "inhhost" -Protocol SSH
Set-RDBaseItemPropertiesUsage -ItemId $i.ItemId -PropertiesId de830943-8687-4c45-aade-1fc83c5bedb6 -UsageType Inherit
"INH:" + $i.ItemId
"INHRES:" + (Get-RDPropertiesConnectionAssignedCreds -ItemId $i.ItemId).CredentialsId
$j = New-RDBaseItem -ParentItemId $f.ItemId -ItemType Connection -Text "Rocket-ärver2"
Set-RDPropertiesConnection -ItemId $j.ItemId -Destination "inhhost2" -Protocol SSH
Set-RDBaseItemPropertiesUsage -ItemId $j.ItemId -PropertiesId de830943-8687-4c45-aade-1fc83c5bedb6 -UsageType Inherit
$cr2 = New-RDBaseItem -ParentItemId 16c28a47-16ad-42b9-85ba-9de886e1a1c9 -ItemType Credential -Text "Annan uppgift"
Set-RDPropertiesCredential -ItemId $cr2.ItemId -Username "annan" -Password "x"
Set-RDPropertiesConnectionAssignedCreds -ItemId $j.ItemId -CredentialsItemId $cr2.ItemId -UsageType Default
"INH2:" + $j.ItemId
"INH2RES:" + (Get-RDPropertiesConnectionAssignedCreds -ItemId $j.ItemId).CredentialsId
"#
    );
    let out = run_rocket(&env, "RemotishVerify", password, &script);
    let line = |prefix: &str| out.iter().find(|l| l.starts_with(prefix)).cloned().unwrap_or_else(|| panic!("{prefix} saknas i {out:?}"));
    assert_eq!(line("ITEM:"), format!("ITEM:remotish01|{folder}"), "Rocket ser objektet på rätt plats");
    assert_eq!(line("PROPS:"), "PROPS:remotish01:2222|SSH", "Rocket ser värd, port och protokoll");
    assert_eq!(line("CHILDS:"), "CHILDS:remotish01");
    assert_eq!(line("EXTAPP:"), "EXTAPP:ping.exe|-n 1 %ComputerName%|True", "Rocket läser Remotish externa program");
    assert_eq!(line("PRE:"), format!("PRE:{app}"), "Rocket ser programmet före anslutning");
    let new_app = Uuid::parse_str(line("NEWAPP:").trim_start_matches("NEWAPP:")).unwrap();
    let new_id = Uuid::parse_str(line("NEW:").trim_start_matches("NEW:")).unwrap();

    // 3. Remotish läser det Rocket skrev.
    let back = RocketFileStore::open(&copy, password).unwrap().load();
    let item = back.item(new_id).expect("Rockets nya anslutning syns i Remotish");
    assert_eq!((item.text.as_str(), item.parent_id, item.description.as_deref()), ("Från Rocket", folder, Some("skapad av Rocket")));
    let s = back.connection_settings(new_id).unwrap();
    assert_eq!((s.host.as_str(), s.port, s.protocol), ("rocketsrv", Some(3390), Protocol::Rdp));
    let ra = back.ext_app_settings(new_app).expect("Rockets program syns i Remotish");
    assert_eq!((ra.filename.as_str(), ra.arguments.as_str(), ra.wait_for_exit), ("notepad.exe", "%Name%", false));
    assert_eq!(back.connection_settings(conn).unwrap().pre_start_app, Some(app));
    assert_eq!(back.connection_settings(conn).unwrap().host, "remotish01", "Remotish egen anslutning finns kvar efter Rockets sparning");

    // Rockets egna block (skrivna av Rockets API) ger anslutningsinställningarna: SSH-port och
    // RemoteCommand ur `SSH_Connection`, inloggningskopplingen ur `CredAssignment`, användarnamnet ur
    // inloggningsuppgiftens `CredentialProperties` (lösenordet är Rockets och läses inte), RDP-port och
    // konsolsession ur `RDP_Connection`. Ett objekt som ärver utan egen rad får standardvärden, som Rockets
    // `PropertiesGet` (Rockets eget API ger då också en tom koppling).
    let id_of = |p: &str| Uuid::parse_str(line(p).trim_start_matches(p)).unwrap();
    let (cred, ssh, rdp, inh) = (id_of("CRED:"), id_of("SSH:"), id_of("RDP:"), id_of("INH:"));
    let e = back.effective_connection(ssh, Uuid::nil()).unwrap().settings;
    assert_eq!((e.protocol, e.host.as_str(), e.port, e.credential_id), (Protocol::Ssh, "sshhost", Some(2201), Some(cred)));
    assert_eq!(e.ssh.remote_command.as_deref(), Some("uptime"), "RemoteCommand körs i stället för skalet");
    let c = back.effective_credential(cred, Uuid::nil()).unwrap();
    assert_eq!((c.username.as_str(), c.domain.as_deref(), c.protected_password), ("rocketuser", Some("CORP"), None));
    let e = back.effective_connection(rdp, Uuid::nil()).unwrap().settings;
    assert_eq!((e.protocol, e.port, e.rdp.admin_console), (Protocol::Rdp, Some(3391), true));
    let e = back.effective_connection(inh, Uuid::nil()).unwrap();
    assert_eq!(e.settings.credential_id, None, "ärver utan egen rad: standardvärden");
    assert!(e.sections.iter().any(|s| s.section == remotish_core::Section::Credentials && s.defaults));
    assert_eq!(line("INHRES:"), "INHRES:00000000-0000-0000-0000-000000000000", "Rocket själv ger också standardvärden");
    // Med en egen rad ärver objektet mappens koppling (Rocket och Remotish ger samma svar).
    assert_eq!(line("INH2RES:"), format!("INH2RES:{cred}"));
    let e = back.effective_connection(id_of("INH2:"), Uuid::nil()).unwrap();
    assert_eq!(e.settings.credential_id, Some(cred));
    assert!(e.sections.iter().any(|s| s.section == remotish_core::Section::Credentials && s.inherited_from.is_some()));
    let _ = std::fs::remove_dir_all(dir);
}

/// PowerShell-hjälp som läser ett block med Rockets egen kod: `DataAccessor.PropertiesGet` (Rockets regler
/// för användning och arv) och `SerializerFunctions.GetObjectFromXmlString` till Rockets blockklass.
const READ_BLOCK: &str = r#"
$asms = [AppDomain]::CurrentDomain.GetAssemblies()
$common = $asms | Where-Object { $_.GetName().Name -eq 'CloudAdminCommon' }
$api = $asms | Where-Object { $_.GetName().Name -eq 'CloudAdminAPI' }
$sf = [Reflection.Assembly]::LoadFrom([IO.Path]::Combine([IO.Directory]::GetCurrentDirectory(), 'CommonHelper.dll')).GetType('CommonHelper.Helper.SerializerFunctions')
$da = $common.GetType('CloudAdminCommon.Access.DataAccessor')
$connType = $api.GetType('CloudAdminAPI.BaseIds.NodeTypeIds').GetField('Connection').GetValue($null)
$get = $da.GetMethods() | Where-Object { $_.Name -eq 'PropertiesGet' -and $_.GetParameters()[2].ParameterType -eq [guid] }
function Read-Block([string]$prefix, [guid]$itemId, [guid]$role, [string]$asmName, [string]$typeName) {
  $item = $da.GetMethod('BaseItemGet', [type[]]@([guid])).Invoke($null, @($itemId))
  $data = $get.Invoke($null, @($item, $connType, $role))
  $t = ($asms | Where-Object { $_.GetName().Name -eq $asmName }).GetType($typeName)
  $o = $sf.GetMethod('GetObjectFromXmlString').Invoke($null, @($t, $data))
  $f = @($t.GetFields() | ForEach-Object { $_.Name + "=" + $_.GetValue($o) }) + @($t.GetProperties() | Where-Object { $_.GetIndexParameters().Count -eq 0 } | ForEach-Object { $_.Name + "=" + $_.GetValue($o) })
  $prefix + ($f -join ";")
}
"#;

fn field<'a>(line: &'a str, name: &str) -> Option<&'a str> {
    line.split_once(':')?.1.split(';').find_map(|kv| kv.strip_prefix(&format!("{name}=")))
}

/// Rocket läser Rockets egna block som Remotish skrev (`CredAssignment`, `SSH_Connection`,
/// `Telnet_Connection`, `OpenSSH_Connection`, `SFTP_Connection`, `RDP_Connection`, `VNC_Connection`,
/// `ConnectionPrePostApp`), både för nya anslutningar och när Remotish ändrar en anslutning som Rocket
/// skapat (okända fält och Rockets egna värden bevaras). Allt körs på en kopia av filmiljön.
#[test]
fn rocket_reads_rocket_blocks_written_by_remotish() {
    use remotish_core::Section;
    use remotish_core::properties::blocks;
    let Some(spec) = std::env::var("REMOTISH_TEST_ROCKET_FILE").ok() else {
        assert!(std::env::var_os("REMOTISH_REQUIRE_INTEGRATION").is_none(), "REMOTISH_TEST_ROCKET_FILE saknas");
        return;
    };
    if verifier().is_none() {
        assert!(std::env::var_os("REMOTISH_REQUIRE_INTEGRATION").is_none(), "rocket-verify.exe saknas");
        return;
    }
    let (path, password) = spec.split_once('|').unwrap();
    let dir = std::env::temp_dir().join(format!("remotish-rocketblocks-{}", Uuid::new_v4().simple()));
    std::fs::create_dir_all(&dir).unwrap();
    let copy = dir.join("settings.json");
    std::fs::copy(path, &copy).unwrap();
    let env = dir.join("environments.json");
    let env_json = serde_json::json!([{
        "EnvironmentName": "RemotishBlocks", "EnvironmentTypeDisplayText": "File", "AccessAuthType": "NotSet",
        "ProtectionDisplayText": "Environment password", "EnvironmentType": "File", "EnvironmentProtection": "EnvironmentPassword",
        "ConnectionString": copy, "CryptoVersion": 1, "MigrationStampUtc": "0001-01-01T00:00:00"
    }]);
    std::fs::write(&env, env_json.to_string()).unwrap();

    // 1. Remotish skapar anslutningar med Rockets fält.
    let mut store = RocketFileStore::open(&copy, password).unwrap();
    let mut snap = store.load();
    assert!(snap.rocket_native_blocks);
    let folder = snap.add_folder(ids::ROOT_CONNECTIONS, "Remotish-block").unwrap();
    let cred = snap.add_credential(ids::ROOT_CREDENTIALS, "Remotish-uppgift", &remotish_core::CredentialSettings { username: "u".into(), ..Default::default() }).unwrap();
    let app = snap.add_application(ids::ROOT_APPLICATIONS, "Före", &remotish_core::extapp::ExtAppSettings { filename: "ping.exe".into(), ..Default::default() }).unwrap();
    let key = Uuid::new_v4();
    let mut ssh = ConnectionSettings { protocol: Protocol::Ssh, host: "ssh9".into(), port: Some(2222), credential_id: Some(cred), pre_start_app: Some(app), ..Default::default() };
    ssh.ssh.compression = true;
    ssh.ssh.remote_command = Some(r"C:\kommandon\uptime.txt".into());
    ssh.ssh.putty_session = Some("jobb".into());
    ssh.ssh.pseudo_terminal = true;
    ssh.terminal.log_file = Some(r"C:\loggar\ssh9.log".into());
    let s_ssh = snap.add_connection(folder, "R-ssh", &ssh).unwrap();
    let mut tel = ConnectionSettings { protocol: Protocol::Telnet, host: "sw9".into(), port: Some(2323), ..Default::default() };
    tel.ssh.putty_session = Some("switchar".into());
    let s_tel = snap.add_connection(folder, "R-telnet", &tel).unwrap();
    let mut ossh = ConnectionSettings { protocol: Protocol::OpenSsh, host: "o9".into(), port: Some(2200), ..Default::default() };
    ossh.ssh.additional_args = Some("-C -L 8080:intra:80".into());
    ossh.ssh.default_username = Some("drift".into());
    ossh.ssh.key_file_id = Some(key);
    let s_ossh = snap.add_connection(folder, "R-openssh", &ossh).unwrap();
    let mut sftp = ConnectionSettings { protocol: Protocol::Sftp, host: "f9".into(), port: Some(2022), ..Default::default() };
    sftp.ssh.initial_path = Some("/srv/data".into());
    let s_sftp = snap.add_connection(folder, "R-sftp", &sftp).unwrap();
    let mut rdp = ConnectionSettings { protocol: Protocol::Rdp, host: "rdp9".into(), port: Some(3390), ..Default::default() };
    rdp.rdp.admin_console = true;
    rdp.rdp.multimon = true;
    let s_rdp = snap.add_connection(folder, "R-rdp", &rdp).unwrap();
    let s_vnc = snap.add_connection(folder, "R-vnc", &ConnectionSettings { protocol: Protocol::Vnc, host: "vnc9".into(), port: Some(5901), ..Default::default() }).unwrap();
    store.apply(&snap.take_changes());
    store.save().unwrap();

    // 2. Rocket läser dem och skapar en egen SSH-anslutning som Remotish sedan ändrar.
    let script = format!(
        r#"{READ_BLOCK}
$s = Get-RDPropertiesConnectionSSHConnection -ItemId {s_ssh}
"SSH:Port=" + $s.Port + ";Compression=" + $s.Compression + ";PuTTYSession=" + $s.PuTTYSession + ";Logfile=" + $s.Logfile + ";RemoteCommand=" + $s.RemoteCommand + ";PseudoTerminal=" + $s.PseudoTerminal + ";LogMode=" + $s.LogMode
$a = Get-RDPropertiesConnectionAssignedCreds -ItemId {s_ssh}
"CRED:CredentialsId=" + $a.CredentialsId + ";SSO=" + $a.SSO
$r = Get-RDPropertiesConnectionRdpConnection -ItemId {s_rdp}
"RDP:Port=" + $r.Port + ";ConnectToConsole=" + $r.ConnectToConsole + ";UseMultiMonitor=" + $r.UseMultiMonitor + ";ReconnectIfConnectionDroped=" + $r.ReconnectIfConnectionDroped
Read-Block "TEL:" {s_tel} {tel_role} PlugInSSHTelnet PlugInSSHTelnet.DataObjects.TelnetConnectionProperties
Read-Block "OSSH:" {s_ossh} {ossh_role} PlugInOpenSSH PlugInOpenSSH.DataObjects.OpenSSHConnectionProperties
Read-Block "SFTP:" {s_sftp} {sftp_role} PlugInSSHTelnet PlugInSSHTelnet.DataObjects.SftpConnectionProperties
Read-Block "VNC:" {s_vnc} {vnc_role} PlugInVNC PlugInVNC.DataObjects.VNCConnectionProperties
Read-Block "APPS:" {s_ssh} {apps_role} CloudAdminCommon CloudAdminCommon.DataObjects.ConnectionPrePostAppProperties
$w = New-RDBaseItem -ParentItemId {folder} -ItemType Connection -Text "Rocket-skriven"
Set-RDPropertiesConnection -ItemId $w.ItemId -Destination "rw9" -Protocol SSH
Set-RDPropertiesConnectionSSHConnection -ItemId $w.ItemId -Port 2205 -RemoteCommand "" -Logfile "C:\rocket.log" -UsageType Default
Set-RDPropertiesConnectionAssignedCreds -ItemId $w.ItemId -CredentialsItemId {cred} -UsageType Default
"NEW:" + $w.ItemId
"#,
        tel_role = blocks::TELNET_CONNECTION,
        ossh_role = blocks::OPENSSH_CONNECTION,
        sftp_role = blocks::SFTP_CONNECTION,
        vnc_role = blocks::VNC_CONNECTION,
        apps_role = blocks::CONNECTION_PRE_POST_APP,
    );
    let out = run_rocket(&env, "RemotishBlocks", password, &script);
    let line = |prefix: &str| out.iter().find(|l| l.starts_with(prefix)).cloned().unwrap_or_else(|| panic!("{prefix} saknas i {out:?}"));
    let ssh_line = line("SSH:");
    for (k, v) in [("Port", "2222"), ("Compression", "True"), ("PuTTYSession", "jobb"), ("Logfile", r"C:\loggar\ssh9.log"), ("RemoteCommand", r"C:\kommandon\uptime.txt"), ("PseudoTerminal", "True"), ("LogMode", "SessionLog")] {
        assert_eq!(field(&ssh_line, k), Some(v), "SSH {k}: {ssh_line}");
    }
    assert_eq!(line("CRED:"), format!("CRED:CredentialsId={cred};SSO=False"));
    let rdp_line = line("RDP:");
    for (k, v) in [("Port", "3390"), ("ConnectToConsole", "True"), ("UseMultiMonitor", "True"), ("ReconnectIfConnectionDroped", "True")] {
        assert_eq!(field(&rdp_line, k), Some(v), "RDP {k}: {rdp_line}");
    }
    let tel_line = line("TEL:");
    assert_eq!((field(&tel_line, "Port"), field(&tel_line, "PuTTYSession")), (Some("2323"), Some("switchar")), "{tel_line}");
    let ossh_line = line("OSSH:");
    for (k, v) in [("Port", "2200"), ("AdditionalArguments", "-C -L 8080:intra:80"), ("DefaultUsername", "drift"), ("KeyFileIdGuid", key.to_string().as_str())] {
        assert_eq!(field(&ossh_line, k), Some(v), "OpenSSH {k}: {ossh_line}");
    }
    let sftp_line = line("SFTP:");
    assert_eq!((field(&sftp_line, "Port"), field(&sftp_line, "InitialPath")), (Some("2022"), Some("/srv/data")), "{sftp_line}");
    assert_eq!(field(&line("VNC:"), "Port"), Some("5901"));
    assert_eq!(field(&line("APPS:"), "PreStartAppId"), Some(app.to_string().as_str()));
    let rocket_item = Uuid::parse_str(line("NEW:").trim_start_matches("NEW:")).unwrap();

    // 3. Remotish ändrar Rockets anslutning: bara de ändrade delarna skrivs, i Rockets block, och
    // Rockets egna värden (loggfil, port) finns kvar.
    let mut store = RocketFileStore::open(&copy, password).unwrap();
    let mut snap = store.load();
    let mut edited = snap.effective_connection(rocket_item, Uuid::nil()).unwrap().settings;
    assert_eq!((edited.port, edited.terminal.log_file.as_deref(), edited.credential_id), (Some(2205), Some(r"C:\rocket.log"), Some(cred)));
    edited.ssh.remote_command = Some("hostname".into());
    edited.ssh.compression = true;
    let plan = snap.plan_connection_save(rocket_item, Uuid::nil(), &edited).unwrap();
    assert_eq!(plan, vec![(Section::Protocol, Uuid::nil())]);
    snap.apply_connection_save(rocket_item, Uuid::nil(), &edited, &plan).unwrap();
    store.apply(&snap.take_changes());
    store.save().unwrap();
    let out = run_rocket(
        &env,
        "RemotishBlocks",
        password,
        &format!(
            r#"$s = Get-RDPropertiesConnectionSSHConnection -ItemId {rocket_item}
"SSH2:Port=" + $s.Port + ";Compression=" + $s.Compression + ";RemoteCommand=" + $s.RemoteCommand + ";Logfile=" + $s.Logfile
"CRED2:" + (Get-RDPropertiesConnectionAssignedCreds -ItemId {rocket_item}).CredentialsId
"#
        ),
    );
    let ssh2 = out.iter().find(|l| l.starts_with("SSH2:")).cloned().unwrap_or_default();
    assert_eq!(ssh2, r"SSH2:Port=2205;Compression=True;RemoteCommand=hostname;Logfile=C:\rocket.log", "{out:?}");
    assert!(out.contains(&format!("CRED2:{cred}")), "{out:?}");
    let _ = std::fs::remove_dir_all(dir);
}

/// En ny kopia av filmiljön för Rockets RD-PSAPI. Returnerar (katalog, kopia, miljöfil, lösenord).
fn fresh_copy(tag: &str) -> Option<(PathBuf, PathBuf, PathBuf, String)> {
    let Some(spec) = std::env::var("REMOTISH_TEST_ROCKET_FILE").ok() else {
        assert!(std::env::var_os("REMOTISH_REQUIRE_INTEGRATION").is_none(), "REMOTISH_TEST_ROCKET_FILE saknas");
        return None;
    };
    if verifier().is_none() {
        assert!(std::env::var_os("REMOTISH_REQUIRE_INTEGRATION").is_none(), "rocket-verify.exe saknas");
        return None;
    }
    let (path, password) = spec.split_once('|').unwrap();
    let dir = std::env::temp_dir().join(format!("remotish-{tag}-{}", Uuid::new_v4().simple()));
    std::fs::create_dir_all(&dir).unwrap();
    let copy = dir.join("settings.json");
    // Bara en kopia skrivs; användarens egen Rocket-fil rörs aldrig.
    std::fs::copy(path, &copy).unwrap();
    let env = dir.join("environments.json");
    let env_json = serde_json::json!([{
        "EnvironmentName": "RemotishAux", "EnvironmentTypeDisplayText": "File", "AccessAuthType": "NotSet",
        "ProtectionDisplayText": "Environment password", "EnvironmentType": "File", "EnvironmentProtection": "EnvironmentPassword",
        "ConnectionString": copy, "CryptoVersion": 1, "MigrationStampUtc": "0001-01-01T00:00:00"
    }]);
    std::fs::write(&env, env_json.to_string()).unwrap();
    Some((dir, copy, env, password.to_string()))
}

/// Rocket läser det Remotish skrivit för RDP:s övriga block (`BaseDisplay`, `RDP_Experience`,
/// `RDP_Resources`, `RDP_Gateway`, även efter att Remotish ändrat block som redan fanns),
/// nyckelfiler (`KeyFileProperties`), inloggningsuppgifter (användare och domän i `CredentialProperties`,
/// utan lösenord) och användaren direkt på en anslutning (`CredAssignment` pekar på inloggningsuppgiften
/// som bär användaren), med Rockets egen kod (`DataAccessor.PropertiesGet`, `SerializerFunctions`,
/// `Get-RDPropertiesCredential`, `Get-RDPropertiesConnectionAssignedCreds`).
#[test]
fn rocket_reads_display_resources_key_files_and_inline_users() {
    use remotish_core::properties::blocks;
    use remotish_core::rocket_native::KeyFile;
    let Some((dir, copy, env, password)) = fresh_copy("rocketaux") else { return };
    let mut store = RocketFileStore::open(&copy, &password).unwrap();
    let mut snap = store.load();
    assert!(snap.rocket_native_blocks);
    let folder = snap.add_folder(ids::ROOT_CONNECTIONS, "Remotish-visning").unwrap();
    let mut rdp = ConnectionSettings { protocol: Protocol::Rdp, host: "rdp7".into(), ..Default::default() };
    rdp.rdp.width = Some(1600);
    rdp.rdp.height = Some(900);
    rdp.rdp.color_depth = Some(24);
    rdp.rdp.redirect_clipboard = false;
    rdp.rdp.redirect_printers = true;
    rdp.rdp.redirect_drives = true;
    rdp.rdp.gateway = Some("gw.corp".into());
    let s_rdp = snap.add_connection(folder, "R-visning", &rdp).unwrap();
    let mut full = ConnectionSettings { protocol: Protocol::Rdp, host: "rdp8".into(), ..Default::default() };
    full.rdp.fullscreen = true;
    full.rdp.redirect_clipboard = true;
    let s_full = snap.add_connection(folder, "R-helskarm", &full).unwrap();
    let key = KeyFile {
        filename: Some(r"C:\nycklar\id_ed25519".into()),
        passphrase: Some("losen".into()),
        username: Some("nyckelanv".into()),
        private_key: Some("-----BEGIN OPENSSH PRIVATE KEY-----\nabc\n-----END OPENSSH PRIVATE KEY-----\n".into()),
        public_key: Some("ssh-ed25519 AAAAC3 test".into()),
    };
    let k = snap.add_key_file(ids::ROOT_CREDENTIALS, "Remotish-nyckel", &key).unwrap();
    let mut ossh = ConnectionSettings { protocol: Protocol::OpenSsh, host: "o7".into(), ..Default::default() };
    ossh.ssh.key_file_id = Some(k);
    let s_ossh = snap.add_connection(folder, "R-nyckel", &ossh).unwrap();
    let cred = snap.add_credential(ids::ROOT_CREDENTIALS, "Remotish-konto", &remotish_core::CredentialSettings { username: "kalle".into(), domain: Some("CORP".into()), ..Default::default() }).unwrap();
    // Användare direkt på anslutningen: inloggningsuppgiften som bär användaren åt Rocket.
    let mut inline = ConnectionSettings { protocol: Protocol::Ssh, host: "s7".into(), username: Some("direkt".into()), ..Default::default() };
    let s_inline = snap.add_connection(folder, "R-direkt", &inline).unwrap();
    let ic = snap.add_inline_credential(ids::ROOT_CREDENTIALS, s_inline, Uuid::nil(), "R-direkt (direkt)", &remotish_core::CredentialSettings { username: "direkt".into(), ..Default::default() }).unwrap();
    inline.rocket_inline_credential = Some(ic);
    let plan = snap.plan_connection_save(s_inline, Uuid::nil(), &inline).unwrap();
    snap.apply_connection_save(s_inline, Uuid::nil(), &inline, &plan).unwrap();
    store.apply(&snap.take_changes());
    store.save().unwrap();

    let script = format!(
        r#"{READ_BLOCK}
$keyType = $api.GetType('CloudAdminAPI.BaseIds.NodeTypeIds').GetField('KeyFile').GetValue($null)
function Read-KeyFile([string]$prefix, [guid]$itemId, [guid]$role) {{
  $item = $da.GetMethod('BaseItemGet', [type[]]@([guid])).Invoke($null, @($itemId))
  $data = $get.Invoke($null, @($item, $keyType, $role))
  $t = ($asms | Where-Object {{ $_.GetName().Name -eq 'PlugInSSHTelnet' }}).GetType('PlugInSSHTelnet.DataObjects.KeyFileProperties')
  $o = $sf.GetMethod('GetObjectFromXmlString').Invoke($null, @($t, $data))
  $prefix + "Filename=" + $o.Filename + ";Username=" + $o.Username + ";Passphrase=" + $o.Passphrase + ";PublicKey=" + $o.PublicKey + ";PrivateKeyStart=" + $o.PrivateKey.Substring(0, 15)
}}
Read-Block "DISP:" {s_rdp} {disp} CloudAdminCommon CloudAdminCommon.DataObjects.DisplayProperties
Read-Block "DISP2:" {s_full} {disp} CloudAdminCommon CloudAdminCommon.DataObjects.DisplayProperties
Read-Block "EXP:" {s_rdp} {exp} PlugInRDP PlugInRDP.DataObjects.RDPExperienceProperties
Read-Block "RES:" {s_rdp} {res} PlugInRDP PlugInRDP.DataObjects.RDPLocalResourcesProperties
Read-Block "GW:" {s_rdp} {gw} PlugInRDP PlugInRDP.DataObjects.RDPGatewayProperties
Read-Block "OSSH:" {s_ossh} {ossh_role} PlugInOpenSSH PlugInOpenSSH.DataObjects.OpenSSHConnectionProperties
Read-KeyFile "KEY:" {k} {key_role}
$c = Get-RDPropertiesCredential -ItemId {cred}
"CRED:Username=" + $c.Username + ";Domain=" + $c.Domain + ";AlwaysPromptForPassword=" + $c.AlwaysPromptForPassword
$a = Get-RDPropertiesConnectionAssignedCreds -ItemId {s_inline}
"INLINE:" + $a.CredentialsId
$ic = Get-RDPropertiesCredential -ItemId $a.CredentialsId
"INLINEUSER:" + $ic.Username
"#,
        disp = blocks::BASE_DISPLAY,
        exp = blocks::RDP_EXPERIENCE,
        res = blocks::RDP_RESOURCES,
        gw = blocks::RDP_GATEWAY,
        ossh_role = blocks::OPENSSH_CONNECTION,
        key_role = blocks::KEY_FILE_PROPERTIES,
    );
    let out = run_rocket(&env, "RemotishAux", &password, &script);
    let line = |prefix: &str| out.iter().find(|l| l.starts_with(prefix)).cloned().unwrap_or_else(|| panic!("{prefix} saknas i {out:?}"));
    let disp = line("DISP:");
    for (k, v) in [("AutoSize", "False"), ("ResolutionX", "1600"), ("ResolutionY", "900"), ("ConnectionPlace", "TabView")] {
        assert_eq!(field(&disp, k), Some(v), "BaseDisplay {k}: {disp}");
    }
    let disp2 = line("DISP2:");
    assert_eq!((field(&disp2, "ConnectionPlace"), field(&disp2, "AutoSize")), (Some("FullScreen"), Some("True")), "{disp2}");
    assert_eq!(field(&line("EXP:"), "ColorDepth"), Some("_24bit"), "{}", line("EXP:"));
    let res = line("RES:");
    for (k, v) in [("ClipBoard", "False"), ("Printer", "True"), ("LocalDrives", "True")] {
        assert_eq!(field(&res, k), Some(v), "RDP_Resources {k}: {res}");
    }
    let gw = line("GW:");
    assert_eq!((field(&gw, "UsageType"), field(&gw, "Servername")), (Some("UseThese"), Some("gw.corp")), "{gw}");
    assert_eq!(field(&line("OSSH:"), "KeyFileIdGuid"), Some(k.to_string().as_str()), "{}", line("OSSH:"));
    let kl = line("KEY:");
    for (f, v) in [("Filename", r"C:\nycklar\id_ed25519"), ("Username", "nyckelanv"), ("Passphrase", "losen"), ("PublicKey", "ssh-ed25519 AAAAC3 test"), ("PrivateKeyStart", "-----BEGIN OPEN")] {
        assert_eq!(field(&kl, f), Some(v), "KeyFileProperties {f}: {kl}");
    }
    assert_eq!(line("CRED:"), "CRED:Username=kalle;Domain=CORP;AlwaysPromptForPassword=True", "Rocket ser användaren, inget lösenord");
    assert_eq!(line("INLINE:"), format!("INLINE:{ic}"));
    assert_eq!(line("INLINEUSER:"), "INLINEUSER:direkt", "Rocket visar samma användare som Remotish");

    // Remotish ändrar visningen: Rockets egna fält i blocken bevaras.
    let mut store = RocketFileStore::open(&copy, &password).unwrap();
    let mut snap = store.load();
    let mut edited = snap.effective_connection(s_rdp, Uuid::nil()).unwrap().settings;
    assert_eq!((edited.rdp.width, edited.rdp.gateway.as_deref(), edited.rdp.redirect_printers), (Some(1600), Some("gw.corp"), true));
    edited.rdp.width = Some(1280);
    edited.rdp.height = Some(1024);
    edited.rdp.gateway = None;
    edited.rdp.redirect_printers = false;
    let plan = snap.plan_connection_save(s_rdp, Uuid::nil(), &edited).unwrap();
    snap.apply_connection_save(s_rdp, Uuid::nil(), &edited, &plan).unwrap();
    store.apply(&snap.take_changes());
    store.save().unwrap();
    let out = run_rocket(
        &env,
        "RemotishAux",
        &password,
        &format!(
            r#"{READ_BLOCK}
Read-Block "DISP:" {s_rdp} {disp} CloudAdminCommon CloudAdminCommon.DataObjects.DisplayProperties
Read-Block "RES:" {s_rdp} {res} PlugInRDP PlugInRDP.DataObjects.RDPLocalResourcesProperties
Read-Block "GW:" {s_rdp} {gw} PlugInRDP PlugInRDP.DataObjects.RDPGatewayProperties
"#,
            disp = blocks::BASE_DISPLAY,
            res = blocks::RDP_RESOURCES,
            gw = blocks::RDP_GATEWAY,
        ),
    );
    let line = |prefix: &str| out.iter().find(|l| l.starts_with(prefix)).cloned().unwrap_or_else(|| panic!("{prefix} saknas i {out:?}"));
    let disp = line("DISP:");
    assert_eq!((field(&disp, "ResolutionX"), field(&disp, "ResolutionY")), (Some("1280"), Some("1024")), "{disp}");
    assert_eq!(field(&line("RES:"), "Printer"), Some("False"));
    assert_eq!(field(&line("GW:"), "UsageType"), Some("DoNotUse"), "{}", line("GW:"));
    let _ = std::fs::remove_dir_all(dir);
}

/// FreeRDP:s egna block (`FreeRDP_Connection`, `FreeRDP_Experience`, `FreeRDP_Resources`,
/// `FreeRDP_Gateway`), anslutningens IP-/MAC-adress och egna fält (`ConnectionProperties`) och
/// inloggningsuppgiftens egna fält (`CredentialsProperties.Custom1–3`) som Remotish skrivit, lästa med
/// Rockets egen kod (`DataAccessor.PropertiesGet`, `SerializerFunctions`, `Get-RDPropertiesConnection`) och
/// expanderade med Rockets egen `VariableParser.ParseArgs`; och omvänt IP- och MAC-adress som Rockets
/// RD-PSAPI skrivit, lästa av Remotish.
#[test]
fn rocket_reads_freerdp_blocks_and_custom_fields() {
    use remotish_core::extapp::{ExtraVariables, VariableContext, expand_variables_with};
    use remotish_core::properties::blocks;
    let Some((dir, copy, env, password)) = fresh_copy("rocketfreerdp") else { return };
    let mut store = RocketFileStore::open(&copy, &password).unwrap();
    let mut snap = store.load();
    assert!(snap.rocket_native_blocks);
    let folder = snap.add_folder(ids::ROOT_CONNECTIONS, "Remotish-FreeRDP").unwrap();
    let mut f = ConnectionSettings { protocol: Protocol::FreeRdp, host: "frdp9".into(), port: Some(3392), ..Default::default() };
    f.rdp.admin_console = true;
    f.rdp.width = Some(1440);
    f.rdp.height = Some(900);
    f.rdp.color_depth = Some(24);
    f.rdp.redirect_clipboard = false;
    f.rdp.redirect_printers = true;
    f.rdp.gateway = Some("fgw.corp".into());
    let s_f = snap.add_connection(folder, "R-freerdp", &f).unwrap();
    let cred = snap
        .add_credential(
            ids::ROOT_CREDENTIALS,
            "Remotish-egna",
            &remotish_core::CredentialSettings { username: "egen".into(), custom1: Some("kc1".into()), custom3: Some("kc3".into()), ..Default::default() },
        )
        .unwrap();
    let ssh = ConnectionSettings {
        protocol: Protocol::Ssh,
        host: "srv9".into(),
        credential_id: Some(cred),
        ip_address: Some("10.9.8.7".into()),
        mac_address: Some("00-11-22-33-44-55".into()),
        custom1: Some("rack 4".into()),
        custom3: Some("ägare".into()),
        ..Default::default()
    };
    let s_ssh = snap.add_connection(folder, "R-egna", &ssh).unwrap();
    store.apply(&snap.take_changes());
    store.save().unwrap();

    let template = "%IpAddress%|%MacAddress%|%Custom1%|%Custom2%|%Custom3%|%CustomCred1%|%CustomCred2%|%CustomCred3%";
    // Rockets `VariableParser.ParseArgs(text, itemId)` slår inte upp inloggningsuppgiften i RD-PSAPI:s
    // fristående sammanhang (även `%Username%` blir tomt, också för en uppgift som Rocket själv skapat),
    // så `%CustomCred1–3%` jämförs via `CredentialsProperties` och anslutningens variabler via `ParseArgs`.
    let conn_template = "%IpAddress%|%MacAddress%|%Custom1%|%Custom2%|%Custom3%";
    let script = format!(
        r#"{READ_BLOCK}
[Reflection.Assembly]::LoadFrom([IO.Path]::Combine([IO.Directory]::GetCurrentDirectory(), 'PlugInFreeRDP.dll')) | Out-Null
$asms = [AppDomain]::CurrentDomain.GetAssemblies()
$credType = $api.GetType('CloudAdminAPI.BaseIds.NodeTypeIds').GetField('Credential').GetValue($null)
function Read-Cred([string]$prefix, [guid]$itemId, [guid]$role) {{
  $item = $da.GetMethod('BaseItemGet', [type[]]@([guid])).Invoke($null, @($itemId))
  $data = $get.Invoke($null, @($item, $credType, $role))
  $t = $common.GetType('CloudAdminCommon.DataObjects.CredentialsProperties')
  $o = $sf.GetMethod('GetObjectFromXmlString').Invoke($null, @($t, $data))
  $prefix + "Username=" + $o.Username + ";Custom1=" + $o.Custom1 + ";Custom2=" + $o.Custom2 + ";Custom3=" + $o.Custom3
}}
Read-Block "FCONN:" {s_f} {fconn} PlugInFreeRDP PlugInFreeRDP.DataObjects.FreeRdpConnectionProperties
Read-Block "FEXP:" {s_f} {fexp} PlugInFreeRDP PlugInFreeRDP.DataObjects.FreeRdpExperienceProperties
Read-Block "FRES:" {s_f} {fres} PlugInFreeRDP PlugInFreeRDP.DataObjects.FreeRdpLocalResourcesProperties
Read-Block "FGW:" {s_f} {fgw} PlugInFreeRDP PlugInFreeRDP.DataObjects.FreeRdpGatewayProperties
Read-Block "CP:" {s_ssh} {cp} CloudAdminCommon CloudAdminCommon.DataObjects.ConnectionProperties
Read-Cred "CRED:" {cred} {credprops}
$p = Get-RDPropertiesConnection -ItemId {s_ssh}
"PS:" + $p.IpAddress + "|" + $p.MacAddress
$vp = $common.GetType('CloudAdminCommon.Helper.VariableParser').GetMethod('ParseArgs', [type[]]@([string], [guid]))
"VARS:" + $vp.Invoke($null, @("{conn_template}", [guid]"{s_ssh}"))
$n = New-RDBaseItem -ParentItemId {folder} -ItemType Connection -Text "Rocket-ip"
Set-RDPropertiesConnection -ItemId $n.ItemId -Destination "rip9" -Protocol RDP -IpAddress "192.168.7.7" -MacAddress "AA:BB:CC:DD:EE:FF"
"NEW:" + $n.ItemId
"#,
        fconn = blocks::FREERDP_CONNECTION,
        fexp = blocks::FREERDP_EXPERIENCE,
        fres = blocks::FREERDP_RESOURCES,
        fgw = blocks::FREERDP_GATEWAY,
        cp = blocks::CONNECTION_PROPERTIES,
        credprops = blocks::CREDENTIAL_PROPERTIES,
    );
    let out = run_rocket(&env, "RemotishAux", &password, &script);
    let line = |prefix: &str| out.iter().find(|l| l.starts_with(prefix)).cloned().unwrap_or_else(|| panic!("{prefix} saknas i {out:?}"));
    let fc = line("FCONN:");
    for (k, v) in [("Port", "3392"), ("ConnectToConsole", "True"), ("UseMultiMonitor", "False"), ("AutoReconnect", "True")] {
        assert_eq!(field(&fc, k), Some(v), "FreeRDP_Connection {k}: {fc}");
    }
    let fe = line("FEXP:");
    for (k, v) in [("ColorDepth", "_24bit"), ("UseCustomResolution", "True"), ("ResolutionWidth", "1440"), ("ResolutionHeight", "900"), ("DynamicResolution", "True")] {
        assert_eq!(field(&fe, k), Some(v), "FreeRDP_Experience {k}: {fe}");
    }
    let fr = line("FRES:");
    for (k, v) in [("ClipBoard", "False"), ("Printer", "True"), ("LocalDrives", "False")] {
        assert_eq!(field(&fr, k), Some(v), "FreeRDP_Resources {k}: {fr}");
    }
    let fg = line("FGW:");
    assert_eq!((field(&fg, "UsageType"), field(&fg, "Servername"), field(&fg, "UseSharedCreds")), (Some("UseThese"), Some("fgw.corp"), Some("True")), "{fg}");
    let cp = line("CP:");
    for (k, v) in [("IpAddress", "10.9.8.7"), ("MacAddress", "00-11-22-33-44-55"), ("Custom1", "rack 4"), ("Custom2", ""), ("Custom3", "ägare"), ("Destination", "srv9")] {
        assert_eq!(field(&cp, k), Some(v), "ConnectionProperties {k}: {cp}");
    }
    assert_eq!(line("CRED:"), "CRED:Username=egen;Custom1=kc1;Custom2=;Custom3=kc3");
    assert_eq!(line("PS:"), "PS:10.9.8.7|00-11-22-33-44-55");
    // Rockets egen expansion och Remotish ger samma text.
    let rocket_vars = line("VARS:").trim_start_matches("VARS:").to_string();
    assert_eq!(rocket_vars, "10.9.8.7|00-11-22-33-44-55|rack 4||ägare");
    let rocket_item = Uuid::parse_str(line("NEW:").trim_start_matches("NEW:")).unwrap();

    // Remotish läser det Rocket skrev, och FreeRDP-blocken tillbaka med Rockets regler.
    let back = RocketFileStore::open(&copy, &password).unwrap().load();
    let e = back.effective_connection(s_ssh, Uuid::nil()).unwrap().settings;
    let c = back.effective_credential(cred, Uuid::nil()).unwrap();
    let ctx = VariableContext { name: "R-egna", description: "", external_id: "", settings: Some(&e), password: None, custom: None };
    let f = |v: Option<String>| v.unwrap_or_default();
    let extra = ExtraVariables { credential_custom: [f(c.custom1), f(c.custom2), f(c.custom3)], ..Default::default() };
    assert_eq!(expand_variables_with(conn_template, &ctx, &extra), rocket_vars, "Remotish expanderar som Rockets VariableParser");
    assert_eq!(expand_variables_with(template, &ctx, &extra), format!("{rocket_vars}|kc1||kc3"), "egna fält på inloggningsuppgiften");
    let r = back.connection_settings(rocket_item).unwrap();
    assert_eq!((r.ip_address.as_deref(), r.mac_address.as_deref()), (Some("192.168.7.7"), Some("AA:BB:CC:DD:EE:FF")));
    // Utan Remotish block: Rockets FreeRDP-block ger inställningarna.
    let mut rocket_only = back.clone();
    rocket_only.properties.retain(|p| p.role_property_id != remotish_core::settings::REMOTISH_CONNECTION_BLOCK);
    let ef = rocket_only.effective_connection(s_f, Uuid::nil()).unwrap().settings;
    assert_eq!(
        (ef.protocol, ef.port, ef.rdp.admin_console, ef.rdp.width, ef.rdp.height, ef.rdp.color_depth, ef.rdp.redirect_clipboard, ef.rdp.redirect_printers, ef.rdp.gateway.as_deref()),
        (Protocol::FreeRdp, Some(3392), true, Some(1440), Some(900), Some(24), false, true, Some("fgw.corp"))
    );
    let _ = std::fs::remove_dir_all(dir);
}
