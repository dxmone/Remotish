//! Integrationstest mot en riktig filmiljö skapad av Rocket Remote Desktop.
//! `REMOTISH_TEST_ROCKET_FILE=sökväg|lösenord`. Originalfilen läses bara; skrivning sker på en kopia.

use remotish_core::{ConnectionSettings, NodeType, Protocol, ids};
use remotish_store_rocket_file::{FileError, RocketFileStore, decrypt};
use uuid::Uuid;

#[test]
fn reads_and_edits_copy_of_real_rocket_environment() {
    let Some(spec) = std::env::var("REMOTISH_TEST_ROCKET_FILE").ok() else {
        assert!(std::env::var_os("REMOTISH_REQUIRE_INTEGRATION").is_none(), "REMOTISH_TEST_ROCKET_FILE saknas");
        return;
    };
    let (path, password) = spec.split_once('|').expect("sökväg|lösenord");
    let original = std::fs::read(path).unwrap();

    // Läs Rockets egen fil.
    let store = RocketFileStore::open(std::path::Path::new(path), password).expect("Rockets filmiljö ska kunna öppnas");
    let snap = store.load();
    let roots: Vec<_> = snap.items.iter().filter(|i| i.parent_id.is_nil()).map(|i| (i.text.clone(), i.node_type)).collect();
    for (id, nt) in [(ids::ROOT_CONNECTIONS, NodeType::FolderConnections), (ids::ROOT_CREDENTIALS, NodeType::FolderCredentials)] {
        assert_eq!(snap.item(id).map(|i| i.node_type), Some(nt), "rötter: {roots:?}");
    }
    assert!(matches!(RocketFileStore::open(std::path::Path::new(path), "fel-lösenord"), Err(FileError::WrongPassword)));
    assert_eq!(std::fs::read(path).unwrap(), original, "originalet får inte ändras");

    // Redigera en kopia och kontrollera att resten av Rockets data är orörd.
    let dir = std::env::temp_dir().join(format!("remotish-rocketcopy-{}", Uuid::new_v4().simple()));
    std::fs::create_dir_all(&dir).unwrap();
    let copy = dir.join("settings.json");
    std::fs::write(&copy, &original).unwrap();
    let mut store = RocketFileStore::open(&copy, password).unwrap();
    let mut snap = store.load();
    let folder = snap.add_folder(ids::ROOT_CONNECTIONS, "Från Remotish").unwrap();
    let s = ConnectionSettings { protocol: Protocol::Ssh, host: "remotish01".into(), ..Default::default() };
    let conn = snap.add_connection(folder, "remotish01", &s).unwrap();
    store.apply(&snap.take_changes());
    store.save().unwrap();

    let reopened = RocketFileStore::open(&copy, password).unwrap().load();
    assert_eq!(reopened.connection_settings(conn).unwrap().host, "remotish01");
    assert_eq!(reopened.items.len(), snap.items.len());

    let env = |p: &std::path::Path| -> serde_json::Value { serde_json::from_slice(&std::fs::read(p).unwrap()).unwrap() };
    let payload = |e: &serde_json::Value| -> serde_json::Value {
        serde_json::from_slice(&decrypt(e["Data"].as_str().unwrap(), password).unwrap()).unwrap()
    };
    let (before_env, after_env) = (env(std::path::Path::new(path)), env(&copy));
    for key in ["Version", "SchemeVersion", "Encrypted", "FileType", "PayloadFormat"] {
        assert_eq!(before_env[key], after_env[key], "{key}");
    }
    let (before, after) = (payload(&before_env), payload(&after_env));
    for (k, v) in before.as_object().unwrap() {
        if k != "BaseItems" && k != "Properties" {
            assert_eq!(&after[k], v, "{k} ska vara oförändrad");
        }
    }
    let old_items = before["BaseItems"].as_array().unwrap();
    for item in old_items {
        assert!(after["BaseItems"].as_array().unwrap().contains(item), "Rocket-objekt ändrades: {}", item["Text"]);
    }
    assert_eq!(after["BaseItems"].as_array().unwrap().len(), old_items.len() + 2);
    let _ = std::fs::remove_dir_all(dir);
}
