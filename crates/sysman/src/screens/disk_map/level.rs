use gpui::SharedString;

use super::compact;
use super::kinds::{icon, tint};
use crate::charts::bubbles::{Bubble, REST, own};
use crate::charts::format::bytes;
use crate::data::diskmap::{Kind, Tree};

/// What can be pointed at and selected: one thing, or everything too small for a bubble.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Item {
    Node(u32),
    Rest,
}

/// One open folder, as the list and the bubbles both show it.
#[derive(Debug, PartialEq)]
pub(super) struct Level {
    kids: Vec<u32>,
    own: usize,
    pub total: u64,
    pub rest_bytes: u64,
}

impl Level {
    pub fn of(tree: &Tree, folder: u32) -> Self {
        let kids = tree.node(folder).children.clone();
        let sizes: Vec<u64> = kids.iter().map(|k| tree.node(*k).bytes).collect();
        let sized = sizes.partition_point(|b| *b > 0);
        let own = own(&sizes[..sized]);
        Self {
            kids,
            own,
            total: sizes.iter().sum(),
            rest_bytes: sizes[own..].iter().sum(),
        }
    }

    pub fn len(&self) -> usize {
        self.kids.len()
    }

    pub fn rest(&self) -> usize {
        self.kids.len() - self.own
    }

    /// The rest has a row of its own only below things that are larger.
    fn folds(&self) -> bool {
        self.own > 0 && self.rest() > 0
    }

    pub fn rows(&self, unfolded: bool) -> usize {
        match self.folds() {
            true if unfolded => self.kids.len() + 1,
            true => self.own + 1,
            false => self.kids.len(),
        }
    }

    pub fn item(&self, row: usize) -> Option<Item> {
        let fold = self.folds() as usize;
        match row {
            row if row < self.own => self.kids.get(row).map(|k| Item::Node(*k)),
            row if fold == 1 && row == self.own => Some(Item::Rest),
            row => self.kids.get(row - fold).map(|k| Item::Node(*k)),
        }
    }

    pub fn row(&self, item: Item) -> Option<usize> {
        match item {
            Item::Rest => self.folds().then_some(self.own),
            Item::Node(id) => {
                let at = self.kids.iter().position(|k| *k == id)?;
                Some(if at < self.own { at } else { at + self.folds() as usize })
            }
        }
    }

    /// The bubble an item is in, which for a small one is that of the rest.
    pub fn bubble(&self, item: Item) -> Option<u32> {
        match item {
            Item::Rest => Some(REST),
            Item::Node(id) => {
                let at = self.kids.iter().position(|k| *k == id)?;
                Some(if at < self.own { id } else { REST })
            }
        }
    }

    pub fn rest_name(&self) -> SharedString {
        let count = compact(self.rest() as u64);
        let small = if self.own > 0 { "smaller" } else { "small" };
        let items = if self.rest() == 1 { "item" } else { "items" };
        format!("{count} {small} {items}").into()
    }

    pub fn bubbles(&self, tree: &Tree, fills: &[Option<Kind>]) -> Vec<Bubble> {
        let kids = self.kids[..self.own].iter().map(|&id| {
            let n = tree.node(id);
            Bubble {
                key: id,
                value: n.bytes,
                name: tree.name(id).to_string().into(),
                size: bytes(n.bytes as f64).into(),
                icon: icon(tree, id).path(),
                colour: fills.get(id as usize).and_then(|k| tint(*k)),
                many: 0,
                counting: false,
            }
        });
        let rest = (self.rest_bytes > 0).then(|| rest(self.rest(), self.rest_bytes, self.rest_name()));
        kids.chain(rest).collect()
    }
}

pub(super) fn rest(many: usize, value: u64, name: SharedString) -> Bubble {
    Bubble {
        key: REST,
        value,
        name,
        size: bytes(value as f64).into(),
        icon: SharedString::default(),
        colour: None,
        many,
        counting: false,
    }
}

/// Where a map opens: below the folders that hold a single folder and nothing else.
pub(super) fn start(tree: &Tree) -> u32 {
    let mut at = crate::data::diskmap::ROOT;
    while let [only] = tree.node(at).children[..]
        && tree.openable(only)
    {
        at = only;
    }
    at
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::screens::disk_map::testing::tree;

    fn folder(sizes: &[u64]) -> Tree {
        let names: Vec<String> = (0..sizes.len()).map(|i| format!("r/{i}")).collect();
        let files = names.iter().zip(sizes).map(|(n, b)| (n.as_str(), *b, Kind::Other));
        tree(&[("r", 0, Kind::Folder)].into_iter().chain(files).collect::<Vec<_>>())
    }

    #[test]
    fn the_rest_bubble_holds_exactly_what_has_no_bubble() {
        let sizes: Vec<u64> = [90_000, 40_000].into_iter().chain([20; 100]).collect();
        let tree = folder(&sizes);
        let level = Level::of(&tree, 0);
        let bubbles = level.bubbles(&tree, &[]);
        assert_eq!(bubbles.len(), 3);
        assert_eq!(bubbles[2].key, REST);
        assert_eq!((bubbles[2].value, bubbles[2].many), (2_000, 100));
        assert_eq!(bubbles.iter().map(|b| b.value).sum::<u64>(), level.total);
        assert_eq!(bubbles[2].name, "100 smaller items");
    }

    #[test]
    fn every_bubble_has_a_row_and_every_row_a_bubble() {
        let sizes: Vec<u64> = [90_000, 40_000].into_iter().chain([20; 100]).collect();
        let tree = folder(&sizes);
        let level = Level::of(&tree, 0);
        assert_eq!(level.rows(false), 3, "the small ones are one row until it is opened");
        assert_eq!(level.rows(true), 103);
        for row in 0..level.rows(true) {
            let item = level.item(row).unwrap();
            assert_eq!(
                level.row(item),
                Some(row),
                "the keys and the pointer agree on where it is"
            );
            assert!(level.bubble(item).is_some());
        }
        assert_eq!(level.item(103), None);
        let small = level.item(50).unwrap();
        assert_eq!(level.bubble(small), Some(REST), "a small one is shown in the rest");
    }

    #[test]
    fn where_all_are_small_the_list_shows_them_at_once() {
        let tree = folder(&[7; 3_000]);
        let level = Level::of(&tree, 0);
        assert_eq!(level.rows(false), 3_000, "or the list would be a single row");
        assert_eq!(level.bubbles(&tree, &[]).len(), 1);
        assert_eq!(level.rest_name(), "3000 small items");
    }

    #[test]
    fn things_without_bytes_are_listed_and_have_no_bubble() {
        let tree = folder(&[500, 0, 0]);
        let level = Level::of(&tree, 0);
        assert_eq!(level.rows(true), 4);
        assert_eq!(level.bubbles(&tree, &[]).len(), 1);
        let empty = folder(&[]);
        assert_eq!(Level::of(&empty, 0).rows(false), 0);
    }

    #[test]
    fn the_map_opens_where_there_is_something_to_compare() {
        let t = tree(&[
            ("home", 0, Kind::Folder),
            ("home/me", 0, Kind::Folder),
            ("home/me/a", 5, Kind::Other),
            ("home/me/b", 5, Kind::Other),
        ]);
        assert_eq!(start(&t), 1, "one circle in another says nothing");
        let file = tree(&[("home", 0, Kind::Folder), ("home/a", 5, Kind::Other)]);
        assert_eq!(start(&file), 0, "a file cannot be opened");
    }
}
