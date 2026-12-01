//! Ändringar i en miljö.
//!
//! Alla redigeringar görs via metoderna här. De uppdaterar [`Snapshot`] i minnet och lägger
//! samtidigt en [`Change`] i ändringsloggen, som lagringen sedan tillämpar
//! (lokal SQLite-fil, filmiljö eller miljötabeller på SQL Server).

use crate::settings::{ConnectionSettings, CredentialSettings, REMOTISH_CONNECTION_BLOCK, REMOTISH_CREDENTIAL_BLOCK};
use crate::{Error, Item, NodeType, PropertyBlock, Result, Snapshot};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Change {
    UpsertItem(Item),
    DeleteItem { id: Uuid, user_id: Uuid },
    UpsertProperty(PropertyBlock),
    DeleteProperties { item_id: Uuid },
    /// Objektets ägare (`Items.UserId`) byts, t.ex. när ett privat objekt görs delat. Följs av en
    /// `UpsertItem` med de nya värdena. Lagringar som nycklar objekt på `ItemId` (proceduren
    /// `BaseItemSet`, filmiljön) behöver inte göra något.
    ChangeItemUser { id: Uuid, from: Uuid, to: Uuid },
    /// En rad i `ItemPropertiesUsage` (proceduren `PropertiesUsageSet`).
    UpsertUsage(crate::UsageRow),
    /// Proceduren `PropertiesUsageRemove`.
    DeleteUsage { item_id: Uuid, user_id: Uuid, role_property_id: Uuid },
    /// Ett enskilt block för en användare (proceduren `PropertiesRemove`).
    DeleteProperty { item_id: Uuid, user_id: Uuid, role_property_id: Uuid },
    /// En roll på objektet (proceduren `BaseItemRolesAdd`).
    AddRole(crate::ItemRole),
    /// Proceduren `BaseItemRolesRemove`.
    RemoveRole(crate::ItemRole),
}

impl Snapshot {
    fn find(&self, id: Uuid) -> Option<&Item> {
        self.items.iter().find(|i| i.id == id && i.user_id.is_nil()).or_else(|| self.items.iter().find(|i| i.id == id))
    }

    pub fn item(&self, id: Uuid) -> Option<&Item> {
        self.find(id)
    }

    pub(crate) fn upsert_item(&mut self, item: Item) {
        match self.items.iter_mut().find(|i| i.id == item.id && i.user_id == item.user_id) {
            Some(existing) => *existing = item.clone(),
            None => self.items.push(item.clone()),
        }
        self.changes.push(Change::UpsertItem(item));
    }

    fn upsert_property(&mut self, block: PropertyBlock) {
        match self
            .properties
            .iter_mut()
            .find(|p| p.item_id == block.item_id && p.user_id == block.user_id && p.role_property_id == block.role_property_id)
        {
            Some(existing) => *existing = block.clone(),
            None => self.properties.push(block.clone()),
        }
        self.changes.push(Change::UpsertProperty(block));
    }

    /// Gör ett objekt privat för `owner` eller delat (`private == false`, ägaren blir nil), som formatet
    /// lagrar det (`UserId` = ägaren för privata objekt, annars nil). Ett objekt som ännu inte sparats får sin
    /// väntande ändring omskriven; ett sparat får ett ägarbyte följt av en uppdatering.
    pub fn set_item_private(&mut self, id: Uuid, private: bool, owner: Uuid) -> Result<()> {
        let to = if private { owner } else { Uuid::nil() };
        if private && to.is_nil() {
            return Err(Error::Invalid("ett privat objekt måste ha en ägare".into()));
        }
        let Some(pos) = self.items.iter().position(|i| i.id == id) else {
            return Err(Error::Invalid("objektet finns inte".into()));
        };
        let from = self.items[pos].user_id;
        if from == to && self.items[pos].private == private {
            return Ok(());
        }
        self.items[pos].user_id = to;
        self.items[pos].private = private;
        let item = self.items[pos].clone();
        let pending = self.changes.iter().filter(|c| matches!(c, Change::UpsertItem(i) if i.id == id && i.user_id == from)).count();
        if pending > 0 && !self.changes.iter().any(|c| matches!(c, Change::DeleteItem { id: d, .. } if *d == id)) {
            for c in self.changes.iter_mut() {
                if let Change::UpsertItem(i) = c
                    && i.id == id
                    && i.user_id == from
                {
                    i.user_id = to;
                    i.private = private;
                }
            }
            // Spara en gång till så att även eventuella senare fält följer med.
            self.changes.push(Change::UpsertItem(item));
        } else {
            if from != to {
                self.changes.push(Change::ChangeItemUser { id, from, to });
            }
            self.changes.push(Change::UpsertItem(item));
        }
        Ok(())
    }

