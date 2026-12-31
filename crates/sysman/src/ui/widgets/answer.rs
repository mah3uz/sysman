use gpui::{
    AnyElement, App, Div, Hsla, IntoElement, ParentElement, SharedString, Styled, div, prelude::FluentBuilder, px,
};
use gpui_kit_assets::IconName;

use crate::ui::theme::{rem_px, theme};
use crate::ui::widgets::callout::tile;
use crate::ui::widgets::hairline_top;
use crate::ui::widgets::mark::{Tone, dot, row_mark};
use crate::ui::widgets::panel::caption_label;
use crate::ui::widgets::rows::cell;
use crate::ui::widgets::text::{body, footnote, mono, said};

/// What was found, in one sentence; callers add how sure that is.
pub fn headline(icon: IconName, tint: Hsla, text: impl Into<SharedString>, cx: &App) -> Div {
    let t = theme(cx);
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(rem_px(12.))
        .child(tile(icon, tint))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_size(t.card_value)
                .font_weight(t.weight_semibold)
                .child(said(text)),
        )
}

pub fn part(label: &str, cx: &App) -> Div {
    div().flex().flex_col().gap(rem_px(8.)).child(caption_label(label, cx))
}

pub fn bullet(text: impl Into<SharedString>, cx: &App) -> Div {
    div()
        .flex()
        .flex_row()
        .items_start()
        .gap(rem_px(9.))
        .child(dot(theme(cx).text_tertiary, 4.).mt(rem_px(8.)))
        .child(body("", cx).min_w_0().child(said(text)))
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
                .child(body("", cx).child(said(title)).font_weight(t.weight_medium))
                .when(!detail.is_empty(), |d| d.child(footnote("", cx).child(said(detail)))),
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
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(rem_px(10.))
        .text_size(t.caption)
        .font_features(t.numbers.clone())
        .child(row_mark(tone, t))
        .child(cell(at, 54., cx))
        .child(cell(from, 80., cx).truncate())
        .child(mono(text, cx).flex_1().min_w_0().truncate())
}

pub fn log_lines(lines: impl IntoIterator<Item = Div>) -> AnyElement {
    div()
        .flex()
        .flex_col()
        .gap(rem_px(4.))
        .children(lines)
        .into_any_element()
}
