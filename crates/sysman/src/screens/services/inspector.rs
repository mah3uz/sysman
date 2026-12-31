use crate::ui::widgets::mark::ToneColour as _;
use crate::ui::widgets::ring;
use gpui::{
    AnyElement, App, Context, Div, InteractiveElement, IntoElement, ParentElement, StatefulInteractiveElement, Styled,
    Window, div, prelude::FluentBuilder, px,
};
use gpui_component::{Disableable, Icon, Sizable};
use gpui_kit_assets::IconName;

use super::frame::Framed;
use super::list::{self, Kind, display_name, noun, word};
use super::{Id, Inspected, Services};
use crate::charts::format::{Unit as Figure, bytes, duration};
use crate::charts::trend::{TrendChart, YScale, clock};
use crate::data::about::units_line;
use crate::data::activity::Subject as Whose;
use crate::data::units::about::{self, About};
use crate::data::units::log::{Ending, Line, LogError, Run};
use crate::data::units::{self, ActError, Details, Exit, Unit, Verb, offered};
use crate::data::why::unescape;
use crate::screens::processes::{Icons, cpu_time, unit_logs_query, wall_clock};
use crate::ui::ask;
use crate::ui::context::{Link, Subject};
use crate::ui::did;
use crate::ui::shell::{Tab, navigate};
use crate::ui::theme::{rem_px, theme};
use crate::ui::views::View;
use crate::ui::widgets::about::what_is_it;
use crate::ui::widgets::app_icon::{self, service_icon};
use crate::ui::widgets::confirm::Confirm;
use crate::ui::widgets::hint::helper_hint;
use crate::ui::widgets::inspector::{
    Outcome, action, actions, chart_section, fact, facts_card, outcome, section, sections, state_line, title,
};
use crate::ui::widgets::listening::{in_order, socket, sockets};
use crate::ui::widgets::mark::{Tone, row_mark};
use crate::ui::widgets::range::{Scope, not_kept, range_picker};
use crate::ui::widgets::text::{caption, caption_said, footnote, mono};
use crate::ui::widgets::text_sheet::{self, Head};
use crate::ui::widgets::timeline::{Span, ends, span_line, spans};

pub(super) const FACT_LABEL: f32 = 84.;
pub(super) const RUNS: usize = 12;
const RUN_LINES: usize = 4;
const NAMES: usize = 6;
const ERRORS: usize = 3;
const LINE_ROWS: usize = 3;
const CHART_HEIGHT: f32 = 96.;
/// Processes are recorded every ten seconds; a longer hole is one in which nothing ran.
const GAP_S: f64 = 25.;

pub(crate) fn label(verb: Verb) -> &'static str {
    match verb {
        Verb::Start => "Start",
        Verb::Stop => "Stop",
        Verb::Restart => "Restart",
        Verb::Reload => "Reload",
        Verb::Enable => "Enable",
        Verb::Disable => "Disable",
        Verb::ResetFailed => "Clear failure",
    }
}

fn icon(verb: Verb) -> IconName {
    match verb {
        Verb::Start => IconName::Play,
        Verb::Stop => IconName::CircleStop,
        Verb::Restart => IconName::RotateCw,
        Verb::Reload => IconName::RefreshCw,
        Verb::Enable => IconName::CircleCheck,
        Verb::Disable => IconName::CircleSlash,
        Verb::ResetFailed => IconName::X,
    }
}

fn doing(verb: Verb) -> &'static str {
    match verb {
        Verb::Start => "Starting",
        Verb::Stop => "Stopping",
        Verb::Restart => "Restarting",
        Verb::Reload => "Reloading",
        Verb::Enable => "Enabling",
        Verb::Disable => "Disabling",
        Verb::ResetFailed => "Clearing the failure of",
    }
}

fn done(verb: Verb) -> &'static str {
    match verb {
        Verb::Start => "Started",
        Verb::Stop => "Stopped",
        Verb::Restart => "Restarted",
        Verb::Reload => "Reloaded",
        Verb::Enable => "Enabled",
        Verb::Disable => "Disabled",
        Verb::ResetFailed => "Cleared the failure of",
    }
}

