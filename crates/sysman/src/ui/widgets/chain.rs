use gpui::{App, Div, ParentElement, Styled, div, prelude::FluentBuilder};
use gpui_component::{Icon, Sizable};
use gpui_kit_assets::IconName;

use crate::ui::theme::{rem_px, theme};
use crate::ui::widgets::hairline;
use crate::ui::widgets::mark::{Tone, status};

pub struct Part {
    pub icon: IconName,
    pub name: &'static str,
    pub tone: Tone,
    pub word: &'static str,
}

/// Things that depend on each other, first to last, so the one that fails is seen in its place.
pub fn chain(parts: &[Part], cx: &App) -> Div {
    let t = theme(cx);
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(rem_px(4.))
        .children(parts.iter().enumerate().flat_map(|(i, part)| {
            let failing = matches!(part.tone, Tone::Bad | Tone::Warning);
            let colour = part.tone.colour(t);
            let next = (i > 0).then(|| {
                div()
                    .flex_shrink_0()
                    .child(Icon::new(IconName::ChevronRight).xsmall().text_color(t.text_tertiary))
            });
            let cell = hairline(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(rem_px(4.))
                    .py(rem_px(9.))
                    .px(rem_px(10.))
                    .rounded(t.card_radius)
                    .bg(if failing { colour.opacity(0.08) } else { t.card })
                    .border_color(if failing { colour.opacity(0.35) } else { t.hairline }),
                t.hairline_width,
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(rem_px(6.))
                    .text_size(t.caption)
                    .font_weight(t.weight_medium)
                    .child(Icon::new(part.icon).xsmall().text_color(t.text_secondary))
                    .child(div().min_w_0().truncate().child(part.name)),
            )
            .child(
                status(colour, part.word)
                    .text_size(t.small_caption)
                    .text_color(t.text_secondary)
                    .when(failing, |d| d.text_color(colour)),
            );
            next.into_iter().chain([cell])
        }))
}
