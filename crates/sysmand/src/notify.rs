//! The `alerts` thread: records alerts in `history.db` and shows them as desktop notifications.

use std::borrow::Cow;
use std::collections::{HashMap, VecDeque};
use std::ffi::OsStr;
use std::fmt::Display;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender, TrySendError};
use std::thread;
use std::time::{Duration, Instant};

use jiff::Timestamp;
use jiff::tz::TimeZone;
use schema::db::ASKED_KEY_MAX;
use schema::quiet::Span;
use serde_json::{Map, Value, json};
use zbus::blocking::{Connection, MessageIterator, connection};
use zbus::{MatchRule, Message, message, zvariant};

use crate::alerts::{Alert, Change, Notice, Severity};
use crate::crashes::{Told, fresh, runs_again};
use crate::daemon::unix_now;
use crate::events::Event;
use crate::quiet::Quiet;
use crate::reporters::Reporters;

const SERVER: &str = "org.freedesktop.Notifications";
const SERVER_PATH: &str = "/org/freedesktop/Notifications";
const QUEUE: usize = 64;
const TEST_WAIT: Duration = Duration::from_secs(30);
/// An older OOM kill is not announced, so catching up on the journal is silent.
pub const KILL_FRESH_S: i64 = 120;
/// Notifications whose click is still answered.
const SENT_KEPT: usize = 64;
/// A crash this close to a kill for memory has the same cause, and the kill has its alert.
const NEAR_KILL_S: i64 = 15;
const TOLD: &str = "crashes_told";
/// The abrupt end that is still to be told: the boot that ended and the one that found it.
pub const POWER_LOSS: &str = "power_loss";
pub const WENT_OFF: &str = "The computer went off without shutting down";

pub struct Options {
    /// The user service can start before the desktop does.
    quiet: Duration,
    retry: Duration,
    /// How long a crash waits, for the app to run again or a kill to explain it.
    settle: Duration,
    reporters: Reporters,
    /// How long a notice with nothing left open behind it is retried.
    one_shot: Duration,
    method_timeout: Duration,
    /// The bus; the session's when `None`.
    address: Option<String>,
    /// Where `sysman` is looked for first.
    exe_dir: Option<PathBuf>,
    launch: Box<dyn Fn(Command) + Send>,
}

impl Options {
    pub fn new(reporters: Reporters) -> Self {
        Self {
            reporters,
            settle: Duration::from_secs(10),
            quiet: Duration::from_secs(60),
            retry: Duration::from_secs(60),
            one_shot: Duration::from_secs(600),
            method_timeout: Duration::from_secs(10),
            address: None,
            exe_dir: std::env::current_exe()
                .ok()
                .and_then(|p| p.parent().map(Path::to_path_buf)),
            launch: Box::new(launch),
        }
    }
}

enum Msg {
    /// What one record changed, written in one transaction so a counter is never saved without its alert.
    Changes(Vec<Change>),
    Kill(Event),
    Port(Event),
    Crash(Event),
    Short(i64),
    Off(Event),
    Test(SyncSender<Result<(), String>>),
    /// The quiet list has changed.
    Quieted,
    Signal(Message),
}

#[derive(Clone)]
pub struct Handle {
    tx: SyncSender<Msg>,
    quiet: Arc<Quiet>,
    testing: Arc<AtomicBool>,
    reporters: Reporters,
    address: Option<String>,
    method_timeout: Duration,
}

impl Handle {
    /// Never waits, since a hung notification server must not hold up the events thread.
    pub fn kill(&self, kill: &Event) {
        if unix_now() as i64 - kill.t <= KILL_FRESH_S && self.tx.try_send(Msg::Kill(kill.clone())).is_err() {
            eprintln!("alerts: busy; not announcing: {}", kill.summary);
        }
    }

    pub fn port(&self, opened: &Event) {
        if self.tx.try_send(Msg::Port(opened.clone())).is_err() {
            eprintln!("alerts: busy; not announcing: {}", opened.summary);
        }
    }

    pub fn crash(&self, crash: &Event) {
        if fresh(crash.t) && self.tx.try_send(Msg::Crash(crash.clone())).is_err() {
            eprintln!("alerts: busy; not announcing: {}", crash.summary);
        }
    }

    pub fn short_of_memory(&self, t: i64) {
        if self.tx.try_send(Msg::Short(t)).is_err() {
            eprintln!("alerts: busy; a crash for lack of memory may be announced");
        }
    }

    pub fn went_off(&self, ended: &Event) {
        if self.tx.try_send(Msg::Off(ended.clone())).is_err() {
            eprintln!("alerts: busy; not announcing until the next start: {}", ended.summary);
        }
    }

    /// Whether crashes are told; may take as long as the session bus lets it wait.
    pub fn crash_notices(&self) -> schema::quiet::AppCrash {
        let bus = connect(self.address.as_deref(), self.method_timeout).ok();
        self.reporters.notices(bus.as_ref())
    }

    /// Notes in an event that no notification is sent for it.
    pub fn mark(&self, e: &mut Event) {
        let now = unix_now();
        if self.quiet.held(e, now as i64 - e.t <= KILL_FRESH_S, now) {
            e.data["quiet"] = true.into();
        }
    }

    pub fn quiet(&self, ask: schema::quiet::Quiet) -> anyhow::Result<schema::quiet::Entry> {
        let entry = self.quiet.add(ask, unix_now())?;
        // a full queue is read soon, and the change is noticed then
        let _ = self.tx.try_send(Msg::Quieted);
        Ok(entry)
    }

    pub fn unquiet(&self, id: u64) -> anyhow::Result<()> {
        self.quiet.remove(id, unix_now())
    }

    pub fn quiet_list(&self) -> Vec<schema::quiet::Entry> {
        self.quiet.list(unix_now())
    }

    /// Sends the test notification and waits for the outcome.
    pub fn test(&self) -> Result<(), String> {
        if self.testing.swap(true, Ordering::AcqRel) {
            return Err("a test is already being sent".into());
        }
        let (reply, outcome) = mpsc::sync_channel(1);
        if self.tx.try_send(Msg::Test(reply)).is_err() {
            self.testing.store(false, Ordering::Release);
            return Err("sysmand is busy with other alerts; try again in a minute".into());
        }
        outcome
            .recv_timeout(TEST_WAIT)
            .unwrap_or_else(|_| Err("sending it took too long".into()))
    }

    pub fn feed(&self) -> Feed {
        Feed {
            tx: self.tx.clone(),
            waiting: VecDeque::new(),
        }
    }
}

/// The scheduler's end of the queue. It never blocks; what does not fit is kept, in order, for the next call.
pub struct Feed {
    tx: SyncSender<Msg>,
    waiting: VecDeque<Vec<Change>>,
}

impl Feed {
    pub fn send(&mut self, changes: Vec<Change>) {
        if !changes.is_empty() {
            self.waiting.push_back(changes);
        }
        while let Some(changes) = self.waiting.pop_front() {
            match self.tx.try_send(Msg::Changes(changes)) {
                Err(TrySendError::Full(Msg::Changes(changes))) => return self.waiting.push_front(changes),
                Err(TrySendError::Disconnected(_)) => return self.waiting.clear(),
                _ => {}
            }
        }
    }
}

fn row_key(alert: &Alert) -> String {
    format!("{}:{}:{}", alert.rule, alert.entity, alert.start.round() as i64)
}

fn row(n: &Notice) -> Event {
    let a = &n.alert;
    let mut row = Event {
        t: a.start.round() as i64,
        kind: "alert".into(),
        key: row_key(a),
        boot_id: None,
        summary: n.title.clone(),
        data: json!({
            "rule": a.rule,
            "entity": a.entity,
            "severity": match a.severity { Severity::Normal => "normal", Severity::Critical => "critical" },
            "value": a.value,
            "threshold": a.threshold,
            "ended": a.ended.map(|t| t.round() as i64),
            "body": n.body,
        }),
    };
    if a.quiet {
        row.data["quiet"] = true.into();
    }
    row
}

/// The alert in a row that is still open.
pub fn open_alert(row: &Event) -> Option<Alert> {
    let d = &row.data;
    if !d["ended"].is_null() {
        return None;
    }
    Some(Alert {
        rule: d["rule"].as_str()?.into(),
        entity: d["entity"].as_str()?.into(),
        severity: match d["severity"].as_str()? {
            "critical" => Severity::Critical,
            _ => Severity::Normal,
        },
        value: d["value"].as_f64()?,
        threshold: d["threshold"].as_f64()?,
        start: row.t as f64,
        ended: None,
        quiet: d["quiet"] == true,
    })
}

fn screen(rule: &str) -> &'static str {
    match rule {
        "disk_space" | "drive_health" | "drive_temp" => "disk",
        "memory" => "processes",
        _ => "explorer",
    }
}

#[derive(Clone)]
struct About {
    rule: String,
    entity: String,
    severity: Severity,
}

impl About {
    fn event(e: &Event) -> Option<Self> {
        crate::quiet::about(e).map(|(rule, entity)| Self {
            rule: rule.into(),
            entity: entity.into(),
            severity: Severity::Normal,
        })
    }

    /// Without a program's name, silencing it would silence every program.
    fn can_be_quiet(&self) -> bool {
        !(self.rule == "oom" && self.entity.is_empty())
    }
}

/// The kind and key the app finds the row by, when it would take them.
fn asked(row: &Event) -> Option<(&'static str, String)> {
    let kind = ["alert", "oom", "port", "crash", "boot_end"]
        .into_iter()
        .find(|k| *k == row.kind)?;
    let fits = !row.key.is_empty() && row.key.len() <= ASKED_KEY_MAX && !row.key.chars().any(char::is_control);
    fits.then(|| (kind, row.key.clone()))
}

/// What is told only once, noted when it has been.
#[derive(Clone)]
enum Once {
    Crash(String),
    PowerLoss,
}

struct Crash {
    event: Event,
    times: u32,
    due: Instant,
}

