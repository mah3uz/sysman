mod catalogue;
mod fetch;
mod held;
mod node;
mod placed;
#[cfg(test)]
mod tests;
mod unpack;

use std::io::{self, ErrorKind};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;
use std::{fs, thread};

pub(super) use placed::{Runs, hold};

use super::find::{self, Launch, Missing};
use super::limit::{self, Held};
use crate::draft;
use crate::format::bytes;
use catalogue::{Archive, CATALOGUE, Catalogue, HERE, NODE, OLDEST_NODE, Offered, Packages};
use fetch::Client;
use placed::{Node, Note, Placed, Store};

/// Left free for everything else on the disk.
const RESERVE: u64 = 500 << 20;
const ASK: Duration = Duration::from_secs(15);

/// An assistant, and what is to be done to use it in Ask. Without an account it can be ready and still ask to sign in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Offer {
    pub name: &'static str,
    pub maker: &'static str,
    pub step: Step,
    /// The user's own program, wherever it came from.
    pub program: Option<PathBuf>,
    /// What [`start`] would fetch. `None` where there is nothing to fetch.
    pub download: Option<Download>,
    /// What sysman put there and [`remove`] takes away again.
    pub installed: Option<Installed>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    Ready,
    /// The user has the assistant, and only what connects it is missing.
    Connect,
    Install,
    /// It works, and this sysman has a newer one of what it installed.
    Update,
    Problem(Problem),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Download {
    pub parts: Vec<Part>,
    pub installed_bytes: u64,
    pub into: PathBuf,
}

