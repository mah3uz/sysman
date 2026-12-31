use gpui::{
    App, ElementId, InteractiveElement, ParentElement, Role, SharedString, Stateful, StatefulInteractiveElement,
    Styled, Toggled, div, prelude::FluentBuilder,
};
use gpui_component::Icon;
use gpui_kit_assets::IconName;

use crate::ui::theme::{rem_px, theme};

/// A box in a row of a list. It is no stop of Tab: Space ticks the row that the arrow keys are on.
pub fn tick(id: impl Into<ElementId>, name: impl Into<SharedString>, on: bool, cx: &App) -> Stateful<gpui::Div> {
    let t = theme(cx);
    let square = div()
        .size(rem_px(15.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(rem_px(4.))
        .border_1()
        .border_color(if on { t.blue } else { t.text_secondary })
        .when(on, |d| {
            let check = Icon::new(IconName::Check).size(rem_px(11.));
            d.bg(t.blue).child(check.text_color(gpui::white()))
        });
    div()
        .id(id)
        .role(Role::CheckBox)
        .aria_label(name.into())
        .aria_toggled(if on { Toggled::True } else { Toggled::False })
        .size(rem_px(24.))
        .m(rem_px(-4.))
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .child(square)
}
