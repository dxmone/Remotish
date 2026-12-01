//! Ångra den senaste ändringen i miljön:
//!
//! * Varje skrivning (objekt, block, användning, roller, ordning) lägger **en** post i listan med
//!   åtgärd (Add 0/Update 1/Remove 2), vilken tabell raden gäller (`Items`, `ItemProperties`,
//!   `ItemPropertiesUsages`, `ItemRoles`) och de ändringar som återställer raden. Listan har ingen
//!   övre gräns.
//! * Ångra tar den senaste posten: ett tillagt objekt tas bort, ett ändrat eller borttaget objekt
//!   återställs med sina roller; block och användning likaså; en tillagd roll tas bort och en
//!   borttagen läggs tillbaka. Är listan tom visas ett meddelande om det ([`EMPTY`]).
//! * Listan finns bara i minnet och gäller sessionen.
//!
//! Posterna byggs av Remotish ändringar ([`Change`]): en post per tabellrad. Ett borttaget objekt
//! är en rad i `Items`; posten återställer objektet med dess block, användning och roller.

use crate::{Change, Item, ItemRole, PropertyBlock, Snapshot, UsageRow};
use uuid::Uuid;

/// `ChangeDestinationTypes` för en post.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Destination {
    Items,
    ItemProperties,
    ItemPropertiesUsages,
    ItemRoles,
}

/// En post i Ångra-listan.
#[derive(Debug, Clone, PartialEq)]
pub struct UndoEntry {
    pub destination: Destination,
    /// Objektet raden gäller.
    pub item_id: Uuid,
    /// `ChangeAction`: Add 0, Update 1, Remove 2.
    pub action: u8,
    /// Ändringarna som återställer raden.
    pub inverse: Vec<Change>,
}

impl UndoEntry {
    /// Meddelandet efter Ångra (fasta texter för roller; övrigt beskrivs med objektets namn).
    pub fn message(&self, name: &str) -> String {
        match (self.destination, self.action) {
            (Destination::ItemRoles, 0) => "Tog bort den senast tillagda rollen".into(),
            (Destination::ItemRoles, _) => "La tillbaka den senast borttagna rollen".into(),
            (Destination::Items, 0) => format!("Tog bort ”{name}”"),
            (Destination::Items, 2) => format!("Återställde ”{name}”"),
            (Destination::Items, _) => format!("Återställde ändringen av ”{name}”"),
            (Destination::ItemProperties, _) => format!("Återställde egenskaperna för ”{name}”"),
            (Destination::ItemPropertiesUsages, _) => format!("Återställde användningen för ”{name}”"),
        }
    }
}

/// Posterna för `changes` givet läget `before`, i den ordning ändringarna gjordes (en post per
/// tabellrad). Borttagningen av ett objekts block (`DeleteProperties`) hör till objektets rad, och ett
/// ägarbyte (`ChangeItemUser`) till den följande raden för objektet.
pub fn entries(before: &Snapshot, changes: &[Change]) -> Vec<UndoEntry> {
    let mut work = Work { items: before.items.clone(), properties: before.properties.clone(), usage: before.usage.clone(), roles: before.roles.clone() };
    let mut out: Vec<UndoEntry> = Vec::new();
    // Block som tagits bort tillsammans med objektet, återställs med objektets rad.
    let mut pending: Vec<(Uuid, Vec<Change>)> = Vec::new();
    let mut owner: Vec<(Uuid, Vec<Change>)> = Vec::new();
    for (i, c) in changes.iter().enumerate() {
        let mut inv = work.inverse_of(c);
        work.apply(c);
        match c {
            Change::DeleteProperties { item_id } if changes[i + 1..].iter().any(|n| matches!(n, Change::DeleteItem { id, .. } if id == item_id)) => {
                pending.push((*item_id, inv));
                continue;
            }
            Change::ChangeItemUser { id, .. } => {
                owner.push((*id, inv));
                continue;
            }
            _ => {}
        }
        let item = target(c);
        if let Some(pos) = owner.iter().position(|(id, _)| *id == item) {
            let (_, o) = owner.remove(pos);
            inv.extend(o);
        }
        if matches!(c, Change::DeleteItem { .. })
            && let Some(pos) = pending.iter().position(|(id, _)| *id == item)
        {
            let (_, props) = pending.remove(pos);
            inv.extend(props);
        }
        if inv.is_empty() {
            continue;
        }
        let (destination, action) = kind(c, &inv);
        out.push(UndoEntry { destination, item_id: item, action, inverse: inv });
    }
    for (item, inv) in pending.into_iter().chain(owner) {
        if !inv.is_empty() {
            out.push(UndoEntry { destination: Destination::ItemProperties, item_id: item, action: 2, inverse: inv });
        }
    }
    out
}

