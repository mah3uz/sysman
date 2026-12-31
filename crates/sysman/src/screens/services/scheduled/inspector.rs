use gpui::{AnyElement, App, Context, Div, IntoElement, ParentElement, Styled, Window, div, prelude::FluentBuilder};
use gpui_component::{Disableable, Icon};
use gpui_kit_assets::IconName;

use super::super::frame::Framed;
use super::super::inspector::{FACT_LABEL, Past, RUNS, came_of, history, length, lines, runs, when};
use super::list::{Item, Key, Row, Status, near, sentence_case};
use super::{Found, Inspected, Scheduled};
use crate::charts::format::duration;
use crate::data::cron::When;
use crate::data::timers::{Outcome, Timer};
use crate::data::units::about;
use crate::data::units::log::{Ending, LogError, Run, why};
use crate::data::units::{Id, Verb, offered};
use crate::data::why::unescape;
use crate::screens::processes::{unit_logs_query, wall_clock};
use crate::ui::ask;
use crate::ui::context::{Link, Subject};
use crate::ui::shell::{Tab, navigate};
use crate::ui::theme::{rem_px, theme};
use crate::ui::views::View;
use crate::ui::widgets::app_icon::title_icon;
use crate::ui::widgets::confirm::Confirm;
use crate::ui::widgets::inspector::{
    action, actions, copyable, fact, facts_card, outcome, section, sections, state_line, title,
};
use crate::ui::widgets::mark::Tone;
use crate::ui::widgets::mark::ToneColour as _;
use crate::ui::widgets::state::command;
use crate::ui::widgets::text::{caption, caption_said, footnote_said, mono};
use crate::ui::widgets::text_sheet::{self, Head};

const SAME_RUN_US: u64 = 5_000_000;
const DAEMON: &str = "sysman does not check whether a cron daemon is running.";

pub fn sentence(row: &Row, found: &Found) -> String {
    match &row.item {
        Item::Timer(t) => of_timer(t),
        Item::Bad(b) => format!(
            "This line is not a valid job: {}. Cron does not run a line it can't read.",
            b.why
        ),
        Item::Skipped(_, why) => format!(
            "Cron leaves this file alone: {}.",
            match *why {
                "not executable" => "it is not executable",
                why => why,
            }
        ),
        Item::Job(j) => {
            let keeper = if matches!(j.when, When::Anacron { .. }) {
                "Anacron"
            } else {
                "Cron"
            };
            let last = match (&found.starts, row.last()) {
                _ if matches!(j.when, When::Folder(_)) => {
                    return "Its own run times are not recorded: cron starts the whole folder, not this script.".into();
                }
                (_, Some(us)) => format!("Last started {}. {keeper} keeps no result.", when(us)),
                (Ok(starts), None) => format!("No start was found in the log since {}.", when(starts.since_us)),
                (Err(LogError::NotPermitted), None) => {
                    "When it last started is not known: reading the system's log is not permitted.".into()
                }
                (Err(LogError::Failed(e)), None) => format!("When it last started could not be read: {e}."),
            };
            let next = match j.when {
                When::Cron(_) if row.next.is_empty() => {
                    " No next run could be worked out: no date matches, or its time zone is not known here."
                }
                When::Anacron { .. } => " Its next run has no set time: anacron waits until the machine is on.",
                _ => "",
            };
            format!("{last}{next}")
        }
    }
}

