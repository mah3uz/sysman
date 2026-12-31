use gpui_kit_assets::IconName;

use crate::charts::trend::clock;
use crate::data::cause::{Answer, AskedLine, Cause, Outcome, Source, Start, Sure, Thing, Unread, summed_up};
use crate::data::desktop::{Program, Who};
use crate::data::why::unescape;
use crate::ui::context::{Link, Subject};
use crate::ui::shell::Tab;
use crate::ui::widgets::mark::Tone;

const QUOTED: usize = 160;

/// The question a link from another screen asks, and how the user would have put it.
pub fn of_link(link: &Link, now_us: u64) -> Option<(String, Start)> {
    let at_us = link.at_us;
    let when = at_us.map(|us| at(us, now_us));
    let spaced = when.as_ref().map_or_else(String::new, |w| format!(" {w}"));
    let about = |thing| Start::Thing { thing, at_us };
    let moment = || at_us.map_or_else(|| about(Thing::Computer), Start::Moment);
    let thing = match &link.subject {
        Some(Subject::Question(text)) => return Some((text.clone(), Start::Words(text.clone()))),
        Some(Subject::Output(text)) => return Some((text.clone(), Start::Output(text.clone()))),
        Some(Subject::Failed { name, user }) => {
            let (name, user) = (name.clone(), *user);
            let said = format!("Why did {} fail{spaced}?", unescape(&name));
            return Some((said, about(Thing::Unit { name, user })));
        }
        Some(Subject::Entry {
            message,
            source,
            unit,
            pid,
        }) => {
            let pid = pid.map_or_else(String::new, |pid| format!("[{pid}]"));
            let from = [format!("{}{pid}", quoted(source.as_str())), spaced.trim().to_owned()];
            let from: Vec<String> = from.into_iter().filter(|s| !s.is_empty()).collect();
            let said = format!(
                "What does this mean: “{}” ({})",
                quoted(&journal::redact::setting(message.as_str())),
                from.join(", ")
            );
            let start = Start::Line(AskedLine {
                text: message.as_str().to_owned(),
                source: source.as_str().to_owned(),
                unit: unit.clone(),
                at_us,
            });
            return Some((said, start));
        }
        Some(Subject::Event(summary)) => {
            let summary = quoted(summary.as_str());
            let said = match when {
                Some(when) => format!("What happened {when}: {summary}?"),
                None => format!("What is behind this: {summary}?"),
            };
            return Some((said, moment()));
        }
        Some(Subject::Connection { comm, instance, remote }) => {
            let thing = instance.map_or_else(
                || Thing::Program(comm.clone()),
                |(pid, start_time)| Thing::Process { pid, start_time },
            );
            return Some((format!("Why is {comm} not connecting to {remote}?"), about(thing)));
        }
        Some(Subject::Computer) => Thing::Computer,
        Some(Subject::Unit { name, user }) => Thing::Unit {
            name: name.clone(),
            user: *user,
        },
        Some(Subject::Process {
            instance: Some((pid, start_time)),
            ..
        }) => Thing::Process {
            pid: *pid,
            start_time: *start_time,
        },
        Some(Subject::Process { comm, .. }) => Thing::Program(comm.clone()),
        Some(Subject::Mount(mount)) => Thing::Mount(mount.clone()),
        Some(Subject::Device(id)) => Thing::Device(id.clone()),
        Some(_) => return None,
        None => {
            let us = at_us?;
            return Some((format!("What happened{spaced}?"), Start::Moment(us)));
        }
    };
    let name = match (&link.subject, &thing) {
        (Some(Subject::Process { comm, .. }), _) => comm.clone(),
        (_, Thing::Unit { name, .. }) => unescape(name.strip_suffix(".service").unwrap_or(name)),
        (_, Thing::Device(id)) => id.split_once(':').map_or(id.as_str(), |(_, name)| name).to_owned(),
        (_, Thing::Mount(mount)) => mount.clone(),
        _ => "this computer".into(),
    };
    Some((format!("What is wrong with {name}?"), about(thing)))
}

/// Enough of someone else's text to know it again in a question.
fn quoted(text: &str) -> String {
    let line = text.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or_default();
    match line.char_indices().nth(QUOTED) {
        Some((end, _)) => format!("{}…", &line[..end]),
        None => line.to_owned(),
    }
}

