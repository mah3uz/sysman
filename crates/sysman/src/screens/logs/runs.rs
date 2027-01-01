use std::collections::HashMap;

use gpui::{AnyElement, Context, Div, IntoElement, ParentElement, StatefulInteractiveElement, Styled, div};
use gpui_kit_assets::IconName;
use jiff::tz::TimeZone;
use journal::Entry;
use journal::categories::unit_and_run;
use journal::findings::FindingKind;

use super::list::{priority_label, priority_tone};
use super::menu::{Choice, Verb};
use super::{Card, Inspected, Logs, model, now_us, with_fetcher};
use crate::data::logs::session::{self, Session};
use crate::data::logs::time::elapsed;
use crate::data::logs::{Index, Part, Scan, Stop, Tally, tokens};
use crate::data::units::log::{self, Ending, Run};
use crate::data::units::{self, Id, ReadError, Unit};
use crate::data::why::unescape;
use crate::ui::context::{Link, Subject};
use crate::ui::shell::{Tab, navigate};
use crate::ui::theme::sizes::BODY;
use crate::ui::theme::{rem_px, theme};
use crate::ui::views::View;
use crate::ui::widgets::inspector::{action, actions, fact, facts_card, section};
use crate::ui::widgets::link_line::link_line;
use crate::ui::widgets::mark::Tone;
use crate::ui::widgets::mark::ToneColour as _;
use crate::ui::widgets::text::caption;
use crate::ui::widgets::timeline::{Span, ends, span_line, spans};

const FACT_LABEL: f32 = 7.5 * BODY;
const RUNS: usize = 12;
const RUN_LINES: usize = 5;
const CARDS: usize = 12;
/// systemd marks a unit failed some time after the line that reports it.
const SETTLE_US: u64 = 60_000_000;

/// The unit an entry is about, and whose manager runs it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Of {
    pub id: Id,
    pub uid: u32,
    pub run: Option<String>,
}

/// The manager itself and sign-in sessions are units too, with nothing to say about a program.
pub(super) fn unit_shown(unit: &str) -> bool {
    unit != "init.scope" && !(unit.starts_with("session-") && unit.ends_with(".scope"))
}

pub(super) fn unit_of(e: &Entry) -> Option<Of> {
    let (unit, run) = unit_and_run(e);
    let unit = unit.filter(|u| unit_shown(u))?;
    let own = ["_SYSTEMD_USER_UNIT", "USER_UNIT", "COREDUMP_USER_UNIT"];
    let user = own.iter().any(|f| e.get(f) == Some(unit));
    let uid = e.get("COREDUMP_UID").or_else(|| e.get("_UID"));
    Some(Of {
        id: Id {
            name: unit.to_string(),
            user,
        },
        uid: uid.and_then(|u| u.parse().ok()).unwrap_or(0),
        run: run.map(str::to_string),
    })
}

/// One run of a unit: what its manager wrote of it, with what of it is in the list's range.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Ran {
    run: String,
    start_us: u64,
    end_us: Option<u64>,
    /// `None` when its manager's own lines could not be read; the times are then its first and last entry's.
    ending: Option<Ending>,
    here: Option<Tally>,
}

fn merged(told: Vec<Run>, here: Vec<Tally>) -> Vec<Ran> {
    let mut here: HashMap<String, Tally> = here.into_iter().map(|t| (format!("{:032x}", t.run), t)).collect();
    let mut out: Vec<Ran> = told
        .into_iter()
        .map(|r| Ran {
            here: here.remove(&r.invocation),
            run: r.invocation,
            start_us: r.start_us,
            end_us: r.end_us,
            ending: Some(r.ending),
        })
        .collect();
    out.extend(here.into_iter().map(|(run, t)| Ran {
        run,
        start_us: t.first_us,
        end_us: Some(t.last_us),
        ending: None,
        here: Some(t),
    }));
    out.sort_by(|a, b| (a.start_us, &a.run).cmp(&(b.start_us, &b.run)));
    out
}

/// What a unit does at this moment, told from one failure or entry of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Now {
    pub tone: Tone,
    pub text: String,
    /// The run it is in.
    run: Option<String>,
}

