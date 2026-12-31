use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::{Duration, Instant};

use journal::patterns::{Patterns, TemplateId, more_than_before, new_since};

use super::facts::*;
use super::failed::{looping, reason};
use super::said::Clue;
use super::world::{Body, Facts, News, Seen, World};
use super::{Source, Thing};
use crate::changes::{self, Changes, Kind};
use crate::units::Id;
use crate::units::log::Failed;

const POLL: Duration = Duration::from_millis(50);
const LOG_BUDGET: Duration = Duration::from_secs(15);
const CHANGES_BUDGET: Duration = Duration::from_secs(30);
const DAY_US: u64 = 86_400_000_000;
const COMPARED_US: u64 = 14 * DAY_US;
const CHANGES_US: u64 = 7 * DAY_US;
const AROUND_US: u64 = 15 * 60_000_000;
const AFTER_US: u64 = 2 * 60_000_000;
const MAX_RECENT: usize = 2_000;
const MAX_DETAILS: usize = 40;
const MAX_RUNS: usize = 6;
const TOP: usize = 3;
const WARNING: u8 = 4;

pub enum Part {
    Units(bool, Read<Vec<UnitFact>>),
    Programs(Vec<ProcessFact>, Option<String>),
    Devices(Read<Vec<DeviceFact>>),
    Sound(Read<Option<DeviceFact>>),
    Volumes(Vec<VolumeFact>, Option<String>),
    Measures(Vec<Measure>, Option<String>),
    Usual(String, bool, Read<Option<Usual>>),
    Restart(Option<Vec<String>>),
    Log(Read<Seen>),
    Changes(Changes),
    StartUp(Read<StartUp>),
    Holders(String, Read<Vec<Holder>>),
    About((Vec<String>, Vec<String>)),
    Run(Id, Box<Read<UnitFact>>, Option<Read<Option<Failed>>>),
    Path(PathFact),
    Port(u16, Read<PortFact>),
    Package(Id, Option<String>),
    Common(Read<Common>),
}

struct Halt(Arc<AtomicBool>);

impl Drop for Halt {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

pub struct Gather {
    machine: Arc<dyn Machine>,
    halt: Halt,
    tx: Sender<(Source, Part)>,
    rx: Receiver<(Source, Part)>,
    waiting: Vec<Source>,
    asked_for: HashSet<String>,
    moment: Option<u64>,
    runs: usize,
    pub facts: Facts,
}

impl Gather {
    pub fn start(machine: Arc<dyn Machine>, moment: Option<u64>) -> Self {
        let (tx, rx) = mpsc::channel();
        let now = machine.now_us();
        let mut g = Self {
            facts: Facts {
                now_us: now,
                cores: machine.cores(),
                ..Facts::default()
            },
            machine,
            halt: Halt(Arc::default()),
            tx,
            rx,
            waiting: Vec::new(),
            asked_for: HashSet::new(),
            moment,
            runs: 0,
        };
        g.read(Source::SystemServices, |m, _| Part::Units(false, m.units(false)));
        g.read(Source::UserServices, |m, _| Part::Units(true, m.units(true)));
        g.read(Source::Programs, |m, _| {
            let (rows, unread) = m.processes();
            Part::Programs(rows, unread)
        });
        g.read(Source::Hardware, |m, _| Part::Devices(m.devices()));
        g.read(Source::Hardware, |m, _| Part::Restart(m.restart_needed()));
        g.read(Source::Sound, |m, _| Part::Sound(m.sound_output()));
        g.read(Source::Disks, |m, _| {
            let (volumes, unread) = m.volumes();
            Part::Volumes(volumes, unread)
        });
        g.read(Source::History, |m, _| {
            let (measures, unread) = m.measures();
            Part::Measures(measures, unread)
        });
        g.read(Source::StartUp, |m, _| Part::StartUp(m.start_up()));
        g.read(Source::Log, move |m, halt| Part::Log(read_log(m, now, moment, halt)));
        g.read(Source::Changes, move |m, halt| {
            let to = moment.map_or(now, |t| (t + AFTER_US).min(now));
            let deadline = Instant::now() + CHANGES_BUDGET;
            Part::Changes(m.changes(to.saturating_sub(CHANGES_US), to, Stop { cancel: halt, deadline }))
        });
        g
    }

