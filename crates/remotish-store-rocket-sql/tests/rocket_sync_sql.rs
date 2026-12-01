//! Rockets CSV-synkroll jämförd med **Rocket-klientens egen kod** (RD-PSAPI via `tools/rocket-verify`)
//! mot den Rocket-skapade databasmiljön (`REMOTISH_ROCKET_SQL_ENV`/`_DB`).
//!
//! 1. Remotish skriver blocket `Sync_Folder_Csv` (Rockets `CsvProperties`) på två mappar och rollen
//!    `Sync_Csv` med Rockets procedur `BaseItemRolesAdd`. Rocket läser blocket med
//!    `SerializerFunctions.GetObjectFromXmlString` (källa, avgränsare, `DeleteOption`, `LastSync` som
//!    Remotish skrev) och kör sin egen synk på den första mappen (`PlugInSync.SyncSilent("CSV", mapp)`).
//! 2. Remotish kör sin CSV-synk på den andra mappen med samma fil: samma mappar, namn, mål, portar,
//!    beskrivningar och protokoll som Rocket skapade. Remotish synk på Rockets mapp ändrar ingenting
//!    (samma jämförelse på namnet), och Rockets `LastSync` läses av Remotish.
//!
//! Testets objekt (prefix 7E571100) tas bort efteråt.

use remotish_core::rocket_sync::{self, CsvSyncSettings, DeleteOption};
use remotish_core::{NodeType, Protocol, Snapshot, ids};
use remotish_store_rocket_sql::{RocketSqlStore, SqlCredentials, SqlTarget};
use std::path::PathBuf;
use uuid::{Uuid, uuid};

const NIL: Uuid = Uuid::nil();
const ROCKET_FOLDER: Uuid = uuid!("7E571100-0000-0000-0000-0000000000F1");
const REMOTISH_FOLDER: Uuid = uuid!("7E571100-0000-0000-0000-0000000000F2");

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
    let script = dir.join("sync.ps1");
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

/// Rockets klient: läser Remotish block på den andra mappen och kör sin CSV-synk på den första.
fn rocket_script() -> String {
    format!(
        r#"
$dir = 'C:\Program Files\Rocket Remote Desktop 2027'
$null = [Reflection.Assembly]::LoadFrom("$dir\PlugInSync.dll")
$D = [CloudAdminCommon.Access.DataAccessor]
$it = $D::BaseItemGet([guid]'{REMOTISH_FOLDER}')
$p = $D::PropertiesGet($it, [CloudAdminAPI.BaseIds.NodeTypeIds]::FolderConnections, [CloudAdminAPI.BaseIds.NodeRolePropertyIds]::Sync_Folder_Csv)
$csv = [CommonHelper.Helper.SerializerFunctions]::GetObjectFromXmlString([PlugInSync.DataObjects.CsvProperties], $p)
"READ|" + [Convert]::ToBase64String([Text.Encoding]::UTF8.GetBytes($csv.SourceFile)) + "|" + [int][char]$csv.Delimiter + "|" + [int]$csv.DeleteOption + "|" + $csv.LastSync.ToString("o")
$plugin = [PlugInSync.PlugInSync]::new()
"SYNC|" + $plugin.SyncSilent("CSV", [guid]'{ROCKET_FOLDER}', $null, $null)
"END"
"#
    )
}

const CSV: &str = "ConnectionName,ConnectionDestination,ConnectionDescription,ConnectionProtocol,FolderName,ConnectionPort\n\
web01,web01.corp.local,Webbserver,RDP,,\n\
db01,db01.corp.local,Databas,SSH,Servrar\\Databas,2222\n\
app01,app01.corp.local,,VNC,Servrar,\n\
trasig,rad\n";

/// Mappens innehåll som (sökväg, namn, värd, port, protokoll, beskrivning), sorterat.
fn contents(s: &Snapshot, folder: Uuid) -> Vec<(String, String, String, Option<u16>, Protocol, String)> {
    let mut out = Vec::new();
    let mut stack = vec![(folder, String::new())];
    while let Some((parent, path)) = stack.pop() {
        for i in s.items.iter().filter(|i| i.parent_id == parent && i.user_id.is_nil()) {
            if i.node_type.is_folder() {
                stack.push((i.id, format!("{path}\\{}", i.text)));
            } else {
                let e = s.effective_connection(i.id, NIL).expect("anslutningens inställningar").settings;
                out.push((path.clone(), i.text.clone(), e.host, e.port.filter(|p| Some(*p) != e.protocol.default_port()), e.protocol, i.description.clone().unwrap_or_default()));
            }
        }
    }
    out.sort_by(|a, b| (&a.0, &a.1).cmp(&(&b.0, &b.1)));
    out
}

