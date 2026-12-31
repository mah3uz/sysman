pub mod about;
pub mod answer;
pub mod app_icon;
pub mod button;
pub mod callout;
pub mod card;
pub mod chain;
pub mod chip;
pub mod confirm;
pub mod detail_sheet;
pub mod fold;
pub mod hint;
pub mod inspector;
pub mod keys;
pub mod legend;
pub mod link_line;
pub mod listening;
pub mod mark;
pub mod now;
pub mod open_files;
pub mod panel;
pub mod permission;
pub mod popover;
pub mod range;
pub mod ring;
pub mod rows;
pub mod save;
pub mod segmented;
pub mod sheet;
pub mod sidebar;
pub mod sidebar_list;
pub mod state;
pub mod table;
pub mod tally;
pub mod text;
pub mod text_sheet;
pub mod timeline;
pub mod toolbar;

use gpui::{Pixels, Styled};

use crate::ui::theme::Theme;

/// gpui's border helpers take whole pixels; hairlines are 0.5 px.
pub fn hairline<E: Styled>(mut e: E, width: Pixels) -> E {
    let w = Some(width.into());
    let edges = &mut e.style().border_widths;
    (edges.top, edges.right, edges.bottom, edges.left) = (w, w, w, w);
    e
}

pub fn hairline_top<E: Styled>(mut e: E, t: &Theme) -> E {
    e.style().border_widths.top = Some(t.hairline_width.into());
    e.border_color(t.hairline)
}

pub fn hairline_bottom<E: Styled>(mut e: E, t: &Theme) -> E {
    e.style().border_widths.bottom = Some(t.hairline_width.into());
    e.border_color(t.hairline)
}

pub fn hairline_left<E: Styled>(mut e: E, t: &Theme) -> E {
    e.style().border_widths.left = Some(t.hairline_width.into());
    e.border_color(t.hairline)
}

pub fn hairline_right<E: Styled>(mut e: E, t: &Theme) -> E {
    e.style().border_widths.right = Some(t.hairline_width.into());
    e.border_color(t.hairline)
}
