//! Integrationstester för KeePass-synken mot riktiga `.kdbx`-filer skapade av tredjepartsverktyg
//! (KeePassXC:s `keepassxc-cli` och pykeepass), inte av keepass-craten som läser dem.
//!
//! Fixturerna i `tests/fixtures/` återskapas med (från repo-roten):
//!
//! ```text
//! MSYS_NO_PATHCONV=1 docker run --rm -v "$PWD/crates/remotish-sync/tests:/t" alpine:3.20 sh /t/docker/make-kdbx.sh
//! MSYS_NO_PATHCONV=1 docker run --rm -v "$PWD/crates/remotish-sync/tests:/t" python:3.12-slim \
//!     sh -c "pip install -q pykeepass && python /t/docker/make-kdbx4.py"
//! ```
//!
//! * `v1.kdbx` – KDBX 3.1 (AES-KDF), lösenord `Remotish-KP-4!`
//! * `v2.kdbx` – samma databas efter redigering i KeePassXC (sparad som KDBX 4.1)
//! * `kf.kdbx` + `kf.keyx` – KDBX 3.1 med lösenord + nyckelfil
//! * `argon2.kdbx` – KDBX 4 med Argon2, lösenord `Remotish-KP-Argon2!`

use remotish_core::ids::ROOT_CREDENTIALS;
use remotish_core::secret::unprotect_password;
use remotish_core::{NodeType, Snapshot};
use remotish_sync::keepass::{VaultEntry, read};
use remotish_sync::{Error, SyncReport, apply_vault_sync};
use std::path::PathBuf;
use uuid::Uuid;

const PW: &str = "Remotish-KP-4!";

fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join(name)
}

fn kdbx_version(name: &str) -> (u16, u16) {
    let b = std::fs::read(fixture(name)).expect("fixturen finns");
    (
        u16::from_le_bytes([b[10], b[11]]),
        u16::from_le_bytes([b[8], b[9]]),
    )
}

fn by_title<'a>(entries: &'a [VaultEntry], title: &str) -> &'a VaultEntry {
    entries
        .iter()
        .find(|e| e.title == title)
        .unwrap_or_else(|| panic!("posten {title} saknas"))
}

/// Gruppväg (mappnamn under synkmappen) för ett objekt.
fn path_of(s: &Snapshot, folder: Uuid, id: Uuid) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = s.item(id).expect("objektet finns").parent_id;
    while cur != folder {
        let it = s.item(cur).expect("föräldern finns");
        out.insert(0, it.text.clone());
        cur = it.parent_id;
    }
    out
}

fn credential<'a>(s: &'a Snapshot, text: &str) -> &'a remotish_core::Item {
    s.items
        .iter()
        .find(|i| i.node_type == NodeType::Credential && i.text == text)
        .unwrap_or_else(|| panic!("{text} saknas i trädet"))
}

#[test]
fn reads_kdbx31_from_keepassxc() {
    assert_eq!(kdbx_version("v1.kdbx"), (3, 1));
    let entries = read(&fixture("v1.kdbx"), PW, None).expect("läsbar");
    assert_eq!(entries.len(), 5, "{entries:#?}");
    let admin = by_title(&entries, "Domänadmin");
    assert_eq!(admin.username, "REMOTISH\\Administrator");
    assert_eq!(admin.password, "Sup3r!hemligt-åäö");
    assert_eq!(admin.url.as_deref(), Some("rdp://dc1.remotish.test"));
    assert_eq!(admin.notes.as_deref(), Some("Domänens administratör"));
    assert!(admin.group_path.is_empty());
    assert_eq!(
        by_title(&entries, "Rootkonto").group_path,
        vec!["Servrar", "Linux"]
    );
    assert_eq!(by_title(&entries, "Switchar").group_path, vec!["Nätverk"]);
    assert_eq!(admin.uuid.len(), 36);
}

#[test]
fn reads_kdbx4_argon2_from_pykeepass() {
    assert_eq!(kdbx_version("argon2.kdbx"), (4, 0));
    let entries = read(&fixture("argon2.kdbx"), "Remotish-KP-Argon2!", None).expect("läsbar");
    assert_eq!(entries.len(), 1);
    let e = &entries[0];
    assert_eq!(
        (e.title.as_str(), e.username.as_str(), e.password.as_str()),
        ("Kundportal", "kund", "argon2-pw")
    );
    assert_eq!(e.group_path, vec!["Kunder"]);
    assert_eq!(e.notes.as_deref(), Some("KDBX 4 / Argon2"));
}

#[test]
fn wrong_password_gives_clear_error() {
    for (file, pw) in [("v1.kdbx", "fel"), ("v2.kdbx", "fel"), ("argon2.kdbx", PW)] {
        match read(&fixture(file), pw, None) {
            Err(Error::WrongKey) => {}
            other => panic!("{file}: väntade WrongKey, fick {other:?}"),
        }
    }
    let msg = read(&fixture("v1.kdbx"), "fel", None)
        .unwrap_err()
        .to_string();
    assert!(msg.contains("fel lösenord"), "{msg}");
    assert!(matches!(
        read(&fixture("finns-inte.kdbx"), PW, None),
        Err(Error::Io { .. })
    ));
}

