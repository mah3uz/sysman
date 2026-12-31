use gpui::{
    AnyElement, App, Div, Entity, InteractiveElement, ParentElement, Rems, StatefulInteractiveElement, Styled, div,
    prelude::FluentBuilder,
};
use gpui_component::button::Button;
use gpui_component::input::{Input, InputState};
use gpui_component::{Disableable, Icon, Selectable, Sizable};
use gpui_kit_assets::IconName;

use crate::ui::widgets::button::named;
use crate::ui::theme::{rem_px, theme};
use crate::ui::widgets::ring::field_ring;
use crate::ui::widgets::sidebar::Sidebar;
use crate::ui::widgets::{chip, hairline_bottom, hairline_top};

const HEIGHT: f32 = 44.;
const STATUS_HEIGHT: f32 = 26.;
const ROWS_SHOWN: f32 = 4.;
const TYPING_WIDTH: f32 = 110.;
const FIELD_RADIUS: Rems = rem_px(8.);

pub fn toolbar(cx: &App) -> Div {
    hairline_bottom(
        div()
            .flex()
            .flex_row()
            .items_center()
            .flex_shrink_0()
            .min_h(rem_px(HEIGHT))
            .px(rem_px(14.))
            .py(rem_px(6.))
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

/// `chips` are the field's conditions, which wrap; `clear` takes the place of the button that empties the text.
pub fn search_field(
    input: Option<&Entity<InputState>>,
    chips: Vec<AnyElement>,
    clear: Option<AnyElement>,
    cx: &App,
) -> Div {
    field(IconName::Search, input, chips, clear, cx)
}

pub fn field(
    icon: IconName,
    input: Option<&Entity<InputState>>,
    chips: Vec<AnyElement>,
    clear: Option<AnyElement>,
    cx: &App,
) -> Div {
    let t = theme(cx);
    div()
        .relative()
        .min_h(rem_px(30.))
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
        .child(Icon::new(icon).small().flex_shrink_0().text_color(t.text_secondary))
        .child(
            div()
                .id("search-conditions")
                .flex_1()
                .min_w_0()
                .max_h(rem_px(ROWS_SHOWN * (chip::HEIGHT + 4.) + 6.))
                .overflow_y_scroll()
                .flex()
                .flex_row()
                .flex_wrap()
                .items_center()
                .gap(rem_px(4.))
                .when(!chips.is_empty(), |d| d.py(rem_px(4.)))
                .children(chips)
                .child(
                    div()
                        .flex_1()
                        .min_w(rem_px(TYPING_WIDTH))
                        .children(input.map(|s| Input::new(s).appearance(false).small().cleanable(clear.is_none()))),
                ),
        )
        .children(clear)
        .children(input.map(|s| field_ring(s, FIELD_RADIUS)))
}

pub fn sidebar_button(sidebar: &Entity<Sidebar>, cx: &App) -> Button {
    let shown = !sidebar.read(cx).collapsed();
    let sidebar = sidebar.downgrade();
    named(
        Button::new("sidebar-toggle"),
        if shown { "Hide sidebar" } else { "Show sidebar" },
    )
        .small()
        .icon(Icon::new(IconName::PanelLeft))
        .selected(shown)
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
    let name = match (open, selected) {
        (true, _) => "Hide details".to_string(),
        (false, true) => format!("Show details of the selected {row}"),
        (false, false) => format!("Select {article} {row} to see its details"),
    };
    named(button, name)
        .icon(Icon::new(if open {
            IconName::PanelRightClose
        } else {
            IconName::PanelRightOpen
        }))
        .disabled(!selected)
        .tab_stop(selected)
}