struct Notification {
    /// One per alert: a later notification with the same key takes the place of the earlier.
    key: String,
    /// None for the test, which is never quiet.
    about: Option<About>,
    title: String,
    body: String,
    urgency: u8,
    /// What Show opens; without one there is no button.
    screen: Option<Cow<'static, str>>,
    ask: Option<(&'static str, String)>,
    /// The quiet entry that Undo removes.
    undo: Option<u64>,
    until: Option<Instant>,
    once: Option<Once>,
}

struct Sent {
    key: String,
    about: Option<About>,
    at: f64,
    id: u32,
    /// The unique bus name of the server that gave the id; another server's ids mean other notifications.
    server: String,
    /// Each of the following is taken by its button, which so acts once.
    screen: Option<Cow<'static, str>>,
    ask: Option<(&'static str, String)>,
    mute: bool,
    undo: Option<u64>,
    token: Option<String>,
}

struct Failure {
    why: String,
    /// Whether only this notification was turned down, so the next may still go through.
    refused: bool,
}

impl Failure {
    fn new(why: impl Display) -> Self {
        Self {
            why: why.to_string(),
            refused: false,
        }
    }
}

impl From<zbus::Error> for Failure {
    fn from(e: zbus::Error) -> Self {
        match &e {
            zbus::Error::MethodError(name, ..)
                if name.as_str() == "org.freedesktop.DBus.Error.ServiceUnknown"
                    || name.as_str() == "org.freedesktop.DBus.Error.NameHasNoOwner" =>
            {
                Self::new("no notification server is running in this session")
            }
            zbus::Error::MethodError(..) => Self {
                refused: true,
                ..Self::new(format!("the notification server refused: {e}"))
            },
            zbus::Error::InputOutput(io) if io.kind() == std::io::ErrorKind::TimedOut => {
                Self::new("the notification server did not answer in time")
            }
            _ => Self::new(format!("sending a notification failed: {e}")),
        }
    }
}

struct Worker {
    options: Options,
    tx: SyncSender<Msg>,
    testing: Arc<AtomicBool>,
    history: SyncSender<Value>,
    quiet: Arc<Quiet>,
    /// The rows of open alerts, by key.
    rows: HashMap<String, Event>,
    /// OOM kills already announced, by key, with their time.
    kills: HashMap<String, i64>,
    /// The times of kills for lack of memory, told or not.
    short: Vec<i64>,
    crashes: HashMap<String, Crash>,
    told: Told,
    pending: Vec<Notification>,
    next_try: Instant,
    last_error: Option<String>,
    bus: Option<Connection>,
    sent: VecDeque<Sent>,
}

#[derive(Default)]
pub struct Before {
    /// The rows of alerts still open, which were announced.
    pub open: Vec<Event>,
    /// The kills for lack of memory recorded lately, which were announced.
    pub kills: Vec<Event>,
    /// All crashes recorded; the fresh ones that were not told yet still are.
    pub crashes: Vec<Event>,
    pub told: Told,
    /// The abrupt end this start found and did not tell yet.
    pub went_off: Option<Event>,
}

impl Before {
    pub fn told(saved: &HashMap<String, String>) -> Told {
        Told::read(saved.get(TOLD).map(String::as_str))
    }
}

pub fn spawn(history: SyncSender<Value>, before: Before, quiet: Arc<Quiet>, options: Options) -> Handle {
    let (tx, rx) = mpsc::sync_channel(QUEUE);
    let handle = Handle {
        tx: tx.clone(),
        quiet: quiet.clone(),
        testing: Arc::default(),
        reporters: options.reporters.clone(),
        address: options.address.clone(),
        method_timeout: options.method_timeout,
    };
    let mut worker = Worker {
        next_try: Instant::now() + options.quiet,
        options,
        tx,
        testing: handle.testing.clone(),
        history,
        quiet,
        rows: before.open.into_iter().map(|e| (e.key.clone(), e)).collect(),
        short: before.kills.iter().map(|e| e.t).collect(),
        kills: before.kills.into_iter().map(|e| (e.key, e.t)).collect(),
        crashes: HashMap::new(),
        told: before.told,
        pending: Vec::new(),
        last_error: None,
        bus: None,
        sent: VecDeque::new(),
    };
    for mut crash in before.crashes {
        // the row of a program that crashed before has the time of its first crash
        crash.t = last_crash(&crash);
        if fresh(crash.t) {
            worker.crash(crash);
        }
    }
    before.went_off.into_iter().for_each(|ended| worker.went_off(ended));
    thread::Builder::new()
        .name("alerts".into())
        .spawn(move || worker.run(rx))
        .expect("spawning the alerts thread");
    handle
}

fn last_crash(crash: &Event) -> i64 {
    crash.data["last_us"].as_i64().map_or(crash.t, |us| us / 1_000_000)
}

/// "14:50", with the day when it is not today.
fn at(t: i64, now: i64, zone: &TimeZone) -> String {
    let local = |t| Timestamp::from_second(t).unwrap_or_default().to_zoned(zone.clone());
    let (t, now) = (local(t), local(now));
    let format = if t.date() == now.date() {
        "%H:%M"
    } else {
        "%H:%M on %-d %B"
    };
    t.strftime(format).to_string()
}

fn connect(address: Option<&str>, timeout: Duration) -> zbus::Result<Connection> {
    match address {
        Some(address) => connection::Builder::address(address),
        None => connection::Builder::session(),
    }
    .and_then(|b| b.method_timeout(timeout).build())
}

impl Worker {
    fn run(mut self, rx: Receiver<Msg>) {
        loop {
            let first = match self.next() {
                None => rx.recv().map_err(|_| RecvTimeoutError::Disconnected),
                Some(at) => rx.recv_timeout(at.saturating_duration_since(Instant::now())),
            };
            match first {
                Ok(msg) => self.handle(msg),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return,
            }
            // an end already queued behind its alert must cancel the notification
            while let Ok(msg) = rx.try_recv() {
                self.handle(msg);
            }
            if self.quiet.take_changed() {
                self.hush();
            }
            self.judge();
            self.deliver();
        }
    }

    /// When there is something to do again, if nothing is asked of it.
    fn next(&self) -> Option<Instant> {
        let due = self.crashes.values().map(|c| c.due).min();
        let first = if self.pending.is_empty() { due? } else { self.next_try };
        Some(first.max(self.next_try))
    }

    fn handle(&mut self, msg: Msg) {
        match msg {
            Msg::Changes(changes) => self.changes(changes),
            Msg::Kill(kill) => self.kill(kill),
            Msg::Port(opened) => self.port(opened),
            Msg::Crash(crash) => self.crash(crash),
            Msg::Short(t) => {
                self.short.retain(|old| fresh(*old));
                self.short.push(t);
            }
            Msg::Off(ended) => self.went_off(ended),
            Msg::Test(reply) => {
                let outcome = self.send(&Notification {
                    key: "test".into(),
                    about: None,
                    title: "Test alert".into(),
                    body: "sysman can send you notifications.".into(),
                    urgency: 1,
                    screen: None,
                    ask: None,
                    undo: None,
                    until: None,
                    once: None,
                });
                self.testing.store(false, Ordering::Release);
                let _ = reply.try_send(outcome.map_err(|f| f.why));
            }
            Msg::Quieted => {}
            Msg::Signal(signal) => {
                self.signal(&signal);
            }
        }
    }

    fn changes(&mut self, changes: Vec<Change>) {
        let (mut events, mut counters) = (Vec::new(), Map::new());
        for change in changes {
            match change {
                Change::Counter { key, value } => {
                    counters.insert(key, value.to_string().into());
                }
                Change::Rewound => self.quiet.save(),
                Change::Fired(n) | Change::Escalated(n) => {
                    let row = row(&n);
                    let over = n.alert.ended.is_some();
                    if n.notify {
                        self.queue(Notification {
                            key: row.key.clone(),
                            about: Some(About {
                                rule: n.alert.rule.clone(),
                                entity: n.alert.entity.clone(),
                                severity: n.alert.severity,
                            }),
                            title: n.title,
                            body: n.body,
                            urgency: match n.alert.severity {
                                Severity::Normal => 1,
                                Severity::Critical => 2,
                            },
                            screen: Some(screen(&n.alert.rule).into()),
                            ask: asked(&row),
                            undo: None,
                            until: over.then(|| Instant::now() + self.options.one_shot),
                            once: None,
                        });
                    }
                    if !over {
                        self.rows.insert(row.key.clone(), row.clone());
                    }
                    events.push(row);
                }
                Change::Ended(alert) => {
                    let key = row_key(&alert);
                    self.pending.retain(|n| n.key != key);
                    if let Some(mut row) = self.rows.remove(&key) {
                        row.data["ended"] = alert.ended.map(|t| t.round() as i64).into();
                        events.push(row);
                    }
                }
            }
        }
        self.record(&events, counters, None);
    }

    fn kill(&mut self, kill: Event) {
        // the row is sent again as later journal lines add to it
        let now = unix_now() as i64;
        self.kills.retain(|_, t| now - *t <= 2 * KILL_FRESH_S);
        if self.kills.insert(kill.key.clone(), kill.t).is_none() && kill.data["quiet"] != true {
            self.queue(Notification {
                about: About::event(&kill),
                ask: asked(&kill),
                undo: None,
                key: format!("oom:{}", kill.key),
                title: kill.summary,
                body: "There was not enough memory for it to keep running.".into(),
                urgency: 1,
                screen: Some("logs".into()),
                until: Some(Instant::now() + self.options.one_shot),
                once: None,
            });
        }
    }

    fn port(&mut self, opened: Event) {
        let text = |k: &str| opened.data[k].as_str().unwrap_or_default();
        let port = opened.data["port"].as_u64().unwrap_or_default();
        if opened.data["quiet"] == true {
            return;
        }
        self.queue(Notification {
            about: About::event(&opened),
            ask: asked(&opened),
            undo: None,
            key: format!("port:{}", opened.key),
            body: format!(
                "{} over {}, run by {}. It can be reached from the network unless a firewall stops it.",
                text("proto").to_uppercase(),
                text("family"),
                text("user"),
            ),
            title: opened.summary,
            urgency: 1,
            screen: Some(format!("port:{port}").into()),
            until: Some(Instant::now() + self.options.one_shot),
            once: None,
        });
    }

    fn crash(&mut self, crash: Event) {
        let Some(program) = crash.data["program"].as_str().map(String::from) else {
            return;
        };
        let now = unix_now() as i64;
        if crash.data["quiet"] == true || self.told.lately(&program, now, TimeZone::system()) {
            return;
        }
        let due = Instant::now() + self.options.settle;
        let waiting = self.crashes.entry(program).or_insert_with(|| Crash {
            event: crash.clone(),
            times: 0,
            due,
        });
        // the row is sent again when the journal is read again
        if waiting.times == 0 || last_crash(&crash) > last_crash(&waiting.event) {
            waiting.times += 1;
            waiting.event = crash;
        }
    }

    fn judge(&mut self) {
        let at_once = Instant::now();
        if at_once < self.next_try {
            return;
        }
        let due = self.crashes.extract_if(|_, c| c.due <= at_once);
        for (program, crash) in due.collect::<Vec<_>>() {
            let t = last_crash(&crash.event);
            let short = self.short.iter().any(|kill| (kill - t).abs() <= NEAR_KILL_S);
            if short {
                continue;
            }
            let bus = self.bus().ok();
            if self.options.reporters.tells(bus.as_ref()) {
                self.tell_crash(program, &crash);
            }
        }
    }

    fn tell_crash(&mut self, program: String, crash: &Crash) {
        let data = &crash.event.data;
        let text = |k: &str| data[k].as_str().unwrap_or_default();
        let t = last_crash(&crash.event);
        let time = at(t, unix_now() as i64, &TimeZone::system());
        // SAFETY: geteuid has no preconditions and cannot fail.
        let uid = unsafe { libc::geteuid() };
        let sys = self.options.reporters.sys();
        let body = match crash.times {
            1 if runs_again(sys, uid, text("exe"), text("comm"), data["died"].as_i64().unwrap_or(t)) => {
                format!("At {time}. It is running again.")
            }
            1 => format!("At {time}."),
            times => format!("{times} times, last at {time}."),
        };
        self.queue(Notification {
            about: About::event(&crash.event),
            key: format!("crash:{program}"),
            title: format!("{} crashed", text("app")),
            body,
            urgency: 1,
            screen: Some(format!("logs:{t}").into()),
            ask: asked(&crash.event),
            undo: None,
            until: Some(Instant::now() + self.options.one_shot),
            once: Some(Once::Crash(program)),
        });
    }

    fn went_off(&mut self, ended: Event) {
        let Some(last) = ended.data["last_on"].as_i64() else {
            return;
        };
        let time = at(last, unix_now() as i64, &TimeZone::system());
        self.queue(Notification {
            about: About::event(&ended),
            key: POWER_LOSS.into(),
            title: WENT_OFF.into(),
            body: format!("It was last on at about {time}."),
            urgency: 1,
            screen: Some(format!("logs:{last}").into()),
            ask: asked(&ended),
            undo: None,
            until: None,
            once: Some(Once::PowerLoss),
        });
    }

    fn over(&mut self, once: Once) {
        let state = match once {
            Once::Crash(program) => {
                self.told.note(&program, unix_now() as i64, TimeZone::system());
                (TOLD.into(), json!(self.told).to_string().into())
            }
            Once::PowerLoss => (POWER_LOSS.into(), Value::Null),
        };
        self.record(&[], Map::from_iter([state]), None);
    }

    /// A machine that is reset from outside was not left without power.
    fn is_guest(&mut self) -> Result<bool, Failure> {
        let unknown = |why: String| Failure {
            why: format!("whether this is a virtual machine is not known: {why}"),
            refused: true,
        };
        let bus = self.bus()?;
        let reply = bus
            .call_method(
                Some("org.freedesktop.systemd1"),
                "/org/freedesktop/systemd1",
                Some("org.freedesktop.DBus.Properties"),
                "Get",
                &("org.freedesktop.systemd1.Manager", "Virtualization"),
            )
            .map_err(|e| unknown(e.to_string()))?;
        let kind: zvariant::OwnedValue = reply.body().deserialize()?;
        let kind = String::try_from(kind).map_err(|e| unknown(e.to_string()))?;
        Ok(!kind.is_empty())
    }

    fn offer(&mut self, n: &Notification) -> Result<(), Failure> {
        if matches!(n.once, Some(Once::PowerLoss)) && self.is_guest()? {
            return Ok(());
        }
        self.send(n)
    }

