use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use super::facts::*;
use super::signs::{Sign, Weight};
use super::words::Symptom;
use super::world::{Facts, Seen};
use super::{Areas, Evidence, Look, Problem, Start, Thing, machine};
use crate::changes::{Changes, Kind, Subject};
use crate::events::Kind as EventKind;
use crate::units::Id;

const BUDGET: Duration = Duration::from_secs(15);
/// Looks that are no further apart than this leave no gap between them.
const REGULAR_US: u64 = 2 * 3_600_000_000;
/// Some of what is recorded is written a little after it happened.
const LATE_US: u64 = 5 * 60_000_000;
const CLOSED: &str = "sysman was not open";
const SHORT: &str = "the log does not reach back that far";
const NO_USUAL: &str = "There is no history yet to tell what is usual";
const NOT_THERE: &str = "It is not there now";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Again {
    Back {
        at_us: u64,
        says: Option<String>,
        evidence: Vec<Evidence>,
    },
    /// It did not happen from then on; `before` is why nothing is known of the time before.
    Not {
        from_us: u64,
        before: &'static str,
    },
    Unseen(String),
}

/// The kind of trouble by its name, where it can be looked for with this thing alone.
fn problem(kind: &str, thing: &Thing) -> Option<Problem> {
    use Problem::*;
    let all: &[Problem] = match thing {
        Thing::Computer => &[HighCpu, LowMemory, Hot, DiskWait, PowerLoss, SlowStart],
        Thing::Unit { .. } => &[
            Failed,
            RestartLoop,
            NotInstalled,
            Forbidden,
            Dependency,
            Condition,
            NotRunning,
            SlowStart,
        ],
        Thing::Program(_) => &[Crashed, OutOfMemory, Paused, OldVersion, HighCpu, HighMemory, DiskWait],
        Thing::Device(_) => &[SwitchedOff, NoDriver, NotConnected, SlowLink, WeakSignal, Gone],
        Thing::Mount(_) => &[DiskFull],
        Thing::Process { .. } => &[],
    };
    all.iter().copied().find(|p| p.name() == kind)
}

pub fn can_look(kind: &str, thing: &Thing) -> bool {
    problem(kind, thing).is_some()
}

/// Whether the same trouble with the same thing happened after `after_us`, and when it was looked. Everything up to
/// `looked_us` was looked at before. Blocks: call it off the UI thread.
pub fn again(signs: &[(&str, &Thing)], after_us: u64, looked_us: u64, cancel: &AtomicBool) -> (u64, Vec<Again>) {
    again_with(&*machine(), &Areas::load(), signs, after_us, looked_us, cancel)
}

fn again_with(
    machine: &dyn Machine,
    areas: &Areas,
    signs: &[(&str, &Thing)],
    after_us: u64,
    looked_us: u64,
    cancel: &AtomicBool,
) -> (u64, Vec<Again>) {
    let now_us = machine.now_us();
    let look = Search {
        machine,
        areas,
        after_us,
        // after a clock was set back nothing is known of the time that comes again
        looked_us: if looked_us > now_us { after_us } else { looked_us },
        now_us,
        cancel,
    };
    let found = signs.iter().map(|(kind, thing)| {
        if now_us <= after_us {
            return Again::Unseen("The clock of this computer was set back".into());
        }
        match problem(kind, thing) {
            Some(problem) => look.one(problem, thing).unwrap_or_else(Again::Unseen),
            None => Again::Unseen("sysman cannot look for this by itself".into()),
        }
    });
    (now_us, found.collect())
}

struct Search<'a> {
    machine: &'a dyn Machine,
    areas: &'a Areas,
    after_us: u64,
    looked_us: u64,
    now_us: u64,
    cancel: &'a AtomicBool,
}

