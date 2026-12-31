use std::collections::HashMap;
use std::collections::hash_map::Entry as Slot;
use std::ops::Range;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use anyhow::Result;
use journal::Entry;
use journal::categories::{INDEX_FIELDS, source};
use journal::patterns::{Part, Patterns, Template, TemplateId, new_since};
use journal::reader::{Fields, Filter, Seek};

use super::index::bucket_of;
use super::{Bucket, Chosen, Of, Pattern, Stop, open_journal, plain};
use crate::data::changes::{self, Change, Kind, PackageChange};
use crate::data::startup::clean;

pub const BARS: usize = 24;
pub const WARNING: u8 = 4;
const PUBLISH_EVERY: Duration = Duration::from_millis(250);
const CHUNK: u32 = 4096;
const CHECK_EVERY: u64 = 256;
const TEXT_LIMIT: usize = 64 * 1024;
/// The newest warnings before the time asked about; an older one is not compared with.
const EARLIER_MAX: u64 = 200_000;
const DAY_US: u64 = 86_400 * 1_000_000;
const UPDATES_US: u64 = 90 * DAY_US;
const RUN_GAP_US: u64 = 10 * 60 * 1_000_000;
const SEPARATOR: &str = r"\s+";
const WORD: &str = r"\S+";
const WORDS: &str = r".*";
const STACK_FRAME: &str = r"(\?\s+)?\S+\+0x";
const GAP: &str = r"[\s\S]+";
const NUMBERS: &str = r"\S+(\s+\S*\d\S*)*";
const STARTS: &str = r"^\s*";
const ENDS: &str = r"\s*(\n|$)";
/// As much as the example is sure to hold.
const PATTERN_WORDS: usize = 20;
/// How the parts of a [`Group::pattern`] read, in the order to look for them.
pub const READS: [(&str, &str); 8] = [
    (STARTS, ""),
    (ENDS, ""),
    (NUMBERS, "…"),
    (STACK_FRAME, "…+0x"),
    (GAP, " … "),
    (SEPARATOR, " "),
    (WORD, "…"),
    (WORDS, "…"),
];

/// Messages that differ only in their numbers, names and paths.
#[derive(Debug, Clone, PartialEq)]
pub struct Group {
    pub text: String,
    /// What stands in `text` for the parts that differ.
    pub marks: Vec<Range<usize>>,
    pub source: String,
    /// Their identifier, which is what a filter calls a source, where they all have the same.
    pub from: Option<String>,
    pub example: String,
    /// The lowest priority number among them.
    pub worst: u8,
    pub count: u64,
    pub first_us: u64,
    pub last_us: u64,
    pub bars: [Bucket; BARS],
}

impl Group {
    fn of(t: &Template, seen: Option<&Seen>) -> Group {
        let (mut text, mut marks) = (String::new(), vec![]);
        for part in t.parts() {
            match part {
                Part::Text(s) => text += s,
                Part::Mark(m) => {
                    marks.push(text.len()..text.len() + m.len());
                    text += m;
                }
            }
        }
        Group {
            text,
            marks,
            source: clean(&t.source),
            from: seen.and_then(|s| s.from.clone()),
            example: plain(&t.example),
            worst: t.by_priority.iter().position(|n| *n > 0).unwrap_or(7) as u8,
            count: t.count,
            first_us: t.first_us,
            last_us: t.last_us,
            bars: seen.map(|s| s.bars).unwrap_or_default(),
        }
    }

    fn merge(&mut self, more: Group) {
        if self.from != more.from {
            self.from = None;
        }
        self.worst = self.worst.min(more.worst);
        self.count += more.count;
        self.first_us = self.first_us.min(more.first_us);
        self.last_us = self.last_us.max(more.last_us);
        for (bar, more) in self.bars.iter_mut().zip(&more.bars) {
            bar.merge(more);
        }
    }

    /// The filter that finds these messages in the list.
    pub fn pattern(&self) -> String {
        // A number can be a whole date, more can follow the last mark, and a trace is known by its first line and last.
        let ways = [
            (SEPARATOR, NUMBERS, false),
            (SEPARATOR, NUMBERS, true),
            (SEPARATOR, WORDS, true),
            (GAP, WORDS, true),
        ];
        let mut regexes = ways
            .map(|(separator, number, open)| self.regex(separator, number, open))
            .into_iter();
        let finds = |regex: &String| Pattern::new(regex, false).is_ok_and(|p| p.matches(&self.example));
        let regex = regexes
            .find(finds)
            .unwrap_or_else(|| self.regex(SEPARATOR, NUMBERS, true));
        format!("/{}/", regex.replace('/', r"\/"))
    }

