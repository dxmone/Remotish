//! Rockets AD-synk jämförd med **Rockets egen synk** (`PlugInSync.SyncSilent("AD")` i Rocket-klienten via
//! `tools/rocket-verify`) mot en Samba-domänkontrollant, i den Rocket-skapade databasmiljön
//! (`REMOTISH_ROCKET_SQL_ENV`/`_DB`).
//!
//! Rocket ansluter till domänen ur OU:ns `DC=`-delar på port 389 (`LdapConnection("<domän>")`). Därför
//! körs en egen domänkontrollant med en domän under `.localhost`, som Windows löser upp till loopback utan
//! hosts-fil, med LDAP publicerat på 127.0.0.1:389. Domänens SID väljs så att byten är giltig UTF-8
//! (`ä`, `ö`, `€`), vilket visar hur .NET och Rocket gör `ExternalId` av `objectSid`:
//!
//! ```text
//! docker build -t remotish-samba-ad crates/remotish-sync/tests/docker
//! docker run -d --name remotish-ad-rocket --hostname dc1 --privileged -e REALM=ROCKETAD.LOCALHOST \
//!   -e DOMAIN=ROCKETAD -e DOMAIN_SID=S-1-5-21-3066275011-1387037410-1953066341 \
//!   -p 127.0.0.1:389:389 -p 127.0.0.1:636:636 remotish-samba-ad
//! REMOTISH_TEST_ROCKET_AD='remotish-ad-rocket,Administrator,Remotish!Test2026,DC=rocketad,DC=localhost'
//! ```
//!
//! Testet:
//! 1. skapar `OU=RemotishRocketAd` med under-OU:er, datorer och två grupper (en dator i båda, och en
//!    inbäddad grupp, "Domain Admins", vars SID med RID 512 alltid är giltig UTF-8);
//! 2. skapar en inloggningsuppgift (lösenordet sätts med Rockets `Set-RDPropertiesCredential`) och
//!    synkmappar med Remotish AD-block: en OU-synk (`IgnoreDestination`, `Delete`, `NameFQDN`, Custom1)
//!    och en gruppsynk (`ShowIcon`, `NameDescName`), var och en två gånger – Rocket synkar den ena,
//!    Remotish (`rocket_ad`) den andra – plus en OU som saknas;
//! 3. jämför mapparna: struktur, namn, `ExternalId`, beskrivning, mål, protokoll, Custom1–3 och
//!    bildens id (nya, "borttagna" och återställda);
//! 4. ändrar katalogen (omdöpt, borttagen, flyttad dator, ny beskrivning) och båda trädens objekt (flyttad
//!    anslutning, eget Custom2) och synkar och jämför igen.
//!
//! Testets objekt (prefix 7E5711AD) och OU:n tas bort efteråt.

use remotish_core::rocket_sync::{self, AdSyncSettings, DeleteOption, RocketSync};
use remotish_core::{ConnectionSettings, NodeType, Protocol, Snapshot, ids};
use remotish_store_rocket_sql::{RocketSqlStore, SqlCredentials, SqlTarget};
use remotish_sync::rocket_ad::{self, Credential, Scope};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use uuid::{Uuid, uuid};

const NIL: Uuid = Uuid::nil();
const CRED: Uuid = uuid!("7E5711AD-0000-0000-0000-0000000000C1");
const R_OU: Uuid = uuid!("7E5711AD-0000-0000-0000-0000000000F1");
const M_OU: Uuid = uuid!("7E5711AD-0000-0000-0000-0000000000F2");
const R_GRP: Uuid = uuid!("7E5711AD-0000-0000-0000-0000000000F3");
const M_GRP: Uuid = uuid!("7E5711AD-0000-0000-0000-0000000000F4");
const R_BAD: Uuid = uuid!("7E5711AD-0000-0000-0000-0000000000F5");
const OU_NAME: &str = "RemotishRocketAd";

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
    let script = dir.join("adsync.ps1");
    std::fs::write(&script, ps).unwrap();
    let mut cmd = Command::new(verifier().unwrap());
    cmd.arg(&env).arg(env_name).arg("-").arg(&script).stdin(Stdio::null());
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

