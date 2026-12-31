use gpui::{
    App, Div, Entity, Focusable, Hsla, InteractiveElement, IntoElement, Rems, RenderOnce, Role, SharedString, Stateful,
    StatefulInteractiveElement, Styled, Window, div, prelude::FluentBuilder, px, transparent_black,
};

use gpui_component::input::{IndentInline, OutdentInline};

use crate::ui::theme::theme;

/// Makes `control` a stop of Tab, with a ring while it was reached by keyboard. The ring takes no room.
pub fn ring(control: Stateful<Div>, colour: Hsla) -> Stateful<Div> {
    control
        .tab_index(0)
        .border_1()
        .mx(px(-1.))
        .border_color(transparent_black())
        .focus_visible(move |d| d.border_color(colour))
}

/// [`ring`] on something to press: it says what it is, and Enter or Space does what a click does.
pub fn press(control: Stateful<Div>, name: impl Into<SharedString>, colour: Hsla) -> Stateful<Div> {
    ring(control, colour)
        .my(px(-1.))
        .role(Role::Button)
        .aria_label(name.into())
}

/// For a block with a border or a shape of its own: named, a stop of Tab, and bordered while reached by keyboard.
pub fn stop(control: Stateful<Div>, name: impl Into<SharedString>, colour: Hsla) -> Stateful<Div> {
    let control = control.role(Role::Button).aria_label(name.into()).tab_index(0);
    control.focus_visible(move |d| d.border_1().border_color(colour))
}

#[derive(IntoElement)]
pub struct FieldRing<T: Focusable + 'static> {
    input: Entity<T>,
    radius: Rems,
}

/// Goes last into the `relative` box of a field, over its border, and is seen while the field has the keys.
pub fn field_ring<T: Focusable>(input: &Entity<T>, radius: Rems) -> FieldRing<T> {
    let input = input.clone();
    FieldRing { input, radius }
}

impl<T: Focusable + 'static> RenderOnce for FieldRing<T> {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let typing = self.input.read(cx).focus_handle(cx).is_focused(window);
        div()
            .absolute()
            .inset(px(-1.))
            .rounded(self.radius)
            .when(typing, |d| d.border_1().border_color(theme(cx).blue))
    }
}

/// A field of more lines would write a tab instead, and nobody without a mouse gets out of it.
pub fn tab_leaves(field: Div) -> Div {
    field
        .capture_action(|_: &IndentInline, window, cx| {
            window.focus_next(cx);
            cx.stop_propagation();
        })
        .capture_action(|_: &OutdentInline, window, cx| {
            window.focus_prev(cx);
            cx.stop_propagation();
        })
}