    fn queue(&mut self, n: Notification) {
        self.pending.retain(|p| p.key != n.key);
        self.pending.push(n);
    }

    fn record(&self, events: &[Event], counters: Map<String, Value>, error: Option<&str>) {
        if events.is_empty() && counters.is_empty() && error.is_none() {
            return;
        }
        let mut record = json!({"type": "events", "t": unix_now(), "events": events, "state": counters});
        if let Some(e) = error {
            record["errors"] = json!({ "alerts": e });
        }
        if self.history.send(record).is_err() {
            eprintln!("alerts: the database writer has stopped; alerts are not being recorded");
        }
    }

    fn deliver(&mut self) {
        let now = Instant::now();
        if self.pending.is_empty() || now < self.next_try {
            return;
        }
        self.drop_quiet();
        let mut failure: Option<Failure> = None;
        for n in std::mem::take(&mut self.pending) {
            if n.until.is_some_and(|until| now >= until) {
                continue;
            }
            // a server that is hung or gone is not asked again for each of them
            if failure.as_ref().is_none_or(|f| f.refused) {
                match self.offer(&n) {
                    Ok(()) => {
                        n.once.into_iter().for_each(|once| self.over(once));
                        continue;
                    }
                    Err(f) => failure = Some(f),
                }
            }
            self.pending.push(n);
        }
        let error = failure.map(|f| f.why);
        if error.is_some() {
            self.next_try = Instant::now() + self.options.retry;
        }
        if error != self.last_error
            && let Some(e) = &error
        {
            eprintln!("alerts: {e}");
            self.record(&[], Map::new(), Some(e));
        }
        self.last_error = error;
    }

    /// Forgets what waits to be sent and is quiet by now, and says so in the rows.
    fn drop_quiet(&mut self) {
        let now = unix_now();
        let mut rows = Vec::new();
        let mut never = Vec::new();
        self.pending.retain(|n| {
            let quiet = n
                .about
                .as_ref()
                .is_some_and(|a| self.quiet.hides(&a.rule, &a.entity, a.severity, now));
            if quiet && let Some(row) = self.rows.get_mut(&n.key) {
                row.data["quiet"] = true.into();
                rows.push(row.clone());
            }
            if quiet && matches!(n.once, Some(Once::PowerLoss)) {
                never.push(Once::PowerLoss);
            }
            !quiet
        });
        self.record(&rows, Map::new(), None);
        never.into_iter().for_each(|once| self.over(once));
    }

    fn hush(&mut self) {
        self.drop_quiet();
        let now = unix_now();
        let Some(bus) = self.bus.clone().filter(|b| !b.is_closed()) else {
            return;
        };
        let mut hung = false;
        self.sent.retain(|s| {
            let quiet = s
                .about
                .as_ref()
                .is_some_and(|a| self.quiet.closes(&a.rule, &a.entity, a.severity, s.at, now));
            if hung || !quiet {
                return true;
            }
            // only to the server that gave the id, which is another's notification on any other
            let closed = bus.call_method(
                Some(s.server.as_str()),
                SERVER_PATH,
                Some(SERVER),
                "CloseNotification",
                &(s.id,),
            );
            if let Err(e) = closed {
                let f = Failure::from(e);
                // refused is also what a server says of one the user has closed
                hung = !f.refused;
                if hung {
                    eprintln!("alerts: closing a notification: {}", f.why);
                }
            }
            hung
        });
    }

    fn bus(&mut self) -> Result<Connection, Failure> {
        if let Some(bus) = self.bus.as_ref().filter(|b| !b.is_closed()) {
            return Ok(bus.clone());
        }
        let bus = connect(self.options.address.as_deref(), self.options.method_timeout)
            .map_err(|e| Failure::new(format!("no session bus: {e}")))?;
        let rule = MatchRule::builder()
            .msg_type(message::Type::Signal)
            .sender(SERVER)?
            .interface(SERVER)?
            .path(SERVER_PATH)?
            .build();
        let signals = MessageIterator::for_match_rule(rule, &bus, None)?;
        let tx = self.tx.clone();
        thread::Builder::new()
            .name("alert-clicks".into())
            .spawn(move || {
                for signal in signals.map_while(Result::ok) {
                    let member = signal.header().member().map(|m| m.to_string());
                    // waiting here would stall the connection's reader, and with it the replies the alerts thread needs
                    if matches!(member.as_deref(), Some("ActivationToken" | "ActionInvoked")) {
                        let _ = tx.try_send(Msg::Signal(signal));
                    }
                }
            })
            .map_err(Failure::new)?;
        // a bus that was started again gives the same names to other servers
        self.sent.clear();
        Ok(self.bus.insert(bus).clone())
    }

    fn send(&mut self, n: &Notification) -> Result<(), Failure> {
        let bus = self.bus()?;
        let reply = bus.call_method(Some(SERVER), SERVER_PATH, Some(SERVER), "GetCapabilities", &())?;
        let can: Vec<String> = reply.body().deserialize()?;
        let can = |what: &str| can.iter().any(|c| c == what);
        let header = reply.header();
        let server = header.sender().ok_or_else(|| Failure::new("the bus named no sender"))?;
        let body = match can("body-markup") {
            true => escape(&n.body),
            false => n.body.clone(),
        };
        let acts = can("actions");
        let screen = n.screen.clone().filter(|_| acts);
        let ask = n.ask.clone().filter(|_| acts);
        let mute = acts && n.about.as_ref().is_some_and(About::can_be_quiet);
        let undo = n.undo.filter(|_| acts);
        // some desktops show only the first buttons, so the order is by use
        let actions: Vec<&str> = [
            screen.as_ref().map(|_| ["default", "Show"]),
            ask.as_ref().map(|_| ["ask", "Ask"]),
            screen.as_ref().map(|_| ["show", "Show"]),
            mute.then_some(["mute", "Don't tell me again"]),
            undo.map(|_| ["undo", "Undo"]),
        ]
        .into_iter()
        .flatten()
        .flatten()
        .collect();
        let hints = HashMap::from([
            ("desktop-entry", zvariant::Value::from("sysman")),
            ("urgency", zvariant::Value::from(n.urgency)),
        ]);
        let replaces = self
            .sent
            .iter()
            .find(|s| s.key == n.key && s.server == server.as_str())
            .map_or(0, |s| s.id);
        // to the server that was asked, by its unique name: `replaces` is another's notification on any other
        let id: u32 = bus
            .call_method(
                Some(server.as_str()),
                SERVER_PATH,
                Some(SERVER),
                "Notify",
                &(
                    "sysman",
                    replaces,
                    "sysman",
                    n.title.as_str(),
                    body.as_str(),
                    actions,
                    hints,
                    -1i32,
                ),
            )?
            .body()
            .deserialize()?;
        self.sent.retain(|s| s.key != n.key);
        self.sent.push_back(Sent {
            key: n.key.clone(),
            about: n.about.clone(),
            at: unix_now(),
            id,
            server: server.to_string(),
            screen,
            ask,
            mute,
            undo,
            token: None,
        });
        if self.sent.len() > SENT_KEPT {
            self.sent.pop_front();
        }
        Ok(())
    }

    /// Acts on a click on a notification this daemon sent. Anyone on the bus can address such a signal to
    /// this connection, whatever its match rule says, so the sender has to be the server that gave the id.
    fn signal(&mut self, signal: &Message) -> Option<()> {
        let header = signal.header();
        let sender = header.sender()?.as_str();
        let body = signal.body();
        let (id, text): (u32, String) = body.deserialize().ok()?;
        let sent = self.sent.iter_mut().find(|s| s.id == id && s.server == sender)?;
        if header.member()?.as_str() == "ActivationToken" {
            sent.token = Some(text);
            return None;
        }
        let owner = self.bus.as_ref()?.call_method(
            Some("org.freedesktop.DBus"),
            "/org/freedesktop/DBus",
            Some("org.freedesktop.DBus"),
            "GetNameOwner",
            &(SERVER,),
        );
        if owner.ok()?.body().deserialize::<String>().ok()? != sender {
            return None;
        }
        match text.as_str() {
            "default" | "show" => {
                let screen = sent.screen.take()?;
                let token = sent.token.take();
                self.open(&["--open", &screen], token.as_deref());
            }
            "ask" => {
                let (kind, key) = sent.ask.take()?;
                let token = sent.token.take();
                // systemd-run would read a `$` as the start of a variable
                self.open(&["ask", "--event", kind, &key.replace('$', "$$")], token.as_deref());
            }
            "mute" if std::mem::take(&mut sent.mute) => {
                let (key, about) = (sent.key.clone(), sent.about.clone()?);
                self.mute(&key, about);
            }
            "undo" => {
                let (key, id) = (sent.key.clone(), sent.undo.take()?);
                if let Err(e) = self.quiet.remove(id, unix_now()) {
                    self.answer(key, "This could not be undone".into(), format!("{e:#}"), None);
                }
            }
            _ => {}
        }
        Some(())
    }

    fn open(&self, args: &[&str], token: Option<&str>) {
        match find_sysman(self.options.exe_dir.as_deref(), std::env::var_os("PATH").as_deref()) {
            Some(sysman) => (self.options.launch)(run(&sysman, args, token)),
            None => eprintln!("alerts: cannot open the app: no sysman beside sysmand or in PATH"),
        }
    }

    fn mute(&mut self, key: &str, about: About) {
        let ask = schema::quiet::Quiet {
            rule: about.rule,
            entity: Some(about.entity).filter(|e| !e.is_empty()),
            // a click is easily made by mistake
            span: Span::Today,
        };
        let key = format!("quieted:{key}");
        match self.quiet.add(ask, unix_now()) {
            Ok(entry) => {
                let body = "You won't be told of this again today. Settings, Alerts has more.";
                self.answer(key, entry.title, body.into(), entry.id);
            }
            Err(e) => self.answer(key, "This could not be silenced".into(), format!("{e:#}"), None),
        }
    }

