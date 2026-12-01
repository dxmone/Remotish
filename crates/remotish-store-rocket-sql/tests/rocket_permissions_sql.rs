//! Behörigheter: **Rockets egen utvärdering jämförd med Remotish** i samma Rocket-databas.
//!
//! Testet bygger ett träd, säkerhetsgrupper, medlemmar, tilldelningar, säkerhetsblockets användning
//! (gemensam och personlig rad), privata objekt och globala behörigheter med Rockets procedurer i en
//! databasmiljö som skapats med Rockets guide (se `rocket_client_sql`). Sedan loggar Rockets egen klient
//! in i miljön som den inloggade Windows-användaren via RD-PSAPI (`tools/rocket-verify`,
//! `Connect-RDEnvironment` → `EnvironmentLogin.LoginSilent` → `ConsolePrincipal.InitSecurityRoles` →
//! `DataAccessor.InitializeUserSecurity`, och `DataAccessor.LoadAllData`) och frågar Rockets
//! utvärderare direkt:
//!
//! * `DataAccessor.SecurityIsAdministrator()` och gruppmedlemskapet (`DataAccessor.m_AssignedGroups`),
//! * `DataAccessor.SecurityItemIsAllowedForIdent(string)` för globala behörigheter,
//! * `DataAccessor.BaseItemGet` (vilka objekt klienten läst in) och
//!   `DataAccessor.SecurityItemIsAllowedForIdent(IBaseItem, string)` för varje objekt och behörighet,
//! * `DataAccessor.SecurityAssignmentsItemActiveGet` (om tilldelningarna är ärvda),
//! * `DataAccessor.CheckAllBaseItemsForSecurity` (synligheten när trädet läses in),
//! * cmdletarna `Get-RDBaseItem` (vägrar utan `_Read_`) och `Remove-RDBaseItem` (vägrar utan `_Delete_`).
//!
//! Samma frågor besvaras av Remotish (`Security::groups_of`, `global_rights`, `effective`,
//! `assignment_source`, `is_visible`, `item_permissions`, `Snapshot::tree_for`) för samma användare
//! (`CurrentUser::windows` + `with_rocket_sid_source`, som i `remotish-desktop::rights::current_user`)
//! och allt ska stämma. Fyra lägen: behörigheter av, på med `UseWindowsIdentity` och dolda rötter, på
//! utan `UseWindowsIdentity` och med synliga rötter, samt användaren som administratör.
//!
//! Körs när `REMOTISH_ROCKET_SQL_ENV`, `REMOTISH_ROCKET_SQL_DB` (och vid privat skydd
//! `REMOTISH_ROCKET_SQL_PRIVATE_PASSWORD`) samt `REMOTISH_TEST_MSSQL` är satta. Allt testet skriver tas
//! bort efteråt (och före start, om en tidigare körning avbröts).

use remotish_core::security::{self, CurrentUser, Rights};
use remotish_core::{NodeType, SqlAuthType, Snapshot, ids};
use remotish_store_rocket_sql::{RocketSqlStore, SqlCredentials, SqlTarget, rocket_blocks};
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use uuid::{Uuid, uuid};

const NIL: Uuid = Uuid::nil();

