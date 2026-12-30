use gpui::{AnyElement, App, Div, Entity, ParentElement, Rems, Styled, div};
use gpui_component::button::Button;
use gpui_component::input::{Input, InputState};
use gpui_component::{Disableable, Icon, Selectable, Sizable};
use gpui_kit_assets::IconName;

use crate::ui::theme::{rem_px, theme};
use crate::ui::widgets::ring::field_ring;
use crate::ui::widgets::sidebar::Sidebar;
use crate::ui::widgets::{hairline_bottom, hairline_top};

const HEIGHT: f32 = 44.;
const STATUS_HEIGHT: f32 = 26.;
const FIELD_RADIUS: Rems = rem_px(8.);

pub fn toolbar(cx: &App) -> Div {
    hairline_bottom(
        div()
            .flex()
            .flex_row()
            .items_center()
            .flex_shrink_0()
            .h(rem_px(HEIGHT))
            .px(rem_px(14.))
            .gap(rem_px(8.)),
        theme(cx),
    )
}

pub fn status_bar(cx: &App) -> Div {
    let t = theme(cx);
    hairline_top(
        div()
            .flex()
            .flex_row()
            .items_center()
            .flex_shrink_0()
            .gap(rem_px(14.))
            .h(rem_px(STATUS_HEIGHT))
            .px(rem_px(14.))
            .text_size(t.small_caption)
            .text_color(t.text_secondary)
            .font_features(t.numbers.clone()),
        t,
    )
}

pub fn search_field(input: Option<&Entity<InputState>>, chips: impl IntoIterator<Item = AnyElement>, cx: &App) -> Div {
    field(IconName::Search, input, chips, cx)
}

pub fn field(
    icon: IconName,
    input: Option<&Entity<InputState>>,
    chips: impl IntoIterator<Item = AnyElement>,
    cx: &App,
) -> Div {
    let t = theme(cx);
    div()
        .relative()
        .h(rem_px(30.))
        .flex_1()
        .min_w(rem_px(180.))
        .max_w(rem_px(520.))
        .flex()
        .flex_row()
        .items_center()
        .gap(rem_px(4.))
        .pl(rem_px(9.))
        .pr(rem_px(2.))
        .rounded(FIELD_RADIUS)
        .bg(if t.mode.is_dark() { t.card } else { t.panel })
        .border_1()
        .border_color(t.control_border)
        .child(Icon::new(icon).small().text_color(t.text_secondary))
        .children(chips)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .children(input.map(|s| Input::new(s).appearance(false).small().cleanable(true))),
        )
        .children(input.map(|s| field_ring(s, FIELD_RADIUS)))
}

pub fn sidebar_button(sidebar: &Entity<Sidebar>, cx: &App) -> Button {
    let shown = !sidebar.read(cx).collapsed();
    let sidebar = sidebar.downgrade();
    Button::new("sidebar-toggle")
        .small()
        .icon(Icon::new(IconName::PanelLeft))
        .selected(shown)
        .tooltip(if shown { "Hide sidebar" } else { "Show sidebar" })
        .on_click(move |_, _, cx| {
            sidebar.update(cx, |s, cx| s.toggle(cx)).ok();
        })
}

pub fn inspector_button(button: Button, row: &str, selected: bool, open: bool) -> Button {
    let article = if row.starts_with(['a', 'e', 'i', 'o', 'u']) {
        "an"
    } else {
        "a"
    };
    button
        .icon(Icon::new(if open {
            IconName::PanelRightClose
        } else {
            IconName::PanelRightOpen
        }))
        .disabled(!selected)
        .tab_stop(selected)
        .tooltip(match (open, selected) {
            (true, _) => "Hide details".to_string(),
            (false, true) => format!("Show details of the selected {row}"),
            (false, false) => format!("Select {article} {row} to see its details"),
        })
}
