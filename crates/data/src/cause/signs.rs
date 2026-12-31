use std::collections::{BTreeMap, BTreeSet};

use super::areas::Areas;
use super::facts::*;
use super::failed::{ended, looping};
use super::words::{Symptom, tokens};
use super::world::{Body, Facts, News, Node, Program, Seen, World, kind, mentions};
use super::{Action, Evidence, Problem, Source, Thing, Try, YESTERDAY_US};
use crate::changes::{self, Change, Kind as ChangeKind, Role};
use crate::events::Kind as EventKind;
use crate::hardware::gib;
use crate::now;
use crate::startup::clean;
use crate::units::{Id, Verb, offered};

const MINUTE_US: u64 = 60_000_000;
const HOUR_US: u64 = 60 * MINUTE_US;
const DAY_US: u64 = 24 * HOUR_US;
const CRASH_RECENT_US: u64 = 2 * HOUR_US;
const NEWS_MIN_DAYS: f64 = 1.;
const CHANGE_BEFORE_US: u64 = 2 * DAY_US;
const OVER_USUAL: f64 = 1.5;
const EVIDENCE_LINES: usize = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Weight {
    Weak,
    Middle,
    Strong,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Sign {
    pub node: usize,
    pub problem: Problem,
    pub weight: Weight,
    pub at_us: Option<u64>,
    pub says: String,
    pub why: Vec<String>,
    pub evidence: Vec<Evidence>,
    pub tries: Vec<Try>,
    pub outside: bool,
    pub said: Vec<String>,
    /// When it last went well, if that is known, and when it first failed after that.
    pub began: Option<(Option<u64>, u64)>,
    /// What the line says that was asked about.
    pub of_line: bool,
}

pub struct Scope<'a> {
    pub facts: &'a Facts,
    pub world: &'a World,
    pub areas: &'a Areas,
    pub symptoms: &'a BTreeSet<Symptom>,
    pub moment: Option<u64>,
    pub asked: &'a [usize],
    pub broad: bool,
    pub absent: bool,
    pub line: Option<&'a AskedLine>,
}

pub fn say(text: &str) -> Try {
    Try::Say(text.to_owned())
}

pub fn ago(us: u64, now: u64) -> String {
    lasting(us, now).map_or_else(|| "a moment ago".into(), |time| format!("{time} ago"))
}

/// `None` for less than a minute and a half.
fn lasting(us: u64, now: u64) -> Option<String> {
    let s = now.saturating_sub(us) / 1_000_000;
    let (n, unit) = match s {
        0..=89 => return None,
        90..=5399 => ((s + 30) / 60, "minute"),
        5400..=129_599 => ((s + 1800) / 3600, "hour"),
        _ => ((s + 43_200) / 86_400, "day"),
    };
    Some(format!("{n} {unit}{}", if n == 1 { "" } else { "s" }))
}

// A command is only offered for a name that no shell can read as anything but a name.
pub fn plain(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('-')
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b"@._:-".contains(&b))
}