    /// Gör ett privat objekt delat och, för mappar, alla privata objekt under det.
    /// Returnerar antalet objekt som ändrades.
    pub fn make_public(&mut self, id: Uuid) -> Result<usize> {
        let mut ids = vec![id];
        let mut i = 0;
        while i < ids.len() {
            let p = ids[i];
            let children: Vec<Uuid> = self.items.iter().filter(|c| c.parent_id == p && c.id != p && !ids.contains(&c.id)).map(|c| c.id).collect();
            ids.extend(children);
            i += 1;
            if ids.len() > 100_000 {
                break;
            }
        }
        let mut n = 0;
        for c in ids {
            if self.items.iter().any(|x| x.id == c && x.private) {
                self.set_item_private(c, false, Uuid::nil())?;
                n += 1;
            }
        }
        Ok(n)
    }

    fn check_parent(&self, parent_id: Uuid) -> Result<()> {
        match self.find(parent_id) {
            Some(p) if p.node_type.is_folder() => Ok(()),
            Some(_) => Err(Error::Invalid("föräldern är inte en mapp".into())),
            None => Err(Error::Invalid("föräldern finns inte".into())),
        }
    }

    pub(crate) fn new_item(parent_id: Uuid, node_type: NodeType, text: &str) -> Item {
        Item {
            id: Uuid::new_v4(),
            parent_id,
            user_id: Uuid::nil(),
            node_type,
            text: text.chars().take(100).collect(), // kolumnen Items.Text är nvarchar(100) i databasformatet
            description: None,
            image_id: None,
            external_id: None,
            private: false,
        }
    }

    /// Skapar en undermapp. Mappens typ följer förälderns (anslutningsmapp under Connections osv.).
    pub fn add_folder(&mut self, parent_id: Uuid, text: &str) -> Result<Uuid> {
        self.check_parent(parent_id)?;
        let kind = self.find(parent_id).map(|p| p.node_type).unwrap_or(NodeType::FolderConnections);
        let item = Self::new_item(parent_id, kind, text);
        let id = item.id;
        self.upsert_item(item);
        Ok(id)
    }

    pub fn add_connection(&mut self, parent_id: Uuid, text: &str, settings: &ConnectionSettings) -> Result<Uuid> {
        self.check_parent(parent_id)?;
        let item = Self::new_item(parent_id, NodeType::Connection, text);
        let id = item.id;
        self.upsert_item(item);
        self.set_connection_settings(id, settings)?;
        // I en Rocket-formatmiljö får den nya anslutningen även formatets egna block (delade).
        let shared: Vec<_> = crate::properties::Section::VARIABLE.iter().map(|s| (*s, Uuid::nil())).collect();
        self.write_rocket_sections(id, settings, &shared);
        Ok(id)
    }

    pub fn add_credential(&mut self, parent_id: Uuid, text: &str, settings: &CredentialSettings) -> Result<Uuid> {
        self.check_parent(parent_id)?;
        let item = Self::new_item(parent_id, NodeType::Credential, text);
        let id = item.id;
        self.upsert_item(item);
        self.set_credential_settings(id, settings)?;
        Ok(id)
    }

    pub fn set_connection_settings(&mut self, id: Uuid, settings: &ConnectionSettings) -> Result<()> {
        if self.find(id).is_none() {
            return Err(Error::Invalid("objektet finns inte".into()));
        }
        let data = serde_json::to_string(settings).map_err(|e| Error::Invalid(e.to_string()))?;
        self.upsert_property(PropertyBlock { item_id: id, user_id: Uuid::nil(), role_property_id: REMOTISH_CONNECTION_BLOCK, data });
        self.summaries.insert(id, settings.summary());
        Ok(())
    }