    fn read(&mut self, source: Source, read: impl FnOnce(&dyn Machine, &AtomicBool) -> Part + Send + 'static) {
        let (machine, halt, tx) = (self.machine.clone(), self.halt.0.clone(), self.tx.clone());
        self.waiting.push(source);
        // its own thread, so that a source which hangs only leaves itself out of the answer
        thread::spawn(move || {
            // nobody listens any more once the answer was given
            let _ = tx.send((source, read(&*machine, &halt)));
        });
    }

    fn once(&mut self, key: String) -> bool {
        self.asked_for.insert(key)
    }

    pub fn waiting(&self) -> Vec<Source> {
        let sources: BTreeSet<Source> = self.waiting.iter().copied().collect();
        sources.into_iter().collect()
    }

    // Waits a short time for the next part and takes all that are there.
    pub fn next(&mut self) -> bool {
        let mut any = false;
        let mut part = self.rx.recv_timeout(POLL).ok();
        while let Some((source, p)) = part {
            if let Some(at) = self.waiting.iter().position(|s| *s == source) {
                self.waiting.remove(at);
            }
            self.keep(p);
            any = true;
            part = self.rx.try_recv().ok();
        }
        any
    }

    fn keep(&mut self, part: Part) {
        let f = &mut self.facts;
        match part {
            Part::Units(false, units) => f.system_units = Some(units),
            Part::Units(true, units) => f.user_units = Some(units),
            Part::Run(id, unit, run) => {
                f.runs.extend(run.map(|r| (id.clone(), r)));
                f.details.insert(id, *unit);
            }
            Part::Path(path) => drop(f.paths.insert(path.path.clone(), path)),
            Part::Port(port, fact) => drop(f.ports.insert(port, fact)),
            Part::Package(id, package) => f.packages.extend(package.map(|p| (id, p))),
            Part::Common(common) => f.common = Some(common),
            Part::Programs(rows, unread) => f.programs = Some((rows, unread)),
            Part::Devices(devices) => f.devices = Some(devices),
            Part::Sound(output) => f.sound = Some(output),
            Part::Volumes(volumes, unread) => f.volumes = Some((volumes, unread)),
            Part::Measures(measures, unread) => f.measures = Some((measures, unread)),
            Part::Usual(name, memory, usual) => drop(f.usual.insert((name, memory), usual)),
            Part::Restart(needed) => f.restart = needed,
            Part::Log(seen) => f.log = Some(seen),
            Part::Changes(changes) => f.changes = Some(changes),
            Part::StartUp(start_up) => f.start_up = Some(start_up),
            Part::Holders(device, holders) => drop(f.holders.insert(device, holders)),
            Part::About((lines, names)) => (f.about, f.about_names) = (lines, names),
        }
    }

