//! Bygger navigationsträdet ur en platt lista av [`Item`].
//!
//! Lagringsformatet har både delade objekt (`UserId = nil`) och personliga varianter av samma `ItemId`
//! för enskilda användare. Trädet visar den aktuella användarens variant om den finns, annars den
//! delade. Privata objekt för andra användare syns aldrig.

use crate::Item;
use std::collections::HashMap;
use uuid::Uuid;

#[derive(Debug, Clone, serde::Serialize)]
pub struct TreeNode {
    pub item: Item,
    pub children: Vec<TreeNode>,
}

#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct Tree {
    pub roots: Vec<TreeNode>,
}

impl Tree {
    pub fn build(items: &[Item], user_id: Uuid) -> Self {
        // Välj en variant per ItemId: användarens egen vinner över den delade.
        let mut chosen: HashMap<Uuid, &Item> = HashMap::new();
        for item in items {
            let visible = item.user_id.is_nil() || item.user_id == user_id;
            if !visible {
                continue;
            }
            match chosen.get(&item.id) {
                Some(existing) if existing.user_id == user_id => {}
                _ => {
                    chosen.insert(item.id, item);
                }
            }
        }

        let mut by_parent: HashMap<Uuid, Vec<&Item>> = HashMap::new();
        for item in chosen.values() {
            by_parent.entry(item.parent_id).or_default().push(item);
        }
        for list in by_parent.values_mut() {
            list.sort_by(|a, b| {
                b.node_type
                    .is_folder()
                    .cmp(&a.node_type.is_folder())
                    .then_with(|| a.text.to_lowercase().cmp(&b.text.to_lowercase()))
            });
        }

        // Rötter: objekt vars förälder saknas bland de valda (inklusive nil-föräldern).
        let mut roots: Vec<&Item> = chosen
            .values()
            .filter(|i| i.parent_id.is_nil() || !chosen.contains_key(&i.parent_id))
            .copied()
            .collect();
        roots.sort_by_key(|a| a.text.to_lowercase());

        fn build_node(item: &Item, by_parent: &HashMap<Uuid, Vec<&Item>>, depth: usize) -> TreeNode {
            let children = if depth > 256 {
                Vec::new() // skydd mot cykler i trasig data
            } else {
                by_parent
                    .get(&item.id)
                    .map(|c| c.iter().map(|i| build_node(i, by_parent, depth + 1)).collect())
                    .unwrap_or_default()
            };
            TreeNode { item: item.clone(), children }
        }

        Tree {
            roots: roots.into_iter().map(|r| build_node(r, &by_parent, 0)).collect(),
        }
    }

    /// Antal noder i trädet.
    pub fn len(&self) -> usize {
        fn count(n: &TreeNode) -> usize {
            1 + n.children.iter().map(count).sum::<usize>()
        }
        self.roots.iter().map(count).sum()
    }

    pub fn is_empty(&self) -> bool {
        self.roots.is_empty()
    }

    /// Noden med id, var som helst i trädet.
    pub fn find(&self, id: Uuid) -> Option<&TreeNode> {
        fn walk(nodes: &[TreeNode], id: Uuid) -> Option<&TreeNode> {
            nodes.iter().find_map(|n| if n.item.id == id { Some(n) } else { walk(&n.children, id) })
        }
        walk(&self.roots, id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{NodeType, ids};

    fn item(id: Uuid, parent: Uuid, user: Uuid, text: &str, nt: NodeType) -> Item {
        Item {
            id,
            parent_id: parent,
            user_id: user,
            node_type: nt,
            text: text.into(),
            description: None,
            image_id: None,
            external_id: None,
            private: false,
        }
    }

    #[test]
    fn personal_variant_wins_and_foreign_is_hidden() {
        let me = Uuid::new_v4();
        let other = Uuid::new_v4();
        let conn = Uuid::new_v4();
        let foreign = Uuid::new_v4();
        let items = vec![
            item(ids::ROOT_CONNECTIONS, Uuid::nil(), Uuid::nil(), "Connections", NodeType::FolderConnections),
            item(conn, ids::ROOT_CONNECTIONS, Uuid::nil(), "Delad", NodeType::Connection),
            item(conn, ids::ROOT_CONNECTIONS, me, "Min variant", NodeType::Connection),
            item(foreign, ids::ROOT_CONNECTIONS, other, "Annans", NodeType::Connection),
        ];
        let tree = Tree::build(&items, me);
        assert_eq!(tree.roots.len(), 1);
        let kids = &tree.roots[0].children;
        assert_eq!(kids.len(), 1);
        assert_eq!(kids[0].item.text, "Min variant");
    }

    #[test]
    fn node_type_guid_roundtrip() {
        for (nt, g) in ids::NODE_TYPES {
            assert_eq!(NodeType::from_guid(g), nt);
            assert_eq!(nt.guid(), g);
        }
        let x = Uuid::new_v4();
        assert_eq!(NodeType::from_guid(x).guid(), x);
    }
}
