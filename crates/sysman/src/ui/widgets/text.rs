use std::panic::Location;

use gpui::{
    App, Div, ElementId, Hsla, InteractiveElement, IntoElement, ParentElement, Role, SharedString, Stateful,
    StatefulInteractiveElement, Styled, Text, Window, accesskit::Live as Politeness, div,
};
use gpui_base::{TestSupportExt as _, TextSelection};

use crate::ui::theme::{rem_px, theme};
use crate::ui::widgets::prose;

/// Words a screen reader can reach; a plain string child is drawn but never reported.
#[track_caller]
pub fn said(text: impl Into<SharedString>) -> Text {
    let text = text.into();
    // two of the same words from one line of code need a parent with an id of its own
    let id = ElementId::Name(format!("{}/{text}", Location::caller()).into());
    Text::new(id, text)
}

/// [`said`] that can be selected and copied, together with what stands around it.
#[track_caller]
pub fn to_select(text: impl Into<SharedString>) -> impl IntoElement {
    let text = text.into();
    let id = ElementId::Name(format!("{}/{text}", Location::caller()).into());
    div()
        .id(id)
        .min_w_0()
        .role(Role::Label)
        .aria_value(text.clone())
        .child(prose::as_is(text))
        .test_support()
}

/// Whether a click only ended a selection that began or ended on what was clicked.
pub fn is_selecting(window: &mut Window, cx: &mut App) -> bool {
    TextSelection::has_selection(window, cx)
}

/// What a screen reader says once it changes. A node of its own, as all inside a live region is read piece by piece.
pub fn announced(id: &'static str, spoken: impl Into<SharedString>) -> impl IntoElement {
    div()
        .id(id)
        .role(Role::Status)
        .aria_label(spoken)
        .a11y_synthetic_children(|node| node.parent_node().set_live(Politeness::Polite))
        .absolute()
        .size_0()
        .test_support()
}

fn plain(cx: &App) -> Div {
    let t = theme(cx);
    div().text_size(t.caption).text_color(t.text_secondary)
}

fn sentence(cx: &App) -> Div {
    div().text_size(theme(cx).body)
}

/// A small secondary line under a chart or value.
pub fn caption(text: impl Into<SharedString>, cx: &App) -> Div {
    plain(cx).child(text.into())
}

/// [`caption`] that a screen reader can reach.
#[track_caller]
pub fn caption_said(text: impl Into<SharedString>, cx: &App) -> Div {
    plain(cx).child(said(text))
}

/// Explanatory text, drawn as a [`caption`].
pub fn footnote(text: impl Into<SharedString>, cx: &App) -> Div {
    plain(cx).child(text.into())
}

/// [`footnote`] that a screen reader can reach.
#[track_caller]
pub fn footnote_said(text: impl Into<SharedString>, cx: &App) -> Div {
    plain(cx).child(said(text))
}

/// A sentence to be read, not scanned.
pub fn body(text: impl Into<SharedString>, cx: &App) -> Div {
    sentence(cx).child(text.into())
}

/// [`body`] that a screen reader can reach.
#[track_caller]
pub fn body_said(text: impl Into<SharedString>, cx: &App) -> Div {
    sentence(cx).child(said(text))
}

/// [`body`] that can be selected.
#[track_caller]
pub fn body_to_select(text: impl Into<SharedString>, cx: &App) -> Div {
    sentence(cx).child(to_select(text))
}

/// A paragraph of an answer, in the size of a conversation.
#[track_caller]
pub fn reading_to_select(text: impl Into<SharedString>, cx: &App) -> Div {
    div().text_size(theme(cx).reading).child(to_select(text))
}

/// [`footnote`] that can be selected.
#[track_caller]
pub fn footnote_to_select(text: impl Into<SharedString>, cx: &App) -> Div {
    plain(cx).child(to_select(text))
}

pub fn exact(cx: &App) -> Div {
    let t = theme(cx);
    div().font_family(t.mono.clone()).text_size(t.caption)
}

pub fn mono(text: impl Into<SharedString>, cx: &App) -> Div {
    exact(cx).child(text.into())
}

/// [`mono`] that a screen reader can reach.
#[track_caller]
pub fn mono_said(text: impl Into<SharedString>, cx: &App) -> Div {
    exact(cx).child(said(text))
}

/// A label and its value as one thing to a screen reader.
#[track_caller]
pub fn pair(label: &str, value: &str) -> Stateful<Div> {
    let name = format!("{}: {value}", label.trim_end_matches(':'));
    let id = ElementId::Name(format!("{}/{name}", Location::caller()).into());
    div().id(id).role(Role::Label).aria_label(name)
}

/// Label at the left, value at the right.
#[track_caller]
pub fn key_value(label: impl Into<SharedString>, value: impl Into<SharedString>, color: Hsla, cx: &App) -> Div {
    let t = theme(cx);
    let (label, value): (SharedString, SharedString) = (label.into(), value.into());
    let row = pair(&label, &value)
        .flex()
        .flex_row()
        .gap(rem_px(12.))
        .text_size(t.body)
        .child(div().flex_shrink_0().text_color(t.text_secondary).child(label))
        .child(div().flex_1())
        .child(
            div()
                .min_w_0()
                .truncate()
                .text_color(t.ink(color))
                .font_features(t.numbers.clone())
                .child(value),
        );
    div().child(row)
}

/// Label/value rows; a row with no value is left out.
pub fn facts(rows: Vec<(&str, Option<String>, Hsla)>, cx: &App) -> Div {
    div().flex().flex_col().gap(rem_px(7.)).children(
        rows.into_iter()
            .filter_map(|(label, value, color)| Some(key_value(label.to_owned(), value?, color, cx))),
    )
}

/// A thin capsule track filled to `fraction`, for a share of a whole.
pub fn proportion(fraction: f64, color: Hsla, cx: &App) -> Div {
    let t = theme(cx);
    div().w_full().h(rem_px(5.)).rounded_full().bg(t.card_hover).child(
        div()
            .h_full()
            .min_w(rem_px(4.))
            .w(gpui::relative(fraction.clamp(0., 1.) as f32))
            .rounded_full()
            .bg(color),
    )
}
