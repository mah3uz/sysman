use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::{Duration, Instant};

use super::handling::line;
use super::hold::{self, Bin, Held, STOPPED, Seen, Stop};
use super::{Disk, Doubt, Env, Item, Place, Removal, Space, caches, cargo, developer, find_files, trash};

#[cfg(test)]
mod tests;

const STEP_LIMIT: Duration = Duration::from_secs(10 * 60);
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
    doubts: Vec<Doubt>,
    place: Place,
    seen: Vec<Seen>,
}

impl Step {
    fn of(item: &Item) -> Result<Self, String> {
        let handling = item.handling();
        if let Some(why) = handling.blocked {
            return Err(why);
        }
        let does = match &item.removal {
            Removal::Trash => Does::Trash,
            Removal::Empty => Does::Empty,
            Removal::Tool { program, words } => Does::Tool {
                program,
                words: words.clone(),
            },
            _ => return Err("sysman doesn't do this one.".into()),
        };
        Ok(Self {
            id: item.id.clone(),
            name: item.name.clone(),
            loses: item.loses.clone(),
            does,
            paths: item.paths.clone(),
            bytes: item.bytes.unwrap_or(0),
            disk: item.disk.clone(),
            doubts: item.doubts.clone(),
            place: item.place.ok_or("sysman doesn't do this one.")?,
            seen: item.seen.clone(),
        })
    }

    pub fn undo(&self) -> bool {
        self.does == Does::Trash
    }

    /// "You can put it back." or "Can't be undone."
    pub fn promise(&self) -> &'static str {
        if self.undo() {
            "You can put it back."
        } else {
            "Can't be undone."
        }
    }

    /// Stands before the paths or the command.
    pub fn text(&self) -> String {
        match &self.does {
            Does::Trash if self.paths.len() == 1 => "This folder moves to the Trash:".into(),
            Does::Trash => "These folders move to the Trash:".into(),
            Does::Tool { .. } => format!("{} This runs:", self.loses),
            Does::Empty => format!("{} What is in this Trash now goes:", self.loses),
        }
    }

    pub fn command(&self) -> Option<String> {
        match &self.does {
            Does::Tool { program, words } => Some(line(program, words)),
            _ => None,
        }
    }

    /// While it runs.
    pub fn working(&self) -> String {
        match &self.does {
            Does::Tool { program, .. } => format!("{program} is at work"),
            Does::Empty => "Emptying the Trash".into(),
            Does::Trash => "Moving to the Trash".into(),
        }
    }
}

/// Exactly what happens, in this order. It can't be changed or copied, and doing it uses it up.
#[derive(Debug)]
pub struct Plan {
    steps: Vec<Step>,
    left_out: Vec<(String, String)>,
}