/// What makes sense in the unit's state. A verb systemd would refuse is left out once that is known.
pub(super) fn sensible(u: &Unit, about: Option<&About>) -> Vec<Verb> {
    let mut verbs = match u.active.as_str() {
        _ if u.load == "masked" => vec![],
        "failed" => vec![Verb::Start, Verb::ResetFailed],
        "active" | "reloading" => vec![Verb::Restart, Verb::Stop, Verb::Reload],
        "activating" | "deactivating" => vec![Verb::Stop],
        _ if u.load == "not-found" => vec![],
        _ => vec![Verb::Start],
    };
    match u.file_state.as_deref() {
        Some("enabled" | "enabled-runtime") => verbs.push(Verb::Disable),
        Some("disabled") => verbs.push(Verb::Enable),
        _ => {}
    }
    verbs.retain(|v| match v {
        Verb::Reload => about.is_some_and(|a| a.can_reload),
        Verb::Start => about.is_none_or(|a| a.can_start),
        Verb::Restart => about.is_none_or(|a| a.can_start && a.can_stop),
        Verb::Stop => about.is_none_or(|a| a.can_stop),
        _ => true,
    });
    verbs
}

/// What the confirmation says, and whether it is a warning.
pub(super) fn explain(verb: Verb, u: &Unit, about: Option<&About>, active: impl Fn(&str) -> bool) -> (String, bool) {
    let mut out = vec![
        match verb {
            Verb::Start => "systemd starts it now.",
            Verb::Stop => "systemd stops it and every process in it.",
            Verb::Restart => "systemd stops it and starts it again.",
            Verb::Reload => "It reads its settings again without stopping.",
            Verb::Enable if u.user => "It will start by itself when you sign in. It is not started now.",
            Verb::Enable => "It will start by itself with the machine. It is not started now.",
            Verb::Disable if u.user => "It keeps running for now but no longer starts when you sign in.",
            Verb::Disable => "It keeps running for now but no longer starts with the machine.",
            Verb::ResetFailed => "systemd forgets the failure. Nothing is started, and the log stays.",
        }
        .to_owned(),
    ];
    let ends = matches!(verb, Verb::Stop | Verb::Restart);
    let cuts_off = about.and_then(|a| a.cuts_off).filter(|_| ends || verb == Verb::Disable);
    out.extend(cuts_off.map(|c| c.warning().to_owned()));
    if let Some(about) = about.filter(|_| ends) {
        let with: Vec<&String> = about.needed_by.iter().filter(|n| active(n)).collect();
        if !with.is_empty() {
            let names: Vec<String> = with.iter().take(NAMES).map(|n| unescape(n)).collect();
            let more = with.len() - names.len();
            let more = if more > 0 {
                format!(" and {more} more")
            } else {
                String::new()
            };
            out.push(format!("These stop with it: {}{more}.", names.join(", ")));
        }
        if verb == Verb::Stop && !about.triggered_by.is_empty() {
            out.push(format!("{} can start it again.", about.triggered_by.join(", ")));
        }
    }
    if about.is_none() && ends {
        out.push("sysman could not check what depends on it.".into());
    }
    if !u.user {
        out.push("The system asks for your password first.".into());
    }
    (out.join(" "), cuts_off.is_some() || verb == Verb::Stop)
}

pub(super) fn when(us: u64) -> String {
    let (at, now) = ((us / 1_000_000) as f64, wall_clock());
    if clock(at, "%F") == clock(now, "%F") {
        clock(at, "%H:%M:%S")
    } else {
        clock(at, "%b %-d %H:%M:%S")
    }
}

pub(super) fn length(us: u64) -> String {
    match us {
        0..1_000_000 => format!("{} ms", us / 1000),
        1_000_000..120_000_000 => format!("{} s", us / 1_000_000),
        _ => duration(us / 1_000_000),
    }
}

fn how(e: Exit) -> String {
    match e.code {
        1 => units::log::exit_status(e.status),
        3 => format!("the program crashed ({})", units::log::signal(e.status)),
        _ => format!("the program was ended by {}", units::log::signal(e.status)),
    }
}

