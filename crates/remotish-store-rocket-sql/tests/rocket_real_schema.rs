//! Integrationstest mot Rockets RIKTIGA schema och stored procedures (A4, A5).
//!
//! Skripten läses ut ur den lokalt installerade Rocket Remote Desktop av
//! `scripts/extract-rocket-schema.ps1` till `target/rocket-scripts` (checkas inte in).
//! Databasen byggs som Rocket bygger den: CreateDatabase → Schema → StoredProcs → Initialize.
//! Data skapas med Rockets egna procedurer, och Remotish ändringar kontrolleras med Rockets
//! egna läsprocedurer.

use remotish_core::security::{self, CurrentUser, Rights, SecurityGroup};
use remotish_core::{ConnectionSettings, NodeType, Protocol, SqlAuthType, ids};
use std::collections::BTreeSet;
use remotish_store_rocket_sql::{RocketSqlStore, SqlCredentials, SqlTarget, rocket_blocks};
use std::path::PathBuf;
use uuid::{Uuid, uuid};

fn target(database: &str) -> Option<SqlTarget> {
    let spec = std::env::var("REMOTISH_TEST_MSSQL").ok()?;
    let p: Vec<&str> = spec.splitn(4, ',').collect();
    Some(SqlTarget {
        server: p[0].into(),
        instance: None,
        port: Some(p[1].parse().unwrap()),
        database: database.into(),
        auth_type: SqlAuthType::SqlUsernamePassword,
        credentials: SqlCredentials::SqlLogin { username: p[2].into(), password: p[3].into() },
        trust_server_certificate: true,
    })
}

fn scripts_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/rocket-scripts")
}

fn script(name: &str, db: &str) -> String {
    std::fs::read_to_string(scripts_dir().join(name))
        .unwrap_or_else(|e| panic!("{name}: {e}"))
        .replace("%DATABASENAME%", db)
}

const ROCKET_FOLDER: Uuid = uuid!("AAAA0000-0000-0000-0000-000000000001");
const ROCKET_CONN: Uuid = uuid!("AAAA0000-0000-0000-0000-000000000002");
const ROCKET_FAV: Uuid = uuid!("AAAA0000-0000-0000-0000-000000000003");
const ROCKET_BLOCK: Uuid = rocket_blocks::CONNECTION_PROPERTIES;

/// Rockets block som Rocket själv skriver dem: base64(UTF-8(JSON)).
fn rocket_json(value: serde_json::Value) -> String {
    rocket_blocks::encode_json(&value)
}

fn decode(s: &str) -> serde_json::Value {
    serde_json::from_str(&rocket_blocks::decode_data(s)).unwrap()
}