/// Alla ändringar som återställer läget före `changes` (i ordning att tillämpa).
pub fn inverse(before: &Snapshot, changes: &[Change]) -> Vec<Change> {
    entries(before, changes).into_iter().rev().flat_map(|e| e.inverse).collect()
}

fn target(c: &Change) -> Uuid {
    match c {
        Change::UpsertItem(i) => i.id,
        Change::DeleteItem { id, .. } | Change::ChangeItemUser { id, .. } => *id,
        Change::UpsertProperty(p) => p.item_id,
        Change::DeleteProperty { item_id, .. } | Change::DeleteProperties { item_id } | Change::DeleteUsage { item_id, .. } => *item_id,
        Change::UpsertUsage(u) => u.item_id,
        Change::AddRole(r) | Change::RemoveRole(r) => r.item_id,
    }
}

fn kind(c: &Change, inv: &[Change]) -> (Destination, u8) {
    let added = |f: &dyn Fn(&Change) -> bool| inv.iter().any(f);
    match c {
        Change::UpsertItem(_) => (Destination::Items, if added(&|x| matches!(x, Change::DeleteItem { .. })) { 0 } else { 1 }),
        Change::DeleteItem { .. } | Change::ChangeItemUser { .. } => (Destination::Items, 2),
        Change::UpsertProperty(_) => (Destination::ItemProperties, if added(&|x| matches!(x, Change::DeleteProperty { .. })) { 0 } else { 1 }),
        Change::DeleteProperty { .. } | Change::DeleteProperties { .. } => (Destination::ItemProperties, 2),
        Change::UpsertUsage(_) => (Destination::ItemPropertiesUsages, if added(&|x| matches!(x, Change::DeleteUsage { .. })) { 0 } else { 1 }),
        Change::DeleteUsage { .. } => (Destination::ItemPropertiesUsages, 2),
        Change::AddRole(_) => (Destination::ItemRoles, 0),
        Change::RemoveRole(_) => (Destination::ItemRoles, 2),
    }
}

struct Work {
    items: Vec<Item>,
    properties: Vec<PropertyBlock>,
    usage: Vec<UsageRow>,
    roles: Vec<ItemRole>,
}

impl Work {
    fn item(&self, id: Uuid, user: Uuid) -> Option<&Item> {
        self.items.iter().find(|i| i.id == id && i.user_id == user)
    }

    fn property(&self, item: Uuid, user: Uuid, role: Uuid) -> Option<&PropertyBlock> {
        self.properties.iter().find(|p| p.item_id == item && p.user_id == user && p.role_property_id == role)
    }

    fn usage_row(&self, item: Uuid, user: Uuid, role: Uuid) -> Option<&UsageRow> {
        self.usage.iter().find(|u| u.item_id == item && u.user_id == user && u.role_property_id == role)
    }

