use gpui::{
    App, Context, DismissEvent, Div, ElementId, Entity, InteractiveElement, Role, Stateful, StatefulInteractiveElement,
    Styled, Subscription, WeakEntity, div, prelude::FluentBuilder,
};
use gpui_component::menu::PopupMenu;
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
        .text_size(t.body)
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

/// A panel is `overlay_closable` only without one: a press on a menu over its edge would close both before it counts.
#[derive(Default)]
pub struct InnerMenu(Option<(WeakEntity<PopupMenu>, Subscription)>);

impl InnerMenu {
    pub fn opened(&mut self, menu: &Entity<PopupMenu>, cx: &mut Context<Self>) {
        let closed = cx.subscribe(menu, |this, _, _: &DismissEvent, cx| {
            this.0 = None;
            cx.notify();
        });
        self.0 = Some((menu.downgrade(), closed));
        cx.notify();
    }

    pub fn is_open(&self) -> bool {
        self.0.as_ref().is_some_and(|(menu, _)| menu.upgrade().is_some())
    }
}
