use std::collections::HashMap;

use gpui::{App, Global, IntoElement, Styled};

#[cfg(debug_assertions)]
use crate::screens::help::picture;
use crate::ui::context::Link;
use crate::ui::shell::{Tab, navigate};
use crate::ui::widgets::segmented::segmented;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum View {
    #[default]
    Main,
    Groups,
    Measure,
    DiskMap,
    Find,
    FreeSpace,
    Scheduled,
    Startup,
    Boot,
    Security,
    Connections,
    Findings,
    #[cfg(debug_assertions)]
    Cases,
}

impl View {
    pub fn of(tab: Tab) -> &'static [View] {
        match tab {
            Tab::Processes => &[Self::Main, Self::Groups, Self::Measure],
            Tab::Disk => &[Self::Main, Self::DiskMap, Self::Find, Self::FreeSpace],
            Tab::Services => &[Self::Main, Self::Scheduled, Self::Startup, Self::Boot],
            Tab::Logs => &[Self::Main, Self::Security],
            Tab::Network => &[Self::Main, Self::Connections],
            #[cfg(debug_assertions)]
            Tab::Help if picture::on() => &[Self::Main, Self::Findings, Self::Cases],
            Tab::Help => &[Self::Main, Self::Findings],
            _ => &[Self::Main],
        }
    }

    pub fn label(self, tab: Tab) -> &'static str {
        match self {
            Self::Main if tab == Tab::Disk => "Overview",
            Self::Main => tab.label(),
            Self::Groups => "Groups",
            Self::Measure => "Run and Measure",
            Self::DiskMap => "Disk Map",
            Self::Find => "Find",
            Self::FreeSpace => "Free Up Space",
            Self::Scheduled => "Scheduled",
            Self::Startup => "Startup",
            Self::Boot => "Boot Time",
            Self::Security => "Security",
            Self::Connections => "Connections",
            Self::Findings => "Findings",
            #[cfg(debug_assertions)]
            Self::Cases => "Cases",
        }
    }
}

pub fn named(name: &str) -> Option<(Tab, View)> {
    // links and scripts written before the tab was renamed
    let name = if name.eq_ignore_ascii_case("Help") { "Ask" } else { name };
    let same = |label: &str| label.eq_ignore_ascii_case(name);
    let tab = Tab::ALL.iter().find(|t| same(t.label())).map(|&t| (t, View::Main));
    tab.or_else(|| {
        Tab::ALL
            .iter()
            .flat_map(|&t| View::of(t).iter().map(move |&v| (t, v)))
            .find(|(t, v)| same(v.label(*t)))
    })
}

/// Each tab's last view, kept for the session because tabs are unmounted when hidden.
#[derive(Default)]
struct Shown(HashMap<Tab, View>);

impl Global for Shown {}

pub fn current(tab: Tab, cx: &App) -> View {
    cx.try_global::<Shown>()
        .and_then(|s| s.0.get(&tab).copied())
        .unwrap_or_default()
}

pub fn remember(tab: Tab, view: View, cx: &mut App) {
    cx.default_global::<Shown>().0.insert(tab, view);
}

pub fn switch(tab: Tab, cx: &App) -> Option<impl IntoElement + use<>> {
    let views = View::of(tab);
    (views.len() > 1).then(|| {
        segmented(
            "view",
            views.iter().map(|&v| (v, v.label(tab))),
            &current(tab, cx),
            move |view, _, cx| navigate(tab, view, Link::default(), cx),
            cx,
        )
        .flex_shrink_0()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn groups_opens_the_view_it_became() {
        for name in ["Groups", "groups"] {
            assert_eq!(named(name), Some((Tab::Processes, View::Groups)), "{name}");
        }
        assert!(Tab::ALL.iter().all(|t| t.label() != "Groups"));
        assert_eq!(named("Disk Map"), Some((Tab::Disk, View::DiskMap)));
        assert_eq!(named("nowhere"), None);
    }

    #[test]
    fn a_tabs_name_opens_its_own_screen() {
        for &tab in Tab::ALL {
            assert_eq!(named(tab.label()), Some((tab, View::Main)));
            assert_eq!(View::of(tab)[0], View::Main);
        }
    }

    #[test]
    fn the_old_name_of_a_tab_still_opens_it() {
        assert_eq!(Tab::Help.label(), "Ask");
        for name in ["Help", "help", "ask"] {
            assert_eq!(named(name), Some((Tab::Help, View::Main)), "{name}");
        }
    }

    #[test]
    fn a_release_offers_no_unbuilt_screen() {
        let views: usize = Tab::ALL.iter().map(|&t| View::of(t).len() - 1).sum();
        assert_eq!((Tab::ALL.len(), views), (11, 11));
    }
}
