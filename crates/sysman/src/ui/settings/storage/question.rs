use gpui::{
    AnyElement, App, AppContext, Context, Div, Entity, InteractiveElement, IntoElement, ParentElement, Render,
    StatefulInteractiveElement, Styled, Window, div, prelude::FluentBuilder,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::checkbox::Checkbox;
use gpui_component::input::{Input, InputState};
use gpui_component::{Disableable, Icon, Sizable, WindowExt};
use gpui_kit_assets::IconName;
use jiff::tz::TimeZone;
use schema::history::{CRASH_LOG, History};

use super::eraser::{Eraser, moment, problem, progress};
use super::name;
use crate::charts::format::bytes;
use crate::data::deletion::{Plan, Problem, Room, all_kinds, days_ago};
use crate::data::logs::{Moment, now_us, time};
use crate::ui::theme::{rem_px, theme};
use crate::ui::widgets::button::{button, labelled};
use crate::ui::widgets::hairline;
use crate::ui::widgets::mark::Tone;
use crate::ui::widgets::range::typed;
use crate::ui::widgets::segmented::segmented_full;
use crate::ui::widgets::sheet::{room, titled};
use crate::ui::widgets::text::{body_said, caption_said, footnote_said, said};

const WIDTH: f32 = 540.;
const HEIGHT: f32 = 520.;
const FOOTER: f32 = 44.;
const DAYS: u32 = 30;
const STAYS: [&str; 3] = [
    "Open alerts and the names of programs that are running stay.",
    "The system’s own log is not touched.",
    "An SSD, snapshots or backups can keep old copies, which sysman cannot reach.",
];

#[derive(Debug, Clone, Copy, PartialEq)]
enum Which {
    Everything,
    Older,
    Between,
}

/// What to delete, and what that means, asked before anything is sent.
pub struct Question {
    eraser: Entity<Eraser>,
    which: Which,
    ticked: Vec<&'static str>,
    days: Entity<InputState>,
    from: Entity<InputState>,
    to: Entity<InputState>,
    /// What the last frame said would go, so that the button sends nothing else.
    shown: Option<Plan>,
    sending: bool,
    taken: bool,
    refused: Option<Problem>,
}

/// Asks what to delete, beginning with the time `span` where there is one.
pub fn ask(eraser: Entity<Eraser>, span: Option<(i64, i64)>, window: &mut Window, cx: &mut App) {
    eraser.update(cx, |eraser, cx| eraser.check(cx));
    let question = cx.new(|cx| Question::new(eraser, span, window, cx));
    window.open_dialog(cx, move |dialog, window, cx| {
        // Enter anywhere but on the button itself deletes nothing
        titled(dialog, "Delete recorded history", question.clone(), WIDTH, window, cx).on_ok(|_, _, _| false)
    });
}

impl Question {
    fn new(eraser: Entity<Eraser>, span: Option<(i64, i64)>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.observe(&eraser, |_, _, cx| cx.notify()).detach();
        let mut field = |hint: &'static str, value: String| {
            let input = cx.new(|cx| InputState::new(window, cx).placeholder(hint).default_value(value));
            cx.observe(&input, |_, _, cx| cx.notify()).detach();
            input
        };
        let tz = TimeZone::system();
        let text = |t: i64| time::write(&Moment::at(t.max(0) as u64 * 1_000_000), &tz);
        let (from, to) = span.map_or_else(Default::default, |(from, to)| (text(from), text(to)));
        Self {
            which: if span.is_some() { Which::Between } else { Which::Older },
            ticked: all_kinds().collect(),
            days: field("30", DAYS.to_string()),
            from: field("yesterday 22:00", from),
            to: field("06:00", to),
            eraser,
            shown: None,
            sending: false,
            taken: false,
            refused: None,
        }
    }

    /// What the controls say now, with what has to be said of the times; the error is for the user.
    fn plan(&self, now: i64, tz: &TimeZone, cx: &App) -> Result<(Plan, Vec<String>), String> {
        let value = |input: &Entity<InputState>| input.read(cx).value().trim().to_owned();
        let mut plan = Plan {
            kinds: self.ticked.clone(),
            ..Plan::default()
        };
        let mut notes = Vec::new();
        match self.which {
            Which::Everything => {}
            Which::Older => {
                let days = value(&self.days).parse().ok().filter(|days| *days > 0);
                let to = days.and_then(|days| days_ago(days, now, tz));
                plan.to = Some(to.ok_or("Enter a whole number of days, at least 1.")?);
            }
            Which::Between => {
                let times = typed(&value(&self.from), &value(&self.to), 1, now as u64 * 1_000_000, tz)?;
                (plan.from, plan.to) = (Some(times.from), Some(times.to));
                notes = times.notes;
            }
        }
        if plan.kinds.is_empty() {
            return Err("Tick at least one kind.".into());
        }
        Ok((plan, notes))
    }

    fn send(&mut self, cx: &mut Context<Self>) {
        let Some(plan) = self.shown.clone().filter(|_| !self.sending && !self.taken) else {
            return;
        };
        self.sending = true;
        self.refused = None;
        let this = cx.entity().downgrade();
        let done = move |answer: Result<(), Problem>, cx: &mut App| {
            this.update(cx, |this, cx| {
                this.sending = false;
                this.taken = answer.is_ok();
                this.refused = answer.err();
                cx.notify();
            })
            .ok();
        };
        self.eraser
            .update(cx, |eraser, cx| eraser.ask(plan.request(), done, cx));
        cx.notify();
    }

    fn times(&self, notes: &[String], plan: Option<&Plan>, now: i64, cx: &App) -> Option<Div> {
        let t = theme(cx);
        let line = || div().flex().flex_row().flex_wrap().items_center().gap(rem_px(8.));
        let word = |text: &'static str| div().text_size(t.panel_title).child(said(text));
        let field = |input: &Entity<InputState>, name: &'static str, width: f32| {
            div().w(rem_px(width)).child(
                Input::new(input)
                    .aria_label(name)
                    .small()
                    .border_color(t.control_border),
            )
        };
        let chosen = match self.which {
            Which::Everything => return None,
            Which::Older => line()
                .child(word("Older than"))
                .child(field(&self.days, "Days", 64.))
                .child(word("days"))
                .children(
                    plan.and_then(|p| p.to)
                        .map(|to| caption_said(format!("which is before {}", moment(to, now)), cx)),
                ),
            Which::Between => line()
                .child(word("From"))
                .child(field(&self.from, "From", 196.))
                .child(word("to"))
                .child(field(&self.to, "To", 196.)),
        };
        let hint = (self.which == Which::Between).then(|| {
            caption_said(
                "Such as 03:00, yesterday 22:00, 2026-12-29 03:00, 2h for two hours ago, or now.",
                cx,
            )
        });
        let warning = Tone::Warning.colour(t);
        Some(
            div()
                .flex()
                .flex_col()
                .gap(rem_px(5.))
                .child(chosen)
                .children(hint)
                .children(
                    notes
                        .iter()
                        .map(|n| caption_said(format!("{n}."), cx).text_color(t.ink(warning))),
                ),
        )
    }

    fn kinds(&self, plan: Option<&Plan>, history: Option<&History>, now: i64, cx: &Context<Self>) -> Div {
        let t = theme(cx);
        let rows = all_kinds().map(|kind| {
            let on = self.ticked.contains(&kind);
            let goes = match plan {
                _ if !on => "stays".into(),
                None => String::new(),
                Some(plan) => match (plan.applied(kind), history.and_then(|h| h.kinds.get(kind))) {
                    ((None, None), Some(kept)) => bytes(kept.bytes as f64),
                    ((None, None), None) => "all of it".into(),
                    ((from, to), _) => span(from, to, now),
                },
            };
            let tick = Checkbox::new(kind)
                .small()
                .label(name(kind))
                .checked(on)
                .on_click(cx.listener(move |this, on: &bool, _, cx| {
                    this.ticked.retain(|k| *k != kind);
                    if *on {
                        this.ticked.push(kind);
                    }
                    cx.notify();
                }));
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(rem_px(12.))
                .text_size(t.panel_title)
                .child(div().flex_1().min_w_0().child(tick))
                .child(
                    caption_said(goes, cx)
                        .id(kind)
                        .flex_shrink_0()
                        .font_features(t.numbers.clone())
                        .when(on, |d| d.text_color(t.text)),
                )
        });
        let without = !self.ticked.contains(&CRASH_LOG) && self.ticked.contains(&"points");
        let crash_log = match without {
            true => {
                "The crash log holds the last readings before a crash or power cut, to find out why it happened. It \
                 stays, and with it most readings of about the last day."
            }
            false => {
                "The crash log holds the last readings before a crash or power cut, to find out why it happened. \
                 Without it, that can no longer be told of an earlier one."
            }
        };
        hairline(
            div()
                .flex()
                .flex_col()
                .gap(rem_px(7.))
                .px(rem_px(12.))
                .py(rem_px(10.))
                .rounded(t.card_radius)
                .bg(t.panel)
                .border_color(t.hairline),
            t.hairline_width,
        )
        .children(rows)
        .child(caption_said(crash_log, cx))
    }

    fn facts(&self, plan: &Plan, history: Option<&History>, now: i64, cx: &App) -> Div {
        let t = theme(cx);
        let red = t.ink(Tone::Bad.colour(t));
        let whole = (!plan.everything()).then_some(
            "Averages, and events that lasted, go as a whole when a part of them is in this time. The times above \
             are the real ones.",
        );
        div()
            .flex()
            .flex_col()
            .gap(rem_px(5.))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(rem_px(7.))
                    .text_color(red)
                    .child(Icon::new(IconName::TriangleAlert).small().flex_shrink_0())
                    .child(body_said("This cannot be undone.", cx).font_weight(t.weight_semibold)),
            )
            .child(footnote_said(comes_back(plan, history, now), cx).text_color(t.text))
            .children(whole.map(|text| footnote_said(text, cx)))
            .children(STAYS.map(|text| footnote_said(text, cx)))
    }

    fn footer(&self, plan: Option<&Plan>, history: Option<&History>, now: i64, cx: &Context<Self>) -> Div {
        let close = |label: &'static str| {
            button("storage-question-close", label, cx).on_click(|_, window, cx| window.close_dialog(cx))
        };
        let line = div()
            .flex_shrink_0()
            .flex()
            .flex_row()
            .items_center()
            .justify_end()
            .gap(rem_px(8.));
        if self.taken || self.eraser.read(cx).blocked(cx).is_some() {
            return line.child(close("Close"));
        }
        let label = plan.map_or("Delete".into(), |p| p.action(history, now));
        let delete = labelled(Button::new("storage-delete-now").danger().small(), label, cx)
            .loading(self.sending)
            .disabled(plan.is_none() || self.sending)
            .on_click(cx.listener(|this, _, _, cx| this.send(cx)));
        line.child(close("Cancel")).child(delete)
    }
}

