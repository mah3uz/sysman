use std::cmp::Ordering;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::mpsc::TryRecvError;
use std::time::SystemTime;

use gpui_kit_assets::IconName;
use jiff::{ToSpan, Zoned};

use super::table::{Col, order_of};
use crate::charts::format::{plural, thousands};
use crate::data::find_files::{self, Cross, EntryKind, Hit, Order, Skipped, Why, shown};
use crate::data::find_text::{self, Shown};
use crate::screens::disk::entered;

const WORDS: usize = 40;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum What {
    Files,
    Text,
}

pub const SIZES: [(u64, &str); 5] = [
    (0, "Any size"),
    (1 << 20, "Over 1 MB"),
    (10 << 20, "Over 10 MB"),
    (100 << 20, "Over 100 MB"),
    (1 << 30, "Over 1 GB"),
];

pub const KINDS: [(Option<EntryKind>, &str); 4] = [
    (None, "Files and folders"),
    (Some(EntryKind::File), "Only files"),
    (Some(EntryKind::Folder), "Only folders"),
    (Some(EntryKind::Link), "Only links"),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Changed {
    AnyTime,
    Today,
    Week,
    Month,
    NotHalfYear,
    NotYear,
    NotTwoYears,
}

impl Changed {
    pub const ALL: [Changed; 7] = [
        Self::AnyTime,
        Self::Today,
        Self::Week,
        Self::Month,
        Self::NotHalfYear,
        Self::NotYear,
        Self::NotTwoYears,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::AnyTime => "Changed any time",
            Self::Today => "Changed today",
            Self::Week => "Changed in the last 7 days",
            Self::Month => "Changed in the last 30 days",
            Self::NotHalfYear => "Not changed for 6 months",
            Self::NotYear => "Not changed for a year",
            Self::NotTwoYears => "Not changed for 2 years",
        }
    }

    pub fn bounds(self, now: &Zoned) -> (Option<SystemTime>, Option<SystemTime>) {
        let at = |z: Result<Zoned, jiff::Error>| z.ok().map(|z| SystemTime::from(z.timestamp()));
        match self {
            Self::AnyTime => (None, None),
            Self::Today => (at(now.start_of_day()), None),
            Self::Week => (at(now.checked_sub(7.days())), None),
            Self::Month => (at(now.checked_sub(30.days())), None),
            Self::NotHalfYear => (None, at(now.checked_sub(6.months()))),
            Self::NotYear => (None, at(now.checked_sub(1.year()))),
            Self::NotTwoYears => (None, at(now.checked_sub(2.years()))),
        }
    }
}

/// What is asked, as the fields and menus have it.
#[derive(Debug, Clone, PartialEq)]
pub struct Form {
    pub what: What,
    pub folder: String,
    /// What a chooser or another screen gave; `folder` shows it, but may have lost bytes that are not text.
    pub picked: Option<PathBuf>,
    pub name: String,
    pub text: String,
    /// The names of the files whose text is searched.
    pub inside: String,
    pub size: u64,
    pub changed: Changed,
    pub owner: Option<u32>,
    pub kind: Option<EntryKind>,
    pub cross: Cross,
    pub hidden: bool,
    pub case: bool,
    pub regex: bool,
}

pub enum Asked {
    Files(find_files::Query),
    Text(find_text::Query),
}

impl Form {
    pub fn of(folder: PathBuf) -> Self {
        Self {
            what: What::Files,
            folder: shown(&folder),
            picked: Some(folder),
            name: String::new(),
            text: String::new(),
            inside: String::new(),
            size: 0,
            changed: Changed::AnyTime,
            owner: None,
            kind: None,
            cross: Cross::None,
            hidden: true,
            case: false,
            regex: false,
        }
    }

    pub fn filtered(&self) -> bool {
        self.size > 0 || self.changed != Changed::AnyTime || self.owner.is_some() || self.kind.is_some()
    }

    pub fn asks(&self) -> bool {
        match self.what {
            What::Files => !self.name.is_empty() || self.filtered(),
            What::Text => !self.text.is_empty(),
        }
    }