#[tokio::test]
async fn remotish_against_rocket_schema_and_procedures() {
    let Some(master) = target("master") else {
        assert!(std::env::var_os("REMOTISH_REQUIRE_INTEGRATION").is_none(), "integrationstestet krävs men kan inte köras: REMOTISH_TEST_MSSQL är inte satt");
        eprintln!("hoppar över: REMOTISH_TEST_MSSQL är inte satt");
        return;
    };
    if !scripts_dir().join("Main.Schema.sql").exists() {
        assert!(std::env::var_os("REMOTISH_REQUIRE_INTEGRATION").is_none(), "integrationstestet krävs men kan inte köras: kör scripts/extract-rocket-schema.ps1 först (Rocket-skripten saknas)");
        eprintln!("hoppar över: kör scripts/extract-rocket-schema.ps1 först (Rocket-skripten saknas)");
        return;
    }
    let db = format!("RocketReal_{}", Uuid::new_v4().simple());
    let mut admin = RocketSqlStore::connect(&master).await.unwrap();
    admin.execute_batches(&script("Main.CreateDatabase.sql", &db)).await.expect("CreateDatabase");

    let result = async {
        let t = target(&db).unwrap();
        let mut rocket = RocketSqlStore::connect(&t).await.unwrap();
        rocket.execute_batches(&script("Main.Schema.sql", &db)).await.expect("Schema");
        rocket.execute_batches(&script("Main.StoredProcs.sql", &db)).await.expect("StoredProcs");
        // Huvudschemat innehåller redan ändringarna t.o.m. 2021; de nyare uppgraderingarna är
        // idempotenta och ger en aktuell databas (ItemState, kryptocertifikat och symmetrisk nyckel).
        for patch in ["_2024Patch11", "_2024Patch12", "_2026Patch5"] {
            rocket
                .execute_batches(&script(&format!("{patch}.Update.sql"), &db))
                .await
                .unwrap_or_else(|e| panic!("{patch}: {e}"));
        }
        rocket.execute_batches(&script("Main.Initialize.sql", &db)).await.expect("Initialize");

        // Rocket skapar data med sina egna procedurer.
        rocket
            .execute_script(&format!(
                "EXEC BaseItemSet '{ROCKET_FOLDER}', '{}', '00000000-0000-0000-0000-000000000000', N'Rocket-mapp', '{}', N'', NULL, NULL, 0;
                 EXEC BaseItemSet '{ROCKET_CONN}', '{ROCKET_FOLDER}', '00000000-0000-0000-0000-000000000000', N'Rocket-server', '{}', N'Skapad av Rocket', NULL, NULL, 0;
                 EXEC BaseItemSet '{ROCKET_FAV}', '{}', '00000000-0000-0000-0000-000000000000', N'Rocket-server', '{}', N'', N'{ROCKET_CONN}', NULL, 0;
                 EXEC PropertiesSet '{ROCKET_CONN}', '00000000-0000-0000-0000-000000000000', '{ROCKET_BLOCK}', N'{}';
                 EXEC BaseItemOrderSet '{ROCKET_CONN}', '00000000-0000-0000-0000-000000000000', 5;",
                ids::ROOT_CONNECTIONS,
                NodeType::FolderConnections.guid(),
                NodeType::Connection.guid(),
                ids::ROOT_FAVORITES,
                NodeType::FavoritesLink.guid(),
                rocket_json(serde_json::json!({"Destination": "rocket01.domain.local", "Protocol": 3, "MacAddress": "AA-BB-CC-DD-EE-FF"})),
            ))
            .await
            .expect("Rocket-data");

        // A4: Remotish läser Rockets träd, inklusive alla sex rötter från Rockets Initialize.
        let mut store = RocketSqlStore::connect(&t).await.unwrap();
        let mut snap = store.load().await.unwrap();
        let tree = snap.tree(Uuid::nil());
        let roots: Vec<&str> = tree.roots.iter().map(|n| n.item.text.as_str()).collect();
        assert_eq!(tree.roots.len(), 6, "rötter: {roots:?}");
        let conn = snap.item(ROCKET_CONN).expect("Rocket-anslutningen syns");
        assert_eq!((conn.text.as_str(), conn.parent_id, conn.node_type), ("Rocket-server", ROCKET_FOLDER, NodeType::Connection));
        assert_eq!(snap.summaries[&ROCKET_CONN].host.as_deref(), Some("rocket01.domain.local"));
        assert_eq!(snap.summaries[&ROCKET_CONN].protocol, Some(Protocol::Ssh));
        assert_eq!(snap.item(ROCKET_FAV).unwrap().node_type, NodeType::FavoritesLink);

        // A5: Remotish skriver via Rockets procedurer.
        let folder = snap.add_folder(ids::ROOT_CONNECTIONS, "Från Remotish").unwrap();
        let settings = ConnectionSettings { protocol: Protocol::Ssh, host: "remotish01".into(), ..Default::default() };
        let mine = snap.add_connection(folder, "Remotish-server", &settings).unwrap();
        snap.rename(ROCKET_FOLDER, "Rocket-mapp (ändrad)").unwrap();
        store.apply(&snap.take_changes()).await.unwrap();

        // Kontrollera med Rockets egen läsprocedur, som Rocket-klienten använder.
        let mut check = RocketSqlStore::connect(&t).await.unwrap();
        let rows = check
            .query_strings("EXEC BaseItemGetAll '00000000-0000-0000-0000-000000000000'")
            .await
            .unwrap();
        assert!(rows.iter().any(|r| r.contains(&mine.to_string()) && r.contains("Remotish-server")), "{rows:?}");
        assert!(rows.iter().any(|r| r.contains("Rocket-mapp (ändrad)")));
        let props = check.query_strings(&format!("EXEC PropertiesGet '{mine}', '00000000-0000-0000-0000-000000000000', '00000000-0000-0000-0000-000000000000'")).await.unwrap();
        assert!(props.iter().any(|r| r.contains("remotish01")), "Remotish-blocket ska kunna läsas av Rocket: {props:?}");
        // Rockets eget ConnectionProperties-block skrivs i Rockets format, så Rocket visar värden.
        let rocket_block = check
            .query_strings(&format!("EXEC PropertiesGet '{mine}', '00000000-0000-0000-0000-000000000000', '{ROCKET_BLOCK}'"))
            .await
            .unwrap();
        let data = rocket_block.first().expect("Rocket-blocket saknas").split('|').nth(3).unwrap().to_string();
        let v = decode(&data);
        assert_eq!((v["Destination"].as_str(), v["Protocol"].as_i64()), (Some("remotish01"), Some(3)), "{v}");

        // Ändrar någon värden i Rocket ska Remotish följa med, och Rockets övriga fält bevaras när Remotish skriver.
        check
            .execute_script(&format!(
                "EXEC PropertiesSet '{ROCKET_CONN}', '00000000-0000-0000-0000-000000000000', '{ROCKET_BLOCK}', N'{}'",
                rocket_json(serde_json::json!({"Destination": "rocket02.domain.local:2200", "Protocol": 3, "MacAddress": "AA-BB-CC-DD-EE-FF"}))
            ))
            .await
            .unwrap();
        let mut snap = store.load().await.unwrap();
        let s = snap.connection_settings(ROCKET_CONN).unwrap();
        assert_eq!((s.host.as_str(), s.port), ("rocket02.domain.local", Some(2200)));
        let mut changed = s.clone();
        changed.host = "rocket03.domain.local".into();
        snap.set_connection_settings(ROCKET_CONN, &changed).unwrap();
        store.apply(&snap.take_changes()).await.unwrap();
        let data = check
            .query_strings(&format!("EXEC PropertiesGet '{ROCKET_CONN}', '00000000-0000-0000-0000-000000000000', '{ROCKET_BLOCK}'"))
            .await
            .unwrap()[0]
            .split('|')
            .nth(3)
            .unwrap()
            .to_string();
        let v = decode(&data);
        assert_eq!(v["Destination"], "rocket03.domain.local:2200");
        assert_eq!(v["MacAddress"], "AA-BB-CC-DD-EE-FF", "Rockets övriga fält ska finnas kvar");

        // Borttagning via Rocket-semantik: ordning, block och favoritlänk till objektet försvinner.
        snap.delete(ROCKET_CONN).unwrap();
        store.apply(&snap.take_changes()).await.unwrap();
        let left = check
            .query_strings(&format!(
                "SELECT (SELECT COUNT(*) FROM Items WHERE ItemId IN ('{ROCKET_CONN}', '{ROCKET_FAV}')),
                        (SELECT COUNT(*) FROM ItemOrder WHERE ItemId = '{ROCKET_CONN}'),
                        (SELECT COUNT(*) FROM ItemProperties WHERE ItemId = '{ROCKET_CONN}')"
            ))
            .await
            .unwrap();
        assert_eq!(left, vec!["0|0|0".to_string()], "favoritlänk, ordning och block ska tas bort");

        // Och Remotish läser tillbaka samma läge.
        let after = store.load().await.unwrap();
        assert!(after.item(ROCKET_FAV).is_none());
        assert_eq!(after.connection_settings(mine).unwrap().host, "remotish01");

        // Anslutningshistorik i Rockets Logs (LogType 2 = History), läst med Rockets LogsGetAll.
        store.log_history(mine, "Remotish-server", "thomas", "PC01", "Ansluten med Remotish (SSH)").await.unwrap();
        let logs = check.query_strings("SELECT LogType, Username, ItemName, Computer, Details FROM Logs").await.unwrap();
        assert!(logs.iter().any(|l| l == "2|thomas|Remotish-server|PC01|Ansluten med Remotish (SSH)"), "{logs:?}");
        // Loggvyn läser samma post med Rockets LogsGet (som Rockets HistoryControl), och bara rätt typ.
        let history = store.logs(2, 100).await.unwrap();
        let entry = history.iter().find(|e| e.item_name == "Remotish-server").expect("historikposten");
        assert_eq!((entry.log_type, entry.username.as_str(), entry.item_id, entry.computer.as_str()), (2, "thomas", mine, "PC01"));
        assert!(entry.timestamp.starts_with("20"), "{}", entry.timestamp);
        assert!(store.logs(0, 100).await.unwrap().iter().all(|e| e.log_type == 0));

        // Ändringsloggen ("PasswordCopied") och historiken (Checkout) i Rockets format.
        let pw = remotish_core::rocket_log::change_log_details("PasswordCopied", &["Drift"]);
        store.log_add(1, mine, "Drift", "thomas", "PC01", &pw).await.unwrap();
        let changes = store.logs(1, 100).await.unwrap();
        let c = changes.iter().find(|e| e.item_id == mine).expect("ändringsloggposten");
        assert_eq!(remotish_core::rocket_log::decode_details(&c.details).unwrap()["ResourceId"], "PasswordCopied");

        // Objektstatus (ItemState, 2024 Patch 12) med Rockets procedurer ItemStateGet/Set/Remove.
        assert!(store.item_state_supported().await.unwrap());
        use remotish_core::item_state::{self, StateType};
        let on = item_state::LockStatusSettings { activate_tracking: true, ..Default::default() };
        let row = item_state::new_state(mine, StateType::Checkout, Uuid::from_u128(7), "patch", true, &on, "PC01");
        store.item_state_set(&row).await.unwrap();
        let states = store.item_states().await.unwrap();
        let got = states.iter().find(|s| s.item_id == mine).expect("raden");
        assert_eq!((got.state_type, got.user_id, got.comment.as_str(), got.auto_checkin, got.end), (StateType::Checkout, Uuid::from_u128(7), "patch", true, item_state::end_of_time()));
        let raw = check.query_strings(&format!("SELECT StateType, Comment, AutoCheckin FROM ItemState WHERE ItemId = '{mine}'")).await.unwrap();
        assert_eq!(raw, vec!["1|patch|1".to_string()], "Rockets tabell");
        // Rockets procedur byter inte typ på en befintlig rad (UPDATE … WHERE StateType = @StateType).
        let mut other = row.clone();
        other.state_type = StateType::CheckoutAndConnected;
        store.item_state_set(&other).await.unwrap();
        assert_eq!(store.item_states().await.unwrap().iter().find(|s| s.item_id == mine).unwrap().state_type, StateType::Checkout);
        store.item_state_remove(mine).await.unwrap();
        assert!(store.item_states().await.unwrap().is_empty());

        // Behörigheter: hela scenariot byggs med Rockets egna procedurer och utvärderas sedan av
        // Remotish. Reglerna kommer ur Rockets kod (se remotish_core::security); medlemskapet
        // jämförs dessutom rad för rad med Rockets egna uppslagsprocedurer.
        security_scenario(&mut store, &mut check).await;

        // Personliga värden och arv (ItemPropertiesUsage), skrivna med Rockets procedurer.
        properties_scenario(&mut store, &mut check).await;

        // En anslutning som bara är inställd i Rocket (Rockets egna block, personliga och ärvda).
        native_blocks_scenario(&mut store, &mut check).await;
    }
    .await;

    let mut admin = RocketSqlStore::connect(&master).await.unwrap();
    admin
        .execute_script(&format!("ALTER DATABASE [{db}] SET SINGLE_USER WITH ROLLBACK IMMEDIATE; DROP DATABASE [{db}]"))
        .await
        .unwrap();
    result
}

const NIL: &str = "00000000-0000-0000-0000-000000000000";

/// Grupper som Rockets egen uppslagsprocedur ger (samma som `SqlDataAccessor.GetAllAssignedGroupsForSids`/
/// `…ForUsername`: första kolumnen är `SecurityGroups.GroupId`, tomma (NULL) id hoppas över).
async fn rocket_groups(check: &mut RocketSqlStore, user: &CurrentUser) -> BTreeSet<Uuid> {
    let sql = if user.standalone {
        format!("EXEC SecuritySelectGroupsForUsername N'{}'", user.username)
    } else {
        let sids: Vec<String> = std::iter::once(&user.sid).chain(&user.group_sids).map(|s| format!("''{s}''")).collect();
        format!("EXEC SecuritySelectGroupsForSids N'{}'", sids.join(","))
    };
    check
        .query_strings(&sql)
        .await
        .unwrap()
        .iter()
        .filter_map(|r| r.split('|').next().and_then(|g| g.parse::<Uuid>().ok()))
        .filter(|g| !g.is_nil())
        .collect()
}

fn names(r: &Rights) -> Vec<String> {
    match r {
        Rights::Granted { idents, .. } => idents.iter().cloned().collect(),
        other => vec![format!("{other:?}")],
    }
}

