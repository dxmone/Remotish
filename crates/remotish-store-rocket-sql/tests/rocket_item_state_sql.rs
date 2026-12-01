//! Rockets objektstatus (check-out/check-in) jämförd med **Rocket-klientens egen kod** (RD-PSAPI via
//! `tools/rocket-verify`) mot den Rocket-skapade databasmiljön (`REMOTISH_ROCKET_SQL_ENV`/`_DB`).
//!
//! 1. Remotish skriver miljöns `LockStatusSettings` (blocket `EnvironmentSettings_LockStatus`) och en
//!    rad i `ItemState` med Rockets procedur. Rocket läser inställningen
//!    (`ConfigDataAccessor.LockStatusSettings`) och raden (`DataAccessor.ItemStateRefreshAll` +
//!    `ItemStateGet`: typ, användare, användarnamn, kommentar, `AutoCheckin`, `ExtraTag`, start och slut).
//! 2. Rocket checkar ut ett annat objekt (`DataAccessor.ItemStateSet(objekt, Checkout, kommentar, true)`)
//!    och Remotish läser raden: `Start` i UTC, `End` = `DateTime.MaxValue` (avrundat i `datetime`),
//!    `ExtraTag` "Client:<dator>" med `LogClientInfo`.
//! 3. Rockets `ItemStateSet` byter inte typ på en befintlig rad (procedurens `UPDATE … WHERE StateType`):
//!    efter Rockets `ItemStateSet(objekt, CheckoutAndConnected)` står databasen kvar på Checkout, och
//!    Remotish procedur ger samma resultat.
//!
//! Testets objekt (prefix 7E571000) och inställningsblocket tas bort efteråt (blocket återställs om
//! miljön hade ett).

use remotish_core::item_state::{self, ItemState, LockAction, LockStatusSettings, StateType};
use remotish_core::{NodeType, SqlAuthType, ids};
use remotish_store_rocket_sql::{RocketSqlStore, SqlCredentials, SqlTarget};
use std::path::PathBuf;
use uuid::{Uuid, uuid};

const NIL: Uuid = Uuid::nil();
const FOLDER: Uuid = uuid!("7E571000-0000-0000-0000-0000000000F1");
const MINE: Uuid = uuid!("7E571000-0000-0000-0000-000000000C01");
const ROCKETS: Uuid = uuid!("7E571000-0000-0000-0000-000000000C02");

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
        auth_type: SqlAuthType::SqlUsernamePassword,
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
    let script = dir.join("itemstate.ps1");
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

/// PowerShell i Rockets klient efter inloggningen. Rader: `NAMN|värde…`.
fn rocket_script() -> String {
    format!(
        r#"
$D = [CloudAdminCommon.Access.DataAccessor]
$all = [Reflection.BindingFlags]'Public,NonPublic,Static'
$L = [CloudAdminCommon.Access.ConfigDataAccessor]::LockStatusSettings
"SETTINGS|" + $L.ActivateTracking + "|" + [int]$L.ActionOnLocked + "|" + [int]$L.ActionOnConnected + "|" + $L.RequireCommentOnCheckout + "|" + $L.LogClientInfo
"ME|" + $D::UserId
$null = $D.GetMethod("ItemStateRefreshAll", $all).Invoke($null, @())
$s = $D::ItemStateGet([guid]'{MINE}')
if ($s -eq $null) {{ "MINE|null" }} else {{ "MINE|" + [int]$s.StateType + "|" + $s.UserId + "|" + $s.UserName + "|" + [Convert]::ToBase64String([Text.Encoding]::UTF8.GetBytes($s.Comment)) + "|" + $s.AutoCheckin + "|" + $s.ExtraTag + "|" + $s.Start.ToString("o") + "|" + $s.End.ToString("o") }}
$it = $D::BaseItemGet([guid]'{ROCKETS}')
if ($it -eq $null) {{ "MISSING|{ROCKETS}" }} else {{
  $set4 = $D.GetMethods($all) | Where-Object {{ $_.Name -eq "ItemStateSet" -and $_.GetParameters().Count -eq 4 }}
  $null = $set4.Invoke($null, @($it, [CloudAdminAPI.BaseIds.ItemStateTypes]::Checkout, "Rocket checkar ut", $true))
  "SET|1"
  $D::ItemStateSet($it, [CloudAdminAPI.BaseIds.ItemStateTypes]::CheckoutAndConnected)
  $c = $D::ItemStateGet([guid]'{ROCKETS}')
  "CACHE|" + [int]$c.StateType
}}
"END"
"#
    )
}