// Testets objekt (prefix 7E570000) och grupper (prefix 7E57A000).
const F1: Uuid = uuid!("7E570000-0000-0000-0000-0000000000F1");
const C11: Uuid = uuid!("7E570000-0000-0000-0000-000000000C11");
const F12: Uuid = uuid!("7E570000-0000-0000-0000-000000000F12");
const C121: Uuid = uuid!("7E570000-0000-0000-0000-00000000C121");
const F13: Uuid = uuid!("7E570000-0000-0000-0000-000000000F13");
const C131: Uuid = uuid!("7E570000-0000-0000-0000-00000000C131");
const C14: Uuid = uuid!("7E570000-0000-0000-0000-000000000C14");
const C15: Uuid = uuid!("7E570000-0000-0000-0000-000000000C15");
const P1: Uuid = uuid!("7E570000-0000-0000-0000-0000000000A1");
const P2: Uuid = uuid!("7E570000-0000-0000-0000-0000000000A2");
const P3: Uuid = uuid!("7E570000-0000-0000-0000-0000000000A3");
const F2: Uuid = uuid!("7E570000-0000-0000-0000-0000000000F2");
const C21: Uuid = uuid!("7E570000-0000-0000-0000-000000000C21");
const F3: Uuid = uuid!("7E570000-0000-0000-0000-0000000000F3");
const C31: Uuid = uuid!("7E570000-0000-0000-0000-000000000C31");
const CR1: Uuid = uuid!("7E570000-0000-0000-0000-0000000000E1");
const CR2: Uuid = uuid!("7E570000-0000-0000-0000-0000000000E2");

const G_ME: Uuid = uuid!("7E57A000-0000-0000-0000-000000000001");
const G_USERS: Uuid = uuid!("7E57A000-0000-0000-0000-000000000002");
const G_OTHER: Uuid = uuid!("7E57A000-0000-0000-0000-000000000003");
const G_DENY: Uuid = uuid!("7E57A000-0000-0000-0000-000000000004");
const G_LABEL: Uuid = uuid!("7E57A000-0000-0000-0000-000000000005");
/// Medlemsrad (min SID) i en grupp som saknas i `SecurityGroups`.
const G_GHOST: Uuid = uuid!("7E57A000-0000-0000-0000-000000000006");
/// Medlemsrad med min SID i gemener.
const G_LOWER: Uuid = uuid!("7E57A000-0000-0000-0000-000000000007");

const OTHER_SID: &str = "S-1-5-21-7-7-7-1001";
/// Markör i `SecurityGroupUsers.Username` och `Users.Name` för testets rader.
const MARK: &str = "remotish-perm";

/// Behörigheter som frågas per objekt (även felstavade/kolon-varianter som inte ska gälla).
const ITEM_IDENTS: [&str; 16] = [
    security::READ,
    security::EDIT,
    security::DELETE,
    security::EDIT_PERSONAL,
    security::CREATE_SUB_ITEMS,
    security::PRIVATE,
    security::CHANGE_OF_CREDS,
    security::CHANGE_OF_DEFAULT_CREDS,
    security::CHANGE_OF_PERSONAL_CREDS,
    security::CHANGE_OF_ROLES,
    security::SET_USE_FOR_ALL,
    security::CONNECT_ALL,
    "ConnectAs",
    "_read_",
    "Extended:Foo",
    "_Delete_:NoInherit",
];

fn global_idents() -> Vec<String> {
    let mut v: Vec<String> = security::GLOBAL_IDENTS.iter().map(|(i, _)| i.to_string()).collect();
    for extra in ["MoveItems:NoInherit", "exportimport", "Extended:Bar", "Extended:Baz", "ChangeOfCreds"] {
        v.push(extra.into());
    }
    v
}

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
    let script = dir.join("permissions.ps1");
    std::fs::write(&script, ps).unwrap();
    let mut cmd = std::process::Command::new(verifier().unwrap());
    cmd.arg(&env).arg(env_name).arg("-").arg(&script);
    if let Ok(private) = std::env::var("REMOTISH_ROCKET_SQL_PRIVATE_PASSWORD") {
        cmd.arg(private);
    }
    let out = cmd.output().unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    assert!(out.status.success(), "Rocket kunde inte utvärdera behörigheterna:\n{stdout}\n{}", String::from_utf8_lossy(&out.stderr));
    stdout.lines().map(str::to_string).collect()
}