/// Samba-domänkontrollanten (`REMOTISH_TEST_ROCKET_AD` = `container,användare,lösenord,bas-DN`).
struct Ad {
    container: String,
    user: String,
    password: String,
    base: String,
}

impl Ad {
    fn from_env() -> Option<Ad> {
        let raw = std::env::var("REMOTISH_TEST_ROCKET_AD").ok()?;
        let p: Vec<&str> = raw.splitn(4, ',').collect();
        Some(Ad { container: p[0].into(), user: p[1].into(), password: p[2].into(), base: p[3].trim().into() })
    }

    fn run(&self, args: &[&str]) -> (bool, String) {
        let mut cmd = Command::new("docker");
        cmd.arg("exec").arg(&self.container).args(args).stdin(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000);
        }
        let out = cmd.output().expect("docker exec");
        (out.status.success(), format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr)))
    }

    fn must(&self, args: &[&str]) {
        let (ok, text) = self.run(args);
        assert!(ok, "{args:?}: {text}");
    }

    /// `ldbmodify`/`ldbrename` direkt i katalogen.
    fn ldif(&self, ldif: &str) {
        let mut cmd = Command::new("docker");
        cmd.args(["exec", "-i", &self.container, "ldbmodify", "-H", "/var/lib/samba/private/sam.ldb"]).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000);
        }
        let mut child = cmd.spawn().unwrap();
        use std::io::Write;
        child.stdin.take().unwrap().write_all(ldif.as_bytes()).unwrap();
        let out = child.wait_with_output().unwrap();
        assert!(out.status.success(), "ldbmodify: {}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    }

    fn rename(&self, from: &str, to: &str) {
        self.must(&["ldbrename", "-H", "/var/lib/samba/private/sam.ldb", from, to]);
    }

    fn ou(&self) -> String {
        format!("OU={OU_NAME},{}", self.base)
    }

    fn domain(&self) -> String {
        rocket_sync::ad_domain(&self.base, false)
    }

    fn cred(&self) -> Credential {
        // Som Rockets uppgift: bara namnet; domänen blir servern (Rockets DirProvider).
        Credential { user: self.user.clone(), domain: String::new(), password: self.password.clone() }
    }

    fn cleanup(&self) {
        let _ = self.run(&["samba-tool", "ou", "delete", &format!("OU={OU_NAME}"), "--force-subtree-delete"]);
    }

    /// Dator med beskrivning, påslagen med `dNSHostName` (och `location`) om `dns` anges.
    fn computer(&self, name: &str, ou: &str, description: Option<&str>, dns: Option<&str>, location: Option<&str>) {
        let mut args = vec!["samba-tool".to_string(), "computer".into(), "create".into(), name.into(), format!("--computerou={ou}")];
        if let Some(d) = description {
            args.push(format!("--description={d}"));
        }
        self.must(&args.iter().map(String::as_str).collect::<Vec<_>>());
        if let Some(dns) = dns {
            let dn = format!("CN={name},{ou},{}", self.base);
            let mut ldif = format!("dn: {dn}\nchangetype: modify\nreplace: userAccountControl\nuserAccountControl: 4096\n-\nreplace: dNSHostName\ndNSHostName: {dns}\n");
            if let Some(l) = location {
                ldif.push_str(&format!("-\nreplace: location\nlocation: {l}\n"));
            }
            self.ldif(&ldif);
        }
    }
}

/// En rad i jämförelsen: sökväg under synkmappen, typ, namn, `ExternalId`, beskrivning, mål, protokoll,
/// Custom1–3 och bilden (`ImageId`, exakt).
type Row = (String, bool, String, String, String, String, String, [String; 3], Option<Uuid>);

