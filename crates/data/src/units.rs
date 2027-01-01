pub mod about;
mod bus;
#[cfg(any(test, feature = "test-support"))]
pub mod fake;
pub mod log;
#[cfg(test)]
mod tests;
pub mod usage;

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread;
use std::time::{Duration, Instant};

use zbus::zvariant::OwnedValue;

use super::systemd::Runner;
use super::why::Props;

/// Signals arrive in storms (a daemon-reload touches every unit), so the list is re-read and changes sent no oftener.
const RELIST_EVERY: Duration = Duration::from_millis(500);
const FLUSH_EVERY: Duration = Duration::from_millis(250);
/// A reload whose end was never announced stops holding the list back after this.
const RELOAD_LIMIT: Duration = Duration::from_secs(30);
const BATCH: usize = 32;
const SIGNALS_PER_TURN: usize = 2000;

/// Units whose restart ends the user's session or the desktop under them.
const SESSION_UNITS: &[&str] = &[
    "user",
    "user-runtime-dir",
    "display-manager",
    "gdm",
    "gdm3",
    "sddm",
    "lightdm",
    "greetd",
    "ly",
    "dbus",
    "dbus-broker",
];

/// Safe to hand to `systemctl restart`: a well formed service, socket or mount that the session does not hang on.
pub fn restartable_unit(name: &str) -> bool {
    let Some(stem) = [".service", ".socket", ".mount"]
        .into_iter()
        .find_map(|s| name.strip_suffix(s))
    else {
        return false;
    };
    let well_formed = name.len() <= 255
        && !name.starts_with('-')
        && name.matches('@').count() <= 1
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b":-_.\\@".contains(&b));
    let (prefix, instance) = stem.split_once('@').map_or((stem, None), |(p, i)| (p, Some(i)));
    well_formed
        && !prefix.is_empty()
        && instance.is_none_or(|i| !i.is_empty())
        && !SESSION_UNITS.contains(&prefix)
        && !prefix.starts_with("dbus-:")
}

/// `--user` reaches this user's own manager; a system unit goes to systemd, which asks polkit.
pub fn unit_args<'a>(verb: &'static str, unit: &'a str, user: bool) -> Vec<&'a str> {
    let mut args = Vec::with_capacity(4);
    if user {
        args.push("--user");
    }
    args.extend([verb, "--", unit]);
    args
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Id {
    pub name: String,
    pub user: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Details {
    #[default]
    Unread,
    Read,
    Unreadable(String),
}

/// `code` is `CLD_EXITED` (1), `CLD_KILLED` (2) or `CLD_DUMPED` (3); `status` the exit status or signal number.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Exit {
    pub code: i32,
    pub status: i32,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Unit {
    pub name: String,
    pub user: bool,
    pub description: String,
    pub kind: String,
    pub active: String,
    pub sub: String,
    /// Empty for a unit file that is not loaded (`masked` if it is masked).
    pub load: String,
    pub file_state: Option<String>,
    pub preset: Option<String>,
    pub result: Option<String>,
    pub exit: Option<Exit>,
    pub restarts: Option<u32>,
    pub main_pid: Option<u32>,
    pub memory: Option<u64>,
    pub cpu_ns: Option<u64>,
    pub tasks: Option<u64>,
    pub since: Option<u64>,
    pub fragment: Option<String>,
    pub drop_ins: Vec<String>,
    pub triggers: Vec<String>,
    pub triggered_by: Vec<String>,
    /// As journald writes `_SYSTEMD_INVOCATION_ID`.
    pub invocation: Option<String>,
    pub details: Details,
}

impl Unit {
    fn new(name: &str, user: bool) -> Self {
        Self {
            name: name.to_owned(),
            user,
            kind: kind(name).to_owned(),
            ..Self::default()
        }
    }

    pub fn id(&self) -> Id {
        Id {
            name: self.name.clone(),
            user: self.user,
        }
    }

    fn failed(&self) -> bool {
        self.active == "failed"
    }
}

fn kind(name: &str) -> &str {
    name.rsplit_once('.').map_or("", |(_, k)| k)
}

/// What the unit file's state means for when it starts.
pub fn enabled(state: &str) -> &str {
    match state {
        "enabled" | "enabled-runtime" => "Yes",
        "disabled" => "No",
        "static" => "Static",
        "indirect" => "Indirect",
        "masked" | "masked-runtime" => "Masked",
        "generated" => "Generated",
        "transient" => "Transient",
        "linked" | "linked-runtime" => "Linked",
        other => other,
    }
}

/// [`enabled`] as an answer to "does it start by itself?".
pub fn starts(state: &str, user: bool) -> &str {
    match state {
        "enabled" | "enabled-runtime" if user => "Yes, when you sign in",
        "enabled" | "enabled-runtime" => "Yes, with the machine",
        "disabled" => "No, only when something asks for it",
        "static" => "Only when something asks for it",
        "indirect" => "Through another unit that is enabled with it",
        "generated" => "Set by another file, such as fstab or autostart",
        "transient" => "No, a program made it for this run only",
        other => enabled(other),
    }
}

pub fn rank(u: &Unit) -> u8 {
    match (u.active.as_str(), u.sub.as_str()) {
        ("failed", _) => 0,
        ("activating", _) => 1,
        ("active", "exited") => 3,
        ("active" | "reloading" | "deactivating", _) => 2,
        _ => 4,
    }
}

pub fn order(a: &Unit, b: &Unit) -> Ordering {
    (rank(a), &a.name, a.user).cmp(&(rank(b), &b.name, b.user))
}

#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    Listed {
        user: bool,
        units: Vec<Unit>,
        files_error: Option<String>,
    },
    Changed(Vec<Unit>),
    Unavailable {
        user: bool,
        reason: String,
    },
}