    /// Tells what became of a click.
    fn answer(&mut self, key: String, title: String, body: String, undo: Option<u64>) {
        self.queue(Notification {
            key,
            about: None,
            title,
            body,
            urgency: 0,
            screen: None,
            ask: None,
            undo,
            until: Some(Instant::now() + self.options.one_shot),
            once: None,
        });
    }
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

fn find_sysman(beside: Option<&Path>, path: Option<&OsStr>) -> Option<PathBuf> {
    let in_path = path.map(|p| std::env::split_paths(p).collect::<Vec<_>>());
    beside
        .map(Path::to_path_buf)
        .into_iter()
        .chain(in_path.into_iter().flatten().filter(|d| d.is_absolute()))
        .map(|dir| dir.join("sysman"))
        .find(|p| std::fs::metadata(p).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0))
}

fn run(sysman: &Path, args: &[&str], token: Option<&str>) -> Command {
    let mut command = Command::new("systemd-run");
    command.args(["--user", "--collect", "--quiet"]);
    command.args(token.map(|t| format!("--setenv=XDG_ACTIVATION_TOKEN={t}")));
    command.arg("--").arg(sysman).args(args);
    command.stdin(Stdio::null());
    command
}

/// Waits for the command on a thread of its own, so it is reaped and a slow user manager delays no alert.
fn launch(mut command: Command) {
    let wait = move || match command.status() {
        Ok(status) if status.success() => {}
        Ok(status) => eprintln!("alerts: opening the app failed: systemd-run: {status}"),
        Err(e) => eprintln!("alerts: opening the app failed: systemd-run: {e}"),
    };
    if let Err(e) = thread::Builder::new().name("alert-open".into()).spawn(wait) {
        eprintln!("alerts: opening the app failed: {e}");
    }
}

#[cfg(test)]
impl Options {
    /// Never the session's bus, for tests that need a `Handle` and no notifications.
    pub fn no_bus() -> Self {
        let rules = crate::config::Alerts::default();
        Self {
            quiet: Duration::ZERO,
            address: Some("unix:path=/nonexistent/bus".into()),
            launch: Box::new(|_| {}),
            ..Self::new(Reporters::new(crate::sys::Sys::at("/nonexistent"), &rules))
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::net::UnixStream;
    use std::process::Child;
    use std::sync::Mutex;

    use schema::quiet::Span;

    use super::*;
    use crate::alerts::Alerts;
    use crate::config::{Alerts as Rules, AppCrash, Config, Retention};
    use crate::db::Db;
    use crate::quiet::tests::ask as quiet_ask;
    use crate::sys::Sys;
    use crate::testutil::Fixture;

    const SOON: Duration = Duration::from_secs(5);
    /// Longer than several retries in `Rig::options`.
    const A_WHILE: Duration = Duration::from_millis(600);

    /// A bus of our own. Its configuration names no service directories, so it can never start a real notification
    /// server on the desktop the tests run on.
    struct PrivateBus {
        daemon: Child,
        address: String,
        dir: tempfile::TempDir,
    }

    impl PrivateBus {
        fn start() -> Option<Self> {
            let dir = tempfile::tempdir().unwrap();
            let socket = dir.path().join("bus");
            let text = format!(
                r#"<!DOCTYPE busconfig PUBLIC "-//freedesktop//DTD D-Bus Bus Configuration 1.0//EN"
                 "http://www.freedesktop.org/standards/dbus/1.0/busconfig.dtd">
                <busconfig><type>session</type><listen>unix:path={}</listen><auth>EXTERNAL</auth>
                <policy context="default"><allow send_destination="*" eavesdrop="true"/><allow eavesdrop="true"/>
                <allow own="*"/></policy></busconfig>"#,
                socket.display()
            );
            std::fs::write(dir.path().join("bus.conf"), text).unwrap();
            Some(Self {
                daemon: Self::run(dir.path())?,
                address: format!("unix:path={}", socket.display()),
                dir,
            })
        }

        fn run(dir: &Path) -> Option<Child> {
            let daemon = Command::new("dbus-daemon")
                .arg(format!("--config-file={}", dir.join("bus.conf").display()))
                .args(["--print-address", "--nofork"])
                .env_clear()
                .env("PATH", std::env::var_os("PATH").unwrap_or_default())
                .stdout(Stdio::piped())
                .spawn();
            let mut daemon = match daemon {
                Ok(d) => d,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    eprintln!("SKIPPED: dbus-daemon is not installed, so notifications were NOT tested");
                    return None;
                }
                Err(e) => panic!("dbus-daemon: {e}"),
            };
            // it prints its address once it listens
            BufReader::new(daemon.stdout.take().unwrap())
                .read_line(&mut String::new())
                .unwrap();
            Some(daemon)
        }

        fn stop(&mut self) {
            let _ = self.daemon.kill();
            let _ = self.daemon.wait();
        }

        fn connect(&self) -> Connection {
            connection::Builder::address(self.address.as_str())
                .unwrap()
                .build()
                .unwrap()
        }
    }

    impl Drop for PrivateBus {
        fn drop(&mut self) {
            self.stop();
        }
    }

    #[derive(Debug, Clone, PartialEq)]
    struct Shown {
        id: u32,
        replaces: u32,
        title: String,
        body: String,
        actions: Vec<String>,
        desktop_entry: String,
        urgency: u8,
    }

    #[derive(Clone, Copy, PartialEq)]
    enum Mood {
        Fine,
        Refuses,
        Hangs,
    }

    struct Server {
        conn: Connection,
        mood: Arc<Mutex<Mood>>,
        asked: Arc<Mutex<u32>>,
        shown: Receiver<Shown>,
        closed: Receiver<u32>,
    }

    impl Server {
        fn start(bus: &PrivateBus, capabilities: &'static [&'static str], first_id: u32) -> Self {
            let conn = bus.connect();
            let calls = MessageIterator::from(conn.clone());
            conn.request_name(SERVER).unwrap();
            let mood = Arc::new(Mutex::new(Mood::Fine));
            let asked = Arc::new(Mutex::new(0));
            let (tx, shown) = mpsc::channel();
            let (closes, closed) = mpsc::channel();
            let (c, m, a) = (conn.clone(), mood.clone(), asked.clone());
            thread::spawn(move || {
                let mut next = first_id;
                for call in calls.map_while(Result::ok) {
                    let header = call.header();
                    let Some(member) = header
                        .member()
                        .filter(|_| call.message_type() == message::Type::MethodCall)
                    else {
                        continue;
                    };
                    if member.as_str() == "GetCapabilities" {
                        *a.lock().unwrap() += 1;
                    }
                    match *m.lock().unwrap() {
                        Mood::Hangs => continue,
                        Mood::Refuses => {
                            c.reply_error(&header, "org.example.Error.No", &("not now",)).unwrap();
                            continue;
                        }
                        Mood::Fine => {}
                    }
                    if member.as_str() == "GetCapabilities" {
                        c.reply(&header, &capabilities).unwrap();
                        continue;
                    }
                    if member.as_str() == "CloseNotification" {
                        c.reply(&header, &()).unwrap();
                        let _ = closes.send(call.body().deserialize().unwrap());
                        continue;
                    }
                    type Args = (
                        String,
                        u32,
                        String,
                        String,
                        String,
                        Vec<String>,
                        HashMap<String, zvariant::OwnedValue>,
                        i32,
                    );
                    let (_, replaces, _, title, body, actions, mut hints, _): Args = call.body().deserialize().unwrap();
                    let id = match replaces {
                        0 => {
                            next += 1;
                            next
                        }
                        id => id,
                    };
                    let shown = Shown {
                        id,
                        replaces,
                        title,
                        body,
                        actions,
                        desktop_entry: hints.remove("desktop-entry").unwrap().try_into().unwrap(),
                        urgency: hints.remove("urgency").unwrap().try_into().unwrap(),
                    };
                    c.reply(&header, &id).unwrap();
                    let _ = tx.send(shown);
                }
            });
            Self {
                conn,
                mood,
                asked,
                shown,
                closed,
            }
        }

        fn next(&self) -> Shown {
            self.shown.recv_timeout(SOON).expect("a notification")
        }

        fn nothing_more(&self) {
            assert_eq!(self.shown.recv_timeout(A_WHILE).ok(), None);
        }

        fn mood(&self, mood: Mood) {
            *self.mood.lock().unwrap() = mood;
        }

        fn wait_until_asked(&self, times: u32) {
            let from = Instant::now();
            while *self.asked.lock().unwrap() < times {
                assert!(from.elapsed() < SOON, "the server was not asked {times} times");
                thread::sleep(Duration::from_millis(5));
            }
        }
    }

    fn emit(conn: &Connection, to: Option<&str>, member: &str, id: u32, text: &str) {
        conn.emit_signal(to, SERVER_PATH, SERVER, member, &(id, text)).unwrap();
    }

    /// Who called Notify: the bus delivers a signal addressed to a connection whatever its match rules say.
    fn client_of(server: MessageIterator) -> String {
        let is_notify = |m: &Message| m.header().member().is_some_and(|m| m.as_str() == "Notify");
        let call = server.map_while(Result::ok).find(is_notify).unwrap();
        call.header().sender().unwrap().to_string()
    }

    /// The alerts thread on a private bus, with every wait shortened.
    struct Rig {
        handle: Handle,
        history: Receiver<Value>,
        launched: Receiver<Vec<String>>,
        bin: PathBuf,
    }

    impl Rig {
        fn options(address: &str, exe_dir: PathBuf, launched: mpsc::Sender<Vec<String>>) -> Options {
            Options {
                settle: Duration::from_millis(50),
                reporters: Reporters::new(Sys::at("/nonexistent"), &Rules::default()),
                quiet: Duration::ZERO,
                retry: Duration::from_millis(100),
                one_shot: Duration::from_secs(60),
                method_timeout: Duration::from_millis(300),
                address: Some(address.into()),
                exe_dir: Some(exe_dir),
                launch: Box::new(move |c| {
                    let argv = std::iter::once(c.get_program()).chain(c.get_args());
                    let _ = launched.send(argv.map(|a| a.to_str().unwrap().to_string()).collect());
                }),
            }
        }

        fn start(bus: &PrivateBus) -> Self {
            Self::with(bus, Vec::new(), Vec::new(), |_| {})
        }

        fn with(bus: &PrivateBus, open: Vec<Event>, kills: Vec<Event>, change: impl FnOnce(&mut Options)) -> Self {
            let before = Before {
                open,
                kills,
                ..Before::default()
            };
            Self::knowing(bus, before, Arc::default(), change)
        }

        fn knowing(bus: &PrivateBus, before: Before, quiet: Arc<Quiet>, change: impl FnOnce(&mut Options)) -> Self {
            let bin = bus.dir.path().join("sysman");
            std::fs::write(&bin, "").unwrap();
            std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
            let (tx, history) = mpsc::sync_channel(1024);
            let (launched_tx, launched) = mpsc::channel();
            let mut options = Self::options(&bus.address, bus.dir.path().to_path_buf(), launched_tx);
            change(&mut options);
            let handle = spawn(tx, before, quiet, options);
            Self {
                handle,
                history,
                launched,
                bin,
            }
        }

        fn record(&self) -> Value {
            self.history.recv_timeout(SOON).expect("a record for the database")
        }
    }

    fn alert(rule: &str, severity: Severity, ended: Option<f64>) -> Notice {
        Notice {
            alert: Alert {
                rule: rule.into(),
                entity: "/".into(),
                severity,
                value: 91.0,
                threshold: 90.0,
                start: 1000.4,
                ended,
                quiet: false,
            },
            notify: true,
            title: format!("{rule} title"),
            body: "a < b & c".into(),
        }
    }

    fn fired(rule: &str) -> Vec<Change> {
        vec![Change::Fired(alert(rule, Severity::Normal, None))]
    }

    fn ended(rule: &str) -> Vec<Change> {
        vec![Change::Ended(alert(rule, Severity::Normal, Some(2000.0)).alert)]
    }

    fn kill(key: &str, age_s: i64, summary: &str) -> Event {
        Event {
            t: unix_now() as i64 - age_s,
            kind: "oom".into(),
            key: key.into(),
            boot_id: None,
            summary: summary.into(),
            data: json!({}),
        }
    }

    #[test]
    fn a_notification_says_only_what_the_server_can_show() {
        let Some(bus) = PrivateBus::start() else { return };
        let server = Server::start(&bus, &["body", "body-markup", "actions"], 10);
        Rig::start(&bus).handle.feed().send(fired("disk_space"));
        let shown = server.next();
        assert_eq!(
            shown,
            Shown {
                id: 11,
                replaces: 0,
                title: "disk_space title".into(),
                body: "a &lt; b &amp; c".into(),
                actions: [
                    "default",
                    "Show",
                    "ask",
                    "Ask",
                    "show",
                    "Show",
                    "mute",
                    "Don't tell me again"
                ]
                .map(String::from)
                .to_vec(),
                desktop_entry: "sysman".into(),
                urgency: 1,
            }
        );
        drop((server, bus));

        let bus = PrivateBus::start().unwrap();
        let plain = Server::start(&bus, &["body"], 0);
        let critical = Change::Fired(alert("drive_health", Severity::Critical, None));
        Rig::start(&bus).handle.feed().send(vec![critical]);
        let shown = plain.next();
        assert_eq!(shown.body, "a < b & c", "entities would be shown as they are");
        assert_eq!((shown.actions, shown.urgency), (Vec::new(), 2));
    }

    #[test]
    fn an_escalation_takes_the_place_of_the_first_notification_and_keeps_one_row() {
        let Some(bus) = PrivateBus::start() else { return };
        let server = Server::start(&bus, &["actions"], 10);
        let rig = Rig::start(&bus);
        let mut feed = rig.handle.feed();
        feed.send(fired("disk_space"));
        assert_eq!(server.next().replaces, 0);
        let mut worse = alert("disk_space", Severity::Critical, None);
        worse.body = "nearly nothing left".into();
        feed.send(vec![Change::Escalated(worse)]);
        let shown = server.next();
        assert_eq!((shown.replaces, shown.urgency), (11, 2));
        feed.send(ended("disk_space"));

        let rows: Vec<Value> = (0..3).map(|_| rig.record()["events"][0].clone()).collect();
        assert_eq!(
            rows[0],
            json!({"t": 1000, "kind": "alert", "key": "disk_space:/:1000", "boot_id": null,
                   "summary": "disk_space title",
                   "data": {"rule": "disk_space", "entity": "/", "severity": "normal", "value": 91.0,
                            "threshold": 90.0, "ended": null, "body": "a < b & c"}})
        );
        for row in &rows[1..] {
            assert_eq!((&row["t"], &row["key"]), (&rows[0]["t"], &rows[0]["key"]), "one row");
            assert_eq!(row["data"]["severity"], "critical");
            assert_eq!(row["data"]["body"], "nearly nothing left");
            assert_eq!(row["summary"], "disk_space title");
        }
        assert_eq!(
            (&rows[1]["data"]["ended"], &rows[2]["data"]["ended"]),
            (&Value::Null, &json!(2000))
        );
    }

