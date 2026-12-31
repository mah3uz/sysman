mod like;
mod report;
mod store;
#[cfg(test)]
mod tests;
mod watch;

use jiff::Timestamp;
use jiff::tz::TimeZone;
use serde::{Deserialize, Serialize};

use crate::cause::{Answer, Evidence, Thing};
pub use crate::folder::Broken;
use crate::format::thousands;
use crate::logs;

pub use like::{Match, like};
pub use report::report;
#[cfg(any(test, feature = "test-support"))]
pub use store::INSTEAD;
pub use store::{All, Head, add, change, clear_before, heads, list, path, read, remove, save, size};
pub use watch::{Ended, Watch, look_due};

pub const COUNT_MAX: usize = 1000;
pub const FILE_MAX: usize = 1_000_000;
/// Of all cases together, in bytes.
pub const ALL_MAX: u64 = 20_000_000;
pub const LINES_MAX: usize = 200;
pub const LINE_MAX: usize = 500;
const TITLE_MAX: usize = 200;
pub const WORDS_MAX: usize = 2000;
const NAME_MAX: usize = 100;
const BY_MAX: usize = 40;
// A note made of what stood in a case before also says what it was.
const KEPT_MAX: usize = WORDS_MAX + 100;
// Redaction comes before the cut, so this only bounds its cost.
const REDACT_MAX: usize = 4000;
const VERSION: u32 = 1;
/// Stands for the name of a program that wrote without giving one.
pub const NOT_SAID: &str = "not said";

/// Who wrote something, for a sentence; `None` is a person.
pub fn writer(by: Option<&str>) -> String {
    match by {
        None => "a person".into(),
        Some(NOT_SAID) => "a program that did not say its name".into(),
        Some(name) => format!("\"{}\"", name.replace('"', "'")),
    }
}

fn not_said() -> Option<String> {
    Some(NOT_SAID.into())
}

/// What is written into a case by a person or an assistant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Part {
    Title,
    Name,
    Note,
    Tried,
    Command,
    Cause,
    Fix,
}

impl Part {
    fn limit(self) -> (&'static str, usize) {
        match self {
            Self::Title => ("A title", TITLE_MAX),
            Self::Name => ("A name", BY_MAX),
            Self::Note => ("A note", WORDS_MAX),
            Self::Tried => ("What was tried", WORDS_MAX),
            Self::Command => ("A command", LINE_MAX),
            Self::Cause => ("A cause", WORDS_MAX),
            Self::Fix => ("A fix", WORDS_MAX),
        }
    }