fn now_of(read: Result<Unit, ReadError>, run: Option<&str>, at_us: u64, when: impl Fn(u64) -> String) -> Now {
    let said = |tone, text: String, run| Now { tone, text, run };
    let u = match read {
        Ok(u) => u,
        Err(ReadError::Gone) => return said(Tone::Quiet, "Gone".into(), None),
        Err(ReadError::Failed(_)) => return said(Tone::Quiet, "Its state now could not be read".into(), None),
    };
    let since = |word: &str| match u.since {
        Some(us) => format!("{word} since {}", when(us)),
        None => word.to_string(),
    };
    let same = u.invocation.is_some() && u.invocation.as_deref() == run;
    let (tone, text) = match (u.active.as_str(), u.sub.as_str(), u.load.as_str()) {
        ("failed", ..) => match u.since {
            Some(us) if !same && us > at_us + SETTLE_US => (Tone::Bad, format!("Failed at {}", when(us))),
            _ => (Tone::Bad, "Still failed".into()),
        },
        ("activating", "auto-restart", _) => (Tone::Warning, "Restarting".into()),
        ("activating", ..) => (Tone::Warning, "Starting".into()),
        ("deactivating", ..) => (Tone::Warning, "Stopping".into()),
        ("active", "exited", _) => (Tone::Good, since("Done")),
        ("active" | "reloading", "running" | "reload", _) => (Tone::Good, since("Running")),
        ("active" | "reloading", ..) => (Tone::Good, since("Active")),
        (_, _, "not-found") => (Tone::Quiet, "Gone".into()),
        _ if !same && u.result.as_deref() == Some("success") && u.since.is_some_and(|us| us > at_us) => {
            (Tone::Good, since("Ended normally").replace(" since ", " at "))
        }
        _ => (Tone::Quiet, "Not running".into()),
    };
    said(tone, text, u.invocation)
}

/// The state of each unit, asking each manager over one connection. `None` where there is no manager to ask.
fn states(ids: &[Id]) -> Vec<Option<Result<Unit, ReadError>>> {
    if cfg!(test) {
        return ids.iter().map(|_| None).collect();
    }
    #[cfg(debug_assertions)]
    if let Some(answer) = invented() {
        return ids.iter().map(answer).collect();
    }
    let mut managers = [None, None];
    ids.iter()
        .map(|id| {
            let manager = managers[usize::from(id.user)].get_or_insert_with(|| units::connect(id.user).ok());
            Some(units::read(&**manager.as_ref()?, id).map(|(unit, _)| unit))
        })
        .collect()
}

/// The units of the made-up journal are not this computer's; `SYSMAN_DEV_LOGS_UNITS` is `failed`, `gone` or `none`.
#[cfg(debug_assertions)]
fn invented() -> Option<impl Fn(&Id) -> Option<Result<Unit, ReadError>>> {
    std::env::var_os("SYSMAN_DEV_LOGS_DEMO")?;
    let how = std::env::var("SYSMAN_DEV_LOGS_UNITS").unwrap_or_default();
    Some(move |id: &Id| {
        let state = |active: &str, sub: &str, ago: u64| Unit {
            name: id.name.clone(),
            active: active.into(),
            sub: sub.into(),
            load: "loaded".into(),
            since: Some(now_us() - ago * SETTLE_US),
            ..Unit::default()
        };
        match how.as_str() {
            "none" => None,
            "gone" => Some(Err(ReadError::Gone)),
            "failed" => Some(Ok(state("failed", "failed", 204))),
            _ => Some(Ok(state("active", "running", 195))),
        }
    })
}

/// No one else's manager answers.
fn mine(of: &Of) -> bool {
    !of.id.user || of.uid == unsafe { libc::getuid() }
}

/// "18:09", with the day when that is not today.
fn moment(us: u64, tz: &TimeZone) -> String {
    let pattern = if model::same_day(us, now_us(), tz) {
        "%H:%M"
    } else {
        "%b %-d %H:%M"
    };
    model::clock(us, pattern, tz)
}

pub(super) struct UnitRead {
    runs: Vec<Ran>,
    at: Option<usize>,
    now: Option<Now>,
}

pub(super) struct SessionRead {
    told: Option<Session>,
    here: Option<Tally>,
    open: bool,
}

