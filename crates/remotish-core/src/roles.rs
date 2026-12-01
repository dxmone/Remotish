//! Objektens roller (tabellen `ItemRoles` med `ItemId` och `RoleId`, procedurerna
//! `BaseItemRolesAdd`/`BaseItemRolesGet`/`BaseItemRolesRemove`; i filmiljön listan `RoleIds` på
//! objektet):
//!
//! * **Egenskapsdialogen**: en roll som läggs till ger rollens egenskapssidor (standardvärden); när
//!   dialogen sparas skrivs nya roller med `BaseItemRolesAdd`, borttagna (utom `NodeRoleIds.General`)
//!   med `BaseItemRolesRemove`, nya och ändrade block med `PropertiesSet` och block vars sida
//!   försvunnit (rollen togs bort) med `PropertiesRemove`. En ny synkmapp blir alltså mappens rad,
//!   rollens rad och rollens block med standardvärdena och det användaren fyllt i.
//! * **Lägga till/ta bort en roll** ändrar objektets `RoleIds`, anropar proceduren, lägger en rad i
//!   Ångra och i ändringsloggen ("BaseRolesAdded"/"BaseRolesRemoved", `[namn, roll]`).
//! * **`BaseItemRemove`** tar bort objektets roller tillsammans med objektet.

use crate::rocket_sync::{blocks, roles as ids};
use crate::{Change, Error, ItemRole, Result, Snapshot};
use uuid::Uuid;

/// Rollen `NodeRoleIds.General` (tas aldrig bort av egenskapsdialogen).
pub const GENERAL: Uuid = uuid::uuid!("9D35FFDE-2109-471A-B555-2AB9A9C6B750");

/// En roll som Remotish känner till: rollens engelska namn i det kompatibla formatet och rollens
/// block på mappen (sidor som visas på mappen själv).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RoleInfo {
    pub id: Uuid,
    /// Rollens engelska namn i det kompatibla formatet.
    pub rocket_name: &'static str,
    /// Svenska namnet i Remotish.
    pub name: &'static str,
    /// Typen i Remotish webbvy ("ad", "csv", "vmware", "hyperV").
    pub kind: &'static str,
    /// Blocken som rollen ger mappen.
    pub blocks: &'static [Uuid],
}

/// Synkrollerna, i menyordning.
pub const SYNC_ROLES: [RoleInfo; 4] = [
    RoleInfo { id: ids::SYNC_ACTIVE_DIRECTORY, rocket_name: "Active Directory", name: "Active Directory-synk", kind: "ad", blocks: &[blocks::SYNC_FOLDER_ACTIVE_DIRECTORY] },
    RoleInfo { id: ids::SYNC_CSV, rocket_name: "Csv file", name: "CSV-synk", kind: "csv", blocks: &[blocks::SYNC_FOLDER_CSV] },
    RoleInfo { id: ids::VIRTUALIZATION_VMWARE, rocket_name: "VMware", name: "VMware-synk", kind: "vmware", blocks: &[blocks::VMWARE_FOLDER_SYNC, blocks::VMWARE_FOLDER_ACCESS] },
    RoleInfo { id: ids::VIRTUALIZATION_HYPERV, rocket_name: "HyperV", name: "Hyper-V-synk", kind: "hyperV", blocks: &[blocks::HYPERV_FOLDER_SYNC] },
];

/// Rollen med id `id`, om Remotish känner till den.
pub fn info(id: Uuid) -> Option<&'static RoleInfo> {
    SYNC_ROLES.iter().find(|r| r.id == id)
}

/// Rollen med webbvyns typ ("ad", "csv", "vmware", "hyperV").
pub fn by_kind(kind: &str) -> Option<&'static RoleInfo> {
    SYNC_ROLES.iter().find(|r| r.kind.eq_ignore_ascii_case(kind))
}

impl Snapshot {
    /// Objektets roller (`BaseItemRolesGet`), i den ordning de lades till.
    pub fn roles_of(&self, item: Uuid) -> Vec<Uuid> {
        self.roles.iter().filter(|r| r.item_id == item).map(|r| r.role_id).collect()
    }

    pub fn has_role(&self, item: Uuid, role: Uuid) -> bool {
        self.roles.iter().any(|r| r.item_id == item && r.role_id == role)
    }

    /// Lägger till en roll (`BaseItemRolesAdd`; finns den redan händer inget).
    pub fn add_role(&mut self, item: Uuid, role: Uuid) -> Result<bool> {
        if self.item(item).is_none() {
            return Err(Error::Invalid("objektet finns inte".into()));
        }
        if self.has_role(item, role) {
            return Ok(false);
        }
        self.record(Change::AddRole(ItemRole { item_id: item, role_id: role }));
        Ok(true)
    }

    /// Tar bort en roll och, som egenskapsdialogen, rollens block på objektet
    /// (`BaseItemRolesRemove` + `PropertiesRemove`). `General` tas aldrig bort.
    pub fn remove_role(&mut self, item: Uuid, role: Uuid) -> Result<bool> {
        if role == GENERAL || !self.has_role(item, role) {
            return Ok(false);
        }
        self.record(Change::RemoveRole(ItemRole { item_id: item, role_id: role }));
        for block in info(role).map(|r| r.blocks).unwrap_or_default() {
            let rows: Vec<Uuid> = self.properties.iter().filter(|p| p.item_id == item && p.role_property_id == *block).map(|p| p.user_id).collect();
            for user_id in rows {
                self.record(Change::DeleteProperty { item_id: item, user_id, role_property_id: *block });
            }
        }
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ids::ROOT_CONNECTIONS;

    /// Roller läggs till en gång, tas bort med sina block och försvinner med objektet (`BaseItemRemove`).
    #[test]
    fn roles_add_remove() {
        let mut s = Snapshot::with_rocket_roots();
        let f = s.add_folder(ROOT_CONNECTIONS, "Synk").unwrap();
        s.take_changes();
        assert!(s.add_role(f, ids::SYNC_CSV).unwrap());
        assert!(!s.add_role(f, ids::SYNC_CSV).unwrap(), "BaseItemRolesAdd lägger inte till dubbletter");
        assert_eq!(s.roles_of(f), vec![ids::SYNC_CSV]);
        s.record(Change::UpsertProperty(crate::PropertyBlock { item_id: f, user_id: Uuid::nil(), role_property_id: blocks::SYNC_FOLDER_CSV, data: "x".into() }));
        assert_eq!(s.take_changes().len(), 2);
        assert!(s.remove_role(f, ids::SYNC_CSV).unwrap());
        assert!(s.properties.iter().all(|p| p.item_id != f), "rollens block tas bort");
        let ch = s.take_changes();
        assert!(matches!(ch[0], Change::RemoveRole(r) if r.role_id == ids::SYNC_CSV));
        assert!(matches!(ch[1], Change::DeleteProperty { role_property_id, .. } if role_property_id == blocks::SYNC_FOLDER_CSV));
        assert!(!s.remove_role(f, GENERAL).unwrap());
        s.add_role(f, ids::SYNC_ACTIVE_DIRECTORY).unwrap();
        s.delete(f).unwrap();
        assert!(s.roles.is_empty(), "rollerna försvinner med objektet");
        assert_eq!(by_kind("hyperv").unwrap().id, ids::VIRTUALIZATION_HYPERV);
        assert_eq!(info(ids::VIRTUALIZATION_VMWARE).unwrap().blocks.len(), 2);
    }
}