fn of_timer(t: &Timer) -> String {
    let run = t.run.as_ref();
    let began = run.and_then(|r| r.start_us).map(when);
    let at = |word: &str| began.as_ref().map_or(word.to_owned(), |at| format!("{word} at {at}"));
    match run.map(|r| &r.outcome) {
        Some(Outcome::Failed(result)) => return format!("{}: {}.", at("The last run failed"), why(result, None)),
        _ if t.failed => return "The timer itself failed, so it starts nothing until it is started again.".into(),
        Some(Outcome::Running) => return format!("{}.", at("It is running now, started")),
        _ if t.unit.is_empty() && t.unread.is_some() => {
            return format!("It could not be read: {}", t.unread.as_deref().unwrap_or_default());
        }
        _ => {}
    }
    let last = match (run, t.last_us) {
        (Some(run), _) => {
            let took = run.took_us.map(|us| format!(" and took {}", length(us)));
            format!("{}{}.", at("The last run succeeded"), took.unwrap_or_default())
        }
        (None, Some(us)) => format!(
            "It last started {}. How that went is not known: systemd forgets results at a restart.",
            when(us)
        ),
        (None, None) => "No run is known. systemd forgets most of them at a restart.".into(),
    };
    match (t.next_us.filter(|_| t.overdue), t.active) {
        (Some(due), _) => format!("It was due {} and has not started. {last}", when(due)),
        (_, true) => last,
        _ if t.file_state.starts_with("masked") => "Masked: it is blocked from starting until it is unmasked.".into(),
        _ if t.enabled() => format!("The timer is stopped, so nothing starts by itself until the next start. {last}"),
        _ => format!("The timer is switched off, so nothing starts by itself. {last}"),
    }
}

pub fn explain(t: &Timer) -> String {
    let mut out = format!(
        "systemd starts {} now. The timer and its times stay as they are.",
        unescape(&t.unit)
    );
    if !t.user {
        out.push_str(" The system asks for your password first.");
    }
    out
}

pub fn can_run(t: &Timer) -> bool {
    !t.unit.is_empty() && offered(Verb::Start, &t.unit)
}

fn unit(t: &Timer) -> Id {
    Id {
        name: t.unit.clone(),
        user: t.user,
    }
}

fn from_now(us: u64) -> String {
    let now = wall_clock();
    let away = us as f64 / 1e6 - now;
    match away {
        ..0. => near(us, now),
        ..60. => format!("{}, in less than a minute", near(us, now)),
        _ => format!("{}, in {}", when(us / 60_000_000 * 60_000_000), duration(away as u64)),
    }
}

fn before_password(command: &str) -> &str {
    let shown = journal::redact::line(command);
    let same = command
        .char_indices()
        .zip(shown.chars())
        .take_while(|((_, a), b)| a == b);
    let end = same.last().map_or(0, |((at, c), _)| at + c.len_utf8());
    &command[..end]
}

/// A search for what cron logged of the job. The log has the line as written, so a `%` ends what is known of it.
pub fn log_query(row: &Row) -> Option<String> {
    let Item::Job(job) = &row.item else { return None };
    let text = match (&job.name, job.when) {
        (_, When::Folder(_)) => return None,
        (Some(name), _) => name.as_str(),
        (None, _) => before_password(job.command.split('%').next().unwrap_or_default()),
    };
    let text = text.trim().replace('\\', "\\\\").replace('"', "\\\"");
    Some(format!("cat:scheduled \"{text}\""))
}

impl Scheduled {
    /// The timer of the selected row, while the "Run now" button would take a press.
    pub(super) fn runnable(&self, cx: &App) -> Option<Id> {
        let rows = self.rows(cx);
        let Item::Timer(t) = &rows.get(rows.selected.as_ref()?)?.item else {
            return None;
        };
        let id = Id {
            name: t.name.clone(),
            user: t.user,
        };
        let of = unit(t);
        let busy = self.action.as_ref().is_some_and(|a| a.id == of && a.result.is_none());
        let running = matches!(&t.run, Some(r) if r.outcome == Outcome::Running);
        (can_run(t) && !busy && !running).then_some(id)
    }

    pub(super) fn ask_to_run(&self, id: &Id, window: &mut Window, cx: &mut Context<Self>) {
        let key = Key::Timer(id.clone());
        let Some(Item::Timer(t)) = self.rows(cx).get(&key).map(|r| &r.item) else {
            return;
        };
        let (this, unit) = (cx.entity().downgrade(), unit(t));
        let name = unescape(unit.name.strip_suffix(".service").unwrap_or(&unit.name));
        Confirm {
            title: format!("Run {name} now?").into(),
            explain: explain(t).into(),
            action: "Run now",
            danger: false,
        }
        .ask(
            move |_, cx| {
                this.update(cx, |this, cx| this.run(unit.clone(), cx)).ok();
            },
            window,
            cx,
        );
    }