/// PowerShell som körs i Rockets egen klient efter inloggningen och skriver Rockets svar rad för rad.
fn oracle_script(items: &[Uuid], remove: &[Uuid]) -> String {
    let list = |v: &[String]| v.iter().map(|s| format!("'{}'", s.replace('\'', "''"))).collect::<Vec<_>>().join(",");
    let ids: Vec<String> = items.iter().map(Uuid::to_string).collect();
    let rm: Vec<String> = remove.iter().map(Uuid::to_string).collect();
    let item_idents: Vec<String> = ITEM_IDENTS.iter().map(|s| s.to_string()).collect();
    format!(
        r#"
$D = [CloudAdminCommon.Access.DataAccessor]
$ns = [Reflection.BindingFlags]'NonPublic,Static'
"ACTIVE|" + [CloudAdminCommon.Access.ConfigDataAccessor]::PermissionsSettings.ActivatePermissions
"ADMIN|" + $D::SecurityIsAdministrator()
$groups = $D.GetField("m_AssignedGroups", $ns).GetValue($null)
if ($groups -ne $null) {{ foreach ($g in $groups) {{ "GROUP|" + $g }} }}
foreach ($i in @({globals})) {{ "GLOBAL|" + $i + "|" + $D::SecurityItemIsAllowedForIdent($i) }}
$loaded = [System.Collections.Generic.List[CloudAdminAPI.Interfaces.IBaseItem]]::new()
foreach ($id in @({ids})) {{
  $it = $D::BaseItemGet([guid]$id)
  if ($it -eq $null) {{ "MISSING|" + $id; continue }}
  $loaded.Add($it)
  foreach ($i in @({item_idents})) {{ "RIGHT|" + $id + "|" + $i + "|" + $D::SecurityItemIsAllowedForIdent($it, $i) }}
  $fromParent = $false
  $null = $D::SecurityAssignmentsItemActiveGet($it, [ref]$fromParent)
  "INHERITED|" + $id + "|" + $fromParent
  $r = Get-RDBaseItem -ItemId ([guid]$id) -WarningAction SilentlyContinue
  "PSREAD|" + $id + "|" + ($r -ne $null)
}}
$vis = $D.GetMethod("CheckAllBaseItemsForSecurity", $ns).Invoke($null, @(,$loaded))
foreach ($v in $vis) {{ "VISIBLE|" + $v.ItemId }}
foreach ($id in @({rm})) {{ $null = Remove-RDBaseItem -ItemId ([guid]$id) -WarningAction SilentlyContinue; "REMOVE|" + $id }}
"END"
"#,
        globals = list(&global_idents()),
        ids = list(&ids),
        item_idents = list(&item_idents),
        rm = if rm.is_empty() { String::new() } else { list(&rm) },
    )
}

#[derive(Debug, Default)]
struct RocketView {
    active: bool,
    admin: bool,
    groups: BTreeSet<Uuid>,
    global: BTreeMap<String, bool>,
    missing: BTreeSet<Uuid>,
    rights: BTreeMap<(Uuid, String), bool>,
    inherited: BTreeMap<Uuid, bool>,
    ps_read: BTreeMap<Uuid, bool>,
    visible: BTreeSet<Uuid>,
}

fn parse(lines: &[String]) -> RocketView {
    assert!(lines.iter().any(|l| l == "END"), "Rockets skript avslutades inte: {lines:?}");
    let b = |s: &str| s.eq_ignore_ascii_case("true");
    let id = |s: &str| Uuid::parse_str(s).unwrap();
    let mut v = RocketView::default();
    for l in lines {
        let p: Vec<&str> = l.split('|').collect();
        match p[0] {
            "ACTIVE" => v.active = b(p[1]),
            "ADMIN" => v.admin = b(p[1]),
            "GROUP" => {
                v.groups.insert(id(p[1]));
            }
            "GLOBAL" => {
                v.global.insert(p[1].into(), b(p[2]));
            }
            "MISSING" => {
                v.missing.insert(id(p[1]));
            }
            "RIGHT" => {
                v.rights.insert((id(p[1]), p[2].into()), b(p[3]));
            }
            "INHERITED" => {
                v.inherited.insert(id(p[1]), b(p[2]));
            }
            "PSREAD" => {
                v.ps_read.insert(id(p[1]), b(p[2]));
            }
            "VISIBLE" => {
                v.visible.insert(id(p[1]));
            }
            _ => {}
        }
    }
    v
}