    pub fn set_credential_settings(&mut self, id: Uuid, settings: &CredentialSettings) -> Result<()> {
        if self.find(id).is_none() {
            return Err(Error::Invalid("objektet finns inte".into()));
        }
        let data = serde_json::to_string(settings).map_err(|e| Error::Invalid(e.to_string()))?;
        self.upsert_property(PropertyBlock { item_id: id, user_id: Uuid::nil(), role_property_id: REMOTISH_CREDENTIAL_BLOCK, data });
        // I en Rocket-formatmiljö skrivs samma användarnamn och domän i formatets eget block (aldrig lösenordet).
        if self.rocket_native_blocks {
            let role = crate::properties::blocks::CREDENTIAL_PROPERTIES;
            let existing = self.properties.iter().find(|p| p.item_id == id && p.user_id.is_nil() && p.role_property_id == role).map(|p| p.data.clone());
            if let Some(data) = crate::rocket_native::write_credential(existing.as_deref(), settings).filter(|d| Some(d) != existing.as_ref()) {
                self.upsert_property(PropertyBlock { item_id: id, user_id: Uuid::nil(), role_property_id: role, data });
            }
        }
        Ok(())
    }

    /// Skapar inloggningsuppgiften som bär en anslutnings direkt angivna användare i det kompatibla formatet (se
    /// `ConnectionSettings::rocket_inline_credential`), märkt med `ExternalId`
    /// ([`crate::properties::inline_credential_tag`]) för den delade raden (`user` nil) eller användarens.
    pub fn add_inline_credential(&mut self, parent_id: Uuid, conn: Uuid, user: Uuid, text: &str, settings: &CredentialSettings) -> Result<Uuid> {
        self.check_parent(parent_id)?;
        let mut item = Self::new_item(parent_id, NodeType::Credential, text);
        item.external_id = Some(crate::properties::inline_credential_tag(conn, user));
        let id = item.id;
        self.upsert_item(item);
        self.set_credential_settings(id, settings)?;
        Ok(id)
    }

    /// Skapar en nyckelfil (nodtypen `KeyFile` med blocket `KeyFileProperties`) i en mapp under
    /// inloggningsuppgifterna.
    pub fn add_key_file(&mut self, parent_id: Uuid, text: &str, key: &crate::rocket_native::KeyFile) -> Result<Uuid> {
        self.check_parent(parent_id)?;
        let item = Self::new_item(parent_id, NodeType::KeyFile, text);
        let id = item.id;
        self.upsert_item(item);
        self.set_key_file(id, key)?;
        Ok(id)
    }

    /// Skriver nyckelfilens delade `KeyFileProperties` (okända fält bevaras).
    pub fn set_key_file(&mut self, id: Uuid, key: &crate::rocket_native::KeyFile) -> Result<()> {
        if self.find(id).is_none_or(|i| i.node_type != NodeType::KeyFile) {
            return Err(Error::Invalid("objektet är ingen nyckelfil".into()));
        }
        let role = crate::properties::blocks::KEY_FILE_PROPERTIES;
        let existing = self.properties.iter().find(|p| p.item_id == id && p.user_id.is_nil() && p.role_property_id == role).map(|p| p.data.clone());
        let data = crate::rocket_native::write_key_file(existing.as_deref(), key, self.rocket_native_blocks)
            .ok_or_else(|| Error::Invalid("nyckelfilens block har ett äldre lagringsformat och kan inte skrivas om".into()))?;
        self.upsert_property(PropertyBlock { item_id: id, user_id: Uuid::nil(), role_property_id: role, data });
        Ok(())
    }

    /// Nyckelfilens delade värden (`KeyFileProperties`).
    pub fn key_file_settings(&self, id: Uuid) -> Option<crate::rocket_native::KeyFile> {
        self.find(id).filter(|i| i.node_type == NodeType::KeyFile)?;
        Some(self.rocket_block(id, crate::properties::blocks::KEY_FILE_PROPERTIES, Uuid::nil()).map(|m| crate::rocket_native::key_file(&m)).unwrap_or_default())
    }

    /// Remotish-inställningar för en anslutning. Saknas blocket (t.ex. objekt skapade av ett annat program)
    /// byggs inställningarna från den utvunna sammanfattningen.
    pub fn connection_settings(&self, id: Uuid) -> Option<ConnectionSettings> {
        if let Some(block) = self.properties.iter().find(|p| p.item_id == id && p.user_id.is_nil() && p.role_property_id == REMOTISH_CONNECTION_BLOCK)
            && let Ok(s) = serde_json::from_str(&block.data)
        {
            return Some(s);
        }
        let summary = self.summaries.get(&id)?;
        let mut s = ConnectionSettings {
            protocol: summary.protocol.unwrap_or(crate::Protocol::Ssh),
            host: summary.host.clone().unwrap_or_default(),
            port: summary.port,
            username: summary.username.clone(),
            domain: summary.domain.clone(),
            url: summary.url.clone(),
            pre_start_app: summary.pre_start_app,
            post_start_app: summary.post_start_app,
            ..Default::default()
        };
        // IP- och MAC-adress och egna fält ur formatets `ConnectionProperties`.
        if let Some(cp) = self.rocket_block(id, crate::properties::blocks::CONNECTION_PROPERTIES, Uuid::nil()) {
            crate::rocket_native::apply_connection_extras(&cp, &mut s);
        }
        Some(s)
    }