    pub(super) fn inspector(&self, cx: &mut Context<Self>) -> AnyElement {
        let this = cx.entity().downgrade();
        let body = sections();
        let (Some(i), Some(found)) = (&self.inspected, &self.found) else {
            return body.into_any_element();
        };
        let t = theme(cx);
        let close = move |_: &mut Window, cx: &mut App| {
            this.update(cx, |this, cx| this.select(None, cx)).ok();
        };
        let Some(row) = self.rows(cx).get(&i.key).cloned() else {
            let name = match &i.key {
                Key::Timer(id) => id.name.clone(),
                Key::Line(file, _) => file.display().to_string(),
            };
            let icon = Icon::new(IconName::Timer).size_6().text_color(t.text_secondary);
            return body
                .child(title(icon, name, "", close, cx))
                .child(footnote_said("It is no longer scheduled here.", cx))
                .into_any_element();
        };
        let row = &row;
        let (tone, word) = row.word();
        let owner = if row.user() { "user" } else { "system" };
        let of = match (&row.item, row.kind().label()) {
            (Item::Timer(_), _) => format!("{owner} timer"),
            (Item::Skipped(..), _) => "file for cron".into(),
            (Item::Bad(_), _) => "line for cron".into(),
            (_, kind) => kind.to_lowercase().trim_end_matches('s').to_owned(),
        };
        let icon = title_icon(row.who(), row.kind().icon(), cx);
        let colour = match tone {
            Tone::Quiet => t.text_secondary,
            tone => tone.colour(t),
        };
        body.child(title(icon, row.name(), row.description(), close, cx))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(rem_px(8.))
                    .child(state_line(colour, word, of, String::new(), cx))
                    .child(div().text_size(t.caption).child(sentence(row, found)))
                    .children(matches!(row.item, Item::Job(_)).then(|| caption_said(DAEMON, cx)))
                    .children(self.failed_lines(i, row, cx))
                    .child(self.buttons(row, cx))
                    .children(self.outcome(row, cx)),
            )
            .children(facts(row, cx))
            .children(self.meetings(row, cx))
            .children(past(i, row, found, cx))
            .children(written(row, cx))
            .into_any_element()
    }

    fn failed_lines(&self, i: &Inspected, row: &Row, cx: &App) -> Option<Div> {
        if !matches!(row.item, Item::Timer(_)) {
            return None;
        }
        let failed = row.status() == Status::Failed;
        match &i.log {
            Some(Ok(log)) if failed && !log.lines.is_empty() => Some(lines("Last lines of this run", &log.lines, cx)),
            Some(Err(LogError::NotPermitted)) => Some(caption(
                "Its log is not permitted: join the systemd-journal group and sign in again to read it.",
                cx,
            )),
            Some(Err(LogError::Failed(e))) => Some(caption_said(format!("Its log could not be read: {e}"), cx)),
            None if failed => Some(caption_said("Reading its log…", cx)),
            _ => None,
        }
    }

    fn buttons(&self, row: &Row, cx: &mut Context<Self>) -> Div {
        let to_logs = |query: String| {
            action("scheduled-logs", IconName::FileText, "Logs").on_click(move |_, _, cx| {
                navigate(Tab::Logs, View::Main, Link::from(Subject::LogQuery(query.clone())), cx)
            })
        };
        let Item::Timer(t) = &row.item else {
            return actions().children(log_query(row).map(to_logs));
        };
        let of = unit(t);
        let busy = self.action.as_ref().is_some_and(|a| a.id == of && a.result.is_none());
        let running = matches!(&t.run, Some(r) if r.outcome == Outcome::Running);
        let id = Id {
            name: t.name.clone(),
            user: t.user,
        };
        let run = can_run(t).then(|| {
            action("scheduled-run", IconName::Play, "Run now")
                .disabled(busy || running)
                .on_click(cx.listener(move |this, _, window, cx| this.ask_to_run(&id, window, cx)))
        });
        let failed = row.status() == Status::Failed;
        let of_what = if t.unit.is_empty() { &t.name } else { &t.unit };
        let (name, user) = (of_what.clone(), t.user);
        let (asked, link) = match failed {
            true => {
                let at_us = t.last_us;
                let subject = Subject::Failed { name, user };
                (Some(ask::button("scheduled-ask", subject, at_us, cx)), None)
            }
            false => (
                None,
                Some(ask::action("scheduled-ask", Subject::Unit { name, user }, None)),
            ),
        };
        let open = |id: &'static str, icon, label, name: &str| {
            let subject = Subject::Unit {
                name: name.to_owned(),
                user: t.user,
            };
            action(id, icon, label)
                .on_click(move |_, _, cx| navigate(Tab::Services, View::Main, subject.clone().into(), cx))
        };
        actions()
            .children(asked)
            .children(run)
            .children(link)
            .when(!t.unit.is_empty(), |d| {
                d.child(to_logs(unit_logs_query(&t.unit))).child(open(
                    "scheduled-unit",
                    IconName::Layers,
                    "What it starts",
                    &t.unit,
                ))
            })
            .child(open("scheduled-timer", IconName::Timer, "The timer", &t.name))
    }

    fn outcome(&self, row: &Row, cx: &App) -> Option<Div> {
        let Item::Timer(t) = &row.item else { return None };
        let action = self.action.as_ref().filter(|a| a.id == unit(t))?;
        Some(outcome(came_of(&action.id, action.verb, action.result.as_ref()), cx))
    }

    fn meetings(&self, row: &Row, cx: &App) -> Option<Div> {
        const SHOWN: usize = 4;
        let name = row.name();
        self.strip.lanes.iter().find(|l| l.key.as_ref() == Some(&row.key))?;
        let met: Vec<_> = self.strip.meetings.iter().filter(|m| m.names.contains(&name)).collect();
        if met.is_empty() {
            return None;
        }
        let rows = met.iter().take(SHOWN).map(|m| {
            let others: Vec<String> = m.names.iter().filter(|n| **n != name).cloned().collect();
            fact(near(m.from_us, wall_clock()), others.join(", "), FACT_LABEL, cx)
        });
        let more = met.len().saturating_sub(SHOWN);
        Some(
            section(IconName::Layers, "At the same time", cx).child(
                facts_card(cx)
                    .children(rows)
                    .children((more > 0).then(|| caption_said(format!("and {more} more times"), cx))),
            ),
        )
    }
}

