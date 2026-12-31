pub mod blocked;
#[cfg(debug_assertions)]
pub mod demo;
mod digest;
pub mod recorded;
pub mod sessions;

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use anyhow::Result;
use jiff::tz::TimeZone;
use journal::Entry;
use journal::categories::INDEX_FIELDS;
use journal::reader::{Fields, Filter, Journal, Seek};

use crate::data::connections::Network;
use crate::data::logs::{self, Moment, Scope, Span, now_us, time};

pub use digest::{Names, digest};

const LINES_MOST: u64 = 500_000;
const EVENTS_MOST: usize = 100_000;
const CHECK_EVERY: u64 = 256;
const FIELD_BYTES: usize = 16 * 1024;
/// systemd's "a unit was started", which is where `run0` leaves its command.
const UNIT_STARTED: &str = "39f53479d3a045ac8e11786248231fbf";
const SECOND: u64 = 1_000_000;

pub type Text = Arc<str>;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum Part {
    #[default]
    SignIns,
    Rights,
    Accounts,
    Blocked,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Field {
    User,
    From,
    How,
    Result,
    As,
    Command,
    Terminal,
    Through,
    Change,
    Group,
    By,
    /// The comment and fingerprint of an SSH key.
    Key,
    /// What stopped it: AppArmor, SELinux or the firewall.
    Guard,
    Program,
    /// The profile, the SELinux type or the firewall's log prefix.
    Rule,
    /// What it wanted, in words.
    Wanted,
    Operation,
    /// The SELinux type of what was wanted.
    Object,
    Mask,
    RuleFile,
    To,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Outcome {
    Allowed,
    Failed,
    Refused,
    Changed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Time {
    pub t_us: u64,
    pub n: u32,
    /// Wrong passwords just before it.
    pub wrong: u32,
}

/// Everything of one part whose values are the same. Its texts are safe to show: passwords are out of the commands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Group {
    pub part: Part,
    pub outcome: Outcome,
    pub network: Option<Network>,
    pub values: Vec<(Field, Text)>,
    /// Oldest first.
    pub times: Vec<Time>,
    /// Finds its lines in Logs, without the times.
    pub query: String,
    /// The newest of its lines, where the words are made from one.
    pub line: Option<Text>,
}

impl Group {
    pub fn get(&self, field: Field) -> Option<&Text> {
        self.values.iter().find(|(f, _)| *f == field).map(|(_, v)| v)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Book {
    pub groups: Vec<Group>,
    /// Programs whose sign-in lines say nothing this knows how to read, most lines first.
    pub unknown: Vec<(Text, u64)>,
    /// Commands root ran as another user on its own, which no person asked for.
    pub by_root: u64,
    pub lines: u64,
    pub from_us: u64,
    pub to_us: u64,
    /// The range begins before what was read: the journal is younger, or holds too much.
    pub short: Option<Short>,
    pub blocked: blocked::Looked,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Short {
    Younger,
    TooMany,
}

/// Lets go of the journal as soon as nobody waits for the answer.
#[derive(Default)]
pub struct Reading {
    stop: Arc<AtomicBool>,
    lines: Arc<AtomicU64>,
}

impl Drop for Reading {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

impl Reading {
    pub fn lines(&self) -> u64 {
        self.lines.load(Ordering::Relaxed)
    }

    /// Blocks until the journal is read; `None` once this `Reading` is dropped.
    pub fn job(&self, scope: Scope) -> impl FnOnce() -> Option<Result<Book, String>> + Send + 'static {
        let (stop, lines) = (self.stop.clone(), self.lines.clone());
        move || {
            let got = read(&scope, &stop, &lines).map_err(|e| format!("{e:#}"));
            (!stop.load(Ordering::Relaxed)).then_some(got)
        }
    }
}

fn sign_in_lines(scope: &Scope) -> Filter {
    let filter = match &scope.span {
        Span::Boot(id) => Filter::default().any([("_BOOT_ID", id.as_str())]),
        Span::Range { .. } => Filter::default(),
    };
    filter.any([
        ("SYSLOG_FACILITY", "4"),
        ("SYSLOG_FACILITY", "10"),
        ("_SYSTEMD_UNIT", "polkit.service"),
        ("MESSAGE_ID", UNIT_STARTED),
    ])
}

fn read(scope: &Scope, stop: &AtomicBool, lines: &AtomicU64) -> Result<Book> {
    #[cfg(debug_assertions)]
    if let Some(book) = demo::book(scope) {
        return Ok(book);
    }
    let mut j = logs::open_journal()?;
    j.set_data_threshold(FIELD_BYTES)?;
    let filter = sign_in_lines(scope);
    let (from, to) = match scope.span {
        Span::Range { from_us, to_us } => (from_us, to_us),
        Span::Boot(_) => (0, None),
    };
    // a boot starts where its first line is, whatever that line is about
    let whole = Filter(filter.0[..filter.0.len() - 1].to_vec());
    let oldest = first(&mut j, &whole)?;
    let names = Names::of_this_computer();
    let mut capped = false;
    let entries = newest_first(&mut j, &filter, to, INDEX_FIELDS, from, stop, lines, &mut capped)?;
    let mut book = digest(entries, &names, EVENTS_MOST)?;
    let too_many = capped || book.short == Some(Short::TooMany);
    (book.from_us, book.short) = reach(scope, book.from_us, too_many, oldest);
    book.to_us = to.unwrap_or_else(now_us);

    let mut capped = false;
    let theirs = blocked::filter(scope);
    let entries = newest_first(&mut j, &theirs, to, blocked::FIELDS, from, stop, lines, &mut capped)?;
    let (groups, mut looked) = blocked::digest(entries, Path::new("/"), EVENTS_MOST)?;
    let too_many = capped || looked.short == Some(Short::TooMany);
    (looked.from_us, looked.short) = reach(scope, looked.from_us, too_many, oldest);
    looked.guards = crate::data::checks::guards();
    book.groups.extend(groups);
    book.blocked = looked;
    Ok(book)
}

/// The entries of `filter` back to `from`; `capped` is set when there were more than are read at once.
#[allow(clippy::too_many_arguments)]
fn newest_first<'a>(
    j: &'a mut Journal,
    filter: &Filter,
    to: Option<u64>,
    fields: &'a [&'a str],
    from: u64,
    stop: &'a AtomicBool,
    lines: &'a AtomicU64,
    capped: &'a mut bool,
) -> Result<impl Iterator<Item = Result<Entry>> + 'a> {
    j.set_filter(filter)?;
    j.seek(to.map_or(Seek::Tail, Seek::Realtime))?;
    let before = lines.load(Ordering::Relaxed);
    let mut n = 0;
    Ok(std::iter::from_fn(move || {
        if n % CHECK_EVERY == 0 {
            lines.store(before + n, Ordering::Relaxed);
            if stop.load(Ordering::Relaxed) {
                return None;
            }
        }
        *capped = n == LINES_MOST;
        if *capped {
            return None;
        }
        n += 1;
        let entry = j.previous(Fields::Only(fields)).transpose()?;
        entry.as_ref().map_or(true, |e| e.t_us >= from).then_some(entry)
    }))
}

/// Where what is shown starts, and why that is later than what was asked for.
fn reach(scope: &Scope, reached: u64, too_many: bool, oldest: Option<u64>) -> (u64, Option<Short>) {
    let from = match scope.span {
        Span::Range { from_us, .. } => from_us,
        Span::Boot(_) => 0,
    };
    if too_many {
        return (reached, Some(Short::TooMany));
    }
    let start = oldest.map_or(from, |oldest| from.max(oldest));
    let younger = matches!(scope.span, Span::Range { .. } if from + SECOND < start);
    (start, younger.then_some(Short::Younger))
}

fn first(j: &mut Journal, filter: &Filter) -> Result<Option<u64>> {
    j.set_filter(filter)?;
    j.seek(Seek::Head)?;
    Ok(j.next(Fields::Only(&[]))?.map(|e: Entry| e.t_us))
}

/// `query` for the time from `first_us` to `last_us`, whole seconds and both ends included.
pub fn between(query: &str, first_us: u64, last_us: u64, tz: &TimeZone) -> String {
    let at = |us: u64| time::write(&Moment::at(us - us % SECOND), tz);
    let times = format!("since:{} until:{}", at(first_us), at(last_us + SECOND));
    [query, &times].join(" ").trim().to_owned()
}

#[cfg(test)]
pub(crate) mod tests;