    pub fn clear_filters(&mut self) {
        (self.size, self.changed, self.owner, self.kind) = (0, Changed::AnyTime, None, None);
    }

    pub fn options(&self) -> usize {
        let text = self.what == What::Text;
        let on = [
            self.cross != Cross::None,
            !self.hidden,
            text && self.case,
            text && self.regex,
        ];
        on.into_iter().filter(|on| *on).count()
    }

    /// `None` while nothing is asked.
    pub fn asked(&self, order: Order, now: &Zoned) -> Result<Option<Asked>, &'static str> {
        if !self.asks() {
            return Ok(None);
        }
        let start = entered(&self.folder, self.picked.as_ref())?;
        Ok(Some(match self.what {
            What::Files => {
                let (changed_after, changed_before) = self.changed.bounds(now);
                Asked::Files(find_files::Query {
                    name: self.name.clone(),
                    min_size: (self.size > 0).then_some(self.size),
                    changed_after,
                    changed_before,
                    owner: self.owner,
                    kind: self.kind,
                    hidden: self.hidden,
                    cross: self.cross,
                    order,
                    ..find_files::Query::new(start)
                })
            }
            What::Text => Asked::Text(find_text::Query {
                regex: self.regex,
                case_sensitive: self.case,
                name: self.inside.clone(),
                hidden: self.hidden,
                cross: self.cross,
                ..find_text::Query::new(start, self.text.clone())
            }),
        }))
    }
}

impl Asked {
    pub fn command(&self) -> String {
        match self {
            Self::Files(query) => query.command(),
            Self::Text(query) => query.command(),
        }
    }
}

/// A search to begin with while nothing is asked.
pub struct Start {
    pub icon: IconName,
    pub title: &'static str,
    pub detail: &'static str,
    pub size: u64,
    pub changed: Changed,
    pub sort: Col,
}

pub const STARTS: [Start; 3] = [
    Start {
        icon: IconName::Archive,
        title: "Large files not changed for a year",
        detail: "Over 100 MB, the largest first",
        size: 100 << 20,
        changed: Changed::NotYear,
        sort: Col::Size,
    },
    Start {
        icon: IconName::HardDrive,
        title: "The largest files",
        detail: "Over 1 GB, the largest first",
        size: 1 << 30,
        changed: Changed::AnyTime,
        sort: Col::Size,
    },
    Start {
        icon: IconName::Clock,
        title: "Files changed today",
        detail: "Since midnight, the newest first",
        size: 0,
        changed: Changed::Today,
        sort: Col::Changed,
    },
];

/// A file with the lines that hold the text, each as it may be shown: a password is hidden in it already.
#[derive(Debug, PartialEq)]
pub struct Group {
    pub path: PathBuf,
    pub name: String,
    pub folder: String,
    pub lines: Vec<(u64, Shown)>,
    pub matches: u64,
}

impl From<find_text::File> for Group {
    fn from(file: find_text::File) -> Self {
        let line = |l: find_text::Line| (l.number, unindented(l.masked.unwrap_or(l.shown)));
        Self {
            name: shown(file.path.file_name().unwrap_or_default()),
            folder: folder_of(&file.path),
            lines: file.lines.into_iter().map(line).collect(),
            matches: file.matches,
            path: file.path,
        }
    }
}

fn unindented(line: Shown) -> Shown {
    let cut = line.text.len() - line.text.trim_start().len();
    let ranges = line.ranges.iter().filter(|r| r.end > cut);
    Shown {
        ranges: ranges.map(|r| r.start.saturating_sub(cut)..r.end - cut).collect(),
        text: line.text[cut..].to_string(),
    }
}

/// The folder something is in, with the home folder as `~`.
pub fn folder_of(path: &Path) -> String {
    brief(path.parent().unwrap_or(path))
}

pub fn brief(folder: &Path) -> String {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let below = home.filter(|h| h.is_absolute());
    match below.as_ref().and_then(|home| folder.strip_prefix(home).ok()) {
        Some(rest) if rest.as_os_str().is_empty() => "~".into(),
        Some(rest) => format!("~/{}", shown(rest)),
        None => shown(folder),
    }
}

