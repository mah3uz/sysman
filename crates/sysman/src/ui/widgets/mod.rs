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
pub mod dismiss;
pub mod fold;
pub mod folder;
pub mod hint;
pub mod inspector;
pub mod keys;
pub mod layout;
pub mod legend;
pub mod lines;
pub mod link_line;
pub mod listening;
pub mod mark;
pub mod meter;
pub mod now;
pub mod open_files;
pub mod panel;
pub mod permission;
pub mod picture;
pub mod popover;
pub mod prose;
pub mod range;
pub mod ring;
pub mod rows;
pub mod save;
pub mod segmented;
pub mod sheet;
pub mod sidebar;
pub mod sidebar_list;
pub mod start_card;
pub mod state;
pub mod table;
pub mod tally;
pub mod text;
pub mod text_sheet;
pub mod tick;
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

/// What a screen reader would meet in the window: the elements that report themselves to tests.
#[cfg(test)]
pub(crate) fn met(cx: &mut gpui::VisualTestContext) -> Vec<gpui_base::test_support::ElementSnapshot> {
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    cx.update(|window, _| gpui_base::test_support::snapshots(window))
}

/// Things to press that would be read out as only "button": no use to who cannot see their icon.
#[cfg(test)]
pub(crate) fn nameless(all: &[gpui_base::test_support::ElementSnapshot]) -> Vec<String> {
    use gpui::Role;
    let pressed = [Role::Button, Role::Tab, Role::RadioButton, Role::Switch, Role::Link];
    all.iter()
        .filter(|e| e.role().is_some_and(|r| pressed.contains(&r)))
        .filter(|e| e.label().is_none_or(|l| l.trim().is_empty()))
        .map(|e| format!("{:?}", e.path()))
        .collect()
}

/// Enter and Space act when the key comes up, which a test keystroke alone never does.
#[cfg(test)]
pub(crate) fn press(key: &str, cx: &mut gpui::VisualTestContext) {
    cx.simulate_keystrokes(key);
    let keystroke = gpui::Keystroke::parse(key).expect("a key");
    cx.simulate_event(gpui::KeyUpEvent { keystroke });
    cx.run_until_parked();
}

/// A pressable block. `test_support` wraps it in another type where the tests' dependencies are built in.
pub trait Block: gpui::StatefulInteractiveElement + gpui::ParentElement + gpui::Styled + gpui::IntoElement {}

impl<E: gpui::StatefulInteractiveElement + gpui::ParentElement + gpui::Styled + gpui::IntoElement> Block for E {}