async fn security_scenario(store: &mut RocketSqlStore, check: &mut RocketSqlStore) {
    let a = uuid!("5EC00000-0000-0000-0000-00000000000A");
    let a1 = uuid!("5EC00000-0000-0000-0000-0000000000A1");
    let b = uuid!("5EC00000-0000-0000-0000-00000000000B");
    let b1 = uuid!("5EC00000-0000-0000-0000-0000000000B1");
    let c = uuid!("5EC00000-0000-0000-0000-00000000000C");
    let c1 = uuid!("5EC00000-0000-0000-0000-0000000000C1");
    let drift = uuid!("DDDD0000-0000-0000-0000-000000000001");
    let ops = uuid!("DDDD0000-0000-0000-0000-000000000002");
    // Medlemsrad och tilldelning för en grupp som saknas i SecurityGroups (t.ex. borttagen).
    let ghost_group = uuid!("DDDD0000-0000-0000-0000-000000000009");
    let entra_group = "8a1f0c2e-1111-4222-8333-944455556666";
    let (folder_t, conn_t) = (NodeType::FolderConnections.guid(), NodeType::Connection.guid());
    let (root, base_sec, admin) = (ids::ROOT_CONNECTIONS, security::BASE_SECURITY, ids::ADMINISTRATORS_GROUP);

    // Träd, grupper och medlemmar med Rockets procedurer.
    check
        .execute_script(&format!(
            "EXEC BaseItemSet '{a}', '{root}', '{NIL}', N'A', '{folder_t}', N'', NULL, NULL, 0;
             EXEC BaseItemSet '{a1}', '{a}', '{NIL}', N'A1', '{conn_t}', N'', NULL, NULL, 0;
             EXEC BaseItemSet '{b}', '{a}', '{NIL}', N'B', '{folder_t}', N'', NULL, NULL, 0;
             EXEC BaseItemSet '{b1}', '{b}', '{NIL}', N'B1', '{conn_t}', N'', NULL, NULL, 0;
             EXEC BaseItemSet '{c}', '{a}', '{NIL}', N'C', '{folder_t}', N'', NULL, NULL, 0;
             EXEC BaseItemSet '{c1}', '{c}', '{NIL}', N'C1', '{conn_t}', N'', NULL, NULL, 0;
             EXEC SecurityGroupSet '{drift}', N'Driftgruppen', N'Testgrupp', N'';
             DECLARE @Id uniqueidentifier;
             EXEC SecurityGroupUsersAdd @Id OUTPUT, '{drift}', N'kalle', N'EXAMPLE', N'S-1-5-21-1-2-3-1001', 0;
             EXEC SecurityGroupUsersAdd @Id OUTPUT, '{ops}', N'Ops-AD', N'EXAMPLE', N'S-1-5-21-1-2-3-2000', 0;
             EXEC SecurityGroupUsersAdd @Id OUTPUT, '{ops}', N'stina', N'', N'', 2;
             EXEC SecurityGroupUsersAdd @Id OUTPUT, '{ops}', N'Ops-Entra', N'', N'{entra_group}', 4;
             EXEC SecurityGroupUsersAdd @Id OUTPUT, '{admin}', N'boss', N'EXAMPLE', N'S-1-5-21-1-2-3-9999', 0;
             EXEC SecurityGroupUsersAdd @Id OUTPUT, '{ghost_group}', N'spöke', N'EXAMPLE', N'S-1-5-21-1-2-3-1004', 0;
             EXEC SecurityIdentsOfGroupSet '{a}', '{ghost_group}', N'_Read_,';"
        ))
        .await
        .unwrap();
    // Remotish skapar Ops via samma procedur. Administrators-raden skapas av Rockets procedur
    // `Initialize` ("Built-In") och skrivs aldrig om (Rocket-klienten hoppar över gruppen).
    store.set_security_group(&SecurityGroup { id: ops, name: "Ops".into(), description: "från Remotish".into() }).await.unwrap();
    store.set_security_group(&SecurityGroup { id: admin, name: "Admins".into(), description: "ändrad".into() }).await.unwrap();
    let admin_row = check.query_strings(&format!("SELECT Groupname, Description FROM SecurityGroups WHERE GroupId = '{admin}'")).await.unwrap();
    assert_eq!(admin_row, vec!["Administrators|Built-In".to_string()]);

    // Tilldelningar som Rocket-klienten gör dem (SecurityIdentsOfGroupSet + PropertiesUsageSet 0):
    // A: Drift (via Remotish) och Ops; B: Ops (egna, bryter arvet).
    store.set_item_idents(a, drift, &["_Read_", "_Edit_", "_Delete_:NoInherit"]).await.unwrap();
    check
        .execute_script(&format!(
            "EXEC SecurityIdentsOfGroupSet '{a}', '{ops}', N'_Read_,';
             EXEC SecurityIdentsOfGroupSet '{b}', '{ops}', N'_Read_,_Edit_,';
             EXEC PropertiesUsageSet '{b}', '{NIL}', '{base_sec}', 0;
             EXEC SecurityIdentsOfGroupSet '{b1}', '{drift}', N'_Delete_,';
             EXEC PropertiesUsageSet '{b1}', '{NIL}', '{base_sec}', 1;
             EXEC SecurityIdentsOfGroupSet '{c}', '{drift}', N'_Delete_,';"
        ))
        .await
        .unwrap();
    // Remotish skrev säkerhetsblockets användning 0 på A, som Rockets DataAccessor.SecurityIdentsOfGroupSet.
    let usage = check.query_strings(&format!("EXEC PropertiesUsageGet '{a}', '{NIL}', '{base_sec}'")).await.unwrap();
    assert_eq!(usage, vec![format!("{a}|{NIL}|{base_sec}|0")], "{usage:?}");

    let sid_user = |sid: &str, groups: &[&str]| CurrentUser { sid: sid.into(), group_sids: groups.iter().map(|g| g.to_string()).collect(), ..Default::default() };
    let kalle = sid_user("S-1-5-21-1-2-3-1001", &[]);
    let olle = sid_user("S-1-5-21-1-2-3-1002", &["S-1-5-21-1-2-3-2000"]);
    let eva = sid_user("0f0e0d0c-aaaa-4bbb-8ccc-123456789abc", &[entra_group]);
    let stina = CurrentUser { username: "stina".into(), domain: "ANNAN".into(), standalone: true, ..Default::default() };
    let boss = sid_user("S-1-5-21-1-2-3-9999", &[]);
    let nobody = sid_user("S-1-5-21-1-2-3-1003", &[]);
    let ghost = sid_user("S-1-5-21-1-2-3-1004", &[]);
    let users = [("kalle", &kalle), ("olle", &olle), ("eva", &eva), ("stina", &stina), ("boss", &boss), ("nobody", &nobody), ("ghost", &ghost)];
    let items = [("Connections", root), ("A", a), ("A1", a1), ("B", b), ("B1", b1), ("C", c), ("C1", c1)];

    // 1. Utan behörighetsblock (Rockets standard: ActivatePermissions = false) får alla allt.
    let snap = store.load().await.unwrap();
    assert!(!snap.security.settings.activate_permissions);
    for (_, u) in users {
        for (_, i) in items {
            assert_eq!(snap.security.effective(&snap.items, i, u), Rights::Unrestricted);
        }
        // Globala rättigheter: `InitializeUserSecurity` gör alla till administratörer när behörigheterna är av.
        assert_eq!(snap.security.global_rights(u), Rights::Unrestricted);
    }

    // 2. Aktivera behörigheter som Rocket lagrar dem: PermissionsSettings-blocket på det globala inställningsobjektet.
    check
        .execute_script(&format!(
            "EXEC PropertiesSet '{}', '{NIL}', '{}', N'{}'",
            ids::GLOBAL_SETTINGS_ITEM,
            security::PERMISSIONS_SETTINGS,
            rocket_json(serde_json::json!({"ActivatePermissions": true, "ShowRootItems": true, "NestedGroups": true}))
        ))
        .await
        .unwrap();
    let snap = store.load().await.unwrap();
    let sec = &snap.security;
    assert!(sec.settings.activate_permissions && sec.settings.show_root_items);

    // Medlemskap: Remotish ska ge exakt samma grupper som Rockets egna procedurer.
    for (name, u) in users {
        assert_eq!(sec.groups_of(u), rocket_groups(check, u).await, "medlemskap för {name}");
    }
    assert_eq!(sec.groups_of(&kalle), BTreeSet::from([drift]));
    for u in [&olle, &eva, &stina] {
        assert_eq!(sec.groups_of(u), BTreeSet::from([ops]));
    }
    assert_eq!(sec.groups_of(&boss), BTreeSet::from([admin]));
    // Gruppen saknas i SecurityGroups: Rockets LEFT JOIN ger NULL och raden räknas inte.
    assert!(sec.groups_of(&ghost).is_empty());

    // Effektiva rättigheter per objekt och användare enligt Rockets regler.
    let ops_rights = || [vec![], vec!["_Read_"], vec!["_Read_"], vec!["_Edit_", "_Read_"], vec!["_Edit_", "_Read_"], vec!["_Read_"], vec!["_Read_"]];
    let admin_rights = || std::array::from_fn(|_| vec!["Admin"]);
    let expected: [(&str, [Vec<&str>; 7]); 7] = [
        ("kalle", [vec![], vec!["_Delete_", "_Edit_", "_Read_"], vec!["_Edit_", "_Read_"], vec![], vec![], vec!["_Edit_", "_Read_"], vec!["_Edit_", "_Read_"]]),
        ("olle", ops_rights()),
        ("eva", ops_rights()),
        ("stina", ops_rights()),
        ("boss", admin_rights()),
        ("nobody", Default::default()),
        ("ghost", Default::default()),
    ];
    for ((name, u), (ename, rows)) in users.iter().zip(expected.iter()) {
        assert_eq!(name, ename);
        for ((iname, i), want) in items.iter().zip(rows.iter()) {
            assert_eq!(names(&sec.effective(&snap.items, *i, u)), *want, "{name} på {iname}");
        }
    }
    // Varifrån tilldelningarna kommer: B1 ärver B trots egna rader, C och C1 ärver A trots rader på C.
    let source: Vec<Uuid> = items.iter().map(|(_, i)| sec.assignment_source(&snap.items, *i, &kalle).unwrap().0).collect();
    assert_eq!(source, vec![root, a, a, b, b, a, a]);
    // Synlighet: roten syns (ShowRootItems), resten kräver _Read_.
    assert!(sec.is_visible(&snap.items, root, &nobody) && !sec.is_visible(&snap.items, a, &nobody));
    assert!(sec.is_visible(&snap.items, b1, &olle) && !sec.is_visible(&snap.items, b1, &kalle));

    // Åtgärder i trädet (`XtraTreeBase`): kalle har `_Delete_:NoInherit` på A – ta bort A men inte A1.
    let p = sec.item_permissions(&snap.items, a, &kalle);
    assert!(p.read && p.edit && p.delete && !p.create && !p.drop_target, "{p:?}");
    let p = sec.item_permissions(&snap.items, a1, &kalle);
    assert!(p.read && p.edit && !p.delete, "{p:?}");
    let p = sec.item_permissions(&snap.items, b, &olle);
    assert!(p.read && p.edit && !p.delete && !p.create, "{p:?}");
    assert_eq!(sec.item_permissions(&snap.items, b1, &kalle), security::ItemPermissions::default(), "kalle ser inte B1");
    assert!(!sec.item_permissions(&snap.items, root, &boss).delete, "rötter tas aldrig bort");
    // Inga globala rader än: inget öppet standardläge (utom för Administrators).
    for (name, u) in users {
        let want = if name == "boss" { vec!["Admin".to_string()] } else { vec![] };
        assert_eq!(names(&sec.global_rights(u)), want, "globalt för {name}");
    }

    // 3. Globala rättigheter som Rocket lagrar dem: tilldelningar på det globala säkerhetsobjektet
    // (`DataAccessor.GlobalSecurityBaseItem`, id `Guid.Empty`). Drift via Remotish, Ops med Rockets
    // procedur, och en kvarglömd rad för gruppen som saknas.
    let nil = security::GLOBAL_SECURITY_ITEM;
    store.set_global_idents(drift, &[security::QUICK_CONNECT, security::MOVE_ITEMS]).await.unwrap();
    store.set_global_idents(admin, &[security::QUICK_CONNECT]).await.unwrap();
    check
        .execute_script(&format!(
            "EXEC SecurityIdentsOfGroupSet '{nil}', '{ops}', N'ExportImport,CopyItems:NoInherit,';
             EXEC SecurityIdentsOfGroupSet '{nil}', '{ghost_group}', N'QuickConnect,';"
        ))
        .await
        .unwrap();
    let rows = check
        .query_strings(&format!("SELECT GroupId, SecurityIdent FROM SecurityAssignment WHERE ItemId = '{nil}' ORDER BY SecurityIdent"))
        .await
        .unwrap();
    assert_eq!(rows.len(), 5, "Administrators skrivs inte: {rows:?}");
    assert!(rows.iter().all(|r| !r.to_uppercase().starts_with(&admin.to_string().to_uppercase())), "{rows:?}");
    let snap = store.load().await.unwrap();
    let sec = &snap.security;
    let expected_global: [(&str, Vec<&str>); 7] = [
        ("kalle", vec!["MoveItems", "QuickConnect"]),
        ("olle", vec!["CopyItems", "ExportImport"]),
        ("eva", vec!["CopyItems", "ExportImport"]),
        ("stina", vec!["CopyItems", "ExportImport"]),
        ("boss", vec!["Admin"]),
        ("nobody", vec![]),
        ("ghost", vec![]),
    ];
    for ((name, u), (ename, want)) in users.iter().zip(expected_global.iter()) {
        assert_eq!(name, ename);
        assert_eq!(names(&sec.global_rights(u)), *want, "globalt för {name}");
    }
    assert!(sec.global_rights(&kalle).allows(security::QUICK_CONNECT) && !sec.global_rights(&olle).allows(security::QUICK_CONNECT));
    // De globala raderna påverkar inte objekten (det globala objektet finns inte i trädet).
    for ((name, u), (_, rows)) in users.iter().zip(expected.iter()) {
        for ((iname, i), want) in items.iter().zip(rows.iter()) {
            assert_eq!(names(&sec.effective(&snap.items, *i, u)), *want, "{name} på {iname} efter globala rader");
        }
    }

    private_items_scenario(store, check, a, drift, &kalle, &olle).await;
}

