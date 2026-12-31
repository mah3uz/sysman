mod again;
mod areas;
mod asked_line;
mod facts;
mod failed;
mod gather;
mod live;
#[cfg(any(test, debug_assertions, feature = "test-support"))]
pub mod made_up;
mod rank;
mod said;
mod signs;
mod words;
mod world;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

pub use again::{Again, again, can_look};
pub use areas::{Area, Areas};
use facts::Stop;
pub use facts::{AskedLine, Machine};
pub use live::{Live, unit_of};

use super::agent::message::without_secrets;
use super::changes::{self, Change, Changes, Kind as ChangeKind};
use super::hardware::gib;
use super::startup::clean;
use super::units::{self, ActError, Id, Verb};
use gather::Gather;
use signs::{Scope, ago};
pub use words::only_changes;
use words::{Asked, GROUPS, Symptom};
use world::{Body, Facts, Node, World, kind};

const FIRST_ANSWER: Duration = Duration::from_millis(1500);
const LATE: Duration = Duration::from_secs(40);
const YESTERDAY_US: u64 = 36 * 3_600_000_000;
const LOOKED_AT_MOST: usize = 40;
const CHANGES_TOLD: usize = 12;
const TRAFFIC_LEAST: u64 = 1_000;
// Longer words than this are not a name somebody typed.
const LONG_NAMES: usize = 120;
const IN_OUTPUT: &str = "names in the output of a command";
// Without these an early answer would only say that nothing was found.
const QUICK: [Source; 5] = [
    Source::SystemServices,
    Source::UserServices,
    Source::Programs,
    Source::Hardware,
    Source::Sound,
];

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Thing {
    Computer,
    Unit { name: String, user: bool },
    Process { pid: u32, start_time: u64 },
    Program(String),
    Device(String),
    Mount(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Start {
    Thing {
        thing: Thing,
        at_us: Option<u64>,
    },
    Moment(u64),
    Words(String),
    /// What a command printed, asked about as it is. None of it is said again.
    Output(String),
    /// A line of the log. It stays somebody else's text, never words of the user.
    Line(AskedLine),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Sure {
    Likely,
    Possible,
    Weak,
}

impl Sure {
    pub fn words(self) -> &'static str {
        match self {
            Self::Likely => "Very likely",
            Self::Possible => "Possibly",
            Self::Weak => "Only a weak sign",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Source {
    SystemServices,
    UserServices,
    Programs,
    Hardware,
    Sound,
    Disks,
    History,
    Log,
    Changes,
    StartUp,
    Holders,
    Files,
    Ports,
}

impl Source {
    /// Under another title in the middle of a sentence.
    pub fn within(self) -> String {
        let title = self.title();
        title[..1].to_lowercase() + &title[1..]
    }

    pub fn title(self) -> &'static str {
        match self {
            Self::SystemServices => "System services",
            Self::UserServices => "Your own services",
            Self::Programs => "Running programs",
            Self::Hardware => "Hardware",
            Self::Sound => "Sound output",
            Self::Disks => "Disks",
            Self::History => "Recorded history",
            Self::Log => "Log",
            Self::Changes => "Changes",
            Self::StartUp => "Start-up times",
            Self::Holders => "Programs using the device",
            Self::Files => "Files and packages",
            Self::Ports => "Open ports",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Evidence {
    pub source: Source,
    pub at_us: Option<u64>,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    Restart(Id),
    Start(Id),
    End { pid: u32, start_time: u64 },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Try {
    Act {
        action: Action,
        says: String,
    },
    Copy {
        command: String,
        says: String,
    },
    /// Changes nothing, only shows more.
    Look {
        command: String,
        says: String,
    },
    Say(String),
}

/// What kind of trouble a cause is, apart from the words that tell it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Problem {
    Failed,
    RestartLoop,
    NotInstalled,
    Forbidden,
    Dependency,
    Condition,
    NotRunning,
    RestartNeeded,
    LinkLost,
    Alert,
    SwitchedOff,
    NoDriver,
    NotConnected,
    SlowLink,
    WeakSignal,
    DeviceBusy,
    Gone,
    DiskFull,
    Crashed,
    OutOfMemory,
    Paused,
    OldVersion,
    HighCpu,
    HighMemory,
    LowMemory,
    Hot,
    DiskWait,
    PowerLoss,
    SlowStart,
    LogErrors,
    Message,
    Changed,
}

impl Problem {
    /// Kept in files: a name is never given to another kind.
    pub fn name(self) -> &'static str {
        match self {
            Self::Failed => "failed",
            Self::RestartLoop => "restart-loop",
            Self::NotInstalled => "not-installed",
            Self::Forbidden => "forbidden",
            Self::Dependency => "dependency",
            Self::Condition => "condition",
            Self::NotRunning => "not-running",
            Self::RestartNeeded => "restart-needed",
            Self::LinkLost => "link-lost",
            Self::Alert => "alert",
            Self::SwitchedOff => "switched-off",
            Self::NoDriver => "no-driver",
            Self::NotConnected => "not-connected",
            Self::SlowLink => "slow-link",
            Self::WeakSignal => "weak-signal",
            Self::DeviceBusy => "device-busy",
            Self::Gone => "gone",
            Self::DiskFull => "disk-full",
            Self::Crashed => "crashed",
            Self::OutOfMemory => "out-of-memory",
            Self::Paused => "paused",
            Self::OldVersion => "old-version",
            Self::HighCpu => "high-cpu",
            Self::HighMemory => "high-memory",
            Self::LowMemory => "low-memory",
            Self::Hot => "hot",
            Self::DiskWait => "disk-wait",
            Self::PowerLoss => "power-loss",
            Self::SlowStart => "slow-start",
            Self::LogErrors => "log-errors",
            Self::Message => "message",
            Self::Changed => "changed",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cause {
    pub thing: Thing,
    pub problem: Problem,
    pub label: String,
    pub sentence: String,
    pub sure: Sure,
    pub why: Vec<String>,
    pub evidence: Vec<Evidence>,
    pub results: Vec<String>,
    pub chain: Vec<Looked>,
    pub tries: Vec<Try>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Looked {
    pub thing: Thing,
    pub label: String,
    pub state: String,
    pub links: u8,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unread {
    pub source: Source,
    pub why: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Outcome {
    Found,
    #[default]
    NothingUnusual,
    NotPresent(String),
    NotRead(String),
    NotKnown(String),
    /// A line of the log that sysman does not understand.
    NotExplained,
}

/// A line that stands near the one that was asked about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Beside {
    pub at_us: u64,
    pub by: String,
    pub text: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Answer {
    pub outcome: Outcome,
    pub about: Vec<String>,
    pub causes: Vec<Cause>,
    pub looked_at: Vec<Looked>,
    pub read: Vec<Source>,
    pub unread: Vec<Unread>,
    pub reading: Vec<Source>,
    pub outside: Vec<String>,
    pub beside: Vec<Beside>,
    /// Names from outside that the sentences above may hold.
    pub names: Vec<String>,
}

// Blocks, for up to `LATE`: call it off the UI thread. `partial` gets each fuller answer as sources come in.
pub fn find(start: &Start, cancel: &AtomicBool, partial: &mut dyn FnMut(&Answer)) -> Answer {
    find_with(machine(), &Areas::load(), start, cancel, partial)
}

fn machine() -> Arc<dyn Machine> {
    #[cfg(any(test, debug_assertions, feature = "test-support"))]
    if let Some(machine) = made_up::next() {
        return machine;
    }
    Arc::new(Live::new())
}

/// Blocking; only for a unit of the user's own.
pub fn act(verb: Verb, id: &Id) -> Result<(), ActError> {
    #[cfg(all(debug_assertions, not(any(test, feature = "test-support"))))]
    if made_up::on() {
        std::thread::sleep(Duration::from_secs(1));
        return Ok(());
    }
    if id.user {
        units::act(verb, id)
    } else {
        Err(ActError::Protected)
    }
}

/// A few folders are closed to everyone but root on every computer, which says little about this answer.
pub fn matters(answer: &Answer, unread: &Unread) -> bool {
    unread.source != Source::Changes || !answer.read.contains(&unread.source)
}

/// The whole answer in a sentence, when it is not a cause, and what may follow it.
pub fn summed_up(answer: &Answer) -> (String, &'static str) {
    if !answer.reading.is_empty() {
        return ("Nothing unusual so far".into(), "");
    }
    let whole = !answer.unread.iter().any(|u| matters(answer, u));
    let title = match &answer.outcome {
        Outcome::Found | Outcome::NothingUnusual if whole => {
            if answer.about.is_empty() {
                "Nothing was found that would explain it"
            } else {
                "Nothing unusual about it"
            }
        }
        Outcome::Found | Outcome::NothingUnusual => {
            "Nothing was found that would explain it, but not everything could be read"
        }
        Outcome::NotPresent(what) => return missing(what),
        Outcome::NotExplained => "sysman does not know what this message means",
        Outcome::NotRead(_) => "sysman could not read what it needs to answer this",
        Outcome::NotKnown(words) => {
            let title = if words.is_empty() {
                "sysman did not understand the question".to_owned()
            } else if words.len() > LONG_NAMES || words == IN_OUTPUT {
                "sysman knows none of the names in this text".to_owned()
            } else {
                format!("Nothing on this computer is called “{words}”")
            };
            return (
                title,
                "The name of a program, service or device works best. Everyday words are only understood in English.",
            );
        }
    };
    (title.into(), "")
}

fn missing(what: &str) -> (String, &'static str) {
    let known = match what {
        "sound" => "This computer has no sound hardware",
        "bluetooth" => "This computer has no Bluetooth adapter",
        "wireless" => "This computer has no Wi-Fi adapter",
        "network" => "This computer has no network adapter",
        "graphics" => "This computer has no graphics card",
        "battery" => "This computer has no battery",
        "display" => "No screen is connected",
        "camera" => "No camera is connected",
        "printer" => "No printer is connected by cable",
        _ => "",
    };
    match what {
        _ if known.is_empty() => (
            format!("“{what}” is not here any more"),
            "It may have ended, or been removed or renamed.",
        ),
        "printer" => (known.into(), "A printer in the network is not seen by sysman."),
        _ => (
            known.into(),
            "That is what the system reports. A part that is broken, unplugged or switched off in the computer's \
             firmware looks the same.",
        ),
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SinceYesterday {
    pub now_us: u64,
    pub changes: Changes,
}

/// Blocks, for up to tens of seconds on a slow machine.
pub fn since_yesterday(cancel: &AtomicBool) -> SinceYesterday {
    let machine = machine();
    let now_us = machine.now_us();
    let deadline = Instant::now() + LATE;
    SinceYesterday {
        now_us,
        changes: machine.changes(yesterday(now_us), now_us, Stop { cancel, deadline }),
    }
}

fn yesterday(now_us: u64) -> u64 {
    let start = jiff::Timestamp::from_microsecond(now_us as i64)
        .ok()
        .and_then(|t| t.to_zoned(jiff::tz::TimeZone::system()).yesterday().ok())
        .and_then(|day| day.start_of_day().ok());
    start.map_or(now_us.saturating_sub(YESTERDAY_US), |t| {
        t.timestamp().as_microsecond() as u64
    })
}

#[derive(Debug, Default)]
pub struct Told<'a> {
    /// What faults come from most often.
    pub first: Vec<&'a Change>,
    pub rest: Vec<&'a Change>,
    /// Programs write their own settings all day, so those are only counted.
    pub settings: usize,
}

/// The newest first in each part. What came with a package is told by the package alone.
pub fn told<'a>(changes: impl Iterator<Item = &'a Change>) -> Told<'a> {
    let mut told = Told::default();
    for c in changes.filter(|c| !c.with_packages || matches!(c.kind, ChangeKind::Package(_))) {
        let first = c.role.is_some()
            || matches!(
                c.kind,
                ChangeKind::BeganFailing
                    | ChangeKind::UnitMasked
                    | ChangeKind::UnitLinkRemoved
                    | ChangeKind::DeviceLost
                    | ChangeKind::Event(_)
            );
        if c.source == changes::Source::FileTimes && !c.name.starts_with("/etc/") && c.name.starts_with('/') {
            told.settings += 1;
        } else if first {
            told.first.push(c);
        } else {
            told.rest.push(c);
        }
    }
    for part in [&mut told.first, &mut told.rest] {
        part.sort_by_key(|c| std::cmp::Reverse(c.when.to_us));
    }
    told
}

/// Whether it is about a line of a log, also one that was copied into the question.
pub fn is_about_a_line(start: &Start) -> bool {
    asked_line::of(start).is_some()
}

/// Once it is split into words, nothing marks a secret any more.
fn safe(start: &Start) -> Start {
    match start {
        Start::Words(text) => Start::Words(without_secrets(text)),
        Start::Output(text) => Start::Output(without_secrets(text)),
        other => other.clone(),
    }
}

fn find_with(
    machine: Arc<dyn Machine>,
    areas: &Areas,
    start: &Start,
    cancel: &AtomicBool,
    partial: &mut dyn FnMut(&Answer),
) -> Answer {
    let began = Instant::now();
    let moment = match start {
        Start::Moment(t) => Some(*t),
        Start::Thing { at_us, .. } => *at_us,
        Start::Line(line) => line.at_us,
        Start::Words(_) | Start::Output(_) => None,
    };
    let start = &safe(start);
    let line = asked_line::of(start);
    let start = &line.clone().map_or_else(|| start.clone(), Start::Line);
    let mut gather = Gather::start(machine, moment);
    if let Some(line) = &line {
        gather.ask_line(line);
        if let Some(clue) = asked_line::clue(line) {
            gather.look_at(&clue);
        }
    }
    let mut answer = Answer::default();
    loop {
        let any = gather.next();
        let stopped = cancel.load(Ordering::Relaxed);
        let late = began.elapsed() >= LATE;
        if any {
            let look = Look::new(start, moment, &gather.facts, areas);
            answer = look.answer(start, areas);
            let about = look.about(start);
            let Look {
                world, asked, reached, ..
            } = look;
            gather.follow(&world, &asked, &reached, about);
        }
        answer.reading = gather.waiting();
        if stopped || late || answer.reading.is_empty() {
            let why = if stopped {
                "Stopped before it was read"
            } else {
                "It took too long"
            };
            for source in std::mem::take(&mut answer.reading) {
                answer.read.retain(|s| *s != source);
                answer.unread.push(Unread {
                    source,
                    why: why.into(),
                });
            }
            return answer;
        }
        let quick = !answer.reading.iter().any(|s| QUICK.contains(s));
        if any && (quick || began.elapsed() >= FIRST_ANSWER) {
            partial(&answer);
        }
    }
}

struct Look<'a> {
    facts: &'a Facts,
    world: World,
    words: Asked,
    asked: Vec<usize>,
    reached: BTreeMap<usize, u8>,
    broad: bool,
    moment: Option<u64>,
}

impl<'a> Look<'a> {
    fn new(start: &Start, moment: Option<u64>, facts: &'a Facts, areas: &Areas) -> Self {
        let world = World::build(facts, areas);
        let mut words = Asked::default();
        let mut asked: Vec<usize> = match start {
            Start::Moment(_) => vec![0],
            Start::Line(line) => {
                let unit = line.unit.as_ref().and_then(|(name, user)| world.unit(name, *user));
                vec![unit.unwrap_or(0)]
            }
            Start::Thing { thing, .. } => of_thing(&world, thing).into_iter().collect(),
            Start::Words(text) | Start::Output(text) => {
                words = words::understand(text, &world, areas);
                // the small word list is the narrower one: "wifi" is not about a cable
                let area = words
                    .areas
                    .iter()
                    .flat_map(|a| &areas.all[*a].kinds)
                    .filter(|_| words.kinds.is_empty());
                let kinds = words.kinds.iter().copied().chain(area.map(String::as_str));
                let mut found: BTreeSet<usize> = kinds.flat_map(|k| world.of_kind(k)).collect();
                // a word such as "bluetooth" is also the name of the service
                let own = world.nodes.iter().enumerate().filter(|(_, n)| {
                    matches!(n.body, Body::Unit(_))
                        && words::answers_to_a_name(n)
                        && words.kinds.iter().any(|k| n.stem().eq_ignore_ascii_case(k))
                });
                found.extend(own.map(|(i, _)| i));
                let lost = world.nodes.iter().enumerate().filter(|(_, n)| {
                    let label = words::tokens(&n.label);
                    let said = |k: &str| {
                        GROUPS
                            .iter()
                            .any(|g| g.kind == k && g.named.iter().any(|w| label.iter().any(|l| l == w)))
                    };
                    matches!(n.body, Body::Lost { .. }) && words.kinds.iter().any(|k| said(k))
                });
                found.extend(lost.map(|(i, _)| i));
                found.extend(&words.things);
                found.into_iter().collect()
            }
        };
        let symptom = |s| words.symptoms.contains(&s);
        if matches!(start, Start::Words(_) | Start::Output(_))
            && (symptom(Symptom::StartUp)
                || symptom(Symptom::Hot)
                || (asked.is_empty() && (words.whole || !words.symptoms.is_empty())))
        {
            asked.insert(0, 0);
        }
        let broad = asked == [0] && !matches!(start, Start::Line(AskedLine { at_us: None, .. }));
        let mut reached = world.distances(&asked);
        if broad {
            reached = (0..world.nodes.len())
                .filter(|i| concerned(&world.nodes[*i], &words.symptoms))
                .map(|i| (i, 1))
                .collect();
            reached.insert(0, 0);
        }
        Self {
            facts,
            world,
            words,
            asked,
            reached,
            broad,
            moment,
        }
    }

    fn about(&self, start: &Start) -> bool {
        match start {
            Start::Thing { thing, .. } => !matches!(thing, Thing::Computer),
            Start::Line(_) => false,
            _ => self.words.symptoms.contains(&Symptom::About),
        }
    }

    fn scope<'b>(&'b self, start: &'b Start, areas: &'b Areas) -> Scope<'b> {
        Scope {
            facts: self.facts,
            world: &self.world,
            areas,
            symptoms: &self.words.symptoms,
            moment: self.moment,
            asked: &self.asked,
            broad: self.broad,
            absent: self.absent().is_some(),
            line: match start {
                Start::Line(line) => Some(line),
                _ => None,
            },
        }
    }

    fn answer(&self, start: &Start, areas: &Areas) -> Answer {
        let scope = self.scope(start, areas);
        let only_told = [Symptom::Changed, Symptom::Traffic]
            .iter()
            .any(|s| self.words.symptoms.contains(s));
        let (causes, outside) = if self.broad && only_told && self.words.symptoms.len() == 1 {
            (Vec::new(), false)
        } else {
            rank::causes(&scope, scope.signs(&self.reached), &self.reached)
        };
        let mut about = self.told(start, &scope);
        if let Some(line) = scope.line {
            let doubt = !causes.is_empty() && scope.line_sign(line).is_none();
            about.splice(0..0, scope.line_told(line, doubt));
        }
        let unread: Vec<Unread> = self
            .facts
            .unread()
            .into_iter()
            .map(|(source, why)| Unread {
                source,
                why: clean(&why),
            })
            .collect();
        Answer {
            outcome: self.outcome(start, &causes),
            about,
            beside: scope.line.map_or_else(Vec::new, |l| scope.line_beside(l)),
            looked_at: self.looked_at(),
            read: self.read(),
            unread,
            reading: Vec::new(),
            outside: if outside { self.outside(areas) } else { Vec::new() },
            causes,
            names: self.names(),
        }
    }

    fn names(&self) -> Vec<String> {
        let mut names: Vec<String> = self.facts.about_names.iter().map(|n| clean(n)).collect();
        for node in &self.world.nodes {
            if node.thing != Thing::Computer {
                names.push(clean(&node.label));
            }
            if let Body::Unit(u) = &node.body {
                names.push(clean(&u.description));
            }
        }
        names
    }

    fn outcome(&self, start: &Start, causes: &[Cause]) -> Outcome {
        if !causes.is_empty() {
            return Outcome::Found;
        }
        if matches!(start, Start::Line(_)) {
            return Outcome::NotExplained;
        }
        if let Start::Thing { thing, .. } = start
            && self.asked.is_empty()
        {
            let name = clean(&name_of(thing));
            return if self.would_know(thing) {
                Outcome::NotPresent(name)
            } else {
                Outcome::NotRead(name)
            };
        }
        if let Some(kind) = self
            .absent()
            .filter(|_| !self.asked.iter().any(|i| *i != 0 && self.is_running(*i)))
        {
            return Outcome::NotPresent(kind.to_owned());
        }
        if let Some(kind) = self.words.kinds.first().filter(|_| self.asked.is_empty()) {
            return Outcome::NotRead((*kind).to_owned());
        }
        if self.asked.is_empty() {
            return Outcome::NotKnown(match start {
                Start::Output(_) => IN_OUTPUT.into(),
                _ => self.words.unknown.join(" "),
            });
        }
        Outcome::NothingUnusual
    }

    /// Whether all was read that would hold this thing if it is there.
    fn would_know(&self, thing: &Thing) -> bool {
        let source = match thing {
            Thing::Computer => return true,
            Thing::Unit { user: false, .. } => Source::SystemServices,
            Thing::Unit { user: true, .. } => Source::UserServices,
            Thing::Process { .. } | Thing::Program(_) => Source::Programs,
            Thing::Device(_) => Source::Hardware,
            Thing::Mount(_) => Source::Disks,
        };
        // of the programs only what each uses may be missing, and they are listed all the same
        let whole = source == Source::Programs || !self.facts.unread().iter().any(|(s, _)| *s == source);
        whole && self.read().contains(&source)
    }

    fn absent(&self) -> Option<&'static str> {
        let read = matches!(self.facts.devices, Some(Ok(_)));
        // one of the kinds is enough: "screen" means the display and the graphics card
        let none = self.words.kinds.iter().all(|k| self.world.of_kind(k).is_empty());
        self.words.kinds.first().copied().filter(|_| read && none)
    }

    fn is_running(&self, i: usize) -> bool {
        match &self.world.nodes[i].body {
            Body::Unit(u) => u.active == "active" && u.main_pid.is_some(),
            Body::Program(p) => !p.all.is_empty(),
            _ => false,
        }
    }

    fn told(&self, start: &Start, scope: &Scope) -> Vec<String> {
        let about = self.facts.about.iter();
        let mut out: Vec<String> = about.map(|l| clean(&journal::redact::line(l))).collect();
        let has = |s| self.words.symptoms.contains(&s);
        let computer = self.asked.contains(&0);
        if computer && !self.words.unknown.is_empty() {
            out.push(match start {
                Start::Output(_) => {
                    "Some names in this text are not known on this computer, so all of it was looked at.".into()
                }
                _ => format!(
                    "Nothing on this computer is called \"{}\", so all of it was looked at.",
                    clean(&self.words.unknown.join(" "))
                ),
            });
        }
        if has(Symptom::StartUp)
            && let Some(Ok(s)) = &self.facts.start_up
        {
            let usual = s
                .usual_s
                .map_or(String::new(), |u| format!("; usually it takes about {u:.0} s"));
            out.push(format!("The last start took {:.0} s{usual}.", s.total_s));
        }
        if has(Symptom::Traffic) {
            let programs = self.world.nodes.iter().filter_map(|n| match &n.body {
                Body::Program(p) => p.net_bps.filter(|b| *b >= TRAFFIC_LEAST).map(|b| (b, &n.label)),
                _ => None,
            });
            let mut programs: Vec<_> = programs.collect();
            programs.sort_by(|a, b| b.cmp(a));
            out.extend(
                programs
                    .iter()
                    .take(5)
                    .map(|(b, name)| format!("{}: {}.", clean(name), signs::rate(*b))),
            );
        }
        if has(Symptom::Space) {
            let volumes = self.world.nodes.iter().filter_map(|n| match &n.body {
                Body::Volume(v) => Some(v),
                _ => None,
            });
            out.extend(volumes.map(|v| {
                let used = 100. * v.used as f64 / v.total.max(1) as f64;
                let grew = v.grew_day.filter(|g| *g >= 1e8);
                let usual = v.usual_growth_day.filter(|u| *u >= 1e8);
                let usual = usual.map_or(String::new(), |u| format!(" (usually {} a day)", gib(u as u64)));
                let grew = grew.map_or(String::new(), |g| {
                    format!("; {} more than a day ago{usual}", gib(g as u64))
                });
                format!(
                    "{}: {used:.0} % used, {} left{grew}.",
                    clean(&v.mount),
                    gib(v.available)
                )
            }));
        }
        if has(Symptom::Changed) && self.broad {
            let recent = scope
                .changes()
                .filter(|c| self.facts.now_us.saturating_sub(c.when.to_us) <= YESTERDAY_US);
            let Told { first, rest, settings } = told(recent);
            let all = first.len() + rest.len();
            let shown = first.into_iter().chain(rest).take(CHANGES_TOLD);
            out.extend(shown.map(|c| format!("{}.", scope.change_text(c))));
            if settings > 0 {
                out.push(format!(
                    "{settings} settings files in your own folder were changed, mostly by programs themselves."
                ));
            }
            if all > CHANGES_TOLD {
                out.push(format!("And {} more changes.", all - CHANGES_TOLD));
            }
        }
        out
    }

    fn outside(&self, areas: &Areas) -> Vec<String> {
        let kinds: Vec<&str> = self
            .asked
            .iter()
            .map(|i| kind(&self.world.nodes[*i]))
            .filter(|k| !k.is_empty())
            .collect();
        let about = areas.all.iter().enumerate().filter(|(i, a)| {
            self.words.areas.contains(i) || a.kinds.iter().any(|k| kinds.iter().any(|d| d.contains(k.as_str())))
        });
        let mut out: Vec<String> = about.flat_map(|(_, a)| a.outside.clone()).collect();
        if out.is_empty() && !kinds.is_empty() {
            out.push(
                "Check its cable, its power and its own switch, and try it on another computer if you can.".into(),
            );
        }
        out
    }

    fn read(&self) -> Vec<Source> {
        let f = self.facts;
        let ok = [
            (Source::SystemServices, matches!(f.system_units, Some(Ok(_)))),
            (Source::UserServices, matches!(f.user_units, Some(Ok(_)))),
            (Source::Programs, f.programs.as_ref().is_some_and(|p| !p.0.is_empty())),
            (Source::Hardware, matches!(f.devices, Some(Ok(_)))),
            (Source::Sound, matches!(f.sound, Some(Ok(_)))),
            (
                Source::Disks,
                f.volumes.as_ref().is_some_and(|v| v.1.is_none() || !v.0.is_empty()),
            ),
            (Source::History, f.measures.as_ref().is_some_and(|m| m.1.is_none())),
            (Source::Log, matches!(f.log, Some(Ok(_)))),
            (Source::Changes, f.changes.is_some()),
            (Source::StartUp, matches!(f.start_up, Some(Ok(_)))),
            (Source::Holders, f.holders.values().any(Result::is_ok)),
            (Source::Files, !f.paths.is_empty()),
            (Source::Ports, f.ports.values().any(Result::is_ok)),
        ];
        ok.into_iter().filter(|(_, ok)| *ok).map(|(s, _)| s).collect()
    }

    fn state(&self, node: &Node) -> String {
        if !matches!(node.body, Body::Computer) {
            return state(node, self.facts.now_us);
        }
        let own = self
            .facts
            .measures
            .iter()
            .flat_map(|m| &m.0)
            .filter(|m| m.thing == Thing::Computer);
        let mut parts: Vec<String> = own.map(signs::reading).collect();
        let count = |of: fn(&Body) -> bool| self.world.nodes.iter().filter(|n| of(&n.body)).count();
        parts.push(format!(
            "{} services",
            count(|b| matches!(b, Body::Unit(u) if u.name.ends_with(".service")))
        ));
        parts.push(format!(
            "{} programs",
            count(|b| matches!(b, Body::Program(p) if !p.all.is_empty()))
        ));
        parts.push(format!("{} devices", count(|b| matches!(b, Body::Device(_)))));
        parts.join("; ")
    }

    fn looked_at(&self) -> Vec<Looked> {
        let mut near: Vec<(u8, usize)> = self
            .reached
            .iter()
            .filter(|(_, d)| !self.broad || **d == 0)
            .map(|(i, d)| (*d, *i))
            .collect();
        near.sort();
        near.truncate(LOOKED_AT_MOST);
        near.into_iter()
            .map(|(links, i)| Looked {
                state: clean(&self.state(&self.world.nodes[i])),
                ..looked(&self.world.nodes[i], links, self.facts.now_us)
            })
            .collect()
    }
}

fn concerned(node: &Node, symptoms: &BTreeSet<Symptom>) -> bool {
    let is = |s| symptoms.is_empty() || symptoms.contains(&s);
    match &node.body {
        Body::Computer => true,
        Body::Volume(_) => is(Symptom::Space),
        Body::Program(_) => is(Symptom::Ended),
        _ => symptoms.is_empty(),
    }
}

fn of_thing(world: &World, thing: &Thing) -> Option<usize> {
    let Thing::Process { pid, start_time } = thing else {
        return world.get(thing);
    };
    world.nodes.iter().position(|n| match &n.body {
        Body::Program(p) => p
            .all
            .iter()
            .any(|p| p.pid == *pid && (*start_time == 0 || p.start_time.abs_diff(*start_time) <= 1)),
        _ => false,
    })
}

fn looked(node: &Node, links: u8, now_us: u64) -> Looked {
    Looked {
        thing: node.thing.clone(),
        label: clean(&node.label),
        state: clean(&state(node, now_us)),
        links,
    }
}

fn name_of(thing: &Thing) -> String {
    match thing {
        Thing::Computer => "computer".into(),
        Thing::Process { pid, .. } => format!("process {pid}"),
        Thing::Unit { name, .. } | Thing::Program(name) | Thing::Device(name) | Thing::Mount(name) => name.clone(),
    }
}

fn state(node: &Node, now_us: u64) -> String {
    match &node.body {
        Body::Computer => String::new(),
        Body::Unit(u) if u.active == u.sub => u.active.clone(),
        Body::Unit(u) => format!("{} ({})", u.active, u.sub),
        Body::Program(p) if p.all.is_empty() => "not running".into(),
        Body::Program(p) if p.all.len() == 1 => "running".into(),
        Body::Program(p) => format!("running, {} processes", p.all.len()),
        Body::Device(d) => match (&d.off, &d.down, &d.driver) {
            (Some(off), ..) => off.clone(),
            (_, Some(down), _) => down.clone(),
            (.., Some(driver)) => format!("driver {driver}"),
            _ if d.needs_driver => "no driver".into(),
            _ => "present".into(),
        },
        Body::Lost { us } => format!("last seen {}", ago(*us, now_us)),
        Body::Volume(v) => format!("{:.0} % used", 100. * v.used as f64 / v.total.max(1) as f64),
    }
}

#[cfg(test)]
mod tests;
