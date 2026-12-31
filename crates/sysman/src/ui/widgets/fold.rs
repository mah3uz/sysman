use gpui::{App, Div, ElementId, ParentElement, SharedString, Window};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::{Icon, Sizable};
use gpui_kit_assets::IconName;

use crate::ui::widgets::inspector::actions;

/// The line that opens and closes what is kept out of the way; callers draw the rest under it while `open`.
pub fn fold(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    open: bool,
    on_toggle: impl Fn(&mut Window, &mut App) + 'static,
) -> Div {
    actions().child(
        Button::new(id)
            .ghost()
            .xsmall()
            .icon(Icon::new(if open {
                IconName::ChevronDown
            } else {
                IconName::ChevronRight
            }))
            .label(label)
            .toggled(open)
            .on_click(move |_, window, cx| on_toggle(window, cx)),
    )
}
