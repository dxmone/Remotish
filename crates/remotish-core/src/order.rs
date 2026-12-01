//! Ordningen i en mapp i trädet:
//!
//! * "Sortera alfabetiskt" är en kryssruta per mapp (synlig för mappar, ikryssad när mappen
//!   sorteras).
//! * "Flytta upp"/"Flytta ned" flyttar objektet ett steg bland syskonen och sparar sedan allas
//!   plats – men bara när föräldern inte sorteras alfabetiskt.
//!
//! Remotish lagrar ordningen i ett eget block på mappen ([`REMOTISH_ORDER_BLOCK`], delad rad), så
//! att den fungerar i alla lagringar (lokal fil och de importerade/kompatibla miljöformaten) utan att
//! ändra formatens tabeller; formatens egna kolumner `Sort`/`Sequence` läses och skrivs inte.
//! En mapp utan block sorteras som förut: mappar först, sedan alfabetiskt.

use crate::tree::TreeNode;
use serde::{Deserialize, Serialize};
use uuid::{Uuid, uuid};

/// Remotish block för en mapps ordning.
pub const REMOTISH_ORDER_BLOCK: Uuid = uuid!("5A3C1E2B-7F40-4D2B-9B61-52454D4F5403");

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct FolderOrder {
    /// Barnen sorteras alfabetiskt.
    pub sort: bool,
    /// Barnens ordning när `sort` är av.
    pub order: Vec<Uuid>,
}

impl Default for FolderOrder {
    fn default() -> Self {
        Self { sort: true, order: Vec::new() }
    }
}

/// Riktning för "Flytta upp"/"Flytta ned".
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Direction {
    Up,
    Down,
}

/// Standardordningen (mappar först, sedan namnet utan hänsyn till skiftläge).
pub fn alphabetical(a: &TreeNode, b: &TreeNode) -> std::cmp::Ordering {
    b.item.node_type.is_folder().cmp(&a.item.node_type.is_folder()).then_with(|| a.item.text.to_lowercase().cmp(&b.item.text.to_lowercase()))
}

/// Ordnar barnen enligt mappens block: sorterat, eller i blockets ordning (objekt som saknas i
/// listan, t.ex. nya, hamnar sist i standardordning).
pub fn arrange(children: &mut [TreeNode], order: &FolderOrder) {
    children.sort_by(alphabetical);
    if order.sort {
        return;
    }
    let pos = |id: Uuid| order.order.iter().position(|x| *x == id).unwrap_or(usize::MAX);
    // Stabil sortering: okända behåller standardordningen sinsemellan.
    children.sort_by_key(|n| pos(n.item.id));
}

/// Ny ordning efter ett steg upp eller ned (`SetNodeIndex(index ∓ 1)`), eller `None` om objektet
/// redan står först/sist eller inte finns bland syskonen.
pub fn moved(siblings: &[Uuid], id: Uuid, dir: Direction) -> Option<Vec<Uuid>> {
    let i = siblings.iter().position(|x| *x == id)?;
    let j = match dir {
        Direction::Up => i.checked_sub(1)?,
        Direction::Down => (i + 1 < siblings.len()).then_some(i + 1)?,
    };
    let mut v = siblings.to_vec();
    v.swap(i, j);
    Some(v)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Item, NodeType};

    fn node(text: &str, folder: bool) -> TreeNode {
        TreeNode {
            item: Item {
                id: Uuid::new_v4(),
                parent_id: Uuid::nil(),
                user_id: Uuid::nil(),
                node_type: if folder { NodeType::FolderConnections } else { NodeType::Connection },
                text: text.into(),
                description: None,
                image_id: None,
                external_id: None,
                private: false,
            },
            children: Vec::new(),
        }
    }

    #[test]
    fn sorted_and_manual_order() {
        let mut v = vec![node("b", false), node("Mapp", true), node("a", false)];
        arrange(&mut v, &FolderOrder::default());
        let names = |v: &[TreeNode]| v.iter().map(|n| n.item.text.clone()).collect::<Vec<_>>();
        assert_eq!(names(&v), ["Mapp", "a", "b"], "mappar först, sedan alfabetiskt");
        // Manuell ordning: b, a, mappen; ett nytt objekt hamnar sist.
        let order = FolderOrder { sort: false, order: vec![v[2].item.id, v[1].item.id, v[0].item.id] };
        v.push(node("c", false));
        arrange(&mut v, &order);
        assert_eq!(names(&v), ["b", "a", "Mapp", "c"]);
    }

    #[test]
    fn move_steps_one_place() {
        let ids: Vec<Uuid> = (0..3).map(|_| Uuid::new_v4()).collect();
        assert_eq!(moved(&ids, ids[1], Direction::Up), Some(vec![ids[1], ids[0], ids[2]]));
        assert_eq!(moved(&ids, ids[1], Direction::Down), Some(vec![ids[0], ids[2], ids[1]]));
        assert_eq!(moved(&ids, ids[0], Direction::Up), None, "redan först");
        assert_eq!(moved(&ids, ids[2], Direction::Down), None, "redan sist");
        assert_eq!(moved(&ids, Uuid::new_v4(), Direction::Up), None);
    }
}
