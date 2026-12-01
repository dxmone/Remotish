//! Lokal miljö i en SQLite-fil.
//!
//! Tabellerna har samma form som Rockets SQL Server-schema (`Items`, `ItemProperties`,
//! `ItemPropertiesUsage`), så att en lokal miljö kan föras över till en Rocket-databas utan
//! omvandling. Ändringar tillämpas från [`Snapshot`]s ändringslogg i en transaktion.

use remotish_core::{Change, Item, NodeType, PropertyBlock, Snapshot};
use rusqlite::{Connection, OptionalExtension, params};
use std::path::Path;
use uuid::Uuid;

#[derive(Debug, thiserror::Error)]
pub enum LocalError {
    #[error("SQLite: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("filen har schemaversion {0}, som är nyare än den här versionen av Remotish stöder")]
    TooNew(i64),
}

pub type Result<T> = std::result::Result<T, LocalError>;

const SCHEMA_VERSION: i64 = 1;

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS Items (
    ItemId       BLOB NOT NULL,
    ParentItemId BLOB NOT NULL,
    UserId       BLOB NOT NULL,
    NodeTypeId   BLOB NOT NULL,
    Text         TEXT NOT NULL,
    Description  TEXT,
    ImageId      BLOB,
    ExternalId   TEXT,
    Private      INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (ItemId, UserId)
);
CREATE INDEX IF NOT EXISTS IX_Items_Parent ON Items (ParentItemId, UserId);
CREATE TABLE IF NOT EXISTS ItemProperties (
    ItemId         BLOB NOT NULL,
    UserId         BLOB NOT NULL,
    RolePropertyId BLOB NOT NULL,
    Data           TEXT NOT NULL,
    PRIMARY KEY (ItemId, UserId, RolePropertyId)
);
CREATE TABLE IF NOT EXISTS ItemPropertiesUsage (
    ItemId         BLOB NOT NULL,
    UserId         BLOB NOT NULL,
    RolePropertyId BLOB NOT NULL,
    Usage          INTEGER NOT NULL,
    PRIMARY KEY (ItemId, UserId, RolePropertyId)
);
CREATE TABLE IF NOT EXISTS ItemRoles (
    ItemId BLOB NOT NULL,
    RoleId BLOB NOT NULL,
    PRIMARY KEY (ItemId, RoleId)
);
";

pub struct LocalStore {
    conn: Connection,
}

impl LocalStore {
    /// Öppnar eller skapar en miljöfil. En ny fil får standardrotmapparna.
    pub fn open(path: &Path) -> Result<Self> {
        let conn = Connection::open(path)?;
        Self::init(conn)
    }

    /// Miljö i minnet (för tester).
    pub fn in_memory() -> Result<Self> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(conn: Connection) -> Result<Self> {
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        let version: i64 = conn.pragma_query_value(None, "user_version", |r| r.get(0))?;
        if version > SCHEMA_VERSION {
            return Err(LocalError::TooNew(version));
        }
        conn.execute_batch(SCHEMA)?;
        conn.pragma_update(None, "user_version", SCHEMA_VERSION)?;
        let mut store = Self { conn };
        let empty: bool = store.conn.query_row("SELECT NOT EXISTS (SELECT 1 FROM Items)", [], |r| r.get(0))?;
        if empty {
            let mut roots = Snapshot::with_rocket_roots();
            store.apply(&roots.take_changes())?;
        }
        Ok(store)
    }

