use gpui::{
    App, ClickEvent, Div, ElementId, InteractiveElement, IntoElement, ParentElement, Role, SharedString, Stateful,
    StatefulInteractiveElement, Styled, Window, div, px,
};
use gpui_component::tooltip::Tooltip;
use gpui_base::TestSupportExt as _;
use gpui_base::test_support::Observed;
use gpui_component::{Icon, Sizable};
use gpui_kit_assets::IconName;

use crate::ui::theme::{rem_px, theme};
use crate::ui::widgets::hairline;
use crate::ui::widgets::ring::ring;
use crate::ui::widgets::text::said;

/// A titled panel whose expand arrow opens a larger view of its chart; callers add the body as children.
pub fn panel(
    icon: IconName,
    title: impl Into<SharedString>,
    on_expand: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    cx: &App,
) -> Div {
    let title = title.into();
    let id = ElementId::Name(format!("expand-{title}").into());
    // every panel's arrow has the same tooltip, which alone would not say which is which
    let name = format!("Larger view of {title}");
    frame(cx).child(
        heading(icon, title, cx)
            .child(div().flex_1())
            .child(expand(id, on_expand, cx).aria_label(name)),
    )
}

pub fn expand(
    id: impl Into<ElementId>,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    cx: &App,
) -> Observed<Stateful<Div>> {
    let t = theme(cx);
    let hover = (t.card_hover, t.text);
    const OPENS: &str = "Opens a larger view with statistics and explanations";
    ring(div().id(id), t.blue)
        .my(px(-1.))
        .role(Role::Button)
        .aria_label(OPENS)
        .p(rem_px(3.))
        .rounded(rem_px(4.))
        .text_color(t.text_tertiary)
        .hover(move |d| d.bg(hover.0).text_color(hover.1))
        .child(Icon::new(IconName::Maximize2).xsmall())
        .tooltip(|window, cx| Tooltip::new(OPENS).build(window, cx))
        .on_click(on_click)
        .test_support()
}

/// A titled panel with nothing to expand.
pub fn section(icon: IconName, title: impl Into<SharedString>, cx: &App) -> Div {
    frame(cx).child(heading(icon, title.into(), cx))
}

/// A section with a one-line explanation under its title.
pub fn section_with(
    icon: IconName,
    title: impl Into<SharedString>,
    subtitle: impl Into<SharedString>,
    cx: &App,
) -> Div {
    let t = theme(cx);
    frame(cx).child(
        div()
            .flex()
            .flex_col()
            .gap(rem_px(2.))
            .child(heading(icon, title.into(), cx))
            .child(
                div()
                    .text_size(t.caption)
                    .text_color(t.text_secondary)
                    .child(subtitle.into()),
            ),
    )
}

pub fn frame(cx: &App) -> Div {
    let t = theme(cx);
    hairline(
        div()
            .flex()
            .flex_col()
            .gap(rem_px(14.))
            .p(t.panel_padding)
            .rounded(t.panel_radius)
            .bg(t.panel)
            .border_color(t.hairline),
        t.hairline_width,
    )
}

pub fn heading(icon: IconName, title: impl Into<SharedString>, cx: &App) -> Div {
    let t = theme(cx);
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(rem_px(7.))
        .child(Icon::new(icon).small().text_color(t.text_secondary))
        .child(
            div()
                .text_size(t.panel_title)
                .font_weight(t.weight_semibold)
                .child(said(title)),
        )
}

/// Uppercase caption label, as on cards and live readouts.
pub fn caption_label(text: &str, cx: &App) -> impl IntoElement + use<> {
    let t = theme(cx);
    div()
        .text_size(t.card_label)
        .font_weight(t.weight_semibold)
        .text_color(t.text_secondary)
        .child(text.to_uppercase())
}
