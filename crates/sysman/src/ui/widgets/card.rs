use gpui::{
    App, Div, Hsla, InteractiveElement, ParentElement, Role, SharedString, Stateful, StatefulInteractiveElement,
    Styled, div,
};
use gpui_component::{Icon, Sizable};
use gpui_kit_assets::IconName;

use crate::charts::sparkline::Sparkline;
use crate::ui::theme::{rem_px, theme};
use crate::ui::widgets::hairline;
use crate::ui::widgets::panel::caption_label;

pub fn metric_card(
    id: &'static str,
    label: &str,
    color: Hsla,
    value: impl Into<SharedString>,
    spark: Sparkline,
    cx: &App,
) -> Stateful<Div> {
    let t = theme(cx);
    let value = value.into();
    card(id, label, color, cx)
        .role(Role::Button)
        .aria_label(format!("{label}: {value}"))
        .child(
            div()
                .text_size(t.card_value)
                .font_weight(t.weight_semibold)
                .font_features(t.numbers.clone())
                .child(value),
        )
        .child(spark)
}

/// The card frame and its dotted caption row; callers add the body.
pub fn card(id: &'static str, label: &str, color: Hsla, cx: &App) -> Stateful<Div> {
    let t = theme(cx);
    let hover = (t.card_hover, color.opacity(0.45));
    let focus = t.blue;
    hairline(
        div()
            .id(id)
            .tab_index(0)
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(rem_px(5.))
            .py(t.card_padding_y)
            .px(t.card_padding_x)
            .rounded(t.card_radius)
            // raised like a panel: it sits on the window, where a card's tint would read as sunken in light
            .bg(t.panel)
            .border_color(t.hairline),
        t.hairline_width,
    )
    .hover(move |s| s.bg(hover.0).border_color(hover.1))
    .focus_visible(move |s| s.border_1().border_color(focus))
    .child(
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap(rem_px(5.))
            .child(div().flex_shrink_0().size(rem_px(6.)).rounded_full().bg(color))
            .child(div().min_w_0().truncate().child(caption_label(label, cx)))
            .child(div().flex_1())
            .child(Icon::new(IconName::Info).xsmall().text_color(t.text_tertiary)),
    )
}
