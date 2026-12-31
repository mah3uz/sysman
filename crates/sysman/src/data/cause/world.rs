use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};

use super::areas::Areas;
use super::facts::*;
use super::words::{GROUPS, tokens};
use super::{Source, Thing};
use crate::data::changes::{self, Changes, Kind as ChangeKind, Subject};
use crate::data::units::Id;
use crate::data::units::log::Failed;

pub const NEAR: u8 = 1;
const LOOSE: u8 = 2;
const FARTHEST: u8 = 2;
const UP_FARTHEST: usize = 4;

#[derive(Default)]
pub struct Facts {
    pub now_us: u64,
    pub cores: u32,
    pub system_units: Option<Read<Vec<UnitFact>>>,
    pub user_units: Option<Read<Vec<UnitFact>>>,
    pub details: BTreeMap<Id, Read<UnitFact>>,
    pub programs: Option<(Vec<ProcessFact>, Option<String>)>,
    pub devices: Option<Read<Vec<DeviceFact>>>,
    pub sound: Option<Read<Option<DeviceFact>>>,
    pub volumes: Option<Read<Vec<VolumeFact>>>,
    pub measures: Option<(Vec<Measure>, Option<String>)>,
    pub usual: BTreeMap<(String, bool), Read<Option<Usual>>>,
    pub restart: Option<Vec<String>>,
    pub log: Option<Read<Seen>>,
    pub changes: Option<Changes>,
    pub start_up: Option<Read<StartUp>>,
    pub holders: BTreeMap<String, Read<Vec<Holder>>>,
    pub about: Vec<String>,
    pub runs: BTreeMap<Id, Read<Option<Failed>>>,
    pub paths: BTreeMap<String, PathFact>,
    pub ports: BTreeMap<u16, Read<PortFact>>,
    pub packages: BTreeMap<Id, String>,
    pub common: Option<Read<Common>>,
}

#[derive(Debug, Clone, Default)]
pub struct Seen {
    pub recent: Vec<Line>,
    pub news: Vec<News>,
    pub compared_days: f64,
    pub unread: Option<String>,
}

#[derive(Debug, Clone)]
pub struct News {
    pub line: Line,
    pub count: u64,
    pub first_us: u64,
    pub before: Option<u64>,
}

#[derive(Debug, Clone, Default)]
pub struct Program {
    pub cpu_pct: Option<f64>,
    pub memory: u64,
    pub write_bps: u64,
    pub net_bps: Option<u64>,
    pub all: Vec<ProcessFact>,
}

#[derive(Debug, Clone)]
pub enum Body {
    Computer,
    Unit(UnitFact),
    Program(Program),
    Device(DeviceFact),
    Lost { us: u64 },
    Volume(VolumeFact),
}

#[derive(Debug, Clone)]
pub struct Node {
    pub thing: Thing,
    pub label: String,
    pub body: Body,
}

impl Node {
    pub fn stem(&self) -> &str {
        match &self.thing {
            Thing::Unit { name, .. } => stem(name),
            _ => &self.label,
        }
    }

    pub fn words(&self) -> Vec<String> {
        let mut text = self.stem().to_owned();
        match &self.body {
            Body::Unit(u) => text.extend([" ", &u.description]),
            Body::Device(d) => text.extend([" ", &d.kind, " ", &d.names.join(" ")]),
            _ => {}
        }
        tokens(&text)
    }
}

pub fn stem(unit: &str) -> &str {
    unit.rsplit_once('.').map_or(unit, |(s, _)| s)
}

#[derive(Default)]
pub struct World {
    pub nodes: Vec<Node>,
    index: HashMap<Thing, usize>,
    near: Vec<Vec<(usize, u8)>>,
    up: Vec<Vec<usize>>,
}