fn facts(row: &Row, cx: &App) -> Option<Div> {
    let kv = |label: &'static str, value: String| fact(label, value, FACT_LABEL, cx);
    let mut out: Vec<Div> = Vec::new();
    for (words, original) in row.schedules() {
        out.push(kv(
            "Schedule",
            words.map_or_else(|| "sysman has no words for this one".into(), |w| sentence_case(&w)),
        ));
        let label = div().w(rem_px(FACT_LABEL)).flex_shrink_0();
        out.push(
            div()
                .flex()
                .flex_row()
                .gap(rem_px(8.))
                .child(label.child(footnote_said("Written as", cx)))
                .child(mono(original, cx).flex_1().min_w_0()),
        );
    }
    let overdue = row.status() == Status::Overdue;
    if let Some(us) = row.next.first() {
        let label = if overdue { "Was due" } else { "Next run" };
        out.push(kv(label, if overdue { when(*us) } else { from_now(*us) }));
    }
    if row.next.len() > 1 {
        let now = wall_clock();
        let then: Vec<String> = row.next[1..].iter().map(|us| near(*us, now)).collect();
        out.push(kv("After that", then.join(", ")));
    }
    out.extend(row.last().map(|us| kv("Last run", when(us))));
    match &row.item {
        Item::Timer(t) => {
            out.extend(row.took().map(|us| kv("Took", length(us))));
            if !t.unit.is_empty() {
                out.push(kv("Starts", unescape(&t.unit)));
            }
            // systemd catches up only on times of the clock
            if t.schedule.iter().any(|s| s.original.starts_with("OnCalendar")) {
                let missed = match t.persistent {
                    true => "Runs once the machine is on again",
                    false => "Is skipped, and the next one is waited for",
                };
                out.push(kv("If missed", missed.into()));
            }
        }
        Item::Job(j) => out.push(kv("Runs as", crate::data::startup::clean(&j.user))),
        _ => {}
    }
    (!out.is_empty()).then(|| facts_card(cx).children(out))
}