    /// Inloggningsuppgiftens delade inställningar: Remotish block, annars formatets eget
    /// `CredentialProperties` (utan lösenord, se [`crate::rocket_native::credential`]).
    pub fn credential_settings(&self, id: Uuid) -> Option<CredentialSettings> {
        if let Some(block) = self.properties.iter().find(|p| p.item_id == id && p.user_id.is_nil() && p.role_property_id == REMOTISH_CREDENTIAL_BLOCK) {
            return serde_json::from_str(&block.data).ok();
        }
        self.rocket_block(id, crate::properties::blocks::CREDENTIAL_PROPERTIES, Uuid::nil()).map(|m| crate::rocket_native::credential(&m))
    }

    pub fn rename(&mut self, id: Uuid, text: &str) -> Result<()> {
        let mut item = self.find(id).cloned().ok_or_else(|| Error::Invalid("objektet finns inte".into()))?;
        if item.parent_id.is_nil() {
            return Err(Error::Invalid("rotmappar kan inte döpas om".into()));
        }
        item.text = text.chars().take(100).collect();
        self.upsert_item(item);
        Ok(())
    }

    pub fn set_description(&mut self, id: Uuid, description: Option<String>) -> Result<()> {
        let mut item = self.find(id).cloned().ok_or_else(|| Error::Invalid("objektet finns inte".into()))?;
        item.description = description.filter(|d| !d.is_empty());
        self.upsert_item(item);
        Ok(())
    }

    /// Är `ancestor` samma som eller en förfader till `id`?
    fn is_ancestor(&self, ancestor: Uuid, mut id: Uuid) -> bool {
        for _ in 0..512 {
            if id == ancestor {
                return true;
            }
            match self.find(id) {
                Some(i) if !i.parent_id.is_nil() => id = i.parent_id,
                _ => return false,
            }
        }
        true // trasigt träd: vägra hellre än att skapa en cykel
    }

    pub fn move_item(&mut self, id: Uuid, new_parent: Uuid) -> Result<()> {
        self.check_parent(new_parent)?;
        let mut item = self.find(id).cloned().ok_or_else(|| Error::Invalid("objektet finns inte".into()))?;
        if item.parent_id.is_nil() {
            return Err(Error::Invalid("rotmappar kan inte flyttas".into()));
        }
        if self.is_ancestor(id, new_parent) {
            return Err(Error::Invalid("kan inte flytta en mapp in i sig själv".into()));
        }
        item.parent_id = new_parent;
        self.upsert_item(item);
        Ok(())
    }

    /// Tar bort ett objekt med alla underobjekt, deras varianter och egenskapsblock.
    pub fn delete(&mut self, id: Uuid) -> Result<usize> {
        let item = self.find(id).ok_or_else(|| Error::Invalid("objektet finns inte".into()))?;
        if item.parent_id.is_nil() {
            return Err(Error::Invalid("rotmappar kan inte tas bort".into()));
        }
        let mut doomed = vec![id];
        let mut i = 0;
        while i < doomed.len() {
            let parent = doomed[i];
            for child in self.items.iter().filter(|c| c.parent_id == parent) {
                if !doomed.contains(&child.id) {
                    doomed.push(child.id);
                }
            }
            i += 1;
        }
        // Länkar (favoriter, mapplänkar) till borttagna objekt försvinner också.
        let targets: Vec<String> = doomed.iter().map(|d| d.to_string()).collect();
        for link in self.items.iter().filter(|i| matches!(i.node_type, NodeType::FavoritesLink | NodeType::FolderLink)) {
            if link.external_id.as_deref().is_some_and(|e| targets.iter().any(|t| t.eq_ignore_ascii_case(e))) && !doomed.contains(&link.id) {
                doomed.push(link.id);
            }
        }
        let removed: Vec<(Uuid, Uuid)> =
            self.items.iter().filter(|it| doomed.contains(&it.id)).map(|it| (it.id, it.user_id)).collect();
        self.items.retain(|it| !doomed.contains(&it.id));
        self.properties.retain(|p| !doomed.contains(&p.item_id));
        self.usage.retain(|u| !doomed.contains(&u.item_id));
        // Objektets roller (`ItemRoles`) tas också bort.
        self.roles.retain(|r| !doomed.contains(&r.item_id));
        for id in &doomed {
            self.summaries.remove(id);
            self.changes.push(Change::DeleteProperties { item_id: *id });
        }
        // Innehållet tas bort före mappen (djupast först), så att Ångra (en rad i taget, senaste
        // först) återställer mappen före innehållet.
        let mut removed = removed;
        removed.sort_by_key(|(id, _)| std::cmp::Reverse(doomed.iter().position(|d| d == id)));
        for (id, user_id) in &removed {
            self.changes.push(Change::DeleteItem { id: *id, user_id: *user_id });
        }
        Ok(doomed.len())
    }