    #[test]
    fn a_replaced_server_is_neither_obeyed_nor_are_its_ids_given_to_the_new_one() {
        // on the new server that number is some other program's notification
        let Some(bus) = PrivateBus::start() else { return };
        let old = Server::start(&bus, &["actions"], 10);
        let watcher = MessageIterator::from(old.conn.clone());
        let rig = Rig::start(&bus);
        let mut feed = rig.handle.feed();
        feed.send(fired("disk_space"));
        old.next();
        old.conn.release_name(SERVER).unwrap();
        let new = Server::start(&bus, &["actions"], 10);
        emit(&old.conn, Some(&client_of(watcher)), "ActionInvoked", 11, "default");
        assert!(
            rig.launched.recv_timeout(A_WHILE).is_err(),
            "it no longer owns the name"
        );
        feed.send(vec![Change::Escalated(alert("disk_space", Severity::Critical, None))]);
        assert_eq!(new.next().replaces, 0);
    }

    #[test]
    fn a_failed_send_is_retried_until_it_works_and_its_error_recorded_once() {
        let Some(bus) = PrivateBus::start() else { return };
        let server = Server::start(&bus, &["actions"], 10);
        server.mood(Mood::Refuses);
        let rig = Rig::start(&bus);
        rig.handle.feed().send(fired("disk_space"));
        server.wait_until_asked(4);
        server.mood(Mood::Fine);
        assert_eq!(server.next().title, "disk_space title");
        server.nothing_more();
        let records: Vec<Value> = rig.history.try_iter().collect();
        let errors: Vec<&Value> = records.iter().filter_map(|r| r.get("errors")).collect();
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert!(errors[0]["alerts"].as_str().unwrap().contains("refused"), "{errors:?}");
    }

    #[test]
    fn a_server_that_starts_late_gets_what_waited_for_it() {
        let Some(bus) = PrivateBus::start() else { return };
        let rig = Rig::start(&bus);
        rig.handle.feed().send(fired("memory"));
        rig.record();
        assert_eq!(
            rig.record()["errors"]["alerts"],
            "no notification server is running in this session"
        );
        let server = Server::start(&bus, &["actions"], 10);
        assert_eq!(server.next().title, "memory title");
    }

    #[test]
    fn an_alert_that_cleared_before_it_could_be_shown_is_dropped() {
        let Some(bus) = PrivateBus::start() else { return };
        let server = Server::start(&bus, &["actions"], 10);
        server.mood(Mood::Refuses);
        let rig = Rig::start(&bus);
        let mut feed = rig.handle.feed();
        feed.send([fired("disk_space"), fired("memory")].concat());
        server.wait_until_asked(2);
        feed.send(ended("disk_space"));
        while rig.record()["events"][0]["data"]["ended"].is_null() {}
        server.mood(Mood::Fine);
        assert_eq!(server.next().title, "memory title");
        server.nothing_more();
    }

    #[test]
    fn a_risen_counter_is_retried_for_a_while_only() {
        let Some(bus) = PrivateBus::start() else { return };
        let server = Server::start(&bus, &["actions"], 10);
        server.mood(Mood::Refuses);
        let rig = Rig::with(&bus, Vec::new(), Vec::new(), |o| {
            o.one_shot = Duration::from_millis(250)
        });
        let risen = Change::Fired(alert("drive_health", Severity::Critical, Some(1000.4)));
        let counter = Change::Counter {
            key: "alerts/media_errors/X".into(),
            value: 7,
        };
        rig.handle.feed().send(vec![counter, risen]);
        let record = rig.record();
        assert_eq!(record["state"], json!({"alerts/media_errors/X": "7"}), "with its alert");
        assert_eq!(record["events"][0]["data"]["ended"], record["events"][0]["t"]);
        server.wait_until_asked(1);
        thread::sleep(A_WHILE);
        server.mood(Mood::Fine);
        server.nothing_more();
    }

    #[test]
    fn nothing_is_sent_before_the_desktop_has_had_time_to_start() {
        let Some(bus) = PrivateBus::start() else { return };
        let server = Server::start(&bus, &["actions"], 10);
        let rig = Rig::with(&bus, Vec::new(), Vec::new(), |o| o.quiet = Duration::from_millis(1500));
        rig.handle.feed().send(fired("disk_space"));
        server.nothing_more();
        assert_eq!(rig.handle.test(), Ok(()), "a test does not wait");
        assert_eq!(server.next().title, "Test alert");
        assert_eq!(server.next().title, "disk_space title");
    }

    #[test]
    fn a_hung_server_holds_up_nothing_but_its_own_thread_and_not_for_ever() {
        let Some(bus) = PrivateBus::start() else { return };
        let server = Server::start(&bus, &["actions"], 10);
        server.mood(Mood::Hangs);
        let rig = Rig::with(&bus, Vec::new(), Vec::new(), |o| {
            o.method_timeout = Duration::from_secs(1)
        });
        let mut feed = rig.handle.feed();
        feed.send(fired("disk_space"));
        server.wait_until_asked(1);
        let from = Instant::now();
        for _ in 0..3 * QUEUE {
            feed.send(fired("memory"));
        }
        rig.handle.kill(&kill("k", 0, "x"));
        assert!(from.elapsed() < Duration::from_millis(500), "{:?}", from.elapsed());
        assert_eq!(
            rig.handle.test(),
            Err("sysmand is busy with other alerts; try again in a minute".into())
        );
        server.mood(Mood::Fine);
        while !feed.waiting.is_empty() {
            assert!(from.elapsed() < SOON, "the thread is still stuck");
            feed.send(Vec::new());
            thread::sleep(Duration::from_millis(5));
        }
        let titles = [server.next().title, server.next().title];
        assert!(titles.contains(&"disk_space title".to_string()), "{titles:?}");
    }

    #[test]
    fn a_full_queue_keeps_the_order_and_never_blocks() {
        let (tx, rx) = mpsc::sync_channel(2);
        let mut feed = Feed {
            tx,
            waiting: VecDeque::new(),
        };
        let counter = |value| {
            vec![Change::Counter {
                key: "alerts/x".into(),
                value,
            }]
        };
        let mut got = Vec::new();
        let mut take = |rx: &Receiver<Msg>, n| {
            for msg in rx.try_iter().take(n) {
                let Msg::Changes(c) = msg else { panic!() };
                let [Change::Counter { value, .. }] = c[..] else {
                    panic!()
                };
                got.push(value);
            }
        };
        for v in 0..5 {
            feed.send(counter(v));
        }
        take(&rx, 1);
        feed.send(counter(5));
        take(&rx, 2);
        for _ in 0..3 {
            feed.send(Vec::new());
            take(&rx, 2);
        }
        assert_eq!(got, [0, 1, 2, 3, 4, 5]);
        drop(rx);
        feed.send(counter(6));
        assert!(
            feed.waiting.is_empty(),
            "a dead thread must not grow the scheduler's memory"
        );
    }

    #[test]
    fn a_click_opens_the_app_on_the_rules_screen_with_the_activation_token() {
        let Some(bus) = PrivateBus::start() else { return };
        let server = Server::start(&bus, &["actions"], 10);
        let rig = Rig::start(&bus);
        let mut feed = rig.handle.feed();
        let argv = |token: Option<&str>, screen: &str| {
            let mut v = ["systemd-run", "--user", "--collect", "--quiet"]
                .map(String::from)
                .to_vec();
            v.extend(token.map(|t| format!("--setenv=XDG_ACTIVATION_TOKEN={t}")));
            v.extend(["--", rig.bin.to_str().unwrap(), "--open", screen].map(String::from));
            v
        };
        for (rule, screen) in [
            ("disk_space", "disk"),
            ("drive_health", "disk"),
            ("drive_temp", "disk"),
            ("memory", "processes"),
            ("custom.cpu-hot", "explorer"),
        ] {
            feed.send(fired(rule));
            let id = server.next().id;
            emit(&server.conn, None, "ActivationToken", id, "tok; $(reboot)");
            emit(&server.conn, None, "ActionInvoked", id, "show");
            let got = rig.launched.recv_timeout(SOON).unwrap();
            assert_eq!(got, argv(Some("tok; $(reboot)"), screen));
        }
        rig.handle.kill(&kill("k", 0, "x was killed"));
        let id = server.next().id;
        emit(&server.conn, None, "ActionInvoked", id, "snooze");
        emit(&server.conn, None, "ActionInvoked", id + 100, "default");
        emit(&server.conn, None, "ActionInvoked", id, "default");
        assert_eq!(rig.launched.recv_timeout(SOON).unwrap(), argv(None, "logs"));
        assert!(
            rig.launched.recv_timeout(A_WHILE).is_err(),
            "other actions and ids open nothing"
        );
    }

    #[test]
    fn an_opened_port_says_who_and_what_it_means_and_shows_that_port() {
        let Some(bus) = PrivateBus::start() else { return };
        let server = Server::start(&bus, &["actions"], 10);
        let rig = Rig::start(&bus);
        let mut opened = kill("tcp:8080:/usr/bin/web", 0, "web opened TCP port 8080 to the network");
        opened.kind = "port".into();
        opened.data = json!({"proto": "tcp", "port": 8080, "family": "IPv4", "user": "ana"});
        rig.handle.port(&opened);
        let shown = server.next();
        assert_eq!(shown.title, "web opened TCP port 8080 to the network");
        assert_eq!(
            shown.body,
            "TCP over IPv4, run by ana. It can be reached from the network unless a firewall stops it."
        );
        emit(&server.conn, None, "ActionInvoked", shown.id, "show");
        let argv = rig.launched.recv_timeout(SOON).unwrap();
        assert_eq!(argv[argv.len() - 2..], ["--open", "port:8080"]);
    }

    #[test]
    fn a_click_forged_by_another_program_is_ignored() {
        let Some(bus) = PrivateBus::start() else { return };
        let server = Server::start(&bus, &["actions"], 10);
        let watcher = MessageIterator::from(server.conn.clone());
        let rig = Rig::start(&bus);
        rig.handle.feed().send(fired("disk_space"));
        let id = server.next().id;
        let target = client_of(watcher);
        let stranger = bus.connect();
        for to in [None, Some(target.as_str())] {
            emit(&stranger, to, "ActionInvoked", id, "default");
            emit(&stranger, to, "ActivationToken", id, "stolen");
        }
        assert!(rig.launched.recv_timeout(A_WHILE).is_err());
        emit(&server.conn, Some(&target), "ActionInvoked", id, "default");
        let argv = rig.launched.recv_timeout(SOON).unwrap();
        assert!(!argv.iter().any(|a| a.contains("stolen")), "{argv:?}");
    }

    #[test]
    fn an_oom_kill_is_announced_once_and_only_while_it_is_news() {
        let Some(bus) = PrivateBus::start() else { return };
        let server = Server::start(&bus, &["actions"], 10);
        let told = kill("told", 30, "told before the restart");
        let rig = Rig::with(&bus, Vec::new(), vec![told.clone()], |_| {});
        rig.handle.kill(&kill("old", KILL_FRESH_S + 5, "an old one"));
        rig.handle.kill(&told);
        rig.handle.kill(&kill("k", 0, "firefox was killed by the OOM killer"));
        rig.handle.kill(&kill("k", 0, "firefox was killed by the OOM killer"));
        assert_eq!(server.next().title, "firefox was killed by the OOM killer");
        server.nothing_more();
        assert!(rig.history.try_recv().is_err(), "the events thread has its row");
    }

