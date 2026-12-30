use gpui::{
    App, Div, InteractiveElement, ParentElement, SharedString, Stateful, StatefulInteractiveElement, Styled, div,
    prelude::FluentBuilder,
};
use gpui_component::{Icon, Sizable};
use gpui_kit_assets::IconName;

use crate::ui::theme::{rem_px, theme};

pub fn sidebar_list(id: &'static str, cx: &App) -> Stateful<Div> {
    let t = theme(cx);
    div()
        .id(id)
        .size_full()
        .overflow_y_scroll()
        .flex()
        .flex_col()
        .px(rem_px(8.))
        .pb(rem_px(12.))
        .bg(t.panel.opacity(0.5))
        .border_r_1()
        .border_color(t.hairline)
}

pub fn group(title: &str, cx: &App) -> Div {
    let t = theme(cx);
    div()
        .px(rem_px(8.))
        .pt(rem_px(14.))
        .pb(rem_px(4.))
        .text_size(t.small_caption)
        .font_weight(t.weight_semibold)
        .text_color(t.text_secondary)
        .child(title.to_uppercase())
}

pub fn item(
    id: impl Into<SharedString>,
    icon: IconName,
    label: impl Into<SharedString>,
    selected: bool,
    cx: &App,
) -> Stateful<Div> {
    let t = theme(cx);
    div()
        .id(gpui::ElementId::Name(id.into()))
        .flex_shrink_0()
        .h(rem_px(24.))
        .flex()
        .flex_row()
        .items_center()
        .gap(rem_px(7.))
        .px(rem_px(8.))
        .rounded(rem_px(6.))
        .text_size(t.caption)
        .cursor_pointer()
        .when(selected, |d| d.bg(t.selection))
        .when(!selected, |d| d.hover(|d| d.bg(t.card)))
        .child(Icon::new(icon).xsmall().text_color(t.text_secondary))
        .child(div().flex_1().min_w_0().truncate().child(label.into()))
}

pub fn item_count(n: impl Into<SharedString>, cx: &App) -> Div {
    let t = theme(cx);
    div()
        .text_size(t.small_caption)
        .text_color(t.text_tertiary)
        .font_features(t.numbers.clone())
        .child(n.into())
}

/// Under an [`item`] whose count alone would mislead, such as a zero that was never counted.
pub fn item_note(text: impl Into<SharedString>, cx: &App) -> Div {
    let t = theme(cx);
    div()
        .pl(rem_px(29.))
        .pr(rem_px(8.))
        .pb(rem_px(3.))
        .text_size(t.small_caption)
        .text_color(t.text_tertiary)
        .child(text.into())
}