    /// Lägger till en favorit: en `FavoritesLink` under Favorites med målets id i `ExternalId`
    /// (sådana länkar tas bort när målet tas bort).
    ///
    /// En mapp (anslutningar, inloggningsuppgifter eller program) blir en länkad mapp
    /// (`NodeTypeIds.FolderLink`) som visar mappens innehåll.
    pub fn add_favorite(&mut self, target: Uuid) -> Result<Uuid> {
        let item = self.find(target).cloned().ok_or_else(|| Error::Invalid("objektet finns inte".into()))?;
        let kind = match item.node_type {
            NodeType::FolderConnections | NodeType::FolderCredentials | NodeType::FolderApplications if !item.parent_id.is_nil() => NodeType::FolderLink,
            NodeType::Connection => NodeType::FavoritesLink,
            _ => return Err(Error::Invalid("bara anslutningar och mappar kan bli favoriter".into())),
        };
        if let Some(existing) = self.favorite_of(target) {
            return Ok(existing);
        }
        let mut link = Self::new_item(crate::ids::ROOT_FAVORITES, kind, &item.text);
        link.external_id = Some(target.to_string());
        let id = link.id;
        self.upsert_item(link);
        Ok(id)
    }

    /// Favoritlänken som pekar på `target`, om den finns.
    pub fn favorite_of(&self, target: Uuid) -> Option<Uuid> {
        let t = target.to_string();
        self.items
            .iter()
            .find(|i| matches!(i.node_type, NodeType::FavoritesLink | NodeType::FolderLink) && i.external_id.as_deref().is_some_and(|e| e.eq_ignore_ascii_case(&t)))
            .map(|i| i.id)
    }

    /// Målet för en favoritlänk (eller objektet självt om det inte är en länk).
    pub fn resolve_link(&self, id: Uuid) -> Option<Uuid> {
        let item = self.find(id)?;
        match item.node_type {
            NodeType::FavoritesLink | NodeType::FolderLink => item.external_id.as_deref().and_then(|e| Uuid::parse_str(e).ok()),
            _ => Some(id),
        }
    }

    /// Söker bland objekt som inte är mappar på namn, värd och användare (skiftlägesokänsligt).
    pub fn search(&self, query: &str) -> Vec<&Item> {
        let q = query.trim().to_lowercase();
        if q.is_empty() {
            return Vec::new();
        }
        let mut hits: Vec<&Item> = self
            .items
            .iter()
            .filter(|i| !i.node_type.is_folder())
            .filter(|i| {
                let s = self.summaries.get(&i.id);
                i.text.to_lowercase().contains(&q)
                    || s.and_then(|s| s.host.as_deref()).is_some_and(|h| h.to_lowercase().contains(&q))
                    || s.and_then(|s| s.username.as_deref()).is_some_and(|u| u.to_lowercase().contains(&q))
            })
            .collect();
        hits.sort_by_key(|i| i.text.to_lowercase());
        hits.dedup_by_key(|i| i.id);
        hits
    }

