use gpui::{
    ClipboardItem, Context, Div, InteractiveElement, ParentElement, Pixels, Role, StatefulInteractiveElement, Styled,
    Window, div, prelude::FluentBuilder, px, relative,
};
use gpui_base::TestSupportExt as _;
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::notification::Notification;
use gpui_component::tooltip::Tooltip;
use gpui_component::{Icon, Sizable, WindowExt};
use gpui_kit_assets::IconName;
use jiff::Zoned;

use super::Measure;
use super::desk::Outcome;
use super::model::{self, Fact, NOT_MEASURED, as_text, axis, facts, short, time_label, verdict};
use super::running::what;
use crate::charts::format::{plural, span};
use crate::data::measure::history::Kept;
use crate::data::measure::{Ended, Process};
use crate::ui::theme::{rem_px, theme};
use crate::ui::widgets::button::{button, labelled};
use crate::ui::widgets::callout::callout;
use crate::ui::widgets::fold::fold;
use crate::ui::widgets::layout::cards;
use crate::ui::widgets::panel::{caption_label, frame};
use crate::ui::widgets::permission::note;
use crate::ui::widgets::state::{State, state};
use crate::ui::widgets::text::{body_said, caption, pair};

const DOT: f32 = 9.;
const NAMED: usize = 4;

fn time(us: u64) -> String {
    span(us as f64 / 1e6)
}

fn named(left: &[Process]) -> String {
    let some: Vec<String> = left
        .iter()
        .take(NAMED)
        .map(|p| format!("{} (PID {})", p.name, p.pid))
        .collect();
    match left.len().saturating_sub(NAMED) {
        0 => some.join(", "),
        more => format!("{} and {more} more", some.join(", ")),
    }
}

impl Measure {
    pub(super) fn result(&self, room: Pixels, window: &Window, cx: &Context<Self>) -> Vec<Div> {
        let desk = self.desk.read(cx);
        let Some(outcome) = &desk.outcome else {
            return Vec::new();
        };
        let left = (!outcome.report.left.is_empty()).then(|| self.left(outcome, cx));
        let measured = match &outcome.kept {
            Some(kept) => self.measured(outcome, kept, room, window, cx),
            None => {
                let why = outcome.report.cut.clone().unwrap_or_default();
                let title = format!("“{}” was not measured", short(&outcome.command));
                frame(cx).child(state(State::Failed, title, why, cx))
            }
        };
        left.into_iter().chain([measured]).collect()
    }

    fn left(&self, outcome: &Outcome, cx: &Context<Self>) -> Div {
        let left = &outcome.report.left;
        let t = theme(cx);
        let (title, they, end) = match left.len() {
            1 => ("A program that it started is still running".into(), "It goes", "End It"),
            n => {
                let programs = plural(n, "program", "programs");
                (
                    format!("{programs} that it started are still running"),
                    "They go",
                    "End Them",
                )
            }
        };
        let detail = format!(
            "{}. The time below is that of the command alone. {they} on after sysman is closed or another command is \
             run, and can be ended here only before that.",
            named(left)
        );
        let button = if outcome.ending {
            body_said("Asked to end…", cx).flex_shrink_0()
        } else {
            div().flex_shrink_0().child(
                button("measure-end-left", end, cx)
                    .tooltip("Asks to end, and ends at once what is still there after five seconds")
                    .on_click(cx.listener(|this, _, _, cx| this.desk.update(cx, |desk, cx| desk.end_left(cx)))),
            )
        };
        callout(IconName::Info, t.orange, title, detail, cx).child(button)
    }

