use gpui::{
    AnyElement, App, AppContext, Context, Div, Entity, InteractiveElement, IntoElement, ParentElement, Render,
    ScrollHandle, SharedString, StatefulInteractiveElement, Styled, Window, div, prelude::FluentBuilder, px,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::checkbox::Checkbox;
use gpui_component::input::{Input, InputState};
use gpui_component::scroll::ScrollableElement;
use gpui_component::{Disableable, Icon, Sizable, WindowExt};
use gpui_kit_assets::IconName;
use jiff::tz::TimeZone;
use schema::history::{CRASH_LOG, History};

use super::eraser::{Eraser, moment, problem, progress, words};
use super::name;
use crate::charts::format::bytes;
use crate::data::deletion::{Plan, Problem, Room, all_kinds, days_ago};
use crate::data::logs::{Moment, now_us, time};
use crate::ui::theme::{rem_px, theme};
use crate::ui::widgets::button::{button, labelled};
use crate::ui::widgets::hairline;
use crate::ui::widgets::mark::Tone;
use crate::ui::widgets::mark::ToneColour as _;
use crate::ui::widgets::range::typed;
use crate::ui::widgets::segmented::segmented_full;
use crate::ui::widgets::sheet::{room, titled};
use crate::ui::widgets::text::{body_said, caption_said, footnote_said, said};

pub(super) const WIDTH: f32 = 540.;
const HEIGHT: f32 = 520.;
const FOOTER: f32 = 44.;
pub(super) const DAYS: u32 = 30;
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
    pub refused: Option<Problem>,
    scroll: ScrollHandle,
}

pub fn ask(eraser: Entity<Eraser>, span: Option<(i64, i64)>, window: &mut Window, cx: &mut App) -> Entity<Question> {
    eraser.update(cx, |eraser, cx| eraser.check(cx));
    let question = cx.new(|cx| Question::new(eraser, span, window, cx));
    let shown = question.clone();
    window.open_dialog(cx, move |dialog, window, cx| {
        // the library takes Enter for a yes, wherever the focus is
        titled(dialog, "Delete recorded history", shown.clone(), WIDTH, window, cx).on_ok(|_, _, _| false)
    });
    question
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
        let text = |t: i64| {
            let text = time::write(&Moment::at(t.max(0) as u64 * 1_000_000), &tz);
            match text.ends_with('Z') {
                true => text,
                false => text.replace('T', " "),
            }
        };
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
            scroll: ScrollHandle::new(),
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
                plan.to = Some(older_than(&self.days, now, tz, cx)?);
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
        let chosen = match self.which {
            Which::Everything => return None,
            Which::Older => older(&self.days, plan.and_then(|p| p.to), now, cx),
            Which::Between => line()
                .child(word("From", cx))
                .child(field(&self.from, "From", 196., cx))
                .child(word("to", cx))
                .child(field(&self.to, "To", 196., cx)),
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
                    ((_, Some(to)), Some(kept)) if kept.oldest.is_some_and(|oldest| to <= oldest) => {
                        "nothing recorded".into()
                    }
                    ((from, to), _) => span(from, to, now),
                },
            };
            let tick = Checkbox::new(kind)
                .small()
                .text_size(t.panel_title)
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
                        .id(SharedString::from(format!("goes-{kind}")))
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
        div()
            .flex()
            .flex_col()
            .gap(rem_px(5.))
            .child(footnote_said(comes_back(plan, history, now), cx).text_color(t.text))
            .children(sentences(plan).map(|text| footnote_said(text, cx)))
    }

    fn footer(&self, plan: Option<&Plan>, history: Option<&History>, now: i64, cx: &Context<Self>) -> Div {
        let close = |label: &'static str| {
            button("storage-question-close", label, cx).on_click(|_, window, cx| window.close_dialog(cx))
        };
        let line = line().flex_shrink_0().justify_end();
        if self.taken || self.eraser.read(cx).blocked(cx).is_some() {
            return line.child(close("Close"));
        }
        let label = plan.map_or("Delete".into(), |p| p.action(history, now));
        let delete = labelled(Button::new("storage-delete-now").danger().small(), label, cx)
            .loading(self.sending)
            .disabled(plan.is_none() || self.sending)
            .on_click(cx.listener(|this, _, _, cx| this.send(cx)));
        line.child(for_good(cx)).child(close("Cancel")).child(delete)
    }
}

pub(super) fn line() -> Div {
    div().flex().flex_row().flex_wrap().items_center().gap(rem_px(8.))
}

fn word(text: &'static str, cx: &App) -> Div {
    div().text_size(theme(cx).panel_title).child(said(text))
}

fn field(input: &Entity<InputState>, name: &'static str, width: f32, cx: &App) -> Div {
    div().w(rem_px(width)).child(
        Input::new(input)
            .aria_label(name)
            .small()
            .border_color(theme(cx).control_border),
    )
}

pub(super) fn older(days: &Entity<InputState>, to: Option<i64>, now: i64, cx: &App) -> Div {
    line()
        .child(word("Older than", cx))
        .child(field(days, "Days", 64., cx))
        .child(word("days", cx))
        .children(to.map(|to| caption_said(format!("which is before {}", moment(to, now)), cx)))
}

pub(super) fn older_than(days: &Entity<InputState>, now: i64, tz: &TimeZone, cx: &App) -> Result<i64, String> {
    let days = days.read(cx).value().trim().parse().ok().filter(|days| *days > 0);
    let to = days.and_then(|days| days_ago(days, now, tz));
    to.ok_or("Enter a whole number of days, at least 1.".into())
}