/// Privata objekt som Rocket lagrar dem (regel 11): `Items.UserId` = ägarens id i `Users` (från
/// Rockets `UserGetId`, som Rocket-klienten anropar vid inloggning) och `Private` = 1. Rockets
/// `BaseItemGetAll(@UserId)` ger dem bara till ägaren, och Remotish ska ge samma bild och samma
/// trädåtgärder som `XtraTreeBase`/`CustomPropertiesDialog`.
async fn private_items_scenario(store: &mut RocketSqlStore, check: &mut RocketSqlStore, a: Uuid, drift: Uuid, kalle: &CurrentUser, olle: &CurrentUser) {
    let pk = uuid!("5EC00000-0000-0000-0000-0000000000F1");
    let conn_t = NodeType::Connection.guid();
    // Användarraderna skapas med Rockets egen procedur: kalle via Remotish (samma anrop som
    // `SqlDataAccessor.InitializeUser`), olle direkt.
    let kalle_row = store.ensure_user("kalle", "example.local", security::USER_TYPE_WINDOWS, &kalle.sid).await.unwrap();
    assert_eq!(store.ensure_user("kalle", "example.local", security::USER_TYPE_WINDOWS, &kalle.sid).await.unwrap().id, kalle_row.id, "UserGetId återanvänder raden");
    let olle_id: Uuid = check
        .query_strings(&format!("EXEC UserGetId N'olle', N'example.local', 0, N'{}', N''", olle.sid))
        .await
        .unwrap()[0]
        .split('|')
        .next()
        .unwrap()
        .parse()
        .unwrap();
    // Kalles privata anslutning i A, skapad med Rockets BaseItemSet.
    check
        .execute_script(&format!("EXEC BaseItemSet '{pk}', '{a}', '{}', N'Kalles privata', '{conn_t}', N'', NULL, NULL, 1;", kalle_row.id))
        .await
        .unwrap();
    let visible_in_rocket = |rows: Vec<String>, id: Uuid| rows.iter().any(|r| r.to_lowercase().starts_with(&id.to_string()));
    assert!(visible_in_rocket(check.query_strings(&format!("EXEC BaseItemGetAll '{}'", kalle_row.id)).await.unwrap(), pk), "Rocket ger ägaren objektet");
    assert!(!visible_in_rocket(check.query_strings(&format!("EXEC BaseItemGetAll '{olle_id}'")).await.unwrap(), pk), "men inte olle");

    let snap = store.load().await.unwrap();
    let sec = &snap.security;
    let kalle = CurrentUser { user_id: sec.user_id_for(kalle).expect("kalle finns i Users"), ..kalle.clone() };
    let olle = CurrentUser { user_id: sec.user_id_for(olle).expect("olle finns i Users"), ..olle.clone() };
    assert_eq!((kalle.user_id, olle.user_id), (kalle_row.id, olle_id));
    let item = snap.items.iter().find(|i| i.id == pk).unwrap();
    assert!(item.private && item.user_id == kalle.user_id);
    // Synlighet som BaseItemGetAll: ägaren ser objektet (utan _Read_ på det), olle inte.
    assert!(sec.is_visible(&snap.items, pk, &kalle) && !sec.is_visible(&snap.items, pk, &olle));
    assert!(snap.tree_for(&kalle).find(pk).is_some() && snap.tree_for(&olle).find(pk).is_none());
    // Kalle saknar _Private_: får byta namn (TreeList_SelectionChanged) men inte ta bort
    // (IsDeleteAllowed) eller ändra namn/beskrivning i egenskapsdialogen (LoadData).
    let p = sec.item_permissions(&snap.items, pk, &kalle);
    assert!(p.read && p.edit && !p.delete && !p.properties && p.settings && p.credentials, "{p:?}");
    assert_eq!(sec.item_permissions(&snap.items, pk, &olle), security::ItemPermissions::default());
    // Nytt objekt i A utan _CreateSubItems_ och _Private_: inget får skapas.
    assert!(!sec.new_item_rights(&snap.items, a, NodeType::Connection, &kalle).allowed);

    // Ge Drift _Private_ på A (Rocket-klientens sätt: SecurityIdentsOfGroupSet + PropertiesUsageSet 0).
    store.set_item_idents(a, drift, &["_Read_", "_Edit_", "_Delete_:NoInherit", "_Private_"]).await.unwrap();
    let mut snap = store.load().await.unwrap();
    let sec = snap.security.clone();
    let p = sec.item_permissions(&snap.items, pk, &kalle);
    assert!(p.delete && p.properties, "{p:?}");
    // Bara _Private_ i A: ett nytt objekt blir tvingat privat (NewItemClick/LoadData/SetValues).
    let r = sec.new_item_rights(&snap.items, a, NodeType::Connection, &kalle);
    assert!(r.allowed && r.private_default && !r.private_choosable, "{r:?}");

    // Remotish skapar ett privat objekt med Rockets BaseItemSet (UserId = ägaren, Private = 1).
    snap.take_changes();
    let mine = snap.add_connection(a, "Remotish privat", &ConnectionSettings { host: "privat01".into(), ..Default::default() }).unwrap();
    snap.set_item_private(mine, true, kalle.user_id).unwrap();
    store.apply(&snap.take_changes()).await.unwrap();
    let row = check.query_strings(&format!("SELECT UserId, Private FROM Items WHERE ItemId = '{mine}'")).await.unwrap();
    assert_eq!(row, vec![format!("{}|1", kalle.user_id)], "en rad, ägd av kalle");
    assert!(visible_in_rocket(check.query_strings(&format!("EXEC BaseItemGetAll '{}'", kalle.user_id)).await.unwrap(), mine));
    assert!(!visible_in_rocket(check.query_strings(&format!("EXEC BaseItemGetAll '{olle_id}'")).await.unwrap(), mine));

    // "Convert to public" (BaseProperties.SimpleButtonConvertToPublic_Click): UserId nil, Private 0,
    // och objektet syns för alla med _Read_.
    assert_eq!(snap.make_public(mine).unwrap(), 1);
    store.apply(&snap.take_changes()).await.unwrap();
    let row = check.query_strings(&format!("SELECT UserId, Private FROM Items WHERE ItemId = '{mine}'")).await.unwrap();
    assert_eq!(row, vec![format!("{NIL}|0")]);
    assert!(visible_in_rocket(check.query_strings(&format!("EXEC BaseItemGetAll '{olle_id}'")).await.unwrap(), mine));
}

