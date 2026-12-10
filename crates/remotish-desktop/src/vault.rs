//! Förberedelse av en Rocket-databas efter inläsning.
//!
//! Andra användares privata objekt (och deras personliga värden) tas bort ur miljön direkt efter
//! inläsningen (se `Snapshot::retain_for_user`), så att de inte syns i några listor, t.ex. "Anslut som".
//!
//! Lösenorden till inloggningsuppgifterna sparas i databasen, DPAPI-skyddade för den inloggade
//! Windows-användaren (`CredentialSettings::protected_password`). En tidigare utvecklingsversion lade
//! dem i stället i en lokal fil (`<datakatalog>/vault/<nyckel>.bin`); finns en sådan fil läggs dess
//! lösenord tillbaka i databasen och filen tas bort.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use remotish_core::settings::REMOTISH_CREDENTIAL_BLOCK;
use remotish_core::{Change, CredentialSettings, Snapshot, secret};

use crate::envs::SqlForm;
use crate::rights::current_user;

#[derive(Default, serde::Deserialize)]
struct LegacyVault {
    /// `<objekt>:<användare>` → DPAPI-skyddat lösenord (base64).
    passwords: BTreeMap<String, String>,
}

fn legacy_path(dir: &Path, form: &SqlForm) -> PathBuf {
    dir.join("vault").join(format!("{}.bin", crate::offline::cache_key(form)))
}

fn read_legacy(path: &Path) -> Option<LegacyVault> {
    let bytes = std::fs::read(path).ok()?;
    let json = secret::unprotect_bytes(&bytes).ok()?;
    serde_json::from_slice(&json).ok()
}

/// Tar bort andras privata objekt och lägger tillbaka lösenord ur en äldre lokal fil i blocken.
/// Returnerar ändringarna som skriver tillbaka de lösenorden till databasen.
pub fn prepare_loaded(snapshot: &mut Snapshot, dir: &Path, form: &SqlForm) -> Vec<Change> {
    let user = current_user(snapshot).user_id;
    snapshot.retain_for_user(user);
    let Some(legacy) = read_legacy(&legacy_path(dir, form)) else { return Vec::new() };
    let mut out = Vec::new();
    for p in snapshot.properties.iter_mut().filter(|p| p.role_property_id == REMOTISH_CREDENTIAL_BLOCK) {
        let Ok(mut cs) = serde_json::from_str::<CredentialSettings>(&p.data) else { continue };
        if cs.protected_password.is_some() {
            continue;
        }
        let Some(pw) = legacy.passwords.get(&format!("{}:{}", p.item_id, p.user_id)) else { continue };
        cs.protected_password = Some(pw.clone());
        let Ok(data) = serde_json::to_string(&cs) else { continue };
        p.data = data;
        out.push(Change::UpsertProperty(p.clone()));
    }
    out
}

/// Läser miljön ur databasen och förbereder den ([`prepare_loaded`]). Lösenord ur en äldre lokal fil
/// skrivs tillbaka till databasen; lyckas det tas filen bort.
pub async fn load_sql(store: &mut remotish_store_rocket_sql::RocketSqlStore, form: &SqlForm) -> Result<Snapshot, String> {
    let mut snapshot = store.load().await.map_err(|e| e.to_string())?;
    let dir = crate::controller::data_dir();
    let restore = prepare_loaded(&mut snapshot, &dir, form);
    let path = legacy_path(&dir, form);
    if path.exists() && (restore.is_empty() || store.apply(&restore).await.is_ok()) {
        let _ = std::fs::remove_file(&path);
    }
    Ok(snapshot)
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use remotish_core::ids;
    use uuid::Uuid;

    #[test]
    fn passwords_from_the_old_local_file_are_put_back() {
        let dir = std::env::temp_dir().join(format!("remotish-vault-{}", Uuid::new_v4()));
        let form = SqlForm { server: "valv-test".into(), database: "Db".into(), ..Default::default() };
        let mut s = Snapshot::with_rocket_roots();
        let id = s.add_credential(ids::ROOT_CREDENTIALS, "c", &CredentialSettings { username: "u".into(), ..Default::default() }).unwrap();
        s.take_changes();
        let protected = secret::protect_password("Hemligt-1").unwrap();
        let json = serde_json::json!({ "passwords": { format!("{id}:{}", Uuid::nil()): protected } });
        let path = legacy_path(&dir, &form);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, secret::protect_bytes(json.to_string().as_bytes()).unwrap()).unwrap();

        let restore = prepare_loaded(&mut s, &dir, &form);
        assert_eq!(restore.len(), 1);
        assert_eq!(s.credential_settings(id).unwrap().protected_password.as_deref(), Some(protected.as_str()));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