fn all_items() -> Vec<Uuid> {
    let roots = [ids::ROOT_CONNECTIONS, ids::ROOT_CREDENTIALS, ids::ROOT_APPLICATIONS, ids::ROOT_FAVORITES, ids::ROOT_LAYOUTS, ids::ROOT_VIEWS];
    let mine = [F1, C11, F12, C121, F13, C131, C14, C15, P1, P2, P3, F2, C21, F3, C31, CR1, CR2];
    roots.into_iter().chain(mine).collect()
}

/// Tar bort allt testet kan ha skrivit (även efter en avbruten körning).
async fn purge(check: &mut RocketSqlStore) {
    let roots: Vec<String> = all_items()[..6].iter().map(|r| format!("'{r}'")).collect();
    check
        .execute_script(&format!(
            "DELETE FROM SecurityAssignment WHERE CAST(ItemId AS nvarchar(36)) LIKE '7E570000%' OR CAST(GroupId AS nvarchar(36)) LIKE '7E57A000%';
             DELETE FROM SecurityGroupUsers WHERE Username LIKE N'{MARK}%' OR CAST(GroupId AS nvarchar(36)) LIKE '7E57A000%';
             DELETE FROM SecurityGroups WHERE CAST(GroupId AS nvarchar(36)) LIKE '7E57A000%';
             DELETE FROM ItemPropertiesUsage WHERE CAST(ItemId AS nvarchar(36)) LIKE '7E570000%'
                OR (RolePropertyId = '{bs}' AND ItemId IN ('{NIL}', {roots}));
             DELETE FROM ItemProperties WHERE CAST(ItemId AS nvarchar(36)) LIKE '7E570000%'
                OR (ItemId = '{gs}' AND RolePropertyId = '{ps}');
             DELETE FROM Items WHERE CAST(ItemId AS nvarchar(36)) LIKE '7E570000%';
             DELETE FROM Users WHERE Name = N'{MARK}-other' AND Sid = N'{OTHER_SID}';",
            bs = security::BASE_SECURITY,
            gs = ids::GLOBAL_SETTINGS_ITEM,
            ps = security::PERMISSIONS_SETTINGS,
            roots = roots.join(","),
        ))
        .await
        .expect("städning");
}

async fn first_cell(check: &mut RocketSqlStore, sql: &str) -> Option<String> {
    check.query_strings(sql).await.unwrap().first().and_then(|r| r.split('|').next().map(str::to_string))
}

