use gpui::{
    Anchor, App, ElementId, InteractiveElement, IntoElement, ParentElement, RenderOnce, SharedString, Stateful,
    StatefulInteractiveElement, Styled, Window, div, prelude::FluentBuilder,
};
use gpui_component::tooltip::Tooltip;
use gpui_component::{Icon, Selectable, Sizable};
use gpui_kit_assets::IconName;

use super::{Form, LEAST_S, Period, Range, Scope, Typed, go_live, link, linked, now_s, period, pick};
use crate::ui::theme::{rem_px, theme};
use crate::ui::widgets::popover::popover;
use crate::ui::widgets::ring::ring;

/// The range of `scope`: whether it follows the shared one, the presets, and an exact time.
#[derive(IntoElement)]
pub struct RangePicker {
    scope: Scope,
    presets: &'static [Range],
    exact: Option<bool>,
}

pub fn range_picker(scope: Scope) -> RangePicker {
    RangePicker {
        scope,
        presets: &Range::ALL,
        exact: None,
    }
}

impl RangePicker {
    pub fn of(mut self, presets: &'static [Range]) -> Self {
        self.presets = presets;
        self
    }

    /// For a screen with a preset control of its own, which says whether it shows an exact time.
    pub fn bare(mut self, exact: bool) -> Self {
        (self.presets, self.exact) = (&[], Some(exact));
        self
    }
}

/// Whether `scope` follows the shared range, and the way to change that.
pub fn link_mark(scope: Scope, cx: &App) -> gpui::Div {
    frame(cx).child(mark(scope, cx))
}

fn mark(scope: Scope, cx: &App) -> Stateful<gpui::Div> {
    let t = theme(cx);
    let linked = linked(scope, cx);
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
    control(("linked", scope as usize), false, tip, cx)
        .px(rem_px(6.))
        .child(Icon::new(icon).xsmall().text_color(t.ink(colour)))
        .on_click(move |_, _, cx| link(scope, !linked, cx))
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
        let scope = self.scope;
        let form = window.use_keyed_state(("range-form", scope as usize), cx, |window, cx| {
            let done = move |typed: Option<&Typed>, cx: &mut App| {
                if let Some(t) = typed {
                    pick(scope, Period::Exact(t.from, t.to), cx);
                }
            };
            Form::new(LEAST_S, done, window, cx)
        });
        let t = theme(cx);
        let now = period(scope, cx);
        let exact = self.exact.unwrap_or(!now.live());
        let presets = self.presets;
        let current = match now {
            Period::Last(range) if presets.contains(&range) => Some(range),
            _ => presets.first().copied(),
        };
        let (open, set_open, content) = (form.read(cx).open, form.clone(), form.clone());
        let trigger = popover("exact-form", t)
            .anchor(Anchor::TopRight)
            .open(open)
            .on_open_change(move |open, window, cx| {
                let on = open.then(|| period(scope, cx).bounds(now_s() as f64));
                set_open.update(cx, |form, cx| form.set_open(on, window, cx))
            })
            .track_focus(&form.read(cx).focus_handle(cx))
            .trigger(Trigger(exact.then(|| now.label())))
            .content(move |_, _, _| content.clone());
        frame(cx)
            .id(("range", scope as usize))
            .child(mark(scope, cx))
            .map(|d| {
                if exact {
                    d.child(
                        control("live", false, "Back to now (Esc)", cx)
                            .child("Live")
                            .on_click(move |_, _, cx| go_live(scope, cx)),
                    )
                } else {
                    d.children(presets.iter().map(|&range| {
                        control(range.short(), Some(range) == current, range.over(), cx)
                            .px(rem_px(7.))
                            .child(range.short())
                            .on_click(move |_, _, cx| pick(scope, Period::Last(range), cx))
                    }))
                }
            })
            .child(trigger)
    }
}
