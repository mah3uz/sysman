use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::{Duration, Instant};

use super::handling::line;
use super::hold::{self, Bin, Found, Held, Refused, STOPPED, Seen, Stop, Thrown};
use super::{Disk, Doubt, Env, Item, Level, Place, Removal, Space, caches, cargo, developer, find_files, own, trash};

#[cfg(any(test, debug_assertions, feature = "test-support"))]
#[cfg_attr(any(test, feature = "test-support"), allow(dead_code))]
pub mod made_up;
#[cfg(test)]
mod tests;

const STEP_LIMIT: Duration = Duration::from_secs(30 * 60);
const POLL: Duration = Duration::from_millis(100);
const LOOK_AFTER: Duration = Duration::from_secs(10);
const REPLACED: &str = "Another folder has taken its place since sysman looked.";
/// These give space back some time after the files are gone.
const LATER: [&str; 5] = ["btrfs", "bcachefs", "zfs", "xfs", "f2fs"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Does {
    /// Removes for good what was in this Trash when it was listed.
    Empty,
    Tool {
        program: &'static str,
        words: Vec<OsString>,
    },
    /// Removes the folder for good, as the Trash can't take it.
    Delete,
    Trash,
}

#[derive(Debug)]
pub struct Step {
    pub id: String,
    pub name: String,
    pub loses: String,
    pub does: Does,
    pub paths: Vec<PathBuf>,
    pub bytes: u64,
    pub disk: Option<Disk>,
    /// Each has to be said yes to, see `Plan::your_decision` and `Plan::for_good`.
    pub warnings: Vec<String>,
    place: Place,
    seen: Vec<Seen>,
    item: Item,
}

impl Step {
    fn of(item: &Item) -> Result<Self, String> {
        let handling = item.handling();
        if let Some(why) = handling.blocked {
            return Err(why);
        }
        let does = match &item.removal {
            Removal::Trash => Does::Trash,
            Removal::Delete { .. } => Does::Delete,
            Removal::Empty => Does::Empty,
            Removal::Tool { program, words } => Does::Tool {
                program,
                words: words.clone(),
            },
            _ => return Err("sysman doesn't do this one.".into()),
        };
        // a tool cleans at once and for good, which is never done with what may be needed
        if item.level == Level::YourDecision && matches!(does, Does::Tool { .. }) {
            return Err("sysman doesn't do this one.".into());
        }
        Ok(Self {
            id: item.id.clone(),
            name: item.name.clone(),
            loses: item.loses.clone(),
            does,
            paths: item.paths.clone(),
            bytes: item.bytes.unwrap_or(0),
            disk: item.disk.clone(),
            warnings: handling.warnings,
            place: item.place.ok_or("sysman doesn't do this one.")?,
            seen: item.seen.clone(),
            item: item.clone(),
        })
    }

    fn needs(&self) -> Option<Kind> {
        match self.does {
            Does::Delete | Does::Empty => Some(Kind::ForGood),
            _ if !self.warnings.is_empty() => Some(Kind::YourDecision),
            _ => None,
        }
    }

    fn ask(&self) -> Ask {
        Ask {
            id: self.id.clone(),
            name: self.name.clone(),
            bytes: self.bytes,
            paths: self.paths.clone(),
            warnings: self.warnings.clone(),
            undo: self.undo(),
            because: match &self.item.removal {
                Removal::Delete { why } => Some(why.clone()),
                _ => None,
            },
            thrown: (self.does == Does::Empty)
                .then(|| self.seen.iter().flat_map(|s| s.inside.iter().cloned()).collect()),
        }
    }

    pub fn undo(&self) -> bool {
        self.does == Does::Trash
    }

    pub fn promise(&self) -> &'static str {
        if self.undo() {
            "You can put it back."
        } else {
            "Can't be undone."
        }
    }

    pub fn text(&self) -> String {
        match &self.does {
            Does::Trash if self.paths.len() == 1 => "This folder moves to the Trash:".into(),
            Does::Trash => "These folders move to the Trash:".into(),
            Does::Delete => format!("{} This is deleted for good:", self.loses),
            Does::Tool { .. } => format!("{} This runs:", self.loses),
            Does::Empty => format!("{} What was in this Trash when sysman looked goes:", self.loses),
        }
    }

    pub fn command(&self) -> Option<String> {
        match &self.does {
            Does::Tool { program, words } => Some(line(program, words)),
            _ => None,
        }
    }

    pub fn working(&self) -> String {
        match &self.does {
            Does::Tool { program, .. } => format!("{program} is at work"),
            Does::Empty => "Emptying the Trash".into(),
            Does::Trash => "Moving to the Trash".into(),
            Does::Delete => "Deleting for good".into(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    YourDecision,
    ForGood,
}

/// One thing that needs a yes of its own.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ask {
    pub id: String,
    pub name: String,
    pub bytes: u64,
    pub paths: Vec<PathBuf>,
    pub warnings: Vec<String>,
    pub undo: bool,
    /// Why the Trash can't take it.
    pub because: Option<String>,
    /// For a Trash, all that is removed from it.
    pub thrown: Option<Arc<[Thrown]>>,
}

/// What a person has to be shown; only its `yes` lets the plan it came from begin.
#[derive(Debug, PartialEq)]
pub struct Question {
    plan: u64,
    kind: Kind,
    asks: Vec<Ask>,
}

impl Question {
    pub fn asks(&self) -> &[Ask] {
        &self.asks
    }

    pub fn bytes(&self) -> u64 {
        self.asks.iter().map(|a| a.bytes).sum()
    }

    pub fn text(&self) -> String {
        let emptied = self.asks.iter().filter(|a| a.thrown.is_some()).count();
        let undo = self.asks.iter().any(|a| a.undo);
        let says = match self.kind {
            Kind::YourDecision => [
                (true, "Read this first."),
                (undo, "What goes to the Trash can be put back until that is emptied."),
            ],
            Kind::ForGood => [
                (
                    emptied > 0,
                    "What is in the Trash is deleted for good and can't be put back. What came into it after sysman \
                     looked stays there.",
                ),
                (
                    emptied < self.asks.len(),
                    "What the Trash can't take is deleted for good and can't be put back.",
                ),
            ],
        };
        let says = says.into_iter().filter(|s| s.0).map(|s| s.1);
        says.collect::<Vec<_>>().join(" ")
    }

    /// To be called only when the person was shown every one of `asks` and agreed.
    pub fn yes(self) -> Yes {
        Yes(self)
    }
}

#[derive(Debug)]
pub struct Yes(Question);

/// A plan that did not begin, as a yes was missing or was not for exactly this.
#[derive(Debug)]
pub struct NotAgreed {
    pub plan: Plan,
    pub why: &'static str,
}

/// Exactly what happens, in this order. It can't be changed or copied, and doing it uses it up.
#[derive(Debug)]
pub struct Plan {
    number: u64,
    steps: Vec<Step>,
    left_out: Vec<(String, String)>,
}

impl Plan {
    pub fn of<'a>(ticked: impl IntoIterator<Item = &'a Item>) -> Self {
        static NUMBER: AtomicU64 = AtomicU64::new(0);
        let mut plan = Self {
            number: NUMBER.fetch_add(1, Ordering::Relaxed),
            steps: Vec::new(),
            left_out: Vec::new(),
        };
        for item in ticked {
            match Step::of(item) {
                _ if plan.steps.iter().any(|s| s.id == item.id) => {}
                Ok(step) => plan.steps.push(step),
                Err(why) => plan.left_out.push((item.name.clone(), why)),
            }
        }
        // a Trash is emptied before anything is moved there that the person was told they can put back
        plan.steps.sort_by_key(|s| match s.does {
            Does::Empty => 0,
            Does::Tool { .. } => 1,
            Does::Delete => 2,
            Does::Trash => 3,
        });
        plan
    }

    pub fn steps(&self) -> &[Step] {
        &self.steps
    }

    pub fn left_out(&self) -> &[(String, String)] {
        &self.left_out
    }

    /// What sysman is not sure of, or a running program uses.
    pub fn your_decision(&self) -> Option<Question> {
        self.question(Kind::YourDecision)
    }

    /// What can't be put back: what the Trash can't take, and what is in it when it is emptied.
    pub fn for_good(&self) -> Option<Question> {
        self.question(Kind::ForGood)
    }

    fn question(&self, kind: Kind) -> Option<Question> {
        let asks: Vec<Ask> = self
            .steps
            .iter()
            .filter(|s| s.needs() == Some(kind))
            .map(Step::ask)
            .collect();
        let plan = self.number;
        (!asks.is_empty()).then_some(Question { plan, kind, asks })
    }

    fn agreed(&self, yes: Vec<Yes>) -> bool {
        let mut said: Vec<Question> = yes.into_iter().map(|y| y.0).collect();
        let needed = [self.your_decision(), self.for_good()].into_iter().flatten();
        let all = needed.map(|asked| said.iter().position(|q| *q == asked).map(|at| said.swap_remove(at)));
        all.collect::<Vec<_>>().iter().all(Option::is_some) && said.is_empty()
    }

    pub fn at_once(&self) -> u64 {
        self.sum(false)
    }

    pub fn in_trash(&self) -> u64 {
        self.sum(true)
    }

    fn sum(&self, undo: bool) -> u64 {
        self.steps.iter().filter(|s| s.undo() == undo).map(|s| s.bytes).sum()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Cleared,
    InTrash,
    Partly,
    Left,
    NotBegun,
    /// Something may have been removed, and it could not be found out.
    Unclear,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Done {
    pub outcome: Outcome,
    /// Measured on the disk; `None` when nothing should come free or it could not be measured.
    pub freed: Option<u64>,
    pub in_trash: u64,
    pub left: Vec<(PathBuf, String)>,
    pub text: String,
    /// The part the Trash could not take, to be offered for deleting; that is a new plan with a new yes.
    pub for_good: Option<Box<Item>>,
}

impl Done {
    /// The Trash refused it only because the disk is full, which emptying a Trash changes.
    pub fn too_full(&self) -> bool {
        let why = self.for_good.as_ref().map(|item| &item.removal);
        matches!(why, Some(Removal::Delete { why }) if why.ends_with(hold::FULL))
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Measured {
    pub disk: Disk,
    pub before: Space,
    pub after: Space,
    /// Up to this much was expected of what was really done.
    pub expected: u64,
    /// This disk frees space some time later, so there may be more to come.
    pub so_far: bool,
}

impl Measured {
    /// Never more than what was removed could give; the rest is the work of other programs.
    pub fn came_free(&self) -> u64 {
        self.after.free.saturating_sub(self.before.free).min(self.expected)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Summary {
    /// Only those where a step was to free something at once.
    pub disks: Vec<Measured>,
    pub in_trash: u64,
    unknown: bool,
}

impl Summary {
    pub const NOTE: &str =
        "Measured on the disk itself, before and after. Other programs may have written or removed files meanwhile.";

    pub const UNKNOWN: &str = "It is not known how much came free.";

    /// `None` when something was removed that could not be measured.
    pub fn came_free(&self) -> Option<u64> {
        (!self.unknown).then(|| self.disks.iter().map(Measured::came_free).sum())
    }
}

#[derive(Debug)]
pub enum Progress {
    Started(usize),
    Done(usize, Done),
    Finished(Summary),
}

/// A plan being carried out. Dropping it lets the step at work end and begins no other.
pub struct Clearing {
    pub events: Receiver<Progress>,
    plan: Arc<Plan>,
    now: Arc<AtomicBool>,
    after: Arc<AtomicBool>,
}

impl Clearing {
    /// Its steps have the numbers that `events` name.
    pub fn plan(&self) -> &Plan {
        &self.plan
    }

    pub fn stop_after_this(&self) {
        self.after.store(true, Ordering::Relaxed);
    }

    /// Also ends the tool at work, or the emptying, part of the way. What is gone stays gone.
    pub fn stop_now(&self) {
        self.stop_after_this();
        self.now.store(true, Ordering::Relaxed);
    }
}

impl Drop for Clearing {
    fn drop(&mut self) {
        self.stop_after_this();
    }
}

/// Begins only with a yes to each question the plan has, and to nothing else.
pub fn start(plan: Plan, yes: Vec<Yes>) -> Result<Clearing, Box<NotAgreed>> {
    start_with(plan, yes, Env::here)
}

type Here<'a> = dyn Fn(Arc<AtomicBool>) -> Env + 'a;

fn start_with(
    plan: Plan,
    yes: Vec<Yes>,
    here: impl Fn(Arc<AtomicBool>) -> Env + Send + 'static,
) -> Result<Clearing, Box<NotAgreed>> {
    if !plan.agreed(yes) {
        let why = "Nothing was begun: what is to be removed was not agreed to as it is now.";
        return Err(Box::new(NotAgreed { plan, why }));
    }
    let (tx, events) = mpsc::channel();
    let (now, after) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(false)));
    let (stop, last) = (now.clone(), after.clone());
    let plan = Arc::new(plan);
    let steps = plan.clone();
    let spawned = thread::Builder::new().name("clear-space".into()).spawn(move || {
        find_files::lower_priority();
        carry_out(&steps, &here, &stop, &last, &tx);
    });
    // without a thread the sender is gone, which the reader sees as the end
    drop(spawned);
    Ok(Clearing {
        events,
        plan,
        now,
        after,
    })
}

fn carry_out(plan: &Plan, here: &Here, now: &Arc<AtomicBool>, after: &AtomicBool, tx: &Sender<Progress>) {
    let mut disks: Vec<Measured> = Vec::new();
    for step in plan.steps.iter().filter(|s| !s.undo()) {
        if let Some((disk, space)) = step.disk.as_ref().zip(space(step))
            && !disks.iter().any(|m| m.disk.same(disk))
        {
            disks.push(Measured {
                disk: disk.clone(),
                before: space,
                after: space,
                expected: 0,
                so_far: false,
            });
        }
    }
    let (mut in_trash, mut unknown) = (0, false);
    for (i, step) in plan.steps.iter().enumerate() {
        if after.load(Ordering::Relaxed) {
            let _ = tx.send(Progress::Done(i, not_begun()));
            continue;
        }
        let _ = tx.send(Progress::Started(i));
        let before = space(step);
        let did = step.carry_out(here, now);
        in_trash += did.in_trash;
        let mut freed = None;
        if did.removed == Removed::Some && !step.undo() {
            let on = |m: &&mut Measured| step.disk.as_ref().is_some_and(|d| m.disk.same(d));
            match disks.iter_mut().find(on) {
                Some(m) => m.expected += step.bytes,
                None => unknown = true,
            }
            let after = before.and_then(|before| settled(step, before, step.bytes, now));
            let more = |(before, after): (Space, Space)| after.free.saturating_sub(before.free);
            freed = before.zip(after).map(|both| more(both).min(step.bytes));
        }
        unknown |= did.removed == Removed::Unknown;
        let _ = tx.send(Progress::Done(i, did.done(step, freed)));
    }
    for m in &mut disks {
        let mut steps = plan.steps.iter().filter(|s| !s.undo());
        let step = steps.find(|s| s.disk.as_ref().is_some_and(|d| d.same(&m.disk)));
        match step.and_then(|step| settled(step, m.before, m.expected, now)) {
            Some(after) => m.after = after,
            None => unknown |= m.expected > 0,
        }
        m.so_far = later(&m.disk) && short(m.came_free(), m.expected);
    }
    let _ = tx.send(Progress::Finished(Summary {
        disks,
        in_trash,
        unknown,
    }));
}

fn space(step: &Step) -> Option<Space> {
    Space::of(step.paths.first()?.parent()?)
}

fn later(disk: &Disk) -> bool {
    LATER.contains(&disk.fstype.as_str())
}

fn short(freed: u64, expected: u64) -> bool {
    freed < expected - expected / 20
}

fn settled(step: &Step, before: Space, expected: u64, now: &AtomicBool) -> Option<Space> {
    let slow = step.disk.as_ref().is_some_and(later);
    let limit = Duration::from_millis(if slow { 4000 } else { 300 });
    let began = Instant::now();
    loop {
        let after = space(step)?;
        let enough = !short(after.free.saturating_sub(before.free), expected);
        if enough || began.elapsed() >= limit || now.load(Ordering::Relaxed) {
            return Some(after);
        }
        thread::sleep(POLL);
    }
}

fn not_begun() -> Done {
    Done {
        outcome: Outcome::NotBegun,
        freed: None,
        in_trash: 0,
        left: Vec::new(),
        text: "Not cleared: you stopped before its turn.".into(),
        for_good: None,
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
enum Removed {
    #[default]
    None,
    Some,
    Unknown,
}

#[derive(Debug, Default)]
struct Did {
    removed: Removed,
    in_trash: u64,
    left: Vec<(PathBuf, String)>,
    newer: bool,
    /// How many files and folders were deleted for good.
    gone: u64,
    /// Something else is in the Trash instead.
    swapped: bool,
    /// What the Trash could not take, and how large it is.
    refused: Vec<(PathBuf, Seen, u64)>,
}

impl Did {
    fn left(path: &Path, why: String) -> Self {
        Self {
            left: vec![(path.to_path_buf(), why)],
            ..Self::default()
        }
    }

    fn add(&mut self, one: Did) {
        self.removed = self.removed.max(one.removed);
        self.in_trash += one.in_trash;
        self.left.extend(one.left);
        self.newer |= one.newer;
        self.gone += one.gone;
        self.swapped |= one.swapped;
        self.refused.extend(one.refused);
    }

    fn done(self, step: &Step, freed: Option<u64>) -> Done {
        let outcome = match (self.removed, self.left.is_empty()) {
            (Removed::Unknown, _) => Outcome::Unclear,
            (Removed::Some, true) if step.undo() => Outcome::InTrash,
            (_, true) => Outcome::Cleared,
            (Removed::Some, false) => Outcome::Partly,
            (Removed::None, false) => Outcome::Left,
        };
        let why = self.left.first().map_or("", |l| l.1.as_str());
        let mut text = match outcome {
            Outcome::InTrash => IN_TRASH.into(),
            Outcome::Left if self.swapped => format!("Not cleared. {why}"),
            Outcome::Left => format!("Not cleared: nothing was removed. {why}"),
            Outcome::Unclear => format!("It is not known how much was removed. {why}"),
            Outcome::Partly if step.undo() => format!("{IN_TRASH} Some of it was left: {why}"),
            Outcome::Partly if self.gone > 0 => {
                format!(
                    "Files and folders gone for good: {}. The rest was left: {why}",
                    self.gone
                )
            }
            Outcome::Partly => format!("Some of it was left: {why}"),
            _ => freed
                .filter(|f| short(*f, step.bytes))
                .map(|_| less(step))
                .unwrap_or_default(),
        };
        let unmeasured = self.removed == Removed::Some && !step.undo() && freed.is_none();
        for more in [(self.newer, NEWER), (unmeasured, Summary::UNKNOWN)] {
            if more.0 {
                text = format!("{text} {}", more.1).trim_start().into();
            }
        }
        let refused = self.refused.first().map(|r| &r.0);
        let because = self
            .left
            .iter()
            .find(|l| Some(&l.0) == refused)
            .map_or(why, |l| l.1.as_str());
        let for_good = refused.map(|_| Box::new(step.again(&self.refused, because)));
        Done {
            outcome,
            freed,
            in_trash: self.in_trash,
            left: self.left,
            text,
            for_good,
        }
    }
}

const NEWER: &str = "What you threw away since is still there.";
const IN_TRASH: &str =
    "In the Trash. To put it back, open the Trash and choose Restore. The space comes free when you empty it.";

fn less(step: &Step) -> String {
    let because = if step.item.doubts.contains(&Doubt::SharedData) {
        "this disk shares data between copies and snapshots, or gives it back a little later"
    } else if step.item.doubts.contains(&Doubt::SharedNames) {
        "some files are also used from somewhere else"
    } else if step.item.doubts.contains(&Doubt::Open) {
        "a running program still has some of the files open"
    } else {
        "other programs wrote files meanwhile"
    };
    format!("Less than it could have been, probably because {because}.")
}

struct Ready {
    held: Held,
    found: Found,
}

impl Step {
    fn carry_out(&self, here: &Here, now: &Arc<AtomicBool>) -> Did {
        let stop = Stop {
            cancel: now,
            until: Instant::now() + STEP_LIMIT,
        };
        let env = here(now.clone());
        let mut did = Did::default();
        for (path, seen) in self.paths.iter().zip(&self.seen) {
            if stop.cancelled() {
                did.left.push((path.clone(), STOPPED.into()));
                continue;
            }
            let ready = match self.check(&env, path, seen, &stop) {
                Ok(ready) => ready,
                Err(why) => {
                    did.left.push((path.clone(), why));
                    continue;
                }
            };
            did.add(match &self.does {
                Does::Trash => self.to_trash(here, path, seen, ready),
                Does::Delete => self.delete(here, path, seen, ready, &stop),
                Does::Empty => self.empty(&env, path, seen, ready, &stop),
                Does::Tool { words, .. } => self.tool(here, path, seen, words, ready.found, &stop),
            });
        }
        // what grew since the look was never promised
        did.in_trash = did.in_trash.min(self.bytes);
        did
    }

    /// The part that was refused, to be asked about again.
    fn again(&self, refused: &[(PathBuf, Seen, u64)], why: &str) -> Item {
        Item {
            paths: refused.iter().map(|r| r.0.clone()).collect(),
            seen: refused.iter().map(|r| r.1.clone()).collect(),
            bytes: Some(refused.iter().map(|r| r.2).sum()),
            removal: Removal::Delete { why: why.into() },
            ..self.item.clone()
        }
    }

    fn check(&self, env: &Env, path: &Path, seen: &Seen, stop: &Stop) -> Result<Ready, String> {
        let held = hold::hold(path, env.uid)?;
        if held.id != seen.id {
            return Err(REPLACED.into());
        }
        self.allowed(env, path, seen)?;
        let levels = match self.place {
            Place::Thumbnails | Place::Unknown => usize::MAX,
            Place::Cache => env
                .cache()?
                .and_then(|c| caches::levels(&c, path))
                .unwrap_or(usize::MAX),
            Place::Developer => developer::LEVELS,
            Place::Libraries | Place::Build | Place::Trash => 0,
        };
        let found = match self.does {
            Does::Empty => Found { bytes: 0, things: 0 },
            _ => hold::inspect(&held, env.uid, &seen.told, levels, stop)?,
        };
        Ok(Ready { held, found })
    }

    /// Everything about a path that may be different by now, except what is inside it.
    fn allowed(&self, env: &Env, path: &Path, seen: &Seen) -> Result<(), String> {
        const BUSY: &str = "A program that uses it is running now.";
        hold::parts(path)?;
        if self.does == Does::Empty {
            if env.attached(path) {
                return Err("Another disk is attached there.".into());
            }
        } else {
            if let Some(why) = env.never(path) {
                return Err(why);
            }
            if let Some(saved) = env.saved_work(path).filter(|s| !seen.told.contains(s)) {
                return Err(hold::new_since(&saved));
            }
        }
        let busy = self.offered(env, path, seen)?;
        if busy && !self.item.running {
            return Err(BUSY.into());
        }
        Ok(())
    }

    /// Whether a rule still offers it, and whether a program uses it.
    fn offered(&self, env: &Env, path: &Path, seen: &Seen) -> Result<bool, String> {
        const GONE: &str = "It is no longer a folder that sysman would offer.";
        let cache = || env.cache()?.ok_or_else(|| GONE.to_string());
        let project = || {
            let project = path.parent().ok_or(GONE)?;
            if !project.starts_with(env.home()?) {
                return Err(GONE.to_string());
            }
            Ok(project)
        };
        let still = |is: bool| if is { Ok(()) } else { Err(GONE.to_string()) };
        let busy = match self.place {
            Place::Trash => {
                still(trash::places(env).0.iter().any(|(place, _)| place == path))?;
                return Ok(false);
            }
            Place::Thumbnails => {
                still(path == cache()?.join("thumbnails"))?;
                false
            }
            Place::Cache => {
                let cache = cache()?;
                still(caches::levels(&cache, path).is_some())?;
                if developer::claimed(env).iter().any(|c| c.starts_with(path)) {
                    return Err(caches::ANOTHER.into());
                }
                caches::running(env, &cache, path)
            }
            Place::Unknown => {
                let cache = cache()?;
                still(caches::unknown(env, &cache, path))?;
                caches::running(env, &cache, path)
            }
            Place::Developer => developer::owner(env, path).ok_or(GONE)?,
            Place::Libraries => {
                let project = project()?;
                let list = std::fs::symlink_metadata(project.join("package.json"));
                if !list.is_ok_and(|m| m.is_file()) || path.file_name().is_none_or(|n| n != "node_modules") {
                    return Err("Its project file, package.json, is no longer beside it.".into());
                }
                env.programs.holds(project)
            }
            Place::Build => {
                let project = project()?;
                still(path.file_name().is_some_and(|n| n == "target"))?;
                if !cargo::of_project(path) {
                    return Err("Its project file, Cargo.toml, is no longer beside it.".into());
                }
                let mut own = own::look(env, path);
                own.names.retain(|n| !seen.told.contains(n));
                own.starts.retain(|n| !seen.told.contains(n));
                if let Some(own) = own.text() {
                    return Err(hold::new_since(&own));
                }
                env.programs.holds(project)
            }
        };
        Ok(busy || env.programs.holds(path))
    }

    /// Looking through a large folder takes a while, so what may have changed since is asked last.
    fn still_allowed(&self, here: &Here, path: &Path, seen: &Seen) -> Result<Env, String> {
        let env = here(Arc::new(AtomicBool::new(false)));
        self.allowed(&env, path, seen)?;
        Ok(env)
    }

    fn to_trash(&self, here: &Here, path: &Path, seen: &Seen, ready: Ready) -> Did {
        let env = match self.still_allowed(here, path, seen) {
            Ok(env) => env,
            Err(why) => return Did::left(path, why),
        };
        let deleted_at = jiff::Zoned::now().strftime("%Y-%m-%dT%H:%M:%S").to_string();
        let mut because = trash::data(&env).err();
        for trash::Candidate { base, name, top } in trash::candidates(&env, path) {
            let from = top.as_ref().and_then(|top| path.strip_prefix(top).ok()).unwrap_or(path);
            let moved = Bin::open(&base, &name, env.uid, &ready.held.id)
                .map_err(Refused::Trash)
                .and_then(|bin| hold::to_trash(&ready.held, from, &bin, &deleted_at));
            match moved {
                Ok(()) => {
                    return Did {
                        removed: Removed::Some,
                        in_trash: ready.found.bytes,
                        ..Did::default()
                    };
                }
                Err(Refused::Trash(why)) => _ = because.get_or_insert(why),
                Err(Refused::Thing(why)) => return Did::left(path, why),
                Err(Refused::Swapped) => {
                    let why =
                        "Something else took its place right then and is now in the Trash. Restore it from there.";
                    return Did {
                        swapped: true,
                        ..Did::left(path, why.into())
                    };
                }
            }
        }
        Did {
            refused: vec![(path.to_path_buf(), seen.clone(), ready.found.bytes)],
            ..Did::left(
                path,
                because.unwrap_or_else(|| "There is no folder for the Trash.".into()),
            )
        }
    }

    fn delete(&self, here: &Here, path: &Path, seen: &Seen, ready: Ready, stop: &Stop) -> Did {
        let env = match self.still_allowed(here, path, seen) {
            Ok(env) => env,
            Err(why) => return Did::left(path, why),
        };
        let (gone, done) = hold::delete(&ready.held, seen.at, env.uid, stop);
        Did {
            removed: if gone > 0 { Removed::Some } else { Removed::None },
            gone,
            left: done.err().map(|why| (path.to_path_buf(), why)).into_iter().collect(),
            ..Did::default()
        }
    }

    fn empty(&self, env: &Env, path: &Path, seen: &Seen, ready: Ready, stop: &Stop) -> Did {
        match hold::empty(&ready.held, seen, env.uid, stop) {
            Ok(mut emptied) => {
                if let Some(why) = emptied.ended {
                    emptied.left.insert(0, (path.to_path_buf(), why));
                }
                Did {
                    removed: if emptied.gone > 0 { Removed::Some } else { Removed::None },
                    left: emptied.left,
                    newer: emptied.newer,
                    ..Did::default()
                }
            }
            Err(why) => Did::left(path, why),
        }
    }

    fn tool(&self, here: &Here, path: &Path, seen: &Seen, words: &[OsString], before: Found, stop: &Stop) -> Did {
        let gone = || std::fs::symlink_metadata(path).is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound);
        let env = here(Arc::new(AtomicBool::new(false)));
        let ran = match self.ready_for_tool(&env, path, seen, words, stop) {
            Ok(project) => cargo::run(&env, project, words, stop),
            Err(why) => return Did::left(path, why),
        };
        let why = match ran {
            _ if gone() => {
                return Did {
                    removed: Removed::Some,
                    ..Did::default()
                };
            }
            Err(why) => why,
            Ok(ran) if !ran.ok => format!("cargo could not clean it. {}", ran.said).trim_end().into(),
            Ok(_) => "cargo ended without a complaint, but the folder is still there.".into(),
        };
        // the person may have stopped it, so this look gets a stop of its own
        let look = Stop {
            cancel: &AtomicBool::new(false),
            until: Instant::now() + LOOK_AFTER,
        };
        let now = hold::hold(path, env.uid).and_then(|held| hold::inspect(&held, env.uid, &seen.told, 0, &look));
        let removed = match now {
            Err(_) => Removed::Unknown,
            // empty files and files with several names free nothing when they go
            Ok(now) if now.bytes < before.bytes || now.things < before.things => Removed::Some,
            Ok(_) => Removed::None,
        };
        Did {
            removed,
            ..Did::left(path, why)
        }
    }

    fn ready_for_tool<'a>(
        &self,
        env: &Env,
        path: &'a Path,
        seen: &Seen,
        words: &[OsString],
        stop: &Stop,
    ) -> Result<&'a Path, String> {
        if words != cargo::words(path) {
            return Err("The command is not the one for this folder.".into());
        }
        cargo::check(env, path, stop)?;
        self.allowed(env, path, seen)?;
        if hold::hold(path, env.uid)?.id != seen.id {
            return Err(REPLACED.into());
        }
        path.parent().ok_or_else(|| "It has no project.".into())
    }
}
