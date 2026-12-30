use gpui::{
    Anchor, AnyElement, AppContext, Context, Entity, Focusable, IntoElement, ParentElement, Styled, Window, div,
    prelude::FluentBuilder,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::{Disableable, Sizable};
use jiff::tz::TimeZone;

use super::{Logs, model};
use crate::data::logs::{now_us, time};
use crate::ui::theme::{rem_px, theme};
use crate::ui::widgets::mark::Tone;
use crate::ui::widgets::popover::popover;
use crate::ui::widgets::segmented::{segment, segmented_full};

const WIDTH: f32 = 340.;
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
    from: Entity<InputState>,
    to: Entity<InputState>,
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

fn pick_range(from: &str, to: &str, now: u64, tz: &TimeZone) -> Result<Picked, String> {
    let start = time::read(from, now, tz).ok_or_else(|| not_a_time("From", from))?;
    let end = time::read_end(to, start.at, now, tz).ok_or_else(|| not_a_time("To", to))?;
    if end.at.us <= start.at.us {
        return Err("From has to be earlier than To".into());
    }
    Ok(Picked {
        times: format!(
            "since:{} until:{}",
            time::write(&start.at, tz),
            time::write(&end.at, tz)
        ),
        reads_as: format!("{} to {}", shown(start.at.us, tz), shown(end.at.us, tz)),
        notes: start.note.into_iter().chain(end.note).collect(),
    })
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
        self.picker = Some(Picker {
            mode: Mode::Range,
            from: field("yesterday 22:00"),
            to: field("06:00"),
            at: field("03:00"),
            within_s: 60,
        });
    }

    pub(super) fn open_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.ensure_picker(window, cx);
        let (from, to) = self.view.range;
        let selected = self.selected.and_then(|r| self.scan.index().row(r).map(|r| r.t_us));
        let text = |us| model::clock(us, FIELD_FORMAT, &self.tz);
        if let Some(p) = &self.picker {
            let values = [(&p.from, from), (&p.to, to), (&p.at, selected.unwrap_or(to))];
            for (input, us) in values {
                let value = text(us);
                input.update(cx, |s, cx| s.set_value(value, window, cx));
            }
            p.from.read(cx).focus_handle(cx).focus(window, cx);
        }
        self.picker_open = true;
        cx.notify();
    }

    fn picked(&self, cx: &gpui::App) -> Option<Result<Picked, String>> {
        let p = self.picker.as_ref()?;
        let value = |input: &Entity<InputState>| input.read(cx).value().to_string();
        let now = now_us();
        Some(match p.mode {
            Mode::Range => pick_range(&value(&p.from), &value(&p.to), now, &self.tz),
            Mode::Around => pick_around(&value(&p.at), p.within_s, now, &self.tz),
        })
    }

    fn apply_picker(&mut self, cx: &mut Context<Self>) {
        if let Some(Ok(p)) = self.picked(cx) {
            self.picker_open = false;
            self.use_times(&p.times, p.notes, cx);
        }
    }

    fn shortcut(&mut self, span: Option<(String, String)>, cx: &mut Context<Self>) {
        let now = now_us();
        if let Some(Ok(p)) = span.map(|(from, to)| pick_range(&from, &to, now, &self.tz)) {
            self.picker_open = false;
            self.use_times(&p.times, p.notes, cx);
        }
    }

    #[cfg(debug_assertions)]
    pub(super) fn type_in_picker(&mut self, typed: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(p) = &mut self.picker else { return };
        let Some((first, second)) = typed.split_once('|') else {
            return;
        };
        let set = |input: &Entity<InputState>, value: &str, window: &mut Window, cx: &mut Context<Self>| {
            let value = value.to_string();
            input.update(cx, |s, cx| s.set_value(value, window, cx));
        };
        if first == "around" {
            p.mode = Mode::Around;
            set(&p.at, second, window, cx);
        } else {
            set(&p.from, first, window, cx);
            set(&p.to, second, window, cx);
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
            .when_some(self.picker.as_ref(), |d, p| d.track_focus(&p.from.focus_handle(cx)))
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
        let fields = match p.mode {
            Mode::Range => {
                let short = |id: &'static str, label: &'static str| Button::new(id).outline().xsmall().label(label);
                div()
                    .flex()
                    .flex_col()
                    .gap(rem_px(8.))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .gap(rem_px(6.))
                            .child(short("logs-last-night", "Last night").on_click(
                                cx.listener(|this, _, _, cx| this.shortcut(time::last_night(now_us(), &this.tz), cx)),
                            ))
                            .child(short("logs-yesterday", "Yesterday").on_click(
                                cx.listener(|this, _, _, cx| this.shortcut(time::yesterday(now_us(), &this.tz), cx)),
                            )),
                    )
                    .child(labelled("From", &p.from))
                    .child(labelled("To", &p.to))
            }
            Mode::Around => div()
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
                )),
        };
        let picked = self.picked(cx);
        let ok = matches!(picked, Some(Ok(_)));
        let says = div().flex().flex_col().gap(rem_px(3.)).text_size(t.caption);
        let says = match picked {
            Some(Ok(p)) => says.child(p.reads_as).children(
                p.notes
                    .into_iter()
                    .map(|n| div().text_color(Tone::Warning.colour(t)).child(n)),
            ),
            Some(Err(why)) => says.child(div().text_color(Tone::Bad.colour(t)).child(why)),
            None => says,
        };
        div()
            .w(rem_px(WIDTH))
            .flex()
            .flex_col()
            .gap(rem_px(10.))
            .child(mode)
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
    use crate::data::logs::{Scope, fake, without_times};
    use crate::ui::shell::{Shell, Tab, navigate, settle, test_window};
    use crate::ui::views::View;
    use crate::ui::widgets::range::Range;

    const HOUR: u64 = 3600 * 1_000_000;

    fn open<'a>(entries_ago_h: &[u64], cx: &'a mut TestAppContext) -> (Entity<Logs>, &'a mut VisualTestContext) {
        let now = now_us();
        let entry = |h: &u64| fake::entry(now - h * HOUR, 6, "app", &format!("{h} hours ago"), &[]);
        fake::install(entries_ago_h.iter().map(entry).collect());
        let (shell, cx): (Entity<Shell>, _) = test_window(cx);
        cx.update(|_, cx| navigate(Tab::Logs, View::Main, Default::default(), cx));
        settle(cx);
        let logs = shell.read_with(cx, |shell, _| shell.screen().expect("Logs is open"));
        (logs, cx)
    }

    fn scope(logs: &Logs) -> Scope {
        logs.reading().scope().clone()
    }

    #[test]
    fn the_fields_give_the_query_the_span_they_show() {
        let tz = TimeZone::get("Europe/Berlin").expect("these tests need the zone database");
        let now = 1_798_632_000_000_000;
        let night = pick_range("yesterday 22:00", "06:00", now, &tz).unwrap();
        assert_eq!(night.times, "since:2026-12-29T22:00:00 until:2026-12-30T06:00:00");
        let near = pick_around("2026-10-25 02:30", 10, now, &tz).unwrap();
        assert_eq!(near.times, "around:2026-10-25T02:30:00~10s");
        assert!(
            near.notes[0].contains("came twice"),
            "the other 02:30 must not go unmentioned: {:?}",
            near.notes
        );
        for (from, to, why) in [
            ("noon", "06:00", "From: “noon” is not a time"),
            ("03:00", "", "To needs a time"),
            ("2026-12-29 03:00", "2026-12-28 03:00", "From has to be earlier than To"),
        ] {
            assert_eq!(pick_range(from, to, now, &tz), Err(why.into()), "{from} to {to}");
        }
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
                Scope::range(second - HOUR / 2, second + HOUR / 2),
                "older entries are only reachable if the scan is of that hour alone"
            );
            assert_eq!(logs.hour_around(), None, "offering the same hour again reaches nothing");
        });
    }
}
