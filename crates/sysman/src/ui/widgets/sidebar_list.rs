use gpui::{
    App, Div, Entity, InteractiveElement, ParentElement, Role, SharedString, Stateful, StatefulInteractiveElement,
    Styled, div, prelude::FluentBuilder, px, transparent_black,
};
use gpui_component::input::{Input, InputState};
use gpui_component::{Icon, Sizable};
use gpui_kit_assets::IconName;

use crate::ui::theme::{rem_px, theme};
use crate::ui::widgets::chip::remove_button;
use crate::ui::widgets::ring::ring;
use crate::ui::widgets::text::said;

/// The ground of a left pane, for one where not all of it scrolls.
pub fn pane(cx: &App) -> Div {
    let t = theme(cx);
    div()
        .size_full()
        .flex()
        .flex_col()
        .bg(t.panel.opacity(0.5))
        .border_r_1()
        .border_color(t.hairline)
}

pub fn sidebar_list(id: &'static str, cx: &App) -> Stateful<Div> {
    pane(cx).id(id).overflow_y_scroll().px(rem_px(8.)).pb(rem_px(12.))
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
        .child(said(title.to_uppercase()))
}

/// A [`group`] title that folds what is under it; `note` stands at its end.
pub fn fold(id: &'static str, title: &str, open: bool, note: Option<&'static str>, cx: &App) -> Stateful<Div> {
    let t = theme(cx);
    let chevron = if open {
        IconName::ChevronDown
    } else {
        IconName::ChevronRight
    };
    let name = note.map_or_else(|| title.to_owned(), |note| format!("{title}, {note}"));
    group(title, cx)
        .id(id)
        .role(Role::Button)
        .aria_label(name)
        .aria_expanded(open)
        .flex()
        .flex_row()
        .items_center()
        .gap(rem_px(4.))
        .cursor_pointer()
        .hover(|d| d.text_color(t.text))
        .child(Icon::new(chevron).xsmall().text_color(t.text_tertiary))
        .child(div().flex_1())
        .children(note.map(|note| div().font_weight(t.weight_body).text_color(t.text_tertiary).child(note)))
}

/// The line under a shortened list that shows the rest.
pub fn more(id: impl Into<gpui::ElementId>, text: impl Into<SharedString>, cx: &App) -> Stateful<Div> {
    let t = theme(cx);
    let text = text.into();
    div()
        .id(id)
        .role(Role::Button)
        .aria_label(text.clone())
        .px(rem_px(8.))
        .py(rem_px(4.))
        .text_size(t.small_caption)
        .text_color(t.ink(t.blue))
        .cursor_pointer()
        .hover(|d| d.underline())
        .child(text)
}

pub fn item(
    id: impl Into<SharedString>,
    icon: IconName,
    label: impl Into<SharedString>,
    selected: bool,
    cx: &App,
) -> Stateful<Div> {
    let t = theme(cx);
    let label = label.into();
    line(id, selected, cx)
        .aria_label(label.clone())
        .child(Icon::new(icon).xsmall().text_color(t.text_secondary))
        .child(div().flex_1().min_w_0().truncate().child(label))
}

/// An [`item`] of a [`fold`]ed group, whose title says what it is; `hidden` strikes it out.
pub fn value_item(
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    selected: bool,
    hidden: bool,
    cx: &App,
) -> Stateful<Div> {
    let t = theme(cx);
    let label = label.into();
    let name = if hidden {
        format!("{label}, hidden")
    } else {
        label.to_string()
    };
    line(id, selected, cx).aria_label(name).pl(rem_px(24.)).child(
        div()
            .flex_1()
            .min_w_0()
            .truncate()
            .when(hidden, |d| d.line_through().text_color(t.text_secondary))
            .child(label),
    )
}

/// A line of a list that is one stop of Tab as a whole; `reached` is the line its keys are on.
pub fn listed(
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    selected: bool,
    reached: bool,
    cx: &App,
) -> Stateful<Div> {
    let ring = if reached { theme(cx).blue } else { transparent_black() };
    plain_line(id, selected, cx)
        .border_1()
        .mx(px(-1.))
        .border_color(ring)
        .child(div().flex_1().min_w_0().truncate().child(label.into()))
}

/// The field that stands in place of an item while its name is typed.
pub fn naming(input: &Entity<InputState>, cx: &App) -> Div {
    let t = theme(cx);
    div()
        .h(rem_px(26.))
        .flex()
        .items_center()
        .px(rem_px(4.))
        .rounded(rem_px(6.))
        .border_1()
        .border_color(t.blue.opacity(0.6))
        .bg(t.window)
        .child(Input::new(input).appearance(false).xsmall())
}

fn line(id: impl Into<SharedString>, selected: bool, cx: &App) -> Stateful<Div> {
    ring(plain_line(id, selected, cx), theme(cx).blue)
}

fn plain_line(id: impl Into<SharedString>, selected: bool, cx: &App) -> Stateful<Div> {
    let t = theme(cx);
    div()
        .id(gpui::ElementId::Name(id.into()))
        .role(Role::ListBoxOption)
        .aria_selected(selected)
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
}

/// Takes an item out of the list; seen while the pointer is over `group`, which the item has to be.
pub fn remove(id: impl Into<gpui::ElementId>, group: &'static str, tooltip: &'static str, cx: &App) -> Stateful<Div> {
    remove_button(id, tooltip, cx)
        .opacity(0.)
        .group_hover(group, |d| d.opacity(1.))
}

pub fn item_count(n: impl Into<SharedString>, cx: &App) -> Div {
    let t = theme(cx);
    div()
        .text_size(t.small_caption)
        .text_color(t.text_tertiary)
        .font_features(t.numbers.clone())
        .child(said(n))
}

/// Under an [`item`] whose count alone would mislead, such as a zero that was never counted.
#[track_caller]
pub fn item_note(text: impl Into<SharedString>, cx: &App) -> Div {
    let t = theme(cx);
    div()
        .pl(rem_px(29.))
        .pr(rem_px(8.))
        .pb(rem_px(3.))
        .text_size(t.small_caption)
        .text_color(t.text_tertiary)
        .child(said(text))
}
