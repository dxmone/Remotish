//! Gemensam synkmotor: matchar önskade objekt mot befintliga barn i en synkmapp via
//! `external_id`, skapar/uppdaterar/tar bort, och underhåller undermappar.

use crate::{Result, SyncReport};
use remotish_core::{Change, Error as CoreError, NodeType, Snapshot};
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

/// Ett objekt som ska finnas i synkmappen efter synken.
pub(crate) struct Desired {
    /// Stabilt id från källan (objectGUID, KeePass-UUID). Jämförs skiftlägesokänsligt.
    pub external_id: String,
    /// Undermappar relativt synkmappen (tom = direkt i synkmappen).
    pub path: Vec<String>,
    pub text: String,
    pub description: Option<String>,
}

/// Databasschemats `Text` är nvarchar(100); core kortar av på samma sätt.
fn clip(text: &str) -> String {
    text.chars().take(100).collect()
}

fn norm_desc(d: Option<&str>) -> Option<String> {
    d.map(str::trim)
        .filter(|d| !d.is_empty())
        .map(str::to_string)
}

fn escape(component: &str) -> String {
    component.replace('%', "%25").replace('/', "%2F")
}

pub(crate) fn set_external_id(s: &mut Snapshot, id: Uuid, ext: &str) -> Result<()> {
    let item = s
        .items
        .iter_mut()
        .find(|i| i.id == id && i.user_id.is_nil())
        .ok_or_else(|| CoreError::Invalid("objektet finns inte".into()))?;
    item.external_id = Some(ext.to_string());
    let copy = item.clone();
    s.changes.push(Change::UpsertItem(copy));
    Ok(())
}

/// Alla objekt-id:n under `root` (exklusive `root`).
fn descendants(s: &Snapshot, root: Uuid) -> Vec<Uuid> {
    let mut out: Vec<Uuid> = Vec::new();
    let mut seen = HashSet::new();
    let mut queue = vec![root];
    while let Some(parent) = queue.pop() {
        for child in s
            .items
            .iter()
            .filter(|i| i.parent_id == parent && i.id != parent)
        {
            if seen.insert(child.id) {
                out.push(child.id);
                queue.push(child.id);
            }
        }
    }
    out
}

fn depth_below(s: &Snapshot, root: Uuid, mut id: Uuid) -> usize {
    let mut depth = 0;
    while id != root && depth < 512 {
        match s.item(id) {
            Some(i) if !i.parent_id.is_nil() => id = i.parent_id,
            _ => break,
        }
        depth += 1;
    }
    depth
}