/// The state in one sentence, for someone who has never heard of the unit.
pub(super) fn sentence(u: &Unit) -> String {
    match &u.details {
        Details::Unread if u.active != "inactive" => return "Reading…".into(),
        Details::Unreadable(reason) => return format!("Its details could not be read: {reason}"),
        _ => {}
    }
    let at = |word: &str| u.since.map(|us| format!("{word} {}", when(us)));
    match (u.active.as_str(), u.sub.as_str(), u.load.as_str()) {
        ("failed", ..) => {
            let why = units::log::why(u.result.as_deref().unwrap_or_default(), u.exit.map(how).as_deref());
            format!("{}: {why}.", at("Failed").unwrap_or_else(|| "Failed".into()))
        }
        ("activating", "auto-restart", _) => {
            let times = u
                .restarts
                .filter(|n| *n > 0)
                .map(|n| format!(" It was restarted {n} times so far."));
            format!("It ended and systemd will start it again.{}", times.unwrap_or_default())
        }
        ("activating", ..) => at("Starting since").map_or("Starting.".into(), |s| format!("{s}.")),
        ("deactivating", ..) => "Stopping.".into(),
        ("reloading", ..) => "Reading its settings again.".into(),
        ("active", "exited", _) => format!(
            "It did its work and ended{}; systemd keeps it marked as active.",
            at("").map(|s| format!(" at{s}")).unwrap_or_default()
        ),
        ("active", sub, _) => {
            let word = match sub {
                "listening" => "Waiting for a connection since",
                "waiting" => "Waiting for its time or event since",
                "mounted" => "Mounted since",
                "running" => "Running since",
                _ => "Active since",
            };
            at(word).map_or("Active.".into(), |s| format!("{s}."))
        }
        (_, _, "masked") => "Masked: it is blocked from starting until it is unmasked.".into(),
        (_, _, "not-found") => "Not installed. Another unit names it, but it has no unit file.".into(),
        (_, _, "bad-setting" | "error") => "systemd ignores it because its unit file has an error.".into(),
        _ => at("Not running. It stopped").map_or("Not running.".into(), |s| format!("{s}.")),
    }
}

fn ending(run: &Run, now_open: bool) -> (Tone, String) {
    match &run.ending {
        Ending::Failed(why) => (Tone::Bad, format!("failed: {why}")),
        Ending::Clean => (Tone::Quiet, "ended normally".into()),
        Ending::Open if now_open => (Tone::Good, "still active".into()),
        Ending::Open => (Tone::Quiet, "no end was recorded".into()),
    }
}

/// The latest runs as shares of the time from the first of them until now.
fn track(runs: &[Run], open: &dyn Fn(&Run) -> bool, now_us: u64) -> Vec<(f32, f32)> {
    let from = runs.first().map_or(now_us, |r| r.start_us);
    let length = now_us.saturating_sub(from).max(1) as f64;
    let at = |us: u64| (us.saturating_sub(from) as f64 / length).clamp(0., 1.) as f32;
    runs.iter()
        .enumerate()
        .map(|(i, r)| {
            let next = runs.get(i + 1).map(|n| n.start_us);
            let end = match r.end_us {
                Some(end) => end,
                None if open(r) => now_us,
                // how long it lasted is not known
                None => r.start_us,
            };
            (at(r.start_us), at(end.min(next.unwrap_or(end))))
        })
        .collect()
}

pub(super) fn lines(heading: &'static str, lines: &[Line], cx: &App) -> Div {
    let t = theme(cx);
    let rows = lines.iter().map(|l| {
        let tone = match l.priority {
            0..=3 => Tone::Bad,
            4 => Tone::Warning,
            _ => Tone::Quiet,
        };
        let text = mono(l.message.clone(), cx).text_size(t.small_caption);
        div()
            .flex()
            .flex_row()
            .gap(rem_px(7.))
            .child(row_mark(tone, t).mt(rem_px(2.)))
            .child(text.flex_1().min_w_0().line_clamp(LINE_ROWS))
            .child(
                caption(when(l.t_us), cx)
                    .font_features(t.numbers.clone())
                    .flex_shrink_0(),
            )
    });
    facts_card(cx).child(caption_said(heading, cx)).children(rows)
}