fn day(us: u64) -> String {
    clock((us / 1_000_000) as f64, "%F")
}

/// `None` for today.
fn past_day(us: u64, now_us: u64) -> Option<String> {
    const DAY_US: u64 = 86_400_000_000;
    match day(us) {
        d if d == day(now_us) => None,
        d if d == day(now_us.saturating_sub(DAY_US)) => Some("yesterday".into()),
        _ => Some(clock(
            (us / 1_000_000) as f64,
            if same_year(us, now_us) { "%b %-d" } else { "%b %-d, %Y" },
        )),
    }
}

fn same_year(us: u64, now_us: u64) -> bool {
    day(us)[..4] == day(now_us)[..4]
}

/// Short enough for a column, so an older year stands in place of the day.
pub fn day_of(us: u64, now_us: u64) -> String {
    let pattern = if same_year(us, now_us) { "%b %-d" } else { "%b %Y" };
    clock((us / 1_000_000) as f64, pattern)
}

fn time(us: u64) -> String {
    clock((us / 1_000_000) as f64, "%H:%M")
}

fn at(us: u64, now_us: u64) -> String {
    match past_day(us, now_us) {
        None => format!("at {}", time(us)),
        Some(day) if day == "yesterday" => format!("yesterday at {}", time(us)),
        Some(day) => format!("on {day} at {}", time(us)),
    }
}

pub fn when(us: u64, now_us: u64) -> String {
    match past_day(us, now_us) {
        None => time(us),
        Some(day) => format!("{day} {}", time(us)),
    }
}

/// For what is read again later, when “yesterday” is another day.
pub fn dated(us: u64) -> String {
    clock((us / 1_000_000) as f64, "%b %-d %H:%M")
}

pub fn full_day(us: u64) -> String {
    clock((us / 1_000_000) as f64, "%A, %B %-d, %Y")
}

pub fn screen(thing: &Thing, label: &str) -> (Tab, Link) {
    match thing {
        Thing::Computer => (Tab::Dashboard, Link::default()),
        Thing::Unit { name, user } => {
            let (name, user) = (name.clone(), *user);
            (Tab::Services, Subject::Unit { name, user }.into())
        }
        Thing::Process { pid, start_time } => {
            let instance = Some((*pid, *start_time));
            let comm = label.to_owned();
            (Tab::Processes, Subject::Process { comm, instance }.into())
        }
        Thing::Program(name) => {
            let comm = name.clone();
            (Tab::Processes, Subject::Process { comm, instance: None }.into())
        }
        Thing::Device(id) => match id.split_once(':') {
            Some(("disk", name)) => (Tab::Disk, Subject::Device(name.to_owned()).into()),
            Some(("net", name)) => (Tab::Network, Subject::Device(name.to_owned()).into()),
            _ => (Tab::Hardware, Link::default()),
        },
        Thing::Mount(mount) => (Tab::Disk, Subject::Mount(mount.clone()).into()),
    }
}

/// What to ask Ask about, to ask about this thing.
pub fn subject(thing: &Thing) -> Subject {
    match thing.clone() {
        Thing::Computer => Subject::Computer,
        Thing::Unit { name, user } => Subject::Unit { name, user },
        Thing::Process { pid, start_time } => Subject::Process {
            comm: format!("process {pid}"),
            instance: Some((pid, start_time)),
        },
        Thing::Program(comm) => Subject::Process { comm, instance: None },
        Thing::Device(id) => Subject::Device(id),
        Thing::Mount(mount) => Subject::Mount(mount),
    }
}

/// Whose card stands above an answer about it.
pub fn who(thing: &Thing) -> Option<Who<'_>> {
    match thing {
        Thing::Unit { name, .. } => Some(Who::Unit(name)),
        Thing::Program(name) => Some(Who::Program(Program::new(name, ""))),
        _ => None,
    }
}

