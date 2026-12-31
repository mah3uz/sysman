mod store;
#[cfg(test)]
mod tests;

use std::collections::HashSet;
use std::hash::{BuildHasher, RandomState};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Deserializer, Serialize};

use crate::agent::message::{masked, plain};
use crate::cases::title_of;
use crate::cause::Thing;
use crate::prefs::prefs;

pub use crate::folder::Broken;
#[cfg(any(test, feature = "test-support"))]
pub use store::INSTEAD;
pub use store::{All, Head, count_and_size, list, path, read, remove, remove_all, rename, save, search, tidy};

pub const COUNT_MAX: usize = 500;
/// Of all talks together, in bytes.
pub const ALL_MAX: u64 = 20_000_000;
pub const FILE_MAX: usize = 1_000_000;
pub const TEXT_MAX: usize = 100_000;
/// Since the last question or line.
pub const DAYS_MAX: u64 = 30;
const LEFT_OUT: &str = "\n… (the rest was too long to keep)";
// Leaves room for the name, so that a new one never costs a line.
const ASKS_MAX: usize = FILE_MAX - 4000;
const VERSION: u32 = 1;
const KEPT: &str = "ask.history";
const KEY_BEGIN: &str = "-----BEGIN ";
const KEY_END: &str = "-----END ";

/// Whether what is asked is kept for later.
pub fn on() -> bool {
    prefs().lock().ok().and_then(|p| p.get(KEPT)).unwrap_or(true)
}