/// Bygger testets data med Rockets egna procedurer. Returnerar min rad i `Users`.
async fn setup(check: &mut RocketSqlStore, me: &CurrentUser) -> Uuid {
    // Min rad i Users (Rocket skapar den vid första inloggningen med `UserGetId`).
    let my_id = match first_cell(check, &format!("SELECT UserId FROM Users WHERE Sid = N'{}' AND Type = 0", me.sid)).await {
        Some(id) => id,
        None => first_cell(check, &format!("EXEC UserGetId N'{}', N'{}', 0, N'{}', N''", me.username, me.domain, me.sid)).await.unwrap(),
    };
    let my_id = Uuid::parse_str(&my_id).unwrap();
    let other_id = first_cell(check, &format!("EXEC UserGetId N'{MARK}-other', N'example.local', 0, N'{OTHER_SID}', N''")).await.unwrap();
    let (folder, conn, cred) = (NodeType::FolderConnections.guid(), NodeType::Connection.guid(), NodeType::Credential.guid());
    let (root, croot, bs) = (ids::ROOT_CONNECTIONS, ids::ROOT_CREDENTIALS, security::BASE_SECURITY);
    let item = |id: Uuid, parent: Uuid, text: &str, t: Uuid| format!("EXEC BaseItemSet '{id}', '{parent}', '{NIL}', N'{text}', '{t}', N'', NULL, NULL, 0;");
    let private = |id: Uuid, parent: Uuid, text: &str, t: Uuid, owner: &str| format!("EXEC BaseItemSet '{id}', '{parent}', '{owner}', N'{text}', '{t}', N'', NULL, NULL, 1;");
    let member = |g: Uuid, sid: &str| format!("EXEC SecurityGroupUsersAdd @Id OUTPUT, '{g}', N'{MARK}', N'TEST', N'{sid}', 0;");
    let grant = |i: Uuid, g: Uuid, idents: &[&str]| format!("EXEC SecurityIdentsOfGroupSet '{i}', '{g}', N'{},';", idents.join(","));
    let usage = |i: Uuid, user: Uuid, u: i32| format!("EXEC PropertiesUsageSet '{i}', '{user}', '{bs}', {u};");
    let group = |g: Uuid, name: &str| format!("EXEC SecurityGroupSet '{g}', N'{MARK}-{name}', N'', N'';");
    let sql = [
        // Träd (rötterna finns redan, skapade av Rockets Initialize).
        item(F1, root, "F1", folder),
        item(C11, F1, "C11", conn),
        item(F12, F1, "F12", folder),
        item(C121, F12, "C121", conn),
        item(F13, F1, "F13", folder),
        item(C131, F13, "C131", conn),
        item(C14, F1, "C14", conn),
        item(C15, F1, "C15", conn),
        private(P1, F13, "P1 min privata", conn, &my_id.to_string()),
        private(P2, F1, "P2 annans privata", conn, &other_id),
        private(P3, F13, "P3 privat utan ägare", conn, &NIL.to_string()),
        item(F2, root, "F2", folder),
        item(C21, F2, "C21", conn),
        item(F3, root, "F3", folder),
        item(C31, F3, "C31", conn),
        item(CR1, croot, "CR1", cred),
        private(CR2, croot, "CR2 min privata", cred, &my_id.to_string()),
        // Grupper och medlemmar.
        group(G_ME, "me"),
        group(G_USERS, "users"),
        group(G_OTHER, "other"),
        group(G_DENY, "deny"),
        group(G_LABEL, "label"),
        group(G_LOWER, "lower"),
        "DECLARE @Id uniqueidentifier;".into(),
        member(G_ME, &me.sid),
        member(G_USERS, "S-1-5-32-545"),
        member(G_OTHER, OTHER_SID),
        member(G_DENY, "S-1-5-32-544"),
        member(G_LABEL, "S-1-16-8192"),
        member(G_GHOST, &me.sid),
        member(G_LOWER, &me.sid.to_lowercase()),
        // Tilldelningar som Rocket-klienten sparar dem (SecurityIdentsOfGroupSet + användning 0).
        grant(root, G_ME, &[security::READ, security::CREATE_SUB_ITEMS]),
        usage(root, NIL, 0),
        grant(F1, G_ME, &[security::READ, security::EDIT, security::CREATE_SUB_ITEMS, "_Delete_:NoInherit", "Extended:Foo", "ConnectAs"]),
        grant(F1, G_USERS, &[security::EDIT_PERSONAL]),
        grant(F1, G_OTHER, &[security::DELETE, security::SET_USE_FOR_ALL]),
        grant(F1, G_DENY, &[security::PRIVATE]),
        grant(F1, G_LABEL, &[security::CHANGE_OF_ROLES]),
        grant(F1, G_GHOST, &[security::CONNECT_ALL]),
        grant(F1, G_LOWER, &[security::CHANGE_OF_CREDS]),
        usage(F1, NIL, 0),
        // F12 ärver (användning 1) trots egna rader; C121 har egna med fel skiftläge.
        grant(F12, G_ME, &[security::DELETE]),
        usage(F12, NIL, 1),
        grant(C121, G_ME, &["_read_", security::CHANGE_OF_DEFAULT_CREDS]),
        usage(C121, NIL, 0),
        // F13: egna behörigheter utan rader ⇒ inget.
        usage(F13, NIL, 0),
        // C14: bara en personlig rad (min) ⇒ egna; C15: gemensam rad (ärv) går före min personliga.
        grant(C14, G_ME, &[security::READ, security::DELETE]),
        usage(C14, my_id, 0),
        grant(C15, G_ME, &[security::DELETE]),
        usage(C15, NIL, 1),
        usage(C15, my_id, 0),
        // F2: bara NoInherit-behörigheter; spökgruppen ska inte räknas.
        grant(F2, G_ME, &["_Read_:NoInherit", "_Edit_:NoInherit"]),
        grant(F2, G_GHOST, &[security::DELETE]),
        usage(F2, NIL, 0),
        grant(F3, G_ME, &[security::READ, security::DELETE]),
        usage(F3, NIL, 0),
        grant(CR1, G_ME, &[security::READ, security::PRIVATE]),
        usage(CR1, NIL, 0),
        // Globala behörigheter (objekt-id Guid.Empty).
        grant(NIL, G_ME, &[security::QUICK_CONNECT, "MoveItems:NoInherit", "exportimport", "Extended:Bar"]),
        grant(NIL, G_USERS, &[security::RECORD_VIDEOS]),
        grant(NIL, G_OTHER, &[security::COPY_ITEMS]),
        grant(NIL, G_DENY, &[security::OFFLINE_MODE]),
        grant(NIL, G_GHOST, &[security::LOGBOOK_READ]),
        grant(NIL, G_LOWER, &[security::ERROR_LOG_READ]),
        usage(NIL, NIL, 0),
    ]
    .join("\n");
    check.execute_script(&sql).await.expect("testdata");
    my_id
}