impl Plan {
    pub fn of<'a>(ticked: impl IntoIterator<Item = &'a Item>) -> Self {
        let mut plan = Self {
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
            Does::Trash => 2,
        });
        plan
    }

    pub fn steps(&self) -> &[Step] {
        &self.steps
    }

    /// The name of what was ticked but will not happen, and why.
    pub fn left_out(&self) -> &[(String, String)] {
        &self.left_out
    }

    /// Up to this much comes free at once.
    pub fn at_once(&self) -> u64 {
        self.sum(false)
    }

    /// Up to this much comes free when the Trash is emptied.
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
    /// Some of it; `left` says what is not and why.
    Partly,
    /// Nothing was removed; `left` says why.
    Left,
    /// It was stopped before its turn.
    NotBegun,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Done {
    pub outcome: Outcome,
    /// Measured on the disk; `None` when nothing should come free or it could not be measured.
    pub freed: Option<u64>,
    /// Up to this much waits in the Trash.
    pub in_trash: u64,
    pub left: Vec<(PathBuf, String)>,
    pub text: String,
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
    pub fn came_free(&self) -> u64 {
        self.after.free.saturating_sub(self.before.free)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Summary {
    pub disks: Vec<Measured>,
    pub in_trash: u64,
}

impl Summary {
    pub const NOTE: &str =
        "Measured on the disk itself, before and after. Other programs may have written or removed files meanwhile.";

    pub fn came_free(&self) -> u64 {
        self.disks.iter().map(Measured::came_free).sum()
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

/// Carries out `plan` in the background, looking at each thing again right before.
pub fn start(plan: Plan) -> Clearing {
    start_with(plan, Env::here)
}

type Here<'a> = dyn Fn(Arc<AtomicBool>) -> Env + 'a;

fn start_with(plan: Plan, here: impl Fn(Arc<AtomicBool>) -> Env + Send + 'static) -> Clearing {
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
    Clearing {
        events,
        plan,
        now,
        after,
    }
}

fn carry_out(plan: &Plan, here: &Here, now: &Arc<AtomicBool>, after: &AtomicBool, tx: &Sender<Progress>) {
    let mut disks: Vec<Measured> = Vec::new();
    for step in &plan.steps {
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
    let mut in_trash = 0;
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
        if did.removed && !step.undo() {
            if let Some(m) = disks
                .iter_mut()
                .find(|m| step.disk.as_ref().is_some_and(|d| m.disk.same(d)))
            {
                m.expected += step.bytes;
            }
            freed = before.map(|before| settled(step, before, step.bytes, now).free.saturating_sub(before.free));
        }
        let _ = tx.send(Progress::Done(i, did.done(step, freed)));
    }
    for m in &mut disks {
        let Some(step) = plan
            .steps
            .iter()
            .find(|s| s.disk.as_ref().is_some_and(|d| d.same(&m.disk)))
        else {
            continue;
        };
        m.after = settled(step, m.before, m.expected, now);
        m.so_far = later(&m.disk) && short(m.came_free(), m.expected);
    }
    let _ = tx.send(Progress::Finished(Summary { disks, in_trash }));
}

fn space(step: &Step) -> Option<Space> {
    Space::of(step.paths.first()?.parent()?)
}

fn later(disk: &Disk) -> bool {
    LATER.contains(&disk.fstype.as_str())
}

/// Clearly less than what was expected.
fn short(freed: u64, expected: u64) -> bool {
    freed < expected - expected / 20
}

/// The space after a moment for the disk to give it back.
fn settled(step: &Step, before: Space, expected: u64, now: &AtomicBool) -> Space {
    let slow = step.disk.as_ref().is_some_and(later);
    let limit = Duration::from_millis(if slow { 4000 } else { 300 });
    let began = Instant::now();
    loop {
        let after = space(step).unwrap_or(before);
        let enough = !short(after.free.saturating_sub(before.free), expected);
        if enough || began.elapsed() >= limit || now.load(Ordering::Relaxed) {
            return after;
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
    }
}

/// What a step did, before anything is measured.
#[derive(Debug, Default)]
struct Did {
    removed: bool,
    in_trash: u64,
    left: Vec<(PathBuf, String)>,
}

impl Did {
    fn left(path: &Path, why: String) -> Self {
        Self {
            left: vec![(path.to_path_buf(), why)],
            ..Self::default()
        }
    }

    fn done(self, step: &Step, freed: Option<u64>) -> Done {
        let outcome = match (self.removed, self.left.is_empty()) {
            (true, true) if step.undo() => Outcome::InTrash,
            (_, true) => Outcome::Cleared,
            (true, false) => Outcome::Partly,
            (false, false) => Outcome::Left,
        };
        let why = self.left.first().map_or("", |l| l.1.as_str());
        let text = match outcome {
            Outcome::InTrash => IN_TRASH.into(),
            Outcome::Left => format!("Not cleared: nothing was removed. {why}"),
            Outcome::Partly if step.undo() => format!("{IN_TRASH} Some of it was left: {why}"),
            Outcome::Partly => format!("Some of it was left: {why}"),
            _ => freed
                .filter(|f| short(*f, step.bytes))
                .map(|_| less(step))
                .unwrap_or_default(),
        };
        Done {
            outcome,
            freed,
            in_trash: self.in_trash,
            left: self.left,
            text,
        }
    }
}

const IN_TRASH: &str =
    "In the Trash. To put it back, open the Trash and choose Restore. The space comes free when you empty it.";

fn less(step: &Step) -> String {
    let because = if step.doubts.contains(&Doubt::SharedData) {
        "this disk shares data between copies and snapshots, or gives it back a little later"
    } else if step.doubts.contains(&Doubt::SharedNames) {
        "some files are also used from somewhere else"
    } else if step.doubts.contains(&Doubt::Open) {
        "a running program still has some of the files open"
    } else {
        "other programs wrote files meanwhile"
    };
    format!("Less than it could have been, probably because {because}.")
}

/// A folder that passed every check, held open.
struct Ready {
    held: Held,
    bytes: u64,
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
            let one = match &self.does {
                Does::Trash => self.to_trash(&env, path, ready),
                Does::Empty => self.empty(&env, path, seen, ready, &stop),
                Does::Tool { words, .. } => self.tool(here, path, seen, words, ready.bytes, &stop),
            };
            did.removed |= one.removed;
            did.in_trash += one.in_trash;
            did.left.extend(one.left);
        }
        did
    }

    /// Everything that was true when `path` was listed has to be true still.
    fn check(&self, env: &Env, path: &Path, seen: &Seen, stop: &Stop) -> Result<Ready, String> {
        hold::parts(path)?;
        self.offered(env, path)?;
        if self.does != Does::Empty {
            keeps_nothing_else(env, path)?;
        }
        if env
            .mounts
            .all()
            .any(|m| !m.point.is_empty() && super::bytes_path(&m.point).starts_with(path))
        {
            return Err("Another disk is attached there.".into());
        }
        let held = hold::hold(path, env.uid)?;
        if held.id != seen.id {
            return Err(REPLACED.into());
        }
        let bytes = match self.does {
            Does::Empty => 0,
            _ => {
                let no_profile = matches!(self.place, Place::Cache | Place::Thumbnails);
                hold::inspect(&held, env.uid, no_profile, stop)?
            }
        };
        Ok(Ready { held, bytes })
    }

    /// The rule that listed `path` is asked again.
    fn offered(&self, env: &Env, path: &Path) -> Result<(), String> {
        const BUSY: &str = "A program that uses it is running now.";
        const GONE: &str = "It is no longer a folder that sysman would offer.";
        let cache = || env.cache()?.ok_or_else(|| GONE.to_string());
        let project = || {
            let project = path.parent().ok_or(GONE)?;
            if !project.starts_with(env.home()?) {
                return Err(GONE.to_string());
            }
            Ok(project)
        };
        let busy = match self.place {
            Place::Trash => {
                let listed = trash::places(env).0.iter().any(|(place, _)| place == path);
                return if listed { Ok(()) } else { Err(GONE.into()) };
            }
            Place::Thumbnails => {
                if path != cache()?.join("thumbnails") {
                    return Err(GONE.into());
                }
                false
            }
            Place::Cache => {
                if path.parent() != Some(&cache()?) {
                    return Err(GONE.into());
                }
                if developer::claimed(env).iter().any(|c| c.starts_with(path)) {
                    return Err("Downloads of another tool are kept inside it now.".into());
                }
                caches::running(env, path)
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
                if path.file_name().is_none_or(|n| n != "target") {
                    return Err(GONE.into());
                }
                env.programs.holds(project)
            }
        };
        if busy || env.programs.holds(path) {
            return Err(BUSY.into());
        }
        Ok(())
    }

    fn to_trash(&self, env: &Env, path: &Path, ready: Ready) -> Did {
        let deleted_at = jiff::Zoned::now().strftime("%Y-%m-%dT%H:%M:%S").to_string();
        let moved = trash::data(env)
            .and_then(|data| Bin::open(&data, env.uid, &ready.held.id))
            .and_then(|bin| hold::to_trash(&ready.held, path, &bin, &deleted_at));
        match moved {
            Ok(()) => Did {
                removed: true,
                in_trash: ready.bytes,
                left: Vec::new(),
            },
            Err(why) => Did::left(path, why),
        }
    }

    fn empty(&self, env: &Env, path: &Path, seen: &Seen, ready: Ready, stop: &Stop) -> Did {
        match hold::empty(&ready.held, &seen.inside, env.uid, stop) {
            Ok(mut emptied) => {
                if stop.cancelled() {
                    emptied.left.insert(0, (path.to_path_buf(), STOPPED.into()));
                }
                Did {
                    removed: emptied.gone > 0,
                    in_trash: 0,
                    left: emptied.left,
                }
            }
            Err(why) => Did::left(path, why),
        }
    }

    fn tool(&self, here: &Here, path: &Path, seen: &Seen, words: &[OsString], before: u64, stop: &Stop) -> Did {
        // looking through a large folder takes a while, so what may have changed since is asked last
        let env = here(Arc::new(AtomicBool::new(false)));
        let ran = match self.ready_for_tool(&env, path, seen, words, stop) {
            Ok(project) => cargo::run(&env, project, words, stop),
            Err(why) => return Did::left(path, why),
        };
        let why = match ran {
            Err(why) => why,
            Ok(ran) if !ran.ok => format!("cargo could not clean it. {}", ran.said).trim_end().into(),
            Ok(_) if std::fs::symlink_metadata(path).is_err() => {
                return Did {
                    removed: true,
                    ..Did::default()
                };
            }
            Ok(_) => "cargo ended without a complaint, but the folder is still there.".into(),
        };
        // the person may have stopped it, so this look gets a stop of its own
        let look = Stop {
            cancel: &AtomicBool::new(false),
            until: Instant::now() + LOOK_AFTER,
        };
        let now = hold::hold(path, env.uid).and_then(|held| hold::inspect(&held, env.uid, false, &look));
        Did {
            removed: !now.is_ok_and(|now| now >= before),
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
        self.offered(env, path)?;
        if hold::hold(path, env.uid)?.id != seen.id {
            return Err(REPLACED.into());
        }
        path.parent().ok_or_else(|| "It has no project.".into())
    }
}

/// Neither home nor any other folder with things of its own may be inside.
fn keeps_nothing_else(env: &Env, path: &Path) -> Result<(), String> {
    let home = env.home()?;
    let real = |path: PathBuf| std::fs::canonicalize(&path).unwrap_or(path);
    let named = [
        "XDG_DATA_HOME",
        "XDG_CONFIG_HOME",
        "XDG_STATE_HOME",
        "XDG_CACHE_HOME",
        "CARGO_HOME",
    ];
    let set = named.iter().filter_map(|name| env.vars.get(*name).map(PathBuf::from));
    let usual = [".local/share", ".config", ".local/state", ".cache"].map(|below| home.join(below));
    let trash = trash::data(env).ok().map(|data| data.join("Trash"));
    let mut kept = set.chain(usual).chain(trash).chain([home.clone()]).map(real);
    if path.parent().is_none() || kept.any(|k| k.starts_with(path)) {
        return Err("Folders that must stay are inside it.".into());
    }
    Ok(())
}