/// A folder as a sentence names it.
pub fn place(folder: &Path) -> String {
    match brief(folder) {
        home if home == "~" => "your home folder".into(),
        other => other,
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Results {
    Files(Rc<Vec<Arc<Hit>>>),
    Text(Rc<Vec<Rc<Group>>>),
}

impl Results {
    pub fn len(&self) -> usize {
        match self {
            Self::Files(hits) => hits.len(),
            Self::Text(groups) => groups.len(),
        }
    }

    /// What is left without the files in `gone` and what was below them, with how many finds and files that took.
    pub fn without(&self, gone: &[PathBuf]) -> (Self, u64, u64) {
        let kept = |path: &Path| !gone.iter().any(|g| path.starts_with(g));
        match self {
            _ if gone.is_empty() => (self.clone(), 0, 0),
            Self::Files(hits) => {
                let left: Vec<_> = hits.iter().filter(|h| kept(&h.path)).cloned().collect();
                let less = (hits.len() - left.len()) as u64;
                (Self::Files(left.into()), less, less)
            }
            Self::Text(groups) => {
                let (left, out): (Vec<_>, Vec<_>) = groups.iter().cloned().partition(|g| kept(&g.path));
                let lines = out.iter().map(|g| g.matches).sum();
                (Self::Text(left.into()), lines, out.len() as u64)
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Row {
    File(usize),
    Line(usize, usize),
    /// Lines of the file that are counted and not listed.
    More(usize, u64),
}

pub fn rows(groups: &[Rc<Group>]) -> Vec<Row> {
    let of = |(i, g): (usize, &Rc<Group>)| {
        let more = g.matches.saturating_sub(g.lines.len() as u64);
        let lines = (0..g.lines.len()).map(move |line| Row::Line(i, line));
        let more = (more > 0).then_some(Row::More(i, more));
        [Row::File(i)].into_iter().chain(lines).chain(more)
    };
    groups.iter().enumerate().flat_map(of).collect()
}

/// Something that was not looked at, and where.
#[derive(Debug, Clone, PartialEq)]
pub struct Note {
    pub line: String,
    pub places: Vec<String>,
    /// How many more there are than `places` names.
    pub more: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    Looking,
    Stopped,
    Done,
}

/// What a search has said so far, apart from what it found.
#[derive(Debug, Clone, PartialEq)]
pub struct Answer {
    pub what: What,
    pub folder: PathBuf,
    /// The text searched for.
    pub words: String,
    pub order: Order,
    pub stage: Stage,
    pub looked: u64,
    /// Files and folders, or lines.
    pub found: u64,
    /// Files that hold those lines.
    pub files: u64,
    pub limited: bool,
    pub notes: Vec<Note>,
    pub error: Option<String>,
    /// Unix seconds.
    pub at: i64,
}

impl Answer {
    fn of(asked: &Asked, at: i64) -> Self {
        let (what, folder, words, order) = match asked {
            Asked::Files(q) => (What::Files, &q.start, "", q.order),
            Asked::Text(q) => (What::Text, &q.start, q.text.as_str(), Order::Name),
        };
        let mut words: String = shown(words);
        if let Some((cut, _)) = words.char_indices().nth(WORDS) {
            words.truncate(cut);
            words.push('…');
        }
        Self {
            what,
            folder: folder.clone(),
            words,
            order,
            stage: Stage::Looking,
            looked: 0,
            found: 0,
            files: 0,
            limited: false,
            notes: Vec::new(),
            error: None,
            at,
        }
    }

    /// The last line of a list that has `listed` finds in `files` files, `removed` of them since taken away.
    pub fn said(&self, listed: u64, files: u64, removed: (u64, u64)) -> String {
        let count = |n: u64| thousands(n as i64);
        let (found, of_files) = (
            self.found - removed.0.min(self.found),
            self.files - removed.1.min(self.files),
        );
        let place = place(&self.folder);
        let what = match self.what {
            What::Files if self.limited => {
                let which = match self.order {
                    Order::Newest => "newest",
                    Order::Largest => "largest",
                    Order::Name => "first by name",
                };
                format!(
                    "Limit reached: the {} {which} of {} are listed",
                    count(listed),
                    count(found)
                )
            }
            What::Files => format!("{} found in {place}", count(found)),
            What::Text if self.limited && self.stage != Stage::Looking => {
                let some = if files < of_files {
                    format!("{} of ", count(files))
                } else {
                    String::new()
                };
                format!(
                    "Limit reached: {} of {} with “{}” are listed, from {some}{}",
                    count(listed),
                    plural(found as usize, "line", "lines"),
                    self.words,
                    plural(of_files as usize, "file", "files"),
                )
            }
            What::Text => {
                let lines = plural(found as usize, "line", "lines");
                let files = plural(of_files.max(files) as usize, "file", "files");
                format!("{lines} with “{}” in {files} in {place}", self.words)
            }
        };
        match self.stage {
            Stage::Looking => format!("{what} so far, {} looked at", count(self.looked)),
            Stage::Stopped => format!("Stopped early: {what}"),
            Stage::Done => what,
        }
    }
}

enum Search {
    Files(find_files::Search),
    Text(find_text::Search, Vec<Rc<Group>>),
}

/// A running search. Dropping it stops it.
pub struct Run(Search);

impl Run {
    pub fn start(asked: Asked, at: i64) -> (Answer, Option<Self>) {
        let mut answer = Answer::of(&asked, at);
        let run = match asked {
            Asked::Files(query) => Some(Self(Search::Files(find_files::start(query)))),
            Asked::Text(query) => match find_text::start(query) {
                Ok(search) => Some(Self(Search::Text(search, Vec::new()))),
                Err(error) => {
                    answer.stage = Stage::Done;
                    answer.error = Some(error);
                    None
                }
            },
        };
        (answer, run)
    }

    pub fn cancel(&self) {
        match &self.0 {
            Search::Files(search) => search.cancel(),
            Search::Text(search, _) => search.cancel(),
        }
    }

    /// Takes what has come since, and gives all that was found when that is more than before.
    pub fn poll(&mut self, answer: &mut Answer) -> Option<Results> {
        match &mut self.0 {
            Search::Files(search) => {
                let mut newest = None;
                loop {
                    match search.events.try_recv() {
                        Ok(find_files::Event::Update { looked, results }) => {
                            (answer.looked, answer.found) = (looked.files + looked.folders, looked.found);
                            newest = results.or(newest);
                        }
                        Ok(find_files::Event::Done { results, summary }) => {
                            files_done(answer, summary);
                            newest = Some(results);
                            break;
                        }
                        Err(TryRecvError::Empty) => break,
                        Err(TryRecvError::Disconnected) => {
                            broke_off(answer);
                            break;
                        }
                    }
                }
                newest.map(|hits| Results::Files(hits.into()))
            }
            Search::Text(search, groups) => {
                let before = groups.len();
                loop {
                    match search.events.try_recv() {
                        Ok(find_text::Event::Found(file)) => {
                            answer.found += file.matches;
                            answer.files += 1;
                            groups.push(Rc::new(file.into()));
                        }
                        Ok(find_text::Event::Progress(looked)) => answer.looked = looked.files,
                        Ok(find_text::Event::Done(summary)) => {
                            text_done(answer, summary);
                            break;
                        }
                        Err(TryRecvError::Empty) => break,
                        Err(TryRecvError::Disconnected) => {
                            broke_off(answer);
                            break;
                        }
                    }
                }
                (groups.len() > before).then(|| {
                    groups.sort_by(|a, b| a.path.cmp(&b.path));
                    Results::Text(groups.clone().into())
                })
            }
        }
    }
}

fn broke_off(answer: &mut Answer) {
    answer.stage = Stage::Stopped;
}

fn ended(cancelled: bool) -> Stage {
    if cancelled { Stage::Stopped } else { Stage::Done }
}

fn plain(error: String) -> String {
    match error.split_once(" (os error") {
        Some((text, _)) => text.to_owned(),
        None => error,
    }
}

fn files_done(answer: &mut Answer, summary: find_files::Summary) {
    answer.stage = ended(summary.cancelled);
    answer.looked = summary.looked.files + summary.looked.folders;
    answer.found = summary.looked.found;
    answer.limited = summary.limited;
    answer.error = summary.error.map(plain);
    answer.notes = unreadable(summary.unreadable, &summary.examples).into_iter().collect();
    answer.notes.extend(left_out(&summary.skipped));
}

fn text_done(answer: &mut Answer, summary: find_text::Summary) {
    answer.stage = ended(summary.cancelled);
    answer.looked = summary.looked.files;
    answer.found = summary.looked.matches;
    answer.files = summary.matched_files;
    answer.limited = summary.limited;
    answer.error = summary.error.map(plain);
    answer.notes = unreadable(summary.unreadable, &summary.examples).into_iter().collect();
    answer.notes.extend(left_out(&summary.skipped));
    let large = find_text::MAX_FILE_SIZE >> 20;
    let counted = [
        (summary.binary, "holds no text", "hold no text"),
        (
            summary.packed,
            "is packed in a way that is not read",
            "are packed in a way that is not read",
        ),
        (
            summary.cut,
            "was searched only in part, being very large",
            "were searched only in part, being very large",
        ),
    ];
    let line = |n: u64, one: &str, many: &str| {
        let which = if n == 1 { one } else { many };
        Note {
            line: format!("{} {which}", plural(n as usize, "file", "files")),
            places: Vec::new(),
            more: 0,
        }
    };
    if summary.too_large > 0 {
        let (one, many) = (
            format!("is larger than {large} MB"),
            format!("are larger than {large} MB"),
        );
        answer.notes.push(line(summary.too_large, &one, &many));
    }
    let counted = counted.into_iter().filter(|(n, ..)| *n > 0);
    answer.notes.extend(counted.map(|(n, one, many)| line(n, one, many)));
}

fn unreadable(count: u64, examples: &[PathBuf]) -> Option<Note> {
    (count > 0).then(|| Note {
        line: format!(
            "{} could not be opened",
            plural(count as usize, "file or folder", "files or folders")
        ),
        places: examples.iter().map(|p| brief(p)).collect(),
        more: count.saturating_sub(examples.len() as u64),
    })
}

fn left_out(skipped: &[Skipped]) -> Vec<Note> {
    let of = |why: Why, one: &str, many: &str| {
        let places: Vec<String> = skipped
            .iter()
            .filter(|s| s.why == why)
            .map(|s| brief(&s.path))
            .collect();
        (!places.is_empty()).then(|| Note {
            line: format!("{} left out", plural(places.len(), one, many)),
            places,
            more: 0,
        })
    };
    [
        of(Why::OtherDisk, "other disk", "other disks"),
        of(Why::Network, "network share", "network shares"),
        of(
            Why::System,
            "folder of the system itself",
            "folders of the system itself",
        ),
    ]
    .into_iter()
    .flatten()
    .collect()
}

pub fn arrange(hits: &mut [Arc<Hit>], (col, descending): (Col, bool), people: &HashMap<u32, String>) {
    let by_name = |a: &Arc<Hit>, b: &Arc<Hit>| a.name().to_lowercase().cmp(&b.name().to_lowercase());
    match col {
        Col::Name => hits.sort_by_cached_key(|h| h.name().to_lowercase()),
        Col::Folder => hits.sort_by_cached_key(|h| folder_of(&h.path).to_lowercase()),
        Col::Size => hits.sort_by(|a, b| a.size.cmp(&b.size)),
        Col::Changed => hits.sort_by(|a, b| a.modified.cmp(&b.modified)),
        Col::Owner => hits.sort_by(|a, b| match people.get(&a.owner).cmp(&people.get(&b.owner)) {
            Ordering::Equal => a.owner.cmp(&b.owner).then_with(|| by_name(a, b)),
            other => other,
        }),
    }
    if descending {
        hits.reverse();
    }
}

/// Whether another order of the columns would list other files, as only the best by one order are kept.
pub fn asks_again(answer: &Answer, sort: (Col, bool)) -> bool {
    let partial = answer.limited || answer.stage == Stage::Looking;
    partial && answer.what == What::Files && order_of(sort.0).is_some_and(|order| order != answer.order)
}
