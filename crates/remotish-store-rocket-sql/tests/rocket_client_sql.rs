//! Tvåvägstest mot en Rocket-databas med **Rockets egen klient-API** (RD-PSAPI via `tools/rocket-verify`).
//!
//! Rocket krypterar en databasmiljös connection string med en skyddad funktion som bara Rocket själv
//! får anropa. Miljön måste därför skapas en gång i Rockets Environment Manager (Database, SQL-inloggning
//! mot test-SQL Servern). Testet körs när `REMOTISH_ROCKET_SQL_ENV=<miljönamn i Rocket>` och
//! `REMOTISH_ROCKET_SQL_DB=<databas>` är satta, tillsammans med `REMOTISH_TEST_MSSQL`. Har miljön privat skydd
//! (Rocket frågar efter ett privat skyddslösenord vid första inloggningen) anges det i
//! `REMOTISH_ROCKET_SQL_PRIVATE_PASSWORD`. Testets objekt tas bort efteråt.

use remotish_core::{ConnectionSettings, Protocol, SqlAuthType, ids};
use remotish_store_rocket_sql::{RocketSqlStore, SqlCredentials, SqlTarget};
use std::path::PathBuf;
use uuid::Uuid;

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

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn verifier() -> Option<PathBuf> {
    let p = root().join("tools/rocket-verify/bin/Release/net10.0-windows/rocket-verify.exe");
    p.exists().then_some(p)
}

fn run_rocket(dir: &std::path::Path, env_name: &str, ps: &str) -> Result<Vec<String>, String> {
    // Rockets egen miljölista för den inloggade användaren (miljön skapad i Rocket).
    let env = std::path::Path::new(&std::env::var_os("APPDATA").unwrap()).join("Rocket Remote Desktop").join("20.0").join("environments.json");
    let script = dir.join("script.ps1");
    std::fs::write(&script, ps).unwrap();
    let mut cmd = std::process::Command::new(verifier().unwrap());
    cmd.arg(&env).arg(env_name).arg("-").arg(&script);
    if let Ok(private) = std::env::var("REMOTISH_ROCKET_SQL_PRIVATE_PASSWORD") {
        cmd.arg(private);
    }
    let out = cmd.output().unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    if out.status.success() {
        Ok(stdout.lines().map(str::to_string).collect())
    } else {
        Err(format!("{stdout}\n{}", String::from_utf8_lossy(&out.stderr)))
    }
}

#[tokio::test]
async fn rocket_client_and_remotish_share_database() {
    let (Ok(env_name), Ok(db)) = (std::env::var("REMOTISH_ROCKET_SQL_ENV"), std::env::var("REMOTISH_ROCKET_SQL_DB")) else {
        eprintln!("hoppar över: ingen Rocket-skapad databasmiljö angiven (REMOTISH_ROCKET_SQL_ENV)");
        return;
    };
    assert!(mssql().is_some() && verifier().is_some(), "REMOTISH_TEST_MSSQL och rocket-verify.exe krävs");
    let dir = std::env::temp_dir().join(format!("remotish-rocketsql-{}", Uuid::new_v4().simple()));
    std::fs::create_dir_all(&dir).unwrap();

    let result = async {
        let mut store = RocketSqlStore::connect(&target(&db)).await.unwrap();

        // Remotish skriver först.
        let mut snap = store.load().await.unwrap();
        let folder = snap.add_folder(ids::ROOT_CONNECTIONS, "Från Remotish").unwrap();
        let s = ConnectionSettings { protocol: Protocol::Ssh, host: "remotish01".into(), port: Some(2222), ..Default::default() };
        let conn = snap.add_connection(folder, "remotish01", &s).unwrap();
        store.apply(&snap.take_changes()).await.unwrap();

        let ps = format!(
            r#"
$conn = Get-RDBaseItem -ItemId {conn}
"ITEM:" + $conn.Text + "|" + $conn.ParentItemId
$p = Get-RDPropertiesConnection -ItemId {conn}
"PROPS:" + $p.Destination + "|" + $p.Protocol
$n = New-RDBaseItem -ParentItemId {folder} -ItemType Connection -Text "Från Rocket" -Description "skapad av Rocket"
Set-RDPropertiesConnection -ItemId $n.ItemId -Destination "rocketsrv:3390" -Protocol RDP
"NEW:" + $n.ItemId
"#
        );
        let out = run_rocket(&dir, &env_name, &ps).unwrap_or_else(|e| panic!("Rocket kunde inte använda databasen:\n{e}"));
        let line = |p: &str| out.iter().find(|l| l.starts_with(p)).cloned().unwrap_or_else(|| panic!("{p} saknas: {out:?}"));
        assert_eq!(line("ITEM:"), format!("ITEM:remotish01|{folder}"));
        assert_eq!(line("PROPS:"), "PROPS:remotish01:2222|SSH");
        let new_id = Uuid::parse_str(line("NEW:").trim_start_matches("NEW:")).unwrap();

        // Remotish läser det Rocket skrev.
        let back = store.load().await.unwrap();
        let item = back.item(new_id).expect("Rockets anslutning syns i Remotish");
        assert_eq!((item.text.as_str(), item.parent_id), ("Från Rocket", folder));
        let s = back.connection_settings(new_id).unwrap();
        assert_eq!((s.host.as_str(), s.port, s.protocol), ("rocketsrv", Some(3390), Protocol::Rdp));
    }
    .await;

    // Städa: ta bort testmappen (med allt under) via Rockets procedurer.
    let mut store = RocketSqlStore::connect(&target(&db)).await.unwrap();
    let mut snap = store.load().await.unwrap();
    let ids: Vec<Uuid> = snap.items.iter().filter(|i| i.text == "Från Remotish").map(|i| i.id).collect();
    for id in ids {
        snap.delete(id).unwrap();
    }
    store.apply(&snap.take_changes()).await.unwrap();
    let _ = std::fs::remove_dir_all(dir);
    result
}