    fn inverse_of(&self, c: &Change) -> Vec<Change> {
        match c {
            Change::UpsertItem(i) => match self.item(i.id, i.user_id) {
                Some(old) if old == i => Vec::new(),
                Some(old) => vec![Change::UpsertItem(old.clone())],
                None => vec![Change::DeleteItem { id: i.id, user_id: i.user_id }],
            },
            // `BaseItemSet` med objektets `RoleIds` (rollerna försvinner med `BaseItemRemove`).
            Change::DeleteItem { id, user_id } => match self.item(*id, *user_id) {
                Some(old) => {
                    let mut v = vec![Change::UpsertItem(old.clone())];
                    if !self.items.iter().any(|x| x.id == *id && x.user_id != *user_id) {
                        v.extend(self.roles.iter().filter(|r| r.item_id == *id).copied().map(Change::AddRole));
                    }
                    v
                }
                None => Vec::new(),
            },
            Change::UpsertProperty(p) => match self.property(p.item_id, p.user_id, p.role_property_id) {
                Some(old) if old == p => Vec::new(),
                Some(old) => vec![Change::UpsertProperty(old.clone())],
                None => vec![Change::DeleteProperty { item_id: p.item_id, user_id: p.user_id, role_property_id: p.role_property_id }],
            },
            Change::DeleteProperty { item_id, user_id, role_property_id } => {
                self.property(*item_id, *user_id, *role_property_id).map(|old| vec![Change::UpsertProperty(old.clone())]).unwrap_or_default()
            }
            Change::DeleteProperties { item_id } => {
                let mut v: Vec<Change> = self.properties.iter().filter(|p| p.item_id == *item_id).cloned().map(Change::UpsertProperty).collect();
                v.extend(self.usage.iter().filter(|u| u.item_id == *item_id).cloned().map(Change::UpsertUsage));
                v
            }
            Change::ChangeItemUser { id, from, to } => vec![Change::ChangeItemUser { id: *id, from: *to, to: *from }],
            Change::UpsertUsage(u) => match self.usage_row(u.item_id, u.user_id, u.role_property_id) {
                Some(old) if old == u => Vec::new(),
                Some(old) => vec![Change::UpsertUsage(old.clone())],
                None => vec![Change::DeleteUsage { item_id: u.item_id, user_id: u.user_id, role_property_id: u.role_property_id }],
            },
            Change::DeleteUsage { item_id, user_id, role_property_id } => {
                self.usage_row(*item_id, *user_id, *role_property_id).map(|old| vec![Change::UpsertUsage(old.clone())]).unwrap_or_default()
            }
            Change::AddRole(r) => {
                if self.roles.contains(r) {
                    Vec::new()
                } else {
                    vec![Change::RemoveRole(*r)]
                }
            }
            Change::RemoveRole(r) => {
                if self.roles.contains(r) {
                    vec![Change::AddRole(*r)]
                } else {
                    Vec::new()
                }
            }
        }
    }

    fn apply(&mut self, c: &Change) {
        let mut s = Snapshot {
            items: std::mem::take(&mut self.items),
            properties: std::mem::take(&mut self.properties),
            usage: std::mem::take(&mut self.usage),
            roles: std::mem::take(&mut self.roles),
            ..Default::default()
        };
        s.apply_change(c);
        self.items = s.items;
        self.properties = s.properties;
        self.usage = s.usage;
        self.roles = s.roles;
    }
}

/// Ångra-listan för en session (ingen övre gräns): senaste sist.
#[derive(Debug, Default)]
pub struct UndoStack {
    entries: Vec<UndoEntry>,
}

/// Meddelandet när listan är tom.
pub const EMPTY: &str = "Ingen ångra-åtgärd i kön.";

impl UndoStack {
    /// Lägger till posterna för en sparning (en per rad).
    pub fn push_all(&mut self, entries: Vec<UndoEntry>) {
        self.entries.extend(entries.into_iter().filter(|e| !e.inverse.is_empty()));
    }

    /// Tar ut den senaste posten.
    pub fn pop(&mut self) -> Option<UndoEntry> {
        self.entries.pop()
    }