/// Kör synken.
///
/// * `leaf_type` – nodtypen för de synkade objekten.
/// * `folder_prefix` – prefix för undermapparnas `external_id` (t.ex. `"ad-ou:"`).
/// * `create(snapshot, parent, index)` skapar objektet för `desired[index]` och returnerar dess id.
/// * `update(snapshot, id, index)` uppdaterar inställningarna och returnerar om något ändrades.
pub(crate) fn sync<C, U>(
    s: &mut Snapshot,
    folder: Uuid,
    leaf_type: NodeType,
    folder_prefix: &str,
    desired: &[Desired],
    mut create: C,
    mut update: U,
) -> Result<SyncReport>
where
    C: FnMut(&mut Snapshot, Uuid, usize) -> Result<Uuid>,
    U: FnMut(&mut Snapshot, Uuid, usize) -> Result<bool>,
{
    match s.item(folder) {
        Some(f) if f.node_type.is_folder() => {}
        Some(_) => return Err(CoreError::Invalid("synkmålet är inte en mapp".into()).into()),
        None => return Err(CoreError::Invalid("synkmappen finns inte".into()).into()),
    }

    // Befintliga objekt som tidigare synkar skapat.
    let mut leaves: HashMap<String, Uuid> = HashMap::new();
    let mut duplicates: Vec<Uuid> = Vec::new();
    let mut folders: HashMap<String, Uuid> = HashMap::new();
    for id in descendants(s, folder) {
        let Some(item) = s.item(id) else { continue };
        let Some(ext) = item.external_id.as_deref() else {
            continue;
        };
        if item.node_type.is_folder() {
            if let Some(key) = ext.strip_prefix(folder_prefix) {
                folders.insert(key.to_string(), id);
            }
        } else if item.node_type == leaf_type {
            match leaves.entry(ext.to_ascii_lowercase()) {
                std::collections::hash_map::Entry::Occupied(_) => duplicates.push(id),
                std::collections::hash_map::Entry::Vacant(v) => {
                    v.insert(id);
                }
            }
        }
    }

    let mut report = SyncReport::default();
    let mut used_folders: HashSet<Uuid> = HashSet::new();
    let mut folder_cache: HashMap<Vec<String>, Uuid> = HashMap::new();
    let mut seen: HashSet<Uuid> = HashSet::new();

    for (index, want) in desired.iter().enumerate() {
        // Säkerställ undermapparna, en nivå i taget.
        let mut parent = folder;
        for depth in 0..want.path.len() {
            let path = want.path[..=depth].to_vec();
            if let Some(id) = folder_cache.get(&path) {
                parent = *id;
                continue;
            }
            let key = path.iter().map(|c| escape(c)).collect::<Vec<_>>().join("/");
            let name = &path[depth];
            let id = match folders
                .get(&key)
                .copied()
                .filter(|id| s.item(*id).is_some())
            {
                Some(id) => {
                    let item = s
                        .item(id)
                        .cloned()
                        .ok_or_else(|| CoreError::Invalid("mappen försvann".into()))?;
                    if item.parent_id != parent {
                        s.move_item(id, parent)?;
                    }
                    if item.text != clip(name) {
                        s.rename(id, name)?;
                    }
                    id
                }
                None => {
                    let id = s.add_folder(parent, name)?;
                    set_external_id(s, id, &format!("{folder_prefix}{key}"))?;
                    folders.insert(key, id);
                    id
                }
            };
            used_folders.insert(id);
            folder_cache.insert(path, id);
            parent = id;
        }

        let ext_key = want.external_id.to_ascii_lowercase();
        match leaves
            .get(&ext_key)
            .copied()
            .filter(|id| !seen.contains(id))
        {
            Some(id) => {
                seen.insert(id);
                let item = s
                    .item(id)
                    .cloned()
                    .ok_or_else(|| CoreError::Invalid("objektet försvann".into()))?;
                let mut changed = false;
                if item.text != clip(&want.text) {
                    s.rename(id, &want.text)?;
                    changed = true;
                }
                if item.parent_id != parent {
                    s.move_item(id, parent)?;
                    changed = true;
                }
                let desc = norm_desc(want.description.as_deref());
                if norm_desc(item.description.as_deref()) != desc {
                    s.set_description(id, desc)?;
                    changed = true;
                }
                if update(s, id, index)? {
                    changed = true;
                }
                if changed {
                    report.updated += 1;
                }
            }
            None => {
                let id = create(s, parent, index)?;
                set_external_id(s, id, &want.external_id)?;
                if let Some(desc) = norm_desc(want.description.as_deref()) {
                    s.set_description(id, Some(desc))?;
                }
                seen.insert(id);
                report.added += 1;
            }
        }
    }

    // Ta bort objekt som inte längre finns i källan (och eventuella dubbletter).
    let mut doomed: Vec<Uuid> = leaves
        .values()
        .copied()
        .filter(|id| !seen.contains(id))
        .collect();
    doomed.extend(duplicates.into_iter().filter(|id| !seen.contains(id)));
    doomed.sort();
    doomed.dedup();
    for id in doomed {
        if s.item(id).is_some() {
            s.delete(id)?;
            report.removed += 1;
        }
    }

    // Ta bort synkade undermappar som inte längre behövs, djupast först, men bara om de är tomma
    // (användaren kan ha lagt egna objekt där).
    let mut stale: Vec<Uuid> = folders
        .values()
        .copied()
        .filter(|id| !used_folders.contains(id))
        .collect();
    stale.sort_by_key(|id| std::cmp::Reverse(depth_below(s, folder, *id)));
    for id in stale {
        if s.item(id).is_some() && !s.items.iter().any(|i| i.parent_id == id) {
            s.delete(id)?;
        }
    }

    Ok(report)
}