    /// Tillämpar en sparad ändring på miljön i minnet utan att logga den (t.ex. ändringar som gjorts
    /// offline och spelas upp på den lokala kopian).
    pub fn apply_change(&mut self, change: &Change) {
        match change {
            Change::UpsertItem(i) => match self.items.iter_mut().find(|x| x.id == i.id && x.user_id == i.user_id) {
                Some(x) => *x = i.clone(),
                None => self.items.push(i.clone()),
            },
            Change::DeleteItem { id, user_id } => {
                self.items.retain(|x| !(x.id == *id && x.user_id == *user_id));
                self.summaries.remove(id);
                if !self.items.iter().any(|x| x.id == *id) {
                    self.roles.retain(|r| r.item_id != *id);
                }
            }
            Change::AddRole(r) => {
                if !self.roles.contains(r) {
                    self.roles.push(*r);
                }
            }
            Change::RemoveRole(r) => self.roles.retain(|x| x != r),
            Change::UpsertProperty(p) => {
                match self.properties.iter_mut().find(|x| x.item_id == p.item_id && x.user_id == p.user_id && x.role_property_id == p.role_property_id) {
                    Some(x) => *x = p.clone(),
                    None => self.properties.push(p.clone()),
                }
            }
            Change::DeleteProperties { item_id } => {
                self.properties.retain(|p| p.item_id != *item_id);
                self.usage.retain(|u| u.item_id != *item_id);
            }
            Change::ChangeItemUser { id, from, to } => {
                if let Some(x) = self.items.iter_mut().find(|x| x.id == *id && x.user_id == *from) {
                    x.user_id = *to;
                }
            }
            Change::UpsertUsage(u) => match self.usage.iter_mut().find(|x| x.item_id == u.item_id && x.user_id == u.user_id && x.role_property_id == u.role_property_id) {
                Some(x) => *x = u.clone(),
                None => self.usage.push(u.clone()),
            },
            Change::DeleteUsage { item_id, user_id, role_property_id } => {
                self.usage.retain(|u| !(u.item_id == *item_id && u.user_id == *user_id && u.role_property_id == *role_property_id));
            }
            Change::DeleteProperty { item_id, user_id, role_property_id } => {
                self.properties.retain(|p| !(p.item_id == *item_id && p.user_id == *user_id && p.role_property_id == *role_property_id));
            }
        }
    }

    /// Tar ändringsloggen (töms).
    pub fn take_changes(&mut self) -> Vec<Change> {
        std::mem::take(&mut self.changes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Protocol, ids};

    fn env() -> Snapshot {
        let mut s = Snapshot::with_rocket_roots();
        s.take_changes();
        s
    }

    #[test]
    fn crud_and_change_log() {
        let mut s = env();
        let f = s.add_folder(ids::ROOT_CONNECTIONS, "Nät").unwrap();
        let sub = s.add_folder(f, "Core").unwrap();
        let settings = ConnectionSettings { protocol: Protocol::Ssh, host: "r1".into(), ..Default::default() };
        let c = s.add_connection(sub, "router1", &settings).unwrap();
        assert_eq!(s.connection_settings(c).unwrap().host, "r1");
        assert_eq!(s.item(sub).unwrap().node_type, NodeType::FolderConnections);

        s.rename(c, "router-1").unwrap();
        assert_eq!(s.item(c).unwrap().text, "router-1");
        assert!(s.move_item(f, sub).is_err(), "cykel ska nekas");
        s.move_item(c, f).unwrap();
        assert_eq!(s.item(c).unwrap().parent_id, f);
        assert!(s.rename(ids::ROOT_CONNECTIONS, "x").is_err());
        assert!(s.add_connection(c, "inte-mapp", &settings).is_err());

        assert_eq!(s.search("ROUTER").len(), 1);
        assert_eq!(s.search("r1").len(), 1, "sök på värd");

        let removed = s.delete(f).unwrap();
        assert_eq!(removed, 3);
        assert!(s.item(c).is_none());
        assert!(s.properties.iter().all(|p| p.item_id != c));
        let changes = s.take_changes();
        assert!(changes.iter().any(|ch| matches!(ch, Change::DeleteItem { id, .. } if *id == c)));
        assert!(s.take_changes().is_empty());
    }

    #[test]
    fn credentials_are_separate_items() {
        let mut s = env();
        let cred = s
            .add_credential(ids::ROOT_CREDENTIALS, "Domänadmin", &CredentialSettings { username: "adm".into(), ..Default::default() })
            .unwrap();
        let settings = ConnectionSettings { host: "srv".into(), credential_id: Some(cred), ..Default::default() };
        let c = s.add_connection(ids::ROOT_CONNECTIONS, "srv", &settings).unwrap();
        let linked = s.connection_settings(c).unwrap().credential_id.unwrap();
        assert_eq!(s.credential_settings(linked).unwrap().username, "adm");
        assert_eq!(s.item(cred).unwrap().node_type, NodeType::Credential);
    }

    /// Ett nytt privat objekt sparas med ägarens `UserId` (väntande ändring skrivs om, ingen delad
    /// rad), och "gör delat" gör mappen och dess privata objekt delade med `UserId` nil.
    #[test]
    fn private_items_get_owner_and_can_be_made_public() {
        let mut s = env();
        let owner = Uuid::new_v4();
        let f = s.add_folder(ids::ROOT_CONNECTIONS, "Mitt").unwrap();
        s.set_item_private(f, true, owner).unwrap();
        let changes = s.take_changes();
        assert!(changes.iter().all(|c| !matches!(c, Change::UpsertItem(i) if i.id == f && i.user_id.is_nil())), "ingen delad rad: {changes:?}");
        assert!(changes.iter().all(|c| !matches!(c, Change::ChangeItemUser { .. })));
        assert!(matches!(changes.last(), Some(Change::UpsertItem(i)) if i.user_id == owner && i.private));
        let c = s.add_connection(f, "srv", &ConnectionSettings { host: "srv".into(), ..Default::default() }).unwrap();
        s.set_item_private(c, true, owner).unwrap();
        s.take_changes();
        assert!(s.set_item_private(c, true, Uuid::nil()).is_err(), "privat kräver ägare");
        assert_eq!(s.make_public(f).unwrap(), 2);
        let changes = s.take_changes();
        assert!(changes.contains(&Change::ChangeItemUser { id: f, from: owner, to: Uuid::nil() }));
        assert!(changes.contains(&Change::ChangeItemUser { id: c, from: owner, to: Uuid::nil() }));
        assert!(s.items.iter().filter(|i| i.id == f || i.id == c).all(|i| !i.private && i.user_id.is_nil()));
        assert_eq!(s.make_public(f).unwrap(), 0);
    }
}

#[cfg(test)]
mod replay_tests {
    use super::*;
    use crate::{ConnectionSettings, ids};