    fn ask(path: &Path) -> Value {
        let mut s = UnixStream::connect(path).unwrap();
        writeln!(s, r#"{{"cmd":"test_alert"}}"#).unwrap();
        let mut line = String::new();
        BufReader::new(s).read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap()
    }

    #[test]
    fn test_alert_answers_what_happened() {
        let Some(bus) = PrivateBus::start() else { return };
        let rig = Rig::start(&bus);
        let path = bus.dir.path().join("s.sock");
        let hub = Arc::new(crate::socket::Hub::default());
        crate::socket::serve(&path, hub, crate::sys::Sys::host(), rig.handle.clone()).unwrap();
        assert_eq!(
            ask(&path),
            json!({"error": "no notification server is running in this session"})
        );
        let server = Server::start(&bus, &["actions"], 10);
        let sent = json!({"type": "test_alert", "sent": true});
        assert_eq!(ask(&path), sent);
        let shown = server.next();
        assert_eq!(
            (shown.title.as_str(), shown.body.as_str()),
            ("Test alert", "sysman can send you notifications.")
        );
        assert_eq!(ask(&path), sent);
        assert_eq!(
            server.next().replaces,
            shown.id,
            "a client in a loop leaves one on the desktop"
        );

        server.mood(Mood::Hangs);
        let asked = *server.asked.lock().unwrap();
        let first = thread::spawn({
            let path = path.clone();
            move || ask(&path)
        });
        server.wait_until_asked(asked + 1);
        assert_eq!(ask(&path), json!({"error": "a test is already being sent"}));
        assert_eq!(
            first.join().unwrap(),
            json!({"error": "the notification server did not answer in time"})
        );
        assert!(
            rig.history.try_recv().is_err(),
            "the client was told; there is nothing to record"
        );
    }

    #[test]
    fn without_a_session_bus_the_test_says_so() {
        let (tx, _history) = mpsc::sync_channel(8);
        let handle = spawn(tx, Before::default(), Arc::default(), Options::no_bus());
        let e = handle.test().unwrap_err();
        assert!(e.starts_with("no session bus"), "{e}");
    }

    #[test]
    fn a_lost_connection_is_opened_again() {
        let Some(mut bus) = PrivateBus::start() else { return };
        let server = Server::start(&bus, &["actions"], 10);
        let rig = Rig::start(&bus);
        assert_eq!(rig.handle.test(), Ok(()));
        server.next();
        bus.stop();
        assert!(rig.handle.test().is_err());
        let _ = std::fs::remove_file(bus.dir.path().join("bus"));
        bus.daemon = PrivateBus::run(bus.dir.path()).unwrap();
        let server = Server::start(&bus, &["actions"], 10);
        assert_eq!(rig.handle.test(), Ok(()));
        server.next();
    }

    #[test]
    fn a_restart_neither_announces_an_open_alert_again_nor_adds_a_row() {
        let Some(bus) = PrivateBus::start() else { return };
        let server = Server::start(&bus, &["actions"], 10);
        let mut db = Db::open(&bus.dir.path().join("h.db"), Retention::default(), Default::default()).unwrap();
        // another thread's resume point, which alerts must leave alone
        db.write(&json!({"type": "events", "t": 1.0, "events": [], "state": {"cursor": "c"}}))
            .unwrap();
        let full = |t: f64, pct: f64| json!({"type": "sample", "t": t, "fs": {"/": {"used_pct": pct, "avail_bytes": 1u64 << 33}}});
        let config = Config::parse("").unwrap();
        let now = unix_now().floor();

        // each run is a daemon's life, over the same database
        let mut run = |t: f64, pct: f64, expect_rows: usize| {
            let open = db.events("alert", 0).unwrap();
            let known = open.iter().filter_map(open_alert).collect();
            let mut alerts = Alerts::new(&config, known, HashMap::new(), Arc::default());
            let rig = Rig::with(&bus, open, Vec::new(), |_| {});
            let changes = alerts.observe(&full(t, pct));
            let changed = !changes.is_empty();
            rig.handle.feed().send(changes);
            if changed {
                db.write(&rig.record()).unwrap();
            }
            assert_eq!(db.events("alert", 0).unwrap().len(), expect_rows);
            changed
        };
        assert!(run(now + 0.4, 92.0, 1));
        assert_eq!(server.next().title, "/ is almost full");
        assert!(!run(now + 60.0, 92.0, 1), "still full after the restart");
        assert!(run(now + 120.0, 50.0, 1), "the end goes into the same row");
        server.nothing_more();
        let row = &db.events("alert", 0).unwrap()[0];
        assert_eq!(row.data["ended"], json!(now as i64 + 120));
        assert_eq!(row.summary, "/ is almost full");
        assert_eq!(row.data["body"], "8.0 GiB left (92% used).");
        assert_eq!(db.events_state().unwrap()["cursor"], "c");
    }

    #[test]
    fn the_app_beside_the_daemon_wins_and_a_relative_path_is_never_run() {
        let dir = tempfile::tempdir().unwrap();
        let place = |name: &str, mode: u32| {
            let d = dir.path().join(name);
            std::fs::create_dir(&d).unwrap();
            std::fs::write(d.join("sysman"), "").unwrap();
            std::fs::set_permissions(d.join("sysman"), std::fs::Permissions::from_mode(mode)).unwrap();
            d
        };
        let (beside, plain, installed) = (place("a", 0o755), place("b", 0o644), place("c", 0o755));
        let path = std::env::join_paths([Path::new("."), Path::new(""), &plain, &installed]).unwrap();
        assert_eq!(find_sysman(Some(&beside), Some(&path)), Some(beside.join("sysman")));
        assert_eq!(
            find_sysman(Some(dir.path()), Some(&path)),
            Some(installed.join("sysman"))
        );
        assert_eq!(find_sysman(None, None), None);
    }

    fn silence(rig: &Rig, rule: &str, entity: Option<&str>, span: Span) {
        rig.handle.quiet(quiet_ask(rule, entity, span)).unwrap();
    }

    #[test]
    fn silencing_takes_what_is_shown_off_the_screen_and_nothing_else() {
        let Some(bus) = PrivateBus::start() else { return };
        let server = Server::start(&bus, &["actions"], 10);
        let rig = Rig::start(&bus);
        let mut feed = rig.handle.feed();
        feed.send([fired("disk_space"), fired("drive_health")].concat());
        let ids = [server.next(), server.next()].map(|s| (s.title, s.id));
        assert_eq!(rig.handle.test(), Ok(()));
        server.next();
        silence(&rig, "disk_space", Some("/other"), Span::Good);
        assert!(server.closed.recv_timeout(A_WHILE).is_err());
        silence(&rig, "disk_space", Some("/"), Span::Today);
        let id = ids.iter().find(|(title, _)| title == "disk_space title").unwrap().1;
        assert_eq!(server.closed.recv_timeout(SOON), Ok(id));
        silence(&rig, "disk_space", Some("/"), Span::Good);
        assert!(server.closed.recv_timeout(A_WHILE).is_err(), "it is closed once");
    }

    #[test]
    fn a_notification_is_closed_only_by_the_server_that_showed_it() {
        // on the new server that number is some other program's notification
        let Some(bus) = PrivateBus::start() else { return };
        let old = Server::start(&bus, &["actions"], 10);
        let rig = Rig::start(&bus);
        rig.handle.feed().send(fired("disk_space"));
        let id = old.next().id;
        old.conn.release_name(SERVER).unwrap();
        let new = Server::start(&bus, &["actions"], 10);
        silence(&rig, "disk_space", None, Span::Good);
        assert_eq!(old.closed.recv_timeout(SOON), Ok(id));
        assert!(new.closed.try_recv().is_err());
    }

    #[test]
    fn what_broke_through_stays_on_the_screen_when_something_else_is_silenced() {
        let Some(bus) = PrivateBus::start() else { return };
        let server = Server::start(&bus, &["actions"], 10);
        let rig = Rig::start(&bus);
        silence(&rig, "disk_space", Some("/"), Span::Today);
        let worse = Change::Fired(alert("disk_space", Severity::Critical, None));
        rig.handle.feed().send(vec![worse]);
        assert_eq!(server.next().urgency, 2);
        silence(&rig, "memory", None, Span::Good);
        assert!(server.closed.recv_timeout(A_WHILE).is_err());
    }

    #[test]
    fn what_waits_for_the_server_is_not_shown_once_it_is_quiet_and_its_row_says_so() {
        let Some(bus) = PrivateBus::start() else { return };
        let server = Server::start(&bus, &["actions"], 10);
        server.mood(Mood::Refuses);
        let rig = Rig::start(&bus);
        rig.handle.feed().send([fired("disk_space"), fired("memory")].concat());
        server.wait_until_asked(1);
        silence(&rig, "disk_space", Some("/"), Span::Today);
        let row = loop {
            let row = rig.record()["events"][0].clone();
            if row["data"]["quiet"] == true {
                break row;
            }
        };
        assert_eq!(row["data"]["rule"], "disk_space");
        let open: Event = serde_json::from_value(row).unwrap();
        assert!(open_alert(&open).unwrap().quiet, "known after a restart too");
        server.mood(Mood::Fine);
        assert_eq!(server.next().title, "memory title");
        server.nothing_more();
    }

    #[test]
    fn kills_and_ports_are_silenced_by_program_and_their_rows_say_so() {
        let Some(bus) = PrivateBus::start() else { return };
        let server = Server::start(&bus, &["actions"], 10);
        let rig = Rig::start(&bus);
        silence(&rig, "oom", Some("chrome"), Span::Good);
        silence(&rig, "new_port", Some("tcp:80:/usr/bin/web"), Span::Good);
        let oom = |key: &str, comm: &str| {
            let mut e = kill(key, 0, comm);
            e.data = json!({"comm": comm});
            e
        };
        let port = |key: &str| {
            let mut e = kill(key, 0, key);
            e.kind = "port".into();
            e
        };
        let mut events = [
            oom("1", "chrome"),
            oom("2", "firefox"),
            port("tcp:80:/usr/bin/web"),
            port("tcp:80:/usr/bin/other"),
        ];
        events.iter_mut().for_each(|e| rig.handle.mark(e));
        assert_eq!(
            events.each_ref().map(|e| e.data["quiet"] == true),
            [true, false, true, false]
        );
        events[..2].iter().for_each(|e| rig.handle.kill(e));
        events[2..].iter().for_each(|e| rig.handle.port(e));
        let titles = [server.next().title, server.next().title];
        assert_eq!(titles, ["firefox", "tcp:80:/usr/bin/other"]);
        server.nothing_more();

        let mut old = oom("3", "chrome");
        old.t -= 3600;
        rig.handle.mark(&mut old);
        assert_eq!(
            old.data["quiet"],
            Value::Null,
            "read again, it was told before anyone said no"
        );
    }

    #[test]
    fn a_test_is_shown_whatever_is_quiet() {
        let Some(bus) = PrivateBus::start() else { return };
        let server = Server::start(&bus, &["actions"], 10);
        let rig = Rig::start(&bus);
        for rule in ["disk_space", "memory", "oom", "drive_health", "drive_temp", "new_port"] {
            silence(&rig, rule, None, Span::Good);
        }
        assert_eq!(rig.handle.test(), Ok(()));
        assert_eq!(server.next().title, "Test alert");
        silence(&rig, "memory", None, Span::Today);
        assert!(server.closed.recv_timeout(A_WHILE).is_err());
    }

    #[test]
    fn after_the_bus_was_started_again_no_number_from_before_is_closed() {
        // the new bus gives the new server the very name the old one had
        let Some(mut bus) = PrivateBus::start() else { return };
        let server = Server::start(&bus, &["actions"], 10);
        let rig = Rig::start(&bus);
        rig.handle.feed().send(fired("disk_space"));
        server.next();
        bus.stop();
        assert!(rig.handle.test().is_err());
        let _ = std::fs::remove_file(bus.dir.path().join("bus"));
        bus.daemon = PrivateBus::run(bus.dir.path()).unwrap();
        let server = Server::start(&bus, &["actions"], 10);
        assert_eq!(rig.handle.test(), Ok(()));
        silence(&rig, "disk_space", None, Span::Good);
        assert!(server.closed.recv_timeout(A_WHILE).is_err());
    }

    #[test]
    fn what_a_clock_set_back_changed_is_saved() {
        let Some(bus) = PrivateBus::start() else { return };
        let file = bus.dir.path().join("h.db");
        let writer = crate::db::Writer::spawn(Db::open(&file, Retention::default(), Default::default()).unwrap());
        let rules = Config::parse("").unwrap().alerts;
        let quiet = Arc::new(Quiet::open(None, &rules, 2e9, writer.shared()));
        let rig = Rig::knowing(&bus, Before::default(), quiet.clone(), |_| {});
        quiet.add(quiet_ask("memory", None, Span::Today), 2e9).unwrap();
        assert!(quiet.rewind(1e9));
        rig.handle.feed().send(vec![Change::Rewound]);
        let from = Instant::now();
        // only read while waiting, as opening an old list writes it again, maybe over the new one
        let saved = loop {
            let saved = writer.shared().soon().unwrap().events_state().unwrap()[crate::db::QUIET].clone();
            if serde_json::from_str::<Value>(&saved).unwrap()["entries"][0]["since"] == 1e9 {
                break saved;
            }
            assert!(from.elapsed() < SOON, "a restart would make it last another day");
            thread::sleep(Duration::from_millis(5));
        };
        let again = Quiet::open(Some(&saved), &rules, 1e9 + 9e4, writer.shared());
        assert!(again.list(1e9 + 9e4).is_empty());
    }

    /// The user's systemd, as much of it as is asked.
    fn systemd(
        bus: &PrivateBus,
        virtualization: &'static str,
        units: &'static [(&'static str, &'static str)],
    ) -> Connection {
        let conn = bus.connect();
        let calls = MessageIterator::from(conn.clone());
        conn.request_name("org.freedesktop.systemd1").unwrap();
        let c = conn.clone();
        thread::spawn(move || {
            for call in calls.map_while(Result::ok) {
                let header = call.header();
                match header.member().map(|m| m.to_string()).as_deref() {
                    Some("Get") => c.reply(&header, &zvariant::Value::from(virtualization)).unwrap(),
                    Some("ListUnitsByPatterns") => {
                        let path = || zvariant::ObjectPath::try_from("/").unwrap();
                        let row = |(name, sub): &(&'static str, &'static str)| {
                            (*name, "", "loaded", "active", *sub, "", path(), 0u32, "", path())
                        };
                        c.reply(&header, &units.iter().map(row).collect::<Vec<_>>()).unwrap();
                    }
                    _ => {}
                }
            }
        });
        conn
    }

    fn crash(app: &str, program: &str, age_s: i64) -> Event {
        let t = unix_now() as i64 - age_s;
        Event {
            t,
            kind: "crash".into(),
            key: app.to_lowercase(),
            boot_id: None,
            summary: format!("{app} crashed (SIGSEGV)"),
            data: json!({"app": app, "program": program, "exe": program, "comm": app.to_lowercase(), "died": t,
                         "last_us": t * 1_000_000, "count": 1}),
        }
    }

    fn off(last_on: i64) -> Event {
        Event {
            t: last_on,
            kind: "boot_end".into(),
            key: "before".into(),
            boot_id: None,
            summary: "Ended without shutdown".into(),
            data: json!({"last_on": last_on}),
        }
    }

    fn clock_time(t: i64) -> String {
        at(t, t, &TimeZone::system())
    }

    fn told(state: &Value) -> Told {
        Told::read(state["state"][TOLD].as_str())
    }

    #[test]
    fn an_apps_crash_is_told_once_a_day_also_after_a_restart() {
        let Some(bus) = PrivateBus::start() else { return };
        let server = Server::start(&bus, &["actions"], 10);
        let rig = Rig::start(&bus);
        let first = crash("Firefox", "/usr/lib/firefox/firefox", 0);
        rig.handle.crash(&first);
        let shown = server.next();
        assert_eq!((shown.title.as_str(), shown.urgency), ("Firefox crashed", 1));
        assert_eq!(shown.body, format!("At {}.", clock_time(first.t)));
        let noted = told(&rig.record());
        rig.handle.crash(&crash("Firefox", "/usr/lib/firefox/firefox", -1));
        server.nothing_more();
        rig.handle.crash(&crash("Firefox", "/opt/nightly/firefox", 0));
        assert_eq!(server.next().title, "Firefox crashed", "another program of that name");
        emit(&server.conn, None, "ActionInvoked", shown.id, "show");
        let argv = rig.launched.recv_timeout(SOON).unwrap();
        assert_eq!(argv[argv.len() - 2..], ["--open", &format!("logs:{}", first.t)]);
        drop(rig);

        // the journal is read again from a little before
        let before = Before {
            told: noted,
            crashes: vec![first.clone()],
            ..Before::default()
        };
        let rig = Rig::knowing(&bus, before, Arc::default(), |_| {});
        rig.handle.crash(&first);
        server.nothing_more();
    }

    #[test]
    fn a_crash_not_told_before_a_restart_is_told_after_it_while_it_is_news() {
        // the settings page restarts the collector, which must not lose the crash of a minute ago
        let Some(bus) = PrivateBus::start() else { return };
        let server = Server::start(&bus, &["actions"], 10);
        let mut again = crash("Web", "/usr/bin/web", 5);
        // the row of an app that crashed hours ago as well has that time
        again.t -= 7200;
        let silent = {
            let mut silent = crash("Quiet", "/usr/bin/quiet", 5);
            silent.data["quiet"] = true.into();
            silent
        };
        let mut program = crash("test", "", 5);
        program.data = json!({"last_us": program.data["last_us"]});
        let twice = crash("Notes", "/usr/bin/notes", 5);
        let before = Before {
            crashes: vec![
                crash("Old", "/usr/bin/old", 3600),
                again,
                twice.clone(),
                silent,
                program,
            ],
            ..Before::default()
        };
        let rig = Rig::knowing(&bus, before, Arc::default(), |o| o.settle = Duration::from_millis(400));
        rig.handle.crash(&twice);
        let mut shown = [server.next(), server.next()].map(|s| (s.title, s.body.starts_with("At ")));
        shown.sort();
        assert_eq!(
            shown,
            [("Notes crashed".into(), true), ("Web crashed".into(), true)],
            "one crash, read twice"
        );
        server.nothing_more();
    }

    #[test]
    fn a_crash_loop_is_one_notification_that_does_not_say_it_runs() {
        let Some(bus) = PrivateBus::start() else { return };
        let server = Server::start(&bus, &["actions"], 10);
        let rig = Rig::with(&bus, Vec::new(), Vec::new(), |o| o.settle = Duration::from_millis(400));
        for age in [3, 2, 1] {
            rig.handle.crash(&crash("Panel", "/usr/bin/panel", age));
        }
        let last = clock_time(unix_now() as i64 - 1);
        let body = server.next().body;
        assert!(
            body.starts_with("3 times, last at ") && body.contains(&last[..2]),
            "{body}"
        );
        server.nothing_more();
    }

    #[test]
    fn an_app_that_was_started_again_is_said_to_run() {
        let Some(bus) = PrivateBus::start() else { return };
        let server = Server::start(&bus, &["actions"], 10);
        let started = unix_now() as i64 + 5;
        let ticks = ["0"; 17].join(" ");
        let root = Fixture::new()
            .file("proc/stat", &format!("btime {started}\n"))
            .file("proc/70/stat", &format!("70 (web) S 1 {ticks} 0 0"));
        std::os::unix::fs::symlink("/usr/bin/web", root.path().join("proc/70/exe")).unwrap();
        let rig = Rig::with(&bus, Vec::new(), Vec::new(), |o| {
            o.reporters = Reporters::new(root.sys(), &Rules::default());
        });
        rig.handle.crash(&crash("Web", "/usr/bin/web", 0));
        let body = server.next().body;
        assert!(body.ends_with(". It is running again."), "{body}");
    }

    #[test]
    fn a_crash_beside_a_kill_for_memory_is_left_to_that_alert() {
        let Some(bus) = PrivateBus::start() else { return };
        let server = Server::start(&bus, &["actions"], 10);
        let rig = Rig::with(&bus, Vec::new(), Vec::new(), |o| o.settle = Duration::from_millis(300));
        rig.handle.crash(&crash("Web", "/usr/bin/web", 20));
        rig.handle.crash(&crash("Notes", "/usr/bin/notes", 80));
        // the kernel's line can be read after the crash it led to
        rig.handle.short_of_memory(unix_now() as i64 - 30);
        assert_eq!(server.next().title, "Notes crashed");
        server.nothing_more();
        drop(rig);
        let rig = Rig::with(
            &bus,
            Vec::new(),
            vec![kill("k", 10, "killed before the restart")],
            |_| {},
        );
        rig.handle.crash(&crash("Web", "/usr/bin/web", 5));
        server.nothing_more();
    }

    #[test]
    fn where_another_reporter_runs_a_crash_is_not_told_twice_unless_asked_for() {
        type Units = &'static [(&'static str, &'static str)];
        let cases: [(Units, bool, Option<&str>); 5] = [
            (
                &[("drkonqi-coredump-launcher.socket", "listening")],
                false,
                Some("DrKonqi"),
            ),
            (&[("update-notifier-crash.path", "waiting")], false, Some("Apport")),
            (
                &[("desk-crash-watch.service", "running")],
                false,
                Some("desk-crash-watch.service"),
            ),
            (&[], true, Some("ABRT")),
            (
                &[("crash-cleanup.service", "exited"), ("crashplan.service", "running")],
                false,
                None,
            ),
        ];
        for (units, applet, by) in cases {
            let Some(bus) = PrivateBus::start() else { return };
            let server = Server::start(&bus, &["actions"], 10);
            let _systemd = systemd(&bus, "", units);
            let other = bus.connect();
            if applet {
                other.request_name("org.freedesktop.problems.applet").unwrap();
            }
            for setting in [AppCrash::On, AppCrash::Always] {
                let rules = Rules {
                    app_crash: setting,
                    ..Rules::default()
                };
                let rig = Rig::with(&bus, Vec::new(), Vec::new(), |o| {
                    o.reporters = Reporters::new(Sys::at("/nonexistent"), &rules);
                });
                let notices = rig.handle.crash_notices();
                assert_eq!(notices.by.as_deref(), by, "{units:?}");
                rig.handle.crash(&crash("Web", "/usr/bin/web", 0));
                let tells = by.is_none() || setting == AppCrash::Always;
                assert_eq!(notices.state == schema::quiet::CrashState::Told, tells);
                match tells {
                    true => assert_eq!(server.next().title, "Web crashed"),
                    false => server.nothing_more(),
                }
            }
        }
    }

    #[test]
    fn a_crash_is_silenced_by_program_and_the_end_as_a_whole() {
        let Some(bus) = PrivateBus::start() else { return };
        let server = Server::start(&bus, &["actions"], 10);
        let _systemd = systemd(&bus, "", &[]);
        let rig = Rig::start(&bus);
        for span in [Span::Today, Span::Good] {
            silence(&rig, "app_crash", Some("/usr/bin/web"), span);
            silence(&rig, "power_loss", None, span);
            let mut events = [
                crash("Web", "/usr/bin/web", 0),
                crash("Notes", "/usr/bin/notes", 0),
                off(unix_now() as i64),
            ];
            events.iter_mut().for_each(|e| rig.handle.mark(e));
            assert_eq!(events.each_ref().map(|e| e.data["quiet"] == true), [true, false, true]);
            rig.handle.crash(&events[0]);
            rig.handle.went_off(&events[2]);
            server.nothing_more();
            let last = rig.history.try_iter().last().unwrap();
            assert_eq!(
                last["state"],
                json!({POWER_LOSS: null}),
                "it does not come up again tomorrow"
            );
        }
        // said between the crash and the notice
        let rig = Rig::with(&bus, Vec::new(), Vec::new(), |o| o.settle = Duration::from_millis(400));
        rig.handle.crash(&crash("Web", "/usr/bin/web", 0));
        silence(&rig, "app_crash", None, Span::Today);
        server.nothing_more();
        rig.handle.went_off(&off(1000));
        let id = server.next().id;
        silence(&rig, "power_loss", None, Span::Good);
        assert_eq!(server.closed.recv_timeout(SOON), Ok(id));
    }

    #[test]
    fn the_computer_that_went_off_is_told_once_with_when_it_was_last_on() {
        let Some(bus) = PrivateBus::start() else { return };
        let server = Server::start(&bus, &["actions"], 10);
        let _systemd = systemd(&bus, "", &[]);
        let rig = Rig::with(&bus, Vec::new(), Vec::new(), |o| o.one_shot = Duration::ZERO);
        let last = unix_now() as i64 - 3 * 86400;
        server.mood(Mood::Refuses);
        rig.handle.went_off(&off(last));
        server.wait_until_asked(3);
        assert!(
            rig.history.try_iter().all(|r| r["state"].get(POWER_LOSS).is_none()),
            "not told yet, so a restart must still tell it"
        );
        server.mood(Mood::Fine);
        let shown = server.next();
        assert_eq!(shown.title, WENT_OFF);
        let when = at(last, unix_now() as i64, &TimeZone::system());
        assert!(when.contains(" on "), "{when}");
        assert_eq!(shown.body, format!("It was last on at about {when}."));
        assert_eq!(rig.record()["state"], json!({POWER_LOSS: null}), "never again");
        server.nothing_more();
        drop(rig);

        let before = Before {
            went_off: Some(off(last)),
            ..Before::default()
        };
        let _rig = Rig::knowing(&bus, before, Arc::default(), |_| {});
        assert_eq!(server.next().title, WENT_OFF, "what the last run did not get to");
    }

    #[test]
    fn a_reset_virtual_machine_or_container_is_not_a_computer_that_went_off() {
        for kind in ["kvm", "lxc"] {
            let Some(bus) = PrivateBus::start() else { return };
            let server = Server::start(&bus, &["actions"], 10);
            let _systemd = systemd(&bus, kind, &[]);
            let rig = Rig::start(&bus);
            rig.handle.went_off(&off(1000));
            assert_eq!(rig.record()["state"], json!({POWER_LOSS: null}), "decided for good");
            server.nothing_more();
        }
    }

    #[test]
    fn a_systemd_that_does_not_answer_holds_up_no_other_alert() {
        let Some(bus) = PrivateBus::start() else { return };
        let server = Server::start(&bus, &["actions"], 10);
        let rig = Rig::start(&bus);
        rig.handle.went_off(&off(1000));
        rig.handle.feed().send(fired("memory"));
        assert_eq!(server.next().title, "memory title");
        server.nothing_more();
        let _systemd = systemd(&bus, "", &[]);
        assert_eq!(server.next().title, WENT_OFF);
    }

    #[test]
    fn a_time_names_its_day_only_when_that_is_not_today() {
        let midnight = 1_799_971_200;
        assert_eq!(at(midnight, midnight + 3600, &TimeZone::UTC), "00:00");
        assert_eq!(at(midnight - 60, midnight + 60, &TimeZone::UTC), "23:59 on 14 January");
    }

    #[test]
    fn a_reporter_that_starts_with_the_desktop_is_waited_for() {
        let Some(bus) = PrivateBus::start() else { return };
        let server = Server::start(&bus, &["actions"], 10);
        let rig = Rig::with(&bus, Vec::new(), Vec::new(), |o| o.quiet = Duration::from_millis(1000));
        rig.handle.crash(&crash("Web", "/usr/bin/web", 0));
        thread::sleep(Duration::from_millis(300));
        // anything else that comes in wakes the thread
        rig.handle.short_of_memory(0);
        thread::sleep(Duration::from_millis(100));
        let _systemd = systemd(&bus, "", &[("drkonqi-coredump-launcher.socket", "listening")]);
        thread::sleep(Duration::from_millis(600));
        server.nothing_more();
    }

    #[test]
    fn nothing_of_a_crash_is_told_in_the_first_minute() {
        let Some(bus) = PrivateBus::start() else { return };
        let server = Server::start(&bus, &["actions"], 10);
        let _systemd = systemd(&bus, "", &[]);
        let rig = Rig::with(&bus, Vec::new(), Vec::new(), |o| o.quiet = Duration::from_millis(1500));
        rig.handle.crash(&crash("Web", "/usr/bin/web", 0));
        rig.handle.went_off(&off(1000));
        server.nothing_more();
        let mut titles = [server.next().title, server.next().title];
        titles.sort();
        assert_eq!(titles, [WENT_OFF, "Web crashed"]);
    }

    fn buttons(shown: &Shown) -> Vec<&str> {
        shown.actions.iter().step_by(2).map(String::as_str).collect()
    }

    fn named(kind: &str, key: &str, data: Value) -> Event {
        Event {
            kind: kind.into(),
            data,
            ..kill(key, 0, key)
        }
    }

    const ALL: [&str; 4] = ["default", "ask", "show", "mute"];

    #[test]
    fn each_notification_offers_only_what_can_be_done_with_it() {
        let Some(bus) = PrivateBus::start() else { return };
        let server = Server::start(&bus, &["actions"], 10);
        let _systemd = systemd(&bus, "", &[]);
        let rig = Rig::start(&bus);
        rig.handle.feed().send(fired("disk_space"));
        assert_eq!(buttons(&server.next()), ALL);
        rig.handle.kill(&named("oom", "k", json!({"comm": "chrome"})));
        assert_eq!(buttons(&server.next()), ALL);
        rig.handle.kill(&named("oom", "nameless", json!({})));
        assert_eq!(
            buttons(&server.next()),
            ["default", "ask", "show"],
            "silencing it would silence every kill"
        );
        rig.handle
            .port(&named("port", "tcp:80:/usr/bin/web", json!({"port": 80})));
        assert_eq!(buttons(&server.next()), ALL);
        rig.handle
            .port(&named("port", &"x".repeat(ASKED_KEY_MAX + 1), json!({"port": 81})));
        assert_eq!(
            buttons(&server.next()),
            ["default", "show", "mute"],
            "the app would refuse to be asked about it"
        );
        rig.handle.crash(&crash("Web", "/usr/bin/web", 0));
        assert_eq!(buttons(&server.next()), ALL);
        rig.handle.went_off(&off(1_799_000_000));
        assert_eq!(buttons(&server.next()), ALL);
        assert_eq!(rig.handle.test(), Ok(()));
        assert_eq!(server.next().actions, Vec::<String>::new());
        drop((server, rig, _systemd, bus));

        let bus = PrivateBus::start().unwrap();
        let plain = Server::start(&bus, &["body"], 0);
        let rig = Rig::start(&bus);
        rig.handle.kill(&named("oom", "k", json!({"comm": "chrome"})));
        assert_eq!(plain.next().actions, Vec::<String>::new());
    }

    #[test]
    fn ask_and_show_pass_what_finds_the_event_and_nothing_of_the_notification() {
        // a key holds a path that anyone on the computer could have named
        let Some(bus) = PrivateBus::start() else { return };
        let server = Server::start(&bus, &["actions"], 10);
        let _systemd = systemd(&bus, "", &[]);
        let rig = Rig::start(&bus);
        let argv = |args: &[&str]| {
            let mut v = ["systemd-run", "--user", "--collect", "--quiet"]
                .map(String::from)
                .to_vec();
            v.push("--setenv=XDG_ACTIVATION_TOKEN=tok".into());
            v.extend(["--", rig.bin.to_str().unwrap()].map(String::from));
            v.extend(args.iter().map(|a| a.to_string()));
            v
        };
        let click = |action: &str| {
            let id = server.next().id;
            emit(&server.conn, None, "ActivationToken", id, "tok");
            emit(&server.conn, None, "ActionInvoked", id, action);
            rig.launched.recv_timeout(SOON).unwrap()
        };
        let odd = "-x $HOME ${PATH} 'a\"; reboot %h é";
        let escaped = "-x $$HOME $${PATH} 'a\"; reboot %h é";

        rig.handle.feed().send(fired("disk_space"));
        assert_eq!(click("ask"), argv(&["ask", "--event", "alert", "disk_space:/:1000"]));
        rig.handle.kill(&named("oom", odd, json!({"comm": odd})));
        assert_eq!(click("ask"), argv(&["ask", "--event", "oom", escaped]));
        rig.handle.port(&named("port", odd, json!({"port": 80})));
        assert_eq!(click("ask"), argv(&["ask", "--event", "port", escaped]));

        let mut web = crash("Web $HOME", "/usr/bin/web $HOME", 0);
        web.key = odd.into();
        rig.handle.crash(&web);
        assert_eq!(click("ask"), argv(&["ask", "--event", "crash", escaped]));
        let mut editor = crash("Editor", "/usr/bin/editor", 30);
        editor.t -= 60;
        rig.handle.crash(&editor);
        let at = editor.data["last_us"].as_i64().unwrap() / 1_000_000;
        assert_eq!(
            click("show"),
            argv(&["--open", &format!("logs:{at}")]),
            "the last crash"
        );

        rig.handle.went_off(&off(1_799_000_000));
        assert_eq!(click("ask"), argv(&["ask", "--event", "boot_end", "before"]));
        rig.handle.went_off(&off(1_799_000_100));
        assert_eq!(click("default"), argv(&["--open", "logs:1799000100"]));
    }

    #[test]
    fn a_button_acts_once_and_only_for_the_server_that_showed_it() {
        let Some(bus) = PrivateBus::start() else { return };
        let server = Server::start(&bus, &["actions"], 10);
        let watcher = MessageIterator::from(server.conn.clone());
        let rig = Rig::start(&bus);
        rig.handle.feed().send(fired("disk_space"));
        let id = server.next().id;
        let target = client_of(watcher);
        let stranger = bus.connect();
        for action in ["ask", "mute", "undo"] {
            emit(&stranger, Some(&target), "ActionInvoked", id, action);
        }
        assert!(rig.launched.recv_timeout(A_WHILE).is_err());
        server.nothing_more();
        assert!(rig.handle.quiet_list().is_empty());

        for action in ["ask", "ask", "show", "default", "mute", "mute", "undo"] {
            emit(&server.conn, None, "ActionInvoked", id, action);
        }
        assert_eq!(server.next().title, "/ is almost full");
        server.nothing_more();
        assert_eq!(rig.launched.try_iter().count(), 2, "one Ask and one Show");
        assert_eq!(rig.handle.quiet_list().len(), 1);
    }

    #[test]
    fn dont_tell_me_again_is_for_today_and_undo_takes_it_back() {
        let Some(bus) = PrivateBus::start() else { return };
        let server = Server::start(&bus, &["actions"], 10);
        let rig = Rig::start(&bus);
        rig.handle.feed().send(fired("disk_space"));
        let id = server.next().id;
        emit(&server.conn, None, "ActionInvoked", id, "mute");
        let told = server.next();
        assert_eq!(server.closed.recv_timeout(SOON), Ok(id));
        assert_eq!(
            (told.body.as_str(), told.urgency, buttons(&told)),
            (
                "You won't be told of this again today. Settings, Alerts has more.",
                0,
                vec!["undo"]
            )
        );
        let list = rig.handle.quiet_list();
        assert_eq!(list.len(), 1);
        assert_eq!(
            (list[0].rule.as_deref(), list[0].entity.as_deref()),
            (Some("disk_space"), Some("/"))
        );
        assert!(list[0].until.is_some(), "a slip of the hand must not last for good");

        emit(&server.conn, None, "ActionInvoked", told.id, "undo");
        emit(&server.conn, None, "ActionInvoked", told.id, "undo");
        let from = Instant::now();
        while !rig.handle.quiet_list().is_empty() {
            assert!(from.elapsed() < SOON, "not undone");
            thread::sleep(Duration::from_millis(5));
        }
        server.nothing_more();
    }

    #[test]
    fn why_something_cannot_be_silenced_is_told_once() {
        let Some(bus) = PrivateBus::start() else { return };
        let server = Server::start(&bus, &["actions"], 10);
        let rig = Rig::start(&bus);
        // no such rule is in the config, so the list refuses it
        rig.handle.feed().send(fired("custom.gone"));
        let id = server.next().id;
        emit(&server.conn, None, "ActionInvoked", id, "mute");
        emit(&server.conn, None, "ActionInvoked", id, "mute");
        let told = server.next();
        assert_eq!(told.title, "This could not be silenced");
        assert!(told.body.contains("unknown rule"), "{}", told.body);
        assert_eq!(told.actions, Vec::<String>::new());
        server.nothing_more();
    }
}
