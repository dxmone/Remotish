//! Återanslutning: när servern stänger anslutningen (här med `KILL`) ska nästa anrop öppna en ny
//! anslutning i stället för att fastna på ett fel.
//!
//! Körs bara när `REMOTISH_TEST_MSSQL` är satt till `värd,port,användare,lösenord`,
//! t.ex. av `scripts/verify.ps1` som startar SQL Server i Docker.

use remotish_core::SqlAuthType;
use remotish_store_rocket_sql::{RocketSqlStore, SqlCredentials, SqlTarget};

fn target() -> Option<SqlTarget> {
    let spec = std::env::var("REMOTISH_TEST_MSSQL").ok()?;
    let parts: Vec<&str> = spec.splitn(4, ',').collect();
    let [server, port, user, password] = parts[..] else { panic!("REMOTISH_TEST_MSSQL ska vara värd,port,användare,lösenord") };
    Some(SqlTarget {
        server: server.into(),
        instance: None,
        port: Some(port.parse().unwrap()),
        database: "master".into(),
        auth_type: SqlAuthType::SqlUsernamePassword,
        credentials: SqlCredentials::SqlLogin { username: user.into(), password: password.into() },
        trust_server_certificate: true,
    })
}

#[tokio::test]
async fn reconnects_after_the_server_drops_the_connection() {
    let Some(t) = target() else {
        assert!(std::env::var_os("REMOTISH_REQUIRE_INTEGRATION").is_none(), "integrationstestet krävs men kan inte köras: REMOTISH_TEST_MSSQL är inte satt");
        eprintln!("hoppar över: REMOTISH_TEST_MSSQL är inte satt");
        return;
    };
    let mut store = RocketSqlStore::connect(&t).await.unwrap();
    let mut admin = RocketSqlStore::connect(&t).await.unwrap();
    for round in 0..3 {
        let spid = store.query_strings("SELECT @@SPID").await.unwrap().remove(0);
        admin.execute_script(&format!("KILL {spid}")).await.unwrap();
        // Den dödade anslutningen märks först vid nästa anrop, som ska lyckas på en ny anslutning.
        let again = store.query_strings("SELECT @@SPID").await.unwrap_or_else(|e| panic!("varv {round}: {e}"));
        assert_ne!(again[0], spid, "varv {round}: ska ha fått en ny anslutning");
        store.execute_script("SELECT 1").await.unwrap();
    }
}
