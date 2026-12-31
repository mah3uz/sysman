use std::path::Path;

use gpui::{
    App, Div, Hsla, InteractiveElement, ParentElement, SharedString, Styled, div, prelude::FluentBuilder, px, relative,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::{Icon, Sizable};
use gpui_kit_assets::IconName;
use schema::fs::{Filesystem, Fs};

use super::{DiskMap, compact};
use crate::charts::format::{bytes, plural};
use crate::data::diskmap::{OTHER_FS, ROOT, Tree};
use crate::ui::theme::{rem_px, theme};
use crate::ui::widgets::hairline_bottom;
use crate::ui::widgets::legend::square;
use crate::ui::widgets::popover::popover;
use crate::ui::widgets::text::{body, footnote};

/// A gap smaller than this share of what is used needs no reason; no two counts agree to the last byte.
const WORTH_A_REASON: f64 = 0.02;
const NAMED: usize = 4;

/// The parts of the volume bar: scanned, not in the scan, reserved, free.
fn segments(scanned: u64, fs: &Filesystem) -> [u64; 4] {
    let used = fs.used_bytes;
    [
        scanned.min(used),
        used.saturating_sub(scanned),
        fs.total_bytes.saturating_sub(used + fs.avail_bytes),
        fs.avail_bytes,
    ]
}

pub(super) fn filesystem_of<'a>(fs: &'a Fs, root: &Path) -> Option<&'a Filesystem> {
    fs.values().find(|f| f.mounts.iter().any(|m| Path::new(m) == root))
}

fn holds_snapshots(path: &str) -> bool {
    Path::new(path)
        .file_name()
        .is_some_and(|n| n.to_string_lossy().to_lowercase().contains("snapshot"))
}

/// Whether the scan came past a snapshot folder, which it does not enter as each snapshot is a filesystem of its own.
pub(super) fn has_snapshots(tree: &Tree) -> bool {
    tree.nodes.iter().filter(|n| n.is(OTHER_FS)).any(|n| {
        [&n.name, &tree.node(n.parent).name]
            .iter()
            .any(|n| holds_snapshots(&n.to_string_lossy()))
    })
}

/// What is known to hold the space the scan did not see. Nothing is said that was not found out.
fn reasons(root: &Path, fs: &Filesystem, tree: &Tree, snapshots: bool) -> Vec<String> {
    let mut out = Vec::new();
    let (kept, folders): (Vec<&String>, Vec<&String>) = fs
        .mounts
        .iter()
        .filter(|m| Path::new(m) != root)
        .partition(|m| holds_snapshots(m));
    if !folders.is_empty() {
        let mut names: Vec<&str> = folders.iter().take(NAMED).map(|m| m.as_str()).collect();
        if folders.len() > NAMED {
            names.push("…");
        }
        out.push(format!("other folders on the same disk ({})", names.join(", ")));
    }
    if snapshots || !kept.is_empty() {
        out.push("snapshots".into());
    }
    if tree.counts.unreadable > 0 {
        let folders = plural(tree.counts.unreadable as usize, "folder", "folders");
        out.push(format!("{folders} that could not be read"));
    }
    if tree.trashed > 0 {
        out.push(format!("{} now in the Trash", bytes(tree.trashed as f64)));
    }
    out
}

pub(super) struct Part {
    pub colour: Hsla,
    pub name: SharedString,
    pub bytes: u64,
    pub detail: Option<SharedString>,
    /// Free space is the part of the bar left empty.
    pub fills: bool,
}

/// One bar and, above it, one line that names its parts.
pub(super) fn bar(parts: Vec<Part>, whole: u64, end: Div, cx: &App) -> Div {
    let t = theme(cx);
    let filled = parts.iter().filter(|p| p.fills && p.bytes > 0).map(|p| {
        div()
            .h_full()
            .min_w(px(3.))
            .bg(p.colour)
            .w(relative((p.bytes as f64 / whole.max(1) as f64) as f32))
    });
    let track = div()
        .flex()
        .flex_row()
        .gap(px(2.))
        .h(rem_px(6.))
        .w_full()
        .rounded_full()
        .overflow_hidden()
        .bg(t.text.opacity(0.08))
        .children(filled);
    let names = parts.iter().map(|p| {
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap(rem_px(6.))
            .map(|d| match p.detail {
                Some(_) => d.min_w_0(),
                None => d.flex_shrink_0(),
            })
            .child(square(p.colour).flex_shrink_0())
            .child(div().flex_shrink_0().child(p.name.clone()))
            .child(
                div()
                    .flex_shrink_0()
                    .font_weight(t.weight_medium)
                    .text_color(t.text)
                    .child(bytes(p.bytes as f64)),
            )
            .when_some(p.detail.clone(), |d, detail| {
                d.child(div().min_w_0().truncate().child(detail))
            })
    });
    hairline_bottom(
        div()
            .flex()
            .flex_col()
            .flex_shrink_0()
            .gap(rem_px(7.))
            .px(rem_px(14.))
            .pt(rem_px(8.))
            .pb(rem_px(10.)),
        t,
    )
    .child(
        div()
            .flex()
            .flex_row()
            .items_center()
            .h(rem_px(20.))
            .gap(rem_px(16.))
            .text_size(t.caption)
            .text_color(t.text_secondary)
            .font_features(t.numbers.clone())
            .children(names)
            .child(div().flex_1())
            .child(end),
    )
    .child(track)
}

