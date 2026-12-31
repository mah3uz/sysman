use std::collections::BTreeMap;

use serde::Deserialize;
use toml::{Table, Value};

use super::facts::*;
use super::*;
use crate::changes::{self, Change, Changes, Kind, PackageChange, Role, When};
use crate::units::log::Failed;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Case {
    pub words: Option<String>,
    pub thing: Option<String>,
    pub program: Option<String>,
    pub moment_us: Option<u64>,
    pub cores: u32,
    pub unit: Vec<UnitFact>,
    pub device: Vec<DeviceFact>,
    pub sound_output: Option<DeviceFact>,
    pub process: Vec<ProcessFact>,
    pub volume: Vec<VolumeFact>,
    pub measure: Vec<FixtureMeasure>,
    #[serde(default)]
    pub log: Vec<Line>,
    #[serde(default)]
    pub change: Vec<FixtureChange>,
    #[serde(default)]
    pub holder: Vec<FixtureHolder>,
    pub start_up: StartUp,
    #[serde(default)]
    pub about: Vec<String>,
    pub restart_needed: Option<Vec<String>>,
    #[serde(default)]
    pub no_program_traffic: bool,
    #[serde(default)]
    pub unread: BTreeMap<String, String>,
    #[serde(default)]
    pub run: Vec<FixtureRun>,
    #[serde(default)]
    pub path: Vec<PathFact>,
    #[serde(default)]
    pub port: Vec<PortFact>,
    /// The package each file comes from.
    #[serde(default)]
    pub package: BTreeMap<String, String>,
    pub line: Option<FixtureLine>,
    #[serde(default)]
    pub common: Common,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FixtureRun {
    of: String,
    pub ended: Failed,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FixtureLine {
    pub text: String,
    source: String,
    unit: Option<String>,
    at_us: Option<u64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FixtureMeasure {
    of: String,
    what: What,
    label: String,
    now: f64,
    usual: Option<Usual>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FixtureChange {
    pub at_us: u64,
    kind: String,
    pub name: String,
    before: Option<String>,
    after: Option<String>,
    role: Option<String>,
    device: Option<String>,
    unit: Option<String>,
    path: Option<String>,
    package: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FixtureHolder {
    node: String,
    pid: u32,
    name: String,
}

pub fn thing(text: &str) -> Thing {
    let (kind, name) = text.split_once(':').unwrap_or((text, ""));
    let name = name.to_owned();
    match kind {
        "computer" => Thing::Computer,
        "system" | "user" => Thing::Unit {
            name,
            user: kind == "user",
        },
        "program" => Thing::Program(name),
        "device" => Thing::Device(name),
        "mount" => Thing::Mount(name),
        "process" => Thing::Process {
            pid: name.parse().unwrap(),
            start_time: 0,
        },
        other => panic!("no such thing: {other}"),
    }
}

fn seconds(ago: &str) -> u64 {
    let mut total = 0;
    let mut number = 0;
    for c in ago.chars() {
        match c {
            '0'..='9' => number = number * 10 + u64::from(c as u8 - b'0'),
            _ => {
                total += number
                    * [('s', 1), ('m', 60), ('h', 3600), ('d', 86400)]
                        .iter()
                        .find(|u| u.0 == c)
                        .unwrap()
                        .1;
                number = 0;
            }
        }
    }
    total
}

fn resolve_times(value: &mut Value, now_us: u64) {
    match value {
        Value::Array(items) => items.iter_mut().for_each(|v| resolve_times(v, now_us)),
        Value::Table(table) => {
            for key in table.keys().cloned().collect::<Vec<_>>() {
                if let Some(stem) = key.strip_suffix("_ago") {
                    let ago = table.remove(&key).unwrap();
                    let us = now_us - seconds(ago.as_str().unwrap()) * 1_000_000;
                    table.insert(format!("{stem}_us"), Value::Integer(us as i64));
                } else {
                    resolve_times(table.get_mut(&key).unwrap(), now_us);
                }
            }
        }
        _ => {}
    }
}

fn key(list: &str, item: &Value) -> Option<String> {
    let text = |k: &str| item.get(k).map(|v| v.to_string().trim_matches('"').to_owned());
    match list {
        "unit" => {
            let user = item.get("user").and_then(Value::as_bool) == Some(true);
            Some(format!("{}:{}", if user { "user" } else { "system" }, text("name")?))
        }
        "device" => Some(format!("device:{}", text("id")?)),
        "process" => Some(format!("process:{}", text("pid")?)),
        "volume" => Some(format!("mount:{}", text("mount")?)),
        "measure" => Some(format!("{}/{}", text("of")?, text("what")?)),
        _ => None,
    }
}

pub fn case(text: &str, now_us: u64) -> Case {
    let mut own: Table = toml::from_str(text).unwrap();
    // what the tests expect is theirs to read
    own.retain(|name, _| name != "expect" && name != "no_area");
    let mut machine: Table = toml::from_str(match own.remove("machine").as_ref().and_then(Value::as_str) {
        Some("server") => include_str!("machines/server.toml"),
        _ => include_str!("machines/desktop.toml"),
    })
    .unwrap();
    let without = own
        .remove("without")
        .map_or_else(Vec::new, |w| w.as_array().unwrap().clone());
    for (list, items) in &mut machine {
        let Some(items) = items.as_array_mut() else {
            continue;
        };
        let replaced: Vec<_> = own
            .get(list)
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .map(|i| key(list, i))
            .collect();
        items.retain(|i| {
            let k = key(list, i);
            k.is_none() || (!replaced.contains(&k) && !without.iter().any(|w| w.as_str() == k.as_deref()))
        });
    }
    for (name, value) in own {
        match (machine.get_mut(&name), value) {
            (Some(Value::Array(there)), Value::Array(more)) => there.extend(more),
            (Some(Value::Table(there)), Value::Table(more)) if name == "unread" => there.extend(more),
            (_, value) => drop(machine.insert(name, value)),
        }
    }
    let mut all = Value::Table(machine);
    resolve_times(&mut all, now_us);
    all.try_into().unwrap()
}

impl Case {
    fn read<T>(&self, source: &str, value: T) -> Read<T> {
        self.unread.get(source).map_or(Ok(value), |why| Err(why.clone()))
    }

    pub fn start(&self) -> Start {
        if let Some(l) = &self.line {
            return Start::Line(AskedLine {
                text: l.text.clone(),
                source: l.source.clone(),
                unit: l.unit.clone().map(|u| (u, false)),
                at_us: l.at_us,
            });
        }
        let at_us = self.moment_us;
        let at = |thing| Start::Thing { thing, at_us };
        match (&self.words, &self.thing, &self.program, self.moment_us) {
            (Some(words), ..) => Start::Words(words.clone()),
            (_, Some(t), ..) => at(thing(t)),
            (_, _, Some(p), _) => at(Thing::Program(p.clone())),
            (.., Some(us)) => Start::Moment(us),
            _ => panic!("the case asks nothing"),
        }
    }
}

#[cfg(any(test, feature = "test-support"))]
thread_local! {
    static ASKED: std::cell::RefCell<std::collections::VecDeque<&'static str>> = std::cell::RefCell::default();
}

/// The computers the next questions are put to; the last one stays.
#[cfg(any(test, feature = "test-support"))]
pub fn ask_about(cases: &[&'static str]) {
    ASKED.with_borrow_mut(|asked| *asked = cases.iter().copied().collect());
}

#[cfg(any(test, feature = "test-support"))]
pub fn next() -> Option<Arc<dyn Machine>> {
    let text = ASKED.with_borrow_mut(|asked| {
        if asked.len() > 1 {
            asked.pop_front()
        } else {
            asked.front().copied()
        }
    });
    let now_us = crate::logs::now_us();
    let case = case(text.unwrap_or("words = \"slow\""), now_us);
    Some(Arc::new(Fixture {
        case,
        now_us,
        hold: false,
    }))
}

#[cfg(not(any(test, feature = "test-support")))]
const SCENE: &str = "SYSMAN_DEV_CAUSE";

#[cfg(not(any(test, feature = "test-support")))]
pub fn on() -> bool {
    std::env::var_os(SCENE).is_some()
}

/// `SYSMAN_DEV_CAUSE=<case>,<case>…` puts each question to the next of the computers in `cases/`.
#[cfg(not(any(test, feature = "test-support")))]
pub fn next() -> Option<Arc<dyn Machine>> {
    static ASKED: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let names = std::env::var(SCENE).ok()?;
    let names: Vec<&str> = names.split(',').collect();
    let name = names[ASKED.fetch_add(1, Ordering::Relaxed).min(names.len() - 1)];
    let path = format!("{}/src/cause/cases/{name}.toml", env!("CARGO_MANIFEST_DIR"));
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{SCENE}: {path}: {e}"));
    let now_us = crate::logs::now_us();
    Some(Arc::new(Fixture {
        case: case(&text, now_us),
        now_us,
        hold: std::env::var_os("SYSMAN_DEV_CAUSE_HOLD").is_some(),
    }))
}

fn touches(c: &FixtureChange) -> Vec<changes::Thing> {
    let device = c.device.iter().map(|d| changes::Thing::Device(d.clone()));
    let unit = c.unit.iter().map(|u| changes::Thing::Unit {
        name: u.clone(),
        user: false,
    });
    let path = c.path.iter().map(|p| changes::Thing::Path(p.into()));
    let package = c.package.iter().map(|p| changes::Thing::Package(p.clone()));
    device.chain(unit).chain(path).chain(package).collect()
}

pub struct Fixture {
    pub case: Case,
    pub now_us: u64,
    /// `SYSMAN_DEV_CAUSE_HOLD=1`: the log is never read to its end.
    pub hold: bool,
}

impl Machine for Fixture {
    fn now_us(&self) -> u64 {
        self.now_us
    }

    fn cores(&self) -> u32 {
        self.case.cores
    }

    fn units(&self, user: bool) -> Read<Vec<UnitFact>> {
        let source = if user { "user_units" } else { "system_units" };
        self.case.read(
            source,
            self.case.unit.iter().filter(|u| u.user == user).cloned().collect(),
        )
    }

    fn unit(&self, name: &str, user: bool) -> Read<UnitFact> {
        self.units(user)?
            .into_iter()
            .find(|u| u.name == name)
            .ok_or_else(|| "gone".into())
    }

    fn processes(&self) -> (Vec<ProcessFact>, Option<String>) {
        let mut rows = self.case.process.clone();
        let hidden = self.case.no_program_traffic;
        for p in rows.iter_mut().filter(|_| hidden) {
            p.net_bps = None;
        }
        (
            rows,
            hidden.then(|| "What each program sends and receives needs the helper".into()),
        )
    }

    fn devices(&self) -> Read<Vec<DeviceFact>> {
        self.case.read("hardware", self.case.device.clone())
    }

    fn sound_output(&self) -> Read<Option<DeviceFact>> {
        self.case.read("sound", self.case.sound_output.clone())
    }

    fn volumes(&self) -> (Vec<VolumeFact>, Option<String>) {
        let unread = self.case.unread.get("disks").cloned();
        let read = |v: &&VolumeFact| {
            unread
                .as_ref()
                .is_none_or(|why| !why.starts_with(&format!("{}:", v.mount)))
        };
        (self.case.volume.iter().filter(read).cloned().collect(), unread)
    }

    fn measures(&self) -> (Vec<Measure>, Option<String>) {
        let known = !self.case.unread.contains_key("history");
        let all = self.case.measure.iter().filter(|m| !m.of.starts_with("program:"));
        let measures = all.map(|m| Measure {
            thing: thing(&m.of),
            what: m.what,
            label: m.label.clone(),
            now: m.now,
            usual: m.usual.filter(|_| known),
        });
        (measures.collect(), self.case.unread.get("history").cloned())
    }

    fn usual_of_program(&self, name: &str, what: What) -> Read<Option<Usual>> {
        let of = format!("program:{name}");
        let found = self.case.measure.iter().find(|m| m.of == of && m.what == what);
        self.case.read("history", found.and_then(|m| m.usual))
    }

    fn restart_needed(&self) -> Option<Vec<String>> {
        self.case.restart_needed.clone()
    }

    fn log(&self, from_us: u64, to_us: u64, stop: Stop, each: &mut dyn FnMut(Line)) -> Read<LogEnd> {
        while self.hold && !stop.now() {
            std::thread::sleep(Duration::from_millis(50));
        }
        let mut lines: Vec<&Line> = self
            .case
            .log
            .iter()
            .filter(|l| (from_us..=to_us).contains(&l.t_us))
            .collect();
        lines.sort_by_key(|l| std::cmp::Reverse(l.t_us));
        self.case.read("log", ())?;
        lines.into_iter().cloned().for_each(each);
        Ok(LogEnd {
            reached_us: from_us,
            ..LogEnd::default()
        })
    }

    fn changes(&self, from_us: u64, to_us: u64, _: Stop) -> Changes {
        let kind = |k: &str| match k {
            "upgraded" => Kind::Package(PackageChange::Upgraded),
            "device_lost" => Kind::DeviceLost,
            "began_failing" => Kind::BeganFailing,
            "installed" => Kind::Package(PackageChange::Installed),
            "device_added" => Kind::DeviceAdded,
            "unclean_end" => Kind::Event(crate::events::Kind::UncleanEnd),
            "file_written" => Kind::FileWritten,
            "unit_enabled" => Kind::UnitEnabled,
            other => panic!("no such change: {other}"),
        };
        let role = |r: &str| match r {
            "kernel" => Role::Kernel,
            "graphics" => Role::Graphics,
            "sound" => Role::Sound,
            other => panic!("no such role: {other}"),
        };
        let within = self.case.change.iter().filter(|c| (from_us..=to_us).contains(&c.at_us));
        Changes {
            changes: within
                .map(|c| Change {
                    when: When::at(c.at_us),
                    kind: kind(&c.kind),
                    name: c.name.clone(),
                    before: c.before.clone(),
                    after: c.after.clone(),
                    role: c.role.as_deref().map(role),
                    touches: touches(c),
                    more: 0,
                    with_packages: false,
                    source: changes::Source::Journal,
                })
                .collect(),
            ..Changes::default()
        }
    }

    fn start_up(&self) -> Read<StartUp> {
        self.case.read("start_up", self.case.start_up.clone())
    }

    fn holders(&self, node: &str, _: Stop) -> Read<Vec<Holder>> {
        let of = self.case.holder.iter().filter(|h| h.node == node);
        Ok(of
            .map(|h| Holder {
                pid: h.pid,
                name: h.name.clone(),
            })
            .collect())
    }

    fn about(&self, _: u32, _: u64) -> (Vec<String>, Vec<String>) {
        (self.case.about.clone(), Vec::new())
    }

    fn failed_run(&self, unit: &UnitFact, _: Option<u64>) -> Read<Option<Failed>> {
        let id = format!("{}:{}", if unit.user { "user" } else { "system" }, unit.name);
        let run = self.case.run.iter().find(|r| r.of == id).map(|r| r.ended.clone());
        self.case.read("log", run).and_then(|run| self.case.read("runs", run))
    }

    fn path(&self, path: &str) -> PathFact {
        let known = self.case.path.iter().find(|p| p.path == path).cloned();
        known.unwrap_or_else(|| PathFact {
            path: path.to_owned(),
            ..PathFact::default()
        })
    }

    fn port(&self, port: u16) -> Read<PortFact> {
        let known = self.case.port.iter().find(|p| p.port == port).cloned();
        self.case.read(
            "ports",
            known.unwrap_or_else(|| PortFact {
                port,
                ..PortFact::default()
            }),
        )
    }

    fn package_of(&self, path: &str) -> Option<String> {
        self.case.package.get(path).cloned()
    }

    fn common(&self, _: &AskedLine, _: Stop) -> Read<Common> {
        self.case.read("log", self.case.common.clone())
    }
}