    fn regex(&self, separator: &str, number: &str, open: bool) -> String {
        let mut out = String::from(STARTS);
        let (mut start, mut words) = (0, 0);
        while start < self.text.len() {
            words += 1;
            if words > PATTERN_WORDS {
                return out;
            }
            let end = self.word_end(start);
            if start > 0 {
                out += separator;
            }
            let mut at = start;
            for m in self.marks.iter().filter(|m| start <= m.start && m.end <= end) {
                out += &regex::escape(&self.text[at..m.start]);
                out += match &self.text[m.clone()] {
                    "‹text›" | "‹name›" => WORDS,
                    "‹stack frame›" => STACK_FRAME,
                    "‹…›" if open && end == self.text.len() => WORDS,
                    "‹#›" | "‹…›" if m.len() == end - start => number,
                    _ => WORD,
                };
                at = m.end;
            }
            out += &regex::escape(&self.text[at..end]);
            start = end + 1;
        }
        let ends_open = self.text.ends_with("‹…›") && open || self.text.ends_with("‹stack frame›");
        if !ends_open {
            out += ENDS;
        }
        out
    }

    fn word_end(&self, from: usize) -> usize {
        let space = |at: &usize| !self.marks.iter().any(|m| m.contains(at));
        let mut spaces = self.text[from..].match_indices(' ').map(|(i, _)| from + i);
        spaces.find(space).unwrap_or(self.text.len())
    }
}

#[derive(Debug, Default)]
pub struct Groups {
    pub list: Vec<Group>,
    /// Messages of more kinds than are told apart.
    pub rest: u64,
    pub messages: u64,
    /// Those that left the journal after the list was read.
    pub gone: u64,
    pub oldest_us: u64,
}

struct Seen {
    from: Option<String>,
    bars: [Bucket; BARS],
}

struct Grouping {
    patterns: Patterns,
    seen: HashMap<TemplateId, Seen>,
    across: (u64, u64),
    messages: u64,
    gone: u64,
    oldest_us: u64,
}

impl Grouping {
    fn new(across: (u64, u64)) -> Grouping {
        Grouping {
            patterns: Patterns::default(),
            seen: HashMap::new(),
            across,
            messages: 0,
            gone: 0,
            oldest_us: across.1,
        }
    }

    fn add(&mut self, source: &str, priority: u8, e: &Entry) {
        let id = self
            .patterns
            .add(source, e.get("MESSAGE_ID"), e.message(), priority, e.t_us);
        self.messages += 1;
        self.oldest_us = self.oldest_us.min(e.t_us);
        let from = e.get("SYSLOG_IDENTIFIER");
        let seen = self.seen.entry(id).or_insert_with(|| Seen {
            from: from.map(str::to_string),
            bars: Default::default(),
        });
        seen.from.take_if(|s| Some(s.as_str()) != from);
        if let Some(b) = bucket_of(e.t_us, self.across.0, self.across.1, BARS) {
            seen.bars[b].add(priority);
        }
    }

    fn groups(&self, only: Option<&[TemplateId]>) -> Groups {
        let is_rest = |id: TemplateId| id == TemplateId::EVERYTHING_ELSE;
        let shown = |id: &TemplateId| !is_rest(*id) && only.is_none_or(|only| only.contains(id));
        let mut list: Vec<Group> = vec![];
        let mut places: HashMap<(String, String), usize> = HashMap::new();
        for (id, t) in self.patterns.iter().filter(|(id, _)| shown(id)) {
            let group = Group::of(t, self.seen.get(&id));
            // Two that came to read the same are one to whoever looks at them.
            match places.entry((group.source.clone(), group.text.clone())) {
                Slot::Occupied(at) => list[*at.get()].merge(group),
                Slot::Vacant(at) => {
                    at.insert(list.len());
                    list.push(group);
                }
            }
        }
        Groups {
            list,
            rest: self.rest(|t| t.count),
            messages: self.messages,
            gone: self.gone,
            oldest_us: self.oldest_us,
        }
    }

