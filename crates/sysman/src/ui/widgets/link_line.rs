use gpui::{
    App, Div, ElementId, Hsla, InteractiveElement, ParentElement, Role, SharedString, Stateful,
    StatefulInteractiveElement, Styled, div, px, transparent_black,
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
    let t = theme(cx);
    let text = text.into();
    div()
        .id(id)
        .role(Role::Button)
        .aria_label(text.clone())
        .flex()
        .flex_row()
        .items_center()
        .gap(rem_px(8.))
        .px(rem_px(6.))
        .py(rem_px(2.))
        .rounded(px(4.))
        .border_1()
        .border_color(transparent_black())
        .text_size(t.caption)
        .cursor_pointer()
        .tab_index(0)
        .hover(|d| d.bg(t.card_hover))
        .focus_visible(|d| d.border_color(t.blue))
        .child(Icon::new(icon).size_3p5().flex_shrink_0().text_color(t.ink(tint)))
        .child(div().flex_1().min_w_0().overflow_hidden().child(text))
}