impl DiskMap {
    pub(super) fn space(&self, tree: &Tree, cx: &App) -> Div {
        let t = theme(cx);
        let scanned = tree.node(ROOT).bytes;
        let fs = self.live.read(cx).latest.as_ref().and_then(|s| s.fs.clone());
        let fs = fs.as_ref().and_then(|fs| filesystem_of(fs, &self.root)).cloned();
        let snapshots = self.learned.as_ref().is_some_and(|l| l.snapshots);
        let mut parts = vec![Part {
            colour: t.blue,
            name: "In this scan".into(),
            bytes: scanned,
            detail: None,
            fills: true,
        }];
        let mut about: Vec<SharedString> = Vec::new();
        if let Some(f) = &fs {
            let [_, missing, reserved, free] = segments(scanned, f);
            let why = reasons(&self.root, f, tree, snapshots);
            let large = missing as f64 > f.used_bytes as f64 * WORTH_A_REASON;
            if missing > 0 {
                parts.push(Part {
                    colour: t.text_secondary.opacity(0.45),
                    name: "Not in this scan".into(),
                    bytes: missing,
                    detail: large.then(|| match why.is_empty() {
                        true => "in no folder that can be seen".into(),
                        false => why.join(", ").into(),
                    }),
                    fills: true,
                });
            }
            if large && !why.is_empty() {
                about.push(format!("Not in this scan: {}.", why.join(", ")).into());
            } else if large {
                about.push(
                    "Not in this scan: no folder shows what it is. Deleted files that a program still has open take \
                     space like that, and so does what the filesystem keeps for itself."
                        .into(),
                );
            }
            parts.push(Part {
                colour: t.text.opacity(0.16),
                name: "Free".into(),
                bytes: free,
                detail: None,
                fills: false,
            });
            about.push(format!("{} on {}, {} in all.", f.fstype, f.device, bytes(f.total_bytes as f64)).into());
            if reserved > 0 {
                about.push(
                    format!(
                        "The filesystem holds back {} that is neither used nor free.",
                        bytes(reserved as f64)
                    )
                    .into(),
                );
            }
            if scanned > f.used_bytes {
                let over = bytes((scanned - f.used_bytes) as f64);
                about.push(
                    format!("The files add up to {over} more than is used: some are compressed or share their data.")
                        .into(),
                );
            }
        }
        let counts = tree.counts;
        if counts.hard_links > 0 {
            let links = compact(u64::from(counts.hard_links));
            about.push(format!("{links} files with more than one name are counted once.").into());
        }
        if counts.other_fs > 0 {
            let mounts = plural(counts.other_fs as usize, "folder", "folders");
            about.push(format!("{mounts} on another filesystem left out.").into());
        }
        if tree.partial {
            about.push("The scan was stopped before the end, so there is more than is shown.".into());
        }
        let items = compact(tree.node(ROOT).items.saturating_sub(1));
        let title = format!("{} in {items} items", bytes(scanned as f64));
        let info = popover("disk-map-about", t)
            .anchor(gpui::Anchor::TopRight)
            .trigger(
                Button::new("disk-map-about-button")
                    .ghost()
                    .xsmall()
                    .icon(Icon::new(IconName::Info))
                    .tooltip("About this scan"),
            )
            .content(move |_, _, cx| {
                div()
                    .id("disk-map-about-text")
                    .w(rem_px(340.))
                    .flex()
                    .flex_col()
                    .gap(rem_px(8.))
                    .child(body(title.clone(), cx).font_weight(theme(cx).weight_semibold))
                    .children(about.iter().map(|line| footnote(line.clone(), cx)))
            });
        let whole = fs.as_ref().map_or(scanned, |f| f.total_bytes);
        bar(parts, whole, div().flex_shrink_0().child(info), cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::diskmap::Kind;
    use crate::screens::disk_map::testing::tree;

    fn filesystem(mounts: &[&str]) -> Filesystem {
        Filesystem {
            device: "/dev/sda1".into(),
            fstype: "btrfs".into(),
            mounts: mounts.iter().map(|m| m.to_string()).collect(),
            total_bytes: 1000,
            used_bytes: 600,
            avail_bytes: 350,
            used_pct: None,
            inodes_total: 0,
            inodes_free: 0,
        }
    }

    fn empty() -> Tree {
        tree(&[("home", 0, Kind::Folder)])
    }

    #[test]
    fn the_bar_splits_used_space_into_scanned_and_not_scanned() {
        let fs = filesystem(&["/home"]);
        assert_eq!(segments(400, &fs), [400, 200, 50, 350]);
        assert_eq!(
            segments(700, &fs),
            [600, 0, 50, 350],
            "shared extents scan larger than used, and must not overflow the bar"
        );
    }

    #[test]
    fn a_reason_is_given_only_when_it_is_known() {
        let root = Path::new("/home");
        let alone = filesystem(&["/home"]);
        assert!(reasons(root, &alone, &empty(), false).is_empty());
        let shared = filesystem(&["/", "/home", "/var/log", "/.snapshots"]);
        assert_eq!(
            reasons(root, &shared, &empty(), false),
            ["other folders on the same disk (/, /var/log)", "snapshots"]
        );
        assert_eq!(reasons(root, &alone, &empty(), true), ["snapshots"]);
        let mut locked = empty();
        locked.counts.unreadable = 1;
        assert_eq!(
            reasons(root, &alone, &locked, false),
            ["1 folder that could not be read"]
        );
    }

    #[test]
    fn a_snapshot_the_scan_passed_by_is_noticed() {
        let mut t = tree(&[
            ("home", 0, Kind::Folder),
            ("home/.snapshots", 0, Kind::Folder),
            ("home/.snapshots/12", 0, Kind::Folder),
        ]);
        assert!(
            !has_snapshots(&t),
            "a plain folder of that name was scanned like any other"
        );
        t.nodes[2].flags |= OTHER_FS;
        assert!(has_snapshots(&t));
    }
}
