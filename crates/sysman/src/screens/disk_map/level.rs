use gpui::SharedString;

use super::compact;
use super::kinds::{icon, tint};
use crate::charts::bubbles::{Bubble, MOST, REST, own};
use crate::charts::format::bytes;
use crate::data::diskmap::{Kind, Tree};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Item {
    Node(u32),
    Rest,
}

/// An open folder, and how often the smaller items in it were opened.
pub(super) type Place = (u32, usize);

#[derive(Debug, PartialEq)]
pub(super) struct Level {
    /// How often the smaller items were opened to get here; 0 is the folder itself.
    depth: usize,
    kids: Vec<u32>,
    own: usize,
    pub total: u64,
    pub rest_bytes: u64,
}

impl Level {
    pub fn of(tree: &Tree, (folder, depth): Place) -> Self {
        let all = &tree.node(folder).children;
        let sizes: Vec<u64> = all.iter().map(|k| tree.node(*k).bytes).collect();
        let (from, own) = steps(&sizes).nth(depth).unwrap_or((all.len(), 0));
        let sizes = &sizes[from..];
        Self {
            depth,
            kids: all[from..].to_vec(),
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

    fn folds(&self) -> bool {
        self.depth == 0 && self.own > 0 && self.rest() > 0
    }

    pub fn rows(&self) -> usize {
        if self.folds() { self.own + 1 } else { self.kids.len() }
    }

    pub fn item(&self, row: usize) -> Option<Item> {
        match row {
            row if self.folds() && row >= self.own => (row == self.own).then_some(Item::Rest),
            row => self.kids.get(row).map(|k| Item::Node(*k)),
        }
    }

    pub fn row(&self, item: Item) -> Option<usize> {
        match item {
            Item::Rest => self.folds().then_some(self.own),
            Item::Node(id) => {
                let at = self.kids.iter().position(|k| *k == id)?;
                (at < self.rows() && (at < self.own || !self.folds())).then_some(at)
            }
        }
    }

    pub fn bubble(&self, item: Item) -> Option<u32> {
        match item {
            Item::Rest => Some(REST),
            Item::Node(id) => {
                let at = self.kids.iter().position(|k| *k == id)?;
                Some(if at < self.own { id } else { REST })
            }
        }
    }

    /// What the open smaller items are called together.
    pub fn name(&self) -> SharedString {
        named(self.kids.len(), "smaller")
    }

    pub fn rest_name(&self) -> SharedString {
        named(self.rest(), if self.own > 0 { "smaller" } else { "small" })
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

fn named(count: usize, small: &str) -> SharedString {
    let items = if count == 1 { "item" } else { "items" };
    format!("{} {small} {items}", compact(count as u64)).into()
}

/// From which child on each depth of a folder is, and how many of those have a bubble of their own.
fn steps(sizes: &[u64]) -> impl Iterator<Item = (usize, usize)> + '_ {
    let sized = sizes.partition_point(|b| *b > 0);
    let mut from = 0;
    (0..).map_while(move |depth| {
        let left = sizes.get(from..sized).unwrap_or_default();
        let own = match own(left) {
            // once opened, some have to show, or opening would never lead anywhere
            0 if depth > 0 => left.len().min(MOST),
            own => own,
        };
        let step = (from < sizes.len()).then_some((from, own));
        from = if own == 0 && depth > 0 { sizes.len() } else { from + own };
        step
    })
}

/// Where an item has its own bubble, or where it is listed if it has no bytes.
pub(super) fn home(tree: &Tree, id: u32) -> Place {
    let folder = tree.node(id).parent;
    let kids = &tree.node(folder).children;
    let sizes: Vec<u64> = kids.iter().map(|k| tree.node(*k).bytes).collect();
    let at = kids.iter().position(|k| *k == id).unwrap_or_default();
    let depth = steps(&sizes).take_while(|(from, own)| from + own <= at).count();
    (folder, depth.min(steps(&sizes).count().saturating_sub(1)))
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
        let level = Level::of(&tree, (0, 0));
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
        let level = Level::of(&tree, (0, 0));
        assert_eq!(level.rows(), 3, "the small ones are one row until they are opened");
        let opened = Level::of(&tree, (0, 1));
        assert_eq!(opened.rows(), 100, "and then each has its own");
        for level in [level, opened] {
            for row in 0..level.rows() {
                let item = level.item(row).unwrap();
                assert_eq!(
                    level.row(item),
                    Some(row),
                    "the keys and the pointer agree on where it is"
                );
                assert!(level.bubble(item).is_some());
            }
            assert_eq!(level.item(level.rows()), None);
        }
    }

    #[test]
    fn opening_the_smaller_items_again_and_again_shows_each_of_them_once() {
        let mixed: Vec<u64> = [900_000, 40_000]
            .into_iter()
            .chain((1..200).rev())
            .chain([0; 3])
            .collect();
        for sizes in [mixed, vec![7; 3_000], vec![0; 4], vec![5]] {
            let tree = folder(&sizes);
            let mut seen = Vec::new();
            for depth in 0.. {
                let level = Level::of(&tree, (0, depth));
                let bubbles = level.bubbles(&tree, &[]);
                let own = bubbles.iter().filter(|b| b.key != REST).map(|b| b.key);
                seen.extend(own.inspect(|id| assert_eq!(home(&tree, *id), (0, depth))));
                if level.rest_bytes == 0 {
                    break;
                }
                assert!(depth < 200, "it leads nowhere");
            }
            let sized = sizes.iter().filter(|b| **b > 0).count() as u32;
            assert_eq!(seen, (1..=sized).collect::<Vec<_>>());
        }
    }

    #[test]
    fn what_has_no_bytes_is_found_where_it_is_listed() {
        let tree = folder(&[500, 0, 0]);
        let (folder, depth) = home(&tree, 3);
        assert!(Level::of(&tree, (folder, depth)).row(Item::Node(3)).is_some());
    }

    #[test]
    fn where_all_are_small_the_list_shows_them_at_once() {
        let tree = folder(&[7; 3_000]);
        let level = Level::of(&tree, (0, 0));
        assert_eq!(level.rows(), 3_000, "or the list would be a single row");
        assert_eq!(level.bubbles(&tree, &[]).len(), 1);
        assert_eq!(level.rest_name(), "3000 small items");
    }

    #[test]
    fn things_without_bytes_are_listed_and_have_no_bubble() {
        let tree = folder(&[500, 0, 0]);
        let level = Level::of(&tree, (0, 0));
        assert_eq!(level.rows(), 2);
        assert_eq!(Level::of(&tree, (0, 1)).rows(), 2);
        assert_eq!(level.bubbles(&tree, &[]).len(), 1);
        let empty = folder(&[]);
        assert_eq!(Level::of(&empty, (0, 0)).rows(), 0);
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
