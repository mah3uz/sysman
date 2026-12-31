use gpui::{
    App, Div, ElementId, InteractiveElement, Role, Stateful, StatefulInteractiveElement, Styled, div,
    prelude::FluentBuilder,
};
use gpui_component::popover::Popover;

use crate::ui::theme::{Theme, rem_px, theme};

fn surface<E: Styled>(e: E, t: &Theme) -> E {
    e.bg(t.tooltip)
        .text_color(t.text)
        .border_1()
        .border_color(t.control_border)
        .rounded(t.card_radius)
        .shadow_lg()
}

/// The list a field opens under itself, which leaves the focus in the field.
pub fn dropdown(t: &Theme) -> Div {
    surface(div(), t).flex().flex_col().p(rem_px(4.)).occlude()
}

pub fn option(id: impl Into<ElementId>, highlighted: bool, cx: &App) -> Stateful<Div> {
    let t = theme(cx);
    div()
        .id(id)
        .role(Role::ListBoxOption)
        .aria_selected(highlighted)
        .h(rem_px(24.))
        .flex()
        .flex_row()
        .items_center()
        .gap(rem_px(8.))
        .px(rem_px(8.))
        .rounded(rem_px(6.))
        .text_size(t.caption)
        .cursor_pointer()
        .when(highlighted, |d| d.bg(t.row_selected))
        .when(!highlighted, |d| d.hover(|d| d.bg(t.card_hover)))
}

/// Goes on a panel with things to press: the popover's own Enter and Space would only close it.
pub const PRESSING: &str = "Pressing";

/// The panel a toolbar or picker button opens.
pub fn popover(id: impl Into<ElementId>, t: &Theme) -> Popover {
    surface(Popover::new(id), t).p(rem_px(14.))
}