pub(crate) fn came_of(id: &Id, verb: Verb, result: Option<&Result<(), ActError>>) -> Outcome {
    let name = unescape(id.name.strip_suffix(".service").unwrap_or(&id.name));
    let not = format!("{name} was not {}", done(verb).to_lowercase());
    let not = if verb == Verb::ResetFailed {
        format!("The failure of {name} was not cleared")
    } else {
        not
    };
    match result {
        None => Outcome::Running(format!("{} {name}…", doing(verb))),
        Some(Ok(())) => Outcome::Done(format!("{} {name}", done(verb))),
        Some(Err(ActError::NoAgent { command })) => Outcome::NoAgent {
            title: not,
            command: command.clone(),
        },
        Some(Err(ActError::Protected)) => Outcome::Failed {
            title: not,
            error: "Your session or the whole system rests on it.".into(),
        },
        Some(Err(ActError::Failed(error))) => Outcome::Failed {
            title: not,
            error: error.clone(),
        },
    }
}

pub(super) struct Past {
    pub start_us: u64,
    /// When it began and ended, as shares of the time from the first of them until now.
    pub share: (f32, f32),
    pub tone: Tone,
    pub said: String,
    pub log: Link,
}

/// The latest runs on a track from the first of them until now, the last few as lines that open the log.
pub(super) fn history(title: &'static str, past: &[Past], cx: &App) -> Option<Div> {
    let t = theme(cx);
    let first = past.first()?;
    let bars = past.iter().map(|p| Span {
        from: p.share.0,
        to: p.share.1,
        colour: match p.tone {
            Tone::Quiet => t.text_secondary,
            tone => tone.colour(t),
        },
        tip: format!("{} · {}", when(p.start_us), p.said).into(),
    });
    let rows = past.iter().rev().take(RUN_LINES).enumerate().map(|(n, p)| {
        let log = p.log.clone();
        span_line(("services-run", n), p.tone, when(p.start_us), p.said.clone(), false, cx)
            .child(
                Icon::new(IconName::ChevronRight)
                    .xsmall()
                    .text_color(t.text_tertiary)
                    .flex_shrink_0(),
            )
            .on_click(move |_, _, cx| navigate(Tab::Logs, View::Main, log.clone(), cx))
    });
    let ends = ends(when(first.start_us), "now", cx);
    Some(
        section(IconName::Clock, title, cx)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(rem_px(3.))
                    .child(spans("services-runs", bars, cx))
                    .child(ends),
            )
            .child(div().flex().flex_col().children(rows)),
    )
}

pub(super) fn runs(all: &[Run], open: &dyn Fn(&Run) -> bool, cx: &App) -> Option<Div> {
    let runs = &all[all.len().saturating_sub(RUNS)..];
    let now_us = (wall_clock() * 1e6) as u64;
    let past = runs.iter().zip(track(runs, open, now_us)).map(|(r, share)| {
        let (tone, how) = ending(r, open(r));
        let end = r.end_us.or_else(|| open(r).then_some(now_us));
        Past {
            start_us: r.start_us,
            share,
            tone,
            said: match end {
                Some(end) => format!("{}, {how}", length(end.saturating_sub(r.start_us))),
                None => how,
            },
            log: Subject::LogQuery(format!("run:{}", r.invocation)).into(),
        }
    });
    history("Runs", &past.collect::<Vec<_>>(), cx)
}

/// Those with a button, and those this unit must not be given.
fn verbs(i: &Inspected, u: &Unit) -> (Vec<Verb>, Vec<Verb>) {
    let about = i.about.as_ref().and_then(|a| a.as_ref().ok());
    sensible(u, about).into_iter().partition(|v| offered(*v, &u.name))
}

impl Services {
    fn busy(&self, id: &Id) -> bool {
        self.action.as_ref().is_some_and(|a| a.id == *id && a.result.is_none())
    }

