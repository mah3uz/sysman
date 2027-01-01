use gpui::{
    App, ClickEvent, Div, ElementId, Hsla, InteractiveElement, ParentElement, Role, SharedString, Stateful,
    StatefulInteractiveElement, Styled, Window, div,
};
use gpui_component::tooltip::Tooltip;
use gpui_component::{Icon, Sizable};
use gpui_kit_assets::IconName;

use crate::ui::theme::{rem_px, theme};
use crate::ui::widgets::ring::ring;
use crate::ui::widgets::text::said;

pub const HEIGHT: f32 = 20.;
const MAX_WIDTH: f32 = 220.;

/// One condition in a field, ending in the button that takes it out.
pub fn chip(
    id: impl Into<ElementId>,
    fill: Hsla,
    content: Div,
    remove: &'static str,
    on_remove: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    cx: &App,
) -> Stateful<Div> {
    let t = theme(cx);
    div()
        .id(id)
        .flex_shrink_0()
        .max_w(rem_px(MAX_WIDTH))
        .h(rem_px(HEIGHT))
        .flex()
        .flex_row()
        .items_center()
        .gap(rem_px(4.))
        .pl(rem_px(6.))
        .pr(rem_px(3.))
        .rounded(rem_px(5.))
        .bg(fill)
        .text_size(t.caption)
        .child(content.min_w_0())
        .child(remove_button("remove", remove, cx).on_click(move |e, window, cx| {
            cx.stop_propagation();
            on_remove(e, window, cx);
        }))
}

/// What a [`chip`] says: the quiet name of what it filters, then the value.
pub fn words(key: impl Into<SharedString>, value: impl Into<SharedString>, cx: &App) -> Div {
    let t = theme(cx);
    div()
        .flex()
        .flex_row()
        .gap(rem_px(4.))
        .child(div().flex_shrink_0().text_color(t.text_secondary).child(said(key)))
        .child(
            div()
                .min_w_0()
                .truncate()
                .font_weight(t.weight_medium)
                .child(said(value)),
        )
}

pub fn remove_button(id: impl Into<ElementId>, tooltip: impl Into<SharedString>, cx: &App) -> Stateful<Div> {
    icon_button(id, IconName::X, tooltip, cx)
}

/// Seen over `group`, which the item has to be, or when reached by keyboard. `on_click` has to stop the event there.
pub fn button_on_hover(
    id: impl Into<ElementId>,
    icon: IconName,
    name: impl Into<SharedString>,
    group: impl Into<SharedString>,
    cx: &App,
) -> Stateful<Div> {
    let blue = theme(cx).blue;
    icon_button(id, icon, name, cx)
        .opacity(0.)
        .group_hover(group, |d| d.opacity(1.))
        .focus_visible(move |d| d.opacity(1.).border_color(blue))
}

fn icon_button(id: impl Into<ElementId>, icon: IconName, tooltip: impl Into<SharedString>, cx: &App) -> Stateful<Div> {
    let t = theme(cx);
    let tooltip = tooltip.into();
    ring(div().id(id), t.blue)
        // a margin below zero makes the row around it too narrow for its words
        .m_0()
        .role(Role::Button)
        .aria_label(tooltip.clone())
        .flex_shrink_0()
        .p(rem_px(2.))
        .rounded(rem_px(3.))
        .text_color(t.text_secondary)
        .hover(|d| d.bg(t.card_hover).text_color(t.text))
        .cursor_pointer()
        .child(Icon::new(icon).xsmall())
        .tooltip(move |window, cx| Tooltip::new(tooltip.clone()).build(window, cx))
}
