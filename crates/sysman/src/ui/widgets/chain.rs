use gpui::{
    App, Div, InteractiveElement, IntoElement, ParentElement, Role, SharedString, StatefulInteractiveElement, Styled,
    div, prelude::FluentBuilder,
};
use gpui_component::{Icon, Sizable};
use gpui_kit_assets::IconName;

use crate::ui::widgets::mark::ToneColour as _;
use crate::ui::context::Link;
use crate::ui::shell::{Tab, navigate};
use crate::ui::theme::{rem_px, theme};
use crate::ui::views::View;
use crate::ui::widgets::hairline;
use crate::ui::widgets::mark::{Tone, status};

pub struct Part {
    pub icon: IconName,
    pub name: SharedString,
    pub tone: Tone,
    pub word: SharedString,
    /// The screen that shows it.
    pub to: Option<(Tab, Link)>,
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
                    .id(("chain", i))
                    .role(if part.to.is_some() { Role::Button } else { Role::Label })
                    .aria_label(format!("{}: {}", part.name, part.word))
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
            .when_some(part.to.clone(), |d, (tab, link)| {
                d.cursor_pointer()
                    .tab_index(0)
                    .hover(|d| d.bg(t.card_hover))
                    .focus_visible(|d| d.border_color(t.blue))
                    .on_click(move |_, _, cx| navigate(tab, View::Main, link.clone(), cx))
            })
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(rem_px(6.))
                    .text_size(t.caption)
                    .font_weight(t.weight_medium)
                    .child(Icon::new(part.icon).xsmall().text_color(t.text_secondary))
                    .child(div().min_w_0().truncate().child(part.name.clone())),
            )
            .child(
                status(colour, part.word.clone())
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_size(t.small_caption)
                    .text_color(t.text_secondary)
                    .when(failing, |d| d.text_color(t.ink(colour))),
            );
            next.map(IntoElement::into_any_element)
                .into_iter()
                .chain([cell.into_any_element()])
        }))
}
