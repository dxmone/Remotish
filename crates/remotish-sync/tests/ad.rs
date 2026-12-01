//! Integrationstest för AD-synken mot en riktig Samba Active Directory-domänkontrollant.
//!
//! Starta domänkontrollanten (från repo-roten; avbildningen byggs från `tests/docker/Dockerfile`):
//!
//! ```text
//! docker build -t remotish-samba-ad crates/remotish-sync/tests/docker
//! docker run -d --name remotish-ad --hostname dc1 --privileged -p 10389:389 -p 10636:636 remotish-samba-ad
//! ```
//!
//! Domänen `REMOTISH.TEST` provisioneras vid första start (tar ~30 s) med administratörslösenordet
//! `Remotish!Test2026` och `ldap server require strong auth = no`, så att enkel bindning
//! fungerar över okrypterad LDAP. `REMOTISH_TEST_LDAPS` är valfri och testar även LDAPS. Kör sedan:
//!
//! ```text
//! REMOTISH_TEST_AD='ldap://127.0.0.1:10389,Administrator@remotish.test,Remotish!Test2026,DC=remotish,DC=test' \
//! REMOTISH_TEST_LDAPS=ldaps://127.0.0.1:10636 \
//!     cargo test -p remotish-sync --test ad
//! ```
//!
//! Formatet är `url,bindningsanvändare,lösenord,bas-DN` (bas-DN får innehålla kommatecken).
//! Testet skapar och river `OU=RemotishTest` under bas-DN och ändrar katalogen via
//! `docker exec <container> samba-tool/ldbmodify` (container `REMOTISH_TEST_AD_CONTAINER`,
//! standard `remotish-ad`). Saknas `REMOTISH_TEST_AD` hoppas testet över, utom när
//! `REMOTISH_REQUIRE_INTEGRATION` är satt – då fallerar det.

use remotish_core::ids::ROOT_CONNECTIONS;
use remotish_core::{NodeType, Protocol, Snapshot};
use remotish_sync::ad::{
    AdComputer, AdSource, AdSyncOptions, apply_ad_sync_with_options, fetch_computers,
};
use remotish_sync::{SyncReport, apply_ad_sync};
use std::io::Write;
use std::process::{Command, Stdio};
use uuid::Uuid;

const SAM: &str = "/var/lib/samba/private/sam.ldb";

struct Env {
    source: AdSource,
    domain_dn: String,
    container: String,
}

fn env() -> Option<Env> {
    let Ok(raw) = std::env::var("REMOTISH_TEST_AD") else {
        if std::env::var_os("REMOTISH_REQUIRE_INTEGRATION").is_some() {
            panic!("REMOTISH_TEST_AD saknas men REMOTISH_REQUIRE_INTEGRATION är satt");
        }
        eprintln!("REMOTISH_TEST_AD saknas – hoppar över AD-testet");
        return None;
    };
    let parts: Vec<&str> = raw.splitn(4, ',').collect();
    assert_eq!(
        parts.len(),
        4,
        "REMOTISH_TEST_AD ska vara url,användare,lösenord,bas-DN"
    );
    let container =
        std::env::var("REMOTISH_TEST_AD_CONTAINER").unwrap_or_else(|_| "remotish-ad".into());
    Some(Env {
        source: AdSource::new(parts[0], parts[1], parts[2], parts[3]),
        domain_dn: parts[3].trim().to_string(),
        container,
    })
}

