use gpui::App;
use std::cmp::Ordering;
use std::path::{Path, PathBuf};

use gpui::{AnyElement, Context, IntoElement, ParentElement, Styled, div};
use gpui_kit_assets::IconName;
use jiff::Timestamp;
use jiff::tz::TimeZone;

use super::super::inspector::length;
use super::super::list::{Owner, YOUR_ACCOUNT};
use crate::charts::trend::clock;
use crate::data::cron::{self, Bad, Job, Started, When};
use crate::data::desktop::{Program, Who};
use crate::data::startup::clean;
use crate::data::timers::{Outcome, Timer};
use crate::data::units::Id;
use crate::data::why::unescape;
use crate::screens::processes::Icons;
use crate::screens::processes::wall_clock;
use crate::ui::theme::{rem_px, theme};
use crate::ui::widgets::app_icon::{RowLooks, card, no_app_icon};
use crate::ui::widgets::mark::ToneColour as _;
use crate::ui::widgets::mark::{Tone, badge_said, status};
use crate::ui::widgets::table::{self, number, text};
use crate::ui::widgets::text::exact;

const WEEK_S: f64 = 6. * 86_400.;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Key {
    Timer(Id),
    /// Line 0 is the whole file.
    Line(PathBuf, usize),
}

#[derive(Debug, Clone, PartialEq)]
pub enum Item {
    Timer(Timer),
    Job(Job),
    Bad(Bad),
    Skipped(PathBuf, &'static str),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    pub key: Key,
    pub item: Item,
    /// Soonest first. systemd tells only a timer's first.
    pub next: Vec<u64>,
    /// Oldest first. systemd keeps only a timer's last.
    pub starts: Vec<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Status {
    #[default]
    Any,
    Failed,
    Overdue,
    Never,
    Off,
}

impl Status {
    pub const ALL: [Status; 5] = [Self::Any, Self::Failed, Self::Overdue, Self::Never, Self::Off];

    pub fn label(self) -> &'static str {
        match self {
            Self::Any => "All",
            Self::Failed => "Failed",
            Self::Overdue => "Overdue",
            Self::Never => "Never runs",
            Self::Off => "Switched off",
        }
    }

    pub fn icon(self) -> IconName {
        match self {
            Self::Any => IconName::List,
            Self::Failed => IconName::CircleX,
            Self::Overdue => IconName::Clock,
            Self::Never => IconName::TriangleAlert,
            Self::Off => IconName::CircleSlash,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Kind {
    #[default]
    Any,
    Timers,
    Cron,
    Folders,
    Anacron,
}

impl Kind {
    pub const ALL: [Kind; 5] = [Self::Any, Self::Timers, Self::Cron, Self::Folders, Self::Anacron];

    pub fn label(self) -> &'static str {
        match self {
            Self::Any => "All kinds",
            Self::Timers => "Timers",
            Self::Cron => "Cron jobs",
            Self::Folders => "Folder scripts",
            Self::Anacron => "Anacron jobs",
        }
    }

    pub fn icon(self) -> IconName {
        match self {
            Self::Any => IconName::List,
            Self::Timers => IconName::Timer,
            Self::Cron => IconName::Calendar,
            Self::Folders => IconName::Folder,
            Self::Anacron => IconName::RefreshCw,
        }
    }

    fn of(file: &Path) -> Self {
        let folder = file.parent().and_then(Path::file_name).unwrap_or_default();
        match folder.to_string_lossy().strip_prefix("cron.") {
            Some(period) if period != "d" => Self::Folders,
            _ if file.ends_with("anacrontab") => Self::Anacron,
            _ => Self::Cron,
        }
    }
}

/// A line of a crontab as it may be shown: people write passwords into them.
pub fn shown(line: &str) -> String {
    clean(&journal::redact::line(line))
}

/// Some passwords are known only by the program before them, and in a line that makes no sense it may be any word.
fn shown_anywhere(line: &str) -> String {
    let mut line = line.to_owned();
    let mut at = 0;
    while at < line.len() {
        let rest = journal::redact::line(&line[at..]);
        line.replace_range(at.., &rest);
        at += rest.find(char::is_whitespace).map_or(rest.len(), |i| i + 1);
        at = line.ceil_char_boundary(at);
    }
    clean(&line)
}

/// The program without its folder, which would leave no room for what it is asked to do.
fn short(command: &str) -> String {
    let command = &shown(command);
    let (program, rest) = command.split_once(' ').unwrap_or((command, ""));
    let program = match program.rsplit_once('/') {
        Some((folder, name)) if !folder.contains(['=', '"', '\'']) && !name.is_empty() => name,
        _ => program,
    };
    format!("{program} {rest}").trim().to_owned()
}

pub fn sentence_case(text: &str) -> String {
    let mut chars = text.chars();
    chars
        .next()
        .map_or_else(String::new, |c| c.to_uppercase().chain(chars).collect())
}

impl Row {
    /// The unit or the program that runs, where it is one.
    pub fn who(&self) -> Option<Who<'_>> {
        match &self.item {
            Item::Timer(t) if t.unit.is_empty() => Some(Who::Unit(&t.name)),
            Item::Timer(t) => Some(Who::Unit(&t.unit)),
            Item::Job(j) => Program::run_by(&j.command).map(Who::Program),
            _ => None,
        }
    }

    pub fn timer(timer: Timer) -> Self {
        let run = timer.run.as_ref().and_then(|r| r.start_us);
        Self {
            key: Key::Timer(Id {
                name: timer.name.clone(),
                user: timer.user,
            }),
            next: timer.next_us.filter(|_| timer.active).into_iter().collect(),
            starts: run.max(timer.last_us).into_iter().collect(),
            item: Item::Timer(timer),
        }
    }

    pub fn job(job: Job, started: &[Started], now_us: u64, tz: &TimeZone) -> Self {
        let now = Timestamp::from_microsecond(now_us as i64).unwrap_or(Timestamp::MAX);
        let next = job.runs(tz, now);
        Self {
            key: Key::Line(job.file.clone(), job.line),
            next: next
                .iter()
                .filter_map(|z| u64::try_from(z.timestamp().as_microsecond()).ok())
                .collect(),
            starts: started
                .iter()
                .filter(|s| job.is(&s.user, &s.command))
                .map(|s| s.t_us)
                .collect(),
            item: Item::Job(job),
        }
    }

    fn file(key: Key, item: Item) -> Self {
        Self {
            key,
            item,
            next: Vec::new(),
            starts: Vec::new(),
        }
    }

    pub fn user(&self) -> bool {
        match (&self.item, &self.key) {
            (Item::Timer(t), _) => t.user,
            (_, Key::Line(file, _)) => !file.is_absolute(),
            _ => false,
        }
    }

    pub fn kind(&self) -> Kind {
        match (&self.item, &self.key) {
            (Item::Job(j), _) if matches!(j.when, When::Anacron { .. }) => Kind::Anacron,
            (_, Key::Line(file, _)) => Kind::of(file),
            _ => Kind::Timers,
        }
    }

    pub fn name(&self) -> String {
        let file = |f: &Path| clean(&f.file_name().unwrap_or(f.as_os_str()).to_string_lossy());
        match &self.item {
            Item::Timer(t) => unescape(t.name.strip_suffix(".timer").unwrap_or(&t.name)),
            Item::Job(j) => match &j.name {
                Some(name) => clean(name),
                None => short(&j.command),
            },
            Item::Bad(b) => format!("Line {} of {}", b.line, file(&b.file)),
            Item::Skipped(f, _) => file(f),
        }
    }

    pub fn description(&self) -> String {
        match &self.item {
            Item::Timer(t) => clean(&t.description),
            Item::Job(Job { file, .. }) | Item::Bad(Bad { file, .. }) | Item::Skipped(file, _) => {
                if file.is_absolute() {
                    clean(&file.to_string_lossy())
                } else {
                    "Your own crontab".into()
                }
            }
        }
    }

    pub fn schedules(&self) -> Vec<(Option<String>, String)> {
        match &self.item {
            Item::Timer(t) => t
                .schedule
                .iter()
                .map(|s| (s.words.clone(), s.original.clone()))
                .collect(),
            Item::Job(j) => {
                let words = j.words().map(|w| match &j.zone {
                    Some(zone) => format!("{w} ({} time)", clean(zone)),
                    None => w,
                });
                let name = j.name.as_ref().map(|n| format!(" {n}")).unwrap_or_default();
                vec![(words, clean(&format!("{}{name}", j.original)))]
            }
            _ => Vec::new(),
        }
    }

    fn words(&self) -> String {
        let each = self
            .schedules()
            .into_iter()
            .map(|(words, original)| words.unwrap_or(original));
        sentence_case(&each.collect::<Vec<_>>().join("; "))
    }

    fn original(&self) -> String {
        let each = self.schedules().into_iter().map(|(_, original)| original);
        each.collect::<Vec<_>>().join("; ")
    }

    pub fn last(&self) -> Option<u64> {
        self.starts.last().copied()
    }

    pub fn took(&self) -> Option<u64> {
        match &self.item {
            Item::Timer(t) => t.run.as_ref()?.took_us,
            _ => None,
        }
    }

    pub fn word(&self) -> (Tone, &'static str) {
        match &self.item {
            Item::Timer(t) if t.failed => (Tone::Bad, "Failed"),
            Item::Timer(t) if t.overdue => (Tone::Warning, "Overdue"),
            Item::Timer(t) => match t.run.as_ref().map(|r| &r.outcome) {
                Some(Outcome::Running) => (Tone::Good, "Running"),
                _ if t.unit.is_empty() && t.unread.is_some() => (Tone::Warning, "Not read"),
                _ if t.file_state.starts_with("masked") => (Tone::Quiet, "Masked"),
                _ if !t.active => (Tone::Quiet, "Off"),
                Some(Outcome::Succeeded) => (Tone::Good, "Succeeded"),
                _ => (Tone::Quiet, "Waiting"),
            },
            Item::Job(j) if matches!(j.when, When::Cron(_)) && self.next.is_empty() => (Tone::Warning, "Never due"),
            Item::Job(_) => (Tone::Quiet, "No result"),
            Item::Bad(_) => (Tone::Warning, "Bad line"),
            Item::Skipped(..) => (Tone::Warning, "Skipped"),
        }
    }

    pub fn status(&self) -> Status {
        match (self.word().1, &self.item) {
            ("Failed", _) => Status::Failed,
            ("Overdue", _) => Status::Overdue,
            ("Never due" | "Bad line" | "Skipped", _) => Status::Never,
            (_, Item::Timer(t)) if !t.active => Status::Off,
            _ => Status::Any,
        }
    }

    pub fn rank(&self) -> u8 {
        match self.status() {
            Status::Failed => 0,
            Status::Overdue => 1,
            Status::Never => 2,
            Status::Any => 3,
            Status::Off => 4,
        }
    }

    pub(super) fn why_blank(&self, col: Col) -> &'static str {
        match (&self.item, col) {
            (_, Col::Description) => "It has no description",
            (Item::Bad(_), _) => "This line could not be read",
            (Item::Skipped(..), _) => "This file is skipped",
            (Item::Timer(t), Col::Next) if !t.active => "The timer is off",
            (Item::Timer(_), Col::Next) => "No next run is set",
            (Item::Job(j), Col::Next) => match j.when {
                When::Reboot => "It runs when the computer starts",
                When::Anacron { .. } => "Anacron sets no fixed time",
                When::Folder(_) => "Its folder has no time of its own",
                When::Cron(_) => "It is never due",
            },
            (Item::Timer(_), Col::Last) => "No run is on record",
            (Item::Job(_), Col::Last) => "No run of it was found in the log",
            (Item::Job(_), Col::Took) => "How long a cron job runs is not recorded",
            _ => "Not known",
        }
    }

    pub fn command(&self) -> Option<String> {
        match &self.item {
            Item::Job(j) => Some(shown(&j.command)),
            Item::Bad(b) => Some(shown_anywhere(&b.text)),
            _ => None,
        }
    }
}

pub fn rows(timers: Vec<Timer>, table: cron::Table, started: &[Started], now_us: u64, tz: &TimeZone) -> Vec<Row> {
    let bad = table
        .bad
        .into_iter()
        .map(|b| Row::file(Key::Line(b.file.clone(), b.line), Item::Bad(b)));
    // editors and packages leave the other kinds behind on every machine
    let skipped = table.ignored.into_iter().filter(|(_, why)| !why.ends_with("file"));
    let skipped = skipped.map(|(file, why)| Row::file(Key::Line(file.clone(), 0), Item::Skipped(file, why)));
    let jobs = table.jobs.into_iter().map(|j| Row::job(j, started, now_us, tz));
    let mut rows: Vec<Row> = timers
        .into_iter()
        .map(Row::timer)
        .chain(jobs)
        .chain(bad)
        .chain(skipped)
        .collect();
    rows.sort_by_cached_key(|r| {
        let next = r.next.first().copied().unwrap_or(u64::MAX);
        (
            r.rank(),
            r.word().1 != "Running",
            next,
            r.name().to_lowercase(),
            r.user(),
        )
    });
    rows
}

/// The time alone when it is today, with the weekday when it is close enough for that to be clear.
pub fn near(us: u64, now: f64) -> String {
    let at = us as f64 / 1e6;
    let pattern = match (at - now).abs() {
        _ if clock(at, "%F") == clock(now, "%F") => "%H:%M",
        away if away < WEEK_S => "%a %H:%M",
        _ => "%b %-d",
    };
    clock(at, pattern)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Col {
    State,
    Name,
    Schedule,
    Original,
    Next,
    Last,
    Took,
    Description,
}

impl Col {
    const ALL: [Col; 8] = [
        Self::State,
        Self::Name,
        Self::Schedule,
        Self::Original,
        Self::Next,
        Self::Last,
        Self::Took,
        Self::Description,
    ];
    /// The first to stay when there is no room for all.
    const NEEDED: [Col; 8] = [
        Self::State,
        Self::Name,
        Self::Next,
        Self::Last,
        Self::Schedule,
        Self::Original,
        Self::Took,
        Self::Description,
    ];

    /// `room` in pixels at the standard text size.
    pub fn fitting(room: f32) -> Vec<Col> {
        table::fitting(&Self::ALL, &Self::NEEDED, 2, room)
    }
}

impl table::Col for Col {
    fn key(self) -> &'static str {
        match self {
            Self::State => "state",
            Self::Name => "name",
            Self::Schedule => "schedule",
            Self::Original => "original",
            Self::Next => "next",
            Self::Last => "last",
            Self::Took => "took",
            Self::Description => "description",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::State => "State",
            Self::Name => "Name",
            Self::Schedule => "Schedule",
            Self::Original => "Written as",
            Self::Next => "Next run",
            Self::Last => "Last run",
            Self::Took => "Took",
            Self::Description => "Description",
        }
    }

    fn width(self) -> f32 {
        match self {
            Self::State => 106.,
            Self::Name => 160.,
            Self::Schedule => 184.,
            Self::Original => 150.,
            Self::Next | Self::Last => 92.,
            Self::Took => 80.,
            Self::Description => 180.,
        }
    }

    fn share(self) -> f32 {
        match self {
            Self::Name => 1.6,
            Self::Description => 1.,
            Self::Schedule => 1.2,
            Self::Original => 0.8,
            _ => 0.,
        }
    }

    fn numeric(self) -> bool {
        matches!(self, Self::Next | Self::Last | Self::Took)
    }

    fn leads(self) -> bool {
        self == Self::State
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Filter {
    pub status: Status,
    pub kind: Kind,
    pub owner: Owner,
    pub query: String,
}

impl Filter {
    fn takes_text(&self, r: &Row) -> bool {
        let query = self.query.trim().to_lowercase();
        let has = |text: &str| text.to_lowercase().contains(&query);
        query.is_empty()
            || has(&r.name())
            || has(&r.description())
            || has(&r.words())
            || has(&r.original())
            || r.command().is_some_and(|c| has(&c))
    }

    pub fn takes(&self, r: &Row) -> bool {
        self.owner.takes(r.user())
            && (self.kind == Kind::Any || self.kind == r.kind())
            && (self.status == Status::Any || self.status == r.status())
            && self.takes_text(r)
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Counts {
    pub status: [usize; 5],
    pub kind: [usize; 5],
    pub owner: [usize; 3],
}

pub struct ScheduleRows {
    pub looks: RowLooks<usize>,
    pub all: Vec<Row>,
    pub filter: Filter,
    pub selected: Option<Key>,
    pub sort: (Col, bool),
    pub shown: Vec<usize>,
    pub counts: Counts,
}

impl ScheduleRows {
    pub fn new(filter: Filter, selected: Option<Key>) -> Self {
        Self {
            looks: RowLooks::default(),
            all: Vec::new(),
            filter,
            selected,
            sort: (Col::State, false),
            shown: Vec::new(),
            counts: Counts::default(),
        }
    }

    pub fn rebuild(&mut self) {
        self.looks = RowLooks::default();
        let mut shown: Vec<usize> = (0..self.all.len())
            .filter(|i| self.filter.takes(&self.all[*i]))
            .collect();
        let (col, descending) = self.sort;
        if self.sort != (Col::State, false) {
            shown.sort_by(|a, b| {
                let by = compare(&self.all[*a], &self.all[*b], col);
                if descending { by.reverse() } else { by }
            });
        }
        self.shown = shown;
        self.counts = count(&self.all, &self.filter);
    }

    pub fn row(&self, row: usize) -> Option<&Row> {
        self.all.get(*self.shown.get(row)?)
    }

    pub fn get(&self, key: &Key) -> Option<&Row> {
        self.all.iter().find(|r| r.key == *key)
    }

    pub fn row_of(&self, key: &Key) -> Option<usize> {
        self.shown.iter().position(|i| self.all[*i].key == *key)
    }
}

fn compare(a: &Row, b: &Row, col: Col) -> Ordering {
    match col {
        Col::State => a.rank().cmp(&b.rank()).then_with(|| a.word().1.cmp(b.word().1)),
        Col::Name => a.name().to_lowercase().cmp(&b.name().to_lowercase()),
        Col::Schedule => a.words().cmp(&b.words()),
        Col::Original => a.original().cmp(&b.original()),
        Col::Next => a.next.first().cmp(&b.next.first()),
        Col::Last => a.last().cmp(&b.last()),
        Col::Took => a.took().cmp(&b.took()),
        Col::Description => a.description().to_lowercase().cmp(&b.description().to_lowercase()),
    }
}

/// Each group counts what clicking it would list, the search left aside.
fn count(rows: &[Row], filter: &Filter) -> Counts {
    let filter = Filter {
        query: String::new(),
        ..filter.clone()
    };
    let of = |f: Filter| rows.iter().filter(|r| f.takes(r)).count();
    Counts {
        status: Status::ALL.map(|status| {
            of(Filter {
                status,
                ..filter.clone()
            })
        }),
        kind: Kind::ALL.map(|kind| of(Filter { kind, ..filter.clone() })),
        owner: Owner::ALL.map(|owner| {
            of(Filter {
                owner,
                ..filter.clone()
            })
        }),
    }
}

const ICON: f32 = 18.;

impl table::Rows for ScheduleRows {
    type Col = Col;
    type Key = Key;

    fn count(&self) -> usize {
        self.shown.len()
    }

    fn key(&self, row: usize) -> Option<Key> {
        self.row(row).map(|r| r.key.clone())
    }

    fn selected(&self) -> Option<Key> {
        self.selected.clone()
    }

    fn select(&mut self, key: Option<Key>) {
        self.selected = key;
    }

    fn sort(&self) -> (Col, bool) {
        self.sort
    }

    fn set_sort(&mut self, sort: (Col, bool)) {
        self.sort = sort;
        self.rebuild();
    }

    fn name(&self, row: usize, _: &App) -> String {
        let Some(r) = self.row(row) else {
            return String::new();
        };
        let mut said = format!("{}, {}", r.name(), r.word().1.to_lowercase());
        let words = r.words();
        if !words.is_empty() {
            said = format!("{said}, {words}");
        }
        if let Some(&us) = r.next.first() {
            said = format!("{said}, next {}", near(us, wall_clock()));
        }
        if let Some(us) = r.last() {
            said = format!("{said}, last ran {}", near(us, wall_clock()));
        }
        said
    }

    fn cell(&self, row: usize, col: Col, cx: &mut Context<table::State<Self>>) -> AnyElement {
        let Some(r) = self.row(row) else {
            return div().into_any_element();
        };
        let t = theme(cx);
        let (tone, word) = r.word();
        let absent = || table::absent_because(row, col, r.why_blank(col), cx);
        let worded = |said: String| match said.is_empty() {
            true => absent(),
            false => text(said, t.text_secondary),
        };
        match col {
            Col::State => {
                let colour = match tone {
                    Tone::Bad | Tone::Warning => tone.colour(t),
                    Tone::Quiet => t.text_secondary,
                    _ => t.text,
                };
                status(tone.colour(t), word)
                    .text_color(t.ink(colour))
                    .into_any_element()
            }
            Col::Name => div()
                .flex()
                .flex_row()
                .items_center()
                .gap(rem_px(6.))
                .min_w_0()
                .child(match r.who() {
                    Some(who) => card(self.looks.of(row, who, &Icons::index(cx)), r.kind().icon(), ICON),
                    None => no_app_icon(r.kind().icon(), ICON),
                })
                .child(div().min_w_0().truncate().child(r.name()))
                .children(
                    r.user()
                        .then(|| badge_said("user", YOUR_ACCOUNT, t.text_secondary, cx).flex_shrink_0()),
                )
                .into_any_element(),
            Col::Schedule => worded(r.words()),
            Col::Original => match r.original() {
                original if original.is_empty() => absent(),
                original => table::cut(exact(cx).w_full().text_color(t.text_secondary), original).into_any_element(),
            },
            Col::Next => match r.next.first() {
                Some(us) if r.status() == Status::Overdue => {
                    let due = div().text_color(t.ink(tone.colour(t))).child(near(*us, wall_clock()));
                    div().w_full().flex().justify_end().child(due).into_any_element()
                }
                Some(us) => number(near(*us, wall_clock()), cx),
                None => absent(),
            },
            Col::Last => r.last().map_or_else(absent, |us| number(near(us, wall_clock()), cx)),
            Col::Took => r.took().map_or_else(absent, |us| number(length(us), cx)),
            Col::Description => worded(r.description()),
        }
    }

    fn empty(&self) -> &'static str {
        "Nothing scheduled"
    }
}
