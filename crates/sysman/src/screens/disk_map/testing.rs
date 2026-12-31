use std::ffi::OsStr;
use std::time::{Duration, SystemTime};

use crate::data::diskmap::{Counts, DIR, Kind, Node, Tree};

/// A tree of paths with the bytes of each file, parents first; a folder adds up what is in it.
pub(super) fn tree(entries: &[(&str, u64, Kind)]) -> Tree {
    let mut nodes: Vec<Node> = Vec::new();
    for (i, (path, bytes, kind)) in entries.iter().enumerate() {
        let (parent, name) = path.rsplit_once('/').unwrap_or(("", path));
        let parent = entries[..i].iter().position(|e| e.0 == parent).unwrap_or(0) as u32;
        nodes.push(Node {
            name: OsStr::new(name).into(),
            parent,
            children: Vec::new(),
            bytes: *bytes,
            items: 1,
            modified: 0,
            kind: *kind,
            flags: if *kind == Kind::Folder { DIR } else { 0 },
        });
        if i > 0 {
            nodes[parent as usize].children.push(i as u32);
        }
    }
    finished(nodes)
}

pub(super) fn finished(mut nodes: Vec<Node>) -> Tree {
    for i in (1..nodes.len()).rev() {
        let (bytes, items, parent) = (nodes[i].bytes, nodes[i].items, nodes[i].parent as usize);
        nodes[parent].bytes += bytes;
        nodes[parent].items += items;
    }
    for i in 0..nodes.len() {
        let mut children = std::mem::take(&mut nodes[i].children);
        children.sort_by_key(|c| std::cmp::Reverse(nodes[*c as usize].bytes));
        nodes[i].children = children;
    }
    Tree {
        nodes,
        counts: Counts::default(),
        scanned_at: SystemTime::now(),
        took: Duration::ZERO,
        partial: false,
        trashed: 0,
    }
}