impl Scope<'_> {
    pub fn sign(&self, node: usize, problem: Problem, weight: Weight, at_us: Option<u64>, says: String) -> Sign {
        Sign {
            node,
            problem,
            weight,
            at_us,
            says,
            why: Vec::new(),
            evidence: Vec::new(),
            tries: Vec::new(),
            outside: false,
            said: Vec::new(),
            began: None,
            of_line: false,
        }
    }

    fn has(&self, symptom: Symptom) -> bool {
        self.symptoms.contains(&symptom)
    }

    fn seen(&self) -> Option<&Seen> {
        self.facts.log.as_ref()?.as_ref().ok()
    }

    pub fn signs(&self, reached: &BTreeMap<usize, u8>) -> Vec<Sign> {
        let mut out = Vec::new();
        for &i in reached.keys() {
            let node = &self.world.nodes[i];
            match &node.body {
                Body::Computer => self.restart(i, reached, &mut out),
                Body::Unit(u) => out.extend(self.unit(i, u)),
                Body::Program(p) => self.program(i, node, p, &mut out),
                Body::Device(d) => self.device(i, node, d, &mut out),
                Body::Lost { us } => out.push(self.lost(i, node, *us)),
                Body::Volume(v) => out.extend(self.volume(i, v)),
            }
        }
        if self.asked.contains(&0) && self.line.is_none_or(|l| l.at_us.is_some()) {
            self.computer(&mut out);
        }
        self.around(&mut out);
        self.news(reached, &mut out);
        if let Some(sign) = self.line.and_then(|l| self.line_sign(l)) {
            // where it is the reason of a failure that is told, it was said already
            let told = |s: &Sign| s.node == sign.node && s.evidence.iter().any(|e| e.text == sign.evidence[0].text);
            if !out.iter().any(|s| s.began.is_some() && told(s)) {
                out.retain(|s| !told(s));
                out.insert(0, Sign { of_line: true, ..sign });
            }
        }
        for sign in &mut out {
            self.changed_before(sign);
        }
        self.changed_alone(&mut out);
        out
    }

    // What is over by now, such as a service that failed and runs again, is only known from the changes.
    fn around(&self, out: &mut Vec<Sign>) {
        for c in self.changes().filter(|c| self.near_moment(c.when.to_us)) {
            let (node, problem, says) = match c.kind {
                ChangeKind::BeganFailing => {
                    let unit = self.world.nodes.iter().position(|n| Self::touches(c, n));
                    if unit.is_some_and(|i| out.iter().any(|s| s.node == i && s.began.is_some())) {
                        continue;
                    }
                    (
                        unit.unwrap_or(0),
                        Problem::Failed,
                        format!("{} failed.", clean(&c.name)),
                    )
                }
                ChangeKind::LinkLost => (0, Problem::LinkLost, format!("{} lost its connection.", clean(&c.name))),
                ChangeKind::Event(EventKind::Alert | EventKind::CriticalAlert) => {
                    (0, Problem::Alert, format!("sysman warned: {}.", clean(&c.name)))
                }
                _ => continue,
            };
            let mut sign = self.sign(node, problem, Weight::Strong, Some(c.when.to_us), says);
            sign.outside = c.kind == ChangeKind::LinkLost;
            sign.evidence.push(Evidence {
                source: Source::Changes,
                at_us: Some(c.when.to_us),
                text: self.change_text(c),
            });
            if let Body::Unit(u) = &self.world.nodes[node].body {
                sign.evidence.extend(self.unit_lines(u));
                sign.tries = self.unit_tries(u, false);
            }
            if sign.tries.is_empty() {
                sign.tries.push(say(
                    "Look at the log around that time, and tell sysman again if it happens again.",
                ));
            }
            out.push(sign);
        }
    }

    fn restart(&self, i: usize, reached: &BTreeMap<usize, u8>, out: &mut Vec<Sign>) {
        let Some(packages) = &self.facts.restart else {
            return;
        };
        let waits = reached.keys().any(|n| {
            matches!(&self.world.nodes[*n].body, Body::Device(d) if d.needs_driver && d.driver.is_none() && d.off.is_none())
        });
        let weight = if waits { Weight::Strong } else { return };
        let mut sign = self.sign(
            i,
            Problem::RestartNeeded,
            weight,
            None,
            "The computer must restart to finish an update; until then a device may get no driver.".into(),
        );
        let kernel = self.changes().filter(|c| c.role == Some(Role::Kernel)).last();
        sign.why.extend(kernel.map(|c| format!("{}.", self.change_text(c))));
        if !packages.is_empty() {
            sign.why.push(format!("Waiting for it: {}.", packages.join(", ")));
        }
        sign.tries.push(say("Save your work and restart the computer."));
        out.push(sign);
    }

    fn unit_lines(&self, u: &UnitFact) -> Vec<Evidence> {
        let lines = self.seen().into_iter().flat_map(|s| &s.recent);
        let own = lines.filter(|l| l.unit.as_deref() == Some(&u.name) && l.user == u.user);
        own.take(EVIDENCE_LINES).map(log_line).collect()
    }

    pub fn unit_tries(&self, u: &UnitFact, start: bool) -> Vec<Try> {
        let mut tries = Vec::new();
        let (verb, word) = if start {
            (Verb::Start, "start")
        } else {
            (Verb::Restart, "restart")
        };
        if u.load == "masked" {
            if plain(&u.name) {
                let (sudo, user) = if u.user { ("", " --user") } else { ("sudo ", "") };
                tries.push(Try::Copy {
                    command: format!("{sudo}systemctl{user} unmask {}", u.name),
                    says:
                        "Allows it to start again. Somebody or something forbade it on purpose, so find out why first."
                            .into(),
                });
            }
            return tries;
        }
        if plain(&u.name) && offered(verb, &u.name) {
            if u.user {
                let id = Id {
                    name: u.name.clone(),
                    user: true,
                };
                let action = if start { Action::Start(id) } else { Action::Restart(id) };
                let says = format!(
                    "{} {} for you only. Programs that use it may pause for a moment.",
                    capital(word),
                    u.name
                );
                tries.push(Try::Act { action, says });
            } else {
                tries.push(Try::Copy {
                    command: format!("sudo systemctl {word} {}", u.name),
                    says: format!(
                        "{} the service. It asks for an administrator's password.",
                        capital(word)
                    ),
                });
            }
        }
        if plain(&u.name) {
            let user = if u.user { "--user-unit" } else { "--unit" };
            tries.push(Try::Look {
                command: format!("journalctl --boot --lines 50 {user} {}", u.name),
                says: "Shows its last 50 log lines; it changes nothing.".into(),
            });
        }
        tries
    }

    fn unit(&self, i: usize, u: &UnitFact) -> Option<Sign> {
        // without the part it serves, a service that did not start is as it should be
        if self.absent && u.active == "inactive" {
            return None;
        }
        let source = if u.user {
            Source::UserServices
        } else {
            Source::SystemServices
        };
        let what = if u.description.is_empty() || u.description == u.name {
            u.name.clone()
        } else {
            format!("{} ({})", clean(&u.description), u.name)
        };
        let state = if u.active == u.sub {
            format!("{}: {}", u.name, u.active)
        } else {
            format!("{}: {} ({})", u.name, u.active, u.sub)
        };
        let result = u.result.as_deref().unwrap_or("");
        let direct = self.asked.contains(&i);
        let looping = looping(u, self.facts.now_us);
        let run = self.run(u);
        let failed = run.filter(|f| !f.dependency);
        let failed = failed.filter(|_| u.active == "failed" || looping || self.moment.is_some());
        let held = run.is_some_and(|f| f.dependency);
        let (how, is_told) = failed.map_or_else(
            || (ended(result, u.exit_status, ""), false),
            |f| self.how_it_ended(u, f),
        );
        let mut start = false;
        let (problem, mut weight, says) = if looping && self.moment.is_none() {
            let why = how.strip_prefix("failed: ").filter(|_| is_told);
            let why = why.map_or_else(String::new, |why| format!(": {why}"));
            (
                Problem::RestartLoop,
                Weight::Strong,
                format!("{what} keeps ending and starting again ({} times){why}.", u.restarts),
            )
        } else if u.active == "failed" && !held || failed.is_some() {
            (Problem::Failed, Weight::Strong, format!("{what} {how}."))
        } else if direct && u.load == "not-found" {
            (
                Problem::NotInstalled,
                Weight::Strong,
                format!("{} is not installed.", u.name),
            )
        } else if direct && u.load == "masked" {
            (
                Problem::Forbidden,
                Weight::Strong,
                format!("{what} is forbidden to start."),
            )
        } else if direct && (result == "dependency" || held) {
            (
                Problem::Dependency,
                Weight::Middle,
                format!("{what} was not started because something it needs did not start."),
            )
        } else if direct && u.active == "inactive" && u.skipped {
            (
                Problem::Condition,
                Weight::Middle,
                format!("{what} was not started because a condition it sets was not met."),
            )
        } else if direct && self.should_run(u) {
            start = true;
            let by_itself = if u.file_state.as_deref() == Some("disabled") {
                " and is not set to start by itself"
            } else {
                ""
            };
            (
                Problem::NotRunning,
                Weight::Strong,
                format!("{what} is not running{by_itself}."),
            )
        } else {
            return None;
        };
        // one that also failed on the days before is how this computer usually is, not what went wrong
        let began = self
            .changes()
            .filter(|c| c.kind == ChangeKind::BeganFailing && Self::touches(c, &self.world.nodes[i]))
            .map(|c| c.when.to_us)
            .max();
        if self.moment.is_some() && !direct && began.is_some_and(|t| !self.near_moment(t)) {
            return None;
        }
        if self.broad && self.moment.is_none() && !began.is_some_and(|t| self.is_since_yesterday(t)) {
            weight = Weight::Middle;
        }
        let at_us = failed
            .filter(|_| self.moment.is_some())
            .map(|f| f.end_us)
            .or(u.since_us);
        let mut sign = self.sign(i, problem, weight, at_us, says);
        sign.evidence.push(Evidence {
            source,
            at_us: u.since_us,
            text: state,
        });
        if let Some(f) = failed {
            self.tell_run(&mut sign, u, f, is_told);
            if u.active != "active" {
                sign.why.extend(u.since_us.map(|t| self.lasted(t)));
            }
            return Some(sign);
        }
        sign.evidence.extend(self.unit_lines(u));
        let own = self.seen().into_iter().flat_map(|s| &s.recent);
        let own = own.filter(|l| l.unit.as_deref() == Some(&u.name) && l.user == u.user && l.program != "systemd");
        sign.said = own.take(EVIDENCE_LINES).map(|l| l.text.clone()).collect();
        sign.why.extend(u.since_us.map(|t| self.lasted(t)));
        if u.load != "not-found" {
            sign.tries = self.unit_tries(u, start);
        }
        Some(sign)
    }

    fn lasted(&self, since_us: u64) -> String {
        match lasting(since_us, self.facts.now_us) {
            Some(time) => format!("It has been so for {time}."),
            None => "It has been so for a moment.".into(),
        }
    }

    // A service that starts when asked for, runs once, or was never switched on by anyone is idle, not broken.
    fn should_run(&self, u: &UnitFact) -> bool {
        u.active == "inactive"
            && u.load == "loaded"
            && u.name.ends_with(".service")
            && !u.one_shot
            && u.triggered_by.is_empty()
            && matches!(
                u.file_state.as_deref(),
                Some("enabled" | "enabled-runtime" | "disabled")
            )
    }

    fn device(&self, i: usize, node: &Node, d: &DeviceFact, out: &mut Vec<Sign>) {
        let label = clean(&node.label);
        let mut found = |problem, says: String, tries| {
            let mut sign = self.sign(i, problem, Weight::Strong, None, says.clone());
            sign.evidence.push(Evidence {
                source: if d.kind == "sound output" {
                    Source::Sound
                } else {
                    Source::Hardware
                },
                at_us: Some(self.facts.now_us),
                text: says,
            });
            sign.tries = tries;
            out.push(sign);
        };
        let direct = self.asked.contains(&i);
        if let Some(off) = &d.off {
            // over the whole computer, something switched off was most likely meant to be
            if self.broad {
                return;
            }
            let tries = match &d.turn_on {
                Some(command) => vec![Try::Copy {
                    command: command.clone(),
                    says: "Turns it on again. You can also do it in your desktop's settings.".into(),
                }],
                None => vec![say(
                    "Turn it on with the switch or key on the computer, or in its settings.",
                )],
            };
            found(Problem::SwitchedOff, format!("{label}: {off}."), tries);
        } else if d.needs_driver && d.driver.is_none() {
            let tries = vec![
                say("Install your system's updates and its package of device firmware, then restart the computer."),
                say("If the device is new, look whether its maker or your system offers a driver for it."),
            ];
            found(
                Problem::NoDriver,
                format!("{label} has no driver, so the system cannot use it."),
                tries,
            );
        }
        if let Some(down) = d.down.as_ref().filter(|_| direct) {
            let group = d.kind.rsplit_once("network").map_or(d.kind.as_str(), |_| "network");
            let another = self.world.of_kind(group).into_iter().any(|o| {
                o != i && matches!(&self.world.nodes[o].body, Body::Device(o) if o.down.is_none() && o.off.is_none())
            });
            if !another || self.asked.len() == 1 {
                let mut sign = self.sign(
                    i,
                    Problem::NotConnected,
                    Weight::Middle,
                    None,
                    format!("{label}: {down}."),
                );
                sign.tries.push(say(if d.kind.contains("wireless") {
                    "Choose a network in the network settings, then look again."
                } else {
                    "Check that both ends of the cable are in, then look again."
                }));
                sign.outside = true;
                out.push(sign);
            }
        }
        for m in self.measures(&node.thing) {
            let usual = m.usual;
            let (problem, weight, says, tries) = match m.what {
                What::LinkSpeed if usual.is_some_and(|u| m.now > 0. && m.now < u.typical * 0.6) => (
                    Problem::SlowLink,
                    Weight::Strong,
                    format!(
                        "{label} is connected at {:.0} Mbit/s; usually it is {:.0} Mbit/s.",
                        m.now,
                        usual.map_or(0., |u| u.typical)
                    ),
                    vec![say(
                        "Unplug the network cable at both ends and plug it in again; then try another cable or another port on the router.",
                    )],
                ),
                What::Signal if usual.is_some_and(|u| m.now < u.low - 8.) && m.now < -70. => (
                    Problem::WeakSignal,
                    Weight::Strong,
                    format!(
                        "{label}: the signal is much weaker than usual ({:.0} dBm, usually {:.0}).",
                        m.now,
                        usual.map_or(0., |u| u.typical)
                    ),
                    vec![say("Move nearer to the router, or move what stands between.")],
                ),
                What::Signal if usual.is_none() && m.now < -80. => (
                    Problem::WeakSignal,
                    Weight::Middle,
                    format!("{label}: the signal is weak ({:.0} dBm).", m.now),
                    vec![say("Move nearer to the router, or move what stands between.")],
                ),
                _ => continue,
            };
            let mut sign = self.sign(i, problem, weight, None, says);
            sign.evidence.push(measured(m, self.facts.now_us));
            sign.why.extend(usual.map(|u| compared(u.days)));
            sign.tries = tries;
            sign.outside = true;
            out.push(sign);
        }
        if direct && let Some(Ok(holders)) = self.facts.holders.get(&d.id) {
            for h in holders {
                let Some(p) = self.world.get(&Thing::Program(h.name.clone())) else {
                    continue;
                };
                let mut sign = self.sign(
                    p,
                    Problem::DeviceBusy,
                    Weight::Middle,
                    None,
                    format!(
                        "{} is using {label}, so another program may not get it.",
                        clean(&h.name)
                    ),
                );
                sign.evidence.push(Evidence {
                    source: Source::Holders,
                    at_us: Some(self.facts.now_us),
                    text: format!(
                        "{} (process {}) has {} open",
                        clean(&h.name),
                        h.pid,
                        d.node.as_deref().unwrap_or(&d.id)
                    ),
                });
                sign.tries.push(say(
                    "If that is not the program you want to use it in, close that program and try again.",
                ));
                out.push(sign);
            }
        }
    }

    fn lost(&self, i: usize, node: &Node, us: u64) -> Sign {
        let label = clean(&node.label);
        let mut sign = self.sign(
            i,
            Problem::Gone,
            Weight::Middle,
            Some(us),
            format!(
                "{label} is no longer there; it was last seen {}.",
                ago(us, self.facts.now_us)
            ),
        );
        if self.near_moment(us) {
            sign.weight = Weight::Strong;
        }
        sign.evidence.push(Evidence {
            source: Source::Changes,
            at_us: Some(us),
            text: format!("{label} disconnected"),
        });
        sign.tries.push(say(
            "If you did not unplug it, plug it in again, or try another port or cable.",
        ));
        sign.outside = true;
        sign
    }

    fn volume(&self, i: usize, v: &VolumeFact) -> Option<Sign> {
        const GB: u64 = 1_000_000_000;
        let share = v.available as f64 / v.total.max(1) as f64;
        let mount = clean(&v.mount);
        let left = format!("{} of {} left", gib(v.available), gib(v.total));
        let (weight, says) = if share < 0.02 || (v.available < GB && v.total > 10 * GB) {
            (Weight::Strong, format!("{mount} is full: {left}."))
        } else if let Some(days) = v.days_until_full {
            let when = now::full_in(days);
            (
                Weight::Middle,
                format!("{mount} will be full in {when} at this rate: {left}."),
            )
        } else if share < 0.05 && self.has(Symptom::Space) {
            (Weight::Middle, format!("{mount} is nearly full: {left}."))
        } else {
            return None;
        };
        let mut sign = self.sign(i, Problem::DiskFull, weight, None, says);
        sign.evidence.push(Evidence {
            source: Source::Disks,
            at_us: Some(self.facts.now_us),
            text: format!("{mount}: {left}"),
        });
        if let Some((grew, usual)) = v.grew_day.zip(v.usual_growth_day)
            && grew > 1e9
            && grew > usual.max(0.) * 3.
        {
            sign.why.push(format!(
                "In the last day {} were added; usually it is {} a day.",
                gib(grew as u64),
                gib(usual.max(0.) as u64)
            ));
        }
        let mut writers: Vec<(&str, u64)> = self.programs().map(|(n, p)| (n, p.write_bps)).collect();
        writers.sort_by_key(|w| std::cmp::Reverse(w.1));
        if let Some((name, bps)) = writers.first().filter(|w| w.1 > 1_000_000) {
            sign.why.push(format!(
                "Of all programs, {} writes the most now: {}, perhaps to another disk.",
                clean(name),
                rate(*bps)
            ));
        }
        sign.tries.push(say(
            "Open Disk usage to see which folders are largest, and empty the wastebasket.",
        ));
        Some(sign)
    }

    fn programs(&self) -> impl Iterator<Item = (&str, &Program)> {
        self.world.nodes.iter().filter_map(|n| match &n.body {
            Body::Program(p) => Some((n.label.as_str(), p)),
            _ => None,
        })
    }

    fn measures<'a>(&'a self, thing: &'a Thing) -> impl Iterator<Item = &'a Measure> {
        self.facts
            .measures
            .iter()
            .flat_map(|m| &m.0)
            .filter(move |m| m.thing == *thing)
    }

    fn program(&self, i: usize, node: &Node, p: &Program, out: &mut Vec<Sign>) {
        let label = clean(&node.label);
        let direct = self.asked.contains(&i);
        let lines = self.seen().into_iter().flat_map(|s| &s.recent);
        let ends: Vec<&Line> = lines
            .filter(|l| l.kind != LineKind::Message && l.program == node.label)
            .collect();
        if let Some(last) = ends.first().filter(|l| direct || self.is_recent(l.t_us)) {
            let memory = last.kind == LineKind::OutOfMemory;
            let says = if memory {
                format!(
                    "The system ended {label} {} because memory ran out.",
                    ago(last.t_us, self.facts.now_us)
                )
            } else {
                format!("{label} crashed {}.", ago(last.t_us, self.facts.now_us))
            };
            let mut sign = self.sign(
                i,
                if memory { Problem::OutOfMemory } else { Problem::Crashed },
                Weight::Strong,
                Some(last.t_us),
                says,
            );
            if ends.len() > 1 {
                sign.why
                    .push(format!("It happened {} times in the log that was read.", ends.len()));
            }
            sign.evidence = ends.iter().take(EVIDENCE_LINES).map(|l| log_line(l)).collect();
            if memory {
                sign.tries.push(say(
                    "Close programs or browser tabs you do not need before you start it again.",
                ));
            } else {
                sign.tries.push(say(
                    "Start it again. If it crashes again, install its updates, then try it without its add-ons.",
                ));
                if let Some(pid) = last.pid {
                    sign.tries.push(Try::Look {
                        command: format!("coredumpctl info {pid}"),
                        says: "Shows the crash report, for the makers of the program; it changes nothing.".into(),
                    });
                }
            }
            out.push(sign);
        }
        if direct && p.all.iter().any(|p| p.state == "T") {
            let mut sign = self.sign(
                i,
                Problem::Paused,
                Weight::Strong,
                None,
                format!("{label} is paused, so it does nothing."),
            );
            sign.tries.push(say(
                "Continue it from the Processes page, or from the terminal it was started in.",
            ));
            out.push(sign);
        }
        if direct && !p.all.is_empty() && p.all.iter().all(|p| p.replaced) {
            let mut sign = self.sign(
                i,
                Problem::OldVersion,
                Weight::Weak,
                None,
                format!("{label} still runs the version from before an update."),
            );
            sign.tries.push(say("Close it fully and open it again."));
            out.push(sign);
        }
        if direct && !self.asked.contains(&0) {
            out.extend(self.heavy(i, node, p, false));
            out.extend(self.heavy(i, node, p, true));
        }
    }

    fn is_recent(&self, us: u64) -> bool {
        self.moment
            .map_or(self.facts.now_us.saturating_sub(us) < CRASH_RECENT_US, |_| {
                self.near_moment(us)
            })
    }

    fn is_since_yesterday(&self, us: u64) -> bool {
        self.facts.now_us.saturating_sub(us) <= YESTERDAY_US
    }

    pub fn near_moment(&self, us: u64) -> bool {
        self.moment
            .is_some_and(|m| us + 15 * MINUTE_US >= m && us <= m + 2 * MINUTE_US)
    }

    fn end(&self, p: &Program) -> Option<Try> {
        let [one] = p.all.as_slice() else {
            return None;
        };
        // what a login session or a service holds may be the desktop itself
        let own = one.user_unit
            && one
                .unit
                .as_deref()
                .is_some_and(|u| u.ends_with(".scope") && !u.starts_with("session-"));
        (own && one.mine && one.pid > 1 && one.start_time > 0).then(|| Try::Act {
            action: Action::End {
                pid: one.pid,
                start_time: one.start_time,
            },
            says: format!("End {}. What was not saved in it is lost.", clean(&one.name)),
        })
    }

    // `None` when the use is as usual for this program, or small.
    fn heavy(&self, i: usize, node: &Node, p: &Program, memory: bool) -> Option<Sign> {
        let label = clean(&node.label);
        let usual = self
            .facts
            .usual
            .get(&(node.label.clone(), memory))
            .and_then(|u| u.as_ref().ok())
            .copied()
            .flatten();
        let cores = f64::from(self.facts.cores.max(1));
        let (now, least, what, show): (f64, f64, _, Box<dyn Fn(f64) -> String>) = if memory {
            (p.memory as f64, 1e9, "memory", Box::new(|v| gib(v as u64)))
        } else {
            let share = move |v: f64| {
                format!(
                    "{:.0} % of the processor",
                    (v / cores).max(if v > 0.5 { 1. } else { 0. })
                )
            };
            (p.cpu_pct?, 50., "processor", Box::new(share))
        };
        if now < least || usual.is_some_and(|u| now < u.high * OVER_USUAL) {
            return None;
        }
        let what = if memory { "memory" } else { what };
        let (weight, says) = match usual {
            Some(_) => (
                Weight::Middle,
                format!("{label} uses far more of the {what} than usual: {}.", show(now)),
            ),
            None => (Weight::Weak, format!("{label} uses much of the {what}: {}.", show(now))),
        };
        let problem = if memory { Problem::HighMemory } else { Problem::HighCpu };
        let mut sign = self.sign(i, problem, weight, None, says);
        sign.why.push(match usual {
            Some(u) => format!(
                "Its usual use is {}, seldom above {}. {}",
                show(u.typical),
                show(u.high),
                compared(u.days)
            ),
            None => "There is no history to tell whether that is usual for it.".into(),
        });
        sign.evidence.push(Evidence {
            source: Source::Programs,
            at_us: Some(self.facts.now_us),
            text: format!("{label}: {}", show(now)),
        });
        sign.tries
            .push(say("Look at what it is doing, and close it if you do not need it now."));
        if usual.is_some() {
            sign.tries.extend(self.end(p));
        }
        Some(sign)
    }

    fn often_heavy(&self, i: usize, node: &Node, p: &Program) -> Option<Sign> {
        let used = p.cpu_pct.filter(|c| *c >= 50.)? / f64::from(self.facts.cores.max(1));
        let label = clean(&node.label);
        let says = format!("{label} uses {used:.0} % of the processor, as it often does.");
        let mut sign = self.sign(i, Problem::HighCpu, Weight::Weak, None, says);
        sign.tries
            .push(say("Wait until it is done, or close it if you do not need it now."));
        Some(sign)
    }

    fn computer(&self, out: &mut Vec<Sign>) {
        let measure = |what| self.measures(&Thing::Computer).find(|m| m.what == what);
        let all = self.symptoms.is_empty();
        let now = self
            .moment
            .is_none_or(|m| self.facts.now_us.saturating_sub(m) < 5 * MINUTE_US);
        let cpu = measure(What::Cpu);
        let temperature = measure(What::Temperature);
        let hot = temperature.filter(|t| t.usual.is_some_and(|u| t.now > u.high + 5.) || t.now >= 95.);
        let busy = cpu.filter(|c| c.now >= 85.);
        let slow = all || self.has(Symptom::Slow);
        if now && (slow || self.has(Symptom::Hot)) {
            let warm = if self.has(Symptom::Hot) || all { hot } else { None };
            let lifted = |m: &&Measure| m.usual.is_none_or(|u| m.now > u.high);
            let raised = busy.filter(lifted).or(warm).or(cpu
                .filter(|_| self.has(Symptom::Hot))
                .filter(lifted)
                .filter(|c| c.now >= 30.));
            let mut found = false;
            if raised.is_some() || self.has(Symptom::Hot) {
                let mut top: Vec<(usize, &Node, &Program, f64)> = self.top(|p| p.cpu_pct.unwrap_or(0.));
                top.truncate(1);
                for (i, node, p, use_now) in top {
                    let Some(mut sign) = self.heavy(i, node, p, false).or_else(|| self.often_heavy(i, node, p)) else {
                        continue;
                    };
                    // a little load that may well be usual is not worth a word
                    if raised.is_none() && sign.weight == Weight::Weak {
                        continue;
                    }
                    let share = use_now / f64::from(self.facts.cores.max(1));
                    let much = cpu.is_none_or(|c| share >= c.now * 0.3);
                    if !much {
                        continue;
                    }
                    if let Some(r) = raised {
                        sign.weight = if sign.weight == Weight::Middle {
                            Weight::Strong
                        } else {
                            Weight::Middle
                        };
                        sign.why.insert(0, format!("{}.", reading(r)));
                        sign.evidence.push(measured(r, self.facts.now_us));
                    }
                    found = true;
                    out.push(sign);
                }
            }
            if let Some(r) = raised.filter(|_| !found) {
                let what = if r.what == What::Temperature {
                    "The computer is warmer than usual, and no single program explains it."
                } else {
                    "The processor is busy, but with many programs and not one."
                };
                let problem = if r.what == What::Temperature {
                    Problem::Hot
                } else {
                    Problem::HighCpu
                };
                let mut sign = self.sign(0, problem, Weight::Middle, None, what.into());
                sign.why.push(format!("{}.", reading(r)));
                sign.evidence.push(measured(r, self.facts.now_us));
                sign.tries.push(say(if r.what == What::Temperature {
                    "Look whether the air openings are free and clean, and whether the fans turn."
                } else {
                    "Close what you do not need, then look again."
                }));
                sign.outside = r.what == What::Temperature;
                out.push(sign);
            }
        }
        if now && slow {
            self.short_of_memory(measure(What::MemoryAvailablePct), measure(What::MemoryStall), out);
            if let Some(stall) = measure(What::DiskStall).filter(|m| m.now >= 40.) {
                let writer = self
                    .top(|p| p.write_bps as f64)
                    .into_iter()
                    .next()
                    .filter(|t| t.3 > 10e6);
                let (i, says) = match writer {
                    Some((i, n, ..)) => (
                        i,
                        format!("Programs wait for the disk, and {} writes the most.", clean(&n.label)),
                    ),
                    None => (0, "Programs wait for the disk.".into()),
                };
                let mut sign = self.sign(i, Problem::DiskWait, Weight::Middle, None, says);
                sign.evidence.push(measured(stall, self.facts.now_us));
                sign.tries
                    .push(say("Wait for a copy, backup or update to finish, then look again."));
                out.push(sign);
            }
        }
        if self.has(Symptom::StartUp) {
            out.extend(self.slow_start());
        }
        out.extend(self.stopped());
    }

    fn stopped(&self) -> Option<Sign> {
        let off = self.moment.is_none() && (self.symptoms.is_empty() || self.has(Symptom::Off));
        let mut ends: Vec<&Change> = self
            .changes()
            .filter(|c| c.kind == ChangeKind::Event(EventKind::UncleanEnd))
            .filter(|c| (off && self.is_since_yesterday(c.when.to_us)) || self.near_moment(c.when.to_us))
            .collect();
        ends.sort_by_key(|c| std::cmp::Reverse(c.when.to_us));
        let last = *ends.first()?;
        let mut sign = self.sign(
            0,
            Problem::PowerLoss,
            Weight::Strong,
            Some(last.when.to_us),
            format!(
                "The computer went off without shutting down {}: it lost power, froze or was forced to restart.",
                ago(last.when.to_us, self.facts.now_us)
            ),
        );
        sign.why
            .extend(last.name.split(" · ").filter_map(|part| match part.split_once(": ") {
                // what every ordinary restart leaves too says nothing
                Some(("reset reason", "software reset" | "ACPI power transition")) => None,
                Some(("reset reason", why)) => {
                    Some(format!("The hardware noted why it started again: {}.", clean(why)))
                }
                _ if part.starts_with("journal confirms") => {
                    Some("The log breaks off in the middle, with no sign of a shutdown.".into())
                }
                _ if part.contains("while suspended") => Some("It was asleep when it happened.".into()),
                _ => None,
            }));
        if sign.why.is_empty() {
            sign.why.push("The log holds no sign of a shutdown.".into());
        }
        let before: Vec<String> = ends[1..].iter().map(|c| ago(c.when.to_us, self.facts.now_us)).collect();
        if !before.is_empty() {
            sign.why.push(format!("It also happened {}.", before.join(" and ")));
        }
        sign.evidence = (ends.iter().take(EVIDENCE_LINES))
            .map(|c| Evidence {
                source: Source::History,
                at_us: Some(c.when.to_us),
                text: clean(&c.name),
            })
            .collect();
        sign.tries.push(say(
            "Check the plug and the power supply. A loose plug, a weak or old power supply, too much heat and changed BIOS settings all do this.",
        ));
        sign.tries.push(say(
            "Notice whether it happens under heavy use. If it does, the power supply or the cooling is the first suspect.",
        ));
        sign.outside = true;
        Some(sign)
    }

    fn short_of_memory(&self, free: Option<&Measure>, stall: Option<&Measure>, out: &mut Vec<Sign>) {
        let few = free.filter(|m| m.now <= 5.);
        let Some(short) = few.or(stall.filter(|m| m.now >= 10.)) else {
            return;
        };
        let Some((i, node, p, _)) = self.top(|p| p.memory as f64).into_iter().next() else {
            return;
        };
        let mut sign = match self.heavy(i, node, p, true) {
            Some(mut s) => {
                s.weight = if s.weight == Weight::Middle {
                    Weight::Strong
                } else {
                    Weight::Middle
                };
                s
            }
            None => self.sign(
                0,
                Problem::LowMemory,
                Weight::Middle,
                None,
                "Memory is nearly used up, by several programs together.".into(),
            ),
        };
        sign.why.insert(
            0,
            format!(
                "{}: {:.0} %.",
                if few.is_some() {
                    "Memory that is still free"
                } else {
                    "Time programs wait for memory"
                },
                short.now
            ),
        );
        sign.evidence.push(measured(short, self.facts.now_us));
        if sign.tries.is_empty() {
            sign.tries.push(say("Close programs or browser tabs you do not need."));
        }
        out.push(sign);
    }

    fn top(&self, by: impl Fn(&Program) -> f64) -> Vec<(usize, &Node, &Program, f64)> {
        let mut all: Vec<_> = self
            .world
            .nodes
            .iter()
            .enumerate()
            .filter_map(|(i, n)| match &n.body {
                Body::Program(p) => Some((i, n, p, by(p))),
                _ => None,
            })
            .collect();
        all.sort_by(|a, b| b.3.total_cmp(&a.3));
        all
    }

    fn slow_start(&self) -> Option<Sign> {
        let s = self.facts.start_up.as_ref()?.as_ref().ok()?;
        let over = match s.longest_usual_s.zip(s.usual_s) {
            Some((longest, usual)) => {
                (s.total_s > longest * 1.2 && s.total_s > usual + 10.).then_some(s.total_s - usual)?
            }
            None => (s.total_s >= 90.).then_some(s.total_s)?,
        };
        let why = match s.usual_s {
            Some(usual) => format!(
                "This start took {:.0} s; the {} before it took about {usual:.0} s.",
                s.total_s,
                s.starts.saturating_sub(1)
            ),
            None => format!(
                "This start took {:.0} s, and there is no earlier one to compare it with.",
                s.total_s
            ),
        };
        let held = s
            .units
            .iter()
            .filter(|u| u.on_path)
            .max_by(|a, b| a.took_s.total_cmp(&b.took_s));
        let mut sign = match held.filter(|u| u.took_s >= over * 0.3) {
            Some(u) => {
                let node = self.world.unit(&u.name, false).unwrap_or(0);
                let weight = if s.usual_s.is_some() {
                    Weight::Strong
                } else {
                    Weight::Middle
                };
                let mut sign = self.sign(
                    node,
                    Problem::SlowStart,
                    weight,
                    None,
                    format!("Start-up waited {:.0} s for {}.", u.took_s, clean(&u.name)),
                );
                if plain(&u.name) {
                    sign.tries.push(Try::Look {
                        command: format!("systemctl status {}", u.name),
                        says: "Shows what it does and its last messages; it changes nothing.".into(),
                    });
                }
                sign
            }
            None => self.sign(
                0,
                Problem::SlowStart,
                Weight::Middle,
                None,
                "Start-up took longer than usual, and no single service explains it.".into(),
            ),
        };
        sign.why.push(why);
        sign.evidence.push(Evidence {
            source: Source::StartUp,
            at_us: None,
            text: format!("Start-up: {:.0} s", s.total_s),
        });
        sign.tries.push(say(
            "Open Start-up to see the whole order, and restart once to see whether it happens again.",
        ));
        Some(sign)
    }

    fn news(&self, reached: &BTreeMap<usize, u8>, out: &mut Vec<Sign>) {
        let Some(seen) = self.seen() else {
            return;
        };
        for n in seen.news.iter().filter(|n| n.line.kind == LineKind::Message) {
            let Some((node, links)) = self.news_node(n, reached) else {
                continue;
            };
            let known =
                self.areas.all.iter().flat_map(|a| &a.message).find(|m| {
                    (n.line.kernel || n.line.unit.is_some()) && n.line.text.to_lowercase().contains(&m.contains)
                });
            let new = n.before.is_none() && seen.compared_days >= NEWS_MIN_DAYS;
            if !new && n.before.is_none() {
                continue;
            }
            // a routine warning comes and goes with use; only errors are compared by how often they come
            if n.before.is_some() && n.line.priority > 3 {
                continue;
            }
            let bad = n.line.priority <= 3 && n.count >= 2;
            let weight = if bad && links <= 1 {
                Weight::Middle
            } else {
                Weight::Weak
            };
            // a warning of a mere neighbour says too little to be shown
            if weight == Weight::Weak && links > 0 {
                continue;
            }
            let label = clean(&self.world.nodes[node].label);
            let days = compared_words(seen.compared_days);
            let what = if n.line.priority <= 3 { "an error" } else { "a warning" };
            let says = match (known, n.before) {
                (Some(m), _) => format!("{label}: {}", m.means),
                (None, None) => format!("{label} writes {what} to the log that was not there in the {days} before."),
                (None, Some(_)) => {
                    format!("{label} writes {what} to the log far more often than in the {days} before.")
                }
            };
            let mut sign = self.sign(node, Problem::LogErrors, weight, Some(n.first_us), says);
            sign.why.push(format!(
                "It was written {}, first {}.",
                times(n.count),
                ago(n.first_us, self.facts.now_us)
            ));
            sign.evidence.push(log_line(&n.line));
            sign.tries.extend(known.and_then(|m| m.r#try.clone()).map(Try::Say));
            if known.is_none() {
                sign.tries.push(say(
                    "Search the web for the exact message below, together with the name of the device or program.",
                ));
            }
            out.push(sign);
        }
    }

    fn news_node(&self, n: &News, reached: &BTreeMap<usize, u8>) -> Option<(usize, u8)> {
        let own = |node: &Node| match &node.thing {
            Thing::Unit { name, user } => n.line.unit.as_ref() == Some(name) && n.line.user == *user,
            Thing::Program(name) => n.line.unit.is_none() && !n.line.kernel && n.line.program == *name,
            Thing::Device(_) => n.line.kernel && mentions(node, &n.line.text),
            _ => false,
        };
        let found = reached.iter().filter(|(i, _)| own(&self.world.nodes[**i]));
        // the card a message begins with is meant, not the plug it names
        let first = |i: usize| match &self.world.nodes[i].body {
            Body::Device(d) => d
                .names
                .iter()
                .filter_map(|name| n.line.text.find(name.as_str()))
                .min()
                .unwrap_or(usize::MAX),
            _ => 0,
        };
        found.min_by_key(|(i, d)| (first(**i), **d)).map(|(i, d)| (*i, *d))
    }

    pub fn changes(&self) -> impl Iterator<Item = &Change> {
        self.facts.changes.iter().flat_map(|c| &c.changes)
    }

    pub fn change_text(&self, c: &Change) -> String {
        let comma = if matches!(c.kind, ChangeKind::Event(_)) {
            ","
        } else {
            ""
        };
        format!("{}{comma} {}", clean(&c.says()), ago(c.when.to_us, self.facts.now_us))
    }

    fn is_edit(c: &Change) -> bool {
        matches!(
            c.kind,
            ChangeKind::Package(_)
                | ChangeKind::Kernel
                | ChangeKind::Firmware
                | ChangeKind::FileWritten
                | ChangeKind::UnitMasked
                | ChangeKind::UnitLinkRemoved
        ) && !(c.with_packages && !matches!(c.kind, ChangeKind::Package(_)))
    }

    fn touches(c: &Change, node: &Node) -> bool {
        let Thing::Unit { name, user } = &node.thing else {
            return false;
        };
        let unit = changes::Thing::Unit {
            name: name.clone(),
            user: *user,
        };
        c.touches.contains(&unit)
    }

    fn concerns(&self, c: &Change, i: usize) -> bool {
        let node = &self.world.nodes[i];
        if matches!(node.body, Body::Computer | Body::Lost { .. } | Body::Volume(_)) {
            return false;
        }
        let of = kind(node);
        let role = match c.role {
            Some(Role::Graphics) => of.contains("graphics") || of.contains("display"),
            Some(Role::Sound) => of.contains("sound"),
            Some(Role::Bluetooth) => of.contains("bluetooth"),
            Some(Role::Network) => of.contains("network"),
            Some(Role::Kernel | Role::Firmware) => !of.is_empty() && of != "sound output",
            _ => false,
        };
        let touched = Self::touches(c, node);
        let package = tokens(&c.name);
        let stem = tokens(node.stem());
        role || touched
            || self.is_own(c, node)
            || (matches!(c.kind, ChangeKind::Package(_)) && !stem.is_empty() && package.starts_with(&stem))
    }

    // its package, its unit file, and the settings under its name or named in its command
    fn is_own(&self, c: &Change, node: &Node) -> bool {
        let Body::Unit(u) = &node.body else { return false };
        let id = Id {
            name: u.name.clone(),
            user: u.user,
        };
        let stem = node.stem().split('@').next().unwrap_or_default();
        let folder = std::path::Path::new("/etc").join(stem);
        c.touches.iter().any(|t| match t {
            changes::Thing::Path(path) => {
                u.files.iter().any(|f| path.as_path() == std::path::Path::new(f))
                    || (!stem.is_empty()
                        && (path.starts_with(&folder) || path.as_os_str() == format!("/etc/{stem}.conf").as_str()))
            }
            changes::Thing::Package(name) => {
                let bare = name.split(':').next().unwrap_or(name);
                self.facts.packages.get(&id).is_some_and(|p| p == bare)
            }
            _ => false,
        })
    }

    fn changed_before(&self, sign: &mut Sign) {
        let Some(at) = sign.at_us.filter(|_| sign.node != 0) else {
            return;
        };
        let (worked, at) = sign.began.unwrap_or((None, at));
        let from = worked.unwrap_or(at.saturating_sub(CHANGE_BEFORE_US));
        let near = self
            .changes()
            .filter(|c| Self::is_edit(c) && (from..=at).contains(&c.when.to_us) && self.concerns(c, sign.node));
        let change = near.max_by_key(|c| c.when.to_us);
        let now = self.facts.now_us;
        let worked = worked.map(|t| format!("It last started well {}.", ago(t, now)));
        let Some(c) = change else {
            sign.why.extend(worked);
            return;
        };
        let what = self.change_text(c);
        sign.evidence.push(Evidence {
            source: Source::Changes,
            at_us: Some(c.when.to_us),
            text: what.clone(),
        });
        match worked {
            Some(worked) => (sign.why).insert(
                0,
                format!("{worked} Then {what}, and from its next start on it failed."),
            ),
            None => sign.why.push(format!("Not long before it began, {what}.")),
        }
        let looks = sign.tries.iter().position(|t| matches!(t, Try::Look { .. }));
        sign.tries.insert(
            looks.unwrap_or(sign.tries.len()),
            say("If it began with that change, look for a newer update, or go back to the version before."),
        );
    }

    // A change without a fault is only shown for the thing itself, and as a weak sign.
    fn changed_alone(&self, out: &mut Vec<Sign>) {
        if self.moment.is_some() || self.has(Symptom::About) || self.has(Symptom::Changed) {
            return;
        }
        for &i in self.asked.iter().filter(|i| **i != 0) {
            let own = self
                .changes()
                .filter(|c| Self::is_edit(c) && self.facts.now_us.saturating_sub(c.when.to_us) <= CHANGE_BEFORE_US);
            if let Some(c) = own.filter(|c| self.concerns(c, i)).max_by_key(|c| c.when.to_us) {
                let mut sign = self.sign(
                    i,
                    Problem::Changed,
                    Weight::Weak,
                    None,
                    format!("{}, and nothing else about it is unusual.", self.change_text(c)),
                );
                sign.evidence.push(Evidence {
                    source: Source::Changes,
                    at_us: Some(c.when.to_us),
                    text: self.change_text(c),
                });
                sign.tries.push(say(
                    "If the trouble began with that change, look for a newer update, or go back to the version before.",
                ));
                out.push(sign);
            }
        }
    }
}

fn compared_words(days: f64) -> String {
    match days.round() as u64 {
        0 | 1 => "day".into(),
        n => format!("{n} days"),
    }
}

fn compared(days: f64) -> String {
    format!("Compared with the {} before.", compared_words(days))
}

pub fn times(n: u64) -> String {
    match n {
        1 => "once".into(),
        n => format!("{n} times"),
    }
}

fn capital(word: &str) -> String {
    let mut chars = word.chars();
    chars
        .next()
        .map_or_else(String::new, |c| c.to_uppercase().chain(chars).collect())
}

pub fn reading(m: &Measure) -> String {
    let unit = if m.what == What::Temperature { "°C" } else { "%" };
    let usual = m.usual.map_or(String::new(), |u| {
        format!(
            " (usually {:.0}, most of the time between {:.0} and {:.0})",
            u.typical, u.low, u.high
        )
    });
    format!("{}: {:.0} {unit} now{usual}", clean(&m.label), m.now)
}

pub fn rate(bytes: u64) -> String {
    match bytes as f64 {
        b if b >= 1e6 => format!("{:.1} MB a second", b / 1e6),
        b => format!("{:.0} kB a second", b / 1e3),
    }
}

fn log_line(l: &Line) -> Evidence {
    Evidence {
        source: Source::Log,
        at_us: Some(l.t_us),
        text: clean(&journal::redact::line(&l.text)),
    }
}

fn measured(m: &Measure, now_us: u64) -> Evidence {
    Evidence {
        source: Source::History,
        at_us: Some(now_us),
        text: format!("{}: {:.1}", clean(&m.label), m.now),
    }
}
