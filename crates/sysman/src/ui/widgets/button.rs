use gpui::{App, ElementId, SharedString, Styled};
use gpui_component::Sizable;
use gpui_component::button::{Button, ButtonCustomVariant, ButtonVariants};

use crate::ui::theme::theme;
use crate::ui::widgets::hairline;

/// A button inside a panel. The component library's plain one has almost the panel's own colour there.
pub fn button(id: impl Into<ElementId>, label: impl Into<SharedString>, cx: &App) -> Button {
    let t = theme(cx);
    hairline(
        Button::new(id)
            .small()
            .text_size(t.panel_title)
            .flex_shrink_0()
            .label(label)
            .custom(
                ButtonCustomVariant::new(cx)
                    .color(t.card_hover)
                    .foreground(t.text)
                    .hover(t.selection)
                    .active(t.card),
            )
            .bg(t.card_hover)
            .border_color(t.control_border),
        t.hairline_width,
    )
}
