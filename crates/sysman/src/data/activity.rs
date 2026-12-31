mod connections;
mod events;
mod export;
mod hourly;
mod programs;
mod signins;
mod subject;
#[cfg(test)]
mod tests;
mod tree;

use std::collections::BTreeMap;
use std::path::Path;

use schema::activity::{Activity as Recording, Lost};
use schema::startup::clean;

use crate::data::conn_history::Problem;
use crate::data::desktop::{Program, Who};
use crate::data::history::History;
use crate::data::logs::{self, Stop};

pub use export::{Format, export};
pub use hourly::{Hour, PerHour, Suggestion, per_hour, subjects};
pub use tree::{Node, Tree, tree};

const US: i64 = 1_000_000;
const UNNAMED: &str = "Unnamed program";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Subject {
    User(u32),
    /// A path, or a name.
    Program(String),
    Process {
        pid: u32,
        /// Seconds, as the process history has it.
        start: i64,
    },
    Unit(String),
    Session(String),
    Everything,
}

#[derive(Debug, Clone, Copy)]
pub struct Limits {
    /// In one lane; with more than this the lane is counts per slice of time.
    pub marks: usize,
    pub slices: usize,
    pub tree_nodes: usize,
    pub tree_depth: usize,
    pub suggestions: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            marks: 500,
            slices: 120,
            tree_nodes: 500,
            tree_depth: 12,
            suggestions: 8,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LaneKind {
    SignIns,
    Rights,
    Programs,
    Connections,
    Accounts,
    Crashes,
    Packages,
}

pub const LANES: [LaneKind; 7] = [
    LaneKind::SignIns,
    LaneKind::Rights,
    LaneKind::Programs,
    LaneKind::Connections,
    LaneKind::Accounts,
    LaneKind::Crashes,
    LaneKind::Packages,
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ended {
    Ok,
    Code(i32),
    Signal(i32),
    Failed,
    Refused,
}

impl Ended {
    fn of_wait(status: i64) -> Self {
        match (status & 0x7f, (status >> 8) & 0xff) {
            (0, 0) => Self::Ok,
            (0, code) => Self::Code(code as i32),
            (signal, _) => Self::Signal(signal as i32),
        }
    }

    pub fn failed(self) -> bool {
        self != Self::Ok
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Leads {
    /// Its name and its file, where the title is a sentence about it.
    pub program: Option<(String, String)>,
    pub line: Option<String>,
    /// PID and the second it was seen to start, as `Subject::Process` takes them.
    pub process: Option<(u32, i64)>,
    pub connection: Option<Connection>,
    pub unit: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Connection {
    pub t: i64,
    pub remote: Option<std::net::IpAddr>,
    pub port: u16,
    pub uid: Option<u32>,
    pub program: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mark {
    pub t_us: i64,
    pub end_us: Option<i64>,
    pub title: String,
    pub detail: String,
    pub ended: Option<Ended>,
    /// How many happenings it stands for.
    pub count: u64,
    pub leads: Leads,
}

impl Mark {
    fn new(t_us: i64, title: impl AsRef<str>, detail: impl AsRef<str>) -> Self {
        Self {
            t_us,
            end_us: None,
            title: clean(title.as_ref()),
            detail: clean(detail.as_ref()),
            ended: None,
            count: 1,
            leads: Leads::default(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Slice {
    pub t_us: i64,
    pub count: u64,
    pub failed: u64,
}

/// Counts per slice of time, of what is not among the marks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Folded {
    pub slice_s: i64,
    pub slices: Vec<Slice>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Why {
    Off,
    Starting,
    /// The disk is nearly full.
    Paused,
    /// The kernel does not report programs starting.
    Unsupported(String),
    Failed(String),
    /// The collector did not say and nothing is stored.
    CollectorSilent,
    /// The history is from a collector that did not record this.
    TooOld,
    NeverRecorded,
    /// All of the time asked for is older than what is kept, which begins at this second.
    NotKept(i64),
    /// Only the user's own journal may be read.
    OwnJournalOnly,
    /// The journal held too much; only what is from this second on was read.
    ReadOnlyFrom(i64),
    Unreadable(String),
    /// Nothing recorded of this kind says which of them it was.
    NotForSubject,
    /// Only some of it says which of them it was.
    SubjectPartly,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Lane {
    pub kind: LaneKind,
    /// Oldest first; with `folded`, never the same happening twice.
    pub marks: Vec<Mark>,
    pub folded: Option<Folded>,
    pub total: u64,
    /// The second the records of this kind begin, whoever they are of.
    pub since: Option<i64>,
    pub limit: Option<Why>,
    /// Some of this time only hourly counts were kept.
    pub hourly_only: bool,
    /// Since the collector started, which is not only the time asked for.
    pub missed: Option<Lost>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpanKind {
    Off,
    Asleep,
    NotRecorded,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Span {
    pub kind: SpanKind,
    pub from_us: i64,
    pub to_us: i64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Activity {
    pub from: i64,
    pub to: i64,
    /// One of each kind, in the order of `LANES`.
    pub lanes: Vec<Lane>,
    pub spans: Vec<Span>,
}

impl Activity {
    pub fn lane(&self, kind: LaneKind) -> &Lane {
        &self.lanes[kind as usize]
    }
}

struct Gather {
    from_us: i64,
    slice_s: i64,
    most: usize,
    marks: Vec<Mark>,
    slices: BTreeMap<i64, (u64, u64)>,
    folding: bool,
    total: u64,
}

impl Gather {
    fn new(from: i64, to: i64, limits: &Limits, step: i64) -> Self {
        let wide = ((to - from).max(1) as u64).div_ceil(limits.slices.max(1) as u64);
        let slice_s = wide.div_ceil(step as u64) as i64 * step;
        Self {
            from_us: from.div_euclid(step) * step * US,
            slice_s,
            most: limits.marks,
            marks: Vec::new(),
            slices: BTreeMap::new(),
            folding: false,
            total: 0,
        }
    }

    fn counted(&mut self, t_us: i64, count: u64, failed: u64) {
        self.total += count;
        self.slice(t_us, count, failed);
    }

    fn slice(&mut self, t_us: i64, count: u64, failed: u64) {
        let slot = self
            .slices
            .entry((t_us - self.from_us).max(0) / (self.slice_s * US))
            .or_default();
        slot.0 += count;
        slot.1 += failed;
    }

    /// `mark` is only made while marks are still wanted.
    fn add(&mut self, t_us: i64, count: u64, failed: u64, mark: impl FnOnce() -> Mark) {
        self.total += count;
        if !self.folding && self.marks.len() < self.most {
            self.marks.push(mark());
            return;
        }
        if !std::mem::replace(&mut self.folding, true) {
            for m in std::mem::take(&mut self.marks) {
                let failed = m.ended.is_some_and(Ended::failed);
                self.slice(m.t_us, m.count, if failed { m.count } else { 0 });
            }
        }
        self.slice(t_us, count, failed);
    }

    fn lane(mut self, kind: LaneKind) -> Lane {
        self.marks.sort_by_key(|m| m.t_us);
        let slices: Vec<Slice> = self
            .slices
            .iter()
            .map(|(i, &(count, failed))| Slice {
                t_us: self.from_us + i * self.slice_s * US,
                count,
                failed,
            })
            .collect();
        Lane {
            kind,
            marks: self.marks,
            folded: (!slices.is_empty()).then_some(Folded {
                slice_s: self.slice_s,
                slices,
            }),
            total: self.total,
            since: None,
            limit: None,
            hourly_only: false,
            missed: None,
        }
    }
}

/// What is asked of the computer itself, so that tests can answer in its place.
struct Machine<'a> {
    person: &'a dyn Fn(u32) -> Option<String>,
    is_user: &'a dyn Fn(&str) -> bool,
    journal: &'a dyn Fn(i64, i64, &Stop) -> signins::Read,
}

struct Ask<'a> {
    from: i64,
    to: i64,
    limits: Limits,
    stop: &'a Stop,
}

impl Ask<'_> {
    fn check(&self) -> Result<(), Problem> {
        match self.stop.is_set() {
            true => Err(Problem::Stopped),
            false => Ok(()),
        }
    }
}

fn open(path: &Path, to: i64) -> Result<History, Problem> {
    if !path.exists() {
        return Err(Problem::NoHistory);
    }
    History::complete_to(path, to).map_err(failed)
}

fn failed(e: anyhow::Error) -> Problem {
    Problem::Failed(format!("{e:#}"))
}

fn has(history: &History, table: &str) -> Result<bool, Problem> {
    let sql = "SELECT EXISTS (SELECT 1 FROM sqlite_schema WHERE type = 'table' AND name = ?1)";
    Ok(history.conn().query_row(sql, [table], |r| r.get(0))?)
}

/// Blocks; from `from` until before `to`, in seconds. `recording` is what the collector says of itself, if it answered.
pub fn read(
    path: &Path,
    subject: &Subject,
    from: i64,
    to: i64,
    recording: Option<&Recording>,
    limits: Limits,
    stop: &Stop,
) -> Result<Activity, Problem> {
    let people = logs::People::default();
    let machine = Machine {
        person: &|uid| people.of([uid]).remove(&uid),
        is_user: &logs::is_user,
        journal: &signins::of_this_computer,
    };
    let ask = Ask { from, to, limits, stop };
    read_from(&machine, path, subject, &ask, recording)
}

fn read_from(
    machine: &Machine,
    path: &Path,
    subject: &Subject,
    ask: &Ask,
    recording: Option<&Recording>,
) -> Result<Activity, Problem> {
    let history = open(path, ask.to)?;
    let who = subject::Who::find(&history, subject, (machine.person)(uid_of(subject)))?;
    ask.check()?;
    let programs = programs::lane(&history, &who, ask, recording)?;
    let [signins, rights, mut accounts] = signins::lanes(machine, &who, ask)?;
    let connections = connections::lane(&history, &who, ask)?;
    events::add_accounts(&history, &who, ask, &mut accounts)?;
    let crashes = events::crashes(&history, &who, ask)?;
    let packages = events::packages(&history, &who, ask)?;
    let spans = events::spans(&history, ask)?;
    ask.check()?;
    Ok(Activity {
        from: ask.from,
        to: ask.to,
        lanes: vec![signins, rights, programs, connections, accounts, crashes, packages],
        spans,
    })
}

fn uid_of(subject: &Subject) -> u32 {
    match subject {
        Subject::User(uid) => *uid,
        _ => u32::MAX,
    }
}

fn number(r: &rusqlite::Row, column: usize) -> rusqlite::Result<u64> {
    r.get::<_, i64>(column).map(|n| n.max(0) as u64)
}

fn base(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// Whose name a mark has, `None` where that isn't known or it is of something else.
pub fn who(kind: LaneKind, m: &Mark) -> Option<Who<'_>> {
    match (kind, &m.leads.program, &m.leads.unit) {
        (LaneKind::Programs, ..) => ran(&m.title, &m.detail).map(Who::Program),
        (LaneKind::Connections | LaneKind::Crashes, Some((name, exe)), _) => {
            (name != UNNAMED).then(|| Who::Program(Program::file(name, exe)))
        }
        (LaneKind::Connections | LaneKind::Crashes, None, Some(unit)) => Some(Who::Unit(unit)),
        _ => None,
    }
}

/// `command` is the program's file where its command line isn't known.
pub fn ran<'a>(name: &'a str, command: &'a str) -> Option<Program<'a>> {
    let file = command.strip_suffix(name).is_some_and(|folder| folder.ends_with('/'));
    let program = if file { Program::file } else { Program::new };
    (name != UNNAMED).then(|| program(name, command))
}

/// What a program is called: its name, else its file's.
fn called<'a>(comm: &'a str, exe: &'a str) -> &'a str {
    match (comm, exe) {
        ("", "") => UNNAMED,
        ("", exe) => base(exe),
        (comm, _) => comm,
    }
}