impl World {
    pub fn build(facts: &Facts, areas: &Areas) -> Self {
        let mut world = Self::default();
        world.add(Thing::Computer, "This computer".into(), Body::Computer);
        for unit in [&facts.system_units, &facts.user_units]
            .into_iter()
            .flatten()
            .flatten()
            .flatten()
        {
            let id = Id {
                name: unit.name.clone(),
                user: unit.user,
            };
            let unit = facts.details.get(&id).and_then(|d| d.as_ref().ok()).unwrap_or(unit);
            world.add_unit(unit.clone());
        }
        for (id, detail) in &facts.details {
            if let (None, Ok(unit)) = (world.unit(&id.name, id.user), detail) {
                world.add_unit(unit.clone());
            }
        }
        world.add_programs(facts);
        let devices = facts.devices.iter().flatten().flatten();
        for d in devices.chain(facts.sound.iter().flatten().flatten()) {
            world.add(Thing::Device(d.id.clone()), d.label.clone(), Body::Device(d.clone()));
        }
        for v in facts.volumes.iter().flatten().flatten() {
            world.add(Thing::Mount(v.mount.clone()), v.mount.clone(), Body::Volume(v.clone()));
        }
        for c in facts
            .changes
            .iter()
            .flat_map(|c| &c.changes)
            .filter(|c| c.kind == ChangeKind::DeviceLost)
        {
            if let Some(changes::Thing::Device(id)) = c.touches.first() {
                world.add(
                    Thing::Device(id.clone()),
                    c.name.clone(),
                    Body::Lost { us: c.when.to_us },
                );
            }
        }
        world.near = vec![Vec::new(); world.nodes.len()];
        world.up = vec![Vec::new(); world.nodes.len()];
        world.link_known(facts);
        world.link_kinds(areas);
        world.link_mentions(facts);
        world
    }

    fn add(&mut self, thing: Thing, label: String, body: Body) -> usize {
        if let Some(&i) = self.index.get(&thing) {
            return i;
        }
        self.index.insert(thing.clone(), self.nodes.len());
        self.nodes.push(Node { thing, label, body });
        self.nodes.len() - 1
    }

    fn add_unit(&mut self, unit: UnitFact) {
        let thing = Thing::Unit {
            name: unit.name.clone(),
            user: unit.user,
        };
        self.add(thing, unit.name.clone(), Body::Unit(unit));
    }

    fn add_programs(&mut self, facts: &Facts) {
        let mut programs: BTreeMap<&str, Program> = BTreeMap::new();
        for p in facts.programs.iter().flat_map(|(rows, _)| rows) {
            let of = programs.entry(&p.name).or_default();
            of.cpu_pct = p.cpu_pct.map_or(of.cpu_pct, |n| Some(of.cpu_pct.unwrap_or(0.) + n));
            of.memory += p.memory;
            of.write_bps += p.write_bps.unwrap_or(0);
            of.net_bps = p.net_bps.map_or(of.net_bps, |n| Some(of.net_bps.unwrap_or(0) + n));
            of.all.push(p.clone());
        }
        let ended = facts
            .log
            .iter()
            .flatten()
            .flat_map(|l| &l.recent)
            .filter(|l| l.kind != LineKind::Message);
        for line in ended {
            programs.entry(&line.program).or_default();
        }
        for (name, program) in programs {
            self.add(Thing::Program(name.to_owned()), name.to_owned(), Body::Program(program));
        }
    }

    pub fn get(&self, thing: &Thing) -> Option<usize> {
        self.index.get(thing).copied()
    }

    pub fn unit(&self, name: &str, user: bool) -> Option<usize> {
        self.get(&Thing::Unit {
            name: name.to_owned(),
            user,
        })
    }

    fn join(&mut self, a: usize, b: usize, links: u8) {
        if a != b && !self.near[a].iter().any(|n| n.0 == b && n.1 <= links) {
            self.near[a].push((b, links));
            self.near[b].push((a, links));
        }
    }

    fn depends(&mut self, on: usize, thing: usize) {
        if on != thing && !self.up[thing].contains(&on) {
            self.up[thing].push(on);
            self.join(thing, on, NEAR);
        }
    }