/// How much space comes back, or that this is not known.
fn comes_back(plan: &Plan, history: Option<&History>, now: i64) -> String {
    let crash_log = match plan.has(CRASH_LOG) {
        true => " The crash log keeps its size.",
        false => "",
    };
    match plan.room(history) {
        Room::Unknown => "How much space comes back is not known: the collector has not counted yet.".into(),
        Room::Nothing => {
            let oldest = plan
                .oldest(history)
                .map(|t| format!(" The oldest is from {}.", moment(t, now)));
            format!(
                "As far as is known, nothing of this time is recorded.{}",
                oldest.unwrap_or_default()
            )
        }
        Room::Same => "No space comes back: the crash log keeps its size.".into(),
        Room::About(n) => format!("About {} comes back.{crash_log}", bytes(n as f64)),
        Room::AtMost(n) => format!(
            "At most {} comes back. How much it is can only be told once it is done.{crash_log}",
            bytes(n as f64)
        ),
    }
}

fn span(from: Option<i64>, to: Option<i64>, now: i64) -> String {
    let at = |t: i64| moment(t, now);
    match (from, to) {
        (None, None) => "all of it".into(),
        (None, Some(to)) => format!("all before {}", at(to)),
        (Some(from), None) => format!("all from {}", at(from)),
        (Some(from), Some(to)) => format!("{} – {}", at(from), at(to)),
    }
}

