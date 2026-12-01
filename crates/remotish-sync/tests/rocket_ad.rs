//! Rockets AD-synk (`remotish_sync::rocket_ad`) mot Samba-domänkontrollanten i Docker (se `tests/ad.rs`
//! för hur den startas). Kör Windows LDAP-klienten (`wldap32`, Negotiate) som Rockets `LdapConnection`:
//! OU med struktur, utan struktur, flera OU:er med `CreateRootNode`, grupper, `NameMapping`, undantagna
//! OU:er, inaktiverade datorer och den inloggades Windows-identitet (som domänkontrollanten inte känner).
//!
//! Testet skapar och river `OU=RemotishAdSync` under bas-DN.

#![cfg(windows)]

use remotish_core::ids::ROOT_CONNECTIONS;
use remotish_core::rocket_sync::{AdSyncSettings, DeleteOption};
use remotish_core::{NodeType, Protocol, Snapshot};
use remotish_sync::rocket_ad::{self, Credential, Directory};
use std::process::{Command, Stdio};

struct Env {
    server: String,
    cred: Credential,
    base: String,
    container: String,
}

fn env() -> Option<Env> {
    let Ok(raw) = std::env::var("REMOTISH_TEST_AD") else {
        assert!(std::env::var_os("REMOTISH_REQUIRE_INTEGRATION").is_none(), "REMOTISH_TEST_AD saknas men REMOTISH_REQUIRE_INTEGRATION är satt");
        eprintln!("REMOTISH_TEST_AD saknas – hoppar över");
        return None;
    };
    let p: Vec<&str> = raw.splitn(4, ',').collect();
    let server = p[0].trim_start_matches("ldap://").trim_end_matches('/').to_string();
    Some(Env {
        server,
        cred: Credential { user: p[1].into(), domain: String::new(), password: p[2].into() },
        base: p[3].trim().into(),
        container: std::env::var("REMOTISH_TEST_AD_CONTAINER").unwrap_or_else(|_| "remotish-ad".into()),
    })
}

impl Env {
    fn run(&self, args: &[&str]) -> (bool, String) {
        let out = Command::new("docker").arg("exec").arg(&self.container).args(args).stdin(Stdio::null()).output().expect("docker exec");
        (out.status.success(), format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr)))
    }

    fn must(&self, args: &[&str]) {
        let (ok, text) = self.run(args);
        assert!(ok, "{args:?}: {text}");
    }

    fn enable(&self, dn: &str, dns: &str) {
        let ldif = format!("dn: {dn}\nchangetype: modify\nreplace: userAccountControl\nuserAccountControl: 4096\n-\nreplace: dNSHostName\ndNSHostName: {dns}\n");
        let mut child = Command::new("docker")
            .args(["exec", "-i", &self.container, "ldbmodify", "-H", "/var/lib/samba/private/sam.ldb"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        use std::io::Write;
        child.stdin.take().unwrap().write_all(ldif.as_bytes()).unwrap();
        assert!(child.wait_with_output().unwrap().status.success());
    }

    fn ou(&self) -> String {
        format!("OU=RemotishAdSync,{}", self.base)
    }

    fn open(&self) -> impl FnMut(&str) -> remotish_sync::Result<Box<dyn Directory>> + '_ {
        // Domänen ur DN:et (remotish.test) löses inte upp här: samma server för alla.
        move |domain: &str| {
            assert!(domain.starts_with("remotish.test"), "{domain}");
            rocket_ad::connect(&self.server, false, Some(&self.cred))
        }
    }
}

fn names(src: &[remotish_sync::rocket::SyncParam]) -> Vec<String> {
    let mut v: Vec<String> = src.iter().flat_map(|p| if p.folder { names(&p.children).into_iter().map(|c| format!("{}/{c}", p.name)).collect() } else { vec![p.name.clone()] }).collect();
    v.sort();
    v
}

