use gpui::{App, Div, Hsla, ParentElement, SharedString, Styled, div, px};
use gpui_component::{Icon, Sizable};
use gpui_kit_assets::IconName;

use crate::ui::theme::{rem_px, theme};
use crate::ui::widgets::text::to_select;

/// One thing worth saying, tinted by how much it matters; callers add what follows the text.
pub fn callout(
    icon: IconName,
    tint: Hsla,
    title: impl Into<SharedString>,
    detail: impl Into<SharedString>,
    cx: &App,
) -> Div {
    say(tinted(tint, cx), icon, tint, title.into(), detail.into(), cx)
}

/// What a [`callout`] says, without its panel.
pub fn saying(
    icon: IconName,
    tint: Hsla,
    title: impl Into<SharedString>,
    detail: impl Into<SharedString>,
    cx: &App,
) -> Div {
    let row = div().flex().flex_row().items_start().gap(rem_px(12.));
    say(row, icon, tint, title.into(), detail.into(), cx)
}

fn say(row: Div, icon: IconName, tint: Hsla, title: SharedString, detail: SharedString, cx: &App) -> Div {
    let t = theme(cx);
    row.child(tile(icon, tint)).child(
        div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(3.))
            .child(
                div()
                    .text_size(t.body)
                    .font_weight(t.weight_semibold)
                    .child(to_select(title, cx)),
            )
            .child(
                div()
                    .text_size(t.caption)
                    .text_color(t.text_secondary)
                    .child(to_select(detail, cx)),
            ),
    )
}

pub fn tinted(tint: Hsla, cx: &App) -> Div {
    div()
        .flex()
        .flex_row()
        .items_start()
        .gap(rem_px(12.))
        .p(rem_px(14.))
        .rounded(theme(cx).panel_radius)
        .bg(tint.opacity(0.08))
        .border_1()
        .border_color(tint.opacity(0.25))
}

pub fn tile(icon: IconName, tint: Hsla) -> Div {
    div()
        .flex_shrink_0()
        .size(rem_px(28.))
        .rounded(rem_px(8.))
        .bg(tint)
        .flex()
        .items_center()
        .justify_center()
        .child(Icon::new(icon).small().text_color(gpui::white()))
}