pub(super) fn for_good(cx: &App) -> Div {
    let t = theme(cx);
    div()
        .flex_1()
        .flex()
        .flex_row()
        .items_center()
        .gap(rem_px(7.))
        .text_color(t.ink(Tone::Bad.colour(t)))
        .child(Icon::new(IconName::TriangleAlert).small().flex_shrink_0())
        .child(
            body_said("This cannot be undone.", cx)
                .flex_shrink_0()
                .font_weight(t.weight_semibold),
        )
}

fn sentences(plan: &Plan) -> impl Iterator<Item = &'static str> {
    let further = plan.kinds.iter().any(|k| plan.applied(k) != (plan.from, plan.to));
    let averages = further
        .then_some("Averages can only go whole, so some of the times above reach a little further than you chose.");
    let events = (!plan.everything() && plan.has("events")).then_some("An event that lasted into this time goes too.");
    averages.into_iter().chain(events).chain(STAYS)
}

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
        Room::Within(n) => format!(
            "How much space comes back is known only afterwards. When last counted, all that is recorded of these kinds \
             took {}.{crash_log}",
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
        let red = {
            let t = theme(cx);
            t.ink(Tone::Bad.colour(t))
        };
        let body: Vec<AnyElement> = if self.taken || blocked.is_some() {
            let blocked = blocked.as_ref().filter(|_| !self.taken || job.is_none());
            let lost = (self.taken && job.is_none() && blocked.is_none()).then_some(
                "The collector took the request, but does not say how it is going. The sizes change once it is done.",
            );
            job.into_iter()
                .chain(lost.map(|text| footnote_said(text, cx)))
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
            let empty = |input: &Entity<InputState>| input.read(cx).value().trim().is_empty();
            let untouched = self.which == Which::Between && empty(&self.from) && empty(&self.to);
            let wrong = planned.as_ref().err().map(|e| match untouched {
                true => footnote_said("Enter both times to see what goes.", cx),
                false => footnote_said(format!("{}.", e.trim_end_matches('.')), cx).text_color(red),
            });
            let parts = [
                Some(div().child(which)),
                self.times(notes, plan, now, cx),
                Some(self.kinds(plan, history, now, cx)),
                wrong,
                plan.map(|plan| self.facts(plan, history, now, cx)),
            ];
            parts.into_iter().flatten().map(IntoElement::into_any_element).collect()
        };
        let plan = planned.ok().map(|(plan, _)| plan);
        let footer = self.footer(plan.as_ref(), history, now, cx);
        self.shown = plan;
        let more = self.scroll.max_offset().y > px(0.);
        let refused = self.refused.as_ref().filter(|_| blocked.is_none());
        let refused = refused.map(|p| footnote_said(words(p).0, cx).text_color(red));
        div()
            .flex()
            .flex_col()
            .gap(rem_px(12.))
            .pb(rem_px(4.))
            .child(
                div()
                    .relative()
                    .child(
                        div()
                            .id("storage-question")
                            .max_h(room(HEIGHT, FOOTER, window))
                            .overflow_y_scroll()
                            .track_scroll(&self.scroll)
                            .flex()
                            .flex_col()
                            .gap(rem_px(12.))
                            .children(body),
                    )
                    .vertical_scrollbar(&self.scroll),
            )
            .children(refused)
            .child(footer.when(more, |d| {
                d.pt(rem_px(10.)).border_t_1().border_color(theme(cx).hairline)
            }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::deletion::tests::history;

    const NOW: i64 = 1_798_632_000;

    fn plan(kinds: &[&'static str], from: Option<i64>, to: Option<i64>) -> Plan {
        let kinds = kinds.to_vec();
        Plan { kinds, from, to }
    }

    #[test]
    fn a_time_inside_an_average_is_said_to_reach_further() {
        let said = |plan: Plan| sentences(&plan).collect::<Vec<_>>();
        let further = |plan| said(plan).iter().any(|s| s.starts_with("Averages"));
        assert!(further(plan(&["quarters"], Some(NOW + 60), Some(NOW + 3600))));
        assert!(
            !further(plan(&["quarters"], Some(NOW), Some(NOW + 3600))),
            "it ends where it was asked to"
        );
        assert!(
            !further(plan(&["points"], Some(NOW + 7), None)),
            "a reading has one moment"
        );
        assert_eq!(
            said(plan(&["events"], None, None)),
            STAYS,
            "with everything there is no edge to explain"
        );
        assert_eq!(said(plan(&["events"], None, Some(NOW))).len(), 4);
    }

    #[test]
    fn a_number_that_is_not_known_is_not_guessed() {
        let h = history(&[("minutes", 8 << 20, Some(NOW - 86400))]);
        let says = |plan: Plan, h| comes_back(&plan, h, NOW);
        assert!(says(plan(&["minutes"], None, None), None).contains("is not known"));
        assert!(says(plan(&["minutes"], None, None), Some(&h)).starts_with("About 8.0 MB"));
        let part = says(plan(&["minutes"], None, Some(NOW - 60)), Some(&h));
        assert!(
            part.contains("only afterwards") && part.contains("took 8.0 MB"),
            "the count can be hours old: {part}"
        );
        assert!(says(plan(&[CRASH_LOG], None, None), Some(&h)).starts_with("No space"));
        assert!(says(plan(&["minutes"], None, Some(NOW - 90000)), Some(&h)).contains("nothing of this time"));
    }
}
