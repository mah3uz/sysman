use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use gpui::{
    AnyElement, Context, IntoElement, ParentElement, SharedString, StatefulInteractiveElement, Styled, div,
    prelude::FluentBuilder,
};
use gpui_component::tooltip::Tooltip;
use jiff::tz::TimeZone;
use journal::reader::{Fields, Filter, Seek};

use super::facets::{beside, top};
use super::menu::Choice;
use super::model::{self, Span, between, boot_label, thousands};
use super::{Logs, chips};
use crate::data::logs::time::Stamp;
use crate::data::logs::{
    BootSummary, Count, Field, Moment, Part, Query, ROW_CAP, Scan, ScanState, Scope, open_journal,
};
use crate::ui::theme::{rem_px, theme};
use crate::ui::widgets::rows::{ROW, cell, row, rows};
use crate::ui::widgets::state::{State, reading, state};
use crate::ui::widgets::text::caption;

const SECOND: u64 = 1_000_000;
/// Under this a change is chance.
const LISTED_FROM: u64 = 10;
const SHORTEST_BOOT: u64 = 60 * SECOND;
/// The first entry of a boot comes this soon, or the journal has lost its beginning.
const BEGINS_WITHIN: u64 = 120 * SECOND;
/// Times on that differ by less than this part of the whole count as the same.
const SAME_WITHIN: u64 = 20;
const WAIT: Duration = Duration::from_millis(200);
const NUMBER: f32 = 76.;
const TABLE: f32 = 560.;

type Times = (u64, u64);

/// The two spans to compare, both ends included.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Plan {
    now: Times,
    before: Times,
    /// The boot `before` is the start of, when the journal may have lost that.
    may_be_cut: Option<String>,
    words: [String; 2],
    /// How long the computer was on in each, where that alone would change the counts.
    on: Option<[u64; 2]>,
}