impl Env {
    fn run(&self, args: &[&str], stdin: Option<&str>) -> (bool, String) {
        let mut cmd = Command::new("docker");
        cmd.arg("exec");
        if stdin.is_some() {
            cmd.arg("-i");
        }
        cmd.arg(&self.container)
            .args(args)
            .stdin(if stdin.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            });
        cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
        let mut child = cmd.spawn().expect("docker kan startas");
        if let Some(input) = stdin {
            child
                .stdin
                .take()
                .expect("stdin")
                .write_all(input.as_bytes())
                .expect("skriv stdin");
        }
        let out = child.wait_with_output().expect("docker exec");
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        (out.status.success(), text)
    }

    fn must(&self, args: &[&str]) -> String {
        let (ok, text) = self.run(args, None);
        assert!(ok, "{args:?} misslyckades: {text}");
        text
    }

    fn ldif(&self, ldif: &str) {
        let (ok, text) = self.run(&["ldbmodify", "-H", SAM], Some(ldif));
        assert!(ok, "ldbmodify misslyckades: {text}\n{ldif}");
    }

    fn test_ou(&self) -> String {
        format!("OU=RemotishTest,{}", self.domain_dn)
    }

    fn dn(&self, name: &str, sub: Option<&str>) -> String {
        match sub {
            Some(ou) => format!("CN={name},OU={ou},{}", self.test_ou()),
            None => format!("CN={name},{}", self.test_ou()),
        }
    }

    fn create(&self, name: &str, sub: Option<&str>, description: Option<&str>) {
        let ou = match sub {
            Some(s) => format!("--computerou=OU={s},OU=RemotishTest"),
            None => "--computerou=OU=RemotishTest".into(),
        };
        let desc = description.map(|d| format!("--description={d}"));
        let mut args = vec!["samba-tool", "computer", "create", name, ou.as_str()];
        if let Some(d) = &desc {
            args.push(d);
        }
        self.must(&args);
    }

    /// Aktiverar kontot (samba-tool skapar det inaktiverat) och sätter ev. dNSHostName.
    fn enable(&self, name: &str, sub: Option<&str>, dns: Option<&str>) {
        let mut ldif = format!(
            "dn: {}\nchangetype: modify\nreplace: userAccountControl\nuserAccountControl: 4096\n",
            self.dn(name, sub)
        );
        if let Some(d) = dns {
            ldif.push_str(&format!("-\nreplace: dNSHostName\ndNSHostName: {d}\n"));
        }
        self.ldif(&ldif);
    }

    fn guid(&self, name: &str) -> String {
        let out = self.must(&[
            "samba-tool",
            "computer",
            "show",
            name,
            "--attributes=objectGUID",
        ]);
        out.lines()
            .find_map(|l| l.strip_prefix("objectGUID: "))
            .expect("objectGUID")
            .trim()
            .to_ascii_lowercase()
    }
}

fn find<'a>(list: &'a [AdComputer], name: &str) -> &'a AdComputer {
    list.iter()
        .find(|c| c.name == name)
        .unwrap_or_else(|| panic!("{name} saknas i {list:#?}"))
}

/// (mappväg under synkmappen, namn, värd, beskrivning) för alla anslutningar, sorterat.
fn tree(s: &Snapshot, folder: Uuid) -> Vec<(String, String, String, Option<String>)> {
    let mut out: Vec<_> = s
        .items
        .iter()
        .filter(|i| i.node_type == NodeType::Connection)
        .filter_map(|i| {
            let mut path = Vec::new();
            let mut cur = i.parent_id;
            while cur != folder {
                let p = s.item(cur)?;
                path.insert(0, p.text.clone());
                cur = p.parent_id;
            }
            let host = s
                .connection_settings(i.id)
                .map(|c| c.host)
                .unwrap_or_default();
            Some((path.join("/"), i.text.clone(), host, i.description.clone()))
        })
        .collect();
    out.sort();
    out
}

fn t(
    path: &str,
    name: &str,
    host: &str,
    desc: Option<&str>,
) -> (String, String, String, Option<String>) {
    (path.into(), name.into(), host.into(), desc.map(Into::into))
}