#[derive(Debug, Clone, Default, PartialEq)]
pub enum State {
    #[default]
    Reading,
    Ready {
        files_error: Option<String>,
    },
    Unavailable(String),
}

#[derive(Debug, Default)]
pub struct Units {
    map: BTreeMap<Id, Unit>,
    pub system: State,
    pub user: State,
}

impl Units {
    pub fn apply(&mut self, event: Event) {
        match event {
            Event::Listed {
                user,
                units,
                files_error,
            } => {
                self.map.retain(|id, _| id.user != user);
                self.map.extend(units.into_iter().map(|u| (u.id(), u)));
                *self.state(user) = State::Ready { files_error };
            }
            Event::Changed(units) => self.map.extend(units.into_iter().map(|u| (u.id(), u))),
            Event::Unavailable { user, reason } => *self.state(user) = State::Unavailable(reason),
        }
    }

    fn state(&mut self, user: bool) -> &mut State {
        if user { &mut self.user } else { &mut self.system }
    }

    pub fn get(&self, id: &Id) -> Option<&Unit> {
        self.map.get(id)
    }

    pub fn ordered(&self) -> Vec<&Unit> {
        let mut units: Vec<&Unit> = self.map.values().collect();
        units.sort_by(|a, b| order(a, b));
        units
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Listed {
    pub name: String,
    pub description: String,
    pub load: String,
    pub active: String,
    pub sub: String,
}

#[derive(Debug)]
pub enum Signal {
    Units,
    Files,
    Reloading(bool),
    Properties { name: String, props: Props },
    Closed,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ReadError {
    Gone,
    Failed(String),
}

pub trait Manager: Send {
    fn watch(&self, sink: Box<dyn Fn(Signal) -> bool + Send + Sync>) -> Result<(), String>;
    fn list_units(&self) -> Result<Vec<Listed>, String>;
    fn list_unit_files(&self) -> Result<Vec<(String, String)>, String>;
    fn properties(&self, name: &str) -> Result<Props, ReadError>;
    fn holds_session(&self, name: &str) -> Result<bool, String>;
}

type Connect = Box<dyn FnOnce() -> Result<Box<dyn Manager>, String> + Send>;

enum Msg {
    Signal(Signal),
    Visible(Vec<String>),
    Refresh(String),
    Stop,
}

pub struct Handle {
    system: Sender<Msg>,
    user: Sender<Msg>,
}

pub fn connect(user: bool) -> Result<Box<dyn Manager>, String> {
    bus::connect(user)()
}

pub fn list(manager: &dyn Manager, user: bool) -> Result<Vec<Unit>, String> {
    let listed = manager.list_units()?;
    let files = manager.list_unit_files().map(unit_files).unwrap_or_default();
    Ok(merge_listed(&BTreeMap::new(), listed, &files, user)
        .into_values()
        .collect())
}

pub fn read(manager: &dyn Manager, id: &Id) -> Result<(Unit, Props), ReadError> {
    let props = manager.properties(&id.name)?;
    let mut unit = Unit::new(&id.name, id.user);
    apply(&mut unit, &props);
    unit.details = Details::Read;
    Ok((unit, props))
}

pub fn subscribe() -> (Handle, Receiver<Event>) {
    #[cfg(any(test, feature = "test-support"))]
    return fake::subscribe();
    #[cfg(not(any(test, feature = "test-support")))]
    subscribe_with(bus::connect(false), bus::connect(true))
}

fn subscribe_with(system: Connect, user: Connect) -> (Handle, Receiver<Event>) {
    let (tx, rx) = mpsc::channel();
    let handle = Handle {
        system: spawn(false, system, tx.clone()),
        user: spawn(true, user, tx),
    };
    (handle, rx)
}

impl Handle {
    pub fn visible(&self, ids: &[Id]) {
        for (user, inbox) in [(false, &self.system), (true, &self.user)] {
            let names = ids.iter().filter(|i| i.user == user).map(|i| i.name.clone()).collect();
            let _ = inbox.send(Msg::Visible(names));
        }
    }

    /// Reads one unit's details again, for figures no signal announces (memory, CPU, tasks).
    pub fn refresh(&self, id: &Id) {
        let inbox = if id.user { &self.user } else { &self.system };
        let _ = inbox.send(Msg::Refresh(id.name.clone()));
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        let _ = self.system.send(Msg::Stop);
        let _ = self.user.send(Msg::Stop);
    }
}

fn spawn(user: bool, connect: Connect, out: Sender<Event>) -> Sender<Msg> {
    let (tx, rx) = mpsc::channel();
    let signals = tx.clone();
    thread::Builder::new()
        .name(if user { "units-user" } else { "units" }.into())
        .spawn(move || {
            let manager = connect().and_then(|m| {
                // watched before the first list, so nothing between the two is missed
                m.watch(Box::new(move |s| signals.send(Msg::Signal(s)).is_ok()))?;
                Ok(m)
            });
            let result = manager.and_then(|m| Worker::new(user, m, out.clone()).run(&rx));
            if let Err(reason) = result {
                let _ = out.send(Event::Unavailable { user, reason });
            }
        })
        .expect("spawn units thread");
    tx
}

struct Worker {
    user: bool,
    manager: Box<dyn Manager>,
    out: Sender<Event>,
    units: BTreeMap<String, Unit>,
    files: HashMap<String, String>,
    files_error: Option<String>,
    visible: BTreeSet<String>,
    stale: BTreeSet<String>,
    changed: BTreeSet<String>,
    relist: bool,
    reread_files: bool,
    reloading: Option<Instant>,
    listed_at: Instant,
    sent_at: Instant,
}

impl Worker {
    fn new(user: bool, manager: Box<dyn Manager>, out: Sender<Event>) -> Self {
        Self {
            user,
            manager,
            out,
            units: BTreeMap::new(),
            files: HashMap::new(),
            files_error: None,
            visible: BTreeSet::new(),
            stale: BTreeSet::new(),
            changed: BTreeSet::new(),
            relist: false,
            reread_files: false,
            reloading: None,
            listed_at: Instant::now(),
            sent_at: Instant::now(),
        }
    }

    fn run(mut self, inbox: &Receiver<Msg>) -> Result<(), String> {
        self.read_files();
        if !self.list(true)? {
            return Ok(());
        }
        loop {
            let first = match self.wait() {
                None => inbox.recv().map_err(|_| RecvTimeoutError::Disconnected),
                Some(wait) => inbox.recv_timeout(wait),
            };
            let first = match first {
                Ok(msg) => Some(msg),
                Err(RecvTimeoutError::Timeout) => None,
                Err(RecvTimeoutError::Disconnected) => return Ok(()),
            };
            for msg in first.into_iter().chain(inbox.try_iter().take(SIGNALS_PER_TURN)) {
                match msg {
                    Msg::Stop => return Ok(()),
                    Msg::Visible(names) => self.visible = names.into_iter().collect(),
                    Msg::Refresh(name) => {
                        self.visible.insert(name.clone());
                        self.stale.insert(name);
                    }
                    Msg::Signal(signal) => self.signal(signal)?,
                }
            }
            if self.relist && self.may_list() && self.listed_at.elapsed() >= RELIST_EVERY {
                if std::mem::take(&mut self.reread_files) {
                    self.read_files();
                }
                if !self.list(false)? {
                    return Ok(());
                }
            }
            if !self.changed.is_empty() && self.sent_at.elapsed() >= FLUSH_EVERY && !self.flush() {
                return Ok(());
            }
            let due: Vec<String> = self.due().take(BATCH).collect();
            if !due.is_empty() {
                self.read(due);
                if !self.flush() {
                    return Ok(());
                }
            }
        }
    }

    fn may_list(&self) -> bool {
        self.reloading.is_none_or(|at| at.elapsed() >= RELOAD_LIMIT)
    }

    fn wait(&self) -> Option<Duration> {
        if self.due().next().is_some() {
            return Some(Duration::ZERO);
        }
        let relist = self.relist.then(|| match self.reloading {
            Some(at) if !self.may_list() => RELOAD_LIMIT.saturating_sub(at.elapsed()),
            _ => RELIST_EVERY.saturating_sub(self.listed_at.elapsed()),
        });
        let flush = (!self.changed.is_empty()).then(|| FLUSH_EVERY.saturating_sub(self.sent_at.elapsed()));
        relist.into_iter().chain(flush).min()
    }

    fn due(&self) -> impl Iterator<Item = String> + '_ {
        self.units
            .values()
            .filter(|u| u.failed() || self.visible.contains(&u.name))
            .filter(|u| u.details == Details::Unread || self.stale.contains(&u.name))
            .map(|u| u.name.clone())
    }

    fn signal(&mut self, signal: Signal) -> Result<(), String> {
        match signal {
            Signal::Units => self.relist = true,
            Signal::Files => {
                self.relist = true;
                self.reread_files = true;
            }
            Signal::Reloading(true) => self.reloading = Some(Instant::now()),
            Signal::Reloading(false) => {
                self.reloading = None;
                self.relist = true;
                self.reread_files = true;
                self.stale.extend(self.units.keys().cloned());
            }
            Signal::Properties { name, props } => {
                if let Some(unit) = self.units.get_mut(&name) {
                    let before = unit.clone();
                    apply(unit, &props);
                    if (&before.active, &before.sub) != (&unit.active, &unit.sub) {
                        self.stale.insert(name.clone());
                    }
                    if before != *unit {
                        self.changed.insert(name);
                    }
                }
            }
            Signal::Closed => {
                return Err(format!("The {} manager's connection closed.", which(self.user)));
            }
        }
        Ok(())
    }

    fn read_files(&mut self) {
        match self.manager.list_unit_files() {
            Ok(files) => {
                self.files = unit_files(files);
                self.files_error = None;
            }
            Err(e) => self.files_error = Some(e),
        }
    }

    fn list(&mut self, first: bool) -> Result<bool, String> {
        let listed = self.manager.list_units()?;
        self.relist = false;
        self.listed_at = Instant::now();
        let units = merge_listed(&self.units, listed, &self.files, self.user);
        self.stale.extend(units.values().filter_map(|u| {
            let old = self.units.get(&u.name)?;
            ((&old.active, &old.sub) != (&u.active, &u.sub)).then(|| u.name.clone())
        }));
        self.stale.retain(|n| units.contains_key(n));
        if !first && units == self.units {
            return Ok(true);
        }
        self.units = units;
        self.changed.clear();
        Ok(self.send_list())
    }

    fn send_list(&mut self) -> bool {
        self.sent_at = Instant::now();
        let event = Event::Listed {
            user: self.user,
            units: self.units.values().cloned().collect(),
            files_error: self.files_error.clone(),
        };
        self.out.send(event).is_ok()
    }

    fn read(&mut self, names: Vec<String>) {
        let mut slow = None;
        for name in names {
            self.stale.remove(&name);
            let result = match &slow {
                Some(reason) => Err(ReadError::Failed(Clone::clone(reason))),
                None => self.manager.properties(&name),
            };
            let Some(unit) = self.units.get_mut(&name) else {
                continue;
            };
            match result {
                Ok(props) => {
                    apply(unit, &props);
                    unit.details = Details::Read;
                }
                Err(ReadError::Gone) => {
                    // not read again until the next list says whether it still exists
                    unit.details = Details::Read;
                    self.relist = true;
                    continue;
                }
                // one unanswered call stands for the rest of the batch, or each would wait out its time limit
                Err(ReadError::Failed(reason)) => {
                    unit.details = Details::Unreadable(reason.clone());
                    slow = Some(reason);
                }
            }
            self.changed.insert(name);
        }
    }

    fn flush(&mut self) -> bool {
        if self.changed.is_empty() {
            return true;
        }
        self.sent_at = Instant::now();
        let units = std::mem::take(&mut self.changed)
            .iter()
            .filter_map(|n| self.units.get(n).cloned())
            .collect();
        self.out.send(Event::Changed(units)).is_ok()
    }
}

fn which(user: bool) -> &'static str {
    if user { "user" } else { "system" }
}

/// Unit file states by unit name. Aliases are left out, as they name a unit listed under its own name.
pub(super) fn unit_files(files: Vec<(String, String)>) -> HashMap<String, String> {
    files
        .into_iter()
        .filter(|(_, state)| state != "alias")
        .filter_map(|(path, state)| Some((path.rsplit('/').next()?.to_owned(), state)))
        .collect()
}

fn template_of(name: &str) -> Option<String> {
    let (prefix, rest) = name.split_once('@')?;
    let (_, kind) = rest.rsplit_once('.')?;
    Some(format!("{prefix}@.{kind}"))
}

/// Templates are not units; their instances take the template's file state.
fn merge_listed(
    old: &BTreeMap<String, Unit>,
    listed: Vec<Listed>,
    files: &HashMap<String, String>,
    user: bool,
) -> BTreeMap<String, Unit> {
    let kept = |name: &str| old.get(name).cloned().unwrap_or_else(|| Unit::new(name, user));
    let mut units = BTreeMap::new();
    for row in listed {
        let mut unit = kept(&row.name);
        unit.description = described(&row.name, row.description);
        unit.load = row.load;
        unit.active = row.active;
        unit.sub = row.sub;
        // an instance is not among the unit files, so its own state comes from reading it
        let own = unit.file_state.take().filter(|_| unit.details == Details::Read);
        let template = || files.get(&template_of(&row.name)?).cloned();
        unit.file_state = files.get(&row.name).cloned().or(own).or_else(template);
        units.insert(row.name, unit);
    }
    for (name, state) in files {
        let template = name.rsplit_once('.').is_some_and(|(stem, _)| stem.ends_with('@'));
        if template || units.contains_key(name) {
            continue;
        }
        let mut unit = kept(name);
        unit.load = if state.starts_with("masked") {
            "masked".into()
        } else {
            String::new()
        };
        unit.active = "inactive".into();
        unit.sub = "dead".into();
        unit.file_state = Some(state.clone());
        (unit.main_pid, unit.memory, unit.cpu_ns, unit.tasks) = (None, None, None, None);
        units.insert(name.clone(), unit);
    }
    units
}

pub(super) fn get<T: TryFrom<OwnedValue>>(props: &Props, key: &str) -> Option<T> {
    props.get(key)?.try_clone().ok()?.try_into().ok()
}

/// systemd-run describes what it starts by the whole command, passwords and all.
fn described(name: &str, text: String) -> String {
    if name.starts_with("run-") || text.starts_with("[systemd-run]") {
        journal::redact::line(&text)
    } else {
        text
    }
}

/// systemd's "not set" (`u64::MAX`, zero, an empty string) clears the value.
fn apply(unit: &mut Unit, props: &Props) {
    let text = |key, into: &mut String| {
        if let Some(v) = get::<String>(props, key) {
            *into = v;
        }
    };
    text("Description", &mut unit.description);
    unit.description = described(&unit.name, std::mem::take(&mut unit.description));
    text("ActiveState", &mut unit.active);
    text("SubState", &mut unit.sub);
    text("LoadState", &mut unit.load);
    let optional = |key, into: &mut Option<String>| {
        if let Some(v) = get::<String>(props, key) {
            *into = (!v.is_empty()).then_some(v);
        }
    };
    optional("UnitFileState", &mut unit.file_state);
    optional("UnitFilePreset", &mut unit.preset);
    optional("FragmentPath", &mut unit.fragment);
    optional("Result", &mut unit.result);
    let count = |key, into: &mut Option<u64>| {
        if let Some(v) = get::<u64>(props, key) {
            *into = (v != u64::MAX).then_some(v);
        }
    };
    count("MemoryCurrent", &mut unit.memory);
    count("CPUUsageNSec", &mut unit.cpu_ns);
    count("TasksCurrent", &mut unit.tasks);
    let list = |key, into: &mut Vec<String>| {
        if let Some(v) = get::<Vec<String>>(props, key) {
            *into = v;
        }
    };
    list("DropInPaths", &mut unit.drop_ins);
    list("Triggers", &mut unit.triggers);
    list("TriggeredBy", &mut unit.triggered_by);
    if let Some(v) = get::<u32>(props, "NRestarts") {
        unit.restarts = Some(v);
    }
    if let Some(v) = get::<u32>(props, "MainPID") {
        unit.main_pid = (v != 0).then_some(v);
    }
    if let Some(code) = get::<i32>(props, "ExecMainCode") {
        let status = get::<i32>(props, "ExecMainStatus").unwrap_or_default();
        unit.exit = (code != 0).then_some(Exit { code, status });
    }
    if let Some(id) = get::<Vec<u8>>(props, "InvocationID") {
        unit.invocation = id
            .iter()
            .any(|b| *b != 0)
            .then(|| id.iter().map(|b| format!("{b:02x}")).collect());
    }
    let since = match unit.active.as_str() {
        "active" | "reloading" => "ActiveEnterTimestamp",
        "activating" => "InactiveExitTimestamp",
        "deactivating" => "ActiveExitTimestamp",
        _ => "InactiveEnterTimestamp",
    };
    if let Some(v) = get::<u64>(props, since) {
        unit.since = (v != 0 && v != u64::MAX).then_some(v);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verb {
    Start,
    Stop,
    Restart,
    Reload,
    Enable,
    Disable,
    ResetFailed,
}

impl Verb {
    pub fn word(self) -> &'static str {
        match self {
            Verb::Start => "start",
            Verb::Stop => "stop",
            Verb::Restart => "restart",
            Verb::Reload => "reload",
            Verb::Enable => "enable",
            Verb::Disable => "disable",
            Verb::ResetFailed => "reset-failed",
        }
    }

    fn takes_away(self) -> bool {
        matches!(self, Verb::Stop | Verb::Restart | Verb::Disable)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ActError {
    Protected,
    NoAgent { command: String },
    Failed(String),
}

/// By name alone; `act` also asks the manager whether the unit holds the session.
pub fn offered(verb: Verb, name: &str) -> bool {
    if matches!(verb, Verb::Start | Verb::Restart) && (!startable_kind(name) || changes_machine_state(name)) {
        return false;
    }
    if !verb.takes_away() {
        return true;
    }
    // a timer or path unit follows the same rule as the service of its name
    let name = match name.rsplit_once('.') {
        Some((stem, "timer" | "path")) => format!("{stem}.service"),
        _ => name.to_owned(),
    };
    restartable_unit(&name)
}

/// Starting a target can switch the machine off or leave the desktop; the kinds here run one thing.
fn startable_kind(name: &str) -> bool {
    let kind = name.rsplit_once('.').map_or("", |(_, k)| k);
    ["service", "socket", "timer", "path", "mount", "automount", "swap"].contains(&kind)
}

fn changes_machine_state(name: &str) -> bool {
    const STATES: [&str; 11] = [
        "poweroff",
        "reboot",
        "halt",
        "kexec",
        "suspend",
        "hibernate",
        "sleep",
        "rescue",
        "emergency",
        "exit",
        "factory",
    ];
    let stem = name.rsplit_once('.').map_or(name, |(s, _)| s);
    stem.split(['-', '@']).any(|word| STATES.contains(&word))
}

/// Blocking, for as long as polkit's dialog is open; call it off the UI thread.
pub fn act(verb: Verb, id: &Id) -> Result<(), ActError> {
    #[cfg(any(test, feature = "test-support"))]
    return fake::act(verb, id);
    #[cfg(not(any(test, feature = "test-support")))]
    act_with(&super::systemd::System, bus::connect(id.user), verb, id)
}

fn act_with(runner: &dyn Runner, connect: Connect, verb: Verb, id: &Id) -> Result<(), ActError> {
    if !offered(verb, &id.name) {
        return Err(ActError::Protected);
    }
    if verb.takes_away() {
        let unchecked = |e: String| {
            ActError::Failed(format!(
                "Could not check that this unit is safe to {}: {e}",
                verb.word()
            ))
        };
        let manager = connect().map_err(unchecked)?;
        if manager.holds_session(&id.name).map_err(unchecked)? {
            return Err(ActError::Protected);
        }
        if matches!(verb, Verb::Stop | Verb::Restart) {
            wake(runner, &*manager, verb, id)?;
        }
    }
    let args = unit_args(verb.word(), &id.name, id.user);
    let ran = runner
        .run("systemctl", &args)
        .map_err(|e| ActError::Failed(format!("Could not run systemctl: {e}")))?;
    if ran.ok {
        return Ok(());
    }
    let message = ran.stderr.trim();
    Err(if message.contains("Interactive authentication required") {
        ActError::NoAgent {
            command: format!("sudo systemctl {} {}", verb.word(), shell_word(&id.name)),
        }
    } else if message.is_empty() {
        ActError::Failed(format!("systemctl {} failed", args.join(" ")))
    } else {
        ActError::Failed(message.to_owned())
    })
}

/// systemd 256 and newer neither stops nor restarts a paused unit.
fn wake(runner: &dyn Runner, manager: &dyn Manager, verb: Verb, id: &Id) -> Result<(), ActError> {
    let props = manager.properties(&id.name).ok();
    let state = props
        .and_then(|p| get::<String>(&p, "FreezerState"))
        .unwrap_or_default();
    let by_parent = state.ends_with("-by-parent");
    if !by_parent && !matches!(state.as_str(), "frozen" | "freezing") {
        return Ok(());
    }
    if by_parent || !id.user {
        return Err(ActError::Failed(format!(
            "It is paused. It has to go on before you can {} it.",
            verb.word()
        )));
    }
    let failed = |e: String| ActError::Failed(format!("It is paused and could not be continued: {e}"));
    let ran = runner
        .run("systemctl", &unit_args("thaw", &id.name, true))
        .map_err(|e| failed(e.to_string()))?;
    if ran.ok {
        Ok(())
    } else {
        Err(failed(ran.stderr.trim().to_owned()))
    }
}

/// Unit names keep systemd's `\x2d` escapes, which a shell would eat unquoted.
fn shell_word(name: &str) -> String {
    if name.contains('\\') {
        format!("'{name}'")
    } else {
        name.to_owned()
    }
}