    fn measured(&self, outcome: &Outcome, kept: &Kept, room: Pixels, window: &Window, cx: &Context<Self>) -> Div {
        let t = theme(cx);
        let desk = self.desk.read(cx);
        let value = time(kept.time.middle);
        let label = time_label(kept.runs);
        let figure = pair(&label, &value)
            .flex()
            .flex_col()
            .flex_shrink_0()
            .gap(rem_px(2.))
            .child(caption_label(&label, cx))
            .child(
                div()
                    .text_size(t.figure)
                    .line_height(relative(1.1))
                    .font_weight(t.weight_semibold)
                    .font_features(t.numbers.clone())
                    .child(value),
            );
        let before = desk.before();
        let compared = before.and_then(|before| {
            let words = verdict(kept, before, &Zoned::now())?;
            let id = before.id;
            let row = div()
                .flex()
                .flex_row()
                .flex_wrap()
                .items_center()
                .gap(rem_px(6.))
                .child(body_said(words, cx).font_weight(t.weight_semibold))
                .child(
                    Button::new("measure-side-by-side")
                        .ghost()
                        .xsmall()
                        .label("Side by side")
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.desk.update(cx, |desk, cx| desk.beside_result(id, cx));
                        })),
                );
            Some(row)
        });
        let (icon, tint) = match kept.ended {
            Ended::Code(0) => (IconName::CircleCheck, t.green),
            Ended::Stopped => (IconName::CircleStop, t.orange),
            _ => (IconName::TriangleAlert, t.orange),
        };
        let says = div()
            .flex_1()
            .min_w(rem_px(200.))
            .flex()
            .flex_col()
            .gap(rem_px(5.))
            .children(compared)
            .child(note(icon, Some(tint), kept.ended.words(), cx));
        let copy = labelled(
            Button::new("measure-copy-result").ghost().small(),
            "Copy the result",
            cx,
        )
        .icon(Icon::new(IconName::Copy))
        .on_click(cx.listener(|this, _, window, cx| {
            let desk = this.desk.read(cx);
            let kept = desk.outcome.as_ref().and_then(|outcome| outcome.kept.as_ref());
            let Some(text) = kept.map(|kept| as_text(kept, &Zoned::now())) else {
                return;
            };
            cx.write_to_clipboard(ClipboardItem::new_string(text));
            window.push_notification(Notification::success("Copied as text"), cx);
        }));
        let facts = facts(kept);
        let grid = cards(facts.len(), room - t.panel_padding * 2., window)
            .children(facts.into_iter().map(|fact| fact_card(fact, cx)));
        let open = self.output_open.unwrap_or(kept.ended != Ended::Code(0));
        let this = cx.entity().downgrade();
        let printed = (!desk.printed.lines.is_empty()).then(|| {
            div()
                .flex()
                .flex_col()
                .gap(rem_px(6.))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(rem_px(6.))
                        .child(fold("measure-printed", "What it printed", open, move |_, cx| {
                            this.update(cx, |this, cx| {
                                this.output_open = Some(!open);
                                cx.notify();
                            })
                            .ok();
                        }))
                        .child(div().flex_1())
                        .when(open, |d| d.child(self.copy_output(cx))),
                )
                .when(open, |d| d.child(self.output(false, cx)))
        });
        frame(cx)
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_start()
                    .gap(rem_px(10.))
                    .child(what("measure-result-command", &kept.command, &kept.folder, cx).flex_1())
                    .child(copy),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .items_end()
                    .gap_x(rem_px(24.))
                    .gap_y(rem_px(10.))
                    .child(figure)
                    .child(says),
            )
            .when(kept.runs > 1, |d| d.child(runs(outcome, kept, cx)))
            .child(grid)
            .children(
                remarks(outcome, kept)
                    .into_iter()
                    .map(|text| note(IconName::Info, None, text, cx)),
            )
            .children(printed)
    }
}

fn fact_card(fact: Fact, cx: &gpui::App) -> Div {
    let t = theme(cx);
    let known = fact.value != NOT_MEASURED;
    let card = pair(fact.label, &format!("{}. {}", fact.value, fact.means))
        .size_full()
        .flex()
        .flex_col()
        .gap(rem_px(4.))
        .py(t.card_padding_y)
        .px(t.card_padding_x)
        .rounded(t.card_radius)
        .bg(t.card)
        .child(caption_label(fact.label, cx))
        .child(
            div()
                .text_size(t.card_value)
                .font_weight(t.weight_semibold)
                .font_features(t.numbers.clone())
                .when(!known, |d| d.text_color(t.text_secondary))
                .child(fact.value),
        )
        .child(caption(fact.means, cx))
        .test_support();
    div().min_w_0().child(card)
}

