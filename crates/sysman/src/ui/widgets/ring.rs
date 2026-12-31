use gpui::{
    App, Div, Entity, Focusable, Hsla, InteractiveElement, IntoElement, Rems, RenderOnce, Stateful, Styled, Window,
    div, prelude::FluentBuilder, px, transparent_black,
};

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