    /// What the buttons of the selected unit would do now.
    pub(super) fn open_verbs(&self, cx: &App) -> Vec<(Id, Verb)> {
        let Some(i) = self.inspected.as_ref().filter(|_| self.inspecting(cx)) else {
            return Vec::new();
        };
        let unit = self.rows(cx).units.get(&i.id).filter(|_| !self.busy(&i.id));
        let verbs = unit.map(|u| verbs(i, u).0).unwrap_or_default();
        verbs.into_iter().map(|verb| (i.id.clone(), verb)).collect()
    }

    pub(super) fn ask_to(&self, id: &Id, verb: Verb, window: &mut Window, cx: &mut Context<Self>) {
        let Some(u) = self.rows(cx).units.get(id).cloned() else {
            return;
        };
        let about = self.inspected.as_ref().filter(|i| i.id == *id);
        let about = about.and_then(|i| i.about.as_ref()).and_then(|a| a.as_ref().ok());
        let units = &self.rows(cx).units;
        let active = |name: &str| {
            let of = Id {
                name: name.to_owned(),
                user: id.user,
            };
            units.get(&of).is_some_and(|u| u.active == "active")
        };
        let (explain, danger) = explain(verb, &u, about, active);
        let (this, id) = (cx.entity().downgrade(), id.clone());
        Confirm {
            title: format!("{} {}?", label(verb), display_name(&u)).into(),
            explain: explain.into(),
            action: label(verb),
            danger,
        }
        .ask(
            move |_, cx| {
                this.update(cx, |this, cx| this.act(id.clone(), verb, cx)).ok();
            },
            window,
            cx,
        );
    }