async fn set_settings(check: &mut RocketSqlStore, activate: bool, show_root_items: bool, use_windows_identity: bool) {
    let block = rocket_blocks::encode_json(&serde_json::json!({
        "ActivatePermissions": activate,
        "ShowRootItems": show_root_items,
        "UseWindowsIdentity": use_windows_identity,
        "NestedGroups": true,
    }));
    check
        .execute_script(&format!("EXEC PropertiesSet '{}', '{NIL}', '{}', N'{block}'", ids::GLOBAL_SETTINGS_ITEM, security::PERMISSIONS_SETTINGS))
        .await
        .unwrap();
}

fn walk(nodes: &[remotish_core::TreeNode], out: &mut BTreeSet<Uuid>) {
    for n in nodes {
        out.insert(n.item.id);
        walk(&n.children, out);
    }
}

/// Jämför Rockets svar med Remotish för samma data och användare. Returnerar avvikelserna.
fn compare(label: &str, snap: &Snapshot, user: &CurrentUser, rocket: &RocketView, items: &[Uuid]) -> Vec<String> {
    let sec = &snap.security;
    let diffs = std::cell::RefCell::new(Vec::new());
    let check = |what: String, r: bool, m: bool| {
        if r != m {
            diffs.borrow_mut().push(format!("[{label}] {what}: Rocket {r}, Remotish {m}"));
        }
    };
    let name = |id: Uuid| snap.items.iter().find(|i| i.id == id).map(|i| i.text.clone()).unwrap_or_else(|| id.to_string());

    check("ActivatePermissions".into(), rocket.active, sec.settings.activate_permissions);
    let global = sec.global_rights(user);
    check("administratör".into(), rocket.admin, matches!(global, Rights::Admin | Rights::Unrestricted));
    if sec.settings.activate_permissions {
        let mine = sec.groups_of(user);
        if rocket.groups != mine {
            diffs.borrow_mut().push(format!("[{label}] grupper: Rocket {:?}, Remotish {mine:?}", rocket.groups));
        }
    }
    for (ident, r) in &rocket.global {
        check(format!("global {ident}"), *r, global.allows(ident));
    }
    for &id in items {
        let item = snap.items.iter().find(|i| i.id == id);
        let loaded = item.is_some_and(|i| security::loaded_for(i, user));
        check(format!("{} inläst", name(id)), !rocket.missing.contains(&id), loaded);
        if !loaded {
            continue;
        }
        let item = item.unwrap();
        // Rocket-klienten behåller bara objekten som `CheckAllBaseItemsForSecurity` släpper igenom; för
        // ett dolt objekt saknas tilldelningarna och alla frågor besvaras med nej.
        let visible = rocket.visible.contains(&id);
        check(format!("{} synlig", name(id)), visible, sec.is_visible(&snap.items, id, user));
        let rights = sec.effective(&snap.items, id, user);
        let mine = |ident: &str| visible && rights.allows(ident);
        let r = |ident: &str| rocket.rights.get(&(id, ident.to_string())).copied().unwrap_or_else(|| panic!("Rocket svarade inte för {id} {ident}"));
        for ident in ITEM_IDENTS {
            check(format!("{} {ident}", name(id)), r(ident), mine(ident));
        }
        if visible && sec.settings.activate_permissions && !matches!(rights, Rights::Admin) {
            let inherited = sec.assignment_source(&snap.items, id, user).map(|(_, i)| i).unwrap_or(false);
            check(format!("{} ärvda tilldelningar", name(id)), rocket.inherited[&id], inherited);
        }
        // `Get-RDBaseItem` kräver `_Read_` (även för privata objekt).
        check(format!("{} Get-RDBaseItem", name(id)), rocket.ps_read[&id], mine(security::READ));
        // Trädets åtgärder (regler ur `XtraTreeBase`/`CustomPropertiesDialog`, se analysen avsnitt 8)
        // tillämpade på Rockets egna svar, mot Remotish `item_permissions`.
        let p = sec.item_permissions(&snap.items, id, user);
        let root = item.parent_id.is_nil();
        let favorites = matches!(item.node_type, NodeType::FolderFavorites | NodeType::FavoritesLink);
        let private = item.private;
        let own = |b: bool| visible && (private || b);
        check(format!("{} läsa", name(id)), visible, p.read);
        check(format!("{} ändra", name(id)), own(r(security::EDIT)), p.edit);
        let delete = visible && !root && (favorites || if private { r(security::PRIVATE) } else { r(security::DELETE) });
        check(format!("{} ta bort", name(id)), delete, p.delete);
        check(format!("{} skapa", name(id)), own(r(security::CREATE_SUB_ITEMS)), p.create);
        check(format!("{} personliga värden", name(id)), own(r(security::EDIT_PERSONAL)), p.edit_personal);
        check(format!("{} använd för alla", name(id)), own(r(security::SET_USE_FOR_ALL)), p.set_use_for_all);
        let creds = own(r(security::EDIT) && r(security::CHANGE_OF_CREDS) && r(security::CHANGE_OF_DEFAULT_CREDS));
        check(format!("{} inloggningskoppling", name(id)), creds, p.credentials);
    }
    // Trädet: objekt Rocket visar och vars förfäder också syns (Remotish `tree_for`).
    let mut tree = BTreeSet::new();
    walk(&snap.tree_for(user).roots, &mut tree);
    for &id in items {
        let Some(item) = snap.items.iter().find(|i| i.id == id) else { continue };
        if !security::loaded_for(item, user) {
            continue;
        }
        let mut shown = rocket.visible.contains(&id);
        let mut p = item.parent_id;
        while shown && !p.is_nil() {
            shown = rocket.visible.contains(&p);
            p = snap.items.iter().find(|i| i.id == p).map(|i| i.parent_id).unwrap_or(NIL);
        }
        check(format!("{} i trädet", name(id)), shown, tree.contains(&id));
    }
    diffs.into_inner()
}