/// Personliga värden och arv av block: Rockets procedurer skriver personliga rader (`PropertiesSet`
/// med användarens `UserId`) och användningsrader (`PropertiesUsageSet`); Remotish löser upp dem som
/// Rockets `DataAccessor.PropertiesGet` och skriver själv tillbaka via samma procedurer.
async fn properties_scenario(store: &mut RocketSqlStore, check: &mut RocketSqlStore) {
    use remotish_core::properties::blocks;
    use remotish_core::settings::REMOTISH_CONNECTION_BLOCK;
    use remotish_core::{PropertyUsage, Section};
    let me = store.ensure_user("pelle", "remotish.test", 0, "S-1-5-21-9-9-9-1001").await.unwrap().id;
    let other = store.ensure_user("olga", "remotish.test", 0, "S-1-5-21-9-9-9-1002").await.unwrap().id;
    let mut snap = store.load().await.unwrap();
    let folder = snap.add_folder(ids::ROOT_CONNECTIONS, "Arv").unwrap();
    let folder_settings = ConnectionSettings { username: Some("mappanvändare".into()), logon_actions: vec![(String::new(), "echo MAPP".into())], ..Default::default() };
    snap.set_connection_settings(folder, &folder_settings).unwrap();
    let shared = ConnectionSettings { protocol: Protocol::Ssh, host: "arv01".into(), username: Some("delad".into()), logon_actions: vec![(String::new(), "echo DELAD".into())], ..Default::default() };
    let conn = snap.add_connection(folder, "Arv-server", &shared).unwrap();
    store.apply(&snap.take_changes()).await.unwrap();

    // Rocket: personligt block för "me", personlig användning av SSH-blocket, och inloggningen ärvs
    // från mappen för alla (gemensam rad).
    let mut personal = shared.clone();
    personal.logon_actions = vec![(String::new(), "echo PERSONLIG".into())];
    let ssh = Section::Protocol.usage_role(Protocol::Ssh);
    assert_eq!(ssh, blocks::SSH_CONNECTION);
    check
        .execute_script(&format!(
            "EXEC PropertiesSet '{conn}', '{me}', '{REMOTISH_CONNECTION_BLOCK}', N'{}';
             EXEC PropertiesUsageSet '{conn}', '{me}', '{ssh}', 2;
             EXEC PropertiesUsageSet '{conn}', '{NIL}', '{}', 1;",
            serde_json::to_string(&personal).unwrap().replace('\'', "''"),
            blocks::CRED_ASSIGNMENT
        ))
        .await
        .unwrap();
    // Rockets egna läsprocedurer ger användarens rader och de gemensamma.
    let usage = check.query_strings(&format!("EXEC PropertiesUsageGet '{conn}', '{me}', '{NIL}'")).await.unwrap();
    assert_eq!(usage.len(), 2, "{usage:?}");
    let other_usage = check.query_strings(&format!("EXEC PropertiesUsageGet '{conn}', '{other}', '{NIL}'")).await.unwrap();
    assert_eq!(other_usage.len(), 1, "en annan användare ser bara den gemensamma raden: {other_usage:?}");

    let snap = store.load().await.unwrap();
    let mine = snap.effective_connection(conn, me).unwrap();
    assert_eq!(mine.settings.logon_actions[0].1, "echo PERSONLIG", "personligt värde går före det delade för användaren");
    assert_eq!(mine.settings.username.as_deref(), Some("mappanvändare"), "inloggningen ärvs från mappen");
    assert_eq!(mine.settings.host, "arv01", "målet är alltid det delade");
    let cred = mine.sections.iter().find(|s| s.section == Section::Credentials).unwrap();
    assert_eq!((cred.usage, cred.inherited_from), (Some(1), Some(folder)));
    let theirs = snap.effective_connection(conn, other).unwrap();
    assert_eq!(theirs.settings.logon_actions[0].1, "echo DELAD", "andra användare får det delade värdet");
    assert_eq!(theirs.settings.username.as_deref(), Some("mappanvändare"));

    // Remotish: programmen före/efter blir personliga för "me" och sparas via Rockets procedurer.
    let mut snap = snap;
    let apps = Section::Apps.usage_role(Protocol::Ssh);
    snap.set_usage(conn, apps, me, Some(PropertyUsage::Personal)).unwrap();
    let mut edited = snap.effective_connection(conn, me).unwrap().settings;
    let app_id = uuid!("BBBB0000-0000-0000-0000-000000000001");
    edited.post_start_app = Some(app_id);
    edited.logon_actions = vec![(String::new(), "echo PERSONLIG2".into())];
    let plan = snap.plan_connection_save(conn, me, &edited).unwrap();
    assert!(plan.iter().all(|(_, t)| *t == me), "{plan:?}");
    snap.apply_connection_save(conn, me, &edited, &plan).unwrap();
    store.apply(&snap.take_changes()).await.unwrap();
    let rows = check.query_strings(&format!("SELECT Usage FROM ItemPropertiesUsage WHERE ItemId = '{conn}' AND UserId = '{me}' AND RolePropertyId = '{apps}'")).await.unwrap();
    assert_eq!(rows, vec!["2".to_string()]);
    let data = check.query_strings(&format!("EXEC PropertiesGet '{conn}', '{me}', '{REMOTISH_CONNECTION_BLOCK}'")).await.unwrap();
    assert!(data.iter().any(|r| r.contains(&me.to_string()) && r.contains("PERSONLIG2") && r.contains(&app_id.to_string())), "{data:?}");
    // Rockets ConnectionProperties speglas bara från det delade blocket (blocket är bara standard).
    let cp = check.query_strings(&format!("SELECT COUNT(*) FROM ItemProperties WHERE ItemId = '{conn}' AND UserId = '{me}' AND RolePropertyId = '{ROCKET_BLOCK}'")).await.unwrap();
    assert_eq!(cp, vec!["0".to_string()]);
    let back = store.load().await.unwrap();
    assert_eq!(back.effective_connection(conn, me).unwrap().settings.post_start_app, Some(app_id));
    assert_eq!(back.effective_connection(conn, other).unwrap().settings.post_start_app, None);

    // "Remove Personal Properties" (`PropertiesRemove`) och borttagen användningsrad (`PropertiesUsageRemove`).
    let mut back = back;
    assert!(back.remove_block(conn, REMOTISH_CONNECTION_BLOCK, me));
    // Återskrivningen gav även personliga Rocket-block för delarna (`ConnectionPrePostApp`, `SSH_Connection`).
    assert!(back.remove_block(conn, blocks::CONNECTION_PRE_POST_APP, me));
    assert!(back.remove_block(conn, blocks::SSH_CONNECTION, me));
    back.set_usage(conn, blocks::CRED_ASSIGNMENT, uuid::Uuid::nil(), None).unwrap();
    store.apply(&back.take_changes()).await.unwrap();
    let left = check
        .query_strings(&format!(
            "SELECT (SELECT COUNT(*) FROM ItemProperties WHERE ItemId = '{conn}' AND UserId = '{me}'),
                    (SELECT COUNT(*) FROM ItemPropertiesUsage WHERE ItemId = '{conn}' AND UserId = '{NIL}')"
        ))
        .await
        .unwrap();
    assert_eq!(left, vec!["0|0".to_string()]);
    let last = store.load().await.unwrap().effective_connection(conn, me).unwrap();
    assert_eq!(last.settings.username.as_deref(), Some("delad"), "utan gemensam ärv-rad gäller det delade värdet igen");
    assert_eq!(last.settings.logon_actions.len(), 0, "personlig användning utan personligt block: standardvärden (Rocket)");
}

