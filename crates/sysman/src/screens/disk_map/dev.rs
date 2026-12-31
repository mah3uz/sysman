use std::ffi::OsStr;
use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::data::diskmap::{Counts, DIR, Kind, Node, ROOT, Tree, cache_dir, classify};

/// `SYSMAN_DEV_DISKMAP_TREE=<file>` shows an invented tree: on each line a path below the root and, after a tab, its
/// bytes; a further tab gives how many items it stands for and another how many days ago it changed.
pub(super) fn invented(root: &Path) -> Option<Tree> {
    let text = std::fs::read_to_string(std::env::var_os("SYSMAN_DEV_DISKMAP_TREE")?).ok()?;
    let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs() as i64;
    let node = |name: &OsStr, parent, kind, flags| Node {
        name: name.into(),
        parent,
        children: Vec::new(),
        bytes: 0,
        items: 1,
        modified: now,
        kind,
        flags,
    };
    let mut nodes = vec![node(root.as_os_str(), ROOT, Kind::Folder, DIR)];
    for line in text.lines().filter(|l| !l.trim().is_empty()) {
        let mut fields = line.split('\t');
        let path = fields.next().unwrap_or_default();
        let bytes = fields.next().and_then(|b| b.parse::<f64>().ok()).unwrap_or(0.) as u64;
        let items = fields.next().and_then(|n| n.parse().ok()).unwrap_or(1);
        let days: i64 = fields.next().and_then(|n| n.parse().ok()).unwrap_or(3);
        let parts: Vec<&str> = path.split('/').collect();
        let mut at = ROOT;
        for (i, part) in parts.iter().enumerate() {
            let known = nodes[at as usize].children.iter().copied();
            let known = known
                .into_iter()
                .find(|c| *nodes[*c as usize].name == *OsStr::new(part));
            let last = i + 1 == parts.len();
            let folder = !last;
            at = known.unwrap_or_else(|| {
                let cached = parts[..i].iter().any(|p| cache_dir(p));
                let kind = match folder {
                    true => Kind::Folder,
                    false if cached => Kind::Cache,
                    false => classify(part, false),
                };
                let id = nodes.len() as u32;
                nodes.push(node(OsStr::new(part), at, kind, if folder { DIR } else { 0 }));
                nodes[at as usize].children.push(id);
                id
            });
            nodes[at as usize].modified = now - days * 86_400;
        }
        nodes[at as usize].bytes = bytes;
        nodes[at as usize].items = items;
    }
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
    Some(Tree {
        nodes,
        counts: Counts::default(),
        scanned_at: SystemTime::now(),
        took: Duration::ZERO,
        partial: false,
        trashed: 0,
    })
}