    fn rest(&self, of: impl Fn(&Template) -> u64) -> u64 {
        let mut last = self
            .patterns
            .iter()
            .filter(|(id, _)| *id == TemplateId::EVERYTHING_ELSE);
        last.next().map_or(0, |(_, t)| of(t))
    }
}

/// What is known of a reading while it goes on, and the way to stop it.
#[derive(Default)]
pub struct Progress {
    pub stop: Stop,
    done: AtomicU64,
    earlier: AtomicBool,
    so_far: Mutex<Option<Arc<Groups>>>,
}

impl Progress {
    pub fn done(&self) -> u64 {
        self.done.load(Ordering::Relaxed)
    }

    /// Whether it has come to what was before.
    pub fn is_earlier(&self) -> bool {
        self.earlier.load(Ordering::Relaxed)
    }

    pub fn so_far(&self) -> Option<Arc<Groups>> {
        self.so_far.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }
}

/// The rows of an index in parts, the newest first.
pub fn newest_first(len: u32) -> Vec<Range<u32>> {
    let parts = len.div_ceil(CHUNK);
    (0..parts)
        .rev()
        .map(|i| i * CHUNK..(i * CHUNK + CHUNK).min(len))
        .collect()
}

fn grouped(chosen: &Chosen, across: (u64, u64), p: &Progress, publish: bool) -> Result<Grouping> {
    let mut out = Grouping::new(across);
    let mut last = Instant::now();
    chosen.read(false, &p.stop, |read| {
        match &read.of {
            Of::Entry(e) => out.add(&read.source, read.row.priority, e),
            Of::Gone => out.gone += 1,
            Of::Package(_) => {}
        }
        let done = p.done.fetch_add(1, Ordering::Relaxed);
        if publish && done.is_multiple_of(CHECK_EVERY) && last.elapsed() >= PUBLISH_EVERY {
            *p.so_far.lock().unwrap_or_else(PoisonError::into_inner) = Some(Arc::new(out.groups(None)));
            last = Instant::now();
        }
        Ok(())
    })?;
    Ok(out)
}

/// Stops early, with what was read by then, once `p.stop` is set.
pub fn read(chosen: &Chosen, across: (u64, u64), p: &Progress) -> Result<Groups> {
    Ok(grouped(chosen, across, p, true)?.groups(None))
}

struct Earlier {
    patterns: Patterns,
    entries: u64,
    from_us: u64,
    /// It goes back to where the journal starts.
    whole: bool,
}

/// `None` where the journal has nothing from before `us`.
fn earlier(us: u64, p: &Progress) -> Result<Option<Earlier>> {
    let mut j = open_journal()?;
    j.set_data_threshold(TEXT_LIMIT)?;
    j.seek(Seek::Head)?;
    let Some(start) = j.next(Fields::Only(&["PRIORITY"]))?.filter(|e| e.t_us < us) else {
        return Ok(None);
    };
    j.set_filter(&Filter::default().any((0..=WARNING).map(|n| ("PRIORITY", n.to_string()))))?;
    j.seek(Seek::Realtime(us))?;
    let mut out = Earlier {
        patterns: Patterns::default(),
        entries: 0,
        from_us: start.t_us,
        whole: true,
    };
    while let Some(e) = j.previous(Fields::Only(INDEX_FIELDS))? {
        if e.t_us >= us {
            continue;
        }
        if out.entries == EARLIER_MAX || p.stop.is_set() {
            out.whole = false;
            break;
        }
        out.patterns
            .add(source(&e), e.get("MESSAGE_ID"), e.message(), e.priority(), e.t_us);
        out.entries += 1;
        out.from_us = if out.entries == EARLIER_MAX {
            e.t_us
        } else {
            out.from_us
        };
        p.done.store(out.entries, Ordering::Relaxed);
    }
    Ok(Some(out))
}

/// The warnings and errors of kinds that were not there before.
#[derive(Debug, Default)]
pub struct New {
    pub groups: Groups,
    pub earlier: u64,
    pub earlier_from_us: u64,
    pub to_journal_start: bool,
    /// Some kinds could not be told apart, so there may be more that are new.
    pub incomplete: bool,
    /// Every package change from a week before to the end.
    pub updates: Vec<Update>,
}

