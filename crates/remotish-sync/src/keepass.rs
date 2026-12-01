//! KeePass-synk: läser en `.kdbx`-databas (KDBX 3.1 och KDBX 4) och gör posterna till
//! inloggningsuppgifter. Grupper blir undermappar; papperskorgen hoppas över.

use crate::engine::{self, Desired};
use crate::{Error, Result, SyncReport};
use ::keepass::db::{DatabaseOpenError, GroupRef};
use ::keepass::{Database, DatabaseKey};
use remotish_core::secret::{protect_password, unprotect_password};
use remotish_core::{CredentialSettings, NodeType, Snapshot};
use std::fs::File;
use std::path::Path;
use uuid::Uuid;

/// Prefix för `external_id` på undermappar som skapas av gruppstrukturen.
const GROUP_FOLDER_PREFIX: &str = "kdbx-group:";

/// En post i ett lösenordsvalv.
#[derive(Clone, PartialEq, Eq)]
pub struct VaultEntry {
    /// Gruppväg under databasens rotgrupp (yttersta först).
    pub group_path: Vec<String>,
    pub title: String,
    pub username: String,
    pub password: String,
    pub url: Option<String>,
    pub notes: Option<String>,
    /// Postens UUID i valvet, gemener.
    pub uuid: String,
}

impl std::fmt::Debug for VaultEntry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("VaultEntry")
            .field("group_path", &self.group_path)
            .field("title", &self.title)
            .field("username", &self.username)
            .field("password", &"<dolt>")
            .field("url", &self.url)
            .field("uuid", &self.uuid)
            .finish()
    }
}

impl VaultEntry {
    /// Beskrivning för trädet: URL och anteckningar.
    pub fn description(&self) -> Option<String> {
        let parts: Vec<&str> = [self.url.as_deref(), self.notes.as_deref()]
            .into_iter()
            .flatten()
            .filter(|s| !s.trim().is_empty())
            .collect();
        (!parts.is_empty()).then(|| parts.join("\n"))
    }

    /// Användarnamn och ev. domän (`DOMÄN\användare` delas upp).
    pub fn credential_user(&self) -> (String, Option<String>) {
        match self.username.split_once('\\') {
            Some((d, u)) if !d.is_empty() && !u.is_empty() => (u.to_string(), Some(d.to_string())),
            _ => (self.username.clone(), None),
        }
    }
}

fn io_err(path: &Path, source: std::io::Error) -> Error {
    Error::Io {
        path: path.display().to_string(),
        source,
    }
}

fn opt(s: Option<&str>) -> Option<String> {
    s.map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

/// Läser alla poster ur en KeePass-databas. Nyckeln består av lösenord och/eller nyckelfil.
pub fn read(path: &Path, password: &str, keyfile: Option<&Path>) -> Result<Vec<VaultEntry>> {
    let mut key = DatabaseKey::new();
    if !password.is_empty() || keyfile.is_none() {
        key = key.with_password(password);
    }
    if let Some(kf) = keyfile {
        let mut f = File::open(kf).map_err(|e| io_err(kf, e))?;
        key = key.with_keyfile(&mut f).map_err(|e| io_err(kf, e))?;
    }
    let mut file = File::open(path).map_err(|e| io_err(path, e))?;
    let db = Database::open(&mut file, key).map_err(|e| match e {
        // KDBX 4 upptäcker fel nyckel via header-HMAC (`Key`); KDBX 3.1 märker det först när
        // dekrypteringen av innehållet misslyckas (`Cryptography`, t.ex. paddingfel).
        DatabaseOpenError::Key(_) | DatabaseOpenError::Cryptography(_) => Error::WrongKey,
        DatabaseOpenError::Io(source) => io_err(path, source),
        other => Error::KeePass(other.to_string()),
    })?;

    let recycle = db.recycle_bin().map(|g| g.id());
    let mut out = Vec::new();
    collect(db.root(), &mut Vec::new(), recycle, &mut out);
    Ok(out)
}

fn collect(
    group: GroupRef<'_>,
    path: &mut Vec<String>,
    recycle: Option<::keepass::db::GroupId>,
    out: &mut Vec<VaultEntry>,
) {
    for entry in group.entries() {
        out.push(VaultEntry {
            group_path: path.clone(),
            title: entry.get_title().unwrap_or_default().to_string(),
            username: entry.get_username().unwrap_or_default().to_string(),
            password: entry.get_password().unwrap_or_default().to_string(),
            url: opt(entry.get_url()),
            notes: opt(entry.get(::keepass::db::fields::NOTES)),
            uuid: entry
                .id()
                .uuid()
                .hyphenated()
                .to_string()
                .to_ascii_lowercase(),
        });
    }
    for sub in group.groups() {
        if Some(sub.id()) == recycle {
            continue;
        }
        path.push(sub.name.clone());
        collect(sub, path, recycle, out);
        path.pop();
    }
}

/// Visningsnamn för en post: titeln, annars användarnamnet, annars "(namnlös)".
fn display_name(e: &VaultEntry) -> String {
    [e.title.trim(), e.username.trim()]
        .into_iter()
        .find(|s| !s.is_empty())
        .unwrap_or("(namnlös)")
        .to_string()
}

/// Fyller `credentials_folder` med en inloggningsuppgift per post.
///
/// Namn = titel, användarnamn/domän från posten, lösenordet DPAPI-skyddat med
/// [`protect_password`], beskrivning = URL + anteckningar, `external_id` = postens UUID.
/// Grupper blir undermappar. Poster som försvunnit ur valvet tas bort.
pub fn apply_vault_sync(
    snapshot: &mut Snapshot,
    credentials_folder: Uuid,
    entries: &[VaultEntry],
) -> Result<SyncReport> {
    let desired: Vec<Desired> = entries
        .iter()
        .map(|e| Desired {
            external_id: e.uuid.clone(),
            path: e.group_path.clone(),
            text: display_name(e),
            description: e.description(),
        })
        .collect();
    engine::sync(
        snapshot,
        credentials_folder,
        NodeType::Credential,
        GROUP_FOLDER_PREFIX,
        &desired,
        |s, parent, i| {
            let e = &entries[i];
            let (username, domain) = e.credential_user();
            let protected_password = if e.password.is_empty() {
                None
            } else {
                Some(protect_password(&e.password)?)
            };
            let settings = CredentialSettings {
                username,
                domain,
                protected_password,
                always_prompt: false,
                ..Default::default()
            };
            Ok(s.add_credential(parent, &display_name(e), &settings)?)
        },
        |s, id, i| {
            let e = &entries[i];
            let (username, domain) = e.credential_user();
            let mut settings = s.credential_settings(id).unwrap_or_default();
            let mut changed = false;
            if settings.username != username || settings.domain != domain {
                settings.username = username;
                settings.domain = domain;
                changed = true;
            }
            // DPAPI ger olika chiffertext varje gång, så jämför klartexten.
            let current = settings
                .protected_password
                .as_deref()
                .map(unprotect_password)
                .transpose()
                .ok()
                .flatten()
                .unwrap_or_default();
            if current != e.password {
                settings.protected_password = if e.password.is_empty() {
                    None
                } else {
                    Some(protect_password(&e.password)?)
                };
                changed = true;
            }
            if changed {
                s.set_credential_settings(id, &settings)?;
            }
            Ok(changed)
        },
    )
}
