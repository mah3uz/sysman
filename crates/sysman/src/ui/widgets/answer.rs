use gpui::{
    AnyElement, App, Div, Hsla, InteractiveElement, IntoElement, ParentElement, Role, SharedString, Stateful,
    StatefulInteractiveElement, Styled, div, prelude::FluentBuilder, px,
};
use gpui_kit_assets::IconName;

use crate::ui::theme::sizes::BODY;
use crate::ui::theme::{rem_px, theme};
use crate::ui::widgets::callout::tile;
use crate::ui::widgets::hairline_top;
use crate::ui::widgets::mark::{Tone, dot, row_mark_said};
use crate::ui::widgets::panel::caption_label;
use crate::ui::widgets::text::{footnote_to_select, reading_to_select, to_select};

/// What was found, in one sentence; callers add how sure that is.
pub fn headline(icon: IconName, tint: Hsla, text: impl Into<SharedString>, cx: &App) -> Div {
    headline_of(tile(icon, tint), text, cx)
}

/// As [`headline`] with the card of the program or service it is about.
pub fn headline_of(front: impl IntoElement, text: impl Into<SharedString>, cx: &App) -> Div {
    let t = theme(cx);
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(rem_px(12.))
        .child(front)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_size(t.card_value)
                .font_weight(t.weight_semibold)
                .child(to_select(text)),
        )
}

pub fn part(label: &str, cx: &App) -> Div {
    div().flex().flex_col().gap(rem_px(8.)).child(part_title(label, cx))
}

/// A [`caption_label`] a screen reader can jump to.
pub fn part_title(label: &str, cx: &App) -> Stateful<Div> {
    div()
        .id(SharedString::from(label.to_owned()))
        .role(Role::Heading)
        .aria_label(label.to_owned())
        .child(caption_label(label, cx))
}

pub fn bullet(text: impl Into<SharedString>, cx: &App) -> Div {
    bullet_of(reading_to_select(text, cx), cx)
}

/// [`bullet`] before a text of another size.
pub fn bullet_of(text: Div, cx: &App) -> Div {
    div()
        .flex()
        .flex_row()
        .items_start()
        .gap(rem_px(9.))
        .child(dot(theme(cx).faint, 4.).mt(rem_px(9.)))
        .child(text.min_w_0())
}

/// A thing to do or that was done and what it means; its button goes in at the end.
pub fn step(first: bool, title: impl Into<SharedString>, detail: impl Into<SharedString>, cx: &App) -> Div {
    let t = theme(cx);
    let (title, detail) = (title.into(), detail.into());
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(rem_px(12.))
        .py(rem_px(8.))
        .when(!first, |d| hairline_top(d, t))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(2.))
                .child(reading_to_select(title, cx).font_weight(t.weight_medium))
                .when(!detail.is_empty(), |d| d.child(footnote_to_select(detail, cx))),
        )
}

pub fn log_line(
    tone: Tone,
    at: impl Into<SharedString>,
    from: impl Into<SharedString>,
    text: impl Into<SharedString>,
    cx: &App,
) -> Div {
    let t = theme(cx);
    let (at, from, text) = (at.into(), from.into(), text.into());
    let quiet = |width: f32| {
        div()
            .flex_shrink_0()
            .w(rem_px(width * BODY))
            .text_color(t.text_secondary)
    };
    let mark = SharedString::from(format!("log-line/{at}/{from}/{text}"));
    div()
        .flex()
        .flex_row()
        .items_start()
        .gap(rem_px(10.))
        .text_size(t.caption)
        .font_features(t.numbers.clone())
        .child(row_mark_said(mark, tone, t))
        .child(quiet(4.75).child(to_select(at)))
        .child(quiet(7.).child(to_select(from)))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .font_family(t.mono.clone())
                .child(to_select(text)),
        )
}

pub fn log_lines(lines: impl IntoIterator<Item = Div>) -> AnyElement {
    div()
        .flex()
        .flex_col()
        .gap(rem_px(4.))
        .children(lines)
        .into_any_element()
}