/// The log leaves out how a run ended well, which systemd still knows of the last one.
pub fn completed(log: &[Run], t: &Timer) -> Vec<Run> {
    let mut runs = log.to_vec();
    if let (Some(last), Some(known)) = (runs.last_mut(), &t.run)
        && let (Some(start), Some(took)) = (known.start_us, known.took_us)
        && last.ending == Ending::Open
        && known.outcome == Outcome::Succeeded
        && last.start_us.abs_diff(start) < SAME_RUN_US
    {
        last.end_us = Some(last.start_us + took);
        last.ending = Ending::Clean;
    }
    runs
}

fn past(i: &Inspected, row: &Row, found: &Found, cx: &App) -> Option<Div> {
    if let Item::Timer(t) = &row.item {
        let Some(Ok(log)) = &i.log else { return None };
        let past = completed(&log.runs, t);
        let running = matches!(&t.run, Some(r) if r.outcome == Outcome::Running);
        let last = past.last().map(|r| r.invocation.clone());
        let open = |r: &Run| running && r.ending == Ending::Open && last.as_ref() == Some(&r.invocation);
        return runs(&past, &open, cx);
    }
    let since = found.starts.as_ref().ok()?.since_us;
    let starts = &row.starts[row.starts.len().saturating_sub(RUNS)..];
    let from = *starts.first()?;
    let length = ((wall_clock() * 1e6) as u64).saturating_sub(from).max(1) as f64;
    let past: Vec<Past> = starts
        .iter()
        .map(|&us| {
            let at = ((us - from) as f64 / length).min(1.) as f32;
            Past {
                start_us: us,
                share: (at, at),
                tone: Tone::Quiet,
                said: "started, no result is recorded".into(),
                log: Link::at(us),
            }
        })
        .collect();
    let all = format!("{} in the log since {}.", row.starts.len(), when(since));
    history("Starts", &past, cx).map(|d| d.child(caption_said(all, cx)))
}

fn written(row: &Row, cx: &App) -> Option<Div> {
    let Key::Line(file, line) = &row.key else { return None };
    let t = theme(cx);
    let (label, input) = match &row.item {
        Item::Job(j) => ("Command", j.stdin.clone()),
        _ => ("The line", None),
    };
    let clean = |text: &str| crate::data::startup::clean(text);
    let command_card = row.command().map(|c| {
        facts_card(cx)
            .child(copyable("scheduled-command", label, Some(c), "", cx))
            .children(input.map(|_| fact("Its input", "Not shown, since it may hold a password", FACT_LABEL, cx)))
    });
    let place = if file.is_absolute() {
        let path = file.display().to_string();
        let name = clean(&path);
        let paths = vec![path];
        let open = action("scheduled-file", IconName::FileText, "Show the text").on_click(move |_, window, cx| {
            let paths = paths.clone();
            let head = Head {
                title: "What it says",
                subtitle: "read only".into(),
                waiting: "Reading the file…",
            };
            let text = cx.background_executor().spawn(async move { about::files(&paths) });
            text_sheet::open(head, text, window, cx);
        });
        let at = if *line > 0 {
            format!("{name}, line {line}")
        } else {
            name
        };
        div()
            .flex()
            .flex_col()
            .gap(rem_px(4.))
            .child(mono(at, cx).text_size(t.small_caption))
            .child(actions().child(open))
    } else {
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap(rem_px(6.))
            .child(footnote_said(
                format!("Line {line} of your own crontab. To change it:"),
                cx,
            ))
            .children(command("crontab -e", cx))
    };
    Some(
        section(IconName::FileText, "Where it is set", cx)
            .children(command_card)
            .child(place),
    )
}