pub fn set_on(on: bool) {
    if let Ok(mut p) = prefs().lock() {
        p.set(KEPT, &on);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[must_use]
pub enum Saved {
    Kept,
    /// Nothing was written, since no history is wanted.
    Off,
    /// It was removed after it was saved or read. Nothing was written.
    Gone,
    /// Another program saved it since. Nothing was written: read it again and add what is new.
    Changed,
}

/// How often the talk was saved, 0 before the first time. A copy counts along, so it can be saved on another thread.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(from = "u64", into = "u64")]
struct Revision(Arc<AtomicU64>);

impl Revision {
    fn get(&self) -> u64 {
        self.0.load(Ordering::Relaxed)
    }
}

impl From<u64> for Revision {
    fn from(n: u64) -> Self {
        Self(Arc::new(n.into()))
    }
}

impl From<Revision> for u64 {
    fn from(revision: Revision) -> Self {
        revision.get()
    }
}

impl PartialEq for Revision {
    fn eq(&self, other: &Self) -> bool {
        self.get() == other.get()
    }
}

/// Questions that were asked one after the other, with what was answered.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Talk {
    version: u32,
    revision: Revision,
    #[serde(skip)]
    id: String,
    /// The user's own title. Only [`rename`] changes it.
    name: Option<String>,
    pub started_us: u64,
    last_us: u64,
    /// The file was full, so the end is missing.
    #[serde(default)]
    pub cut: bool,
    pub asks: Vec<Ask>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Ask {
    pub said: String,
    pub at_us: u64,
    /// How to ask the same again, where that is possible.
    #[serde(deserialize_with = "known")]
    pub about: Option<About>,
    pub title: Option<String>,
    pub parts: Vec<Part>,
    pub talk: Vec<Line>,
    /// The name of the one that was asked.
    pub assistant: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Part {
    pub title: String,
    pub lines: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Line {
    #[serde(deserialize_with = "known")]
    pub by: By,
    pub text: String,
    pub at_us: u64,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum By {
    User,
    Assistant,
    Sysman,
    /// Somebody that only a newer sysman knows.
    #[default]
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum About {
    /// What was said, as words.
    Words,
    Changes,
    Thing {
        thing: Thing,
        at_us: Option<u64>,
    },
    Moment(u64),
}

/// What a newer sysman wrote here must not take the whole talk away.
fn known<'de, D: Deserializer<'de>, T: serde::de::DeserializeOwned + Default>(from: D) -> Result<T, D::Error> {
    let value = serde_json::Value::deserialize(from)?;
    Ok(serde_json::from_value(value).unwrap_or_default())
}

impl Talk {
    /// Nothing is written before [`save`].
    pub fn new(now_us: u64) -> Self {
        Self {
            version: VERSION,
            revision: Revision::default(),
            id: id(now_us, RandomState::new().hash_one(now_us)),
            name: None,
            started_us: now_us,
            last_us: now_us,
            cut: false,
            asks: vec![],
        }
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    /// What stands in the list: the user's own title, else the first question.
    pub fn title(&self) -> String {
        let first = self.asks.first().map(|a| a.said.as_str());
        title_of(self.name.as_deref().or(first).unwrap_or_default())
    }

    fn last_us(&self) -> u64 {
        let asks = self.asks.iter().flat_map(|a| {
            let lines = a.talk.iter().map(|l| l.at_us);
            lines.chain([a.at_us])
        });
        asks.chain([self.last_us]).max().unwrap_or_default()
    }

    fn each_text(&mut self, f: &mut impl FnMut(&mut String)) {
        self.name.iter_mut().for_each(&mut *f);
        for ask in &mut self.asks {
            f(&mut ask.said);
            ask.title.iter_mut().for_each(&mut *f);
            for part in &mut ask.parts {
                f(&mut part.title);
                part.lines.iter_mut().for_each(&mut *f);
            }
            ask.talk.iter_mut().for_each(|line| f(&mut line.text));
            ask.assistant.iter_mut().for_each(&mut *f);
        }
    }

    /// A text that stands in the file already stays as it is there.
    fn hide(&mut self, there: &HashSet<String>) {
        for ask in &mut self.asks {
            for part in &mut ask.parts {
                // of a key or a long command with each line on its own, none looks like one
                let goes_on = |l: &String| l.contains(KEY_BEGIN) || l.contains(KEY_END) || l.trim_end().ends_with('\\');
                if part.lines.iter().any(goes_on) && !part.lines.iter().all(|l| there.contains(l)) {
                    let whole = hidden(&part.lines.join("\n"));
                    part.lines = whole.lines().map(str::to_owned).collect();
                }
            }
            ask.about.take_if(|about| tells(about));
        }
        self.each_text(&mut |text| {
            if !there.contains(text) {
                *text = short(hidden(text));
            }
        });
    }

    /// Keeps the beginning, as much as one file holds.
    fn fit(&mut self) {
        let mut room = ASKS_MAX;
        let asks = std::mem::take(&mut self.asks);
        self.cut |= fill(asks, &mut self.asks, &mut room).is_none();
    }
}

/// `None` where something had to be left out.
fn fill(asks: Vec<Ask>, into: &mut Vec<Ask>, room: &mut usize) -> Option<()> {
    for mut ask in asks {
        let parts = std::mem::take(&mut ask.parts);
        let talk = std::mem::take(&mut ask.talk);
        take(room, &ask)?;
        into.push(ask);
        let ask = into.last_mut()?;
        for mut part in parts {
            let lines = std::mem::take(&mut part.lines);
            take(room, &part)?;
            ask.parts.push(part);
            let part = ask.parts.last_mut()?;
            for line in lines {
                take(room, &line)?;
                part.lines.push(line);
            }
        }
        for line in talk {
            take(room, &line)?;
            ask.talk.push(line);
        }
    }
    Some(())
}

fn take(room: &mut usize, what: &impl Serialize) -> Option<()> {
    let comma = 1;
    let size = serde_json::to_string(what).ok()?.len() + comma;
    *room = room.checked_sub(size)?;
    Some(())
}

fn id(started_us: u64, random: u64) -> String {
    format!("{started_us}-{random:016x}")
}

/// When the talk of this id began; `None` when it is not one of ours.
fn began(given: &str) -> Option<u64> {
    let (at, random) = given.split_once('-')?;
    let at = at.parse().ok()?;
    (given == id(at, u64::from_str_radix(random, 16).ok()?)).then_some(at)
}

fn tells(about: &About) -> bool {
    let About::Thing { thing, .. } = about else {
        return false;
    };
    match thing {
        Thing::Unit { name, .. } | Thing::Program(name) | Thing::Device(name) | Thing::Mount(name) => {
            hidden(name) != *name
        }
        Thing::Computer | Thing::Process { .. } => false,
    }
}

fn short(mut text: String) -> String {
    if text.len() > TEXT_MAX {
        text.truncate(text.floor_char_boundary(TEXT_MAX - LEFT_OUT.len()));
        text.push_str(LEFT_OUT);
    }
    text
}

/// The whole text without its secrets, its line breaks kept.
fn hidden(text: &str) -> String {
    // a command that goes on in the next line is one line to the masking
    let mut text = plain(text).replace("\\\n", "\r\r");
    if ends_a_key(&text) {
        text = format!("{KEY_BEGIN}PRIVATE KEY-----\n{text}");
    }
    let lines: Vec<String> = masked(&text).split('\n').map(behind_marks).collect();
    lines.join("\n").replace("\r\r", "\\\n").replace('\r', "\n")
}

/// Whether this is the second half of a key.
fn ends_a_key(text: &str) -> bool {
    let mut ends = text.match_indices(KEY_END).map(|(at, _)| at);
    let end = ends.find(|at| {
        let title = &text[at + KEY_END.len()..];
        redact::begins_key(&format!("{KEY_BEGIN}{}", &title[..title.floor_char_boundary(60)]))
    });
    end.is_some_and(|at| !redact::begins_key(&text[..at]))
}

/// A program is only known where a command begins, which is also behind a prompt, a list mark or `Run:`.
fn behind_marks(line: &str) -> String {
    let mut line = line.to_owned();
    for mark in ["", ":", "=", "$ ", "# "] {
        let Some(at) = line.find(mark) else { continue };
        let rest = &line[at + mark.len()..];
        let command = rest.trim_start_matches(|c: char| !c.is_alphabetic() && !"/~\"'`".contains(c));
        let start = line.len() - command.len();
        let command = redact::line(command);
        line.truncate(start);
        line.push_str(&command);
    }
    line
}