    fn link_known(&mut self, facts: &Facts) {
        let mut found = Vec::new();
        for (i, node) in self.nodes.iter().enumerate() {
            match &node.body {
                Body::Unit(u) => found.extend(u.needs.iter().filter_map(|n| Some((i, self.unit(n, u.user)?)))),
                Body::Program(p) => {
                    let units = p.all.iter().filter_map(|p| Some((p.unit.as_deref()?, p.user_unit)));
                    let units: BTreeSet<_> = units.filter(|(n, _)| n.ends_with(".service")).collect();
                    found.extend(units.into_iter().filter_map(|(n, user)| Some((i, self.unit(n, user)?))));
                }
                Body::Device(d) => {
                    found.extend(
                        d.parent
                            .iter()
                            .filter_map(|p| Some((i, self.get(&Thing::Device(p.clone()))?))),
                    );
                    if d.needs_driver && d.driver.is_none() && facts.restart.is_some() {
                        found.push((i, 0));
                    }
                    if d.kind == "sound output" {
                        let cards = self.nodes.iter().enumerate();
                        found.extend(cards.filter(|(_, n)| kind(n) == "sound card").map(|(c, _)| (i, c)));
                    }
                }
                _ => {}
            }
        }
        for (thing, on) in found {
            self.depends(on, thing);
        }
        for (device, holders) in &facts.holders {
            let Some(d) = self.get(&Thing::Device(device.clone())) else {
                continue;
            };
            for h in holders.iter().flatten() {
                if let Some(p) = self.get(&Thing::Program(h.name.clone())) {
                    self.join(d, p, NEAR);
                }
            }
        }
    }

    fn link_kinds(&mut self, areas: &Areas) {
        let mut found = Vec::new();
        let devices: Vec<(usize, &str)> = self.nodes.iter().enumerate().map(|(i, n)| (i, kind(n))).collect();
        let of_kind = |k: &str| {
            devices
                .iter()
                .filter(|(_, d)| d.contains(k))
                .map(|d| d.0)
                .collect::<Vec<_>>()
        };
        for group in GROUPS {
            let devices = of_kind(group.kind);
            for (i, node) in self.nodes.iter().enumerate() {
                let Body::Unit(u) = &node.body else { continue };
                if !u.name.ends_with(".service") && !u.name.ends_with(".socket") {
                    continue;
                }
                let has = |text: &str| tokens(text).iter().any(|w| group.named.contains(&w.as_str()));
                let links = if group.named.contains(&node.stem()) {
                    NEAR
                } else if has(node.stem()) || has(&u.description) {
                    LOOSE
                } else {
                    continue;
                };
                found.extend(devices.iter().map(|d| (*d, i, links)));
            }
        }
        for area in &areas.all {
            let devices: Vec<usize> = area.kinds.iter().flat_map(|k| of_kind(k)).collect();
            for name in &area.units {
                let units = [false, true].into_iter().filter_map(|user| self.unit(name, user));
                found.extend(units.flat_map(|u| devices.iter().map(move |d| (*d, u, NEAR))));
            }
        }
        for (a, b, links) in found {
            self.join(a, b, links);
        }
    }

    fn link_mentions(&mut self, facts: &Facts) {
        let mut found = BTreeSet::new();
        for line in facts.log.iter().flatten().flat_map(|l| &l.recent) {
            // only a unit's own lines count: the journal takes the unit from the kernel, not from the message
            let Some(unit) = line.unit.as_deref().and_then(|u| self.unit(u, line.user)) else {
                continue;
            };
            let devices = self.nodes.iter().enumerate().filter(|(_, n)| mentions(n, &line.text));
            found.extend(devices.map(|(d, _)| (d, unit)));
        }
        for (a, b) in found {
            self.join(a, b, LOOSE);
        }
    }

    pub fn of_kind(&self, wanted: &str) -> Vec<usize> {
        let all = self.nodes.iter().enumerate();
        all.filter(|(_, n)| kind(n).contains(wanted)).map(|(i, _)| i).collect()
    }

    pub fn distances(&self, from: &[usize]) -> BTreeMap<usize, u8> {
        let mut reached: BTreeMap<usize, u8> = from.iter().map(|i| (*i, 0)).collect();
        let mut queue: VecDeque<usize> = from.iter().copied().collect();
        while let Some(i) = queue.pop_front() {
            for &(next, links) in &self.near[i] {
                let at = reached[&i] + links;
                if at <= FARTHEST && reached.get(&next).is_none_or(|old| at < *old) {
                    reached.insert(next, at);
                    queue.push_back(next);
                }
            }
        }
        for i in from {
            for above in self.above(*i) {
                reached.insert(above, reached.get(&above).map_or(NEAR, |d| NEAR.min(*d)));
            }
        }
        reached
    }

