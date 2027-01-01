use gpui::{
    AnyElement, App, Div, ElementId, Hsla, InteractiveElement, IntoElement, ParentElement, Role, SharedString,
    Stateful, StatefulInteractiveElement, Styled, div, px, transparent_black,
};
use gpui_component::Icon;
use gpui_kit_assets::IconName;

use crate::ui::theme::{rem_px, theme};

pub fn link_line(
    id: impl Into<ElementId>,
    icon: IconName,
    tint: Hsla,
    text: impl Into<SharedString>,
    cx: &App,
) -> Stateful<Div> {
    link_line_of(id, [glyph(icon, tint, cx)], text, cx)
}

/// What tells the kind or the state of a line.
pub fn glyph(icon: IconName, tint: Hsla, cx: &App) -> AnyElement {
    let icon = Icon::new(icon).size_3p5().flex_shrink_0();
    div()
        .flex_shrink_0()
        .debug_selector(|| "state".into())
        .child(icon.text_color(theme(cx).ink(tint)))
        .into_any_element()
}

/// As [`link_line`] with what stands before the words, such as the card of the program they name.
pub fn link_line_of(
    id: impl Into<ElementId>,
    front: impl IntoIterator<Item = AnyElement>,
    text: impl Into<SharedString>,
    cx: &App,
) -> Stateful<Div> {
    let text = text.into();
    link_line_with(id, front, text.clone(), text, cx)
}

/// As [`link_line_of`] with words that are drawn in a way of their own; `name` is what they say.
pub fn link_line_with(
    id: impl Into<ElementId>,
    front: impl IntoIterator<Item = AnyElement>,
    name: SharedString,
    words: impl IntoElement,
    cx: &App,
) -> Stateful<Div> {
    let t = theme(cx);
    div()
        .id(id)
        .role(Role::Button)
        .aria_label(name)
        .flex()
        .flex_row()
        .items_center()
        .gap(rem_px(8.))
        .px(rem_px(6.))
        .py(rem_px(2.))
        .rounded(px(4.))
        .border_1()
        .border_color(transparent_black())
        .text_size(t.body)
        .cursor_pointer()
        .tab_index(0)
        .hover(|d| d.bg(t.card_hover))
        .focus_visible(|d| d.border_color(t.blue))
        .children(front)
        .child(div().flex_1().min_w_0().overflow_hidden().child(words))
}
