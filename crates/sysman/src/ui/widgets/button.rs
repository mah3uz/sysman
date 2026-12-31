use gpui::{App, ElementId, ParentElement, SharedString, Styled, div};
use gpui_component::Sizable;
use gpui_component::button::{Button, ButtonCustomVariant, ButtonVariants};

use crate::ui::theme::theme;
use crate::ui::widgets::hairline;

/// A button inside a panel. The component library's plain one has almost the panel's own colour there.
pub fn button(id: impl Into<ElementId>, label: impl Into<SharedString>, cx: &App) -> Button {
    let t = theme(cx);
    let button = hairline(
        Button::new(id)
            .small()
            .flex_shrink_0()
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
    );
    labelled(button, label, cx)
}

/// An icon-only button has no words, so its tooltip is also its name.
pub fn named(button: Button, name: impl Into<SharedString>) -> Button {
    let name = name.into();
    button.accessibility_label(name.clone()).tooltip(name)
}

/// The component library sets its own size for a button's label, larger than the text around it here.
pub fn labelled(button: Button, label: impl Into<SharedString>, cx: &App) -> Button {
    let label = label.into();
    button
        .accessibility_label(label.clone())
        .child(div().text_size(theme(cx).panel_title).child(label))
}
