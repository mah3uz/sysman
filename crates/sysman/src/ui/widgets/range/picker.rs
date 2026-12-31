use std::rc::Rc;

use gpui::{
    Anchor, App, ElementId, InteractiveElement, IntoElement, ParentElement, RenderOnce, SharedString, Stateful,
    StatefulInteractiveElement, Styled, Window, div, prelude::FluentBuilder,
};
use gpui_component::tooltip::Tooltip;
use gpui_component::{Icon, Selectable, Sizable};
use gpui_kit_assets::IconName;

use super::exact::Form;
use super::{Period, Range, Scope, go_live, link, linked, period, pick};
use crate::ui::theme::{rem_px, theme};
use crate::ui::widgets::popover::popover;
use crate::ui::widgets::ring::ring;

/// The range of `scope`: whether it follows the shared one, the presets, and an exact time.
#[derive(IntoElement)]
pub struct RangePicker(Scope);

pub fn range_picker(scope: Scope) -> RangePicker {
    RangePicker(scope)
}

fn frame(cx: &App) -> gpui::Div {
    let t = theme(cx);
    div()
        .flex()
        .flex_row()
        .flex_shrink_0()
        .p(rem_px(2.))
        .rounded(rem_px(6.))
        .bg(t.card)
        .text_size(t.caption)
}

fn segment(id: impl Into<ElementId>, selected: bool, cx: &App) -> Stateful<gpui::Div> {
    let t = theme(cx);
    div()
        .id(id)
        .h(rem_px(20.))
        .px(rem_px(8.))
        .flex()
        .items_center()
        .rounded(rem_px(4.))
        .when(selected, |d| d.bg(t.blue).text_color(gpui::white()))
        .when(!selected, |d| {
            d.text_color(t.text_secondary).hover(|d| d.text_color(t.text))
        })
}

fn control(id: impl Into<ElementId>, selected: bool, tip: impl Into<SharedString>, cx: &App) -> Stateful<gpui::Div> {
    let t = theme(cx);
    let tip = tip.into();
    ring(segment(id, selected, cx), if selected { t.text } else { t.blue })
        .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
}

/// Opens the form for an exact time; it shows that time while one is in force.
#[derive(IntoElement)]
struct Trigger(Option<String>);

impl Selectable for Trigger {
    fn selected(self, _: bool) -> Self {
        self
    }

    fn is_selected(&self) -> bool {
        self.0.is_some()
    }

    // an open form is not a time picked
    fn open(self, _: bool) -> Self {
        self
    }
}

impl RenderOnce for Trigger {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let tip = match &self.0 {
            Some(_) => "Another time",
            None => "Pick an exact time",
        };
        control("exact", self.0.is_some(), tip, cx).map(|d| match self.0 {
            Some(label) => d
                .whitespace_nowrap()
                .font_features(theme(cx).numbers.clone())
                .child(label),
            None => d.px(rem_px(6.)).child(Icon::new(IconName::Calendar).xsmall()),
        })
    }
}

impl RenderOnce for RangePicker {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let scope = self.0;
        let form = window.use_keyed_state(("range-form", scope as usize), cx, |window, cx| {
            Form::new(scope, window, cx)
        });
        let t = theme(cx);
        let (linked, now) = (linked(scope, cx), period(scope, cx));
        let (icon, colour, tip) = if linked {
            (
                IconName::Link,
                t.blue,
                "Every linked screen shows this time. Click to give this one its own.",
            )
        } else {
            (
                IconName::Unlink,
                t.text_tertiary,
                "This screen keeps its own time. Click to follow the other screens.",
            )
        };
        let mark = control("linked", false, tip, cx)
            .px(rem_px(6.))
            .child(Icon::new(icon).xsmall().text_color(colour))
            .on_click(move |_, _, cx| link(scope, !linked, cx));
        let (open, set_open, content) = (form.read(cx).open, form.clone(), form.clone());
        let exact = popover("exact-form", t)
            .anchor(Anchor::TopRight)
            .open(open)
            .on_open_change(move |open, window, cx| set_open.update(cx, |form, cx| form.set_open(*open, window, cx)))
            .track_focus(&form.read(cx).focus_handle(cx))
            .trigger(Trigger((!now.live()).then(|| now.label())))
            .content(move |_, _, _| content.clone());
        frame(cx)
            .id(("range", scope as usize))
            .child(mark)
            .map(|d| match now {
                Period::Last(current) => d.children(Range::ALL.into_iter().map(|range| {
                    control(range.short(), range == current, range.over(), cx)
                        .px(rem_px(7.))
                        .child(range.short())
                        .on_click(move |_, _, cx| pick(scope, Period::Last(range), cx))
                })),
                Period::Exact(..) => d.child(
                    control("live", false, "Back to now (Esc)", cx)
                        .child("Live")
                        .on_click(move |_, _, cx| go_live(scope, cx)),
                ),
            })
            .child(exact)
    }
}

/// A picker offering only `choices`, for a screen that takes no part in the shared range.
pub fn range_picker_of(
    choices: &[Range],
    current: Range,
    on_select: impl Fn(Range, &mut Window, &mut App) + 'static,
    cx: &App,
) -> impl IntoElement {
    let on_select = Rc::new(on_select);
    frame(cx).children(choices.iter().map(|&range| {
        let on_select = on_select.clone();
        segment(range.label(), range == current, cx)
            .child(range.label())
            .on_click(move |_, window, cx| on_select(range, window, cx))
    }))
}