/// `None` where the journal has nothing from before `across`. `chosen` has to leave out all but warnings and errors.
pub fn read_new(chosen: &Chosen, across: (u64, u64), p: &Progress) -> Result<Option<New>> {
    let now = grouped(chosen, across, p, false)?;
    p.done.store(0, Ordering::Relaxed);
    p.earlier.store(true, Ordering::Relaxed);
    let Some(before) = earlier(across.0, p)? else {
        return Ok(None);
    };
    let mut new = compared(&now, before);
    if !new.groups.list.is_empty() {
        new.updates = updates(across.0.saturating_sub(7 * DAY_US), across.1);
    }
    Ok(Some(new))
}

fn compared(now: &Grouping, before: Earlier) -> New {
    let ids = new_since(&now.patterns, &before.patterns);
    let lost = |p: &Patterns| p.iter().any(|(id, _)| id == TemplateId::EVERYTHING_ELSE);
    New {
        groups: now.groups(Some(&ids)),
        earlier: before.entries,
        earlier_from_us: before.from_us,
        to_journal_start: before.whole,
        incomplete: lost(&before.patterns) || now.rest(Template::warnings) > 0,
        updates: vec![],
    }
}

/// Packages changed together.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Update {
    pub from_us: u64,
    pub what: String,
    pub more: usize,
    pub upgrade: bool,
}

impl Update {
    pub fn says(&self) -> String {
        match self.more {
            0 => self.what.clone(),
            1 => format!("{}, and 1 more package changed", self.what),
            n => format!("{}, and {n} more packages changed", self.what),
        }
    }
}

fn together(mut changes: Vec<Change>) -> Vec<Update> {
    let upgraded = |c: &Change| {
        let kinds = [PackageChange::Upgraded, PackageChange::InstalledOrUpgraded];
        kinds.map(Kind::Package).contains(&c.kind)
    };
    // What the system stands on names an update better than the first package in the alphabet.
    changes.sort_by_key(|c| (c.when.from_us, c.role.is_none(), !upgraded(c)));
    changes
        .chunk_by(|a, b| a.when == b.when)
        .map(|c| Update {
            from_us: c[0].when.from_us,
            what: c[0].says(),
            more: c.len() - 1,
            upgrade: c.iter().any(upgraded),
        })
        .collect()
}

fn updates(from_us: u64, to_us: u64) -> Vec<Update> {
    #[cfg(debug_assertions)]
    if let Some(demo) = super::demo::get() {
        return demo_updates(&demo.dir, from_us, to_us);
    }
    #[cfg(test)]
    if super::fake::installed() {
        return vec![];
    }
    together(changes::load_packages(from_us, to_us, &AtomicBool::new(false)).changes)
}

#[cfg(debug_assertions)]
fn demo_updates(dir: &std::path::Path, from_us: u64, to_us: u64) -> Vec<Update> {
    let all = journal::packages::read_history_in(dir, from_us, &jiff::tz::TimeZone::system());
    let update = |t: journal::packages::Transaction| {
        let first = t.changes.first()?;
        let what = match (&first.old, &first.new) {
            (Some(old), Some(new)) => format!("{} was updated from {old} to {new}", first.name),
            (None, Some(new)) => format!("{} {new} was installed", first.name),
            _ => format!("{} was removed", first.name),
        };
        Some(Update {
            from_us: t.start_us,
            what,
            more: t.changes.len() - 1,
            upgrade: true,
        })
    };
    all.into_iter()
        .filter(|t| t.start_us <= to_us)
        .filter_map(update)
        .collect()
}

/// One update can be many transactions: packages built one after another, or a second package manager.
fn last_run(updates: &[Update]) -> Option<u64> {
    let mut upgrades = updates.iter().rev().filter(|u| u.upgrade).map(|u| u.from_us);
    let last = upgrades.next()?;
    let near = upgrades.scan(last, |at, us| {
        let near = at.saturating_sub(us) <= RUN_GAP_US;
        *at = us;
        near.then_some(us)
    });
    Some(near.last().unwrap_or(last))
}

/// When packages were last updated, and what may have been missed where nothing is found.
pub fn last_update(now_us: u64) -> Result<u64, String> {
    let from = now_us.saturating_sub(UPDATES_US);
    if let Some(us) = last_run(&updates(from, now_us)) {
        return Ok(us);
    }
    let checked = changes::load_packages(from, now_us, &AtomicBool::new(false)).checked;
    let unread = checked.into_iter().filter_map(|c| c.unread);
    let nothing = format!("No package update was found in the last {} days", UPDATES_US / DAY_US);
    Err([nothing].into_iter().chain(unread).collect::<Vec<_>>().join(". "))
}

