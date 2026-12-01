//! Rockets `InternalSettings` (`LastUsedCredsItems`, `MultipleConnectionOptions`) i miljön, jämfört med
//! **Rocket-klientens egen kod** (RD-PSAPI via `tools/rocket-verify`) mot den Rocket-skapade
//! databasmiljön (`REMOTISH_ROCKET_SQL_ENV`/`_DB`):
//!
//! 1. Rocket anger sin användare (`DataAccessor.UserId`).
//! 2. Remotish lägger en senast använd inloggningsuppgift och en profil i användarens block
//!    `UserSettings_Internal` och sparar med Rockets procedurer.
//! 3. Rocket läser dem med `ConfigDataAccessor.InternalSettings` och lägger själv till en tillfällig
//!    inloggning (`DataAccessor.AddLastUsedCredentialsItem`) och en profil (`set_InternalSettings`).
//! 4. Remotish läser Rockets poster.
//!
//! Användarens ursprungliga rad återställs efteråt.

use remotish_core::rocket_internal::{self, LastUsed, ProfileOptions};
use remotish_core::{Change, ids};
use remotish_store_rocket_sql::{RocketSqlStore, SqlCredentials, SqlTarget};
use std::path::PathBuf;
use uuid::{Uuid, uuid};

const CRED: Uuid = uuid!("7E571200-0000-0000-0000-0000000000C1");

fn mssql() -> Option<(String, u16, String, String)> {
    let spec = std::env::var("REMOTISH_TEST_MSSQL").ok()?;
    let p: Vec<&str> = spec.splitn(4, ',').collect();
    Some((p[0].into(), p[1].parse().unwrap(), p[2].into(), p[3].into()))
}

fn target(db: &str) -> SqlTarget {
    let (server, port, user, password) = mssql().unwrap();
    SqlTarget {
        server,
        instance: None,
        port: Some(port),
        database: db.into(),
        auth_type: remotish_core::SqlAuthType::SqlUsernamePassword,
        credentials: SqlCredentials::SqlLogin { username: user, password },
        trust_server_certificate: true,
    }
}

fn verifier() -> Option<PathBuf> {
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tools/rocket-verify/bin/Release/net10.0-windows/rocket-verify.exe");
    p.exists().then_some(p)
}