impl Download {
    pub fn bytes(&self) -> u64 {
        self.parts.iter().map(|part| part.bytes).sum()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Part {
    pub what: &'static str,
    pub from: &'static str,
    pub bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Installed {
    pub version: String,
    pub folder: PathBuf,
    /// Only what connects the user's own program, not an assistant of its own.
    pub connector_only: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Problem {
    NoNetwork,
    /// Something between here and the maker does not let it through.
    Blocked(String),
    /// Somebody else answered for the maker, or a certificate is not trusted here.
    NotSafe(String),
    /// The maker's server failed, with its number.
    Server(String, u16),
    Broken(String),
    WrongContent,
    Space {
        needed: u64,
        free: u64,
    },
    DiskFull,
    /// A folder or file could not be used.
    Disk(String),
    NotForThisProcessor,
    /// Only the distribution has Node for this system.
    NoNode,
    /// The user's own program is older than sysman can work with.
    TooOld {
        name: &'static str,
        oldest: u32,
    },
    /// This kernel can't hold it back.
    Hold(&'static str),
    NotTried(&'static str),
    DoesNotStart(String),
    /// Another install or removal is running, in this window or elsewhere.
    Busy,
    InUse(&'static str),
    /// sysman does not install this one.
    NotOffered,
    NotInstalled(&'static str),
    Unexpected(String),
}

impl Problem {
    /// Why, and what to do about it.
    pub fn text(&self) -> String {
        match self {
            Self::NoNetwork => "The internet could not be reached. Check the connection, then try again.".into(),
            Self::Blocked(host) => format!(
                "{host} did not allow the download. A company network or a proxy may block it. Try another network."
            ),
            Self::NotSafe(host) => format!(
                "The connection to {host} is not safe, so nothing was fetched. Check the date of this computer and \
                 whether the network asks you to sign in first."
            ),
            Self::Server(host, number) => {
                format!("{host} has a problem of its own (error {number}). Try again later.")
            }
            Self::Broken(host) => format!("The download from {host} kept breaking off. Try again."),
            Self::WrongContent => {
                "What came is not what was expected. Nothing was installed. Try again, and on another network if it \
                 happens again."
                    .into()
            }
            Self::Space { needed, free } => format!(
                "There is not enough space: {} are needed and {} are free. Make some room, then try again.",
                bytes(*needed as f64),
                bytes(*free as f64)
            ),
            Self::DiskFull => "The disk is full. Nothing was installed. Make some room, then try again.".into(),
            Self::Disk(why) => format!("sysman could not use its own folder: {why}."),
            Self::NotForThisProcessor => "It is not made for the processor of this computer.".into(),
            Self::NoNode => {
                "It needs Node.js 22 or newer with npm. Install nodejs and npm with the package manager of your \
                 system, then try again."
                    .into()
            }
            Self::TooOld { name, oldest } => {
                format!("Your {name} is too old. sysman works with version {oldest} and newer. Update {name} first.")
            }
            Self::Hold(name) => format!(
                "{name} only asks first where Linux can hold it back, and this version can't. A newer Linux can."
            ),
            Self::NotTried(name) => format!("{name} does not work inside sysman yet."),
            Self::DoesNotStart(why) => {
                format!("It was fetched but does not start here, so it was not installed: {why}")
            }
            Self::Busy => {
                "Another assistant is being installed or removed right now. Try again when that is done.".into()
            }
            Self::InUse(name) => format!("{name} is in use. End its conversation, then try again."),
            Self::NotOffered => "sysman does not install this assistant.".into(),
            Self::NotInstalled(name) => format!("{name} is not connected yet."),
            Self::Unexpected(why) => format!("It did not work: {why}"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    Done,
    Stopped,
    Failed(Problem),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Preparing,
    Fetching(&'static str),
    Unpacking(&'static str),
    Checking,
    Finishing,
}

impl Phase {
    pub fn text(self) -> String {
        match self {
            Self::Preparing => "Getting ready".into(),
            Self::Fetching(what) => format!("Fetching {what}"),
            Self::Unpacking(what) => format!("Unpacking {what}"),
            Self::Checking => "Checking that it starts".into(),
            Self::Finishing => "Almost done".into(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Progress {
    pub phase: Phase,
    /// Bytes of this phase. `of` is 0 where the size is not known.
    pub done: u64,
    pub of: u64,
}

struct Going {
    progress: Progress,
    outcome: Option<Outcome>,
    stop: bool,
}

struct Shared {
    name: &'static str,
    going: Mutex<Going>,
    changed: Condvar,
}

/// An install or update that is running or over. Clones are the same one; dropping them all does not stop it.
#[derive(Clone)]
pub struct Work(Arc<Shared>);

impl Work {
    fn tell(&self, phase: Phase, done: u64, of: u64) {
        self.0.going.lock().unwrap().progress = Progress { phase, done, of };
    }

    fn go_on(&self) -> Result<(), Halt> {
        if self.0.going.lock().unwrap().stop {
            return Err(Halt::Stopped);
        }
        Ok(())
    }

    fn sleep(&self, time: Duration) -> Result<(), Halt> {
        let going = self.0.going.lock().unwrap();
        let (going, _) = self.0.changed.wait_timeout_while(going, time, |g| !g.stop).unwrap();
        drop(going);
        self.go_on()
    }

    fn end(&self, outcome: Outcome) {
        self.0.going.lock().unwrap().outcome = Some(outcome);
        self.0.changed.notify_all();
    }

    fn new(name: &'static str) -> Self {
        Self(Arc::new(Shared {
            name,
            going: Mutex::new(Going {
                progress: Progress {
                    phase: Phase::Preparing,
                    done: 0,
                    of: 0,
                },
                outcome: None,
                stop: false,
            }),
            changed: Condvar::new(),
        }))
    }

    /// One that stands still, to be shown.
    #[cfg(any(test, debug_assertions, feature = "test-support"))]
    pub fn made_up(name: &'static str, progress: Progress, outcome: Option<Outcome>) -> Self {
        let work = Self::new(name);
        *work.0.going.lock().unwrap() = Going {
            progress,
            outcome,
            stop: false,
        };
        work
    }

    pub fn name(&self) -> &'static str {
        self.0.name
    }

    pub fn progress(&self) -> Progress {
        self.0.going.lock().unwrap().progress
    }

    /// Returns at once; [`Outcome::Stopped`] follows, or [`Outcome::Done`] if it was too late.
    pub fn stop(&self) {
        self.0.going.lock().unwrap().stop = true;
        self.0.changed.notify_all();
    }

    /// `None` while it runs.
    pub fn outcome(&self) -> Option<Outcome> {
        self.0.going.lock().unwrap().outcome.clone()
    }

    /// Blocks until it is over.
    pub fn wait(&self) -> Outcome {
        let going = self.0.going.lock().unwrap();
        let going = self.0.changed.wait_while(going, |g| g.outcome.is_none()).unwrap();
        going.outcome.clone().unwrap_or(Outcome::Stopped)
    }
}

enum Halt {
    Stopped,
    Problem(Problem),
}

impl From<Problem> for Halt {
    fn from(problem: Problem) -> Self {
        Self::Problem(problem)
    }
}

fn disk(e: io::Error) -> Problem {
    match e.kind() {
        ErrorKind::StorageFull | ErrorKind::QuotaExceeded => Problem::DiskFull,
        _ => Problem::Disk(draft::why(&e)),
    }
}

/// The assistants sysman can install, and others on this computer. Blocks: some are run to learn their version.
pub fn offers() -> Vec<Offer> {
    Ground::real().offers()
}

/// Installs, connects or updates it for this user, on a thread of its own. The one that already runs if it is the same.
pub fn start(name: &str) -> Result<Work, Problem> {
    Ground::real().start(name, &NOW)
}

/// The one that runs in this program, in whichever window it was started.
pub fn running() -> Option<Work> {
    NOW.lock().unwrap().clone().filter(|work| work.outcome().is_none())
}

/// Whether one runs anywhere, also in another program of this user.
pub fn is_running() -> bool {
    placed::is_locked(&root())
}

/// Starts it for a moment to see whether it answers, without an account and without a question to it. Blocks.
pub fn check(name: &str) -> Result<(), Problem> {
    Ground::real().check(name)
}

/// Takes away what sysman installed for it, never the user's own program, settings or login. Blocks.
pub fn remove(name: &str) -> Result<(), Problem> {
    Ground::real().remove(name)
}

#[cfg(any(test, feature = "test-support"))]
thread_local! {
    pub static INSTEAD: std::cell::RefCell<PathBuf> = std::cell::RefCell::new("/dev/null/assistants".into());
}

pub(crate) fn root() -> PathBuf {
    #[cfg(any(test, feature = "test-support"))]
    return INSTEAD.with(|p| p.borrow().clone());
    #[cfg(not(any(test, feature = "test-support")))]
    sysman_config::data_dir().join("assistants")
}

/// What sysman installed for it.
pub(super) fn made(root: &Path, name: &str) -> Option<Runs> {
    let id = CATALOGUE.offered.iter().find(|offered| offered.name == name)?.id;
    Some(placed::all(root, id).first()?.runs(root))
}

static NOW: Mutex<Option<Work>> = Mutex::new(None);

/// Where it all happens, so that a test has its own.
struct Ground {
    root: PathBuf,
    catalogue: Catalogue,
    here: Option<usize>,
    /// Where the user's own programs are.
    folders: Vec<PathBuf>,
    held: Held,
    client: fn() -> Client,
    free: fn(&Path) -> Option<u64>,
}

enum Plan {
    Program(&'static str, Archive),
    Packages {
        packages: Packages,
        whole: bool,
        node: Node,
        /// Where that has to be fetched first.
        fetch: Option<Archive>,
    },
}

impl Plan {
    fn parts(&self, offered: &Offered) -> (Vec<Part>, u64) {
        let of = |archive: &Archive| Part {
            what: archive.what,
            from: fetch::host(archive.url),
            bytes: archive.bytes,
        };
        match self {
            Self::Program(_, archive) => (vec![of(archive)], archive.installed),
            Self::Packages {
                packages, whole, fetch, ..
            } => {
                let (bytes, installed) = packages.size(*whole);
                let connector = Part {
                    what: if *whole { offered.name } else { CONNECTOR },
                    from: node::HOST,
                    bytes,
                };
                let parts = fetch.iter().map(of).chain([connector]).collect();
                (parts, installed + fetch.map_or(0, |node| node.installed))
            }
        }
    }
}

const CONNECTOR: &str = "the connector";

fn free(path: &Path) -> Option<u64> {
    let s = rustix::fs::statvfs(path).ok()?;
    Some(s.f_bavail * s.f_frsize)
}

/// Of those that sysman does not install.
fn maker(name: &str) -> &'static str {
    match name {
        "Gemini" | "Antigravity" => "Google",
        "Copilot" => "GitHub",
        "Cursor" => "Anysphere",
        "Qwen Code" => "Alibaba",
        "Kimi" => "Moonshot AI",
        "Auggie" => "Augment Code",
        "Droid" => "Factory",
        "Mistral Vibe" => "Mistral AI",
        "Grok" => "xAI",
        _ => "another maker",
    }
}

impl Ground {
    fn real() -> Self {
        Self {
            root: root(),
            catalogue: CATALOGUE,
            here: HERE,
            folders: find::usual(),
            held: limit::held(),
            client: Client::new,
            free,
        }
    }

    fn offered(&self, name: &str) -> Result<&'static Offered, Problem> {
        let mut offered = self.catalogue.offered.iter();
        offered.find(|o| o.name == name).ok_or(Problem::NotOffered)
    }

    fn agents(&self) -> Vec<super::Agent> {
        find::look(&self.folders, &self.held, Some(ASK), &self.root)
    }

    fn offers(&self) -> Vec<Offer> {
        if placed::has_rest(&self.root)
            && let Ok(store) = Store::open(&self.root)
        {
            store.sweep();
        }
        let agents = self.agents();
        let ours = self
            .catalogue
            .offered
            .iter()
            .map(|offered| self.offer(offered, &agents));
        let others = agents.iter().filter(|agent| self.offered(agent.name).is_err());
        let others = others.map(|agent| Offer {
            name: agent.name,
            maker: maker(agent.name),
            step: match agent.hosting {
                Ok(_) => Step::Ready,
                Err(missing) => Step::Problem(problem(agent.name, missing)),
            },
            program: Some(agent.program.clone()),
            download: None,
            installed: None,
        });
        ours.chain(others).collect()
    }

    fn step(&self, offered: &Offered, agents: &[super::Agent], placed: Option<&Placed>) -> Step {
        let name = offered.name;
        if !find::can_be_held(name, &self.held) {
            return Step::Problem(Problem::Hold(name));
        }
        match agents
            .iter()
            .find(|agent| agent.name == name)
            .map(|agent| &agent.hosting)
        {
            Some(Ok(launch)) if launch.in_use.is_some() && placed.is_some_and(|p| self.is_old(offered, p)) => {
                Step::Update
            }
            Some(Ok(_)) => Step::Ready,
            Some(Err(Missing::Adapter(_))) => Step::Connect,
            Some(Err(missing)) => Step::Problem(problem(name, *missing)),
            None => Step::Install,
        }
    }

    fn is_old(&self, offered: &Offered, placed: &Placed) -> bool {
        placed::numbers(&placed.version) < placed::numbers(offered.version)
            || placed.own_node().is_some_and(|node| node != self.catalogue.node.0)
    }

    fn offer(&self, offered: &'static Offered, agents: &[super::Agent]) -> Offer {
        let placed = placed::all(&self.root, offered.id).into_iter().next();
        let mut step = self.step(offered, agents, placed.as_ref());
        let mut download = None;
        if matches!(step, Step::Connect | Step::Install | Step::Update) {
            match self.plan(offered) {
                Ok(plan) => {
                    let (parts, installed_bytes) = plan.parts(offered);
                    download = Some(Download {
                        parts,
                        installed_bytes,
                        into: self.root.join(offered.id).join(offered.version),
                    });
                }
                Err(_) if step == Step::Update => step = Step::Ready,
                Err(problem) => step = Step::Problem(problem),
            }
        }
        Offer {
            name: offered.name,
            maker: offered.maker,
            step,
            program: find::is_there(offered.name, &self.folders),
            download,
            installed: placed.map(|placed| placed.installed()),
        }
    }

    fn plan(&self, offered: &Offered) -> Result<Plan, Problem> {
        let here = self.here.ok_or(Problem::NotForThisProcessor)?;
        let archive = offered
            .program
            .and_then(|(name, archives)| Some(Plan::Program(name, archives[here]?)));
        let Some(packages) = offered.packages else {
            return archive.ok_or(Problem::NotForThisProcessor);
        };
        let whole = find::usable(offered.name, &self.folders).is_none();
        if whole && let Some(archive) = archive {
            return Ok(archive);
        }
        let (node, fetch) = match self.node(here) {
            Ok(node) => node,
            Err(problem) => return archive.ok_or(problem),
        };
        Ok(Plan::Packages {
            packages,
            whole,
            node,
            fetch,
        })
    }

    fn node(&self, here: usize) -> Result<(Node, Option<Archive>), Problem> {
        let runs = |folder: &&PathBuf| {
            let there = |name| find::place(name, std::slice::from_ref(*folder));
            there("npm")
                .and(there("node"))
                .is_some_and(|node| find::major_of(&node, &self.folders) >= OLDEST_NODE)
        };
        if let Some(folder) = self.folders.iter().find(runs) {
            return Ok((Node::Computer(folder.clone()), None));
        }
        let (version, archives) = self.catalogue.node;
        let own = Node::Own(version.to_owned());
        if own.folder(&self.root).join("node").is_file() {
            return Ok((own, None));
        }
        Ok((own, Some(archives[here].ok_or(Problem::NoNode)?)))
    }

    fn start(self, name: &str, now: &Mutex<Option<Work>>) -> Result<Work, Problem> {
        let offered = self.offered(name)?;
        let mut now = now.lock().unwrap();
        if let Some(running) = now.as_ref().filter(|work| work.outcome().is_none()) {
            return if running.name() == offered.name {
                Ok(running.clone())
            } else {
                Err(Problem::Busy)
            };
        }
        let store = Store::open(&self.root)?;
        let work = Work::new(offered.name);
        *now = Some(work.clone());
        let ours = work.clone();
        thread::spawn(move || {
            let went = catch_unwind(AssertUnwindSafe(|| {
                store.sweep();
                self.install(offered, &store, &ours)
            }));
            store.clear();
            store.tidy();
            drop(store);
            ours.end(match went {
                Ok(Ok(())) => Outcome::Done,
                Ok(Err(Halt::Stopped)) => Outcome::Stopped,
                Ok(Err(Halt::Problem(problem))) => Outcome::Failed(problem),
                Err(_) => Outcome::Failed(Problem::Unexpected("sysman made a mistake here.".into())),
            });
        });
        Ok(work)
    }

    fn install(&self, offered: &'static Offered, store: &Store, work: &Work) -> Result<(), Halt> {
        if !find::trusted(&self.root, true) {
            return Err(Problem::Disk("others may write there".into()).into());
        }
        let placed = placed::all(&self.root, offered.id).into_iter().next();
        match self.step(offered, &self.agents(), placed.as_ref()) {
            Step::Ready => return Ok(()),
            Step::Problem(problem) => return Err(problem.into()),
            Step::Connect | Step::Install | Step::Update => {}
        }
        let plan = self.plan(offered)?;
        let place = self.root.join(offered.id).join(offered.version);
        let busy = Problem::InUse(offered.name);
        if placed::unused(&place).is_none() {
            return Err(busy.into());
        }
        let (parts, installed) = plan.parts(offered);
        let needed = parts.iter().map(|part| part.bytes).sum::<u64>() + installed + RESERVE;
        if let Some(free) = (self.free)(&self.root).filter(|free| *free < needed) {
            return Err(Problem::Space { needed, free }.into());
        }
        let build = store.build()?;
        let new = build.join("new");
        let note = match plan {
            Plan::Program(program, archive) => {
                self.bring(&archive, &build, &new, work)?;
                Note::Program(program.to_owned())
            }
            Plan::Packages {
                packages,
                whole,
                node,
                fetch,
            } => {
                if let Some(archive) = fetch {
                    self.bring_node(&archive, store, &build, work)?;
                }
                fs::create_dir(&new).map_err(disk)?;
                let what = if whole { offered.name } else { CONNECTOR };
                node::packages(&packages, whole, &node.folder(&self.root), (&new, &build), what, work)?;
                Note::Script {
                    entry: packages.entry.to_owned(),
                    node,
                    whole,
                }
            }
        };
        placed::complete(&new, &note).map_err(disk)?;
        work.tell(Phase::Checking, 0, 0);
        let runs = Placed {
            version: offered.version.to_owned(),
            folder: new.clone(),
            note,
        };
        let runs = runs.runs(&self.root);
        let own = if runs.whole {
            None
        } else {
            find::usable(offered.name, &self.folders)
        };
        let launch = find::launch_of(offered.name, runs, own.as_deref(), &self.folders).ok_or(Problem::NotOffered)?;
        self.prove(offered, &launch, &build, work)?;
        work.go_on()?;
        work.tell(Phase::Finishing, 0, 0);
        Ok(store.put(&new, offered.id, offered.version, busy)?)
    }

    fn bring(&self, archive: &Archive, build: &Path, into: &Path, work: &Work) -> Result<(), Halt> {
        let packed = build.join("archive");
        work.tell(Phase::Fetching(archive.what), 0, archive.bytes);
        (self.client)().fetch(archive, &packed, work)?;
        work.tell(Phase::Unpacking(archive.what), 0, archive.installed);
        fs::create_dir(into).map_err(disk)?;
        unpack::unpack(archive, &packed, into, work)?;
        fs::remove_file(&packed).map_err(disk)?;
        Ok(())
    }

    fn bring_node(&self, archive: &Archive, store: &Store, build: &Path, work: &Work) -> Result<(), Halt> {
        let new = build.join(NODE);
        self.bring(archive, build, &new, work)?;
        work.tell(Phase::Checking, 0, 0);
        let program = new.join("bin/node");
        let launch = Launch::plain(program);
        held::starts(&launch, Some(&["--version"]), &build.join("check"), work)?;
        Ok(store.put(&new, NODE, self.catalogue.node.0, Problem::Busy)?)
    }

    fn prove(&self, offered: &Offered, launch: &Launch, build: &Path, work: &Work) -> Result<(), Halt> {
        let place = build.join("check");
        // Those with a connector are greeted; the others are not known to answer before their user chose a model.
        let ours = launch.in_use.is_some() && launch.args.is_empty();
        if offered.packages.is_none() || ours {
            held::starts(launch, Some(offered.proof), &place, work)?;
        }
        if offered.packages.is_some() {
            held::starts(launch, None, &place, work)?;
        }
        Ok(())
    }

    fn check(&self, name: &str) -> Result<(), Problem> {
        let offered = self.offered(name)?;
        let agents = self.agents();
        let agent = agents
            .into_iter()
            .find(|agent| agent.name == name)
            .ok_or(Problem::NotInstalled(offered.name))?;
        let launch = agent.hosting.map_err(|missing| problem(offered.name, missing))?;
        let store = Store::open(&self.root)?;
        store.sweep();
        let checked = store
            .build()
            .map_err(Halt::from)
            .and_then(|build| self.prove(offered, &launch, &build, &Work::new(offered.name)));
        store.clear();
        match checked {
            Err(Halt::Problem(problem)) => Err(problem),
            _ => Ok(()),
        }
    }

    fn remove(&self, name: &str) -> Result<(), Problem> {
        let offered = self.offered(name)?;
        if !self.root.exists() {
            return Ok(());
        }
        let store = Store::open(&self.root)?;
        store.sweep();
        let all = placed::all(&self.root, offered.id);
        let unused: Option<Vec<_>> = all.iter().map(|placed| placed::unused(&placed.folder)).collect();
        let Some(_alone) = unused else {
            return Err(Problem::InUse(offered.name));
        };
        for placed in &all {
            store.discard(&placed.folder).map_err(disk)?;
        }
        store.tidy();
        Ok(())
    }
}

fn problem(name: &'static str, missing: Missing) -> Problem {
    match missing {
        Missing::Adapter(_) => Problem::NotInstalled(name),
        Missing::Newer(oldest) => Problem::TooOld { name, oldest },
        Missing::Hold => Problem::Hold(name),
        Missing::NotTried | Missing::Unasked => Problem::NotTried(name),
    }
}
