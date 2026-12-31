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
use crate::logs;

pub use like::{Match, like};
pub use report::report;
#[cfg(any(test, feature = "test-support"))]
pub use store::INSTEAD;
pub use store::{All, Broken, add, change, clear_before, list, path, read, remove, save, size};
pub use watch::{Ended, Watch, look_due};

pub const COUNT_MAX: usize = 1000;
pub const FILE_MAX: usize = 1_000_000;
pub const LINES_MAX: usize = 200;
pub const LINE_MAX: usize = 500;
const TITLE_MAX: usize = 200;
pub const WORDS_MAX: usize = 2000;
const NAME_MAX: usize = 100;
// Redaction comes before the cut, so this only bounds its cost.
const REDACT_MAX: usize = 4000;
const VERSION: u32 = 1;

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
    /// What helped, in the words kept: the fix of a case that helped, else the last thing tried that did.
    pub fn helped(&self) -> Option<&str> {
        let fix = self.fix.as_deref().filter(|_| self.state == State::Helped);
        let tried = || self.tried.iter().rev().find(|t| t.helped == Some(true));
        fix.or_else(|| tried().map(|t| t.what.as_str()))
    }

    fn tidy(&mut self) {
        self.title = clean(&self.title, TITLE_MAX);
        tidy_name(&mut self.by);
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
            t.command = t.command.as_deref().map(|c| cut(&redact::command(&flat(c)), LINE_MAX));
        }
        for text in [&mut self.cause, &mut self.fix] {
            *text = text.as_deref().map(|t| clean(t, WORDS_MAX)).filter(|t| !t.is_empty());
        }
        for n in &mut self.notes {
            tidy_name(&mut n.by);
            n.text = clean(&n.text, WORDS_MAX);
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
    *name = name.as_deref().map(|n| clean(n, NAME_MAX)).filter(|n| !n.is_empty());
}

// One line, with nothing that a terminal obeys or that turns text around.
fn flat(text: &str) -> String {
    logs::plain(text)
        .chars()
        .map(|c| if c.is_whitespace() { ' ' } else { c })
        .filter(|c| {
            !c.is_control() && !matches!(c, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
        .take(REDACT_MAX)
        .collect::<String>()
        .trim()
        .to_owned()
}

fn cut(text: &str, max: usize) -> String {
    text.chars().take(max).collect()
}

fn clean(text: &str, max: usize) -> String {
    cut(&redact::line(&flat(text)), max)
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