#[cfg(test)]
mod tests {
    use super::super::{Query, Scan, Scope, fake, now_us, only};
    use super::*;

    const SECOND: u64 = 1_000_000;

    fn grouping(messages: &[(&str, u8, &str)]) -> Grouping {
        let mut out = Grouping::new((0, messages.len() as u64 * SECOND));
        for (i, (source, priority, message)) in messages.iter().enumerate() {
            let e = fake::entry(i as u64 * SECOND, *priority, source, message, &[]);
            out.add(source, *priority, &e);
        }
        out
    }

    fn before(messages: &[(&str, u8, &str)]) -> Earlier {
        Earlier {
            patterns: grouping(messages).patterns,
            entries: messages.len() as u64,
            from_us: 0,
            whole: true,
        }
    }

    /// Names without a digit, which would make them one kind.
    fn word(mut n: usize) -> String {
        let mut out = String::from("x");
        for _ in 0..4 {
            out.push(char::from(b'a' + (n % 26) as u8));
            n /= 26;
        }
        out
    }

    #[test]
    fn opening_a_group_finds_its_messages_and_none_of_the_others() {
        let kinds = [
            vec![
                "usb 1-2: device descriptor read/64, error -71",
                "usb 3-1: device descriptor read/8, error -110",
            ],
            vec![
                "\u{1b}[33mWARN\u{1b}[0m Unable to open file:///home/a/x.png",
                "\u{1b}[33mWARN\u{1b}[0m Unable to open file:///home/b/c/y.png",
            ],
            vec![
                "job done at 2026-12-31 13:05:01 by \"root\" (a+b) [x]",
                "job done at 2026-12-30 03:15:41 by \"root\" (a+b) [x]",
            ],
            vec![
                "Stopping: 3 jobs left\n  in the queue",
                "Stopping: 14 jobs left\n  in the queue",
            ],
            vec!["Reloaded"],
        ];
        let all: Vec<(&str, u8, &str)> = kinds.iter().flatten().map(|m| ("app", 6, *m)).collect();
        let groups = grouping(&all).groups(None);
        assert_eq!(groups.list.len(), kinds.len(), "{:?}", groups.list);
        for (group, kind) in groups.list.iter().zip(&kinds) {
            let written = group.pattern();
            let query = Query::parse(&written, 0, &jiff::tz::TimeZone::UTC);
            assert_eq!(query.problems, [], "{written}");
            for (.., message) in &all {
                let found = query.only.patterns[0].matches(&plain(message));
                assert_eq!(found, kind.contains(message), "{written} for {message:?}");
            }
        }
    }

    #[test]
    fn what_is_not_told_apart_is_still_counted() {
        let words: Vec<String> = (0..6_000).map(|n| format!("{} was started", word(n))).collect();
        let all: Vec<(&str, u8, &str)> = words.iter().map(|w| ("app", 6, w.as_str())).collect();
        let groups = grouping(&all).groups(None);
        assert!(groups.rest > 0, "more kinds than are kept");
        let listed: u64 = groups.list.iter().map(|g| g.count).sum();
        assert_eq!(listed + groups.rest, 6_000, "no message goes missing without a word");
    }

    #[test]
    fn only_kinds_of_warnings_that_were_not_there_before_are_new() {
        let earlier = [("db", 4, "slow query took 12 ms")];
        let now = [
            ("db", 4, "slow query took 900 ms"),
            ("db", 3, "disk sda is full"),
            ("web", 4, "slow query took 7 ms"),
        ];
        let new = compared(&grouping(&now), before(&earlier));
        let names: Vec<_> = new.groups.list.iter().map(|g| (&*g.source, &*g.text)).collect();
        assert_eq!(
            names,
            [("db", "disk sda is full"), ("web", "slow query took ‹#› ms")],
            "another kind and one from elsewhere are new, another number is not"
        );
        assert_eq!(new.groups.list[0].first_us, SECOND);
        assert!(!new.incomplete);
    }

    #[test]
    fn a_list_that_may_lack_what_the_earlier_time_lost_says_so() {
        let words: Vec<String> = (0..6_000).map(|n| format!("{} has failed", word(n))).collect();
        let earlier: Vec<(&str, u8, &str)> = words.iter().map(|w| ("app", 4, w.as_str())).collect();
        let new = compared(&grouping(&[earlier[5_999]]), before(&earlier));
        assert!(
            new.groups.list.is_empty(),
            "it was there, though not told apart from others"
        );
        assert!(new.incomplete, "so nobody can say that this is all");
    }