    pub fn peek(&self) -> Option<&UndoEntry> {
        self.entries.last()
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn clear(&mut self) {
        self.entries.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::ConnectionSettings;
    use crate::{NodeType, ids};

    fn env() -> Snapshot {
        let mut s = Snapshot::with_rocket_roots();
        s.take_changes();
        s
    }

    /// Ångrar en rad i taget (senaste först).
    fn undo_one(s: &mut Snapshot, stack: &mut UndoStack) -> UndoEntry {
        let e = stack.pop().expect("en post");
        for c in e.inverse.clone() {
            s.record(c);
        }
        s.take_changes();
        e
    }

    fn save(s: &mut Snapshot, stack: &mut UndoStack, before: &Snapshot) {
        let ch = s.take_changes();
        stack.push_all(entries(before, &ch));
    }

    /// En post per tabellrad: ny anslutning = objektet + blocken; borttagen mapp kommer tillbaka mappen
    /// först (innehållet togs bort först); roller ångras en i taget.
    #[test]
    fn one_row_per_undo() {
        let mut s = env();
        let mut st = UndoStack::default();
        let before = s.clone();
        let f = s.add_folder(ids::ROOT_CONNECTIONS, "Drift").unwrap();
        save(&mut s, &mut st, &before);
        assert_eq!(st.len(), 1);
        let e = undo_one(&mut s, &mut st);
        assert_eq!((e.destination, e.action), (Destination::Items, 0));
        assert!(s.item(f).is_none(), "Ångra tar bort det nya objektet (BaseItemRemove)");
        assert!(st.is_empty());

        let f = s.add_folder(ids::ROOT_CONNECTIONS, "Drift").unwrap();
        let c = s.add_connection(f, "srv", &ConnectionSettings { host: "srv".into(), ..Default::default() }).unwrap();
        s.take_changes();
        let before = s.clone();
        s.rename(c, "srv2").unwrap();
        save(&mut s, &mut st, &before);
        let e = undo_one(&mut s, &mut st);
        assert_eq!((e.destination, e.action), (Destination::Items, 1));
        assert_eq!(s.item(c).unwrap().text, "srv");

        let before = s.clone();
        s.delete(f).unwrap();
        save(&mut s, &mut st, &before);
        assert_eq!(st.len(), 2, "två rader i Items");
        undo_one(&mut s, &mut st);
        assert_eq!(s.item(f).unwrap().node_type, NodeType::FolderConnections, "mappen först");
        assert!(s.item(c).is_none());
        undo_one(&mut s, &mut st);
        assert_eq!(s.connection_settings(c).unwrap().host, "srv", "egenskaperna kommer tillbaka med objektet");

        let before = s.clone();
        s.add_role(f, crate::rocket_sync::roles::SYNC_CSV).unwrap();
        s.add_role(f, crate::rocket_sync::roles::SYNC_ACTIVE_DIRECTORY).unwrap();
        save(&mut s, &mut st, &before);
        let e = undo_one(&mut s, &mut st);
        assert_eq!((e.destination, e.action), (Destination::ItemRoles, 0));
        assert_eq!(e.message(""), "Tog bort den senast tillagda rollen");
        assert_eq!(s.roles_of(f), vec![crate::rocket_sync::roles::SYNC_CSV], "en roll i taget");

        let before = s.clone();
        s.delete(f).unwrap();
        save(&mut s, &mut st, &before);
        undo_one(&mut s, &mut st);
        assert_eq!(s.roles_of(f), vec![crate::rocket_sync::roles::SYNC_CSV], "rollerna kommer tillbaka med objektet (RoleIds)");
        assert!(!st.is_empty());
        st.clear();
        assert!(st.pop().is_none());
    }

    /// `inverse` återställer hela sparningen (används när en sparning ska backas).
    #[test]
    fn inverse_restores_everything() {
        let mut s = env();
        let f = s.add_folder(ids::ROOT_CONNECTIONS, "Drift").unwrap();
        s.add_connection(f, "a", &ConnectionSettings::default()).unwrap();
        s.take_changes();
        let before = s.clone();
        s.delete(f).unwrap();
        let ch = s.take_changes();
        for c in inverse(&before, &ch) {
            s.record(c);
        }
        assert_eq!(s.items.len(), before.items.len());
        assert_eq!(s.properties.len(), before.properties.len());
    }
}
