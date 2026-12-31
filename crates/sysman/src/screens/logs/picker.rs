use gpui::{
    Anchor, AnyElement, App, AppContext, Context, Entity, Focusable, InteractiveElement, IntoElement, ParentElement,
    Styled, Window, div, prelude::FluentBuilder,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::{Disableable, Sizable};
use jiff::tz::TimeZone;

use super::{Logs, chips, model};
use crate::data::logs::{Moment, booted_us, now_us, time, without_times};
use crate::ui::theme::{rem_px, theme};
use crate::ui::widgets::mark::Tone;
use crate::ui::widgets::mark::ToneColour as _;
use crate::ui::widgets::popover::{PRESSING, popover};
use crate::ui::widgets::range::{self, Period, Scope, go_live, pick, pick_between, picked};
use crate::ui::widgets::segmented::{segment, segmented_full};

const WIDTH: f32 = 300.;
const WITHIN: [(u64, &str); 5] = [
    (10, "± 10 s"),
    (60, "1 min"),
    (300, "5 min"),
    (900, "15 min"),
    (3600, "60 min"),
];
const HINT: &str = "03:00, yesterday 03:00, 2026-12-29 03:00:12, a pasted timestamp or Unix seconds";
const FIELD_FORMAT: &str = "%Y-%m-%d %H:%M:%S";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    Range,
    Around,
}

pub(super) struct Picker {
    mode: Mode,
    range: Entity<range::Form>,
    at: Entity<InputState>,
    within_s: u64,
}

/// What the fields ask for, as query tokens, with what to say about it.
#[derive(Debug, PartialEq, Eq)]
struct Picked {
    times: String,
    reads_as: String,
    notes: Vec<String>,
}

fn shown(us: u64, tz: &TimeZone) -> String {
    model::clock(us, "%a %-d %b %Y %H:%M:%S", tz)
}

fn not_a_time(field: &str, value: &str) -> String {
    match value.trim() {
        "" => format!("{field} needs a time"),
        v => format!("{field}: “{v}” is not a time"),
    }
}

/// The query words for the time between two moments, in seconds.
pub(super) fn times(from_s: i64, to_s: i64, tz: &TimeZone) -> String {
    let bound = |s: i64| time::write(&Moment::at(s as u64 * 1_000_000), tz);
    format!("since:{} until:{}", bound(from_s), bound(to_s))
}

fn pick_around(at: &str, within_s: u64, now: u64, tz: &TimeZone) -> Result<Picked, String> {
    let moment = time::read(at, now, tz).ok_or_else(|| not_a_time("Moment", at))?;
    let within = time::span_text(within_s * 1_000_000);
    Ok(Picked {
        times: format!("around:{}~{within}", time::write(&moment.at, tz)),
        reads_as: format!(
            "{}, {} either side",
            shown(moment.at.us, tz),
            model::span(within_s * 1_000_000)
        ),
        notes: moment.note.into_iter().collect(),
    })
}

