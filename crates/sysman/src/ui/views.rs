use std::collections::HashMap;

use gpui::{App, Global, IntoElement, Styled};

use crate::ui::context::Link;
use crate::ui::shell::{Tab, navigate};
use crate::ui::widgets::segmented::segmented;

/// What a tab shows: its own screen, or another that shares the tab.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum View {
    #[default]
    Main,
    Groups,
    DiskMap,
    #[cfg(debug_assertions)]
    Security,
    #[cfg(debug_assertions)]
    Connections,
}

impl View {
    /// The views of a tab in the order the switch offers them, its own screen first.
    pub fn of(tab: Tab) -> &'static [View] {
        match tab {
            Tab::Processes => &[Self::Main, Self::Groups],
            Tab::Disk => &[Self::Main, Self::DiskMap],
            #[cfg(debug_assertions)]
            Tab::Logs => &[Self::Main, Self::Security],
            #[cfg(debug_assertions)]
            Tab::Network => &[Self::Main, Self::Connections],
            _ => &[Self::Main],
        }
    }

    pub fn label(self, tab: Tab) -> &'static str {
        match self {
            Self::Main if tab == Tab::Disk => "Overview",
            Self::Main => tab.label(),
            Self::Groups => "Groups",
            Self::DiskMap => "Disk Map",
            #[cfg(debug_assertions)]
            Self::Security => "Security",
            #[cfg(debug_assertions)]
            Self::Connections => "Connections",
        }
    }
}

/// The tab or view of this name, whatever its case; a view that was once a tab is still found by it.
pub fn named(name: &str) -> Option<(Tab, View)> {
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

/// The switch between a tab's views, for its header; nothing for a tab with one view.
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

/// The body of a screen that is still to come.
#[cfg(debug_assertions)]
pub fn unbuilt(icon: gpui_kit_assets::IconName, name: &'static str, cx: &App) -> impl IntoElement + use<> {
    use gpui::{ParentElement, div};
    use gpui_component::Icon;

    use crate::ui::theme::{rem_px, theme};
    use crate::ui::widgets::text::caption;

    let t = theme(cx);
    div()
        .flex_1()
        .min_h_0()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(rem_px(6.))
        .child(Icon::new(icon).size(rem_px(28.)).text_color(t.text_tertiary))
        .child(
            div()
                .text_size(t.panel_title)
                .font_weight(t.weight_semibold)
                .child(name),
        )
        .child(caption("Not built yet", cx))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn groups_opens_the_view_it_became() {
        // the name stays in people's scripts and habits after the tab is gone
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
    fn a_release_offers_no_unbuilt_screen() {
        // the test for the release profile; a debug build shows every screen so that it can be worked on
        let views: usize = Tab::ALL.iter().map(|&t| View::of(t).len() - 1).sum();
        let expected = if cfg!(debug_assertions) { (11, 4) } else { (10, 2) };
        assert_eq!((Tab::ALL.len(), views), expected);
    }
}