/// What the selected entry is part of: a unit and one run of it, and a sign-in session.
#[derive(Default)]
pub(super) struct About {
    pub of: Option<Of>,
    unit: Option<UnitRead>,
    session: Option<SessionRead>,
}

fn read_unit(scan: &Scan, of: &Of, at_us: u64, tz: &TimeZone, stop: &Stop) -> UnitRead {
    let state = mine(of)
        .then(|| states(std::slice::from_ref(&of.id)).remove(0))
        .flatten();
    let now = state.map(|s| now_of(s, of.run.as_deref(), at_us, |us| moment(us, tz)));
    let told = if of.run.is_some() && !stop.is_set() {
        log::runs_around(&of.id, of.uid, at_us).unwrap_or_default()
    } else {
        vec![]
    };
    let here = if of.run.is_some() {
        scan.index().runs(&of.id.name)
    } else {
        vec![]
    };
    let runs = merged(told, here);
    let at = of.run.as_ref().and_then(|run| runs.iter().position(|r| &r.run == run));
    UnitRead { runs, at, now }
}

fn read_session(index: &Index, row: u32) -> Option<(String, u32, Option<Tally>)> {
    let r = index.row(row)?;
    let id = index.origin(r).session()?;
    let boot = index.boot_id(r).to_string();
    let here = index.session(&boot, id);
    Some((boot, id, here))
}

/// What a card of a failed unit says once its log and state are read.
#[derive(Debug, Clone, Default)]
pub(super) struct Failing {
    title: Option<String>,
    why: Option<String>,
    pub now: Option<Now>,
}

fn capitalised(text: &str) -> String {
    let mut chars = text.chars();
    chars
        .next()
        .map_or_else(String::new, |c| c.to_uppercase().chain(chars).collect())
}

