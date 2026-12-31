use gpui::{
    App, Div, Entity, Focusable, Hsla, InteractiveElement, IntoElement, Rems, RenderOnce, Role, SharedString, Stateful,
    StatefulInteractiveElement, Styled, Window, div, prelude::FluentBuilder, px, transparent_black,
};
use gpui_component::input::InputState;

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
pub struct FieldRing {
    input: Entity<InputState>,
    radius: Rems,
}

/// Goes last into the `relative` box of a field, over its border, and is seen while the field has the keys.
pub fn field_ring(input: &Entity<InputState>, radius: Rems) -> FieldRing {
    let input = input.clone();
    FieldRing { input, radius }
}

impl RenderOnce for FieldRing {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let typing = self.input.read(cx).focus_handle(cx).is_focused(window);
        div()
            .absolute()
            .inset(px(-1.))
            .rounded(self.radius)
            .when(typing, |d| d.border_1().border_color(theme(cx).blue))
    }
}