impl Search<'_> {
    fn one(&self, problem: Problem, thing: &Thing) -> Read<Again> {
        match (problem, thing) {
            (Problem::SlowStart, _) => self.slow_start(thing),
            (_, Thing::Unit { name, user }) => self.unit(problem, thing, name, *user),
            (Problem::Crashed | Problem::OutOfMemory, _) => self.ended(problem, thing),
            (_, Thing::Program(name)) => self.program(problem, thing, name),
            (Problem::Gone, _) => self.gone(thing),
            (_, Thing::Device(id)) => self.device(problem, thing, id),
            (Problem::PowerLoss, _) => self.power_loss(),
            (_, Thing::Mount(_)) => self.volume(thing),
            _ => self.computer(problem),
        }
    }

    fn unit(&self, problem: Problem, thing: &Thing, name: &str, user: bool) -> Read<Again> {
        let unit = self.machine.unit(name, user)?;
        let fails = matches!(problem, Problem::Failed | Problem::RestartLoop);
        if fails && unit.active == "active" && unit.since_us.is_some_and(|t| t <= self.looked_us) {
            return Ok(self.not_since(self.looked_us, CLOSED));
        }
        let run = self.machine.failed_run(&unit, None);
        let id = Id {
            name: name.to_owned(),
            user,
        };
        let mut facts = self.facts();
        facts.details.insert(id.clone(), Ok(unit));
        facts.runs.insert(id, run.clone());
        let failures = [Problem::Failed, Problem::RestartLoop];
        if fails
            && let Ok(Some(run)) = &run
            && run.end_us > self.after_us
        {
            if run.dependency {
                return Err("Something it needs did not start, so it was not tried".into());
            }
            if let Some(sign) = self.sign(&facts, thing, Some(run.end_us), &failures) {
                return Ok(self.back(sign, run.end_us, true));
            }
        }
        let same: &[Problem] = match problem {
            Problem::NotRunning => &[
                Problem::NotRunning,
                Problem::Failed,
                Problem::RestartLoop,
                Problem::Dependency,
                Problem::Condition,
            ],
            _ if fails => &failures,
            _ => &[problem],
        };
        match self.sign(&facts, thing, None, same) {
            Some(sign) if sign.at_us.is_some_and(|t| t <= self.after_us) => {
                Err("It is still as it was before, so nothing new can be seen".into())
            }
            Some(sign) => {
                let at_us = sign.at_us.unwrap_or(self.now_us);
                Ok(self.back(sign, at_us, true))
            }
            None if fails => {
                run?;
                Ok(self.not_since(self.log(|_| false)?.1.reached_us, SHORT))
            }
            None => Ok(self.not_now()),
        }
    }

    fn ended(&self, problem: Problem, thing: &Thing) -> Read<Again> {
        let kind = match problem {
            Problem::OutOfMemory => LineKind::OutOfMemory,
            _ => LineKind::Crash,
        };
        let (recent, end) = self.log(|line| line.kind == kind)?;
        let mut facts = self.facts();
        facts.log = Some(Ok(Seen {
            recent,
            ..Seen::default()
        }));
        if let Some(sign) = self.sign(&facts, thing, None, &[problem]) {
            let at_us = sign.at_us.unwrap_or(self.now_us);
            return Ok(self.back(sign, at_us, false));
        }
        let harmless = end.cut || (end.only_crashes && problem == Problem::OutOfMemory);
        match end.unread.filter(|_| !harmless) {
            Some(why) => Err(why),
            None => Ok(self.not_since(end.reached_us, SHORT)),
        }
    }

    fn program(&self, problem: Problem, thing: &Thing, name: &str) -> Read<Again> {
        let mut facts = self.facts();
        let (rows, unread) = self.machine.processes();
        if rows.is_empty() {
            return Err(unread.unwrap_or_else(|| "The running programs could not be read".into()));
        }
        let own: Vec<&ProcessFact> = rows.iter().filter(|p| p.name == name).collect();
        if own.is_empty() {
            return Ok(self.not_now());
        }
        if problem == Problem::HighCpu && own.iter().all(|p| p.cpu_pct.is_none()) {
            return Err(unread.unwrap_or_else(|| "How much it uses is not known".into()));
        }
        facts.programs = Some((rows, None));
        if let Problem::HighCpu | Problem::HighMemory = problem {
            let memory = problem == Problem::HighMemory;
            let what = if memory { What::Memory } else { What::Cpu };
            let usual = self.machine.usual_of_program(name, what)?;
            facts.usual.insert((name.to_owned(), memory), Ok(usual));
        }
        if problem == Problem::DiskWait {
            self.measure(&mut facts, &Thing::Computer, &[What::DiskStall])?;
        }
        match self.sign(&facts, thing, None, &[problem]) {
            Some(sign) if sign.weight == Weight::Weak && problem != Problem::OldVersion => Err(NO_USUAL.into()),
            Some(sign) => Ok(self.back(sign, self.now_us, true)),
            None => Ok(self.not_now()),
        }
    }

    fn device(&self, problem: Problem, thing: &Thing, id: &str) -> Read<Again> {
        let mut facts = self.facts();
        if id == "sound:output" {
            facts.sound = Some(Ok(self.machine.sound_output()?));
        } else {
            facts.devices = Some(Ok(self.machine.devices()?));
        }
        let there = |d: &&DeviceFact| d.id == id;
        let mut devices = facts.devices.iter().flatten().flatten();
        if devices.find(there).is_none() && facts.sound.iter().flatten().flatten().find(there).is_none() {
            return Err(NOT_THERE.into());
        }
        let measured = match problem {
            Problem::SlowLink => self.measure(&mut facts, thing, &[What::LinkSpeed])?,
            Problem::WeakSignal => self.measure(&mut facts, thing, &[What::Signal])?,
            _ => true,
        };
        match self.sign(&facts, thing, None, &[problem]) {
            Some(sign) => Ok(self.back(sign, self.now_us, true)),
            None if !measured => Err(NO_USUAL.into()),
            None => Ok(self.not_now()),
        }
    }

    fn gone(&self, thing: &Thing) -> Read<Again> {
        let mut facts = self.facts();
        facts.changes = Some(self.changes(Subject::Devices)?);
        match self.sign(&facts, thing, None, &[Problem::Gone]) {
            Some(sign) if sign.at_us.is_some_and(|t| t > self.after_us) => {
                let at_us = sign.at_us.unwrap_or(self.now_us);
                Ok(self.back(sign, at_us, false))
            }
            _ => Ok(self.not_since(self.looked_us, CLOSED)),
        }
    }

    fn volume(&self, thing: &Thing) -> Read<Again> {
        let mut facts = self.facts();
        facts.volumes = Some(Ok(self.machine.volumes()?));
        let mut mounts = facts.volumes.iter().flatten().flatten().map(|v| &v.mount);
        if !mounts.any(|m| matches!(thing, Thing::Mount(own) if own == m)) {
            return Err(NOT_THERE.into());
        }
        match self.sign(&facts, thing, None, &[Problem::DiskFull]) {
            Some(sign) => Ok(self.back(sign, self.now_us, true)),
            None => Ok(self.not_now()),
        }
    }

    fn power_loss(&self) -> Read<Again> {
        // the collector notes it at its next start
        self.measure(&mut self.facts(), &Thing::Computer, &[What::Cpu])
            .map_err(|_| "The collector is not running".to_owned())?;
        let mut facts = self.facts();
        let changes = self.changes(Subject::Events)?;
        let ends = changes
            .changes
            .iter()
            .filter(|c| c.kind == Kind::Event(EventKind::UncleanEnd));
        let last = ends.map(|c| c.when.to_us).filter(|t| *t > self.after_us).max();
        facts.changes = Some(changes);
        let sign = last.and_then(|t| Some((self.sign(&facts, &Thing::Computer, Some(t), &[Problem::PowerLoss])?, t)));
        Ok(match sign {
            Some((sign, at_us)) => self.back(sign, at_us, false),
            None => self.not_since(self.looked_us, CLOSED),
        })
    }

    fn slow_start(&self, thing: &Thing) -> Read<Again> {
        let start_up = self.machine.start_up()?;
        let began_us = start_up.began_us.ok_or("When the computer started is not known")?;
        if began_us <= self.after_us {
            return Ok(self.not_since(self.looked_us, CLOSED));
        }
        let mut facts = self.facts();
        if let Thing::Unit { name, user } = thing {
            let id = Id {
                name: name.clone(),
                user: *user,
            };
            facts.details.insert(id, Ok(self.machine.unit(name, *user)?));
        }
        facts.start_up = Some(Ok(start_up));
        Ok(match self.sign(&facts, thing, None, &[Problem::SlowStart]) {
            Some(sign) => self.back(sign, began_us, true),
            None => self.not_since(began_us, CLOSED),
        })
    }

    /// Of the whole computer: only what is measured is told, as no single program is looked for.
    fn computer(&self, problem: Problem) -> Read<Again> {
        let mut facts = self.facts();
        let what: &[What] = match problem {
            Problem::Hot => &[What::Temperature],
            Problem::LowMemory => &[What::MemoryAvailablePct, What::MemoryStall],
            Problem::DiskWait => &[What::DiskStall],
            _ => &[What::Cpu],
        };
        let measured = self.measure(&mut facts, &Thing::Computer, what)?;
        if problem == Problem::LowMemory {
            facts.programs = Some(self.machine.processes());
        }
        match self.sign(&facts, &Thing::Computer, None, &[problem, Problem::HighMemory]) {
            Some(sign) => Ok(self.back(sign, self.now_us, false)),
            None if problem == Problem::Hot && !measured => Err(NO_USUAL.into()),
            None => Ok(self.not_now()),
        }
    }

    fn facts(&self) -> Facts {
        Facts {
            now_us: self.now_us,
            cores: self.machine.cores(),
            ..Facts::default()
        }
    }

    fn stop(&self) -> Stop<'_> {
        Stop {
            cancel: self.cancel,
            deadline: Instant::now() + BUDGET,
        }
    }

    fn from(&self) -> u64 {
        self.looked_us.saturating_sub(LATE_US).max(self.after_us)
    }

    fn log(&self, keep: impl Fn(&Line) -> bool) -> Read<(Vec<Line>, LogEnd)> {
        let mut lines = Vec::new();
        let end = self.machine.log(self.from(), self.now_us, self.stop(), &mut |line| {
            if keep(&line) {
                lines.push(line);
            }
        })?;
        Ok((lines, end))
    }

    fn changes(&self, subject: Subject) -> Read<Changes> {
        let changes = self.machine.happened(self.from(), self.now_us, self.stop());
        let unread = changes.checked.iter().filter(|c| c.subject == subject);
        match unread.filter_map(|c| c.unread.clone()).next() {
            Some(why) => Err(why),
            None => Ok(changes),
        }
    }

    /// Adds only these measures; true when it is known what is usual for the first of them.
    fn measure(&self, facts: &mut Facts, thing: &Thing, what: &[What]) -> Read<bool> {
        let (mut measures, unread) = self.machine.measures();
        measures.retain(|m| m.thing == *thing && what.contains(&m.what));
        let first = measures.iter().find(|m| m.what == what[0]);
        let Some(first) = first else {
            return Err(unread.unwrap_or_else(|| "It is not measured now".into()));
        };
        let usual = first.usual.is_some();
        facts.measures = Some((measures, None));
        Ok(usual)
    }

    fn sign(&self, facts: &Facts, thing: &Thing, moment: Option<u64>, same: &[Problem]) -> Option<Sign> {
        let start = Start::Thing {
            thing: thing.clone(),
            at_us: moment,
        };
        let mut look = Look::new(&start, moment, facts, self.areas);
        let node = *look.asked.first()?;
        match same {
            [Problem::DiskFull] => drop(look.words.symptoms.insert(Symptom::Space)),
            [Problem::SlowStart] => {
                look.words.symptoms.insert(Symptom::StartUp);
                look.asked.push(0);
            }
            [Problem::DiskWait] => look.asked.push(0),
            _ => {}
        }
        let signs = look.scope(&start, self.areas).signs(&look.reached);
        let of = |s: &Sign| node == 0 || s.node == node;
        signs.into_iter().find(|s| of(s) && same.contains(&s.problem))
    }

    /// `says` where the sentence stays true as time goes on.
    fn back(&self, sign: Sign, at_us: u64, says: bool) -> Again {
        let after = |e: &Evidence| e.at_us.is_none_or(|t| t > self.after_us);
        let evidence: Vec<Evidence> = sign.evidence.into_iter().filter(after).collect();
        Again::Back {
            at_us,
            says: Some(sign.says).filter(|s| evidence.is_empty() || (says && evidence.iter().all(|e| e.text != *s))),
            evidence,
        }
    }

    fn not_since(&self, us: u64, before: &'static str) -> Again {
        Again::Not {
            from_us: us.max(self.looked_us),
            before,
        }
    }

    /// For what is only seen while it lasts.
    fn not_now(&self) -> Again {
        let regular = self.now_us - self.looked_us <= REGULAR_US;
        self.not_since(if regular { self.looked_us } else { self.now_us }, CLOSED)
    }
}

#[cfg(test)]
mod tests;