pub fn icon(thing: &Thing) -> IconName {
    match thing {
        Thing::Computer => IconName::Monitor,
        Thing::Unit { .. } => IconName::Layers,
        Thing::Process { .. } | Thing::Program(_) => IconName::AppWindow,
        Thing::Mount(_) => IconName::HardDrive,
        Thing::Device(id) => match id.split_once(':').map_or("", |(kind, _)| kind) {
            "disk" => IconName::HardDrive,
            "net" => IconName::Network,
            "sound" => IconName::Volume2,
            "bt" => IconName::Bluetooth,
            "usb" => IconName::Usb,
            "display" => IconName::Monitor,
            "power" => IconName::Battery,
            _ => IconName::CircuitBoard,
        },
    }
}

pub fn tone(sure: Sure) -> Tone {
    match sure {
        Sure::Likely => Tone::Warning,
        Sure::Possible => Tone::Notice,
        Sure::Weak => Tone::Quiet,
    }
}

pub struct Said {
    pub icon: IconName,
    pub tone: Tone,
    pub title: String,
    pub detail: String,
}

pub use crate::data::cause::matters;

/// The whole answer in a sentence or two, when it is not a cause.
pub fn said(answer: &Answer) -> Said {
    let whole = !answer.unread.iter().any(|u| matters(answer, u));
    let (icon, tone) = match &answer.outcome {
        _ if !answer.reading.is_empty() => (IconName::Search, Tone::Quiet),
        Outcome::Found | Outcome::NothingUnusual => {
            (IconName::CircleCheck, if whole { Tone::Good } else { Tone::Quiet })
        }
        Outcome::NotPresent(_) | Outcome::NotRead(_) => (IconName::CircleSlash, Tone::Quiet),
        Outcome::NotExplained | Outcome::NotKnown(_) => (IconName::Search, Tone::Quiet),
    };
    let (title, detail) = summed_up(answer);
    Said {
        icon,
        tone,
        title,
        detail: detail.into(),
    }
}

pub fn list(sources: &[Source]) -> String {
    let names: Vec<String> = sources.iter().map(|s| s.within()).collect();
    match names.split_last() {
        Some((last, rest)) if !rest.is_empty() => format!("{} and {last}", rest.join(", ")),
        _ => names.concat(),
    }
}

pub fn unread(all: &[Unread]) -> Vec<String> {
    all.iter().map(|u| format!("{}: {}", u.source.title(), u.why)).collect()
}

/// The first sentence says what to do; what follows explains it.
pub fn split(text: &str) -> (&str, &str) {
    let text = text.trim();
    match text.split_once(". ") {
        Some((first, rest)) => (first, rest.trim()),
        None => (text.trim_end_matches('.'), ""),
    }
}

pub fn why(cause: &Cause) -> Vec<String> {
    let seen = cause.evidence.iter().map(|e| e.text.trim_end_matches('.'));
    let sentence = cause.sentence.trim_end_matches('.');
    let mut out = cause.why.clone();
    if out.is_empty() {
        out.extend(seen.filter(|text| *text != sentence).map(str::to_owned));
    }
    if out.is_empty() {
        let mut sources: Vec<Source> = cause.evidence.iter().map(|e| e.source).collect();
        sources.dedup();
        out.push(match sources.is_empty() {
            true => "It is so now.".into(),
            false => format!("It is so now, as read from: {}.", list(&sources)),
        });
    }
    out
}

/// What became of a sign after something was tried.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Sign {
    Still,
    /// Only what was written before is there, which says nothing about now.
    Older,
    Unread,
    Gone,
}

pub fn compare(before: &Cause, asked_us: u64, after: &Answer) -> Sign {
    if let Some(now) = after.causes.iter().find(|c| c.thing == before.thing) {
        let past = |s: Source| matches!(s, Source::Log | Source::Changes);
        let old = |e: &crate::data::cause::Evidence| past(e.source) && e.at_us.is_some_and(|t| t <= asked_us);
        return if !now.evidence.is_empty() && now.evidence.iter().all(old) {
            Sign::Older
        } else {
            Sign::Still
        };
    }
    let result = |c: &Cause| {
        c.chain
            .iter()
            .any(|l| l.thing == before.thing && l.state.starts_with("failed"))
    };
    if after.causes.iter().any(result) {
        return Sign::Still;
    }
    let lost = |e: &crate::data::cause::Evidence| after.unread.iter().any(|u| u.source == e.source);
    if before.evidence.iter().any(lost) {
        Sign::Unread
    } else {
        Sign::Gone
    }
}
