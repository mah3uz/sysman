use std::path::{Path, PathBuf};

use gpui::{
    AnyElement, App, Context, Div, IntoElement, ParentElement, SharedString, StatefulInteractiveElement, Styled, div,
    prelude::FluentBuilder,
};
use gpui_base::TestSupportExt as _;
use gpui_component::Icon;
use gpui_kit_assets::IconName;

use super::store::{known, store};
use super::{colour, kind};
use crate::charts::format::bytes;
use crate::data::free_space::{Group, Part, item_at};
use crate::ui::context::free_space;
use crate::ui::shell::navigate;
use crate::ui::theme::{rem_px, theme};
use crate::ui::widgets::inspector::action;
use crate::ui::widgets::text::footnote_said;
use crate::ui::widgets::tick::tick;

/// What the last look says of a folder that another screen shows.
pub(crate) struct Known {
    group: Group,
    name: String,
    says: String,
    /// It is the whole of an item that sysman can clear.
    tick: Option<(String, bool)>,
    warned: bool,
    /// So much below it comes back by itself, where it is no item itself.
    inside: Option<u64>,
}

/// Starts no look: that only the page itself does.
pub(crate) fn at(path: &Path, cx: &App) -> Option<Known> {
    let store = known(cx)?.read(cx);
    if let Some((item, part)) = item_at(&store.items, path) {
        let handling = item.handling();
        let of = kind(item.group).name;
        let says = match (part, handling.blocked) {
            (Part::Inside, _) => format!("It is a part of “{}”.", item.name),
            (Part::OneOf, _) => format!("It is one of the folders of “{}”.", item.name),
            (_, Some(why)) => format!("sysman can’t remove it. {why}"),
            (_, None) if !handling.warnings.is_empty() => format!("{of}. {}", handling.warnings.join(" ")),
            (_, None) => format!("{of}. {}", item.loses),
        };
        let whole = part == Part::Whole && item.can_tick() && store.may_tick();
        return Some(Known {
            group: item.group,
            name: item.name.clone(),
            says,
            warned: !handling.warnings.is_empty(),
            tick: whole.then(|| (item.id.clone(), store.is_ticked(&item.id))),
            inside: None,
        });
    }
    let below = |p: &PathBuf| p.starts_with(path);
    let items = store.items.iter().filter(|i| i.group == Group::ComesBack);
    let sum: u64 = items
        .filter(|i| i.paths.iter().any(below))
        .filter_map(|i| i.bytes)
        .sum();
    (sum > 0).then(|| Known {
        group: Group::ComesBack,
        name: String::new(),
        says: format!(
            "Up to {} inside comes back by itself. Open it to see which.",
            bytes(sum as f64)
        ),
        tick: None,
        warned: false,
        inside: Some(sum),
    })
}

pub(crate) fn comes_back(cx: &App) -> Div {
    let of = kind(Group::ComesBack);
    div()
        .flex()
        .flex_row()
        .items_center()
        .flex_shrink_0()
        .gap(rem_px(5.))
        .child(sign(Group::ComesBack, cx))
        .child(footnote_said(of.name, cx))
}

fn sign(group: Group, cx: &App) -> Icon {
    let t = theme(cx);
    Icon::new(kind(group).icon)
        .size(rem_px(12.))
        .flex_shrink_0()
        .text_color(t.ink(colour(group, t)))
}

pub(crate) fn follow<V: 'static>(cx: &mut Context<V>) {
    let store = store(cx);
    cx.observe(&store, |_, _, cx| cx.notify()).detach();
}

impl Known {
    /// For a list: a sign after the name.
    pub fn mark(&self, cx: &App) -> AnyElement {
        let t = theme(cx);
        div()
            .flex()
            .flex_row()
            .items_center()
            .flex_shrink_0()
            .gap(rem_px(4.))
            // the size beside it stands on the line of the name, which is larger
            .pt(rem_px(2.))
            .child(sign(self.group, cx))
            .when_some(self.inside, |d, n| {
                d.text_size(t.small_caption)
                    .text_color(t.text_secondary)
                    .child(format!("up to {} inside", bytes(n as f64)))
            })
            .into_any_element()
    }

    pub fn comes_back(&self) -> bool {
        self.group == Group::ComesBack
    }

    pub fn ticked(&self) -> bool {
        self.tick.as_ref().is_some_and(|(_, on)| *on)
    }

    pub fn ticks(&self) -> bool {
        self.tick.is_some()
    }

    /// Its warning is read in the details, so before that it has no box in a list.
    pub fn tick_in_list(&self, chosen: bool, cx: &App) -> Option<AnyElement> {
        (!self.warned || chosen || self.ticked())
            .then(|| self.tick(cx))
            .flatten()
    }

    pub fn tick(&self, cx: &App) -> Option<AnyElement> {
        let (id, on) = self.tick.clone()?;
        let name = SharedString::from(format!("map-tick-{id}"));
        let made = tick(name, format!("Tick {}", self.name), on, cx).on_click(move |_, _, cx| {
            cx.stop_propagation();
            toggle(&id, cx);
        });
        Some(made.test_support().into_any_element())
    }

    pub fn toggle(&self, cx: &mut App) {
        if let Some((id, _)) = &self.tick {
            toggle(id, cx);
        }
    }

    /// For the details of one folder: what is known of it, and the way to this page.
    pub fn line(&self, path: &Path, cx: &App) -> Div {
        let to = self.inside.is_none().then(|| path.to_path_buf());
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap(rem_px(6.))
            .child(sign(self.group, cx))
            .child(footnote_said(self.says.clone(), cx).min_w_0())
            .child(
                action("item-free-space", IconName::ArrowRight, "Free up space")
                    .flex_shrink_0()
                    .on_click(move |_, _, cx| {
                        let (tab, view, link) = free_space(to.clone());
                        navigate(tab, view, link, cx);
                    }),
            )
    }
}

fn toggle(id: &str, cx: &mut App) {
    store(cx).update(cx, |s, cx| {
        let on = !s.is_ticked(id);
        s.tick(id, on, cx);
    });
}
