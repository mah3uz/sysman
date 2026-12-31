use gpui::{App, ElementId, InteractiveElement, ParentElement, Role, StatefulInteractiveElement, Styled, div};
use gpui_base::TestSupportExt as _;
use gpui_component::Icon;
use gpui_kit_assets::IconName;

use crate::ui::theme::{rem_px, theme};
use crate::ui::widgets::Block;
use crate::ui::widgets::ring::ring;
use crate::ui::widgets::text::{body, footnote};

/// One of the ways to begin that an empty page offers.
pub fn start_card<I: Into<ElementId>>(
    id: I,
    icon: IconName,
    title: &'static str,
    detail: &'static str,
    cx: &App,
) -> impl Block + use<I> {
    let t = theme(cx);
    let card = div()
        .id(id)
        .role(Role::Button)
        .aria_label(format!("{title}. {detail}"))
        .flex()
        .flex_row()
        .items_center()
        .gap(rem_px(12.))
        .px(rem_px(14.))
        .py(rem_px(10.))
        .rounded(t.card_radius)
        .bg(t.card)
        .cursor_pointer()
        .hover(|d| d.bg(t.card_hover))
        .child(
            Icon::new(icon)
                .size(rem_px(18.))
                .flex_shrink_0()
                .text_color(t.text_secondary),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .child(body(title, cx))
                .child(footnote(detail, cx)),
        )
        .child(
            Icon::new(IconName::ChevronRight)
                .size(rem_px(14.))
                .flex_shrink_0()
                .text_color(t.text_tertiary),
        );
    ring(card, t.blue).test_support()
}