impl Logs {
    pub(super) fn read_about(&mut self, cx: &mut Context<Self>) {
        let Some((row, entry)) = self.inspected.as_ref().and_then(|i| Some((i.row, i.entry.clone()?))) else {
            return;
        };
        let of = unit_of(&entry);
        self.about = About {
            of: of.clone(),
            ..std::mem::take(&mut self.about)
        };
        let (scan, stop, tz) = (self.scan.clone(), self.stop.clone(), self.tz.clone());
        let task = cx.background_executor().spawn({
            let stop = stop.clone();
            async move {
                let unit = of.as_ref().map(|of| read_unit(&scan, of, entry.t_us, &tz, &stop));
                let session = if stop.is_set() {
                    None
                } else {
                    read_session(&scan.index(), row)
                };
                let session = session.map(|(boot, id, here)| {
                    let current = scan.index().boot_summaries().iter().any(|b| b.current && b.id == boot);
                    SessionRead {
                        told: session::session(&boot, id).ok().flatten(),
                        here,
                        open: current && session::is_open(id),
                    }
                });
                (unit, session)
            }
        });
        cx.spawn(async move |this, cx| {
            let (unit, session) = task.await;
            this.update(cx, |this, cx| {
                if !stop.is_set() {
                    this.about.unit = unit;
                    this.about.session = session;
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// Reads each failed unit's own words and its state now, once for a card.
    pub(super) fn read_failing(&mut self, cx: &mut Context<Self>) {
        let index = self.scan.index();
        let wanted: Vec<((String, u64), u32)> = self
            .view
            .cards
            .iter()
            .filter_map(|c| Some((c.failing()?, c)))
            .filter(|(key, _)| {
                self.failing
                    .get(key)
                    .is_none_or(|(scan, _)| *scan != self.view.key.scan)
            })
            .take(CARDS)
            .filter_map(|(key, c)| {
                let last = index.findings().get(c.members[0])?.entries.last()?;
                Some((key, u32::try_from(*last).ok()?))
            })
            .collect();
        drop(index);
        if wanted.is_empty() {
            return;
        }
        let generation = self.view.key.scan;
        for (key, _) in &wanted {
            self.failing.entry(key.clone()).or_default().0 = generation;
        }
        let (scan, fetcher, tz) = (self.scan.clone(), self.fetcher.clone(), self.tz.clone());
        let task = cx.background_executor().spawn(async move {
            let entries = with_fetcher(scan, &fetcher, |f| {
                let entry = |(key, row): ((String, u64), u32)| Some((key, unit_of(f.entry(row).ok()??.as_ref())?));
                wanted.into_iter().filter_map(entry).collect::<Vec<_>>()
            });
            let of = entries.unwrap_or_default();
            let ids: Vec<Id> = of.iter().map(|(_, of)| of.id.clone()).collect();
            let read = of.into_iter().zip(states(&ids)).map(|((key, of), state)| {
                let failure = of.run.as_ref().and_then(|run| log::failure(&of.id, of.uid, run).ok());
                let failure = failure.unwrap_or_default();
                let state = state.filter(|_| mine(&of));
                let failing = Failing {
                    title: failure.line.or_else(|| failure.why.as_deref().map(capitalised)),
                    now: state.map(|s| now_of(s, of.run.as_deref(), key.1, |us| moment(us, &tz))),
                    why: failure.why,
                };
                (key, (generation, failing))
            });
            read.collect::<Vec<_>>()
        });
        cx.spawn(async move |this, cx| {
            let read = task.await;
            this.update(cx, |this, cx| {
                this.failing.extend(read);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub(super) fn failing(&self, card: &Card) -> Option<&Failing> {
        self.failing.get(&card.failing()?).map(|(_, f)| f)
    }

    /// After a restart, what was read of units before it no longer holds.
    pub(super) fn read_states_again(&mut self, cx: &mut Context<Self>) {
        self.failing.values_mut().for_each(|(scan, _)| *scan = u64::MAX);
        self.read_failing(cx);
        self.read_about(cx);
    }

    /// A failed unit's own last error tells more than that it failed.
    pub(super) fn card_title(&self, card: &Card) -> String {
        let own = self.failing(card).filter(|_| card.kind == FindingKind::FailedUnit);
        let own = own.and_then(|f| f.title.clone());
        own.unwrap_or_else(|| card.title.clone())
    }

    pub(super) fn failing_evidence(&self, card: &Card) -> Option<String> {
        let Failing { title, why, .. } = self.failing(card)?;
        if card.kind == FindingKind::RestartLoop {
            return title.clone();
        }
        let unit = card.unit.as_deref().map(unescape)?;
        Some(match why {
            Some(why) if title.as_ref() == Some(&capitalised(why)) => unit,
            Some(why) => format!("{unit} · {why}"),
            None => format!("{unit} · {}", card.evidence),
        })
    }

    /// The unit's state now, which leads to it in Services. Absent where nothing can tell it.
    pub(super) fn state_now(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let t = theme(cx);
        let of = self.about.of.as_ref().filter(|of| mine(of))?;
        let name = model::short_unit(&of.id.name);
        let (tone, text) = match &self.about.unit {
            None => (Tone::Quiet, format!("Reading its state… · {name}")),
            Some(read) => {
                let now = read.now.as_ref()?;
                (now.tone, format!("{} · {name}", now.text))
            }
        };
        let icon = match tone {
            Tone::Bad => IconName::CircleX,
            Tone::Good => IconName::CircleCheck,
            Tone::Warning => IconName::RefreshCw,
            _ => IconName::Layers,
        };
        let subject = Subject::Unit {
            name: of.id.name.clone(),
            user: of.id.user,
        };
        Some(
            link_line("logs-unit-now", icon, tone.colour(t), text, cx)
                .on_click(move |_, _, cx| navigate(Tab::Services, View::Main, Link::from(subject.clone()), cx))
                .into_any_element(),
        )
    }

    fn precise(&self, us: u64) -> String {
        let pattern = if model::same_day(us, now_us(), &self.tz) {
            "%H:%M:%S%.3f"
        } else {
            "%b %-d %H:%M:%S%.3f"
        };
        model::clock(us, pattern, &self.tz)
    }

    fn short(&self, us: u64) -> String {
        let pattern = if model::same_day(us, now_us(), &self.tz) {
            "%H:%M:%S"
        } else {
            "%b %-d %H:%M:%S"
        };
        model::clock(us, pattern, &self.tz)
    }

    fn part_of(&self, row: u32, key: &'static str) -> Option<Choice> {
        self.row_choices(row).into_iter().find(|c| c.part == Part::Key(key))
    }

    /// Where the list is narrowed to one run, the filter moves along with it.
    fn go_to_run(&mut self, from: Option<&str>, to: &Ran, cx: &mut Context<Self>) {
        let narrowed = tokens(&self.text)
            .iter()
            .any(|t| !t.not && t.part == Part::Key("run") && from.is_some_and(|f| f.starts_with(&t.value)));
        if narrowed {
            let choice = Choice::new("This run", Part::Key("run"), to.run.clone());
            self.choose(Verb::Only, &choice, cx);
        }
        match to.here {
            Some(t) => {
                self.select(Some(t.row), cx);
                self.reveal(t.row);
            }
            None => self.open_at(to.start_us, cx),
        }
    }

    pub(super) fn run_section(&self, i: &Inspected, cx: &Context<Self>) -> Option<Div> {
        let of = self.about.of.as_ref().filter(|of| of.run.is_some())?;
        let head = || section(IconName::Play, "This run", cx);
        let Some(read) = &self.about.unit else {
            return Some(head().child(caption("Reading…", cx)));
        };
        let at = read.at?;
        let ran = &read.runs[at];
        let running = |r: &Ran| {
            let latest = read.runs.last().is_some_and(|last| last.run == r.run);
            let is_in = |n: &&Now| n.run.as_deref().map_or(latest, |run| run == r.run);
            let now = read.now.as_ref().filter(is_in);
            now.is_some_and(|n| matches!(n.tone, Tone::Good | Tone::Warning))
        };
        let kv = |label: &'static str, value: String| fact(label, value, FACT_LABEL, cx);
        let lasted = |r: &Ran| r.end_us.map(|end| elapsed(end.saturating_sub(r.start_us)));
        let facts = facts_card(cx).child(kv("Unit", unescape(&of.id.name)));
        let facts = match (&ran.ending, ran.end_us) {
            (None, _) => facts
                .child(kv("First entry", self.precise(ran.start_us)))
                .child(kv("Last entry", self.precise(ran.end_us.unwrap_or(ran.start_us)))),
            (Some(_), end) => facts
                .child(kv("Started", self.precise(ran.start_us)))
                .children(
                    end.zip(lasted(ran))
                        .map(|(end, l)| kv("Ended", format!("{} · after {l}", self.precise(end)))),
                )
                .child(kv("How it ended", capitalised(&ending(ran, running(ran)).1))),
        };
        let facts = facts.children(ran.here.map(|t| self.tally(&t, cx)));
        let only = self.part_of(i.row, "run").map(|c| {
            action("logs-run-only", IconName::ListFilter, "Show only this run")
                .on_click(cx.listener(move |this, _, _, cx| this.choose(Verb::Only, &c, cx)))
        });
        let step = |id, icon, label, to: Option<&Ran>| {
            to.cloned().map(|to| {
                let from = ran.run.clone();
                action(id, icon, label)
                    .on_click(cx.listener(move |this, _, _, cx| this.go_to_run(Some(&from), &to, cx)))
            })
        };
        let earlier = at.checked_sub(1).and_then(|n| read.runs.get(n));
        let buttons = actions()
            .children(only)
            .children(step("logs-run-previous", IconName::StepBack, "Previous run", earlier))
            .children(step(
                "logs-run-next",
                IconName::StepForward,
                "Next run",
                read.runs.get(at + 1),
            ));
        let untold = ran.ending.is_none().then(|| {
            caption(
                "When it started and how it ended is not in the part of the journal that may be read.",
                cx,
            )
        });
        Some(
            head()
                .child(facts)
                .child(buttons)
                .children(untold)
                .children(self.all_runs(read, at, &running, cx)),
        )
    }

    fn tally(&self, here: &Tally, cx: &Context<Self>) -> Div {
        let (n, worst) = (
            model::thousands(here.entries),
            priority_label(here.worst).to_lowercase(),
        );
        fact("Entries", format!("{n} in this range · worst: {worst}"), FACT_LABEL, cx)
    }

    fn all_runs(&self, read: &UnitRead, at: usize, running: &dyn Fn(&Ran) -> bool, cx: &Context<Self>) -> Option<Div> {
        if read.runs.len() < 2 {
            return None;
        }
        let t = theme(cx);
        let window = |n: usize| {
            let from = at.saturating_sub(n / 2).min(read.runs.len().saturating_sub(n));
            from..(from + n).min(read.runs.len())
        };
        let shown = window(RUNS);
        let now = now_us();
        let (from, last) = (read.runs[shown.start].start_us, shown.end == read.runs.len());
        let to = if last {
            now
        } else {
            read.runs[shown.end - 1]
                .end_us
                .unwrap_or(read.runs[shown.end - 1].start_us)
        };
        let length = to.saturating_sub(from).max(1) as f64;
        let place = |us: u64| (us.saturating_sub(from) as f64 / length).clamp(0., 1.) as f32;
        let told = |r: &Ran| {
            let (tone, how) = ending(r, running(r));
            let lasted = r
                .end_us
                .map(|end| format!("{}, ", elapsed(end.saturating_sub(r.start_us))));
            (tone, format!("{}{how}", lasted.unwrap_or_default()))
        };
        let bars = read.runs[shown.clone()].iter().map(|r| {
            let (tone, how) = told(r);
            let end = r.end_us.unwrap_or(if running(r) { now } else { r.start_us });
            Span {
                from: place(r.start_us),
                to: place(end),
                colour: match tone {
                    Tone::Quiet => t.text_secondary,
                    tone => tone.colour(t),
                },
                tip: format!("{} · {how}", self.short(r.start_us)).into(),
            }
        });
        let end = if last { "now".into() } else { self.short(to) };
        let rows = window(RUN_LINES).map(|n| {
            let r = &read.runs[n];
            let (tone, how) = told(r);
            let line = span_line(("logs-run", n), tone, self.short(r.start_us), how, n == at, cx);
            let (from, to) = (read.runs[at].run.clone(), r.clone());
            line.on_click(cx.listener(move |this, _, _, cx| this.go_to_run(Some(&from), &to, cx)))
        });
        let count = match shown.len() == read.runs.len() {
            true => format!("{} runs", read.runs.len()),
            false => format!("{} of {} runs", shown.len(), read.runs.len()),
        };
        Some(
            div()
                .flex()
                .flex_col()
                .gap(rem_px(3.))
                .child(caption(count, cx))
                .child(spans("logs-runs", bars, cx))
                .child(ends(self.short(from), end, cx))
                .children(rows),
        )
    }

    pub(super) fn session_section(&self, i: &Inspected, cx: &Context<Self>) -> Option<Div> {
        let s = self.about.session.as_ref()?;
        let kv = |label: &'static str, value: String| fact(label, value, FACT_LABEL, cx);
        let by = {
            let index = self.scan.index();
            index.row(i.row).and_then(|r| {
                let o = index.origin(r);
                o.login_uid().or(o.uid())
            })
        };
        let user = s.told.as_ref().and_then(|s| s.user.clone());
        let user = user.or_else(|| by.map(|uid| self.person(uid)));
        let facts = facts_card(cx).children(user.map(|u| kv("User", u)));
        let facts = match (&s.told, &s.here) {
            (Some(told), _) => {
                let end = match told.end_us {
                    Some(end) => format!(
                        "{} · after {}",
                        self.precise(end),
                        elapsed(end.saturating_sub(told.start_us))
                    ),
                    None if s.open => "Still open".into(),
                    None => "No end was recorded".into(),
                };
                facts
                    .children(told.from.clone().map(|f| kv("From", capitalised(&f))))
                    .child(kv("Started", self.precise(told.start_us)))
                    .child(kv("Ended", end))
            }
            (None, Some(here)) => facts
                .child(kv("First entry", self.precise(here.first_us)))
                .child(kv("Last entry", self.precise(here.last_us))),
            (None, None) => return None,
        };
        let facts = facts.children(s.here.map(|t| self.tally(&t, cx)));
        let mut choices: Vec<Choice> = self.part_of(i.row, "session").into_iter().collect();
        // session numbers start again with each boot
        if !matches!(self.span, model::Span::ThisBoot | model::Span::Boot(_))
            && let Some(boot) = i.entry.as_deref().and_then(|e| e.get("_BOOT_ID"))
        {
            choices.push(self.field_choice(i.row, "_BOOT_ID", boot));
        }
        let only = action("logs-session-only", IconName::ListFilter, "Show only this session")
            .on_click(cx.listener(move |this, _, _, cx| this.only_these(&choices, cx)));
        let title = section(IconName::User, "This session", cx);
        Some(title.child(facts).child(actions().child(only)))
    }
}

fn ending(r: &Ran, running: bool) -> (Tone, String) {
    match &r.ending {
        Some(Ending::Failed(why)) => (Tone::Bad, format!("failed: {why}")),
        Some(Ending::Clean) => (Tone::Quiet, "ended normally".into()),
        Some(Ending::Open) if running => (Tone::Good, "still running".into()),
        Some(Ending::Open) => (Tone::Quiet, "no end was recorded".into()),
        None => {
            let worst = r.here.map_or(6, |t| t.worst);
            (priority_tone(worst), "how it ended is not known".into())
        }
    }
}

/// Whether a card is about a unit that failed, which has a state now.
pub(super) fn is_failure(kind: FindingKind) -> bool {
    matches!(kind, FindingKind::FailedUnit | FindingKind::RestartLoop)
}

#[cfg(test)]
mod tests {
    use super::*;

    const FAILED_US: u64 = 10_000 * SETTLE_US;

    fn unit(active: &str, sub: &str, since_us: u64, run: &str) -> Unit {
        Unit {
            active: active.into(),
            sub: sub.into(),
            load: "loaded".into(),
            since: Some(since_us),
            invocation: Some(run.into()),
            ..Unit::default()
        }
    }

    fn told(read: Result<Unit, ReadError>) -> (Tone, String) {
        let now = now_of(read, Some("a"), FAILED_US, |us| format!("{}", us / SETTLE_US));
        (now.tone, now.text)
    }

    #[test]
    fn a_unit_restarted_after_its_failure_reads_as_running_and_one_left_alone_as_still_failed() {
        let later = FAILED_US + 5 * SETTLE_US;
        let running = told(Ok(unit("active", "running", later, "b")));
        assert_eq!(running, (Tone::Good, "Running since 10005".into()));
        let failed = told(Ok(unit("failed", "failed", FAILED_US + 1000, "a")));
        assert_eq!(failed, (Tone::Bad, "Still failed".into()));
        let again = told(Ok(unit("failed", "failed", later, "b")));
        assert_eq!(
            again.1, "Failed at 10005",
            "it ran in between, so this is another failure"
        );
        let waiting = told(Ok(unit("activating", "auto-restart", later, "a")));
        assert_eq!(waiting, (Tone::Warning, "Restarting".into()));
    }

    #[test]
    fn a_removed_unit_is_gone_and_one_that_could_not_be_asked_about_is_not() {
        assert_eq!(told(Err(ReadError::Gone)).1, "Gone");
        let unread = told(Err(ReadError::Failed("timed out".into())));
        assert!(unread.1.contains("could not be read"));
        let mut leftover = unit("inactive", "dead", FAILED_US, "a");
        leftover.load = "not-found".into();
        assert_eq!(told(Ok(leftover)).1, "Gone");
    }

    #[test]
    fn a_run_whose_start_was_not_kept_is_still_listed_with_what_is_known() {
        let run = |n: u128| format!("{n:032x}");
        let tally = |n: u128, first_us| Tally {
            run: n,
            row: n as u32,
            first_us,
            last_us: first_us + 5,
            entries: 2,
            worst: 3,
        };
        let life = Run {
            invocation: run(2),
            start_us: 100,
            end_us: Some(200),
            ending: Ending::Clean,
        };
        let runs = merged(vec![life], vec![tally(1, 50), tally(2, 110)]);
        let told: Vec<_> = runs
            .iter()
            .map(|r| (r.run.clone(), r.start_us, r.ending.is_some(), r.here.is_some()))
            .collect();
        assert_eq!(told, [(run(1), 50, false, true), (run(2), 100, true, true)]);
    }

    #[test]
    fn a_sign_in_session_is_not_taken_for_a_program_that_ran() {
        assert!(!unit_shown("session-2.scope") && !unit_shown("init.scope"));
        assert!(unit_shown("app-gnome-firefox-4127.scope"));
    }
}