/// Why there is no comparison, as a title and a sentence.
type Refused = (&'static str, String);

const TOO_LITTLE: &str = "Not enough earlier log";
const NOT_ALIKE: &str = "This can't be compared";

fn refusal(why: String) -> Result<Plan, Refused> {
    Err((TOO_LITTLE, why))
}

/// What to compare `now` with: the boot before when it is a whole `boot`, else as much time just before it.
fn plan(now: Times, boot: Option<&str>, boots: &[BootSummary], tz: &TimeZone) -> Result<Plan, Refused> {
    let words = |now: Times, before: Times| [now, before].map(|(a, b)| between(a, b + 1, tz));
    let Some(oldest) = boots.first() else {
        return refusal("The journal does not say how far back it goes.".into());
    };
    let (from, to) = now;
    let length = to.saturating_sub(from) + 1;
    if let Some(id) = boot {
        let at = boots.iter().position(|b| b.id == id).unwrap_or(0);
        let Some(i) = at.checked_sub(1) else {
            return refusal("The journal has no boot before this one.".into());
        };
        let earlier = &boots[i];
        let name = boot_label(i, boots);
        let same = length.min(earlier.last_us - earlier.first_us + 1);
        if same < SHORTEST_BOOT {
            return refusal(format!("{name} lasted {}.", model::span(same)));
        }
        let long = model::span(same);
        let the_boot = |i: usize| match boots[i].current {
            true => "this boot".to_string(),
            false => boot_label(i, boots).to_lowercase(),
        };
        return Ok(Plan {
            now: (from, from + same - 1),
            before: (earlier.first_us, earlier.first_us + same - 1),
            may_be_cut: (i == 0).then(|| earlier.id.clone()),
            words: [
                format!("the first {long} of {}", the_boot(at)),
                format!("the first {long} of {}", the_boot(i)),
            ],
            on: None,
        });
    }
    let start = from.saturating_sub(length);
    if oldest.first_us > start {
        let at = |us| model::clock(us, "%b %-d %H:%M", tz);
        return refusal(format!(
            "This needs entries from {}, and the journal starts at {}.",
            at(start),
            at(oldest.first_us)
        ));
    }
    let before = (start, from - 1);
    let on = |(a, b): Times| -> u64 {
        let inside = |s: &BootSummary| {
            let end = if s.current { s.last_us.max(to) } else { s.last_us };
            (end.min(b) + 1).saturating_sub(s.first_us.max(a))
        };
        boots.iter().map(inside).sum()
    };
    let (on_now, on_before) = (on(now), on(before));
    let long = model::span(length);
    if on_before == 0 {
        return refusal(format!("The computer was off in the {long} before."));
    }
    if on_before * 2 < on_now || on_now * 2 < on_before {
        return refusal(format!(
            "The computer was on for {} of this time and for {} of the {long} before, too different to compare.",
            model::span(on_now),
            model::span(on_before)
        ));
    }
    Ok(Plan {
        now,
        before,
        may_be_cut: None,
        words: words(now, before),
        on: (on_now.abs_diff(on_before) > length / SAME_WITHIN).then_some([on_now, on_before]),
    })
}

/// Whether the query asks for something that belongs to one time, which an earlier one cannot be asked for.
fn of_one_time(q: &Query) -> bool {
    let tied = [&q.only, &q.not]
        .iter()
        .any(|c| !(c.boots.is_empty() && c.runs.is_empty() && c.sessions.is_empty() && c.pids.is_empty()));
    tied || q.findings.is_some() || q.search().is_some()
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Change {
    unit: String,
    /// The units it is, for one that gets a new name each time it starts.
    names: Vec<String>,
    now: u64,
    before: u64,
}

/// A name for what starts under a new number each time, such as `app-gnome-firefox-4127.scope`.
fn lasting(unit: &str) -> String {
    let numbered = unit.ends_with(".scope") || ["app-", "run-", "dbus-"].iter().any(|p| unit.starts_with(p));
    if !numbered {
        return unit.strip_suffix(".service").unwrap_or(unit).to_string();
    }
    let word = |w: &str| {
        let id = w.contains(|c: char| c.is_ascii_digit()) && w.chars().all(|c| c.is_ascii_hexdigit() || c == 'u');
        if id { "…".to_string() } else { w.to_string() }
    };
    let mut out = String::new();
    for part in unit.split_inclusive(['-', '@', '.']) {
        let end = part.len() - usize::from(part.ends_with(['-', '@', '.']));
        out += &word(&part[..end]);
        out += &part[end..];
    }
    out
}

fn changes(now: &[Count], before: &[Count]) -> Vec<Change> {
    let mut by_unit: HashMap<String, Change> = HashMap::new();
    for (counts, is_now) in [(now, true), (before, false)] {
        for c in counts {
            let unit = lasting(&c.value);
            let change = by_unit.entry(unit.clone()).or_insert(Change {
                unit,
                names: vec![],
                now: 0,
                before: 0,
            });
            let n = u64::from(c.by_priority.total());
            if is_now {
                change.now += n;
                change.names.push(c.value.clone());
            } else {
                change.before += n;
            }
        }
    }
    let mut out: Vec<Change> = by_unit
        .into_values()
        .filter(|c| c.now.max(c.before) >= LISTED_FROM)
        .collect();
    out.sort_by(|a, b| {
        let most = b.now.abs_diff(b.before).cmp(&a.now.abs_diff(a.before));
        most.then_with(|| a.unit.cmp(&b.unit))
    });
    out
}

struct Compared {
    words: [String; 2],
    on: Option<[u64; 2]>,
    all: [u64; 2],
    changes: Vec<Change>,
}

fn count(scan: &Scan, q: &Query, (from, to): Times) -> (Vec<Count>, u64) {
    let mut q = q.clone();
    (q.since, q.until, q.around) = (Some(Moment::at(from)), Some(Moment::at(to)), None);
    let units = top(scan, None, &q, Field::Unit).values;
    let all = scan.index().histogram(&beside(&q, Field::Unit), None, from, to + 1, 1);
    (units, all[0].total().into())
}

/// Whether the journal still has the beginning of a boot.
fn begins(boot: &str) -> anyhow::Result<bool> {
    let mut j = open_journal()?;
    j.set_filter(&Filter::default().any([("_BOOT_ID", boot)]))?;
    j.seek(Seek::Head)?;
    let first = j.next(Fields::Only(&["_BOOT_ID"]))?;
    let since = first.and_then(|e| Stamp::of(&e).boot).map(|(_, since)| since);
    Ok(since.is_some_and(|since| since <= BEGINS_WITHIN))
}

fn compared(scan: &Scan, earlier: &Scan, q: &Query, plan: Plan) -> Compared {
    let (units, all) = count(scan, q, plan.now);
    let (units_before, all_before) = count(earlier, q, plan.before);
    Compared {
        words: plan.words,
        on: plan.on,
        all: [all, all_before],
        changes: changes(&units, &units_before),
    }
}

/// A scan of the earlier span, which stops being read when nothing waits for it.
struct Reading(Arc<Scan>);

impl Drop for Reading {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

#[derive(Default)]
pub(super) struct Compare {
    /// The scan and the query the result is for.
    asked: Option<(u64, u64)>,
    reading: Option<Reading>,
    result: Option<Result<Compared, Refused>>,
    list: gpui::UniformListScrollHandle,
}

impl Logs {
    /// Compares once for a range and query: what arrives meanwhile would only move the numbers.
    pub(super) fn compare(&mut self, cx: &mut Context<Self>) {
        let key = self.view.key;
        let asked = Some((key.scan, key.query));
        let ready = key.settled && !self.stale() && key.query == self.query_gen;
        if !ready || self.charts.compare.asked == asked {
            return;
        }
        self.charts.compare = Compare {
            asked,
            ..Compare::default()
        };
        let planned = self.plan();
        let plan = match planned {
            Ok(plan) => plan,
            Err(why) => {
                self.charts.compare.result = Some(Err(why));
                return;
            }
        };
        let scan = self.scan.clone();
        let here = scan.index().covers(plan.before.0, plan.before.1);
        let earlier = if here {
            scan.clone()
        } else {
            let earlier = Scan::start(Scope::range(plan.before.0, plan.before.1));
            self.charts.compare.reading = Some(Reading(earlier.clone()));
            earlier
        };
        let query = self.query.clone();
        cx.spawn(async move |this, cx| {
            while earlier.state().is_running() {
                cx.background_executor().timer(WAIT).await;
                this.update(cx, |_, cx| cx.notify()).ok();
            }
            let task = cx.background_executor().spawn(async move {
                if let ScanState::Failed(why) = earlier.state() {
                    return Err(("The earlier entries could not be read", why));
                }
                if earlier.index().dropped() > 0 {
                    let cap = thousands(ROW_CAP as u64);
                    let why = format!("The time before has more than {cap} entries. Choose a shorter time.");
                    return Err((NOT_ALIKE, why));
                }
                if let Some(boot) = &plan.may_be_cut
                    && !begins(boot).unwrap_or(false)
                {
                    return Err((
                        TOO_LITTLE,
                        "The journal no longer has the beginning of the boot before.".into(),
                    ));
                }
                Ok(compared(&scan, &earlier, &query, plan))
            });
            let result = task.await;
            this.update(cx, |this, cx| {
                if this.charts.compare.asked == asked {
                    this.charts.compare.reading = None;
                    this.charts.compare.result = Some(result);
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    fn plan(&self) -> Result<Plan, Refused> {
        if self.files_name().is_some() {
            let why = "Log files are not read as far back as the time before. Take them out to compare the journal.";
            return Err((NOT_ALIKE, why.into()));
        }
        if of_one_time(&self.query) {
            let why = "The filter names a text, a finding, a boot, a run, a session or a process, and the time \
                       before can't be counted by that. Take it out to compare.";
            return Err((NOT_ALIKE, why.into()));
        }
        let boots = &self.view.boots;
        let boot = match &self.span {
            _ if self.controls.window.is_some() => None,
            Span::ThisBoot => boots.iter().find(|b| b.current).map(|b| b.id.as_str()),
            Span::Boot(id) => Some(id.as_str()),
            Span::Last(_) | Span::Exact { .. } => None,
        };
        let (from, end) = self.view.across;
        let plan = plan((from, end - 1), boot, boots, &self.tz)?;
        if !self.scan.index().covers(plan.now.0, plan.now.1) {
            let why = "This time has more entries than are kept here. Choose a shorter time.";
            return Err((NOT_ALIKE, why.into()));
        }
        Ok(plan)
    }

    pub(super) fn comparison(&self, cx: &Context<Self>) -> AnyElement {
        let compare = &self.charts.compare;
        let done = match &compare.result {
            Some(Ok(done)) => done,
            Some(Err((title, why))) => return state(State::Nothing, *title, why.clone(), cx).into_any_element(),
            None => {
                let n = compare.reading.as_ref().map(|r| r.0.entries_read());
                let what = match n {
                    Some(n) => format!("Reading the time before · {} entries", thousands(n)),
                    None => "Counting…".to_string(),
                };
                return reading(what, cx).into_any_element();
            }
        };
        let [now, before] = &done.words;
        let [n, n_before] = done.all.map(thousands);
        let words = div()
            .flex_1()
            .min_w(rem_px(150.))
            .flex()
            .flex_col()
            .gap(rem_px(4.))
            .child(caption(format!("Now: {now}, {n} entries"), cx))
            .child(caption(format!("Before: {before}, {n_before} entries"), cx))
            .children(done.on.map(|on| {
                let [on, on_before] = on.map(model::span);
                caption(format!("The computer was on for {on} now and {on_before} before"), cx)
            }))
            .child(caption(
                format!("Units with {LISTED_FROM} entries or more in either, the largest change first"),
                cx,
            ));
        if done.changes.is_empty() {
            let why = format!("No unit wrote {LISTED_FROM} entries in either time.");
            return state(State::Nothing, "Too few entries to compare", why, cx).into_any_element();
        }
        let t = theme(cx);
        let head = |name: &'static str| cell(name, NUMBER, cx).text_right().text_color(t.text_tertiary);
        let head = div()
            .h(rem_px(ROW))
            .flex_shrink_0()
            .px(rem_px(4.))
            .flex()
            .flex_row()
            .items_center()
            .text_size(t.small_caption)
            .child(div().flex_1().min_w_0().text_color(t.text_tertiary).child("Unit"))
            .child(head("Now"))
            .child(head("Before"))
            .child(head("Change"));
        let list = rows(
            "logs-compare",
            done.changes.len(),
            &compare.list,
            cx.processor(|this, range: std::ops::Range<usize>, _, cx| {
                range.filter_map(|i| this.change(i, cx)).collect()
            }),
            cx,
        );
        div()
            .size_full()
            .flex()
            .flex_row()
            .gap(rem_px(24.))
            .child(
                div()
                    .flex_1()
                    .flex_basis(rem_px(TABLE))
                    .max_w(rem_px(TABLE))
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(head)
                    .child(list),
            )
            .child(words)
            .into_any_element()
    }

    fn change(&self, i: usize, cx: &Context<Self>) -> Option<AnyElement> {
        let c = self.charts.compare.result.as_ref()?.as_ref().ok()?.changes.get(i)?;
        let t = theme(cx);
        let part = Part::Key("unit");
        let chosen = |name: &String| self.names(&Choice::new("Unit", part.clone(), name.clone()));
        let on = !c.names.is_empty() && c.names.iter().all(chosen);
        let more = c.now >= c.before;
        let change = match (c.now, c.before) {
            (_, 0) => "only now".to_string(),
            (0, _) => "only before".to_string(),
            (a, b) if a == b => "same".to_string(),
            (a, b) => format!("{}{}", if more { "+" } else { "−" }, thousands(a.abs_diff(b))),
        };
        let name = model::plain(&c.unit);
        let tip: SharedString = match (on, c.names.len()) {
            (true, _) => format!("{name} · click to take this filter out"),
            (_, 0) => format!("{name} · nothing from it in the time shown"),
            _ => format!("{name} · click to show only this"),
        }
        .into();
        let number = |n: u64| cell(thousands(n), NUMBER, cx).text_right();
        let names = c.names.clone();
        let line = row(("logs-compare", i), on, cx)
            .px(rem_px(4.))
            .rounded(rem_px(4.))
            .child(div().flex_1().min_w_0().truncate().child(name))
            .child(number(c.now))
            .child(number(c.before))
            .child(cell(change, NUMBER, cx).text_right().text_color(t.text))
            .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx));
        let line = line.when(names.is_empty(), |d| d.cursor_default());
        Some(
            line.on_click(cx.listener(move |this, _, _, cx| {
                let without = chips::without_only(&this.text, &part);
                let text = match (names.is_empty(), on) {
                    (true, _) => return,
                    (_, true) => without,
                    _ => names.iter().fold(without, |text, n| chips::also(&text, &part, n)),
                };
                this.edit(text, cx);
            }))
            .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use gpui::TestAppContext;

    use super::super::model::Panel;
    use super::super::testing::{open, shown};
    use super::*;
    use crate::data::logs::{BootEnd, Bucket, fake, now_us};
    use crate::ui::shell::settle;
    use crate::ui::widgets::range::Range;

    const HOUR: u64 = 3600 * SECOND;

    fn boot(id: &str, from_h: u64, to_h: u64, current: bool) -> BootSummary {
        BootSummary {
            id: id.into(),
            first_us: from_h * HOUR,
            last_us: to_h * HOUR,
            current,
            end: BootEnd::Clean,
            crashes: 0,
            failed_units: 0,
            oom_kills: 0,
            note: None,
        }
    }

    fn week() -> [BootSummary; 3] {
        [
            boot("a", 100, 124, false),
            boot("b", 148, 149, false),
            boot("c", 150, 160, true),
        ]
    }

    fn of(now_h: (u64, u64), boot: Option<&str>) -> Result<Plan, Refused> {
        let now = (now_h.0 * HOUR, now_h.1 * HOUR - 1);
        plan(now, boot, &week(), &TimeZone::UTC)
    }

    #[test]
    fn a_time_the_journal_does_not_cover_is_not_compared_with() {
        let hours = |(a, b): Times| (a / HOUR, (b + 1) / HOUR);
        let good = of((112, 124), None).unwrap();
        assert_eq!(hours(good.before), (100, 112), "as long, and just before");
        assert_eq!(good.on, None);
        let boots = [boot("a", 100, 106, false), boot("b", 108, 120, true)];
        let p = plan((110 * HOUR, 120 * HOUR - 1), None, &boots, &TimeZone::UTC).unwrap();
        let on =
            p.on.expect("two hours off explain a part of any change")
                .map(|us| us / HOUR);
        assert_eq!(on, [10, 8]);
        for (now, boot, why) in [
            ((110, 124), None, "the journal starts at"),
            ((148, 149), None, "The computer was off in the 1h 0m before"),
            ((150, 154), None, "too different to compare"),
            ((100, 124), Some("a"), "no boot before this one"),
        ] {
            let (title, refused) = of(now, boot).unwrap_err();
            assert_eq!(title, "Not enough earlier log");
            assert!(refused.contains(why), "{now:?}: {refused}");
        }
        assert!(plan((HOUR, 2 * HOUR), None, &[], &TimeZone::UTC).is_err());
    }

    #[test]
    fn two_boots_are_compared_over_as_long_from_their_start() {
        let p = of((150, 160), Some("c")).unwrap();
        assert_eq!(
            p.now.1 - p.now.0,
            p.before.1 - p.before.0,
            "ten hours against one say nothing"
        );
        assert_eq!((p.now.0, p.before.0), (150 * HOUR, 148 * HOUR));
        assert_eq!(p.may_be_cut, None);
        let p = of((148, 149), Some("b")).unwrap();
        assert_eq!(
            p.may_be_cut.as_deref(),
            Some("a"),
            "the oldest boot's start may be gone, so it has to be looked at"
        );
    }

    #[test]
    fn a_change_is_listed_only_where_there_is_enough_and_the_largest_comes_first() {
        let counts = |of: &[(&str, u32)]| -> Vec<Count> {
            let count = |(unit, info): &(&str, u32)| Count {
                value: unit.to_string(),
                by_priority: Bucket {
                    info: *info,
                    ..Default::default()
                },
            };
            of.iter().map(count).collect()
        };
        let now = counts(&[
            ("web.service", 500),
            ("rare.service", 9),
            ("app-gnome-firefox-4127.scope", 12),
            ("app-gnome-firefox-88.scope", 8),
        ]);
        let before = counts(&[("web", 400), ("gone.service", 130), ("app-gnome-firefox-977.scope", 21)]);
        let found = changes(&now, &before);
        let told: Vec<_> = found.iter().map(|c| (c.unit.as_str(), c.now, c.before)).collect();
        assert_eq!(
            told,
            [
                ("gone", 0, 130),
                ("web", 500, 400),
                ("app-gnome-firefox-….scope", 20, 21)
            ],
            "a browser started again is not a new unit, and nine entries are chance"
        );
        assert_eq!(found[2].names.len(), 2, "a click shows both of them");
    }

    #[test]
    fn only_what_is_numbered_at_each_start_loses_its_number() {
        for (unit, kept) in [
            ("user@1000.service", "user@1000"),
            ("postgresql-15.service", "postgresql-15"),
            ("session-3.scope", "session-….scope"),
            ("run-u42.scope", "run-….scope"),
            (
                "app-firefox@8b1a9953c4611296a827abf8c47804d7.service",
                "app-firefox@….service",
            ),
            ("app-gnome-code-9.scope", "app-gnome-code-….scope"),
        ] {
            assert_eq!(lasting(unit), kept);
        }
    }

    #[gpui::test]
    fn a_text_is_not_compared_by_leaving_it_out(cx: &mut TestAppContext) {
        let now = now_us();
        let entry = |i: u64| fake::entry(now - i * SECOND, 6, "app", "m", &[]);
        let (logs, cx) = open((1..30).rev().map(entry).collect(), cx);
        logs.update(cx, |l, cx| {
            l.edit("session:3".into(), cx);
        });
        settle(cx);
        logs.update(cx, |l, _| {
            let (title, _) = l.plan().unwrap_err();
            assert_eq!(title, NOT_ALIKE);
        });
    }

    #[gpui::test]
    fn a_log_file_is_not_compared_with_what_the_journal_had_before(cx: &mut TestAppContext) {
        let now = now_us();
        let entry = |i: u64| fake::entry(now - i * SECOND, 6, "app", "m", &[]);
        let (logs, cx) = open((1..30).rev().map(entry).collect(), cx);
        for query in ["file:/var/log/app.log", "file:/var/log/app.log file:journal"] {
            logs.update(cx, |l, cx| {
                l.edit(query.into(), cx);
            });
            settle(cx);
            logs.update(cx, |l, _| {
                let (_, why) = l.plan().unwrap_err();
                assert!(why.starts_with("Log files"), "{query}: {why}");
            });
        }
    }

    #[gpui::test]
    fn the_time_just_before_is_counted_and_drawn_beside_now(cx: &mut TestAppContext) {
        let now = now_us();
        let web = |s: u64| fake::entry(now - s * SECOND, 6, "web", "m", &[("_SYSTEMD_UNIT", "web.service")]);
        let db = |s: u64| fake::entry(now - s * SECOND, 6, "db", "m", &[("_SYSTEMD_UNIT", "db.service")]);
        let earlier = (310..340).rev().map(web).chain((301..309).rev().map(db));
        let (logs, cx) = open(earlier.chain((10..22).rev().map(web)).collect(), cx);
        logs.update(cx, |l, cx| l.set_span(Span::Last(Range::M5), cx));
        assert_eq!(shown(&logs, cx), 12);
        logs.update(cx, |l, cx| {
            l.view.boots = [BootSummary {
                first_us: now - 3 * HOUR,
                last_us: now,
                ..boot("a", 0, 0, true)
            }]
            .into();
            l.set_panel(true, Panel::Compared, cx);
        });
        for _ in 0..20 {
            cx.executor().advance_clock(WAIT);
            settle(cx);
        }
        logs.read_with(cx, |l, _| {
            let done = match &l.charts.compare.result {
                Some(Ok(done)) => done,
                Some(Err(why)) => panic!("{why:?}"),
                None => panic!("still counting"),
            };
            assert_eq!(done.all, [12, 38]);
            let units: Vec<_> = done
                .changes
                .iter()
                .map(|c| (c.unit.as_str(), c.now, c.before))
                .collect();
            assert_eq!(units, [("web", 12, 30)], "eight entries of db are chance");
        });
    }
}
