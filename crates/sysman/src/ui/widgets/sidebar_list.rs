use gpui::{
    AnyElement, App, Div, Entity, InteractiveElement, ParentElement, Pixels, Role, SharedString, Stateful,
    StatefulInteractiveElement, Styled, TextRun, Window, div, prelude::FluentBuilder, px, transparent_black,
};
use gpui_component::button::Button;
use gpui_component::input::{Input, InputState};
use gpui_component::{Icon, Sizable};
use gpui_kit_assets::IconName;

use crate::ui::theme::sizes::{BODY, CAPTION, line as line_height};
use crate::ui::theme::{rem_px, theme};
use crate::ui::widgets::app_icon::card_width;
use crate::ui::widgets::chip::remove_button;
use crate::ui::widgets::ring::ring;
use crate::ui::widgets::text::said;

/// How high the card of a [`listed`] line is.
pub const MARK: f32 = 18.;
const ITEM_PAD: f32 = 8.;
const TITLE_LINES: usize = 2;
const TITLE_LINE: f32 = line_height(BODY);
/// Also holds a small button.
const BELOW: f32 = line_height(CAPTION) + 6.;
const LISTED_PAD: f32 = 6.;
const LISTED_GAP: f32 = 8.;
const LISTED_BUTTON: f32 = 20.;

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
        .text_size(t.caption)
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

/// An entry, as high as [`listed_size`] says, of a list that is one stop of Tab; `reached` is the one its keys are on.
#[expect(clippy::too_many_arguments)]
pub fn listed(
    id: impl Into<SharedString>,
    mark: AnyElement,
    title: impl Into<SharedString>,
    below: Div,
    button: Option<Button>,
    selected: bool,
    reached: bool,
    cx: &App,
) -> Stateful<Div> {
    let t = theme(cx);
    let ring = if reached { t.blue } else { transparent_black() };
    plain_line(id, selected, cx)
        .h_full()
        .items_center()
        .gap(rem_px(LISTED_GAP))
        .border_1()
        .mx(px(-1.))
        .border_color(ring)
        .child(mark)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .child(
                    div()
                        .line_height(rem_px(TITLE_LINE))
                        .font_weight(t.weight_medium)
                        .line_clamp(TITLE_LINES)
                        .text_ellipsis()
                        .child(title.into()),
                )
                .child(
                    below
                        .h(rem_px(BELOW))
                        .flex()
                        .flex_row()
                        .items_center()
                        .text_size(t.caption)
                        .text_color(t.text_secondary),
                ),
        )
        // the room is always kept, so that no title wraps anew under the pointer
        .child(
            div()
                .flex_shrink_0()
                .w(rem_px(LISTED_BUTTON))
                .flex()
                .justify_center()
                .children(button),
        )
}

/// How high a [`listed`] entry of this title is in a list of this width, and whether its title is cut.
pub fn listed_size(title: &str, width: Pixels, window: &Window, cx: &App) -> (Pixels, bool) {
    let t = theme(cx);
    let style = window.text_style();
    let run = TextRun {
        len: title.len(),
        font: gpui::Font {
            weight: t.weight_medium,
            ..style.font()
        },
        color: style.color,
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let scaled = |v: f32| rem_px(v).to_pixels(window.rem_size());
    let room = width - scaled(ITEM_PAD * 2. + LISTED_GAP * 2. + LISTED_BUTTON) - card_width(MARK, window);
    let texts = window.text_system();
    let shaped = texts.shape_text(title.to_owned().into(), t.body, &[run], Some(room), None);
    let lines = shaped.map_or(1, |all| all.iter().map(|line| line.wrap_boundaries().len() + 1).sum());
    let height = scaled(LISTED_PAD * 1.5 + TITLE_LINE * lines.min(TITLE_LINES) as f32 + BELOW);
    (height, lines > TITLE_LINES)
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
        .px(rem_px(ITEM_PAD))
        .rounded(rem_px(6.))
        .text_size(t.body)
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