fn tree(s: &Snapshot, root: Uuid) -> Vec<Row> {
    let mut out = Vec::new();
    let mut stack = vec![(root, String::new())];
    while let Some((parent, path)) = stack.pop() {
        for i in s.items.iter().filter(|i| i.parent_id == parent && i.user_id.is_nil()) {
            let image = i.image_id;
            let ext = i.external_id.clone().unwrap_or_default();
            let desc = i.description.clone().unwrap_or_default();
            if i.node_type.is_folder() {
                stack.push((i.id, format!("{path}\\{}", i.text)));
                out.push((path.clone(), true, i.text.clone(), ext, desc, String::new(), String::new(), Default::default(), image));
            } else {
                let c = s.connection_settings(i.id).unwrap_or_default();
                let custom = [c.custom1.unwrap_or_default(), c.custom2.unwrap_or_default(), c.custom3.unwrap_or_default()];
                out.push((path.clone(), false, i.text.clone(), ext, desc, c.host, format!("{:?}", c.protocol), custom, image));
            }
        }
    }
    out.sort();
    out
}

fn find<'a>(rows: &'a [Row], name: &str) -> &'a Row {
    rows.iter().find(|r| r.2 == name).unwrap_or_else(|| panic!("{name} saknas: {rows:#?}"))
}

fn decimal(b: &[u8]) -> String {
    b.iter().map(|x| x.to_string()).collect()
}

/// Rocket: (första gången) lösenordet till uppgiften med Rockets API, och synken på mapparna.
fn rocket_script(ad: &Ad, set_password: bool, folders: &[Uuid]) -> String {
    let mut s = String::from("$dir = 'C:\\Program Files\\Rocket Remote Desktop 2027'\n$null = [Reflection.Assembly]::LoadFrom(\"$dir\\PlugInSync.dll\")\n");
    if set_password {
        s.push_str(&format!("Set-RDPropertiesCredential -ItemId ([guid]'{CRED}') -Username '{}' -Password '{}'\n", ad.user, ad.password.replace('\'', "''")));
    }
    s.push_str("$plugin = [PlugInSync.PlugInSync]::new()\n");
    for f in folders {
        s.push_str(&format!("\"SYNC|{f}|\" + $plugin.SyncSilent(\"AD\", [guid]'{f}', $null, $null)\n"));
    }
    s.push_str("\"END\"\n");
    s
}

fn sync_codes(lines: &[String]) -> Vec<(Uuid, String)> {
    lines.iter().filter_map(|l| l.strip_prefix("SYNC|")).map(|l| l.split_once('|').map(|(id, code)| (id.parse().unwrap(), code.to_string())).unwrap()).collect()
}

/// Remotish AD-synk på mappen med blocket som det ligger i databasen.
fn remotish_sync(snap: &mut Snapshot, folder: Uuid, cred: &Credential) -> remotish_sync::Result<remotish_sync::SyncReport> {
    let Some(RocketSync::Ad(settings)) = rocket_sync::folder_sync(snap, folder) else { panic!("mappen {folder} har ingen AD-synk") };
    assert_eq!(settings.credentials_id, Some(CRED));
    let mut open = |domain: &str| rocket_ad::connect(domain, settings.use_ssl, Some(cred));
    let source = rocket_ad::build_source(&mut open, &settings)?;
    rocket_ad::apply(snap, folder, &settings, &source)
}

