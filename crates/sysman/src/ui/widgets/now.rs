use gpui::{
    App, Div, ElementId, ParentElement, Stateful, StatefulInteractiveElement, Styled, div, prelude::FluentBuilder,
};
use gpui_base::TestSupportExt as _;
use gpui_kit_assets::IconName;

use crate::data::now::{Item, Now, Verdict};
use crate::ui::context::Link;
use crate::ui::shell::{Tab, navigate};
use crate::ui::theme::{rem_px, theme};
use crate::ui::views::View;
use crate::ui::widgets::link_line::link_line;
use crate::ui::widgets::mark::Tone;
use crate::ui::widgets::state::spinner;
use crate::ui::widgets::text::{footnote, said};

pub fn verdict(verdict: Verdict) -> (IconName, Tone, &'static str) {
    match verdict {
        Verdict::Attention => (IconName::TriangleAlert, Tone::Warning, "Needs attention"),
        Verdict::Fine => (IconName::CircleCheck, Tone::Good, "Nothing needs attention"),
        Verdict::Partly => (IconName::CircleCheck, Tone::Quiet, "Nothing needs attention"),
        Verdict::Unknown => (IconName::CircleSlash, Tone::Quiet, "This system could not be checked"),
    }
}

pub fn line(id: impl Into<ElementId>, item: &Item, (tab, link): (Tab, Link), cx: &App) -> Stateful<Div> {
    let tone = item.severity.tone();
    let name = tone
        .word()
        .map_or_else(|| item.text.clone(), |word| format!("{word}: {}", item.text));
    link_line(id, item.kind.icon(), tone.colour(theme(cx)), item.text.clone(), cx)
        .aria_label(name)
        .on_click(move |_, _, cx| navigate(tab, View::Main, link.clone(), cx))
}

/// To the screen that shows it.
pub fn seen(item: &Item) -> (Tab, Link) {
    item.screen()
}

/// To Help, which looks for the cause; what has none to look for goes to the screen that shows it.
pub fn explained(item: &Item) -> (Tab, Link) {
    item.question().map_or_else(|| item.screen(), |link| (Tab::Help, link))
}

pub fn lines(id: &'static str, now: &Now, to: fn(&Item) -> (Tab, Link), cx: &App) -> Div {
    let lines = now.items.iter().enumerate();
    div()
        .flex()
        .flex_col()
        .gap(rem_px(2.))
        .mx(rem_px(-6.))
        .children(lines.map(|(i, item)| line((id, i), item, to(item), cx).test_support()))
}

pub fn checks(now: &Now, cx: &App) -> Div {
    let t = theme(cx);
    let unread = now.unread();
    div()
        .flex()
        .flex_col()
        .gap(rem_px(4.))
        .children(now.read().map(|read| footnote("", cx).child(said(read))))
        .when(!unread.is_empty(), |d| {
            d.child(
                footnote("", cx)
                    .child(said("Not fully checked:"))
                    .text_color(t.text)
                    .font_weight(t.weight_semibold),
            )
        })
        .children(unread.into_iter().map(|line| footnote("", cx).child(said(line))))
}

pub fn reading(cx: &App) -> Div {
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(rem_px(8.))
        .child(spinner(cx))
        .child(footnote("", cx).child(said("Reading what needs attention…")))
}