#[tokio::test]
async fn rocket_runs_csv_sync_configured_by_remotish_like_remotish() {
    let (Ok(env_name), Ok(db)) = (std::env::var("REMOTISH_ROCKET_SQL_ENV"), std::env::var("REMOTISH_ROCKET_SQL_DB")) else {
        eprintln!("hoppar över: ingen Rocket-skapad databasmiljö angiven (REMOTISH_ROCKET_SQL_ENV)");
        return;
    };
    assert!(mssql().is_some() && verifier().is_some(), "REMOTISH_TEST_MSSQL och rocket-verify.exe krävs");
    let dir = std::env::temp_dir().join(format!("remotish-rocket-sync-{}", Uuid::new_v4().simple()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("servrar.csv");
    std::fs::write(&file, CSV).unwrap();
    let mut store = RocketSqlStore::connect(&target(&db)).await.unwrap();
    // Allt testet skapar (även Rockets synkade objekt under mapparna) tas bort efteråt.
    let purge = format!(
        "WITH t AS (SELECT ItemId FROM Items WHERE ItemId IN ('{ROCKET_FOLDER}', '{REMOTISH_FOLDER}') UNION ALL SELECT i.ItemId FROM Items i JOIN t ON i.ParentItemId = t.ItemId)
         SELECT ItemId INTO #doomed FROM t;
         DELETE FROM ItemProperties WHERE ItemId IN (SELECT ItemId FROM #doomed);
         DELETE FROM ItemPropertiesUsage WHERE ItemId IN (SELECT ItemId FROM #doomed);
         DELETE FROM ItemRoles WHERE ItemId IN (SELECT ItemId FROM #doomed);
         DELETE FROM Logs WHERE ItemId IN (SELECT ItemId FROM #doomed);
         DELETE FROM ItemOrder WHERE ItemId IN (SELECT ItemId FROM #doomed);
         DELETE FROM ItemSort WHERE ItemId IN (SELECT ItemId FROM #doomed);
         DELETE FROM Items WHERE ItemId IN (SELECT ItemId FROM #doomed);
         DROP TABLE #doomed;"
    );
    store.execute_script(&purge).await.unwrap();

    let outcome = async {
        let settings = CsvSyncSettings { source_file: file.to_string_lossy().into_owned(), delimiter: ',', delete_option: DeleteOption::Delete, ..Default::default() };
        let block = rocket_sync::encode_csv(None, &settings);
        let stamped = rocket_sync::with_last_sync(&block, chrono::DateTime::parse_from_rfc3339("2026-11-24T08:15:30Z").unwrap().with_timezone(&chrono::Utc)).unwrap();
        let fc = NodeType::FolderConnections.guid();
        store
            .execute_script(&format!(
                "EXEC BaseItemSet '{ROCKET_FOLDER}', '{root}', '{NIL}', N'CSV-synk Rocket', '{fc}', N'', NULL, NULL, 0;
                 EXEC BaseItemSet '{REMOTISH_FOLDER}', '{root}', '{NIL}', N'CSV-synk Remotish', '{fc}', N'', NULL, NULL, 0;
                 EXEC BaseItemRolesAdd '{ROCKET_FOLDER}', '{role}';
                 EXEC BaseItemRolesAdd '{REMOTISH_FOLDER}', '{role}';
                 EXEC PropertiesSet '{ROCKET_FOLDER}', '{NIL}', '{csv}', N'{block}';
                 EXEC PropertiesSet '{REMOTISH_FOLDER}', '{NIL}', '{csv}', N'{stamped}';",
                root = ids::ROOT_CONNECTIONS,
                role = rocket_sync::roles::SYNC_CSV,
                csv = rocket_sync::blocks::SYNC_FOLDER_CSV,
            ))
            .await
            .unwrap();

        // 1. Rocket läser Remotish block och kör sin synk.
        let lines = run_rocket(&dir, &env_name, &rocket_script());
        assert!(lines.iter().any(|l| l == "END"), "{lines:?}");
        let get = |k: &str| lines.iter().find_map(|l| l.strip_prefix(&format!("{k}|"))).unwrap_or_else(|| panic!("{k} saknas: {lines:?}")).to_string();
        let read: Vec<String> = get("READ").split('|').map(str::to_string).collect();
        use base64::Engine as _;
        let source = String::from_utf8(base64::engine::general_purpose::STANDARD.decode(&read[0]).unwrap()).unwrap();
        assert_eq!((source.as_str(), read[1].as_str(), read[2].as_str()), (settings.source_file.as_str(), "44", "0"), "Rocket läser Remotish CsvProperties");
        assert!(read[3].starts_with("2026-11-24T08:15:30"), "Rocket läser Remotish LastSync: {}", read[3]);
        assert_eq!(get("SYNC"), "1", "Rockets SyncSilent lyckades");

        // 2. Remotish synk på den andra mappen ger samma resultat som Rockets.
        let mut snap = store.load().await.unwrap();
        let rocket_block = rocket_sync::folder_sync(&snap, ROCKET_FOLDER).expect("Rockets block finns kvar");
        assert!(!rocket_block.last_sync().is_empty(), "Rocket skrev LastSync");
        let src = remotish_sync::csv::read(&settings.source_file, ',').unwrap();
        assert_eq!(src.skipped, vec![4], "raden med fel antal fält hoppas över");
        let r = remotish_sync::csv::apply_csv_sync(&mut snap, REMOTISH_FOLDER, &src, DeleteOption::Delete).unwrap();
        assert_eq!(r.added, 3);
        let rocket = contents(&snap, ROCKET_FOLDER);
        let remotish = contents(&snap, REMOTISH_FOLDER);
        assert_eq!(rocket.len(), 3, "Rocket skapade tre anslutningar: {rocket:?}");
        assert_eq!(remotish, rocket, "samma resultat som Rockets CSV-synk");
        assert!(rocket.iter().any(|c| c.0 == "\\Servrar\\Databas" && c.1 == "db01" && c.3 == Some(2222) && c.4 == Protocol::Ssh));
        // Remotish synk på Rockets mapp ändrar inget (jämförelse på namnet som Rocket).
        let again = remotish_sync::csv::apply_csv_sync(&mut snap, ROCKET_FOLDER, &src, DeleteOption::Delete).unwrap();
        assert_eq!((again.added, again.removed), (0, 0), "inga nya eller borttagna i Rockets mapp");
        // Remotish ändringar sparas med Rockets procedurer och läses tillbaka.
        let changes = std::mem::take(&mut snap.changes);
        store.apply(&changes).await.unwrap();
        let back = store.load().await.unwrap();
        assert_eq!(contents(&back, REMOTISH_FOLDER), rocket, "efter sparning");
    }
    .await;

    store.execute_script(&purge).await.unwrap();
    let _ = std::fs::remove_dir_all(dir);
    outcome
}

const CREATED: Uuid = uuid!("7E571100-0000-0000-0000-0000000000F3");

/// Rockets klient på en synkmapp som Remotish skapat med sin API (som Rockets egenskapsdialog):
/// mappens roll (`BaseItem.RoleIds`, `BaseItemRolesGet`), blocket och `SyncSilent("CSV")`.
fn rocket_created_script(folder: Uuid) -> String {
    format!(
        r#"
$dir = 'C:\Program Files\Rocket Remote Desktop 2027'
$null = [Reflection.Assembly]::LoadFrom("$dir\PlugInSync.dll")
$D = [CloudAdminCommon.Access.DataAccessor]
$it = $D::BaseItemGet([guid]'{folder}')
"ROLES|" + (($it.RoleIds | ForEach-Object {{ $_.ToString() }}) -join ',')
$p = $D::PropertiesGet($it, [CloudAdminAPI.BaseIds.NodeTypeIds]::FolderConnections, [CloudAdminAPI.BaseIds.NodeRolePropertyIds]::Sync_Folder_Csv)
$csv = [CommonHelper.Helper.SerializerFunctions]::GetObjectFromXmlString([PlugInSync.DataObjects.CsvProperties], $p)
"READ|" + [int][char]$csv.Delimiter + "|" + [int]$csv.DeleteOption
$plugin = [PlugInSync.PlugInSync]::new()
"SYNC|" + $plugin.SyncSilent("CSV", [guid]'{folder}', $null, $null)
[string[]]$n = @($D::BaseItemGetChilds([guid]'{folder}') | ForEach-Object {{ $_.Text }})
[Array]::Sort($n)
"CHILDS|" + ($n -join ',')
"END"
"#
    )
}

#[tokio::test]
async fn rocket_runs_csv_sync_folder_created_by_remotish() {
    let (Ok(env_name), Ok(db)) = (std::env::var("REMOTISH_ROCKET_SQL_ENV"), std::env::var("REMOTISH_ROCKET_SQL_DB")) else {
        eprintln!("hoppar över: ingen Rocket-skapad databasmiljö angiven (REMOTISH_ROCKET_SQL_ENV)");
        return;
    };
    assert!(mssql().is_some() && verifier().is_some(), "REMOTISH_TEST_MSSQL och rocket-verify.exe krävs");
    let dir = std::env::temp_dir().join(format!("remotish-rocket-sync-new-{}", Uuid::new_v4().simple()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("servrar.csv");
    std::fs::write(&file, CSV).unwrap();
    let mut store = RocketSqlStore::connect(&target(&db)).await.unwrap();
    let purge = format!(
        "WITH t AS (SELECT ItemId FROM Items WHERE ItemId = '{CREATED}' UNION ALL SELECT i.ItemId FROM Items i JOIN t ON i.ParentItemId = t.ItemId)
         SELECT ItemId INTO #doomed FROM t;
         DELETE FROM ItemProperties WHERE ItemId IN (SELECT ItemId FROM #doomed);
         DELETE FROM ItemPropertiesUsage WHERE ItemId IN (SELECT ItemId FROM #doomed);
         DELETE FROM ItemRoles WHERE ItemId IN (SELECT ItemId FROM #doomed) OR ItemId = '{CREATED}';
         DELETE FROM Logs WHERE ItemId IN (SELECT ItemId FROM #doomed);
         DELETE FROM ItemOrder WHERE ItemId IN (SELECT ItemId FROM #doomed);
         DELETE FROM ItemSort WHERE ItemId IN (SELECT ItemId FROM #doomed);
         DELETE FROM Items WHERE ItemId IN (SELECT ItemId FROM #doomed);
         DROP TABLE #doomed;"
    );
    store.execute_script(&purge).await.unwrap();

    let outcome = async {
        // Remotish skapar mappen med rollen och blocket och sparar med Rockets procedurer.
        let mut snap = store.load().await.unwrap();
        let sync = rocket_sync::RocketSync::Csv(CsvSyncSettings { source_file: file.to_string_lossy().into_owned(), delimiter: ',', ..Default::default() });
        let f = rocket_sync::create_sync_folder(&mut snap, ids::ROOT_CONNECTIONS, "CSV-synk ny", &sync).unwrap();
        // Mappens id är slumpat; byt till testets så att den städas bort.
        for c in snap.changes.iter_mut() {
            match c {
                remotish_core::Change::UpsertItem(i) if i.id == f => i.id = CREATED,
                remotish_core::Change::AddRole(r) if r.item_id == f => r.item_id = CREATED,
                remotish_core::Change::UpsertProperty(p) if p.item_id == f => p.item_id = CREATED,
                _ => {}
            }
        }
        let changes = std::mem::take(&mut snap.changes);
        store.apply(&changes).await.unwrap();
        let rows = store.query_strings(&format!("SELECT RoleId FROM ItemRoles WHERE ItemId = '{CREATED}'")).await.unwrap();
        assert_eq!(rows, vec![rocket_sync::roles::SYNC_CSV.to_string()], "rollens rad i ItemRoles");

        // Rocket ser rollen, läser blocket och kör sin synk.
        let lines = run_rocket(&dir, &env_name, &rocket_created_script(CREATED));
        assert!(lines.iter().any(|l| l == "END"), "{lines:?}");
        let get = |k: &str| lines.iter().find_map(|l| l.strip_prefix(&format!("{k}|"))).unwrap_or_else(|| panic!("{k} saknas: {lines:?}")).to_string();
        assert_eq!(get("ROLES").to_lowercase(), rocket_sync::roles::SYNC_CSV.to_string(), "Rocket: BaseItem.RoleIds");
        assert_eq!(get("READ"), "44|0", "Rocket läser blocket som Remotish skrev");
        assert_eq!(get("SYNC"), "1", "Rockets SyncSilent kör synkmappen");
        assert_eq!(get("CHILDS"), "Servrar,web01", "Rocket skapade synkens objekt");

        // Remotish läser rollen, och tar bort den med blocket (Rockets BaseItemRolesRemove + PropertiesRemove).
        let mut snap = store.load().await.unwrap();
        assert!(matches!(rocket_sync::folder_sync(&snap, CREATED), Some(rocket_sync::RocketSync::Csv(c)) if c.delimiter == ','));
        assert!(snap.remove_role(CREATED, rocket_sync::roles::SYNC_CSV).unwrap());
        let changes = std::mem::take(&mut snap.changes);
        store.apply(&changes).await.unwrap();
        let lines = run_rocket(&dir, &env_name, &format!("\"ROLES|\" + (([CloudAdminCommon.Access.DataAccessor]::BaseItemGet([guid]'{CREATED}')).RoleIds -join ',')\n\"END\"\n"));
        assert!(lines.iter().any(|l| l == "ROLES|"), "Rocket ser ingen roll: {lines:?}");
        let back = store.load().await.unwrap();
        assert!(rocket_sync::folder_sync(&back, CREATED).is_none());
        assert!(rocket_sync::folder_block(&back, CREATED, rocket_sync::blocks::SYNC_FOLDER_CSV).is_none(), "blocket togs bort");
    }
    .await;

    store.execute_script(&purge).await.unwrap();
    let _ = std::fs::remove_dir_all(dir);
    outcome
}
