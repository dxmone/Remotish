//! Integrationstest mot en riktig SQL Server.
//!
//! Körs bara när `REMOTISH_TEST_MSSQL` är satt till `värd,port,användare,lösenord`,
//! t.ex. av `scripts/verify.ps1` som startar SQL Server i Docker.

use remotish_core::{ConnectionSettings, NodeType, Protocol, SqlAuthType, ids};
use remotish_store_rocket_sql::{RocketSqlStore, SqlCredentials, SqlTarget};
use uuid::{Uuid, uuid};

fn target(database: &str) -> Option<SqlTarget> {
    let spec = std::env::var("REMOTISH_TEST_MSSQL").ok()?;
    let parts: Vec<&str> = spec.splitn(4, ',').collect();
    let [server, port, user, password] = parts[..] else { panic!("REMOTISH_TEST_MSSQL ska vara värd,port,användare,lösenord") };
    Some(SqlTarget {
        server: server.into(),
        instance: None,
        port: Some(port.parse().unwrap()),
        database: database.into(),
        auth_type: SqlAuthType::SqlUsernamePassword,
        credentials: SqlCredentials::SqlLogin { username: user.into(), password: password.into() },
        trust_server_certificate: true,
    })
}

const FILSERVER: Uuid = uuid!("22222222-2222-2222-2222-222222222222");
const SERVRAR: Uuid = uuid!("11111111-1111-1111-1111-111111111111");

#[tokio::test]
async fn reads_and_writes_rocket_tables() {
    let Some(master) = target("master") else {
        assert!(std::env::var_os("REMOTISH_REQUIRE_INTEGRATION").is_none(), "integrationstestet krävs men kan inte köras: REMOTISH_TEST_MSSQL är inte satt");
        eprintln!("hoppar över: REMOTISH_TEST_MSSQL är inte satt");
        return;
    };
    let db = format!("RemotishTest_{}", Uuid::new_v4().simple());
    let mut admin = RocketSqlStore::connect(&master).await.expect("ansluta till master");
    admin.execute_script(&format!("CREATE DATABASE [{db}]")).await.unwrap();

    let result = async {
        let target = target(&db).unwrap();
        let mut store = RocketSqlStore::connect(&target).await.unwrap();
        store.execute_script(include_str!("fixtures/rocket-schema.sql")).await.unwrap();

        // A4: läsa trädet som Rocket skrivit.
        let mut snap = store.load().await.unwrap();
        let tree = snap.tree(Uuid::nil());
        assert_eq!(tree.roots.len(), 4);
        let connections = tree.roots.iter().find(|n| n.item.id == ids::ROOT_CONNECTIONS).unwrap();
        assert_eq!(connections.children[0].item.text, "Servrar");
        let fs = &connections.children[0].children[0].item;
        assert_eq!((fs.text.as_str(), fs.node_type), ("Filserver", NodeType::Connection));
        let summary = &snap.summaries[&FILSERVER];
        assert_eq!(summary.host.as_deref(), Some("fs01.domain.local"));
        assert_eq!(summary.port, Some(3390));
        assert_eq!(summary.protocol, Some(Protocol::Rdp));
        assert_eq!(summary.username.as_deref(), Some("thomas"));
        assert_eq!(summary.domain.as_deref(), Some("EXAMPLE"));

        // A5: skriva nya objekt, ändra och ta bort, läsa tillbaka.
        let folder = snap.add_folder(ids::ROOT_CONNECTIONS, "Nätverk").unwrap();
        let settings = ConnectionSettings { protocol: Protocol::Ssh, host: "sw01".into(), port: Some(2222), ..Default::default() };
        let sw = snap.add_connection(folder, "Switch 01", &settings).unwrap();
        snap.rename(FILSERVER, "Filserver (prod)").unwrap();
        snap.move_item(FILSERVER, folder).unwrap();
        snap.delete(SERVRAR).unwrap();
        store.apply(&snap.take_changes()).await.unwrap();

        let snap = store.load().await.unwrap();
        assert!(snap.item(SERVRAR).is_none());
        let fs = snap.item(FILSERVER).unwrap();
        assert_eq!((fs.text.as_str(), fs.parent_id), ("Filserver (prod)", folder));
        // Rockets egna block ska finnas kvar orörda efter namnbyte och flytt.
        assert!(snap.properties_of(FILSERVER).any(|p| p.data.contains("<Password>AQAAAOpaque</Password>")));
        let sws = snap.connection_settings(sw).unwrap();
        assert_eq!((sws.host.as_str(), sws.port), ("sw01", Some(2222)));
        assert_eq!(snap.summaries[&sw].host.as_deref(), Some("sw01"));

        // Transaktion: ett fel mitt i ska inte lämna halva ändringar.
        let mut bad = snap.clone();
        bad.add_folder(ids::ROOT_CONNECTIONS, "Ska rullas tillbaka").unwrap();
        let mut changes = bad.take_changes();
        let mut broken = match &changes[0] {
            remotish_core::Change::UpsertItem(i) => i.clone(),
            _ => unreachable!(),
        };
        broken.text = "x".repeat(150); // för långt för nvarchar(100)
        changes.push(remotish_core::Change::UpsertItem(broken));
        assert!(store.apply(&changes).await.is_err());
        let after = store.load().await.unwrap();
        assert!(after.items.iter().all(|i| i.text != "Ska rullas tillbaka"));
    }
    .await;

    // Städa alltid upp databasen.
    let mut admin = RocketSqlStore::connect(&master).await.unwrap();
    admin
        .execute_script(&format!("ALTER DATABASE [{db}] SET SINGLE_USER WITH ROLLBACK IMMEDIATE; DROP DATABASE [{db}]"))
        .await
        .unwrap();
    result
}

#[tokio::test]
async fn refuses_non_rocket_database() {
    let Some(master) = target("master") else {
        assert!(std::env::var_os("REMOTISH_REQUIRE_INTEGRATION").is_none(), "REMOTISH_TEST_MSSQL saknas");
        return;
    };
    let mut store = RocketSqlStore::connect(&master).await.unwrap();
    let err = store.load().await.unwrap_err();
    assert!(err.to_string().contains("Rocket"), "{err}");
}
