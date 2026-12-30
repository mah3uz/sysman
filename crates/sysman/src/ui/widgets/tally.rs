use gpui::{App, Div, Hsla, ParentElement, SharedString, Styled, div};

use crate::ui::theme::{rem_px, theme};
use crate::ui::widgets::hairline_bottom;
use crate::ui::widgets::mark::dot;

pub fn tallies(cx: &App) -> Div {
    let t = theme(cx);
    hairline_bottom(
        div()
            .flex()
            .flex_row()
            .flex_shrink_0()
            .flex_wrap()
            .items_center()
            .gap_x(rem_px(18.))
            .gap_y(rem_px(4.))
            .min_h(rem_px(38.))
            .py(rem_px(6.))
            .px(rem_px(14.))
            .text_size(t.caption)
            .font_features(t.numbers.clone()),
        t,
    )
}

/// `colour` marks the number as the one drawn in that colour below.
pub fn tally(
    value: impl Into<SharedString>,
    label: impl Into<SharedString>,
    colour: Option<Hsla>,
    cx: &App,
) -> Div {
    let t = theme(cx);
    div()
        .flex()
        .flex_row()
        .flex_shrink_0()
        .items_center()
        .gap(rem_px(5.))
        .children(colour.map(|c| dot(c, 6.)))
        .child(
            div()
                .flex()
                .flex_row()
                .items_baseline()
                .gap(rem_px(5.))
                .child(
                    div()
                        .text_size(t.card_value)
                        .font_weight(t.weight_semibold)
                        .child(value.into()),
                )
                .child(div().text_color(t.text_secondary).child(label.into())),
        )
}