#[test]
fn ad_sync_against_samba_dc() {
    let Some(env) = env() else { return };

    // Utgångsläge: OU=RemotishTest med två datorer direkt, två i OU=Servers och en inaktiverad.
    let _ = env.run(
        &[
            "samba-tool",
            "ou",
            "delete",
            "OU=RemotishTest",
            "--force-subtree-delete",
        ],
        None,
    );
    env.must(&["samba-tool", "ou", "create", "OU=RemotishTest"]);
    env.must(&["samba-tool", "ou", "create", "OU=Servers,OU=RemotishTest"]);
    env.create("WS01", None, Some("Arbetsstation 1"));
    env.create("WS02", None, None);
    env.create("WS03", None, Some("Inaktiverad"));
    env.create("SRV01", Some("Servers"), Some("Webbserver"));
    env.create("SRV02", Some("Servers"), Some("Databasserver"));
    env.enable("WS01", None, Some("ws01.remotish.test"));
    env.enable("WS02", None, None);
    env.enable("SRV01", Some("Servers"), Some("srv01.remotish.test"));
    env.enable("SRV02", Some("Servers"), Some("srv02.remotish.test"));

    let mut source = env.source.clone();
    source.base_dn = env.test_ou();
    source.page_size = 2; // tvinga fram flera sidor i den sidindelade sökningen

    let all = fetch_computers(&AdSource {
        include_disabled: true,
        ..source.clone()
    })
    .expect("hämta inkl. inaktiverade");
    assert_eq!(all.len(), 5, "{all:#?}");
    assert!(find(&all, "WS03").disabled);
    assert!(!find(&all, "WS01").disabled);

    let computers = fetch_computers(&source).expect("hämta");
    let names: Vec<&str> = computers.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(names, vec!["SRV01", "SRV02", "WS01", "WS02"]);
    let ws01 = find(&computers, "WS01");
    assert_eq!(ws01.dns_host_name.as_deref(), Some("ws01.remotish.test"));
    assert_eq!(ws01.description.as_deref(), Some("Arbetsstation 1"));
    assert_eq!(
        ws01.distinguished_name.to_ascii_lowercase(),
        env.dn("WS01", None).to_ascii_lowercase()
    );
    assert_eq!(
        ws01.object_guid.as_deref(),
        Some(env.guid("WS01").as_str()),
        "objectGUID i samma form som samba-tool visar"
    );
    assert_eq!(
        find(&computers, "WS02").host(),
        "WS02",
        "utan dNSHostName används datornamnet"
    );

    // LDAPS (valfritt, t.ex. REMOTISH_TEST_LDAPS=ldaps://127.0.0.1:10636): Sambas självsignerade
    // certifikat avvisas med certifikatkontroll och accepteras med `no_tls_verify`.
    if let Ok(url) = std::env::var("REMOTISH_TEST_LDAPS") {
        let tls = AdSource {
            url,
            ..source.clone()
        };
        assert!(
            fetch_computers(&tls).is_err(),
            "självsignerat certifikat ska avvisas"
        );
        let list = fetch_computers(&AdSource {
            no_tls_verify: true,
            ..tls
        })
        .expect("LDAPS utan certifikatkontroll");
        assert_eq!(list.len(), 4);
    }

    // Fel lösenord ger ett tydligt fel.
    let bad = fetch_computers(&AdSource {
        password: "fel".into(),
        ..source.clone()
    });
    assert!(bad.is_err(), "fel lösenord ska ge fel");

    // Platt synk.
    let mut flat = Snapshot::with_rocket_roots();
    let flat_folder = flat.add_folder(ROOT_CONNECTIONS, "AD platt").expect("mapp");
    assert_eq!(
        apply_ad_sync(&mut flat, flat_folder, &computers, Protocol::Rdp).expect("platt"),
        SyncReport {
            added: 4,
            updated: 0,
            removed: 0
        }
    );
    assert!(tree(&flat, flat_folder).iter().all(|(p, ..)| p.is_empty()));

    // Synk med OU-undermappar.
    let mut s = Snapshot::with_rocket_roots();
    let folder = s
        .add_folder(ROOT_CONNECTIONS, "Active Directory")
        .expect("mapp");
    let opts = AdSyncOptions {
        protocol: Protocol::Rdp,
        ou_subfolders: true,
        base_dn: Some(source.base_dn.clone()),
    };
    let r = apply_ad_sync_with_options(&mut s, folder, &computers, &opts).expect("synk 1");
    assert_eq!(
        r,
        SyncReport {
            added: 4,
            updated: 0,
            removed: 0
        }
    );
    assert_eq!(
        tree(&s, folder),
        vec![
            t("", "WS01", "ws01.remotish.test", Some("Arbetsstation 1")),
            t("", "WS02", "WS02", None),
            t(
                "Servers",
                "SRV01",
                "srv01.remotish.test",
                Some("Webbserver")
            ),
            t(
                "Servers",
                "SRV02",
                "srv02.remotish.test",
                Some("Databasserver")
            ),
        ]
    );
    let ws01_item = s
        .items
        .iter()
        .find(|i| i.text == "WS01")
        .expect("WS01")
        .clone();
    assert_eq!(
        ws01_item.external_id.as_deref(),
        Some(env.guid("WS01").as_str())
    );
    assert_eq!(
        s.connection_settings(ws01_item.id).map(|c| c.protocol),
        Some(Protocol::Rdp)
    );
    assert_eq!(
        apply_ad_sync_with_options(&mut s, folder, &computers, &opts).expect("synk 2"),
        SyncReport::default(),
        "idempotent"
    );

    // Ändra katalogen: döp om WS02, ändra beskrivning på SRV01, ta bort SRV02, lägg till SRV03.
    let ws02_guid = env.guid("WS02");
    env.must(&[
        "ldbrename",
        "-H",
        SAM,
        &env.dn("WS02", None),
        &env.dn("WS02B", None),
    ]);
    env.ldif(&format!(
        "dn: {}\nchangetype: modify\nreplace: sAMAccountName\nsAMAccountName: WS02B$\n-\nreplace: dNSHostName\ndNSHostName: ws02b.remotish.test\n-\nreplace: description\ndescription: Omdöpt\n",
        env.dn("WS02B", None)
    ));
    env.ldif(&format!(
        "dn: {}\nchangetype: modify\nreplace: description\ndescription: Webbserver (prod)\n",
        env.dn("SRV01", Some("Servers"))
    ));
    env.must(&["samba-tool", "computer", "delete", "SRV02"]);
    env.create("SRV03", Some("Servers"), Some("Ny server"));
    env.enable("SRV03", Some("Servers"), Some("srv03.remotish.test"));
    assert_eq!(
        env.guid("WS02B"),
        ws02_guid,
        "objectGUID följer med vid namnbyte"
    );

    let ws02_id = s
        .items
        .iter()
        .find(|i| i.text == "WS02")
        .map(|i| i.id)
        .expect("WS02");
    let computers = fetch_computers(&source).expect("hämta igen");
    let r = apply_ad_sync_with_options(&mut s, folder, &computers, &opts).expect("synk 3");
    assert_eq!(
        r,
        SyncReport {
            added: 1,
            updated: 2,
            removed: 1
        }
    );
    assert_eq!(
        tree(&s, folder),
        vec![
            t("", "WS01", "ws01.remotish.test", Some("Arbetsstation 1")),
            t("", "WS02B", "ws02b.remotish.test", Some("Omdöpt")),
            t(
                "Servers",
                "SRV01",
                "srv01.remotish.test",
                Some("Webbserver (prod)")
            ),
            t("Servers", "SRV03", "srv03.remotish.test", Some("Ny server")),
        ]
    );
    assert_eq!(
        s.item(ws02_id).map(|i| i.text.as_str()),
        Some("WS02B"),
        "samma objekt döptes om"
    );
    assert_eq!(
        apply_ad_sync_with_options(&mut s, folder, &computers, &opts).expect("synk 4"),
        SyncReport::default()
    );

    // Städa.
    let _ = env.run(
        &[
            "samba-tool",
            "ou",
            "delete",
            "OU=RemotishTest",
            "--force-subtree-delete",
        ],
        None,
    );
}