fn run_rocket(dir: &std::path::Path, env_name: &str, ps: &str) -> Vec<String> {
    let env = std::path::Path::new(&std::env::var_os("APPDATA").unwrap()).join("Rocket Remote Desktop").join("20.0").join("environments.json");
    let script = dir.join("internal.ps1");
    std::fs::write(&script, ps).unwrap();
    let mut cmd = std::process::Command::new(verifier().unwrap());
    cmd.arg(&env).arg(env_name).arg("-").arg(&script);
    if let Ok(private) = std::env::var("REMOTISH_ROCKET_SQL_PRIVATE_PASSWORD") {
        cmd.arg(private);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let out = cmd.output().unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    assert!(out.status.success(), "Rockets klient misslyckades:\n{stdout}\n{}", String::from_utf8_lossy(&out.stderr));
    stdout.lines().map(str::to_string).collect()
}

fn get(lines: &[String], k: &str) -> String {
    lines.iter().find_map(|l| l.strip_prefix(&format!("{k}|"))).unwrap_or_else(|| panic!("{k} saknas: {lines:?}")).to_string()
}

#[tokio::test]
async fn rocket_and_remotish_share_internal_settings() {
    let (Ok(env_name), Ok(db)) = (std::env::var("REMOTISH_ROCKET_SQL_ENV"), std::env::var("REMOTISH_ROCKET_SQL_DB")) else {
        eprintln!("hoppar över: ingen Rocket-skapad databasmiljö angiven (REMOTISH_ROCKET_SQL_ENV)");
        return;
    };
    assert!(mssql().is_some() && verifier().is_some(), "REMOTISH_TEST_MSSQL och rocket-verify.exe krävs");
    let dir = std::env::temp_dir().join(format!("remotish-rocket-internal-{}", Uuid::new_v4().simple()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut store = RocketSqlStore::connect(&target(&db)).await.unwrap();

    // 1. Rockets användare.
    let user: Uuid = get(&run_rocket(&dir, &env_name, "\"USER|\" + [CloudAdminCommon.Access.DataAccessor]::UserId\n"), "USER").parse().unwrap();
    let before = store.load().await.unwrap();
    let original = before.properties.iter().find(|p| p.item_id == ids::GLOBAL_SETTINGS_ITEM && p.user_id == user && p.role_property_id == rocket_internal::INTERNAL_SETTINGS).cloned();

    let outcome = async {
        // 2. Remotish skriver.
        let mut snap = before.clone();
        rocket_internal::add_last_used(&mut snap, user, LastUsed::Credential { id: CRED, name: "Remotish-konto".into() });
        rocket_internal::add_profile(&mut snap, user, "Remotish-profil", &ProfileOptions { protocol: Some(4), credentials: Some(Uuid::nil()), place: Some(2), console: true, via_ip: false });
        let changes = std::mem::take(&mut snap.changes);
        store.apply(&changes).await.unwrap();

        // 3. Rocket läser och skriver.
        let ps = r#"
$I = [CloudAdminCommon.Access.ConfigDataAccessor]::InternalSettings
$l = $I.LastUsedCredsItems[0]
"LAST|" + $l.Id + "|" + $l.DisplayName
$m = $I.MultipleConnectionOptions[0]
"PROFILE|" + $m.Name + "|" + $m.ConnectionOptions.SetProtocol + "|" + [int]$m.ConnectionOptions.Protocol + "|" + [int]$m.ConnectionOptions.Place + "|" + $m.ConnectionOptions.SetCreds + "|" + $m.ConnectionOptions.Console
$p = [CloudAdminCommon.DataObjects.CredentialsParameter]::new()
$p.CredentialsProperties = [CloudAdminCommon.DataObjects.CredentialsProperties]::new()
$p.CredentialsProperties.Username = 'rocketanv'
$p.CredentialsProperties.Domain = 'CORP'
[CloudAdminCommon.Access.DataAccessor]::AddLastUsedCredentialsItem($p)
$I = [CloudAdminCommon.Access.ConfigDataAccessor]::InternalSettings
$o = [CloudAdminCommon.DataObjects.MultipleConnectionOptions]::new()
$o.Name = 'Rocket-profil'
$o.ConnectionOptions = [CloudAdminCommon.DataObjects.ConnectionOptions]::new()
$o.ConnectionOptions.SetConnectIP = $true
$I.MultipleConnectionOptions.Insert(0, $o)
[CloudAdminCommon.Access.ConfigDataAccessor]::InternalSettings = $I
"END"
"#;
        let lines = run_rocket(&dir, &env_name, ps);
        assert!(lines.iter().any(|l| l == "END"), "{lines:?}");
        assert_eq!(get(&lines, "LAST"), format!("{CRED}|Remotish-konto"), "Rocket läser Remotish senast använda");
        assert_eq!(get(&lines, "PROFILE"), "Remotish-profil|True|4|2|True|True", "Rocket läser Remotish profil");

        // 4. Remotish läser Rockets poster.
        let after = store.load().await.unwrap();
        let last = rocket_internal::last_used(&after, user);
        assert_eq!(last[0], LastUsed::Custom { username: "rocketanv".into(), domain: "CORP".into() }, "Rockets tillfälliga inloggning först");
        assert_eq!(last[1], LastUsed::Credential { id: CRED, name: "Remotish-konto".into() });
        let profiles = rocket_internal::profiles(&after, user);
        assert_eq!(profiles[0].0, "Rocket-profil");
        assert!(profiles[0].1.via_ip && profiles[0].1.protocol.is_none());
        assert_eq!(profiles[1].0, "Remotish-profil");
    }
    .await;

    // Användarens ursprungliga rad tillbaka.
    let restore = match original {
        Some(p) => Change::UpsertProperty(p),
        None => Change::DeleteProperty { item_id: ids::GLOBAL_SETTINGS_ITEM, user_id: user, role_property_id: rocket_internal::INTERNAL_SETTINGS },
    };
    store.apply(&[restore]).await.unwrap();
    let _ = std::fs::remove_dir_all(dir);
    outcome
}