#[tokio::test]
async fn rocket_ad_sync_like_remotish_against_samba() {
    let (Ok(env_name), Ok(db)) = (std::env::var("REMOTISH_ROCKET_SQL_ENV"), std::env::var("REMOTISH_ROCKET_SQL_DB")) else {
        eprintln!("hoppar över: ingen Rocket-skapad databasmiljö angiven (REMOTISH_ROCKET_SQL_ENV)");
        return;
    };
    let Some(ad) = Ad::from_env() else {
        assert!(std::env::var_os("REMOTISH_REQUIRE_INTEGRATION").is_none(), "REMOTISH_TEST_ROCKET_AD saknas men REMOTISH_REQUIRE_INTEGRATION är satt");
        eprintln!("hoppar över: ingen Samba-domän för Rocket angiven (REMOTISH_TEST_ROCKET_AD)");
        return;
    };
    assert!(mssql().is_some() && verifier().is_some(), "REMOTISH_TEST_MSSQL och rocket-verify.exe krävs");
    let dir = std::env::temp_dir().join(format!("remotish-rocket-ad-{}", Uuid::new_v4().simple()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut store = RocketSqlStore::connect(&target(&db)).await.unwrap();
    let folders = [R_OU, M_OU, R_GRP, M_GRP, R_BAD];
    let list = folders.iter().chain([&CRED]).map(|f| format!("'{f}'")).collect::<Vec<_>>().join(", ");
    let purge = format!(
        "WITH t AS (SELECT ItemId FROM Items WHERE ItemId IN ({list}) UNION ALL SELECT i.ItemId FROM Items i JOIN t ON i.ParentItemId = t.ItemId)
         SELECT ItemId INTO #doomed FROM t;
         DELETE FROM ItemProperties WHERE ItemId IN (SELECT ItemId FROM #doomed);
         DELETE FROM ItemPropertiesUsage WHERE ItemId IN (SELECT ItemId FROM #doomed);
         DELETE FROM ItemRoles WHERE ItemId IN (SELECT ItemId FROM #doomed) OR ItemId IN ({list});
         DELETE FROM Logs WHERE ItemId IN (SELECT ItemId FROM #doomed);
         DELETE FROM ItemOrder WHERE ItemId IN (SELECT ItemId FROM #doomed);
         DELETE FROM ItemSort WHERE ItemId IN (SELECT ItemId FROM #doomed);
         DELETE FROM Items WHERE ItemId IN (SELECT ItemId FROM #doomed);
         DROP TABLE #doomed;"
    );
    store.execute_script(&purge).await.unwrap();
    ad.cleanup();

    // Testet körs i en egen uppgift så att städningen nedan sker även när en kontroll fallerar.
    let (task_dir, task_env) = (dir.clone(), env_name.clone());
    let outcome = tokio::spawn(async move {
        let (dir, env_name, ad) = (task_dir, task_env, Ad::from_env().unwrap());
        // 1. Katalogen.
        ad.must(&["samba-tool", "ou", "create", &format!("OU={OU_NAME}"), "--description=Rocket AD-test"]);
        ad.must(&["samba-tool", "ou", "create", &format!("OU=Servers,OU={OU_NAME}"), "--description=Servrar"]);
        ad.must(&["samba-tool", "ou", "create", &format!("OU=Test,OU={OU_NAME}")]);
        let top = format!("OU={OU_NAME}");
        ad.computer("RAW01", &top, Some("Arbetsstation åäö"), Some("raw01.rocketad.localhost"), Some("Rum 1"));
        ad.computer("RAW02", &top, None, None, None); // inaktiverad, utan dNSHostName
        ad.computer("RAW03", &top, None, Some("raw03.rocketad.localhost"), None);
        ad.computer("RASRV01", &format!("OU=Servers,{top}"), Some("Webbserver"), Some("rasrv01.rocketad.localhost"), None);
        ad.computer("RATST01", &format!("OU=Test,{top}"), None, Some("ratst01.rocketad.localhost"), None);
        ad.must(&["samba-tool", "group", "add", "RocketAdGrp1", &format!("--groupou={top}")]);
        ad.must(&["samba-tool", "group", "add", "RocketAdGrp2", &format!("--groupou={top}")]);
        ad.must(&["samba-tool", "group", "addmembers", "RocketAdGrp1", "RAW01$,RASRV01$,Domain Admins"]);
        ad.must(&["samba-tool", "group", "addmembers", "RocketAdGrp2", "RASRV01$,RATST01$,RAW02$"]);

        // 2. Uppgiften (Rocket sätter lösenordet), synkmapparna med Remotish block och egna objekt.
        let ou_settings = AdSyncSettings {
            ou: ad.ou(),
            credentials_id: Some(CRED),
            delete_option: DeleteOption::Delete,
            ignore_destination: true,
            name_mapping: 1,
            protocol: Protocol::Ssh,
            custom: ["location".into(), String::new(), String::new()],
            ..Default::default()
        };
        let grp_settings = AdSyncSettings {
            sync_type: 1,
            ou: format!("CN=RocketAdGrp1,{0}\r\nCN=RocketAdGrp2,{0}", ad.ou()),
            credentials_id: Some(CRED),
            delete_option: DeleteOption::ShowIcon,
            name_mapping: 3,
            ..Default::default()
        };
        let bad_settings = AdSyncSettings { ou: format!("OU=Saknas,{}", ad.ou()), credentials_id: Some(CRED), ..Default::default() };
        let fc = NodeType::FolderConnections.guid();
        let mut sql = format!("EXEC BaseItemSet '{CRED}', '{}', '{NIL}', N'Rocket AD-test', '{}', N'', NULL, NULL, 0;\n", ids::ROOT_CREDENTIALS, NodeType::Credential.guid());
        for (id, name, s) in [(R_OU, "AD OU Rocket", &ou_settings), (M_OU, "AD OU Remotish", &ou_settings), (R_GRP, "AD grupp Rocket", &grp_settings), (M_GRP, "AD grupp Remotish", &grp_settings), (R_BAD, "AD saknas Rocket", &bad_settings)] {
            let block = rocket_sync::encode_ad(None, s).replace('\'', "''");
            sql.push_str(&format!(
                "EXEC BaseItemSet '{id}', '{root}', '{NIL}', N'{name}', '{fc}', N'', NULL, NULL, 0;
                 EXEC BaseItemRolesAdd '{id}', '{role}';
                 EXEC PropertiesSet '{id}', '{NIL}', '{blk}', N'{block}';\n",
                root = ids::ROOT_CONNECTIONS,
                role = rocket_sync::roles::SYNC_ACTIVE_DIRECTORY,
                blk = rocket_sync::blocks::SYNC_FOLDER_ACTIVE_DIRECTORY,
            ));
        }
        store.execute_script(&sql).await.unwrap();
        let mut snap = store.load().await.unwrap();
        for f in [R_OU, M_OU, R_GRP, M_GRP] {
            snap.add_connection(f, "Manuell", &ConnectionSettings { host: "manuell.x".into(), ..Default::default() }).unwrap();
        }
        let changes = std::mem::take(&mut snap.changes);
        store.apply(&changes).await.unwrap();

        // 3. Första synken: Rocket och Remotish.
        let lines = run_rocket(&dir, &env_name, &rocket_script(&ad, true, &[R_OU, R_GRP, R_BAD]));
        assert!(lines.iter().any(|l| l == "END"), "{lines:?}");
        let codes = sync_codes(&lines);
        assert_eq!(codes, vec![(R_OU, "1".into()), (R_GRP, "1".into()), (R_BAD, "-100".into())], "Rockets SyncSilent: {lines:?}");
        let mut snap = store.load().await.unwrap();
        let cred = ad.cred();
        let r = remotish_sync(&mut snap, M_OU, &cred).unwrap();
        assert_eq!(r.added, 5, "{r:?}");
        remotish_sync(&mut snap, M_GRP, &cred).unwrap();
        // En OU som inte finns avbryter synken i båda (Rocket: -100).
        let mut bad = snap.clone();
        assert!(remotish_sync(&mut bad, R_BAD, &cred).is_err(), "OU som saknas");
        let changes = std::mem::take(&mut snap.changes);
        store.apply(&changes).await.unwrap();
        let snap = store.load().await.unwrap();

        let (r_ou, m_ou, r_grp, m_grp) = (tree(&snap, R_OU), tree(&snap, M_OU), tree(&snap, R_GRP), tree(&snap, M_GRP));
        assert_eq!(m_ou, r_ou, "OU-synken: samma resultat som Rockets");
        assert_eq!(m_grp, r_grp, "gruppsynken: samma resultat som Rockets");
        let names = |rows: &[Row]| rows.iter().map(|r| format!("{}\\{}", r.0, r.2)).collect::<Vec<_>>();
        assert_eq!(names(&r_ou), vec!["\\Manuell", "\\RAW01", "\\RAW02", "\\RAW03", "\\Servers", "\\Test", "\\Servers\\RASRV01", "\\Test\\RATST01"]);
        let raw01 = find(&r_ou, "RAW01");
        assert_eq!((raw01.4.as_str(), raw01.5.as_str(), raw01.6.as_str(), raw01.7[0].as_str()), ("Arbetsstation åäö", "raw01.rocketad.localhost", "Ssh", "Rum 1"));
        // Bilderna som Rocket skriver: nya anslutningar standardanslutningens (ImageIds.Connection), mappar Folder.
        assert_eq!((raw01.8, find(&r_ou, "Servers").8), (Some(rocket_sync::images::CONNECTION), Some(rocket_sync::images::FOLDER)));
        assert!(find(&r_ou, "Servers").3.chars().all(|c| c.is_ascii_digit()) && find(&r_ou, "Servers").4.is_empty(), "mappar: objectGuid, ingen beskrivning");
        // Gruppsynken: varje medlem en gång (RASRV01 i båda grupperna), även en inbäddad grupp, utan mappar.
        let da = "Domain Admins (Designated administrators of the domain)";
        let mut g = names(&r_grp);
        g.sort();
        let mut want = vec!["\\Manuell".to_string(), format!("\\{da}"), "\\RASRV01 (Webbserver)".into(), "\\RATST01".into(), "\\RAW01 (Arbetsstation åäö)".into(), "\\RAW02".into()];
        want.sort();
        assert_eq!(g, want);
        assert!(rocket_sync::is_deleted_image(find(&r_grp, "Manuell").8), "utan ExternalId: inte i källan (ShowIcon)");
        assert!(!rocket_sync::is_deleted_image(find(&r_ou, "Manuell").8), "IgnoreDestination: objekt utan ExternalId rörs inte");
        // Gruppmedlemmarnas ExternalId: samma decimala bytesträng som OU-synkens (RAW01 i båda).
        assert_eq!(find(&r_grp, "RAW01 (Arbetsstation åäö)").3, raw01.3);

        // ExternalId: objectSid som .NET lämnar det. Domain Admins SID (RID 512) är giltig UTF-8 med
        // flerbytetecken: Rocket tar tecknens låga byte, inte de råa byten.
        {
            let mut dir_ = rocket_ad::connect(&ad.domain(), false, Some(&cred)).unwrap();
            let e = dir_.search(&format!("CN=Domain Admins,CN=Users,{}", ad.base), Scope::Base, "(objectClass=*)", &["objectSid"]).unwrap();
            let sid = e[0].attrs.iter().find(|(k, _)| k.eq_ignore_ascii_case("objectSid")).unwrap().1[0].clone();
            assert!(std::str::from_utf8(&sid).is_ok_and(|s| s.chars().any(|c| c.len_utf8() > 1)), "domänens SID ska vara UTF-8 med flerbytetecken (DOMAIN_SID, se testets huvud)");
            let rocket_da = &find(&r_grp, da).3;
            assert_eq!(rocket_da, &decimal(&rocket_ad::dotnet_bytes(&sid)), "Rockets ExternalId");
            assert_ne!(rocket_da, &decimal(&sid), "inte de råa byten");
            for name in ["RAW01", "RAW02", "RAW03"] {
                let e = dir_.search(&format!("CN={name},{}", ad.ou()), Scope::Base, "(objectClass=*)", &["objectSid"]).unwrap();
                let sid = e[0].attrs[0].1[0].clone();
                assert_eq!(find(&r_ou, name).3, decimal(&rocket_ad::dotnet_bytes(&sid)), "{name}");
            }
        }

        // 4. Ändringar i båda träden: RATST01 flyttas till synkmappens rot (IgnoreDestination behåller
        //    platsen) och RAW01 får ett eget Custom2 (AD-synken tömmer Custom1–3 som inte är attribut).
        let mut snap = snap;
        for (root, raw01_name) in [(R_OU, "RAW01"), (M_OU, "RAW01"), (R_GRP, "RAW01 (Arbetsstation åäö)"), (M_GRP, "RAW01 (Arbetsstation åäö)")] {
            let under: Vec<Uuid> = {
                let mut v = vec![root];
                let mut i = 0;
                while i < v.len() {
                    let p = v[i];
                    v.extend(snap.items.iter().filter(|x| x.parent_id == p && x.user_id.is_nil()).map(|x| x.id));
                    i += 1;
                }
                v
            };
            let id = |snap: &Snapshot, n: &str| snap.items.iter().find(|x| x.text == n && under.contains(&x.id)).map(|x| x.id);
            if root == R_OU || root == M_OU {
                let t = id(&snap, "RATST01").unwrap();
                snap.move_item(t, root).unwrap();
            }
            let w = id(&snap, raw01_name).unwrap();
            let mut c = snap.connection_settings(w).unwrap();
            c.custom2 = Some("manuell".into());
            snap.set_connection_settings(w, &c).unwrap();
            if root == R_GRP || root == M_GRP {
                // RAW01 märkt som borttagen: synken återställer standardanslutningens bild.
                let it = snap.items.iter_mut().find(|x| x.id == w).unwrap();
                it.image_id = Some(rocket_sync::images::DELETED_SERVER);
                let copy = it.clone();
                snap.changes.push(remotish_core::Change::UpsertItem(copy));
            }
        }
        let changes = std::mem::take(&mut snap.changes);
        store.apply(&changes).await.unwrap();
        // ... och i katalogen: RAW03 döps om, RAW02 tas bort, RATST01 flyttas, RASRV01 får ny beskrivning.
        ad.rename(&format!("CN=RAW03,{}", ad.ou()), &format!("CN=RAW03N,{}", ad.ou()));
        ad.must(&["samba-tool", "computer", "delete", "RAW02"]);
        ad.rename(&format!("CN=RATST01,OU=Test,{}", ad.ou()), &format!("CN=RATST01,OU=Servers,{}", ad.ou()));
        ad.ldif(&format!("dn: CN=RASRV01,OU=Servers,{}\nchangetype: modify\nreplace: description\ndescription: Ny beskrivning\n", ad.ou()));

        let lines = run_rocket(&dir, &env_name, &rocket_script(&ad, false, &[R_OU, R_GRP]));
        assert_eq!(sync_codes(&lines), vec![(R_OU, "1".into()), (R_GRP, "1".into())], "{lines:?}");
        let mut snap = store.load().await.unwrap();
        let r = remotish_sync(&mut snap, M_OU, &cred).unwrap();
        assert_eq!((r.added, r.removed), (0, 1), "{r:?}");
        remotish_sync(&mut snap, M_GRP, &cred).unwrap();
        let changes = std::mem::take(&mut snap.changes);
        store.apply(&changes).await.unwrap();
        let snap = store.load().await.unwrap();
        let (r_ou2, m_ou2, r_grp2, m_grp2) = (tree(&snap, R_OU), tree(&snap, M_OU), tree(&snap, R_GRP), tree(&snap, M_GRP));
        assert_eq!(m_ou2, r_ou2, "OU-synken efter ändringarna: samma som Rockets");
        assert_eq!(m_grp2, r_grp2, "gruppsynken efter ändringarna: samma som Rockets");
        assert_eq!(names(&r_ou2), vec!["\\Manuell", "\\RATST01", "\\RAW01", "\\RAW03N", "\\Servers", "\\Test", "\\Servers\\RASRV01"]);
        assert_eq!(find(&r_ou2, "RAW03N").3, find(&r_ou, "RAW03").3, "omdöpt på plats (samma ExternalId)");
        assert_eq!(find(&r_ou2, "RAW01").7, ["Rum 1".to_string(), String::new(), String::new()], "Custom2 tömt av synken");
        assert_eq!(find(&r_grp2, "RAW02").8, Some(rocket_sync::images::DELETED_SERVER), "borttagen ur AD: bilden \"borttagen\" (ShowIcon)");
        assert_eq!(find(&r_grp2, "RAW01 (Arbetsstation åäö)").8, Some(rocket_sync::images::CONNECTION), "bilden återställd");
        let srv = find(&r_grp2, "RASRV01 (Ny beskrivning)");
        assert_eq!((srv.4.as_str(), srv.3.as_str()), ("Ny beskrivning", find(&r_grp, "RASRV01 (Webbserver)").3.as_str()));
    })
    .await;

    let mut store = RocketSqlStore::connect(&target(&db)).await.unwrap();
    store.execute_script(&purge).await.unwrap();
    ad.cleanup();
    let _ = std::fs::remove_dir_all(dir);
    if let Err(e) = outcome {
        std::panic::resume_unwind(e.into_panic());
    }
}