    /// Why a case does not take this text, which it would otherwise have to cut.
    pub fn too_long(self, text: &str) -> Option<String> {
        let (what, most) = self.limit();
        let flat = flat(text);
        let mut long = flat.chars().count();
        if long <= most {
            // what hides a password can be longer than the password
            let hidden = match self {
                Self::Command => redact::command(&flat),
                _ => redact::line(&flat),
            };
            long = hidden.chars().count();
        }
        let number = |n: usize| thousands(n as i64);
        (long > most).then(|| format!("{what} holds {} characters; this has {}.", number(most), number(long)))
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum State {
    #[default]
    Open,
    Helped,
    DidNotHelp,
    Unknown,
}

impl State {
    pub fn words(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Helped => "helped",
            Self::DidNotHelp => "did not help",
            Self::Unknown => "unknown",
        }
    }
}

/// A kind of trouble and the thing it was with; this is what cases are compared by.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Sign {
    /// `cause::Problem::name`; text, so that a kind this version does not know is still kept.
    pub kind: String,
    pub thing: Thing,
    pub label: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Line {
    pub source: String,
    pub at_us: Option<u64>,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Tried {
    pub at_us: u64,
    /// An assistant's name; `None` is a person.
    pub by: Option<String>,
    pub what: String,
    pub command: Option<String>,
    pub helped: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Note {
    pub at_us: u64,
    pub by: Option<String>,
    pub text: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Case {
    pub version: u32,
    /// Counts the writes, so that a second writer of the same case is told.
    pub revision: u64,
    pub id: String,
    pub title: String,
    pub opened_us: u64,
    pub closed_us: Option<u64>,
    /// An assistant's name; `None` is a person.
    pub by: Option<String>,
    /// Whose the cause, the fix and the state are; `None` is a person.
    #[serde(default = "not_said")]
    pub closed_by: Option<String>,
    pub from_us: u64,
    pub to_us: u64,
    pub things: Vec<Thing>,
    pub signs: Vec<Sign>,
    pub evidence: Vec<Line>,
    pub tried: Vec<Tried>,
    pub cause: Option<String>,
    pub fix: Option<String>,
    pub state: State,
    pub notes: Vec<Note>,
    pub watch: Option<Watch>,
}

impl Case {
    /// What helped and who wrote so: the fix, else the last thing tried that did; a person's words come first.
    pub fn helped(&self) -> Option<(&str, Option<&str>)> {
        let fix = self.fix.as_deref().filter(|_| self.state == State::Helped);
        let fix = fix.map(|f| (f, self.closed_by.as_deref()));
        let tried = self.tried.iter().rev().filter(|t| t.helped == Some(true));
        let tried = tried.map(|t| (t.what.as_str(), t.by.as_deref()));
        let all = fix.into_iter().chain(tried);
        all.clone().find(|(_, by)| by.is_none()).or_else(|| all.clone().next())
    }

    /// Ends the case. How it ended before stays as notes of whoever wrote that.
    pub fn close(&mut self, by: Option<String>, texts: [Option<String>; 2], state: State, now_us: u64) {
        let [cause, fix] = texts.map(|t| t.filter(|t| !flat(t).is_empty()));
        let ended = self.state != State::Open || self.cause.is_some() || self.fix.is_some();
        if ended && (&self.closed_by, &self.cause, &self.fix, self.state) == (&by, &cause, &fix, state) {
            self.closed_us.get_or_insert(now_us);
            return;
        }
        if ended {
            let at_us = self.closed_us.unwrap_or(self.opened_us);
            let was = format!("Until then: {}.", self.state.words());
            let texts = [("Cause", self.cause.take()), ("Fix", self.fix.take())];
            let mut kept: Vec<String> = texts
                .into_iter()
                .filter_map(|(name, text)| Some(format!("{was} {name}: {}", text?)))
                .collect();
            if kept.is_empty() {
                kept.push(was);
            }
            let whose = &self.closed_by;
            self.notes.extend(kept.into_iter().map(|text| Note {
                at_us,
                by: whose.clone(),
                text,
            }));
        }
        (self.closed_by, self.cause, self.fix, self.state) = (by, cause, fix, state);
        self.closed_us = Some(now_us);
    }

    fn too_long(&self) -> Option<String> {
        let by = [&self.by, &self.closed_by].into_iter();
        let by = by.chain(self.tried.iter().map(|t| &t.by));
        let by = by.chain(self.notes.iter().map(|n| &n.by));
        let tried = self.tried.iter().flat_map(|t| {
            let command = t.command.iter().map(|c| (Part::Command, c));
            std::iter::once((Part::Tried, &t.what)).chain(command)
        });
        let notes = self.notes.iter().map(|n| (Part::Note, &n.text));
        std::iter::once((Part::Title, &self.title))
            .chain(by.flatten().map(|n| (Part::Name, n)))
            .chain(self.cause.iter().map(|c| (Part::Cause, c)))
            .chain(self.fix.iter().map(|f| (Part::Fix, f)))
            .chain(tried)
            .chain(notes.filter(|(_, text)| text.chars().count() > KEPT_MAX))
            .find_map(|(part, text)| part.too_long(text))
    }

    fn tidy(&mut self) {
        self.title = clean(&self.title, TITLE_MAX);
        tidy_name(&mut self.by);
        tidy_name(&mut self.closed_by);
        for s in &mut self.signs {
            s.label = clean(&s.label, NAME_MAX);
        }
        tidy_lines(&mut self.evidence);
        if let Some(watch) = &mut self.watch {
            watch.tidy();
        }
        for t in &mut self.tried {
            tidy_name(&mut t.by);
            t.what = clean(&t.what, WORDS_MAX);
            t.command = t
                .command
                .as_deref()
                .map(|c| cut(&redact::command(&cut(&flat(c), REDACT_MAX)), LINE_MAX));
        }
        for text in [&mut self.cause, &mut self.fix] {
            *text = text.as_deref().map(|t| clean(t, WORDS_MAX)).filter(|t| !t.is_empty());
        }
        for n in &mut self.notes {
            tidy_name(&mut n.by);
            n.text = clean(&n.text, KEPT_MAX);
        }
    }
}

fn tidy_lines(lines: &mut Vec<Line>) {
    lines.truncate(LINES_MAX);
    for l in lines {
        l.source = clean(&l.source, NAME_MAX);
        l.text = clean(&l.text, LINE_MAX);
    }
}

fn tidy_name(name: &mut Option<String>) {
    let Some(given) = name else { return };
    *given = clean(given, BY_MAX);
    // a name of nothing must not turn a program into a person
    if given.is_empty() {
        *name = not_said();
    }
}

// One line, with nothing that a terminal obeys or that turns text around.
fn flat(text: &str) -> String {
    logs::plain(text)
        .chars()
        .map(|c| if c.is_whitespace() { ' ' } else { c })
        .filter(|c| !c.is_control() && !crate::text::invisible(*c))
        .collect::<String>()
        .trim()
        .to_owned()
}

fn cut(text: &str, max: usize) -> String {
    text.chars().take(max).collect()
}

fn clean(text: &str, max: usize) -> String {
    cut(&redact::line(&cut(&flat(text), REDACT_MAX)), max)
}

/// A title made of what was asked; one that is too long ends in dots.
pub fn title_of(asked: &str) -> String {
    let title = clean(asked, REDACT_MAX);
    if title.chars().count() <= TITLE_MAX {
        return title;
    }
    cut(&title, TITLE_MAX - 1) + "…"
}

/// What an answer of `cause::find` saw, as a case keeps it.
pub fn signs_of(answer: &Answer) -> Vec<Sign> {
    let mut signs: Vec<Sign> = Vec::new();
    for c in &answer.causes {
        let sign = Sign {
            kind: c.problem.name().into(),
            thing: c.thing.clone(),
            label: clean(&c.label, NAME_MAX),
        };
        if !signs.contains(&sign) {
            signs.push(sign);
        }
    }
    signs
}

/// The lines behind the causes, copied so that they stay when the history and the log are gone.
pub fn evidence_of(answer: &Answer) -> Vec<Line> {
    let mut lines: Vec<Line> = Vec::new();
    for c in &answer.causes {
        for line in lines_of(Some(&c.sentence), &c.evidence) {
            if !lines.contains(&line) {
                lines.push(line);
            }
        }
    }
    lines.truncate(LINES_MAX);
    lines
}

fn lines_of(says: Option<&str>, evidence: &[Evidence]) -> impl Iterator<Item = Line> {
    let said = says.map(|says| Line {
        source: "sysman".into(),
        at_us: None,
        text: clean(says, LINE_MAX),
    });
    let found = evidence.iter().map(|e| Line {
        source: e.source.title().into(),
        at_us: e.at_us,
        text: clean(&e.text, LINE_MAX),
    });
    said.into_iter().chain(found)
}

pub fn date(us: u64, tz: &TimeZone) -> String {
    let at = i64::try_from(us)
        .ok()
        .and_then(|us| Timestamp::from_microsecond(us).ok())
        .unwrap_or_default();
    at.to_zoned(tz.clone()).strftime("%-d %B %Y").to_string()
}
