use gpui::{ElementId, Styled};
use gpui_component::popover::Popover;

use crate::ui::theme::{Theme, rem_px};

/// The panel a toolbar or picker button opens.
pub fn popover(id: impl Into<ElementId>, t: &Theme) -> Popover {
    Popover::new(id)
        .bg(t.tooltip)
        .text_color(t.text)
        .border_1()
        .border_color(t.control_border)
        .rounded(t.card_radius)
        .shadow_lg()
        .p(rem_px(14.))
}