#[tokio::test]
async fn rocket_reads_and_writes_item_state_like_remotish() {
    let (Ok(env_name), Ok(db)) = (std::env::var("REMOTISH_ROCKET_SQL_ENV"), std::env::var("REMOTISH_ROCKET_SQL_DB")) else {
        eprintln!("hoppar över: ingen Rocket-skapad databasmiljö angiven (REMOTISH_ROCKET_SQL_ENV)");
        return;
    };
    assert!(mssql().is_some() && verifier().is_some(), "REMOTISH_TEST_MSSQL och rocket-verify.exe krävs");
    let dir = std::env::temp_dir().join(format!("remotish-itemstate-{}", Uuid::new_v4().simple()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut store = RocketSqlStore::connect(&target(&db)).await.unwrap();
    assert!(store.item_state_supported().await.unwrap(), "databasen har Rockets ItemState");
    let ls = item_state::LOCK_STATUS_SETTINGS;
    let gs = ids::GLOBAL_SETTINGS_ITEM;
    let settings = LockStatusSettings { activate_tracking: true, require_comment_on_checkout: true, log_client_info: true, action_on_locked: LockAction::Warning, action_on_connected: LockAction::Nothing, ..Default::default() };
    let test_block = item_state::encode_lock_status_settings(&settings);
    // Ett block som en avbruten körning lämnat kvar räknas inte som miljöns eget.
    let original = store
        .query_strings(&format!("SELECT Data FROM ItemProperties WHERE ItemId = '{gs}' AND RolePropertyId = '{ls}' AND UserId = '{NIL}'"))
        .await
        .unwrap()
        .into_iter()
        .next()
        .filter(|d| *d != test_block);
    let purge = "DELETE FROM ItemState WHERE CAST(ItemId AS nvarchar(36)) LIKE '7E571000%';
         DELETE FROM ItemProperties WHERE CAST(ItemId AS nvarchar(36)) LIKE '7E571000%';
         DELETE FROM Items WHERE CAST(ItemId AS nvarchar(36)) LIKE '7E571000%';";
    store.execute_script(purge).await.unwrap();

    let outcome = async {
        // Objekten med Rockets procedurer.
        store
            .execute_script(&format!(
                "EXEC BaseItemSet '{FOLDER}', '{}', '{NIL}', N'Objektstatus-test', '{}', N'', NULL, NULL, 0;
                 EXEC BaseItemSet '{MINE}', '{FOLDER}', '{NIL}', N'Utcheckad av Remotish', '{}', N'', NULL, NULL, 0;
                 EXEC BaseItemSet '{ROCKETS}', '{FOLDER}', '{NIL}', N'Utcheckad av Rocket', '{}', N'', NULL, NULL, 0;",
                ids::ROOT_CONNECTIONS,
                NodeType::FolderConnections.guid(),
                NodeType::Connection.guid(),
                NodeType::Connection.guid(),
            ))
            .await
            .unwrap();
        store.execute_script(&format!("EXEC PropertiesSet '{gs}', '{NIL}', '{ls}', N'{test_block}'")).await.unwrap();
        let snap = store.load().await.unwrap();
        assert_eq!(snap.lock_status_settings(), settings, "Remotish läser sitt eget block");

        // Min rad i Users: Rocket registrerar den vid inloggningen; den första körningen ger id:t.
        let first = run_rocket(&dir, &env_name, &rocket_script());
        let me = first.iter().find_map(|l| l.strip_prefix("ME|")).map(|s| Uuid::parse_str(s.trim()).unwrap()).expect("Rockets UserId");
        // Rensa Rockets rad från första körningen och skriv Remotish rad.
        store.item_state_remove(ROCKETS).await.unwrap();
        let machine = std::env::var("COMPUTERNAME").unwrap_or_default();
        let mine = item_state::new_state(MINE, StateType::Checkout, me, "Remotish-underhåll", true, &settings, &machine);
        store.item_state_set(&mine).await.unwrap();
        let lines = run_rocket(&dir, &env_name, &rocket_script());
        assert!(lines.iter().any(|l| l == "END"), "{lines:?}");
        let get = |k: &str| lines.iter().find_map(|l| l.strip_prefix(&format!("{k}|"))).unwrap_or_else(|| panic!("{k} saknas: {lines:?}")).to_string();

        // 1. Rocket läser inställningen och Remotish rad.
        assert_eq!(get("SETTINGS"), "True|1|0|True|True", "Rockets LockStatusSettings ur Remotish block");
        let m: Vec<String> = get("MINE").split('|').map(str::to_string).collect();
        assert_eq!((m[0].as_str(), Uuid::parse_str(&m[1]).unwrap()), ("1", me), "typ och användare: {m:?}");
        let snap = store.load().await.unwrap();
        assert_eq!(m[2], item_state::display_name(&snap.security.users, me), "Rockets ConsoleUserNameGet = Remotish display_name");
        // Kommentaren skickas base64-kodad (konsolens teckentabell är inte UTF-8).
        use base64::Engine as _;
        let comment = String::from_utf8(base64::engine::general_purpose::STANDARD.decode(&m[3]).unwrap()).unwrap();
        assert_eq!((comment.as_str(), m[4].as_str(), m[5].as_str()), ("Remotish-underhåll", "True", format!("Client:{machine}").as_str()));
        let start = chrono::DateTime::parse_from_rfc3339(&m[6]).expect("start");
        assert!((start.with_timezone(&chrono::Utc) - mine.start).num_seconds().abs() <= 1, "start {start} mot {}", mine.start);
        assert!(m[7].starts_with("9999-12-31T23:59:59.99"), "slut = DateTime.MaxValue: {}", m[7]);

        // 2. Rocket checkar ut; Remotish läser Rockets rad.
        assert_eq!(get("SET"), "1");
        assert_eq!(get("CACHE"), "2", "Rockets cache har CheckoutAndConnected");
        let rows = store.item_states().await.unwrap();
        let r: &ItemState = rows.iter().find(|r| r.item_id == ROCKETS).expect("Rockets rad");
        assert_eq!((r.user_id, r.comment.as_str(), r.auto_checkin, r.extra_tag.clone()), (me, "Rocket checkar ut", true, format!("Client:{machine}")));
        assert_eq!(r.end, item_state::end_of_time(), "DateTime.MaxValue i datetime");
        assert!((chrono::Utc::now() - r.start).num_seconds().abs() < 300, "start i UTC: {}", r.start);
        // 3. Typbytet ändrade inte databasen (procedurens UPDATE … WHERE StateType).
        assert_eq!(r.state_type, StateType::Checkout, "databasen står kvar på Checkout");
        let mut moved = r.clone();
        moved.state_type = StateType::CheckoutAndConnected;
        store.item_state_set(&moved).await.unwrap();
        let again = store.item_states().await.unwrap();
        assert_eq!(again.iter().find(|x| x.item_id == ROCKETS).unwrap().state_type, StateType::Checkout, "Remotish anrop ger samma resultat");
        assert_eq!(again.iter().filter(|x| x.item_id == ROCKETS).count(), 1);
        store.item_state_remove(ROCKETS).await.unwrap();
        assert!(store.item_states().await.unwrap().iter().all(|x| x.item_id != ROCKETS));
    }
    .await;

    store.execute_script(purge).await.unwrap();
    match original {
        Some(data) => store.execute_script(&format!("EXEC PropertiesSet '{gs}', '{NIL}', '{ls}', N'{}'", data.replace('\'', "''"))).await.unwrap(),
        None => store.execute_script(&format!("DELETE FROM ItemProperties WHERE ItemId = '{gs}' AND RolePropertyId = '{ls}' AND UserId = '{NIL}'")).await.unwrap(),
    }
    let _ = std::fs::remove_dir_all(dir);
    outcome
}