/// The fastest, the middle and the slowest, over one dot for each run.
fn runs(outcome: &Outcome, kept: &Kept, cx: &gpui::App) -> Div {
    let t = theme(cx);
    let all: Vec<u64> = outcome
        .report
        .runs
        .iter()
        .map(|run| run.time.as_micros() as u64)
        .collect();
    let (places, ends) = axis(&all, kept.time.middle);
    let said = all.iter().map(|&us| time(us)).collect::<Vec<_>>().join(", ");
    let middle = axis(&[kept.time.middle, ends[0], ends[1]], kept.time.middle).0[0];
    let dots = places.into_iter().zip(all).enumerate().map(|(i, (at, us))| {
        let tip = format!("Run {}: {}", i + 1, time(us));
        div()
            .id(("measure-dot", i))
            .absolute()
            .top(rem_px(4.))
            .left(relative(at))
            .ml(rem_px(-DOT / 2.))
            .size(rem_px(DOT))
            .rounded_full()
            .bg(t.blue.opacity(0.75))
            .border_1()
            .border_color(t.panel)
            .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
    });
    let track = div()
        .id("measure-dots")
        .role(Role::Image)
        .aria_label(format!("One dot for each run: {said}"))
        .test_support()
        .relative()
        .mx(rem_px(DOT / 2.))
        .h(rem_px(DOT + 8.))
        .child(
            div()
                .absolute()
                .top_1_2()
                .left_0()
                .right_0()
                .h(px(1.))
                .bg(t.wash.opacity(0.2)),
        )
        .child(
            div()
                .absolute()
                .top_0()
                .bottom_0()
                .left(relative(middle))
                .w(px(1.))
                .bg(t.text_tertiary),
        )
        .children(dots);
    let ends = div()
        .flex()
        .flex_row()
        .justify_between()
        .child(caption(time(ends[0]), cx))
        .child(caption(time(ends[1]), cx))
        .font_features(t.numbers.clone());
    let word = |label: &'static str, us: u64| {
        pair(label, &time(us))
            .flex()
            .flex_row()
            .items_baseline()
            .gap(rem_px(5.))
            .text_size(t.caption)
            .font_features(t.numbers.clone())
            .child(div().text_color(t.text_secondary).child(label))
            .child(div().font_weight(t.weight_semibold).child(time(us)))
    };
    let words = div()
        .flex()
        .flex_row()
        .flex_wrap()
        .gap_x(rem_px(18.))
        .gap_y(rem_px(4.))
        .child(word("Fastest", kept.time.least))
        .child(word("Middle", kept.time.middle))
        .child(word("Slowest", kept.time.most));
    div()
        .flex()
        .flex_col()
        .gap(rem_px(4.))
        .child(words)
        .child(track)
        .child(ends)
        .when(kept.uneven(), |d| {
            let says = model::uneven_words(kept);
            d.child(note(IconName::TriangleAlert, Some(t.orange), says, cx).pt(rem_px(4.)))
        })
}

/// What a person has to know to read the numbers right.
fn remarks(outcome: &Outcome, kept: &Kept) -> Vec<String> {
    let report = &outcome.report;
    let slept: std::time::Duration = report.runs.iter().map(|run| run.slept).sum();
    let warm_up = report.warm_up.as_ref().map(|run| {
        let time = span(run.time.as_secs_f64());
        format!("The run first, which isn't counted, took {time}.")
    });
    let slept = (!slept.is_zero()).then(|| {
        let slept = span(slept.as_secs_f64());
        format!("The computer slept for {slept} meanwhile, which is not in the time.")
    });
    let cut = report.cut.as_ref().filter(|_| kept.ended != Ended::Stopped);
    let cut = cut.map(|why| {
        format!(
            "It ran {} and not as often as asked. {why}",
            plural(kept.runs as usize, "time", "times")
        )
    });
    let hidden = (!kept.whole).then(|| model::HIDDEN_HERE.to_owned());
    [warm_up, slept, cut, hidden].into_iter().flatten().collect()
}