    // Asks for what only matters once it is known what the question is about.
    pub fn follow(&mut self, world: &World, asked: &[usize], reached: &BTreeMap<usize, u8>, about: bool) {
        let units = reached.keys().filter_map(|i| match &world.nodes[*i].body {
            Body::Unit(u)
                if asked.contains(i)
                    || u.active == "failed"
                    || u.sub == "auto-restart"
                    || self.began_failing(u)
                    || (reached[i] <= 1 && !asked.contains(&0)) =>
            {
                Some((
                    !asked.contains(i),
                    u.active != "failed" && !looping(u, self.facts.now_us),
                    reached[i],
                    u.name.clone(),
                    u.user,
                ))
            }
            _ => None,
        });
        let mut units: Vec<_> = units.collect();
        units.sort();
        for (beside, whole, _, name, user) in units.into_iter().take(MAX_DETAILS) {
            if self.once(format!("unit {user} {name}")) {
                let run = !beside || ((!whole || self.moment.is_some()) && self.runs < MAX_RUNS);
                self.runs += usize::from(run && beside);
                let moment = self.moment;
                let source = if user {
                    Source::UserServices
                } else {
                    Source::SystemServices
                };
                self.read(source, move |m, _| {
                    let unit = m.unit(&name, user);
                    let run = unit.as_ref().ok().filter(|_| run).filter(|u| {
                        // one that runs well is not asked for the last time it did not
                        moment.is_some() || u.active != "active" || looping(u, m.now_us())
                    });
                    let run = run.map(|u| m.failed_run(u, moment));
                    Part::Run(Id { name, user }, Box::new(unit), run)
                });
            }
        }
        self.follow_reasons(world, asked);
        let programs = world.nodes.iter().enumerate().filter_map(|(i, n)| match &n.body {
            Body::Program(p) if !p.all.is_empty() => Some((i, &n.label, p)),
            _ => None,
        });
        let programs: Vec<_> = programs.collect();
        let mut wanted: Vec<(String, bool)> = Vec::new();
        for memory in [false, true] {
            let mut top = programs.clone();
            let uses = |p: &super::world::Program| {
                if memory {
                    p.memory as f64
                } else {
                    p.cpu_pct.unwrap_or(0.)
                }
            };
            top.sort_by(|a, b| uses(b.2).total_cmp(&uses(a.2)));
            let own = programs.iter().filter(|p| asked.contains(&p.0));
            let top = top.iter().take(if asked.contains(&0) { TOP } else { 0 });
            wanted.extend(top.chain(own.take(TOP)).map(|p| (p.1.clone(), memory)));
        }
        for (name, memory) in wanted {
            if self.once(format!("usual {memory} {name}")) {
                self.read(Source::History, move |m, _| {
                    let what = if memory { What::Memory } else { What::Cpu };
                    let usual = m.usual_of_program(&name, what);
                    Part::Usual(name, memory, usual)
                });
            }
        }
        for i in asked {
            let Body::Device(d) = &world.nodes[*i].body else {
                continue;
            };
            let Some(node) = d.node.clone().filter(|_| self.once(format!("holders {}", d.id))) else {
                continue;
            };
            let id = d.id.clone();
            self.read(Source::Holders, move |m, halt| {
                let deadline = Instant::now() + LOG_BUDGET;
                Part::Holders(id, m.holders(&node, Stop { cancel: halt, deadline }))
            });
        }
        if about
            && let Some((pid, start)) = asked.iter().find_map(|i| process_of(world, *i))
            && self.once("about".into())
        {
            self.read(Source::Programs, move |m, _| Part::About(m.about(pid, start)));
        }
    }
}

impl Gather {
    fn began_failing(&self, u: &UnitFact) -> bool {
        let unit = changes::Thing::Unit {
            name: u.name.clone(),
            user: u.user,
        };
        let near = |t: u64| self.moment.is_some_and(|m| t + AROUND_US >= m && t <= m + AFTER_US);
        let all = self.facts.changes.iter().flat_map(|c| &c.changes);
        all.filter(|c| c.kind == Kind::BeganFailing && near(c.when.to_us))
            .any(|c| c.touches.contains(&unit))
    }

    /// Looks at the file, the port or the package which the last words of a failed service are about.
    fn follow_reasons(&mut self, world: &World, asked: &[usize]) {
        let mut clues: Vec<Clue> = Vec::new();
        let mut packages: Vec<(Id, String)> = Vec::new();
        for (id, run) in &self.facts.runs {
            let (Ok(Some(run)), Some(i)) = (run, world.unit(&id.name, id.user)) else {
                continue;
            };
            let Body::Unit(u) = &world.nodes[i].body else { continue };
            clues.extend(reason(u, run).map(|r| r.clue));
            if asked.contains(&i) {
                packages.extend(u.files.first().map(|f| (id.clone(), f.clone())));
            }
        }
        for (id, file) in packages {
            if self.once(format!("package {} {}", id.user, id.name)) {
                self.read(Source::Files, move |m, _| Part::Package(id, m.package_of(&file)));
            }
        }
        for clue in clues {
            self.look_at(&clue);
        }
    }