    /// The things between, both ends included; empty when nothing links them.
    pub fn path(&self, from: &[usize], to: usize) -> Vec<usize> {
        let mut came: BTreeMap<usize, Option<usize>> = from.iter().map(|i| (*i, None)).collect();
        let mut queue: VecDeque<usize> = from.iter().copied().collect();
        while let Some(i) = queue.pop_front().filter(|_| !came.contains_key(&to)) {
            for &(next, _) in &self.near[i] {
                if let Entry::Vacant(way) = came.entry(next) {
                    way.insert(Some(i));
                    queue.push_back(next);
                }
            }
        }
        if !came.contains_key(&to) {
            return Vec::new();
        }
        let mut path: Vec<usize> = std::iter::successors(Some(to), |i| came[i]).collect();
        path.reverse();
        path
    }

    pub fn above(&self, i: usize) -> BTreeSet<usize> {
        let mut found = BTreeSet::new();
        let mut layer = vec![i];
        for _ in 0..UP_FARTHEST {
            layer = layer
                .iter()
                .flat_map(|n| &self.up[*n])
                .copied()
                .filter(|n| *n != i && found.insert(*n))
                .collect();
        }
        found
    }
}

pub fn kind(node: &Node) -> &str {
    match &node.body {
        Body::Device(d) => &d.kind,
        _ => "",
    }
}

pub fn mentions(node: &Node, text: &str) -> bool {
    let Body::Device(d) = &node.body else {
        return false;
    };
    // a firewall names the card a packet came by, as IN=eth0; that says nothing about the card
    let whole = |name: &str| {
        text.match_indices(name).any(|(at, _)| {
            let edge = |c: Option<char>| c.is_none_or(|c| !c.is_alphanumeric());
            (edge(text[..at].chars().next_back()) && !text[..at].ends_with('='))
                && edge(text[at + name.len()..].chars().next())
        })
    };
    d.names.iter().any(|n| n.len() >= 4 && whole(n)) || (d.label.len() >= 8 && whole(&d.label))
}

impl Facts {
    pub fn unread(&self) -> Vec<(Source, String)> {
        let mut out = Vec::new();
        let mut note = |source, why: Option<String>| out.extend(why.map(|w| (source, w)));
        note(
            Source::SystemServices,
            self.system_units.as_ref().and_then(|r| r.as_ref().err().cloned()),
        );
        note(
            Source::UserServices,
            self.user_units.as_ref().and_then(|r| r.as_ref().err().cloned()),
        );
        for (id, detail) in &self.details {
            let source = if id.user {
                Source::UserServices
            } else {
                Source::SystemServices
            };
            note(source, detail.as_ref().err().map(|e| format!("{}: {e}", id.name)));
        }
        note(Source::Programs, self.programs.as_ref().and_then(|p| p.1.clone()));
        note(
            Source::Hardware,
            self.devices.as_ref().and_then(|r| r.as_ref().err().cloned()),
        );
        note(
            Source::Sound,
            self.sound.as_ref().and_then(|r| r.as_ref().err().cloned()),
        );
        note(
            Source::Disks,
            self.volumes.as_ref().and_then(|r| r.as_ref().err().cloned()),
        );
        note(Source::History, self.measures.as_ref().and_then(|m| m.1.clone()));
        match &self.log {
            Some(Err(e)) => note(Source::Log, Some(e.clone())),
            Some(Ok(seen)) => note(Source::Log, seen.unread.clone()),
            None => {}
        }
        let beside = [Subject::Bluetooth, Subject::Displays];
        for check in self
            .changes
            .iter()
            .flat_map(|c| &c.checked)
            .filter(|c| !beside.contains(&c.subject))
        {
            note(Source::Changes, check.unread.clone());
        }
        note(
            Source::StartUp,
            self.start_up
                .as_ref()
                .and_then(|s| s.as_ref().map_or_else(|e| Some(e.clone()), |s| s.unread.clone())),
        );
        for run in self.runs.values() {
            note(Source::Log, run.as_ref().err().cloned());
        }
        for port in self.ports.values() {
            note(Source::Ports, port.as_ref().err().cloned());
        }
        if let Some(Err(e)) = &self.common {
            note(Source::Log, Some(e.clone()));
        }
        for holders in self.holders.values() {
            note(Source::Holders, holders.as_ref().err().cloned());
        }
        out.sort();
        out.dedup();
        out
    }
}