#[test]
fn rocket_ad_sync_against_samba_dc() {
    let Some(env) = env() else { return };
    let _ = env.run(&["samba-tool", "ou", "delete", "OU=RemotishAdSync", "--force-subtree-delete"]);
    env.must(&["samba-tool", "ou", "create", "OU=RemotishAdSync"]);
    env.must(&["samba-tool", "ou", "create", "OU=Servers,OU=RemotishAdSync"]);
    env.must(&["samba-tool", "ou", "create", "OU=Test,OU=RemotishAdSync"]);
    env.must(&["samba-tool", "computer", "create", "RWS01", "--computerou=OU=RemotishAdSync", "--description=Arbetsstation"]);
    env.must(&["samba-tool", "computer", "create", "RWS03", "--computerou=OU=RemotishAdSync"]);
    env.must(&["samba-tool", "computer", "create", "RSRV01", "--computerou=OU=Servers,OU=RemotishAdSync"]);
    env.must(&["samba-tool", "computer", "create", "RTST01", "--computerou=OU=Test,OU=RemotishAdSync"]);
    env.enable(&format!("CN=RWS01,{}", env.ou()), "rws01.remotish.test");
    env.enable(&format!("CN=RSRV01,OU=Servers,{}", env.ou()), "rsrv01.remotish.test");
    env.enable(&format!("CN=RTST01,OU=Test,{}", env.ou()), "rtst01.remotish.test");
    env.must(&["samba-tool", "group", "add", "AdSyncGrp", "--groupou=OU=RemotishAdSync"]);
    env.must(&["samba-tool", "group", "addmembers", "AdSyncGrp", "RWS01$,RSRV01$"]);

    let base = AdSyncSettings { ou: env.ou(), protocol: Protocol::Ssh, ..Default::default() };
    let build = |s: &AdSyncSettings| {
        let mut open = env.open();
        rocket_ad::build_source(&mut open, s).expect("källan")
    };

    // OU med struktur (standard): undermapparna och alla datorer, även den inaktiverade.
    let src = build(&base);
    assert_eq!(names(&src), vec!["RWS01", "RWS03", "Servers/RSRV01", "Test/RTST01"]);
    let ws01 = src.iter().find(|p| p.name == "RWS01").unwrap();
    assert_eq!((ws01.computer_name.as_str(), ws01.description.as_str(), ws01.protocol), ("RWS01", "Arbetsstation", Some(Protocol::Ssh)));
    assert!(ws01.external_id.len() > 20 && ws01.external_id.chars().all(|c| c.is_ascii_digit()), "objectSid som decimala byte: {}", ws01.external_id);
    let servers = src.iter().find(|p| p.folder && p.name == "Servers").unwrap();
    assert!(servers.external_id.chars().all(|c| c.is_ascii_digit()) && servers.external_id.len() >= 16, "objectGuid som decimala byte");

    // Utan struktur och inaktiverade, NameFQDN; undantagen OU.
    let flat = build(&AdSyncSettings { include_structure: false, sync_deactivated_objects: false, name_mapping: 1, ..base.clone() });
    assert_eq!(names(&flat), vec!["RWS01"]);
    assert_eq!(flat[0].computer_name, "rws01.remotish.test");
    let ex = build(&AdSyncSettings { exclude_ou: format!("OU=Test,{}", env.ou()), flat_sync: true, ..base.clone() });
    assert_eq!(names(&ex), vec!["RSRV01", "RWS01", "RWS03"]);

    // Flera OU:er med CreateRootNode, och grupper.
    let multi = build(&AdSyncSettings { single_ou: false, create_root_node: true, ou: format!("OU=Servers,{0}||OU=Test,{0}", env.ou()), ..base.clone() });
    assert_eq!(names(&multi), vec!["Servers/RSRV01", "Test/RTST01"]);
    let groups = build(&AdSyncSettings { sync_type: 1, ou: format!("CN=AdSyncGrp,{}", env.ou()), name_mapping: 2, ..base.clone() });
    assert_eq!(names(&groups), vec!["rsrv01.remotish.test", "rws01.remotish.test"]);

    // Synken i en mapp: ExternalId, ny dator och borttagen dator.
    let mut s = Snapshot::with_rocket_roots();
    let folder = s.add_folder(ROOT_CONNECTIONS, "AD-synk").unwrap();
    let r = rocket_ad::apply(&mut s, folder, &base, &src).unwrap();
    assert_eq!((r.added, rocket_ad::count(&src)), (4, 4));
    assert!(s.items.iter().any(|i| i.text == "Servers" && i.node_type == NodeType::FolderConnections && i.external_id == Some(servers.external_id.clone())));
    let r = rocket_ad::apply(&mut s, folder, &base, &build(&base)).unwrap();
    assert_eq!((r.added, r.updated, r.removed), (0, 0, 0), "idempotent");
    env.must(&["samba-tool", "computer", "delete", "RWS03"]);
    let r = rocket_ad::apply(&mut s, folder, &AdSyncSettings { delete_option: DeleteOption::Delete, ..base.clone() }, &build(&base)).unwrap();
    assert_eq!(r.removed, 1);

    // Fel lösenord och den inloggades Windows-identitet (okänd för Samba) ger fel.
    let bad = Credential { password: "fel".into(), ..env.cred.clone() };
    assert!(rocket_ad::connect(&env.server, false, Some(&bad)).is_err());
    let me = rocket_ad::connect(&env.server, false, None);
    assert!(me.is_err(), "Windows-identiteten är okänd för domänen");
    assert!(me.err().unwrap().to_string().contains("Windows-identitet"));

    env.must(&["samba-tool", "ou", "delete", "OU=RemotishAdSync", "--force-subtree-delete"]);
}
