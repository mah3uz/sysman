use gpui::{
    App, Div, ElementId, ParentElement, Stateful, StatefulInteractiveElement, Styled, div, prelude::FluentBuilder,
};
use gpui_kit_assets::IconName;

use crate::data::now::{Item, Now, Verdict};
use crate::ui::shell::navigate;
use crate::ui::theme::{rem_px, theme};
use crate::ui::views::View;
use crate::ui::widgets::link_line::link_line;
use crate::ui::widgets::mark::Tone;
use crate::ui::widgets::state::spinner;
use crate::ui::widgets::text::footnote;

pub fn verdict(verdict: Verdict) -> (IconName, Tone, &'static str) {
    match verdict {
        Verdict::Attention => (IconName::TriangleAlert, Tone::Warning, "Needs attention"),
        Verdict::Fine => (IconName::CircleCheck, Tone::Good, "Nothing needs attention"),
        Verdict::Partly => (IconName::CircleCheck, Tone::Quiet, "Nothing needs attention"),
        Verdict::Unknown => (IconName::CircleSlash, Tone::Quiet, "This system could not be checked"),
    }
}

pub fn line(id: impl Into<ElementId>, item: &Item, cx: &App) -> Stateful<Div> {
    let (tab, link) = item.screen();
    let tint = item.severity.tone().colour(theme(cx));
    link_line(id, item.kind.icon(), tint, item.text.clone(), cx)
        .on_click(move |_, _, cx| navigate(tab, View::Main, link.clone(), cx))
}

pub fn lines(id: &'static str, now: &Now, cx: &App) -> Div {
    let lines = now.items.iter().enumerate();
    div()
        .flex()
        .flex_col()
        .gap(rem_px(2.))
        .mx(rem_px(-6.))
        .children(lines.map(|(i, item)| line((id, i), item, cx)))
}

pub fn checks(now: &Now, cx: &App) -> Div {
    let t = theme(cx);
    let unread = now.unread();
    div()
        .flex()
        .flex_col()
        .gap(rem_px(4.))
        .children(now.read().map(|read| footnote(read, cx)))
        .when(!unread.is_empty(), |d| {
            d.child(
                footnote("Not fully checked:", cx)
                    .text_color(t.text)
                    .font_weight(t.weight_semibold),
            )
        })
        .children(unread.into_iter().map(|line| footnote(line, cx)))
}

pub fn reading(cx: &App) -> Div {
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(rem_px(8.))
        .child(spinner(cx))
        .child(footnote("Reading what needs attention…", cx))
}
