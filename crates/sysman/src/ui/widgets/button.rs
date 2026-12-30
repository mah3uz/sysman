use gpui::{App, ElementId, SharedString, Styled};
use gpui_component::Sizable;
use gpui_component::button::Button;

use crate::ui::theme::theme;
use crate::ui::widgets::hairline;

/// A button inside a panel. The component library's plain one has almost the panel's own colour there.
pub fn button(id: impl Into<ElementId>, label: impl Into<SharedString>, cx: &App) -> Button {
    let t = theme(cx);
    hairline(
        Button::new(id)
            .small()
            .flex_shrink_0()
            .label(label)
            .bg(t.card_hover)
            .border_color(t.control_border),
        t.hairline_width,
    )
}