impl Render for Question {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let now = (now_us() / 1_000_000) as i64;
        let planned = self.plan(now, &TimeZone::system(), cx);
        let eraser = self.eraser.read(cx);
        let blocked = eraser.blocked(cx);
        let history = eraser.live.read(cx).meta.as_ref().and_then(|m| m.history.clone());
        let history = history.as_deref();
        let job = eraser.last.as_ref().filter(|_| self.taken || eraser.running());
        let job = job.map(|job| progress(job, now, cx));
        let body: Vec<AnyElement> = if self.taken || blocked.is_some() {
            let blocked = blocked.as_ref().filter(|_| !self.taken || job.is_none());
            job.into_iter()
                .chain(blocked.map(|p| problem(p, cx)))
                .map(IntoElement::into_any_element)
                .collect()
        } else {
            let plan = planned.as_ref().ok().map(|(plan, _)| plan);
            let notes = planned.as_ref().map_or(&[][..], |(_, notes)| notes);
            let this = cx.entity().downgrade();
            let which = segmented_full(
                "storage-which",
                [
                    (Which::Everything, "Everything"),
                    (Which::Older, "Older than…"),
                    (Which::Between, "From … to …"),
                ],
                &self.which,
                move |which, _, cx| {
                    this.update(cx, |this, cx| {
                        this.which = which;
                        this.refused = None;
                        cx.notify();
                    })
                    .ok();
                },
                cx,
            );
            let red = {
                let t = theme(cx);
                t.ink(Tone::Bad.colour(t))
            };
            let wrong = planned.as_ref().err().map(|e| {
                let e = e.trim_end_matches('.');
                footnote_said(format!("{e}."), cx).text_color(red)
            });
            let parts = [
                Some(div().child(which)),
                self.times(notes, plan, now, cx),
                Some(self.kinds(plan, history, now, cx)),
                wrong,
                plan.map(|plan| self.facts(plan, history, now, cx)),
                self.refused.as_ref().map(|p| problem(p, cx)),
            ];
            parts.into_iter().flatten().map(IntoElement::into_any_element).collect()
        };
        let plan = planned.ok().map(|(plan, _)| plan);
        let footer = self.footer(plan.as_ref(), history, now, cx);
        self.shown = plan;
        div()
            .flex()
            .flex_col()
            .gap(rem_px(12.))
            .child(
                div()
                    .id("storage-question")
                    .max_h(room(HEIGHT, FOOTER, window))
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap(rem_px(12.))
                    .children(body),
            )
            .child(footer)
    }
}