#[tokio::test]
async fn rocket_and_remotish_agree_on_permissions() {
    let (Ok(env_name), Ok(db)) = (std::env::var("REMOTISH_ROCKET_SQL_ENV"), std::env::var("REMOTISH_ROCKET_SQL_DB")) else {
        eprintln!("hoppar över: ingen Rocket-skapad databasmiljö angiven (REMOTISH_ROCKET_SQL_ENV)");
        return;
    };
    assert!(mssql().is_some() && verifier().is_some(), "REMOTISH_TEST_MSSQL och rocket-verify.exe krävs");
    let dir = std::env::temp_dir().join(format!("remotish-rocketperm-{}", Uuid::new_v4().simple()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut check = RocketSqlStore::connect(&target(&db)).await.unwrap();
    purge(&mut check).await;

    let outcome = async {
        let windows = CurrentUser::windows();
        assert!(!windows.sid.is_empty(), "kunde inte läsa användarens SID");
        let my_id = setup(&mut check, &windows).await;
        let mut store = RocketSqlStore::connect(&target(&db)).await.unwrap();
        let items = all_items();
        let mut diffs = Vec::new();
        let mut report = Vec::new();

        // (namn, aktiverat, ShowRootItems, UseWindowsIdentity, administratör, ta bort via Rocket)
        let scenarios = [
            ("avstängt", false, true, true, false, false),
            ("UseWindowsIdentity, dolda rötter", true, false, true, false, true),
            ("utan UseWindowsIdentity, synliga rötter", true, true, false, false, false),
            ("administratör via Everyone", true, false, true, true, false),
        ];
        for (label, activate, show_root, uwi, admin, remove) in scenarios {
            if activate {
                set_settings(&mut check, activate, show_root, uwi).await;
            }
            if admin {
                check
                    .execute_script(&format!("DECLARE @Id uniqueidentifier; EXEC SecurityGroupUsersAdd @Id OUTPUT, '{}', N'{MARK}', N'', N'S-1-1-0', 0;", ids::ADMINISTRATORS_GROUP))
                    .await
                    .unwrap();
            }
            let snap = store.load().await.unwrap();
            let mut user = windows.clone().with_rocket_sid_source(snap.security.settings.use_windows_identity, windows.is_local_windows_account());
            user.user_id = snap.security.user_id_for(&user).unwrap_or_default();
            assert_eq!(user.user_id, my_id, "Remotish hittar min rad i Users");
            // Rocket tar bort C31 (Remotish: får tas bort) och C11 (får inte); utfallet kontrolleras nedan.
            let remove_ids: Vec<Uuid> = if remove { vec![C31, C11] } else { Vec::new() };
            let expected_removed: Vec<(Uuid, bool)> = remove_ids.iter().map(|&id| (id, snap.security.item_permissions(&snap.items, id, &user).delete)).collect();
            let rocket = parse(&run_rocket(&dir, &env_name, &oracle_script(&items, &remove_ids)));
            let d = compare(label, &snap, &user, &rocket, &items);
            report.push(format!(
                "{label}: {} objekt inlästa, {} synliga, grupper {}, admin {}, {} avvikelser",
                items.len() - rocket.missing.len(),
                rocket.visible.len(),
                rocket.groups.len(),
                rocket.admin,
                d.len()
            ));
            diffs.extend(d);
            if remove {
                let after = store.load().await.unwrap();
                for (id, allowed) in expected_removed {
                    let gone = after.item(id).is_none();
                    if gone != allowed {
                        diffs.push(format!("[{label}] Remove-RDBaseItem {id}: Rocket tog bort {gone}, Remotish tillåter {allowed}"));
                    }
                }
            }
        }
        for line in &report {
            eprintln!("{line}");
        }
        diffs
    }
    .await;

    purge(&mut check).await;
    let _ = std::fs::remove_dir_all(dir);
    assert!(outcome.is_empty(), "Rocket och Remotish skiljer sig:\n{}", outcome.join("\n"));
}