#[test]
fn keyfile_is_required_and_works() {
    let kf = fixture("kf.keyx");
    let entries = read(&fixture("kf.kdbx"), PW, Some(&kf)).expect("lösenord + nyckelfil");
    assert_eq!(entries.len(), 1);
    assert_eq!(
        (entries[0].title.as_str(), entries[0].password.as_str()),
        ("Nyckelpost", "kf-pw")
    );
    assert!(
        matches!(read(&fixture("kf.kdbx"), PW, None), Err(Error::WrongKey)),
        "utan nyckelfil"
    );
    assert!(
        matches!(
            read(&fixture("kf.kdbx"), "fel", Some(&kf)),
            Err(Error::WrongKey)
        ),
        "fel lösenord"
    );
}

#[test]
fn vault_sync_folders_dpapi_and_resync() {
    let mut s = Snapshot::with_rocket_roots();
    let folder = s.add_folder(ROOT_CREDENTIALS, "KeePass").expect("mapp");
    let own = s
        .add_credential(folder, "Egen", &Default::default())
        .expect("egen post");

    let v1 = read(&fixture("v1.kdbx"), PW, None).expect("v1");
    let r = apply_vault_sync(&mut s, folder, &v1).expect("synk 1");
    assert_eq!(
        r,
        SyncReport {
            added: 5,
            updated: 0,
            removed: 0
        }
    );

    // Grupper → undermappar.
    let admin = credential(&s, "Domänadmin").clone();
    assert!(path_of(&s, folder, admin.id).is_empty());
    assert_eq!(
        path_of(&s, folder, credential(&s, "Rootkonto").id),
        vec!["Servrar", "Linux"]
    );
    assert_eq!(
        path_of(&s, folder, credential(&s, "Webbserver").id),
        vec!["Servrar"]
    );
    assert_eq!(
        path_of(&s, folder, credential(&s, "Utgått").id),
        vec!["Gammalt"]
    );
    assert!(s.items.iter().any(|i| i.text == "Servrar"
        && i.node_type == NodeType::FolderCredentials
        && i.parent_id == folder));
    assert_eq!(
        admin.external_id.as_deref(),
        Some(by_title(&v1, "Domänadmin").uuid.as_str())
    );
    assert_eq!(
        admin.description.as_deref(),
        Some("rdp://dc1.remotish.test\nDomänens administratör")
    );

    // Lösenordet ligger DPAPI-skyddat och går att återställa.
    let cs = s.credential_settings(admin.id).expect("inställningar");
    assert_eq!(
        (cs.username.as_str(), cs.domain.as_deref()),
        ("Administrator", Some("REMOTISH"))
    );
    let protected = cs.protected_password.expect("lösenord sparat");
    assert!(!protected.contains("Sup3r"), "inte i klartext");
    assert!(
        s.properties
            .iter()
            .all(|p| !p.data.contains("Sup3r") && !p.data.contains("webb-pw-1")),
        "inget klartextlösenord i blocken"
    );
    assert_eq!(
        unprotect_password(&protected).expect("DPAPI"),
        "Sup3r!hemligt-åäö"
    );

    // Samma data igen: inga ändringar.
    assert_eq!(
        apply_vault_sync(&mut s, folder, &v1).expect("synk 2"),
        SyncReport::default()
    );

    // v2 (redigerad i KeePassXC, nu KDBX 4): titel+lösenord ändrat, en post borttagen
    // (ligger i papperskorgen och ska hoppas över), en ny post.
    assert_eq!(kdbx_version("v2.kdbx"), (4, 1));
    let v2 = read(&fixture("v2.kdbx"), PW, None).expect("v2");
    assert!(
        v2.iter().all(|e| e.title != "Utgått"),
        "papperskorgen ignoreras"
    );
    let web_id = credential(&s, "Webbserver").id;
    let r = apply_vault_sync(&mut s, folder, &v2).expect("synk 3");
    assert_eq!(
        r,
        SyncReport {
            added: 1,
            updated: 1,
            removed: 1
        }
    );

    let web = s.item(web_id).expect("samma objekt finns kvar");
    assert_eq!(web.text, "Webbserver 01");
    let pw = s
        .credential_settings(web_id)
        .and_then(|c| c.protected_password)
        .expect("lösenord");
    assert_eq!(unprotect_password(&pw).expect("DPAPI"), "webb-pw-2");
    assert!(s.items.iter().all(|i| i.text != "Utgått"));
    assert!(
        s.items.iter().all(|i| i.text != "Gammalt"),
        "tom gruppmapp tas bort"
    );
    assert_eq!(
        path_of(&s, folder, credential(&s, "Brandvägg").id),
        vec!["Nätverk"]
    );
    assert_eq!(
        s.items
            .iter()
            .filter(|i| i.node_type == NodeType::FolderCredentials && i.text == "Nätverk")
            .count(),
        1
    );
    assert!(s.item(own).is_some(), "egna poster lämnas orörda");
    assert_eq!(
        apply_vault_sync(&mut s, folder, &v2).expect("synk 4"),
        SyncReport::default()
    );
}