    /// Ändringsloggen spelad på en kopia ger samma miljö som originalet.
    #[test]
    fn replaying_changes_reproduces_the_snapshot() {
        let mut s = Snapshot::with_rocket_roots();
        s.take_changes();
        let base = s.clone();
        let f = s.add_folder(ids::ROOT_CONNECTIONS, "Mapp").unwrap();
        let c = s.add_connection(f, "srv", &ConnectionSettings { host: "srv".into(), ..Default::default() }).unwrap();
        let gone = s.add_connection(f, "tmp", &ConnectionSettings { host: "tmp".into(), ..Default::default() }).unwrap();
        s.rename(c, "srv-2").unwrap();
        s.set_usage(c, crate::properties::blocks::CRED_ASSIGNMENT, Uuid::nil(), Some(crate::PropertyUsage::Inherit)).unwrap();
        s.delete(gone).unwrap();
        let mut replay = base;
        for ch in s.take_changes() {
            replay.apply_change(&ch);
        }
        assert_eq!(replay.items, s.items);
        assert_eq!(replay.properties, s.properties);
        assert_eq!(replay.usage, s.usage);
    }
}

#[cfg(test)]
mod favorite_tests {
    use super::*;
    use crate::{ConnectionSettings, ids};

    #[test]
    fn favorites_link_resolve_and_cascade() {
        let mut s = Snapshot::with_rocket_roots();
        let c = s.add_connection(ids::ROOT_CONNECTIONS, "srv", &ConnectionSettings { host: "srv".into(), ..Default::default() }).unwrap();
        let f = s.add_favorite(c).unwrap();
        assert_eq!(s.add_favorite(c).unwrap(), f, "en favorit per objekt");
        let link = s.item(f).unwrap();
        assert_eq!((link.parent_id, link.node_type), (ids::ROOT_FAVORITES, NodeType::FavoritesLink));
        assert_eq!(s.resolve_link(f), Some(c));
        assert_eq!(s.resolve_link(c), Some(c));
        assert!(s.add_favorite(ids::ROOT_CONNECTIONS).is_err());
        s.delete(c).unwrap();
        assert!(s.item(f).is_none(), "favoriten tas bort med målet");
    }
}
