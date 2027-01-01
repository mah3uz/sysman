use gpui::{App, Hsla, InteractiveElement, ParentElement, SharedString, Stateful, Styled, div, prelude::FluentBuilder};
use gpui::{ElementId, px, relative};

use crate::ui::theme::sizes::BODY;
use crate::ui::theme::{rem_px, theme};
use crate::ui::widgets::rows::ROW;

const LABEL: f32 = 15.25 * BODY;
const COUNT: f32 = 4.75 * BODY;
const THICK: f32 = 9.;

pub struct Bar<const N: usize> {
    pub label: SharedString,
    pub count: SharedString,
    pub parts: [u64; N],
    pub chosen: bool,
}

/// One of the largest, its bar measured against `most`; `least` is the pixels a part keeps however few it counts.
pub fn bar<const N: usize>(
    id: impl Into<ElementId>,
    bar: Bar<N>,
    colours: [Hsla; N],
    least: [f32; N],
    most: u64,
    cx: &App,
) -> Stateful<gpui::Div> {
    let t = theme(cx);
    let total = bar.parts.iter().sum::<u64>() as f32;
    let parts = bar.parts.into_iter().zip(colours.into_iter().zip(least));
    let parts = parts.filter(|(n, _)| *n > 0).map(|(n, (colour, least))| {
        div()
            .h_full()
            .w(relative(n as f32 / total))
            .min_w(px(least.max(1.)))
            .bg(colour)
    });
    div()
        .id(id)
        .h(rem_px(ROW))
        .px(rem_px(4.))
        .flex()
        .flex_row()
        .items_center()
        .gap(rem_px(8.))
        .rounded(rem_px(4.))
        .text_size(t.body)
        .cursor_pointer()
        .when(bar.chosen, |d| d.bg(t.row_selected))
        .when(!bar.chosen, |d| d.hover(|d| d.bg(t.card)))
        .child(div().w(rem_px(LABEL)).flex_shrink_0().truncate().child(bar.label))
        .child(
            div().flex_1().min_w_0().h(rem_px(THICK)).child(
                div()
                    .h_full()
                    .w(relative(total / most.max(1) as f32))
                    .min_w(px(2.))
                    .flex()
                    .flex_row()
                    .rounded_r(px(2.))
                    .overflow_hidden()
                    .children(parts),
            ),
        )
        .child(
            div()
                .w(rem_px(COUNT))
                .flex_shrink_0()
                .text_right()
                .text_color(t.text_secondary)
                .font_features(t.numbers.clone())
                .child(bar.count),
        )
}