    pub(super) fn inspector(&self, cx: &mut Context<Self>) -> AnyElement {
        let this = cx.entity().downgrade();
        let body = sections();
        // only while sliding out after a deselect
        let Some(i) = &self.inspected else {
            return body.into_any_element();
        };
        let t = theme(cx);
        let unit = self.rows(cx).units.get(&i.id).cloned();
        let name = unit.as_ref().map_or_else(|| unescape(&i.id.name), display_name);
        let kind = Kind::of(i.id.name.rsplit_once('.').map_or("", |(_, k)| k));
        let head = title(
            service_icon(&i.id.name, kind.icon(), &Icons::index(cx), app_icon::TITLE),
            name,
            unit.as_ref().map_or_else(String::new, |u| u.description.clone()),
            move |_, cx| {
                this.update(cx, |this, cx| this.select(None, cx)).ok();
            },
            cx,
        );
        let Some(u) = unit else {
            let text = if self.rows(cx).reading() {
                "Reading…"
            } else {
                "systemd no longer knows this unit."
            };
            return body.child(head).child(footnote(text, cx)).into_any_element();
        };
        let u = &u;
        let (tone, word) = word(u);
        let needed = i.about.as_ref().and_then(|a| a.as_ref().ok());
        let needed = needed.and_then(|a| units_line(&a.wanted_by));
        body.child(head)
            .child(what_is_it(i.what.as_deref(), needed, cx))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(rem_px(8.))
                    .child(state_line(tone.colour(t), word, noun(u), String::new(), cx))
                    .child(div().text_size(t.caption).child(sentence(u)))
                    .children(self.failed_lines(i, u, cx))
                    .child(self.buttons(i, u, cx))
                    .children(self.outcome(&i.id, cx)),
            )
            .child(self.facts(u, cx))
            .children(self.runs(i, u, cx))
            .children(self.errors(i, u, cx))
            .children(self.usage(i, u, cx))
            .children(self.listening(i, cx))
            .children(self.relations(i, cx))
            .children(self.files(u, cx))
            .into_any_element()
    }

    /// The last lines of the run that failed. Also why there is no log to show, for every unit.
    fn failed_lines(&self, i: &Inspected, u: &Unit, cx: &App) -> Option<Div> {
        let failed = units::rank(u) == 0;
        match &i.log {
            Some(Ok(log)) if failed && log.lines.is_empty() => Some(caption(
                "It logged nothing in this run, or the log is no longer kept.",
                cx,
            )),
            Some(Ok(log)) if failed => Some(lines("Last lines of this run", &log.lines, cx)),
            Some(Err(LogError::NotPermitted)) => Some(caption(
                "Its log is not permitted: join the systemd-journal group and sign in again to read it.",
                cx,
            )),
            Some(Err(LogError::Failed(e))) => Some(caption(format!("Its log could not be read: {e}"), cx)),
            None if failed => Some(caption("Reading its log…", cx)),
            _ => None,
        }
    }

    fn errors(&self, i: &Inspected, u: &Unit, cx: &App) -> Option<Div> {
        let log = i.log.as_ref()?.as_ref().ok()?;
        let latest = &log.lines[log.lines.len().saturating_sub(ERRORS)..];
        (units::rank(u) != 0 && !latest.is_empty()).then(|| {
            section(IconName::TriangleAlert, "Errors in its log", cx).child(lines("The latest it wrote", latest, cx))
        })
    }

    fn buttons(&self, i: &Inspected, u: &Unit, cx: &mut Context<Self>) -> Div {
        let about = i.about.as_ref().and_then(|a| a.as_ref().ok());
        let busy = self.busy(&i.id);
        let (shown, withheld) = verbs(i, u);
        let verbs = shown.into_iter().map(|verb| {
            let id = i.id.clone();
            action(label(verb), icon(verb), label(verb))
                .disabled(busy)
                .on_click(cx.listener(move |this, _, window, cx| this.ask_to(&id, verb, window, cx)))
        });
        let verbs = actions().children(verbs);
        let logs = |id: &'static str, label: &'static str, query: String| {
            action(id, IconName::FileText, label).on_click(move |_, _, cx| {
                navigate(Tab::Logs, View::Main, Link::from(Subject::LogQuery(query.clone())), cx)
            })
        };
        let process = about.and_then(|a| a.main.clone()).map(|main| {
            action("services-process", IconName::List, "Its process").on_click(move |_, _, cx| {
                let subject = Subject::Process {
                    comm: main.comm.clone(),
                    instance: Some((main.pid, main.start_time)),
                };
                navigate(Tab::Processes, View::Main, subject.into(), cx)
            })
        });
        let (subject, at_us) = list::asked_of(u);
        let failed = matches!(subject, Subject::Failed { .. });
        let (asked, link) = match failed {
            true => (Some(ask::button("services-ask", subject, at_us, cx)), None),
            false => (None, Some(ask::action("services-ask", subject, at_us))),
        };
        let links = actions()
            .children(link)
            .child(did::action("services-did", Whose::Unit(u.name.clone())))
            .child(logs("services-logs", "Logs", unit_logs_query(&u.name)))
            .children(
                u.invocation
                    .as_ref()
                    .map(|run| logs("services-run-logs", "Logs of this run", format!("run:{run}"))),
            )
            .children(process);
        let withheld = withheld
            .iter()
            .any(|v| matches!(v, Verb::Stop | Verb::Restart | Verb::Disable))
            .then(|| {
                caption(
                    "sysman does not offer to stop it, because your session or the whole system rests on it.",
                    cx,
                )
            });
        div()
            .flex()
            .flex_col()
            .gap(rem_px(4.))
            .children(asked.map(|b| div().flex().child(b)))
            .child(verbs)
            .child(links)
            .children(withheld)
    }

    fn outcome(&self, id: &Id, cx: &App) -> Option<Div> {
        let action = self.action.as_ref().filter(|a| a.id == *id)?;
        Some(outcome(came_of(&action.id, action.verb, action.result.as_ref()), cx))
    }

    fn facts(&self, u: &Unit, cx: &App) -> Div {
        let missing = match &u.details {
            Details::Unread if !u.load.is_empty() => "Reading…",
            Details::Unreadable(_) => "could not be read",
            _ => "–",
        };
        let kv = |label: &'static str, value: Option<String>| {
            fact(label, value.unwrap_or_else(|| missing.to_owned()), FACT_LABEL, cx)
        };
        let starts = u.file_state.as_deref().map(|state| {
            match state {
                "enabled" | "enabled-runtime" if u.user => "Yes, when you sign in",
                "enabled" | "enabled-runtime" => "Yes, with the machine",
                "disabled" => "No, only when something asks for it",
                "static" => "Only when something asks for it",
                "indirect" => "Through another unit that is enabled with it",
                "generated" => "Set by another file, such as fstab or autostart",
                "transient" => "No, a program made it for this run only",
                other => list::enabled(other),
            }
            .to_owned()
        });
        let lives = u.active != "inactive" && u.active != "failed";
        let live = |label: &'static str, value: Option<String>| {
            (lives && (u.kind == "service" || value.is_some())).then(|| kv(label, value))
        };
        facts_card(cx)
            .child(kv("Starts itself", starts))
            .children(live("Main PID", u.main_pid.map(|p| p.to_string())))
            .children(live("Memory", u.memory.map(|b| bytes(b as f64))))
            .children(live("CPU time", u.cpu_ns.map(|ns| cpu_time(ns as f64 / 1e9))))
            .children(live("Tasks", u.tasks.map(|n| n.to_string())))
            .when(u.kind == "service", |d| {
                d.child(kv("Restarts", u.restarts.map(|n| n.to_string())))
            })
    }

    fn runs(&self, i: &Inspected, u: &Unit, cx: &App) -> Option<Div> {
        let Some(Ok(log)) = &i.log else { return None };
        let open =
            |r: &Run| u.active != "inactive" && u.active != "failed" && u.invocation.as_deref() == Some(&r.invocation);
        runs(&log.runs, &open, cx)
    }

    fn usage(&self, i: &Inspected, u: &Unit, cx: &mut Context<Self>) -> Option<Div> {
        if !matches!(u.kind.as_str(), "service" | "scope" | "slice" | "socket" | "mount") {
            return None;
        }
        let named = || section(IconName::ChartLine, "CPU and memory", cx);
        let usage = match i.usage.as_ref() {
            None => return Some(named().child(caption("Reading its history…", cx))),
            Some(Err(e)) => return Some(named().child(caption(format!("History unavailable: {e}"), cx))),
            Some(Ok(usage)) => usage,
        };
        let picker = div()
            .flex()
            .flex_col()
            .items_start()
            .gap(rem_px(6.))
            .child(range_picker(Scope::Unit))
            .children(not_kept(Scope::Unit, cx));
        if usage.processes == 0 {
            return Some(named().child(picker).child(caption(
                format!("None of its processes was recorded {}.", self.usage_period.within()),
                cx,
            )));
        }
        let t = theme(cx);
        let span = (usage.from as f64, usage.to as f64);
        let trend = |n: usize| {
            let width = usage.width_s as f64;
            TrendChart::new(
                self.charts[n].clone(),
                self.version,
                span,
                width,
                (width * 1.5).max(GAP_S),
            )
            .picks(Scope::Unit)
            .when(self.usage_period.live(), TrendChart::relative_axis)
            .y(YScale::Zero)
            .height(px(CHART_HEIGHT))
        };
        Some(
            div()
                .flex()
                .flex_col()
                .gap(rem_px(16.))
                .child(picker)
                .child(chart_section(
                    IconName::Cpu,
                    "CPU",
                    trend(0)
                        .line(usage.cpu.as_slice().into(), t.green, "CPU")
                        .unit(Figure::Percent),
                    None,
                    "Percent of one core, all its processes together.",
                    cx,
                ))
                .child(chart_section(
                    IconName::MemoryStick,
                    "Memory",
                    trend(1)
                        .line(usage.memory.as_slice().into(), t.blue, "Memory")
                        .unit(Figure::Bytes),
                    None,
                    "Its processes added up, so memory they share counts more than once.",
                    cx,
                )),
        )
    }

    fn listening(&self, i: &Inspected, cx: &App) -> Option<Div> {
        let head = || section(IconName::Radio, "Listening on", cx);
        if let Some(Ok(about)) = &i.about
            && !about.listen.is_empty()
        {
            let rows = about.listen.iter().map(|(kind, address)| {
                let kind = match kind.as_str() {
                    "Stream" => "Stream",
                    "Datagram" => "Datagram",
                    "SequentialPacket" => "Packet",
                    other => other,
                };
                socket(kind.to_owned(), address.clone(), "", cx)
            });
            return Some(head().child(facts_card(cx).children(rows)));
        }
        match i.ports.as_ref()? {
            Ok(held) if held.is_empty() => None,
            Ok(held) => {
                let mut held: Vec<_> = held.iter().collect();
                in_order(&mut held);
                Some(head().child(sockets(held, cx)))
            }
            Err(reason) => Some(head().child(helper_hint(
                "services-ports-enable",
                format!("Its ports can't be seen: {reason}."),
                cx,
            ))),
        }
    }

    fn relations(&self, i: &Inspected, cx: &mut Context<Self>) -> Option<Div> {
        let about = match i.about.as_ref()? {
            Ok(about) => about,
            Err(e) => {
                return Some(
                    section(IconName::Waypoints, "Relations", cx)
                        .child(caption(format!("What starts it could not be read: {e}"), cx)),
                );
            }
        };
        let user = i.id.user;
        let mut n = 0_usize;
        let mut names = |label: &'static str, names: &[String], cx: &mut Context<Self>| {
            let t = theme(cx);
            let more = names.len().saturating_sub(NAMES);
            let links = names.iter().take(NAMES).map(|name| {
                n += 1;
                let id = Id {
                    name: name.clone(),
                    user,
                };
                ring::press(div().id(("services-relation", n)), unescape(name), t.blue)
                    .max_w_full()
                    .truncate()
                    .text_color(t.ink(t.blue))
                    .cursor_pointer()
                    .hover(|d| d.underline())
                    .child(unescape(name))
                    .on_click(cx.listener(move |this, _, window, cx| this.go_to(id.clone(), window, cx)))
            });
            let links = div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w_0()
                .children(links)
                .children((more > 0).then(|| caption_said(format!("and {more} more"), cx)));
            (!names.is_empty()).then(|| {
                div()
                    .flex()
                    .flex_row()
                    .gap(rem_px(8.))
                    .text_size(t.caption)
                    .child(
                        div()
                            .w(rem_px(FACT_LABEL))
                            .flex_shrink_0()
                            .text_color(t.text_secondary)
                            .child(label),
                    )
                    .child(links)
            })
        };
        let rows: Vec<Div> = [
            names("Triggered by", &about.triggered_by, cx),
            names("Started by", &about.wanted_by, cx),
            names("Needs", &about.needs, cx),
            names("Also starts", &about.wants, cx),
        ]
        .into_iter()
        .flatten()
        .collect();
        let alone = about.triggered_by.is_empty() && about.wanted_by.is_empty();
        Some(
            section(IconName::Waypoints, "What starts it and what it needs", cx)
                .children(alone.then(|| {
                    caption(
                        "No other unit starts it. A program or a person does, for example over D-Bus.",
                        cx,
                    )
                }))
                .when(!rows.is_empty(), |d| d.child(facts_card(cx).children(rows))),
        )
    }

    fn files(&self, u: &Unit, cx: &App) -> Option<Div> {
        let paths: Vec<String> = u.fragment.iter().chain(&u.drop_ins).cloned().collect();
        if paths.is_empty() {
            return None;
        }
        let t = theme(cx);
        let rows = paths
            .iter()
            .map(|p| mono(p.clone(), cx).text_size(t.small_caption).min_w_0());
        let (shown, name) = (paths.clone(), display_name(u));
        let open = action("services-file", IconName::FileText, "Show the text").on_click(move |_, window, cx| {
            let paths = shown.clone();
            let head = Head {
                title: "Unit file",
                subtitle: format!("{name} · read only").into(),
                waiting: "Reading the unit file…",
            };
            let text = cx.background_executor().spawn(async move { about::files(&paths) });
            text_sheet::open(head, text, window, cx);
        });
        let title = if u.drop_ins.is_empty() {
            "Unit file"
        } else {
            "Unit file and changes to it"
        };
        Some(
            section(IconName::FileText, title, cx)
                .child(facts_card(cx).children(rows))
                .child(actions().child(open)),
        )
    }
}