    pub fn load(&self) -> Result<Snapshot> {
        let mut stmt = self.conn.prepare(
            "SELECT ItemId, ParentItemId, UserId, NodeTypeId, Text, Description, ImageId, ExternalId, Private FROM Items",
        )?;
        let items = stmt
            .query_map([], |r| {
                Ok(Item {
                    id: r.get(0)?,
                    parent_id: r.get(1)?,
                    user_id: r.get(2)?,
                    node_type: NodeType::from_guid(r.get(3)?),
                    text: r.get(4)?,
                    description: r.get(5)?,
                    image_id: r.get(6)?,
                    external_id: r.get(7)?,
                    private: r.get(8)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let mut stmt = self.conn.prepare("SELECT ItemId, UserId, RolePropertyId, Data FROM ItemProperties")?;
        let properties = stmt
            .query_map([], |r| {
                Ok(PropertyBlock { item_id: r.get(0)?, user_id: r.get(1)?, role_property_id: r.get(2)?, data: r.get(3)? })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let mut stmt = self.conn.prepare("SELECT ItemId, UserId, RolePropertyId, Usage FROM ItemPropertiesUsage")?;
        let usage = stmt
            .query_map([], |r| Ok(remotish_core::UsageRow { item_id: r.get(0)?, user_id: r.get(1)?, role_property_id: r.get(2)?, usage: r.get(3)? }))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let mut stmt = self.conn.prepare("SELECT ItemId, RoleId FROM ItemRoles")?;
        let roles = stmt
            .query_map([], |r| Ok(remotish_core::ItemRole { item_id: r.get(0)?, role_id: r.get(1)? }))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let mut snapshot = Snapshot { items, properties, usage, roles, ..Default::default() };
        snapshot.refresh_summaries();
        Ok(snapshot)
    }

    /// Tillämpar ändringar i en transaktion. Antingen sparas alla eller ingen.
    pub fn apply(&mut self, changes: &[Change]) -> Result<()> {
        let tx = self.conn.transaction()?;
        for change in changes {
            match change {
                Change::UpsertItem(i) => {
                    tx.execute(
                        "INSERT INTO Items (ItemId, ParentItemId, UserId, NodeTypeId, Text, Description, ImageId, ExternalId, Private)
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
                         ON CONFLICT (ItemId, UserId) DO UPDATE SET ParentItemId = ?2, NodeTypeId = ?4, Text = ?5,
                           Description = ?6, ImageId = ?7, ExternalId = ?8, Private = ?9",
                        params![i.id, i.parent_id, i.user_id, i.node_type.guid(), i.text, i.description, i.image_id, i.external_id, i.private],
                    )?;
                }
                Change::DeleteItem { id, user_id } => {
                    tx.execute("DELETE FROM Items WHERE ItemId = ?1 AND UserId = ?2", params![id, user_id])?;
                    // Rollerna försvinner med objektet.
                    tx.execute("DELETE FROM ItemRoles WHERE ItemId = ?1 AND NOT EXISTS (SELECT 1 FROM Items WHERE ItemId = ?1)", params![id])?;
                }
                Change::AddRole(r) => {
                    tx.execute("INSERT OR IGNORE INTO ItemRoles (ItemId, RoleId) VALUES (?1, ?2)", params![r.item_id, r.role_id])?;
                }
                Change::RemoveRole(r) => {
                    tx.execute("DELETE FROM ItemRoles WHERE ItemId = ?1 AND RoleId = ?2", params![r.item_id, r.role_id])?;
                }
                Change::UpsertProperty(p) => {
                    tx.execute(
                        "INSERT INTO ItemProperties (ItemId, UserId, RolePropertyId, Data) VALUES (?1, ?2, ?3, ?4)
                         ON CONFLICT (ItemId, UserId, RolePropertyId) DO UPDATE SET Data = ?4",
                        params![p.item_id, p.user_id, p.role_property_id, p.data],
                    )?;
                }
                Change::ChangeItemUser { id, from, to } => {
                    tx.execute("UPDATE Items SET UserId = ?3 WHERE ItemId = ?1 AND UserId = ?2", params![id, from, to])?;
                }
                Change::UpsertUsage(u) => {
                    tx.execute(
                        "INSERT INTO ItemPropertiesUsage (ItemId, UserId, RolePropertyId, Usage) VALUES (?1, ?2, ?3, ?4)
                         ON CONFLICT (ItemId, UserId, RolePropertyId) DO UPDATE SET Usage = ?4",
                        params![u.item_id, u.user_id, u.role_property_id, u.usage],
                    )?;
                }
                Change::DeleteUsage { item_id, user_id, role_property_id } => {
                    tx.execute(
                        "DELETE FROM ItemPropertiesUsage WHERE ItemId = ?1 AND UserId = ?2 AND RolePropertyId = ?3",
                        params![item_id, user_id, role_property_id],
                    )?;
                }
                Change::DeleteProperty { item_id, user_id, role_property_id } => {
                    tx.execute("DELETE FROM ItemProperties WHERE ItemId = ?1 AND UserId = ?2 AND RolePropertyId = ?3", params![item_id, user_id, role_property_id])?;
                }
                Change::DeleteProperties { item_id } => {
                    tx.execute("DELETE FROM ItemProperties WHERE ItemId = ?1", params![item_id])?;
                    tx.execute("DELETE FROM ItemPropertiesUsage WHERE ItemId = ?1", params![item_id])?;
                }
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Sparar alla väntande ändringar i en snapshot.
    pub fn save(&mut self, snapshot: &mut Snapshot) -> Result<usize> {
        let changes = snapshot.take_changes();
        if let Err(e) = self.apply(&changes) {
            // Lägg tillbaka ändringarna så att inget går förlorat.
            let mut restored = changes;
            restored.append(&mut snapshot.changes);
            snapshot.changes = restored;
            return Err(e);
        }
        Ok(changes.len())
    }

    pub fn item_count(&self) -> Result<i64> {
        Ok(self.conn.query_row("SELECT COUNT(*) FROM Items", [], |r| r.get(0))?)
    }

    pub fn has_item(&self, id: Uuid) -> Result<bool> {
        Ok(self.conn.query_row("SELECT 1 FROM Items WHERE ItemId = ?1", [id], |_| Ok(())).optional()?.is_some())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use remotish_core::settings::{CredentialSettings, PortForward};
    use remotish_core::{ConnectionSettings, Protocol, ids};

    #[test]
    fn new_environment_has_root_folders() {
        let store = LocalStore::in_memory().unwrap();
        let snap = store.load().unwrap();
        assert_eq!(snap.items.len(), 6);
        let tree = snap.tree(Uuid::nil());
        assert_eq!(tree.roots.len(), 6);
    }

    #[test]
    fn persists_crud_across_reopen() {
        let path = std::env::temp_dir().join(format!("remotish-{}.db", Uuid::new_v4()));
        let (conn_id, folder_id, cred_id);
        {
            let mut store = LocalStore::open(&path).unwrap();
            let mut snap = store.load().unwrap();
            folder_id = snap.add_folder(ids::ROOT_CONNECTIONS, "Servrar").unwrap();
            cred_id = snap
                .add_credential(ids::ROOT_CREDENTIALS, "Admin", &CredentialSettings { username: "adm".into(), ..Default::default() })
                .unwrap();
            let settings = ConnectionSettings {
                protocol: Protocol::Ssh,
                host: "srv01".into(),
                port: Some(2222),
                credential_id: Some(cred_id),
                port_forwards: vec![PortForward::Local { bind_port: 8080, host: "localhost".into(), port: 80 }],
                ..Default::default()
            };
            conn_id = snap.add_connection(folder_id, "srv01", &settings).unwrap();
            let gone = snap.add_connection(folder_id, "tillfällig", &settings).unwrap();
            snap.rename(conn_id, "srv01-prod").unwrap();
            snap.delete(gone).unwrap();
            store.save(&mut snap).unwrap();
            assert!(snap.changes.is_empty());
        }
        let store = LocalStore::open(&path).unwrap();
        let snap = store.load().unwrap();
        assert_eq!(snap.item(conn_id).unwrap().text, "srv01-prod");
        assert_eq!(snap.item(conn_id).unwrap().parent_id, folder_id);
        let s = snap.connection_settings(conn_id).unwrap();
        assert_eq!((s.host.as_str(), s.port, s.credential_id), ("srv01", Some(2222), Some(cred_id)));
        assert_eq!(s.port_forwards.len(), 1);
        assert_eq!(snap.summaries[&conn_id].host.as_deref(), Some("srv01"));
        assert_eq!(snap.items.len(), 6 + 3);
        drop(store);
        for ext in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("{}{ext}", path.display()));
        }
    }

    /// Arv av block: användningsraden och mappens block sparas och läses tillbaka.
    #[test]
    fn usage_rows_and_inheritance_persist() {
        use remotish_core::{PropertyUsage, Section};
        let mut store = LocalStore::in_memory().unwrap();
        let mut snap = store.load().unwrap();
        let folder = snap.add_folder(ids::ROOT_CONNECTIONS, "Mapp").unwrap();
        let f = ConnectionSettings { logon_actions: vec![(String::new(), "echo MAPP".into())], ..Default::default() };
        snap.set_connection_settings(folder, &f).unwrap();
        let c = snap.add_connection(folder, "c", &ConnectionSettings { protocol: Protocol::LocalShell, host: "localhost".into(), ..Default::default() }).unwrap();
        let role = Section::Protocol.usage_role(Protocol::LocalShell);
        snap.set_usage(c, role, Uuid::nil(), Some(PropertyUsage::Inherit)).unwrap();
        store.save(&mut snap).unwrap();
        let back = store.load().unwrap();
        assert_eq!(back.usage.len(), 1);
        assert_eq!(back.effective_connection(c, Uuid::nil()).unwrap().settings.logon_actions[0].1, "echo MAPP");
        let mut back = back;
        back.set_usage(c, role, Uuid::nil(), None).unwrap();
        assert!(back.remove_block(folder, remotish_core::settings::REMOTISH_CONNECTION_BLOCK, Uuid::nil()));
        store.save(&mut back).unwrap();
        let again = store.load().unwrap();
        assert!(again.usage.is_empty());
        assert!(again.connection_settings(folder).is_none());
    }

    #[test]
    fn failed_save_keeps_changes() {
        let mut store = LocalStore::in_memory().unwrap();
        let mut snap = store.load().unwrap();
        snap.add_folder(ids::ROOT_CONNECTIONS, "A").unwrap();
        store.conn.execute_batch("DROP TABLE Items").unwrap();
        assert!(store.save(&mut snap).is_err());
        assert_eq!(snap.changes.len(), 1);
    }
}