/// En anslutning som bara finns i Rocket: Rockets egna block skrivna som Rocket skriver dem (JSON-formatet
/// ur raderna som Rockets RD-PSAPI skrev, via `BaseItemSet`, `PropertiesSet` och `PropertiesUsageSet`).
/// Remotish ska ansluta med Rockets värden enligt Rockets regler: inloggningskopplingen ärvs från mappen
/// (`Inherit` med en egen rad), SSH-porten är personlig för en användare och delad för andra, och
/// inloggningsuppgiftens användarnamn kommer ur `CredentialProperties`.
async fn native_blocks_scenario(store: &mut RocketSqlStore, check: &mut RocketSqlStore) {
    use remotish_core::properties::blocks;
    use remotish_core::{PropertyUsage, Section};
    let me = store.ensure_user("nina", "remotish.test", 0, "S-1-5-21-9-9-9-1003").await.unwrap().id;
    let other = store.ensure_user("nils", "remotish.test", 0, "S-1-5-21-9-9-9-1004").await.unwrap().id;
    let (folder, conn, cred, cred2) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    let json = |v: serde_json::Value| rocket_json(v);
    check
        .execute_script(&format!(
            "EXEC BaseItemSet '{folder}', '{root}', '{NIL}', N'Rocket-arv', '{fnt}', N'', NULL, NULL, 0;
             EXEC BaseItemSet '{conn}', '{folder}', '{NIL}', N'Rocket-ssh', '{cnt}', N'', NULL, NULL, 0;
             EXEC BaseItemSet '{cred}', '{croot}', '{NIL}', N'Rocket-uppgift', '{crnt}', N'', NULL, NULL, 0;
             EXEC BaseItemSet '{cred2}', '{croot}', '{NIL}', N'Annan uppgift', '{crnt}', N'', NULL, NULL, 0;
             EXEC PropertiesSet '{cred}', '{NIL}', '{credprops}', N'{c1}';
             EXEC PropertiesSet '{cred2}', '{NIL}', '{credprops}', N'{c2}';
             EXEC PropertiesSet '{folder}', '{NIL}', '{assign}', N'{fa}';
             EXEC PropertiesSet '{conn}', '{NIL}', '{cp}', N'{cpd}';
             EXEC PropertiesSet '{conn}', '{NIL}', '{ssh}', N'{ssh_shared}';
             EXEC PropertiesSet '{conn}', '{me}', '{ssh}', N'{ssh_mine}';
             EXEC PropertiesUsageSet '{conn}', '{me}', '{ssh}', 2;
             EXEC PropertiesSet '{conn}', '{NIL}', '{assign}', N'{ca}';
             EXEC PropertiesUsageSet '{conn}', '{NIL}', '{assign}', 1;
             EXEC PropertiesSet '{conn}', '{NIL}', '{prepost}', N'{pp}';",
            root = ids::ROOT_CONNECTIONS,
            croot = ids::ROOT_CREDENTIALS,
            fnt = NodeType::FolderConnections.guid(),
            cnt = NodeType::Connection.guid(),
            crnt = NodeType::Credential.guid(),
            credprops = blocks::CREDENTIAL_PROPERTIES,
            assign = blocks::CRED_ASSIGNMENT,
            cp = blocks::CONNECTION_PROPERTIES,
            ssh = blocks::SSH_CONNECTION,
            prepost = blocks::CONNECTION_PRE_POST_APP,
            c1 = json(serde_json::json!({"Username": "rocketuser", "Domain": "CORP", "Password": "gC/otU2X8RuPimmVsH0Pn61c", "AlwaysPromptForPassword": false, "UseLocalComputer": false, "CryptoVersion": 2, "KeyScope": 1, "KeyVersion": 1})),
            c2 = json(serde_json::json!({"Username": "fel", "Password": ""})),
            fa = json(serde_json::json!({"UseMainCredentials": true, "CredentialsId": cred, "SSO": false})),
            ca = json(serde_json::json!({"UseMainCredentials": true, "CredentialsId": cred2, "SSO": false})),
            cpd = json(serde_json::json!({"Destination": "sshhost", "Protocol": 3, "IpAddress": "", "AdditionalIp": [], "Url": "", "PreStartAppId": NIL, "PostStartAppId": NIL, "Tags": ""})),
            ssh_shared = json(serde_json::json!({"Port": "2201", "Compression": false, "PuTTYSession": "Default Settings", "Logfile": "", "RemoteCommand": "", "PseudoTerminal": false, "LogMode": 0})),
            ssh_mine = json(serde_json::json!({"Port": "2202", "Compression": false, "PuTTYSession": "Default Settings", "Logfile": "", "RemoteCommand": "uptime", "PseudoTerminal": false, "LogMode": 0, "FramtidaFalt": "behålls"})),
            pp = json(serde_json::json!({"ConnectReason": 0, "PreStartAppId": NIL, "PostStartAppId": NIL, "ContinueExitCode": ""})),
        ))
        .await
        .expect("Rocket-blocken");
    // Rockets läsprocedur ger användaren dennes rader och de delade.
    let rows = check.query_strings(&format!("EXEC PropertiesGet '{conn}', '{me}', '{}'", blocks::SSH_CONNECTION)).await.unwrap();
    assert_eq!(rows.len(), 2, "{rows:?}");

    let snap = store.load().await.unwrap();
    let mine = snap.effective_connection(conn, me).unwrap();
    assert_eq!((mine.settings.protocol, mine.settings.host.as_str()), (Protocol::Ssh, "sshhost"));
    assert_eq!(mine.settings.port, Some(2202), "personlig SSH-port");
    assert_eq!(mine.settings.ssh.remote_command.as_deref(), Some("uptime"), "personligt RemoteCommand (körs i stället för skalet)");
    assert_eq!(mine.settings.credential_id, Some(cred), "inloggningskopplingen ärvs från mappen");
    let c = mine.sections.iter().find(|s| s.section == Section::Credentials).unwrap();
    assert_eq!((c.usage, c.inherited_from), (Some(1), Some(folder)));
    assert!(mine.sections.iter().any(|s| s.section == Section::Protocol && s.personal));
    let theirs = snap.effective_connection(conn, other).unwrap();
    assert_eq!((theirs.settings.port, theirs.settings.credential_id), (Some(2201), Some(cred)), "andra får den delade porten");
    assert_eq!(theirs.settings.ssh.remote_command, None);
    let uppgift = snap.effective_credential(cred, me).unwrap();
    assert_eq!((uppgift.username.as_str(), uppgift.domain.as_deref(), uppgift.protected_password), ("rocketuser", Some("CORP"), None));

    // Remotish ändrar målet: Remotish block skapas med Rockets värden som utgångspunkt.
    let mut snap = snap;
    let mut edited = snap.effective_connection(conn, other).unwrap().settings;
    edited.host = "sshhost2".into();
    let plan = snap.plan_connection_save(conn, other, &edited).unwrap();
    snap.apply_connection_save(conn, other, &edited, &plan).unwrap();
    store.apply(&snap.take_changes()).await.unwrap();
    let back = store.load().await.unwrap();
    let e = back.effective_connection(conn, me).unwrap().settings;
    assert_eq!((e.host.as_str(), e.port, e.credential_id), ("sshhost2", Some(2202), Some(cred)), "personlig port och ärvd inloggning finns kvar");
    let e = back.effective_connection(conn, other).unwrap().settings;
    assert_eq!((e.port, e.credential_id), (Some(2201), Some(cred)));
    // Rockets ConnectionProperties följer målet; Rockets övriga block är orörda.
    let left = check.query_strings(&format!("SELECT COUNT(*) FROM ItemProperties WHERE ItemId = '{conn}' AND RolePropertyId IN ('{}', '{}')", blocks::SSH_CONNECTION, blocks::CRED_ASSIGNMENT)).await.unwrap();
    assert_eq!(left, vec!["3".to_string()]);
    // Den delade raden gäller: Remotish block bär Rockets delade inloggningskoppling (cred2).
    let mut back = back;
    back.set_usage(conn, blocks::CRED_ASSIGNMENT, uuid::Uuid::nil(), Some(PropertyUsage::Default)).unwrap();
    assert_eq!(back.effective_connection(conn, other).unwrap().settings.credential_id, Some(cred2));
    store.apply(&back.take_changes()).await.unwrap();

    // Återskrivning: Remotish ändrar användarens personliga protokollinställningar och den delade
    // inloggningskopplingen. Rockets egna block skrivs med `PropertiesSet` på rätt rad, i Rockets format,
    // med okända fält kvar; Rockets läsprocedur ger användaren de nya värdena och andra de delade.
    let row = |user: Uuid, role: Uuid| format!("SELECT Data FROM ItemProperties WHERE ItemId = '{conn}' AND UserId = '{user}' AND RolePropertyId = '{role}'");
    let mut back = store.load().await.unwrap();
    let mut edited = back.effective_connection(conn, me).unwrap().settings;
    edited.ssh.remote_command = Some("hostname".into());
    edited.ssh.compression = true;
    edited.terminal.log_file = Some(r"C:\loggar\nina.log".into());
    let plan = back.plan_connection_save(conn, me, &edited).unwrap();
    assert_eq!(plan, vec![(Section::Protocol, me)]);
    back.apply_connection_save(conn, me, &edited, &plan).unwrap();
    store.apply(&back.take_changes()).await.unwrap();
    let mine_ssh = decode(&check.query_strings(&row(me, blocks::SSH_CONNECTION)).await.unwrap()[0]);
    assert_eq!(mine_ssh["RemoteCommand"], "hostname");
    assert_eq!((mine_ssh["Compression"].as_bool(), mine_ssh["Port"].as_str(), mine_ssh["LogMode"].as_i64()), (Some(true), Some("2202"), Some(0)));
    assert_eq!(mine_ssh["Logfile"], r"C:\loggar\nina.log");
    assert_eq!(mine_ssh["FramtidaFalt"], "behålls", "okända fält bevaras");
    let shared_ssh = decode(&check.query_strings(&row(uuid::Uuid::nil(), blocks::SSH_CONNECTION)).await.unwrap()[0]);
    assert_eq!((shared_ssh["RemoteCommand"].as_str(), shared_ssh["Compression"].as_bool()), (Some(""), Some(false)), "den delade raden är orörd");
    let rocket_view = check.query_strings(&format!("EXEC PropertiesGet '{conn}', '{other}', '{}'", blocks::SSH_CONNECTION)).await.unwrap();
    assert_eq!(rocket_view.len(), 1, "en annan användare får bara den delade raden: {rocket_view:?}");

    let mut edited = back.effective_connection(conn, other).unwrap().settings;
    edited.credential_id = Some(cred);
    let plan = back.plan_connection_save(conn, other, &edited).unwrap();
    assert_eq!(plan, vec![(Section::Credentials, uuid::Uuid::nil())]);
    back.apply_connection_save(conn, other, &edited, &plan).unwrap();
    store.apply(&back.take_changes()).await.unwrap();
    let ca = decode(&check.query_strings(&row(uuid::Uuid::nil(), blocks::CRED_ASSIGNMENT)).await.unwrap()[0]);
    assert_eq!((ca["CredentialsId"].as_str(), ca["UseMainCredentials"].as_bool(), ca["SSO"].as_bool()), (Some(cred.to_string().as_str()), Some(true), Some(false)));
    // Rockets regler på enbart Rockets rader (Remotish block borttagna) ger samma värden.
    check.execute_script(&format!("DELETE FROM ItemProperties WHERE ItemId = '{conn}' AND RolePropertyId = '{}'", remotish_core::settings::REMOTISH_CONNECTION_BLOCK)).await.unwrap();
    let rocket_only = store.load().await.unwrap();
    let e = rocket_only.effective_connection(conn, me).unwrap().settings;
    assert_eq!((e.ssh.remote_command.as_deref(), e.ssh.compression, e.port, e.credential_id), (Some("hostname"), true, Some(2202), Some(cred)));
    assert_eq!(rocket_only.effective_connection(conn, other).unwrap().settings.ssh.remote_command, None);

    // En ny anslutning från Remotish får Rockets block (delade) i Rockets format.
    let mut snap = store.load().await.unwrap();
    let n = snap.add_connection(folder, "Remotish-rdp", &ConnectionSettings { protocol: Protocol::Rdp, host: "rdp9".into(), port: Some(3390), rdp: remotish_core::settings::RdpSettings { admin_console: true, ..Default::default() }, ..Default::default() }).unwrap();
    store.apply(&snap.take_changes()).await.unwrap();
    let rdp = decode(check.query_strings(&format!("EXEC PropertiesGet '{n}', '{NIL}', '{}'", blocks::RDP_CONNECTION)).await.unwrap()[0].split('|').find(|c| c.len() > 40).unwrap());
    assert_eq!((rdp["Port"].as_i64(), rdp["ConnectToConsole"].as_bool()), (Some(3390), Some(true)));

    // RDP:s övriga block skrivs tillbaka: Rockets `RDP_Resources` med okända fält finns redan; Remotish
    // ändrar upplösning, skrivare och gateway i de delade raderna (okända fält kvar).
    let row_of = |item: Uuid, user: Uuid, role: Uuid| format!("SELECT Data FROM ItemProperties WHERE ItemId = '{item}' AND UserId = '{user}' AND RolePropertyId = '{role}'");
    check
        .execute_script(&format!(
            "EXEC PropertiesSet '{n}', '{NIL}', '{res}', N'{d}';",
            res = blocks::RDP_RESOURCES,
            d = json(serde_json::json!({"ClipBoard": true, "Printer": false, "LocalDrives": false, "RdpDrives": [], "KeyboardMode": 2}))
        ))
        .await
        .unwrap();
    let mut snap = store.load().await.unwrap();
    assert!(snap.rocket_native_blocks);
    let mut edited = snap.effective_connection(n, Uuid::nil()).unwrap().settings;
    edited.rdp.width = Some(1920);
    edited.rdp.height = Some(1080);
    edited.rdp.redirect_printers = true;
    edited.rdp.gateway = Some("gw.remotish.test".into());
    let plan = snap.plan_connection_save(n, Uuid::nil(), &edited).unwrap();
    snap.apply_connection_save(n, Uuid::nil(), &edited, &plan).unwrap();
    store.apply(&snap.take_changes()).await.unwrap();
    let res = decode(&check.query_strings(&row_of(n, Uuid::nil(), blocks::RDP_RESOURCES)).await.unwrap()[0]);
    assert_eq!((res["Printer"].as_bool(), res["ClipBoard"].as_bool(), res["KeyboardMode"].as_i64()), (Some(true), Some(false), Some(2)), "Remotish värden (urklipp av i Remotish block), okända fält kvar: {res}");
    let disp = decode(&check.query_strings(&row_of(n, Uuid::nil(), blocks::BASE_DISPLAY)).await.unwrap()[0]);
    assert_eq!((disp["AutoSize"].as_bool(), disp["ResolutionX"].as_i64(), disp["ResolutionY"].as_i64()), (Some(false), Some(1920), Some(1080)));
    let gw = decode(&check.query_strings(&row_of(n, Uuid::nil(), blocks::RDP_GATEWAY)).await.unwrap()[0]);
    assert_eq!((gw["UsageType"].as_i64(), gw["Servername"].as_str()), (Some(1), Some("gw.remotish.test")));

    // Personliga protokollinställningar för `me`: visningen hamnar i användarens rad med användningen
    // Personlig, och Rockets `PropertiesGet` ger användaren den raden och andra bara den delade.
    let mut snap = store.load().await.unwrap();
    snap.set_usage(n, blocks::RDP_CONNECTION, me, Some(PropertyUsage::Personal)).unwrap();
    let mut edited = snap.effective_connection(n, me).unwrap().settings;
    edited.rdp.width = Some(1280);
    edited.rdp.height = Some(720);
    let plan = snap.plan_connection_save(n, me, &edited).unwrap();
    assert!(plan.contains(&(Section::Protocol, me)), "{plan:?}");
    snap.apply_connection_save(n, me, &edited, &plan).unwrap();
    store.apply(&snap.take_changes()).await.unwrap();
    let usage = check
        .query_strings(&format!("SELECT [Usage] FROM ItemPropertiesUsage WHERE ItemId = '{n}' AND UserId = '{me}' AND RolePropertyId = '{}'", blocks::BASE_DISPLAY))
        .await
        .unwrap();
    assert_eq!(usage, vec!["2".to_string()], "personlig användning för visningen");
    let mine = check.query_strings(&format!("EXEC PropertiesGet '{n}', '{me}', '{}'", blocks::BASE_DISPLAY)).await.unwrap();
    assert_eq!(mine.len(), 2, "användarens och den delade raden: {mine:?}");
    let theirs = check.query_strings(&format!("EXEC PropertiesGet '{n}', '{other}', '{}'", blocks::BASE_DISPLAY)).await.unwrap();
    assert_eq!(theirs.len(), 1, "{theirs:?}");
    assert_eq!(decode(&check.query_strings(&row_of(n, me, blocks::BASE_DISPLAY)).await.unwrap()[0])["ResolutionX"], 1280);
    check.execute_script(&format!("DELETE FROM ItemProperties WHERE ItemId = '{n}' AND RolePropertyId = '{}'", remotish_core::settings::REMOTISH_CONNECTION_BLOCK)).await.unwrap();
    let rocket_only = store.load().await.unwrap();
    let e = rocket_only.effective_connection(n, me).unwrap().settings;
    assert_eq!((e.rdp.width, e.rdp.height, e.rdp.gateway.as_deref(), e.rdp.redirect_printers), (Some(1280), Some(720), Some("gw.remotish.test"), true), "Rockets regler ger användarens visning");
    assert_eq!(rocket_only.effective_connection(n, other).unwrap().settings.rdp.width, Some(1920));

    // Nyckelfiler och inloggningsuppgifter skrivs med Rockets block (`KeyFileProperties` på nodtypen
    // `KeyFile`, användare och domän i `CredentialProperties` utan lösenord).
    let mut snap = store.load().await.unwrap();
    let key = remotish_core::rocket_native::KeyFile { username: Some("nyckel".into()), passphrase: Some("fras".into()), private_key: Some("-----BEGIN OPENSSH PRIVATE KEY-----\nx\n".into()), ..Default::default() };
    let k = snap.add_key_file(ids::ROOT_CREDENTIALS, "SQL-nyckel", &key).unwrap();
    let c = snap.add_credential(ids::ROOT_CREDENTIALS, "SQL-konto", &remotish_core::CredentialSettings { username: "sqlkalle".into(), domain: Some("CORP".into()), ..Default::default() }).unwrap();
    store.apply(&snap.take_changes()).await.unwrap();
    let nt = check.query_strings(&format!("SELECT NodeTypeId FROM Items WHERE ItemId = '{k}'")).await.unwrap();
    assert_eq!(nt[0].to_uppercase(), NodeType::KeyFile.guid().to_string().to_uppercase());
    let kp = decode(&check.query_strings(&row_of(k, Uuid::nil(), blocks::KEY_FILE_PROPERTIES)).await.unwrap()[0]);
    assert_eq!((kp["Username"].as_str(), kp["Passphrase"].as_str(), kp["Filename"].as_str()), (Some("nyckel"), Some("fras"), Some("")));
    let cp = decode(&check.query_strings(&row_of(c, Uuid::nil(), blocks::CREDENTIAL_PROPERTIES)).await.unwrap()[0]);
    assert_eq!((cp["Username"].as_str(), cp["Domain"].as_str(), cp["AlwaysPromptForPassword"].as_bool()), (Some("sqlkalle"), Some("CORP"), Some(true)));
    assert!(cp.get("Password").is_none(), "inget lösenord i Rockets block");
    let back = store.load().await.unwrap();
    assert_eq!(back.key_file_settings(k).unwrap(), key);

    // FreeRDP: Rockets egna block (`FreeRDP_Connection`, `FreeRDP_Experience`, `FreeRDP_Resources`,
    // `FreeRDP_Gateway`) och IP-/MAC-adress och egna fält i `ConnectionProperties` skrivs med Rockets
    // procedurer och läses med Rockets `PropertiesGet`; personliga värden hamnar i användarens rader.
    let mut snap = store.load().await.unwrap();
    let mut f = ConnectionSettings {
        protocol: Protocol::FreeRdp,
        host: "frdp9".into(),
        port: Some(3392),
        ip_address: Some("10.9.8.7".into()),
        mac_address: Some("00-11-22-33-44-55".into()),
        custom2: Some("rack 2".into()),
        ..Default::default()
    };
    f.rdp.admin_console = true;
    f.rdp.width = Some(1440);
    f.rdp.height = Some(900);
    f.rdp.color_depth = Some(24);
    f.rdp.redirect_clipboard = false;
    f.rdp.gateway = Some("fgw.remotish.test".into());
    let fid = snap.add_connection(folder, "Remotish-freerdp", &f).unwrap();
    store.apply(&snap.take_changes()).await.unwrap();
    let rocket_row = |rows: Vec<String>| decode(rows[0].split('|').find(|c| c.len() > 40).unwrap());
    let fc = rocket_row(check.query_strings(&format!("EXEC PropertiesGet '{fid}', '{NIL}', '{}'", blocks::FREERDP_CONNECTION)).await.unwrap());
    assert_eq!((fc["Port"].as_i64(), fc["ConnectToConsole"].as_bool(), fc["AutoReconnect"].as_bool()), (Some(3392), Some(true), Some(true)), "{fc}");
    let fe = decode(&check.query_strings(&row_of(fid, Uuid::nil(), blocks::FREERDP_EXPERIENCE)).await.unwrap()[0]);
    assert_eq!((fe["UseCustomResolution"].as_bool(), fe["ResolutionWidth"].as_i64(), fe["ResolutionHeight"].as_i64(), fe["ColorDepth"].as_i64()), (Some(true), Some(1440), Some(900), Some(24)));
    let fr = decode(&check.query_strings(&row_of(fid, Uuid::nil(), blocks::FREERDP_RESOURCES)).await.unwrap()[0]);
    assert_eq!(fr["ClipBoard"].as_bool(), Some(false));
    let fg = decode(&check.query_strings(&row_of(fid, Uuid::nil(), blocks::FREERDP_GATEWAY)).await.unwrap()[0]);
    assert_eq!((fg["UsageType"].as_i64(), fg["Servername"].as_str()), (Some(1), Some("fgw.remotish.test")));
    let cp = decode(&check.query_strings(&row_of(fid, Uuid::nil(), blocks::CONNECTION_PROPERTIES)).await.unwrap()[0]);
    assert_eq!((cp["IpAddress"].as_str(), cp["MacAddress"].as_str(), cp["Custom2"].as_str(), cp["Custom1"].as_str()), (Some("10.9.8.7"), Some("00-11-22-33-44-55"), Some("rack 2"), Some("")));
    // Okända fält i ett befintligt FreeRDP-block bevaras, och personliga värden går till användarens rad.
    check
        .execute_script(&format!(
            "EXEC PropertiesSet '{fid}', '{NIL}', '{exp}', N'{d}';",
            exp = blocks::FREERDP_EXPERIENCE,
            d = json(serde_json::json!({"ColorDepth": 24, "UseCustomResolution": true, "ResolutionWidth": 1440, "ResolutionHeight": 900, "GamingMode": true, "GfxCodec": 2}))
        ))
        .await
        .unwrap();
    let mut snap = store.load().await.unwrap();
    let mut edited = snap.effective_connection(fid, Uuid::nil()).unwrap().settings;
    edited.rdp.color_depth = Some(16);
    let plan = snap.plan_connection_save(fid, Uuid::nil(), &edited).unwrap();
    snap.apply_connection_save(fid, Uuid::nil(), &edited, &plan).unwrap();
    store.apply(&snap.take_changes()).await.unwrap();
    let shared = decode(&check.query_strings(&row_of(fid, Uuid::nil(), blocks::FREERDP_EXPERIENCE)).await.unwrap()[0]);
    assert_eq!((shared["ColorDepth"].as_i64(), shared["GamingMode"].as_bool(), shared["GfxCodec"].as_i64()), (Some(16), Some(true), Some(2)), "Rockets fält kvar: {shared}");
    let mut snap = store.load().await.unwrap();
    snap.set_usage(fid, blocks::FREERDP_CONNECTION, me, Some(PropertyUsage::Personal)).unwrap();
    let mut edited = snap.effective_connection(fid, me).unwrap().settings;
    edited.rdp.width = Some(1280);
    edited.rdp.height = Some(720);
    let plan = snap.plan_connection_save(fid, me, &edited).unwrap();
    assert!(plan.contains(&(Section::Protocol, me)), "{plan:?}");
    snap.apply_connection_save(fid, me, &edited, &plan).unwrap();
    store.apply(&snap.take_changes()).await.unwrap();
    let mine = decode(&check.query_strings(&row_of(fid, me, blocks::FREERDP_EXPERIENCE)).await.unwrap()[0]);
    assert_eq!((mine["ResolutionWidth"].as_i64(), mine["UseCustomResolution"].as_bool()), (Some(1280), Some(true)), "personlig rad: {mine}");
    let usage = check
        .query_strings(&format!("SELECT [Usage] FROM ItemPropertiesUsage WHERE ItemId = '{fid}' AND UserId = '{me}' AND RolePropertyId = '{}'", blocks::FREERDP_EXPERIENCE))
        .await
        .unwrap();
    assert_eq!(usage, vec!["2".to_string()], "personlig användning för FreeRDP_Experience");
    assert_eq!(check.query_strings(&format!("EXEC PropertiesGet '{fid}', '{me}', '{}'", blocks::FREERDP_EXPERIENCE)).await.unwrap().len(), 2);
    assert_eq!(check.query_strings(&format!("EXEC PropertiesGet '{fid}', '{other}', '{}'", blocks::FREERDP_EXPERIENCE)).await.unwrap().len(), 1);
    // Rockets regler på enbart Rockets rader ger samma värden.
    check.execute_script(&format!("DELETE FROM ItemProperties WHERE ItemId = '{fid}' AND RolePropertyId = '{}'", remotish_core::settings::REMOTISH_CONNECTION_BLOCK)).await.unwrap();
    let rocket_only = store.load().await.unwrap();
    let e = rocket_only.effective_connection(fid, me).unwrap().settings;
    // Personlig `FreeRDP_Connection` utan tidigare personliga värden: blockets standardvärden (konsol av),
    // som i Rocket; övriga block följer sin egen användning.
    assert_eq!((e.protocol, e.port, e.rdp.admin_console, e.rdp.width, e.rdp.height, e.rdp.color_depth, e.rdp.redirect_clipboard, e.rdp.gateway.as_deref()), (Protocol::FreeRdp, Some(3392), false, Some(1280), Some(720), Some(16), false, Some("fgw.remotish.test")));
    assert!(rocket_only.effective_connection(fid, other).unwrap().settings.rdp.admin_console, "andra får den delade konsolinställningen");
    assert_eq!((e.ip_address.as_deref(), e.mac_address.as_deref(), e.custom2.as_deref()), (Some("10.9.8.7"), Some("00-11-22-33-44-55"), Some("rack 2")));
    assert_eq!(rocket_only.effective_connection(fid, other).unwrap().settings.rdp.width, Some(1440));
}