    pub fn look_at(&mut self, clue: &Clue) {
        if let Some(path) = clue.path.clone()
            && self.once(format!("path {path}"))
        {
            self.read(Source::Files, move |m, _| Part::Path(m.path(&path)));
        }
        if let Some(port) = clue.port.filter(|_| clue.is_here())
            && self.once(format!("port {port}"))
        {
            self.read(Source::Ports, move |m, _| Part::Port(port, m.port(port)));
        }
    }

    pub fn ask_line(&mut self, line: &AskedLine) {
        let line = line.clone();
        self.read(Source::Log, move |m, halt| {
            let deadline = Instant::now() + LOG_BUDGET;
            Part::Common(m.common(&line, Stop { cancel: halt, deadline }))
        });
    }
}

fn process_of(world: &World, i: usize) -> Option<(u32, u64)> {
    match (&world.nodes[i].thing, &world.nodes[i].body) {
        (_, Body::Program(p)) => p.all.iter().min_by_key(|p| p.start_time).map(|p| (p.pid, p.start_time)),
        (Thing::Unit { .. }, Body::Unit(u)) => {
            let pid = u.main_pid?;
            world.nodes.iter().find_map(|n| match &n.body {
                Body::Program(p) => p.all.iter().find(|p| p.pid == pid).map(|p| (p.pid, p.start_time)),
                _ => None,
            })
        }
        _ => None,
    }
}

fn read_log(machine: &dyn Machine, now: u64, moment: Option<u64>, halt: &AtomicBool) -> Read<Seen> {
    let to = moment.map_or(now, |t| (t + AFTER_US).min(now));
    let split = moment.map_or(now.saturating_sub(DAY_US), |t| t.saturating_sub(AROUND_US));
    let from = split.saturating_sub(COMPARED_US);
    let (mut recent, mut now_seen, mut before) = (Vec::new(), Patterns::default(), Patterns::default());
    let mut newest: HashMap<TemplateId, Line> = HashMap::new();
    let mut earlier_start = false;
    let stop = Stop {
        cancel: halt,
        deadline: Instant::now() + LOG_BUDGET,
    };
    let end = machine.log(from, to, stop, &mut |line: Line| {
        let source = if line.kernel {
            "kernel"
        } else {
            line.unit.as_deref().unwrap_or(&line.program)
        };
        if line.t_us < split {
            earlier_start |= line.kernel && line.starting;
            before.add(source, None, &line.text, line.priority.min(WARNING), line.t_us);
            return;
        }
        let id = now_seen.add(source, None, &line.text, line.priority.min(WARNING), line.t_us);
        if id != TemplateId::EVERYTHING_ELSE {
            newest.entry(id).or_insert_with(|| line.clone());
        }
        if recent.len() < MAX_RECENT {
            recent.push(line);
        }
    })?;
    let compared = split.saturating_sub(end.reached_us);
    let mut news: Vec<News> = Vec::new();
    if compared > 0 {
        let fresh = new_since(&now_seen, &before).into_iter().map(|id| (id, None));
        let more = more_than_before(&now_seen, to - split, &before, compared)
            .into_iter()
            .map(|r| (r.id, Some(r.before)));
        for (id, earlier) in fresh.chain(more) {
            let Some(line) = newest.remove(&id) else { continue };
            // what the kernel says at every start is only new if an earlier start was read too
            if line.starting && !earlier_start {
                continue;
            }
            let t = now_seen.get(id);
            news.push(News {
                line,
                count: t.count,
                first_us: t.first_us,
                before: earlier,
            });
        }
    }
    Ok(Seen {
        recent,
        news,
        compared_days: compared as f64 / DAY_US as f64,
        unread: end.unread,
    })
}
