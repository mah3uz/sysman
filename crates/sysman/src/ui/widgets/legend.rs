use gpui::{
    App, Background, Div, ElementId, Hsla, InteractiveElement, IntoElement, ParentElement, SharedString, Stateful,
    Styled, div, px,
};

use crate::ui::theme::{rem_px, theme};

/// One thing a chart draws: its swatch, then its name.
pub fn item(swatch: Div, name: impl Into<SharedString>) -> Div {
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(rem_px(6.))
        .child(swatch.flex_shrink_0())
        .child(div().min_w_0().truncate().child(name.into()))
}

pub fn line(colour: Hsla) -> Div {
    div().w(rem_px(14.)).h(rem_px(2.)).rounded(px(1.)).bg(colour)
}

pub fn band(colour: Hsla) -> Div {
    div().w(rem_px(14.)).h(rem_px(8.)).rounded(rem_px(2.)).bg(colour)
}

pub fn square(fill: impl Into<Background>) -> Div {
    div()
        .size(rem_px(8.))
        .rounded(rem_px(2.))
        .overflow_hidden()
        .bg(fill.into())
}

/// "Average (15 s)" line swatch and "Recorded range" band swatch, under every trend chart.
pub fn legend(width_s: i64, cx: &App) -> impl IntoElement {
    let t = theme(cx);
    let step = if width_s < 60 {
        format!("{width_s} s")
    } else if width_s < 3600 {
        format!("{} min", width_s / 60)
    } else {
        format!("{} h", width_s / 3600)
    };
    div()
        .flex()
        .flex_row()
        .gap(rem_px(16.))
        .text_size(t.small_caption)
        .text_color(t.text_secondary)
        .child(item(line(t.text_secondary), format!("Average ({step})")))
        .child(item(band(t.text_secondary.opacity(0.3)), "Recorded range"))
}

/// One series of a chart: its fill as drawn, its name and its total.
pub fn series(
    id: impl Into<ElementId>,
    fill: Background,
    name: impl Into<SharedString>,
    value: impl Into<SharedString>,
    cx: &App,
) -> Stateful<Div> {
    let t = theme(cx);
    item(square(fill), name)
        .id(id)
        .flex_shrink_0()
        .max_w(rem_px(220.))
        .text_size(t.small_caption)
        .font_features(t.numbers.clone())
        .child(div().flex_shrink_0().text_color(t.text_secondary).child(value.into()))
}