    #[test]
    fn an_update_begins_with_the_first_of_its_transactions() {
        const MINUTE: u64 = 60 * SECOND;
        let at = |minutes: u64, upgrade| Update {
            from_us: minutes * MINUTE,
            what: String::new(),
            more: 0,
            upgrade,
        };
        let updates = [at(0, true), at(60, true), at(65, true), at(72, true), at(90, false)];
        assert_eq!(last_run(&updates), Some(60 * MINUTE), "a removal is no update");
        assert_eq!(last_run(&updates[4..]), None);
    }

    #[test]
    fn the_newest_parts_come_first_and_no_row_is_left_out() {
        for len in [0, 1, CHUNK, CHUNK * 2 + 7] {
            let mut parts = newest_first(len);
            assert!(parts.first().is_none_or(|p| p.end == len));
            parts.reverse();
            assert_eq!(
                parts.into_iter().flatten().collect::<Vec<_>>(),
                (0..len).collect::<Vec<_>>()
            );
        }
    }

    #[test]
    #[ignore = "reads this machine's journal; run with --release and --nocapture"]
    fn measure_groups_and_their_filters_on_the_local_journal() {
        let now = now_us();
        for days in [1, 7, 60] {
            let from = now - days * DAY_US;
            let scan = Scan::start(Scope::range(from, now));
            while scan.state().is_running() {
                std::thread::sleep(Duration::from_millis(10));
            }
            let len = scan.index().len() as u32;
            let chosen = |text: &str, ids| Chosen {
                scan: scan.clone(),
                query: Query::parse(text, now, &jiff::tz::TimeZone::UTC),
                hits: None,
                ids,
            };
            let at = Instant::now();
            let groups = read(&chosen("", newest_first(len)), (from, now), &Progress::default()).unwrap();
            println!(
                "{days} days: {len} rows scanned in {:?}, {} groups of {} messages in {:?}, {} else, {} gone",
                scan.elapsed(),
                groups.list.len(),
                groups.messages,
                at.elapsed(),
                groups.rest,
                groups.gone
            );
            let at = Instant::now();
            let p = Progress::default();
            let new = read_new(&chosen("prio:warning", newest_first(len)), (from, now), &p).unwrap();
            let new = new.map(|n| {
                (
                    n.groups.list.len(),
                    n.groups.messages,
                    n.earlier,
                    n.to_journal_start,
                    n.incomplete,
                )
            });
            println!(
                "  new (groups, of, before, whole, incomplete): {new:?} in {:?}",
                at.elapsed()
            );
            let mut slow: HashMap<u64, u64> = HashMap::new();
            let at = Instant::now();
            chosen("prio:warning", newest_first(len))
                .read(false, &Stop::default(), |r| {
                    *slow.entry(u64::from(matches!(r.of, Of::Gone))).or_default() += 1;
                    Ok(())
                })
                .unwrap();
            println!("  warnings alone {slow:?} in {:?}", at.elapsed());
            if days != 1 {
                continue;
            }
            let mut messages = vec![];
            chosen("", only(0..len))
                .read(false, &Stop::default(), |r| {
                    if let Of::Entry(e) = &r.of {
                        messages.push((e.get("SYSLOG_IDENTIFIER").map(str::to_string), plain(e.message())));
                    }
                    Ok(())
                })
                .unwrap();
            let (mut exact, mut off) = (0, vec![]);
            for g in &groups.list {
                let written = g.pattern();
                let p = Pattern::new(&written[1..written.len() - 1], false).unwrap();
                let found = messages
                    .iter()
                    .filter(|(s, m)| (g.from.is_none() || g.from == *s) && p.matches(m))
                    .count() as u64;
                if found == g.count {
                    exact += 1;
                } else {
                    off.push((found, g.count, g.source.clone(), g.text.clone(), written));
                }
            }
            println!("  {exact} filters find exactly their group, {} do not:", off.len());
            off.sort_by_key(|(a, b, ..)| std::cmp::Reverse(a.abs_diff(*b)));
            for (found, count, source, text, written) in off.iter().take(40) {
                let clip = |s: &str| s.chars().take(110).collect::<String>();
                println!(
                    "  {found} for {count} {source}: {}\n        {}",
                    clip(text),
                    clip(written)
                );
            }
        }
    }
}
