use gpui::{Hsla, rgb};
use gpui_kit_assets::IconName;

use crate::data::diskmap::{DIR, HARD_LINK, Kind, OTHER_FS, Tree, UNREADABLE};

pub(super) fn kind_colour(kind: Kind) -> Hsla {
    rgb(match kind {
        Kind::Folder => 0x5F6F87,
        Kind::Application => 0x4F8DF7,
        Kind::Video => 0x9D74F7,
        Kind::Image => 0xF08030,
        Kind::Audio => 0xE45C9E,
        Kind::Archive => 0x22B5A5,
        Kind::Document => 0xD4A517,
        Kind::Code => 0x7478F2,
        Kind::Data => 0x2AA9E4,
        Kind::Cache => 0xB07414,
        Kind::System => 0x707E94,
        Kind::Other => 0x7B8290,
    })
    .into()
}

/// The tint of what is mostly `kind`; the kinds that say nothing have none.
pub(super) fn tint(kind: Option<Kind>) -> Option<Hsla> {
    match kind {
        None | Some(Kind::Folder | Kind::System | Kind::Other) => None,
        Some(kind) => Some(kind_colour(kind)),
    }
}

pub(super) fn icon(tree: &Tree, id: u32) -> IconName {
    let n = tree.node(id);
    match n.kind {
        _ if n.is(UNREADABLE) => IconName::Lock,
        _ if n.is(OTHER_FS) => IconName::HardDrive,
        _ if n.is(DIR) => IconName::Folder,
        kind => file_icon(kind),
    }
}

pub(super) fn file_icon(kind: Kind) -> IconName {
    match kind {
        Kind::Folder => IconName::Folder,
        Kind::Application => IconName::AppWindow,
        Kind::Video => IconName::Film,
        Kind::Image => IconName::Image,
        Kind::Audio => IconName::Music,
        Kind::Archive => IconName::Archive,
        Kind::Document => IconName::FileText,
        Kind::Code => IconName::FileCode,
        Kind::Data => IconName::Database,
        Kind::Cache => IconName::ScrollText,
        Kind::System => IconName::Settings,
        Kind::Other => IconName::File,
    }
}

/// For each node the kind that more than half of its bytes are, if one is.
pub(super) fn fillings(tree: &Tree) -> Vec<Option<Kind>> {
    const KINDS: usize = Kind::ALL.len();
    const NONE: u32 = u32::MAX;
    let mut slots = vec![NONE; tree.nodes.len()];
    let mut totals: Vec<[u64; KINDS]> = Vec::new();
    for (slot, n) in slots.iter_mut().zip(&tree.nodes) {
        if n.is(DIR) {
            *slot = totals.len() as u32;
            totals.push([0; KINDS]);
        }
    }
    let mut out: Vec<Option<Kind>> = tree.nodes.iter().map(|n| Some(n.kind)).collect();
    // a child always comes after its parent, so going backwards every folder is complete when it is reached
    for (i, n) in tree.nodes.iter().enumerate().rev() {
        let parent = slots[n.parent as usize] as usize;
        if slots[i] == NONE {
            if !n.is(HARD_LINK) {
                totals[parent][n.kind as usize] += n.bytes;
            }
            continue;
        }
        let own = totals[slots[i] as usize];
        let all: u64 = own.iter().sum();
        let most = Kind::ALL.into_iter().max_by_key(|k| own[*k as usize]);
        out[i] = most.filter(|k| own[*k as usize] * 2 > all);
        if i > 0 {
            for (to, from) in totals[parent].iter_mut().zip(own) {
                *to += from;
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use gpui::AssetSource;

    use super::*;
    use crate::screens::disk_map::testing::tree;

    #[test]
    fn a_folder_has_the_colour_of_what_fills_most_of_it() {
        let t = tree(&[
            ("home", 0, Kind::Folder),
            ("home/films", 0, Kind::Folder),
            ("home/films/a.mkv", 600, Kind::Video),
            ("home/films/b.srt", 10, Kind::Document),
            ("home/mixed", 0, Kind::Folder),
            ("home/mixed/a.zip", 50, Kind::Archive),
            ("home/mixed/b.db", 50, Kind::Data),
        ]);
        let fills = fillings(&t);
        assert_eq!(fills[1], Some(Kind::Video));
        assert_eq!(fills[4], None, "half and half is neither, and a colour would mislead");
        assert_eq!(fills[0], Some(Kind::Video), "through every level below");
    }

    #[test]
    fn a_kind_that_says_nothing_has_no_tint() {
        assert_eq!(tint(Some(Kind::Other)), None);
        assert_eq!(tint(None), None);
        assert!(tint(Some(Kind::Audio)).is_some());
    }

    #[test]
    fn every_kind_has_an_icon_the_app_carries() {
        for kind in Kind::ALL {
            let icon = crate::ui::Assets.load(&file_icon(kind).path());
            assert!(matches!(icon, Ok(Some(_))), "{kind:?} would show an empty space");
        }
    }
}