impl Logs {
    pub(super) fn ensure_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.picker.is_some() {
            return;
        }
        let mut field = |hint: &'static str| {
            let input = cx.new(|cx| InputState::new(window, cx).placeholder(hint));
            cx.subscribe(&input, |this, _, event: &InputEvent, cx| match event {
                InputEvent::Change => cx.notify(),
                InputEvent::PressEnter { .. } => this.apply_picker(cx),
                _ => {}
            })
            .detach();
            input
        };
        let at = field("03:00");
        let me = cx.entity().downgrade();
        let done = move |typed: Option<&range::Typed>, cx: &mut App| {
            me.update(cx, |this, cx| {
                this.picker_open = false;
                if let Some(t) = typed {
                    this.use_times(&times(t.from, t.to, &this.tz), t.notes.clone(), cx);
                }
                cx.notify();
            })
            .ok();
        };
        self.picker = Some(Picker {
            mode: Mode::Range,
            // a second is a span the journal can be asked for, though no chart could draw it
            range: cx.new(|cx| range::Form::new(1, done, window, cx)),
            at,
            within_s: 60,
        });
    }

    pub(super) fn open_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.ensure_picker(window, cx);
        let (from, to) = self.view.range;
        let selected = self.selected.and_then(|r| self.scan.index().row(r).map(|r| r.t_us));
        let text = |us| model::clock(us, FIELD_FORMAT, &self.tz);
        if let Some(p) = &self.picker {
            let value = text(selected.unwrap_or(to));
            p.at.update(cx, |s, cx| s.set_value(value, window, cx));
            let on = ((from / 1_000_000) as i64, (to / 1_000_000) as i64);
            p.range.update(cx, |form, cx| form.set_open(Some(on), window, cx));
        }
        self.picker_open = true;
        cx.notify();
    }

    fn picked(&self, cx: &App) -> Option<Result<Picked, String>> {
        let p = self.picker.as_ref()?;
        let at = p.at.read(cx).value().to_string();
        Some(pick_around(&at, p.within_s, now_us(), &self.tz))
    }

    fn apply_picker(&mut self, cx: &mut Context<Self>) {
        if let Some(Ok(p)) = self.picked(cx) {
            self.picker_open = false;
            self.use_times(&p.times, p.notes, cx);
        }
    }

    /// Gives the shared range what Logs was just asked to show. A range with no start has none to give.
    pub(super) fn share(&mut self, cx: &mut Context<Self>) {
        let seconds = |us: u64| us as f64 / 1e6;
        let now = seconds(now_us());
        match &self.span {
            model::Span::Last(r) => pick(Scope::Logs, Period::Last(*r), cx),
            model::Span::ThisBoot => pick_between(Scope::Logs, seconds(booted_us()), now, cx),
            model::Span::Boot(id) => {
                if let Some(b) = self.view.boots.iter().find(|b| &b.id == id) {
                    pick_between(Scope::Logs, seconds(b.first_us), seconds(b.last_us), cx);
                }
            }
            &model::Span::Exact { from_us, to_us } => {
                if from_us > 0 {
                    pick_between(Scope::Logs, seconds(from_us), to_us.map_or(now, seconds), cx);
                }
            }
        }
        self.seen = picked(Scope::Logs, cx);
    }

    pub(super) fn go_live(&mut self, cx: &mut Context<Self>) {
        go_live(Scope::Logs, cx);
        self.seen = picked(Scope::Logs, cx);
    }

    /// Shows a range picked elsewhere, as picking it here would.
    pub(super) fn follow_range(&mut self, cx: &mut Context<Self>) {
        cx.notify();
        let shared = picked(Scope::Logs, cx);
        if shared == self.seen {
            return;
        }
        self.seen = shared;
        match shared {
            Some(Period::Exact(from, to)) => {
                self.text = chips::joined(&without_times(&self.text), &times(from, to, &self.tz));
                self.read_text(cx);
            }
            Some(Period::Last(range)) => self.show_span(model::Span::Last(range), cx),
            None => self.show_span(model::Span::ThisBoot, cx),
        }
    }

    #[cfg(debug_assertions)]
    pub(super) fn type_in_picker(&mut self, typed: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(p) = &mut self.picker else { return };
        let Some((first, second)) = typed.split_once('|') else {
            return;
        };
        if first == "around" {
            p.mode = Mode::Around;
            let value = second.to_string();
            p.at.update(cx, |s, cx| s.set_value(value, window, cx));
        } else {
            p.range.update(cx, |form, cx| form.write(first, second, window, cx));
        }
    }

    pub(super) fn picker_button(&self, cx: &Context<Self>) -> impl IntoElement {
        let t = theme(cx);
        let me = cx.entity().downgrade();
        let active = matches!(self.span, model::Span::Exact { .. });
        popover("logs-picker", t)
            .anchor(Anchor::TopLeft)
            .open(self.picker_open)
            .on_open_change(cx.listener(|this, open: &bool, window, cx| {
                if *open {
                    this.open_picker(window, cx);
                } else {
                    this.picker_open = false;
                    cx.notify();
                }
            }))
            .when_some(self.picker.as_ref(), |d, p| {
                d.track_focus(&p.range.read(cx).focus_handle(cx))
            })
            .trigger(segment("logs-custom", "Custom…", active))
            .content(move |_, window, cx| {
                me.upgrade()
                    .map(|e| e.update(cx, |this, cx| this.picker_panel(window, cx)))
                    .unwrap_or_else(|| div().into_any_element())
            })
    }

    fn picker_panel(&mut self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let Some(p) = &self.picker else {
            return div().into_any_element();
        };
        let t = theme(cx);
        let this = cx.entity().downgrade();
        let labelled = |label: &'static str, input: &Entity<InputState>| {
            div()
                .flex()
                .flex_col()
                .gap(rem_px(3.))
                .child(
                    div()
                        .text_size(t.small_caption)
                        .text_color(t.text_secondary)
                        .child(label),
                )
                .child(
                    Input::new(input)
                        .small()
                        .when(!input.read(cx).focus_handle(cx).is_focused(window), |i| {
                            i.border_color(t.control_border)
                        }),
                )
        };
        let mode = {
            let this = this.clone();
            segmented_full(
                "logs-picker-mode",
                [(Mode::Range, "From and to"), (Mode::Around, "Around…")],
                &p.mode,
                move |mode, _, cx| {
                    this.update(cx, |this, cx| {
                        if let Some(p) = &mut this.picker {
                            p.mode = mode;
                        }
                        cx.notify();
                    })
                    .ok();
                },
                cx,
            )
        };
        let panel = div()
            .key_context(PRESSING)
            .w(rem_px(WIDTH))
            .flex()
            .flex_col()
            .gap(rem_px(10.))
            .child(mode);
        if p.mode == Mode::Range {
            return panel.child(p.range.clone()).into_any_element();
        }
        let fields = div()
            .flex()
            .flex_col()
            .gap(rem_px(8.))
            .child(labelled("Moment", &p.at))
            .child(segmented_full(
                "logs-picker-within",
                WITHIN,
                &p.within_s,
                move |within_s, _, cx| {
                    this.update(cx, |this, cx| {
                        if let Some(p) = &mut this.picker {
                            p.within_s = within_s;
                        }
                        cx.notify();
                    })
                    .ok();
                },
                cx,
            ));
        let picked = self.picked(cx);
        let ok = matches!(picked, Some(Ok(_)));
        let says = div().flex().flex_col().gap(rem_px(3.)).text_size(t.caption);
        let says = match picked {
            Some(Ok(p)) => says.child(p.reads_as).children(
                p.notes
                    .into_iter()
                    .map(|n| div().text_color(t.ink(Tone::Warning.colour(t))).child(n)),
            ),
            Some(Err(why)) => says.child(div().text_color(t.ink(Tone::Bad.colour(t))).child(why)),
            None => says,
        };
        panel
            .child(fields)
            .child(says)
            .child(div().text_size(t.small_caption).text_color(t.text_tertiary).child(HINT))
            .child(
                div().flex().flex_row().justify_end().child(
                    Button::new("logs-picker-show")
                        .primary()
                        .small()
                        .label("Show")
                        .disabled(!ok)
                        .on_click(cx.listener(|this, _, _, cx| this.apply_picker(cx))),
                ),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use gpui::{Entity, TestAppContext, VisualTestContext};

    use super::*;
    use crate::data::logs::{Scope as Scanned, fake, without_times};
    use crate::ui::shell::{Shell, Tab, navigate, settle, test_window};
    use crate::ui::views::View;
    use crate::ui::widgets::press;
    use crate::ui::widgets::range::Range;

    const HOUR: u64 = 3600 * 1_000_000;

    fn open<'a>(entries_ago_h: &[u64], cx: &'a mut TestAppContext) -> (Entity<Logs>, &'a mut VisualTestContext) {
        let (_, logs, cx) = open_in_shell(entries_ago_h, cx);
        (logs, cx)
    }

    fn open_in_shell<'a>(
        entries_ago_h: &[u64],
        cx: &'a mut TestAppContext,
    ) -> (Entity<Shell>, Entity<Logs>, &'a mut VisualTestContext) {
        let now = now_us();
        let entry = |h: &u64| fake::entry(now - h * HOUR, 6, "app", &format!("{h} hours ago"), &[]);
        fake::install(entries_ago_h.iter().map(entry).collect());
        let (shell, cx): (Entity<Shell>, _) = test_window(cx);
        cx.update(|_, cx| navigate(Tab::Logs, View::Main, Default::default(), cx));
        settle(cx);
        let logs = shell.read_with(cx, |shell, _| shell.screen().expect("Logs is open"));
        (shell, logs, cx)
    }

    fn scope(logs: &Logs) -> Scanned {
        logs.reading().scope().clone()
    }

    #[test]
    fn the_fields_give_the_query_the_span_they_show() {
        let tz = TimeZone::get("Europe/Berlin").expect("these tests need the zone database");
        let now = 1_798_632_000_000_000;
        assert_eq!(
            times(1_798_578_000, 1_798_606_800, &tz),
            "since:2026-12-29T22:00:00 until:2026-12-30T06:00:00"
        );
        let near = pick_around("2026-10-25 02:30", 10, now, &tz).unwrap();
        assert_eq!(near.times, "around:2026-10-25T02:30:00~10s");
        assert!(
            near.notes[0].contains("came twice"),
            "the other 02:30 must not go unmentioned: {:?}",
            near.notes
        );
        assert_eq!(
            pick_around("noon", 10, now, &tz),
            Err("Moment: “noon” is not a time".into())
        );
    }

    #[test]
    fn dropping_the_times_leaves_what_was_typed() {
        assert_eq!(
            without_times(r#"app:x SINCE:"yesterday 03:00" "since:1h" -y around:03:00~1m /a b/ usr:z"#),
            r#"app:x "since:1h" -y /a b/ usr:z"#
        );
    }

    #[test]
    fn a_jump_says_so_only_when_it_lands_away() {
        let at = 100 * HOUR;
        assert_eq!(model::nearest_note(at, at - 2_000_000), None);
        assert_eq!(
            model::nearest_note(at, at - 14_000_000).as_deref(),
            Some("Nearest entry: 14 s earlier")
        );
        assert_eq!(
            model::nearest_note(at, at + 3_000_000).as_deref(),
            Some("Nearest entry: 3 s later")
        );
    }

    #[gpui::test]
    fn times_in_the_query_scan_their_own_span_and_a_picked_range_takes_it_back(cx: &mut TestAppContext) {
        let (logs, cx) = open(&[50, 1], cx);
        logs.update(cx, |logs, cx| logs.set_span(model::Span::Last(Range::H1), cx));
        settle(cx);
        logs.update(cx, |logs, cx| {
            logs.text = "since:3d until:1d".into();
            logs.apply_text(cx);
        });
        settle(cx);
        logs.read_with(cx, |logs, _| {
            let shown = logs.scan.index().len();
            assert_eq!(
                shown, 1,
                "the entry from 50 hours ago is outside the hour picked before"
            );
            assert!(matches!(logs.span, model::Span::Exact { to_us: Some(_), .. }));
        });
        logs.update(cx, |logs, cx| logs.set_span(model::Span::Last(Range::H6), cx));
        settle(cx);
        logs.read_with(cx, |logs, _| {
            assert_eq!(logs.text, "", "a picked range must not stay overridden by old times");
            assert_eq!(logs.span, model::Span::Last(Range::H6));
        });
    }

    #[gpui::test]
    fn times_taken_out_of_the_query_go_back_to_the_range_picked_before(cx: &mut TestAppContext) {
        let (logs, cx) = open(&[1], cx);
        logs.update(cx, |logs, cx| {
            logs.set_span(model::Span::Last(Range::H24), cx);
            logs.text = "since:3d".into();
            logs.apply_text(cx);
            logs.text = "since:4d".into();
            logs.apply_text(cx);
            logs.text.clear();
            logs.apply_text(cx);
            assert_eq!(logs.span, model::Span::Last(Range::H24));
        });
    }

    #[gpui::test]
    fn an_around_jump_names_how_far_the_nearest_entry_is(cx: &mut TestAppContext) {
        let (logs, cx) = open(&[10], cx);
        logs.update(cx, |logs, cx| {
            logs.text = "around:36030s~5m".into();
            logs.apply_text(cx);
        });
        settle(cx);
        logs.read_with(cx, |logs, _| {
            assert!(logs.selected.is_some(), "the jump selects what it found");
            let note = logs.nearest.as_deref().unwrap_or_default();
            assert!(
                note.starts_with("Nearest entry: ") && note.ends_with(" s later"),
                "a jump that lands away must not pass for the time asked: {note:?}"
            );
        });
    }

    #[gpui::test]
    fn the_cap_banners_hour_is_scanned_whole(cx: &mut TestAppContext) {
        let (logs, cx) = open(&[5, 1], cx);
        logs.update(cx, |logs, cx| logs.set_span(model::Span::Last(Range::H6), cx));
        settle(cx);
        let oldest = logs.read_with(cx, |logs, _| logs.hour_around().expect("a range over an hour"));
        logs.update(cx, |logs, cx| logs.show_hour_around(oldest, cx));
        settle(cx);
        let second = oldest - oldest % 1_000_000;
        logs.read_with(cx, |logs, _| {
            assert_eq!(
                scope(logs),
                Scanned::range(second - HOUR / 2, second + HOUR / 2),
                "older entries are only reachable if the scan is of that hour alone"
            );
            assert_eq!(logs.hour_around(), None, "offering the same hour again reaches nothing");
        });
    }

    fn dashboard(period: Period, cx: &mut VisualTestContext) {
        cx.update(|_, cx| pick(Scope::Dashboard, period, cx));
        settle(cx);
    }

    fn elsewhere(cx: &mut VisualTestContext) -> Period {
        cx.update(|_, cx| crate::ui::widgets::range::period(Scope::Dashboard, cx))
    }

    fn leave_and_return(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> Entity<Logs> {
        cx.update(|_, cx| navigate(Tab::Gpu, View::Main, Default::default(), cx));
        settle(cx);
        cx.update(|_, cx| navigate(Tab::Logs, View::Main, Default::default(), cx));
        settle(cx);
        shell.read_with(cx, |shell, _| shell.screen().expect("Logs is open"))
    }

    fn shown(logs: &Entity<Logs>, cx: &VisualTestContext) -> (model::Span, String) {
        logs.read_with(cx, |logs, _| (logs.span.clone(), logs.text.clone()))
    }

    #[gpui::test]
    fn a_range_is_the_same_in_logs_and_elsewhere_and_leaves_the_filters(cx: &mut TestAppContext) {
        let (shell, logs, cx) = open_in_shell(&[50, 1], cx);
        logs.update(cx, |logs, cx| logs.edit("app:app".into(), cx));
        dashboard(Period::Last(Range::H6), cx);
        assert_eq!(shown(&logs, cx), (model::Span::Last(Range::H6), "app:app".into()));

        let (from, to) = (now_us() / 1_000_000 - 180_000, now_us() / 1_000_000 - 3000);
        dashboard(Period::Exact(from as i64, to as i64), cx);
        logs.read_with(cx, |logs, _| {
            assert!(logs.text.starts_with("app:app since:"), "{}", logs.text);
            let asked = model::Span::Exact {
                from_us: from * 1_000_000,
                to_us: Some(to * 1_000_000),
            };
            assert_eq!(logs.span, asked);
        });
        assert_eq!(
            elsewhere(cx),
            Period::Exact(from as i64, to as i64),
            "following is not a new pick"
        );
        dashboard(Period::Last(Range::H1), cx);
        assert_eq!(shown(&logs, cx), (model::Span::Last(Range::H1), "app:app".into()));

        logs.update(cx, |logs, cx| logs.set_span(model::Span::Last(Range::H24), cx));
        assert_eq!(elsewhere(cx), Period::Last(Range::H24));
        dashboard(Period::Last(Range::M5), cx);
        let logs = leave_and_return(&shell, cx);
        assert_eq!(shown(&logs, cx), (model::Span::Last(Range::M5), "app:app".into()));
    }

    #[gpui::test]
    fn this_boot_stays_in_logs_and_is_a_time_elsewhere_until_another_is_picked(cx: &mut TestAppContext) {
        let (shell, logs, cx) = open_in_shell(&[1], cx);
        logs.update(cx, |logs, cx| logs.set_span(model::Span::Last(Range::H6), cx));
        logs.update(cx, |logs, cx| logs.set_span(model::Span::ThisBoot, cx));
        settle(cx);
        let booted = (booted_us() / 1_000_000) as i64;
        assert!(matches!(elsewhere(cx), Period::Exact(from, _) if from == booted));
        let logs = leave_and_return(&shell, cx);
        assert_eq!(shown(&logs, cx), (model::Span::ThisBoot, String::new()));
        dashboard(Period::Last(Range::M30), cx);
        assert_eq!(shown(&logs, cx).0, model::Span::Last(Range::M30));
    }

    #[gpui::test]
    fn times_typed_are_shared_and_taking_them_out_gives_no_exact_time_back(cx: &mut TestAppContext) {
        let (logs, cx) = open(&[1], cx);
        logs.update(cx, |logs, cx| logs.edit("since:3d until:1d".into(), cx));
        let Period::Exact(from, to) = elsewhere(cx) else {
            panic!("an exact time")
        };
        assert!((to - from).abs_diff(2 * 86400) <= 1);
        logs.update(cx, |logs, cx| logs.edit(String::new(), cx));
        settle(cx);
        assert_eq!(shown(&logs, cx).0, model::Span::ThisBoot);
        assert_eq!(elsewhere(cx), Period::Last(Range::M30));
    }

    #[gpui::test]
    fn an_unlinked_logs_is_not_moved_and_moves_nothing(cx: &mut TestAppContext) {
        let (logs, cx) = open(&[1], cx);
        cx.update(|_, cx| crate::ui::widgets::range::link(Scope::Logs, false, cx));
        dashboard(Period::Last(Range::H6), cx);
        assert_eq!(shown(&logs, cx).0, model::Span::ThisBoot);
        logs.update(cx, |logs, cx| logs.set_span(model::Span::Last(Range::H24), cx));
        assert_eq!(elsewhere(cx), Period::Last(Range::H6));
    }

    #[gpui::test]
    fn a_link_to_a_moment_wins_over_the_shared_range(cx: &mut TestAppContext) {
        let (shell, _, cx) = open_in_shell(&[10], cx);
        cx.update(|_, cx| navigate(Tab::Gpu, View::Main, Default::default(), cx));
        dashboard(Period::Last(Range::M5), cx);
        let link = crate::ui::context::Link::at(now_us() - 10 * HOUR);
        cx.update(|_, cx| navigate(Tab::Logs, View::Main, link, cx));
        settle(cx);
        let logs: Entity<Logs> = shell.read_with(cx, |shell, _| shell.screen().expect("Logs is open"));
        assert!(matches!(
            shown(&logs, cx).0,
            model::Span::ThisBoot | model::Span::Boot(_)
        ));
        assert_eq!(elsewhere(cx), Period::Last(Range::M5));
    }

    #[gpui::test]
    fn enter_on_a_button_of_the_picker_presses_it_and_does_not_only_close_it(cx: &mut TestAppContext) {
        let (logs, cx) = open(&[2, 1], cx);
        cx.update(|window, cx| logs.update(cx, |logs, cx| logs.open_picker(window, cx)));
        settle(cx);
        // back from the first field: the two shortcuts, then the way of asking
        for _ in 0..3 {
            press("shift-tab", cx);
        }
        press("enter", cx);
        settle(cx);
        logs.read_with(cx, |logs, _| {
            assert!(logs.picker_open, "the panel is still there to be filled in");
            assert!(matches!(logs.picker.as_ref().map(|p| p.mode), Some(Mode::Around)));
        });
    }
}
