mod areas;
mod facts;
mod gather;
mod live;
mod rank;
mod signs;
mod words;
mod world;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

pub use areas::{Area, Areas};
pub use facts::Machine;
pub use live::Live;

use super::changes::{self, Kind as ChangeKind};
use super::hardware::gib;
use super::startup::clean;
use super::units::Id;
use gather::Gather;
use signs::{Scope, ago};
use words::{Asked, GROUPS, Symptom};
use world::{Body, Facts, Node, World, kind};

const FIRST_ANSWER: Duration = Duration::from_millis(1500);
const LATE: Duration = Duration::from_secs(40);
const YESTERDAY_US: u64 = 36 * 3_600_000_000;
const LOOKED_AT_MOST: usize = 40;
const CHANGES_TOLD: usize = 12;
const TRAFFIC_LEAST: u64 = 1_000;
// Without these an early answer would only say that nothing was found.
const QUICK: [Source; 5] = [
    Source::SystemServices,
    Source::UserServices,
    Source::Programs,
    Source::Hardware,
    Source::Sound,
];

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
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
    Thing { thing: Thing, at_us: Option<u64> },
    Moment(u64),
    Words(String),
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
}

impl Source {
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
    Act { action: Action, says: String },
    Copy { command: String, says: String },
    Say(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cause {
    pub thing: Thing,
    pub label: String,
    pub sentence: String,
    pub sure: Sure,
    pub why: Vec<String>,
    pub evidence: Vec<Evidence>,
    pub results: Vec<String>,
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
}

// Blocks, for up to `LATE`: call it off the UI thread. `partial` gets each fuller answer as sources come in.
pub fn find(start: &Start, cancel: &AtomicBool, partial: &mut dyn FnMut(&Answer)) -> Answer {
    find_with(Arc::new(Live::new()), &Areas::load(), start, cancel, partial)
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
        Start::Words(_) => None,
    };
    let mut gather = Gather::start(machine, moment);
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
            Start::Thing { thing, .. } => of_thing(&world, thing).into_iter().collect(),
            Start::Words(text) => {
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
        if matches!(start, Start::Words(_))
            && (symptom(Symptom::StartUp) || symptom(Symptom::Hot) || (asked.is_empty() && !words.symptoms.is_empty()))
        {
            asked.insert(0, 0);
        }
        let broad = asked == [0];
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
            _ => self.words.symptoms.contains(&Symptom::About),
        }
    }

    fn answer(&self, start: &Start, areas: &Areas) -> Answer {
        let scope = Scope {
            facts: self.facts,
            world: &self.world,
            areas,
            symptoms: &self.words.symptoms,
            moment: self.moment,
            asked: &self.asked,
            broad: self.broad,
            absent: self.absent().is_some(),
        };
        let only_told = [Symptom::Changed, Symptom::Traffic]
            .iter()
            .any(|s| self.words.symptoms.contains(s));
        let (causes, outside) = if self.broad && only_told && self.words.symptoms.len() == 1 {
            (Vec::new(), false)
        } else {
            rank::causes(&scope, scope.signs(&self.reached), &self.reached)
        };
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
            about: self.told(&scope),
            looked_at: self.looked_at(),
            read: self.read(),
            unread,
            reading: Vec::new(),
            outside: if outside { self.outside(areas) } else { Vec::new() },
            causes,
        }
    }

    fn outcome(&self, start: &Start, causes: &[Cause]) -> Outcome {
        if !causes.is_empty() {
            return Outcome::Found;
        }
        if let Start::Thing { thing, .. } = start
            && self.asked.is_empty()
        {
            return Outcome::NotPresent(clean(&name_of(thing)));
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
            return Outcome::NotKnown(self.words.unknown.join(" "));
        }
        Outcome::NothingUnusual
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

    fn told(&self, scope: &Scope) -> Vec<String> {
        let mut out: Vec<String> = self.facts.about.iter().map(|l| clean(l)).collect();
        let has = |s| self.words.symptoms.contains(&s);
        let computer = self.asked.contains(&0);
        if computer && !self.words.unknown.is_empty() {
            out.push(format!(
                "Nothing on this computer is called \"{}\", so all of it was looked at.",
                clean(&self.words.unknown.join(" "))
            ));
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
            let mut recent: Vec<_> = scope
                .changes()
                .filter(|c| !c.with_packages || matches!(c.kind, ChangeKind::Package(_)))
                .filter(|c| self.facts.now_us.saturating_sub(c.when.to_us) <= YESTERDAY_US)
                .collect();
            // programs write their own settings all day, so those are only counted
            let own = |c: &&changes::Change| {
                c.source == changes::Source::FileTimes && !c.name.starts_with("/etc/") && c.name.starts_with('/')
            };
            let settings = recent.iter().filter(|c| own(c)).count();
            recent.retain(|c| !own(c));
            recent.sort_by_key(|c| (c.role.is_none(), std::cmp::Reverse(c.when.to_us)));
            out.extend(
                recent
                    .iter()
                    .take(CHANGES_TOLD)
                    .map(|c| format!("{}.", scope.change_text(c))),
            );
            if settings > 0 {
                out.push(format!(
                    "{settings} settings files in your own folder were changed, mostly by programs themselves."
                ));
            }
            if recent.len() > CHANGES_TOLD {
                out.push(format!("And {} more changes.", recent.len() - CHANGES_TOLD));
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
            (Source::Disks, matches!(f.volumes, Some(Ok(_)))),
            (Source::History, f.measures.as_ref().is_some_and(|m| m.1.is_none())),
            (Source::Log, matches!(f.log, Some(Ok(_)))),
            (Source::Changes, f.changes.is_some()),
            (Source::StartUp, matches!(f.start_up, Some(Ok(_)))),
            (Source::Holders, f.holders.values().any(Result::is_ok)),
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
            .map(|(links, i)| {
                let node = &self.world.nodes[i];
                Looked {
                    thing: node.thing.clone(),
                    label: clean(&node.label),
                    state: clean(&self.state(node)),
                    links,
                }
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
            .any(|p| p.pid == *pid && (*start_time == 0 || p.start_time == *start_time)),
        _ => false,
    })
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
        Body::Unit(u) => format!("{} ({})", u.active, u.sub),
        Body::Program(p) if p.all.is_empty() => "not running".into(),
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
