use std::collections::{HashMap, VecDeque};
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::process::Child;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, SyncSender};
use std::sync::{Arc, OnceLock};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};
use sysman_config::xdg;

use super::apart::Apart;
use super::find::{Launch, SETTINGS, TEMPORARY, environment};
use super::group::Group;
use super::keep::{self, Hold, Job, KEEPER_TAKES, Kept, Word};
use super::limit::{self, Held, Power};
use super::message::{Message, Takes, last_words, plain};
use super::setup;
use super::step::{Fields, Given, Kind, Step, begins};
use super::tree::{self, Use};
use crate::router::{self, Way};

const PROTOCOL: u64 = 1;
const LOGIN_NEEDED: i64 = -32000;
const NO_SUCH_METHOD: i64 = -32601;
const WRONG_PARAMETERS: i64 = -32602;

const LINE_BYTES: u64 = 8 << 20;
const TURN_BYTES: usize = 128 << 20;
const TURN_KEPT_BYTES: usize = 16 << 20;
const STRAY_LINES: usize = 50;
const LINES_AHEAD: usize = 8;
const ASKS: usize = 32;
const LAST_WORDS_BYTES: usize = 4096;
const LAST_WORDS_TAKE: Duration = Duration::from_secs(1);
const KILL_TAKES: Duration = Duration::from_secs(5);
const TICK: Duration = Duration::from_millis(20);

#[derive(Debug, Clone, Copy)]
pub(crate) struct Patience {
    pub start: Duration,
    pub session: Duration,
    /// Without a word while it works. A question to the user stops this clock.
    pub turn: Duration,
    pub stop: Duration,
}

/// Long enough for a cold start from a hard disk and for a model that thinks for minutes.
const PATIENCE: Patience = Patience {
    start: Duration::from_secs(120),
    session: Duration::from_secs(180),
    turn: Duration::from_secs(600),
    stop: Duration::from_secs(20),
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Trouble {
    NotStarted(String),
    Crashed {
        code: Option<i32>,
        signal: Option<i32>,
        said: String,
    },
    /// The user signs in with the agent's own program in a terminal; from here it may not reach a browser.
    NeedsLogin(String),
    /// It reports a failure while this computer has no way out to a network.
    NoNetwork(String),
    Failed(String),
    Silent(Duration),
    Garbled,
    TooMuch,
    OtherVersion(u64),
    /// It could not be put, or did not stay, in the mode in which it asks first.
    DoesNotAsk,
    /// It would leave the work to this other assistant, which asks nobody here.
    ActsThrough(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stop {
    Finished,
    Stopped,
    /// It reached a limit of its own and could be asked to go on.
    Limit,
    Refused,
}

/// A question about exactly this step: if the agent changes it before the answer, the question is refused and closed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ask {
    pub id: u64,
    pub step: Step,
    pub given: Given,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answer {
    AllowOnce,
    No,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    Ready(Held),
    Text(u64, String),
    Step(Step),
    Ask(Ask),
    /// This question is no longer open. Without an answer from the user it was not allowed.
    Closed(u64),
    /// It was open until now, and [`Talk::take`] refused it to the agent. Comes at most once for each question.
    Taken(u64),
    /// It offered no single way to allow this just once, so it was refused.
    RefusedForGood(Step),
    TurnOver(Stop),
    TurnFailed(Trouble),
    /// By its number: it was stopped before it went to the agent.
    NotSent(u64),
    /// The last event.
    Ended {
        /// `None` when the user ended it.
        trouble: Option<Trouble>,
        /// Nothing that it started runs any more. When false, something may.
        gone: bool,
    },
}

enum Order {
    Say(u64, Message),
    Answer(u64, Answer),
    Take(u64),
    Stop,
    End,
}

enum In {
    Order(Order),
    Line(Vec<u8>),
    TooLong,
    Word(Word),
    Gone,
}

/// A running agent. Dropping it ends the agent and everything that it started.
pub struct Talk {
    orders: Sender<In>,
    keeper: i32,
    folder: PathBuf,
    takes: Arc<OnceLock<Takes>>,
    said: AtomicU64,
    /// No message up to this number goes to the agent any more.
    stopped: Arc<AtomicU64>,
}

impl Talk {
    /// Returns at once; the first event says whether it is ready.
    pub fn start(launch: &Launch) -> Result<(Self, Receiver<Event>), Trouble> {
        let state = xdg("XDG_STATE_HOME", ".local/state").join("sysman/talks");
        Self::start_in(launch, &state, PATIENCE)
    }

    pub(crate) fn start_in(
        launch: &Launch,
        state: &Path,
        patience: Patience,
    ) -> Result<(Self, Receiver<Event>), Trouble> {
        let failed = |e: io::Error| Trouble::NotStarted(e.to_string());
        let held = limit::held();
        let in_use = launch.in_use.as_deref().map(setup::hold).transpose();
        let in_use = in_use.map_err(Trouble::NotStarted)?;
        let place = Place::make(state, launch).map_err(failed)?;
        let kept = keep::start(&job(launch, &place)).map_err(|e| {
            place.clear();
            failed(e)
        })?;
        let keeper = kept.keeper.id() as i32;
        let folder = place.folder.clone();
        let (orders, inbox) = mpsc::channel();
        let (events, outbox) = mpsc::channel();
        let (credit, credits) = mpsc::sync_channel(LINES_AHEAD);
        let Kept {
            keeper: child,
            control,
            words,
            mut stdin,
            stdout,
            stderr,
        } = kept;
        let tx = orders.clone();
        thread::spawn(move || read_lines(stdout, &tx, &credit));
        let tx = orders.clone();
        thread::spawn(move || read_words(words, &tx));
        let (tx, said) = mpsc::channel();
        thread::spawn(move || tx.send(read_errors(stderr)));
        let (out, lines) = mpsc::channel::<Vec<u8>>();
        thread::spawn(move || while lines.recv().is_ok_and(|line| stdin.write_all(&line).is_ok()) {});
        let takes = Arc::new(OnceLock::new());
        let stopped = Arc::new(AtomicU64::new(0));
        let session = Session {
            takes: takes.clone(),
            stopped: stopped.clone(),
            launch: launch.clone(),
            folder: place.work.clone(),
            held,
            patience,
            out,
            events,
            phase: Phase::Starting,
            session: String::new(),
            mode: None,
            waiting: None,
            next_id: 0,
            deadline: None,
            queue: VecDeque::new(),
            steps: HashMap::new(),
            asks: Vec::new(),
            next_ask: 0,
            paragraph: 0,
            message: None,
            received: 0,
            retained: 0,
            stored: 0,
            stray: 0,
        };
        thread::spawn(move || {
            session.run((child, control), &place, &inbox, &credits, &said);
            drop(in_use);
        });
        let talk = Self {
            orders,
            keeper,
            folder,
            takes,
            said: AtomicU64::new(0),
            stopped,
        };
        Ok((talk, outbox))
    }

    /// Waits its turn while the agent still works on the one before. Gives its number.
    pub fn say(&self, message: Message) -> u64 {
        let number = self.said.fetch_add(1, Ordering::SeqCst) + 1;
        self.order(Order::Say(number, message));
        number
    }

    /// An answer to a question that is no longer open does nothing.
    pub fn answer(&self, ask: u64, answer: Answer) {
        self.order(Order::Answer(ask, answer));
    }

    /// Refuses it to the agent so that sysman can do it instead: the agent never gets a yes to what sysman does.
    pub fn take(&self, ask: u64) {
        self.order(Order::Take(ask));
    }

    /// Stops what it does now. Open questions are closed as not allowed, and no message that still waits is sent.
    pub fn stop(&self) {
        self.stopped.store(self.said.load(Ordering::SeqCst), Ordering::SeqCst);
        self.order(Order::Stop);
    }

    /// `None` until the agent has said it, which is before [`Event::Ready`].
    pub fn takes_pictures(&self) -> Option<bool> {
        self.takes.get().map(|takes| takes.pictures)
    }

    pub fn usage(&self) -> Option<Use> {
        tree::usage(self.keeper)
    }

    /// Of this talk. The agent may write below it.
    pub(crate) fn folder(&self) -> &Path {
        &self.folder
    }

    pub(crate) fn keeper(&self) -> i32 {
        self.keeper
    }

    fn order(&self, order: Order) {
        self.orders.send(In::Order(order)).ok();
    }
}

impl Drop for Talk {
    fn drop(&mut self) {
        self.order(Order::End);
    }
}

/// The folder of one talk. The agent writes only in `work` and `temporary`, not in the settings beside them.
struct Place {
    folder: PathBuf,
    work: PathBuf,
    temporary: PathBuf,
    settings: Option<PathBuf>,
    env: Vec<(String, String)>,
}

impl Place {
    fn make(state: &Path, launch: &Launch) -> io::Result<Self> {
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
        let folder = state.join(format!("{}-{}", now.as_nanos(), std::process::id()));
        let work = folder.join("work");
        let temporary = folder.join("tmp");
        let private = |new: &Path| fs::DirBuilder::new().recursive(true).mode(0o700).create(new);
        for new in [&folder, &work, &temporary] {
            private(new)?;
        }
        let settings = launch
            .settings
            .as_ref()
            .map(|(name, text)| {
                let file = folder.join(name);
                fs::write(&file, text).map(|()| file)
            })
            .transpose()?;
        let env = launch.apart.as_ref().map(|apart| apart.make(&folder)).transpose();
        let env = env.inspect_err(|_| _ = fs::remove_dir_all(&folder))?;
        Ok(Self {
            folder,
            work,
            temporary,
            settings,
            env: env.unwrap_or_default(),
        })
    }

    /// Keeps what the agent wrote there for the user.
    fn clear(&self) {
        if let Some(file) = &self.settings {
            fs::remove_file(file).ok();
        }
        Apart::clear(&self.folder);
        fs::remove_dir_all(&self.temporary).ok();
        fs::remove_dir(&self.work).ok();
        fs::remove_dir(&self.folder).ok();
    }
}

fn job(launch: &Launch, place: &Place) -> Job {
    // Held, an agent could not make them itself.
    for folder in launch
        .own
        .iter()
        .filter(|own| own.extension().is_none() && !own.exists())
    {
        fs::create_dir_all(folder).ok();
    }
    let settings = place.settings.as_deref().unwrap_or(Path::new("")).to_string_lossy();
    let temporary = place.temporary.to_string_lossy();
    let mut env = environment(std::env::vars_os(), &launch.passes);
    env.extend(["TMPDIR", "TMP", "TEMP"].map(|name| (name.to_owned(), temporary.clone().into_owned())));
    env.extend(
        launch
            .env
            .iter()
            .map(|(name, value)| (name.clone(), value.replace(TEMPORARY, &temporary))),
    );
    env.extend(place.env.iter().cloned());
    let mut writable = limit::narrow(
        launch.own.iter().cloned(),
        &std::env::home_dir().unwrap_or_default(),
        &setup::root(),
    );
    writable.extend([place.work.clone(), place.temporary.clone()]);
    writable.extend(launch.apart.as_ref().and_then(|apart| apart.writable(&place.folder)));
    Job {
        program: launch.program.clone(),
        args: launch.args.iter().map(|arg| arg.replace(SETTINGS, &settings)).collect(),
        env,
        folder: place.work.clone(),
        hold: if limit::helps() {
            Hold::All(writable)
        } else {
            Hold::Nothing
        },
    }
}

pub(super) fn hello() -> Value {
    json!({
        "protocolVersion": PROTOCOL,
        "clientCapabilities": {},
        "clientInfo": { "name": "sysman", "title": "sysman", "version": env!("CARGO_PKG_VERSION") },
    })
}

fn read_lines(stdout: File, tx: &Sender<In>, credit: &SyncSender<()>) {
    let mut reader = BufReader::new(stdout);
    let mut line = vec![];
    loop {
        line.clear();
        let read = reader.by_ref().take(LINE_BYTES).read_until(b'\n', &mut line);
        if !read.is_ok_and(|n| n > 0) {
            return;
        }
        let whole = line.ends_with(b"\n") || (line.len() as u64) < LINE_BYTES;
        let message = if !whole {
            In::TooLong
        } else if line.trim_ascii().is_empty() {
            continue;
        } else {
            In::Line(std::mem::take(&mut line))
        };
        if credit.send(()).is_err() || tx.send(message).is_err() || !whole {
            return;
        }
    }
}

fn read_words(words: File, tx: &Sender<In>) {
    for line in BufReader::new(words).lines().map_while(Result::ok) {
        if let Ok(word) = serde_json::from_str(&line) {
            tx.send(In::Word(word)).ok();
        }
    }
    tx.send(In::Gone).ok();
}

pub(super) fn read_errors(mut stderr: File) -> Vec<u8> {
    let mut last = VecDeque::new();
    let mut block = [0; 4096];
    while let Ok(n @ 1..) = stderr.read(&mut block) {
        last.extend(&block[..n]);
        last.drain(..last.len().saturating_sub(LAST_WORDS_BYTES));
    }
    last.into()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    Starting,
    Opening,
    Setting,
    Idle,
    Working,
    Stopping,
}

struct Asked {
    id: u64,
    reply_to: Value,
    step: Step,
    given: Given,
    allow: String,
    refuse: Option<String>,
}

struct Session {
    takes: Arc<OnceLock<Takes>>,
    stopped: Arc<AtomicU64>,
    launch: Launch,
    folder: PathBuf,
    held: Held,
    patience: Patience,
    out: Sender<Vec<u8>>,
    events: Sender<Event>,
    phase: Phase,
    session: String,
    mode: Option<String>,
    waiting: Option<u64>,
    next_id: u64,
    deadline: Option<Instant>,
    queue: VecDeque<(u64, Message)>,
    steps: HashMap<String, Fields>,
    asks: Vec<Asked>,
    next_ask: u64,
    paragraph: u64,
    message: Option<String>,
    /// Bytes since the last message to it, all of them and those passed on.
    received: usize,
    retained: usize,
    /// Bytes kept of steps, whenever they came.
    stored: usize,
    stray: usize,
}

/// What the keeper said.
#[derive(Default)]
pub(crate) struct Told {
    pub over: Option<(Option<i32>, Option<i32>)>,
    group: Option<PathBuf>,
    pub gone: bool,
    pub all: bool,
}

impl Told {
    /// After the control pipe was closed. `next` gives what else is said until nothing more comes.
    pub fn settle(&mut self, keeper: &mut Child, mut next: impl FnMut() -> Option<Option<Word>>, held: bool) {
        let_go(keeper);
        while !self.all {
            match next() {
                Some(word) => word.into_iter().for_each(|word| self.hear(word)),
                None => self.all = true,
            }
        }
        if let Some(folder) = self.group.take().filter(|_| !self.gone) {
            let ended = Group::open(&folder).is_ok_and(|group| group.end(KILL_TAKES));
            // What can write anywhere, or ask others to, could have left its group.
            self.gone = ended && held;
        }
    }

    pub fn hear(&mut self, word: Word) {
        match word {
            Word::Up(group) => self.group = group,
            Word::Over(code, signal) => self.over = Some((code, signal)),
            Word::Done(gone) => self.gone = gone,
            Word::NotStarted(_) => {}
        }
    }
}

/// A keeper that was stopped from outside would never end by itself.
fn let_go(keeper: &mut Child) {
    let start = Instant::now();
    while start.elapsed() < KEEPER_TAKES {
        if !matches!(keeper.try_wait(), Ok(None)) {
            return;
        }
        thread::sleep(TICK);
    }
    keeper.kill().ok();
    keeper.wait().ok();
}

type Going = Result<(), Trouble>;

impl Session {
    fn run(
        mut self,
        (mut keeper, control): (Child, File),
        place: &Place,
        inbox: &Receiver<In>,
        credits: &Receiver<()>,
        said: &Receiver<Vec<u8>>,
    ) {
        let mut told = Told::default();
        let ended = self.talk(inbox, credits, &mut told);
        let Self { out, events, held, .. } = self;
        drop((out, control));
        let next = || match inbox.recv_timeout(LAST_WORDS_TAKE) {
            Ok(In::Word(word)) => Some(Some(word)),
            Ok(In::Gone) | Err(_) => None,
            Ok(_) => Some(None),
        };
        told.settle(&mut keeper, next, held.stops(Power::WriteFiles));
        place.clear();
        let trouble = match ended {
            Ok(()) => None,
            Err(Trouble::Crashed { .. }) => {
                let (code, signal) = told.over.unwrap_or_default();
                Some(Trouble::Crashed {
                    code,
                    signal,
                    said: last_words(&said.recv_timeout(LAST_WORDS_TAKE).unwrap_or_default()),
                })
            }
            Err(trouble) => Some(trouble),
        };
        events
            .send(Event::Ended {
                trouble,
                gone: told.gone,
            })
            .ok();
    }

    fn talk(&mut self, inbox: &Receiver<In>, credits: &Receiver<()>, told: &mut Told) -> Going {
        self.request("initialize", hello(), self.patience.start);
        loop {
            let message = match self.deadline {
                Some(at) => inbox.recv_timeout(at.saturating_duration_since(Instant::now())),
                None => inbox.recv().map_err(|_| RecvTimeoutError::Disconnected),
            };
            match message {
                Ok(In::Order(Order::End)) | Err(RecvTimeoutError::Disconnected) => return Ok(()),
                Ok(In::Order(order)) => self.order(order),
                Ok(In::Line(line)) => {
                    credits.recv().ok();
                    self.received += line.len();
                    if self.received > TURN_BYTES {
                        return Err(Trouble::TooMuch);
                    }
                    match serde_json::from_slice::<Value>(&line) {
                        Ok(line) if line.is_object() => self.line(&line)?,
                        _ => self.stray += 1,
                    }
                    if self.stray > STRAY_LINES {
                        return Err(Trouble::Garbled);
                    }
                    if self.retained + self.stored > TURN_KEPT_BYTES {
                        return Err(Trouble::TooMuch);
                    }
                }
                Ok(In::TooLong) => return Err(Trouble::TooMuch),
                Ok(In::Word(Word::NotStarted(why))) => return Err(Trouble::NotStarted(why)),
                Ok(In::Word(word)) => told.hear(word),
                Ok(In::Gone) => {
                    told.all = true;
                    return Err(Trouble::Crashed {
                        code: None,
                        signal: None,
                        said: String::new(),
                    });
                }
                Err(RecvTimeoutError::Timeout) => return Err(Trouble::Silent(self.allowed())),
            }
        }
    }

    fn allowed(&self) -> Duration {
        match self.phase {
            Phase::Starting => self.patience.start,
            Phase::Opening | Phase::Setting => self.patience.session,
            Phase::Idle | Phase::Working => self.patience.turn,
            Phase::Stopping => self.patience.stop,
        }
    }

    fn tell(&self, event: Event) {
        self.events.send(event).ok();
    }

    fn send(&self, mut message: Value) {
        message["jsonrpc"] = "2.0".into();
        let mut line = message.to_string().into_bytes();
        line.push(b'\n');
        self.out.send(line).ok();
    }

    fn request(&mut self, method: &str, params: Value, within: Duration) {
        let id = self.next_id;
        self.next_id += 1;
        self.waiting = Some(id);
        self.deadline = Some(Instant::now() + within);
        self.send(json!({ "id": id, "method": method, "params": params }));
    }

    fn order(&mut self, order: Order) {
        match order {
            Order::Say(number, message) => {
                self.queue.push_back((number, message));
                self.next();
            }
            Order::Answer(id, answer) => {
                if let Some(at) = self.asks.iter().position(|a| a.id == id) {
                    let ask = self.asks.remove(at);
                    let option = match answer {
                        Answer::AllowOnce => Some(ask.allow),
                        Answer::No => ask.refuse,
                    };
                    self.outcome(&ask.reply_to, option);
                    self.tell(Event::Closed(id));
                    self.heard();
                }
            }
            Order::Take(id) => {
                if let Some(at) = self.asks.iter().position(|a| a.id == id) {
                    let ask = self.asks.remove(at);
                    self.outcome(&ask.reply_to, ask.refuse);
                    self.tell(Event::Taken(id));
                    self.heard();
                }
            }
            Order::Stop => {
                self.drop_stopped();
                if self.phase == Phase::Working {
                    self.send(json!({ "method": "session/cancel", "params": { "sessionId": self.session } }));
                    self.phase = Phase::Stopping;
                    self.deadline = Some(Instant::now() + self.patience.stop);
                }
                self.close_all();
            }
            Order::End => {}
        }
    }

    fn drop_stopped(&mut self) {
        let stopped = self.stopped.load(Ordering::SeqCst);
        while let Some((number, _)) = self.queue.pop_front_if(|(number, _)| *number <= stopped) {
            self.tell(Event::NotSent(number));
        }
    }

    fn next(&mut self) {
        if self.phase != Phase::Idle {
            return;
        }
        self.drop_stopped();
        let Some((_, message)) = self.queue.pop_front() else {
            return;
        };
        let Some(prompt) = message.prompt(self.takes.get().copied().unwrap_or_default()) else {
            self.tell(Event::TurnFailed(Trouble::Failed(
                "It does not take pictures.".to_owned(),
            )));
            return self.next();
        };
        self.phase = Phase::Working;
        (self.received, self.retained, self.stray) = (0, 0, 0);
        self.steps.retain(|_, fields| !fields.finished());
        self.stored = self.steps.values().map(Fields::bytes).sum();
        self.paragraph += 1;
        self.message = None;
        self.request(
            "session/prompt",
            json!({ "sessionId": self.session, "prompt": prompt }),
            self.patience.turn,
        );
    }

    /// `None` refuses in the one way that every agent must take as "not allowed".
    fn outcome(&self, reply_to: &Value, option: Option<String>) {
        let outcome = match option {
            Some(id) => json!({ "outcome": "selected", "optionId": id }),
            None => json!({ "outcome": "cancelled" }),
        };
        self.send(json!({ "id": reply_to, "result": { "outcome": outcome } }));
    }

    fn close_all(&mut self) {
        for ask in std::mem::take(&mut self.asks) {
            self.outcome(&ask.reply_to, None);
            self.tell(Event::Closed(ask.id));
        }
    }

    fn heard(&mut self) {
        if self.phase == Phase::Working {
            self.deadline = self.asks.is_empty().then(|| Instant::now() + self.patience.turn);
        }
    }

    fn line(&mut self, line: &Value) -> Going {
        self.heard();
        let params = line.get("params").unwrap_or(&Value::Null);
        match (line.get("method").and_then(Value::as_str), line.get("id")) {
            (Some("session/request_permission"), Some(id)) => self.permission(id, params),
            (Some(_), Some(id)) => self.refuse(id, NO_SUCH_METHOD, "Method not found"),
            (Some("session/update"), None) => return self.update(params),
            (Some("$/cancel_request"), None) => _ = self.withdrawn(&params["requestId"]),
            (Some(_), None) => {}
            (None, Some(id)) if self.waiting.is_some() && id.as_u64() == self.waiting => {
                self.waiting = None;
                return self.reply(line);
            }
            (None, _) => {}
        }
        Ok(())
    }

    fn refuse(&self, id: &Value, code: i64, message: &str) {
        self.send(json!({ "id": id, "error": { "code": code, "message": message } }));
    }

    fn reply(&mut self, line: &Value) -> Going {
        let result = match (line.get("result"), line.get("error")) {
            (_, Some(error)) if !error.is_null() => Err(trouble(error)),
            (Some(result), _) => Ok(result),
            (None, _) => Err(Trouble::Garbled),
        };
        match self.phase {
            Phase::Starting => {
                let result = result?;
                let version = result.get("protocolVersion").and_then(Value::as_u64).unwrap_or(0);
                if version != PROTOCOL {
                    return Err(Trouble::OtherVersion(version));
                }
                self.takes.set(Takes::of(result)).ok();
                self.phase = Phase::Opening;
                let mut params = json!({ "cwd": self.folder, "mcpServers": [] });
                if let Some(meta) = self.launch.meta.take() {
                    params["_meta"] = meta;
                }
                self.request("session/new", params, self.patience.session);
            }
            Phase::Opening => {
                let result = result?;
                let session = result.get("sessionId").and_then(Value::as_str);
                self.session = session.ok_or(Trouble::Garbled)?.to_owned();
                if let Some(apart) = &self.launch.apart {
                    apart.opened(result)?;
                }
                if self.launch.modes.is_empty() {
                    self.ready();
                    return Ok(());
                }
                let offered = result.pointer("/modes/availableModes").and_then(Value::as_array);
                let offers = |mode: &str| offered.is_some_and(|all| all.iter().any(|m| m["id"] == mode));
                let mode = self.launch.modes.iter().find(|mode| offers(mode)).cloned();
                self.mode = Some(mode.ok_or(Trouble::DoesNotAsk)?);
                self.phase = Phase::Setting;
                let params = json!({ "sessionId": self.session, "modeId": self.mode });
                self.request("session/set_mode", params, self.patience.session);
            }
            Phase::Setting => {
                result.map_err(|_| Trouble::DoesNotAsk)?;
                self.ready();
            }
            Phase::Working | Phase::Stopping => {
                let stopping = self.phase == Phase::Stopping;
                self.phase = Phase::Idle;
                self.deadline = None;
                self.close_all();
                let reason = result.map(|r| r.get("stopReason").and_then(Value::as_str).unwrap_or_default());
                self.tell(match reason {
                    _ if stopping => Event::TurnOver(Stop::Stopped),
                    Err(trouble) => Event::TurnFailed(trouble),
                    Ok("cancelled") => Event::TurnOver(Stop::Stopped),
                    Ok("max_tokens" | "max_turn_requests") => Event::TurnOver(Stop::Limit),
                    Ok("refusal") => Event::TurnOver(Stop::Refused),
                    Ok(_) => Event::TurnOver(Stop::Finished),
                });
                self.next();
            }
            Phase::Idle => {}
        }
        Ok(())
    }

    fn ready(&mut self) {
        self.phase = Phase::Idle;
        self.deadline = None;
        self.tell(Event::Ready(self.held.clone()));
        self.next();
    }

    fn update(&mut self, params: &Value) -> Going {
        let update = params.get("update").unwrap_or(&Value::Null);
        if self.session.is_empty() || params["sessionId"] != *self.session {
            return Ok(());
        }
        match update["sessionUpdate"].as_str().unwrap_or_default() {
            "agent_message_chunk" => {
                if let Some(text) = update.pointer("/content/text").and_then(Value::as_str) {
                    let message = update["messageId"].as_str().map(str::to_owned);
                    if message.is_some() && self.message.is_some() && message != self.message {
                        self.paragraph += 1;
                    }
                    self.message = message.or(self.message.take());
                    self.retained += text.len();
                    self.tell(Event::Text(self.paragraph, plain(text)));
                }
            }
            "tool_call" | "tool_call_update" => {
                if let Some(step) = self.step(update, false) {
                    self.paragraph += 1;
                    self.message = None;
                    self.tell(Event::Step(step));
                }
            }
            "current_mode_update" => return self.stays(update["currentModeId"].as_str()),
            "config_option_update" => {
                let options = update["configOptions"].as_array().map_or(&[][..], Vec::as_slice);
                let mode = options.iter().filter(|o| o["id"] == "mode" || o["category"] == "mode");
                for option in mode {
                    self.stays(Some(option["currentValue"].as_str().unwrap_or_default()))?;
                }
            }
            _ => {}
        }
        Ok(())
    }

    /// Before it was set, an agent may still report the mode that it woke up in.
    fn stays(&self, mode: Option<&str>) -> Going {
        let set = !matches!(self.phase, Phase::Starting | Phase::Opening | Phase::Setting);
        match (mode, &self.mode) {
            (Some(now), Some(asked)) if set && now != asked => Err(Trouble::DoesNotAsk),
            _ => Ok(()),
        }
    }

    fn step(&mut self, update: &Value, asks: bool) -> Option<Step> {
        let id = update["toolCallId"].as_str()?;
        self.stored -= self.steps.get(id).map_or(0, Fields::bytes);
        let fields = self.steps.entry(id.to_owned()).or_default();
        if begins(fields, update, asks) {
            *fields = Fields::default();
        }
        fields.update(update);
        let step = fields.step(id);
        self.stored += fields.bytes();
        self.retained += step.bytes();
        let changes_mode = fields.changes_mode();
        let given = fields.given().clone();
        while let Some(at) = self
            .asks
            .iter()
            .position(|a| a.step.id == id && (changes_mode || a.given != given || !a.step.asks_the_same(&step)))
        {
            let ask = self.asks.remove(at);
            self.outcome(&ask.reply_to, ask.refuse);
            self.tell(Event::Closed(ask.id));
            self.heard();
        }
        Some(step)
    }

    fn permission(&mut self, reply_to: &Value, params: &Value) {
        if self.session.is_empty() || params["sessionId"] != *self.session {
            return self.refuse(reply_to, WRONG_PARAMETERS, "Unknown session");
        }
        let working = matches!(self.phase, Phase::Working | Phase::Idle);
        // An answer names only the request, so with two of one id a yes to one would be a yes to both.
        if self.withdrawn(reply_to) {
            return self.outcome(reply_to, None);
        }
        let step = self
            .step(&params["toolCall"], true)
            .filter(|_| working && self.asks.len() < ASKS);
        let Some(mut step) = step else {
            return self.outcome(reply_to, None);
        };
        let asked = step.clone();
        if step.kind == Kind::Run && step.command.is_none() && step.input.is_none() {
            step.command = Some(step.title.clone());
        }
        let options = params["options"].as_array().map_or(&[][..], Vec::as_slice);
        let id_of = |option: &Value| {
            let id = option["optionId"].as_str()?;
            let same = options.iter().filter(|o| o["optionId"] == id).count();
            (same == 1).then(|| id.to_owned())
        };
        let refuse = options.iter().find(|o| o["kind"] == "reject_once").and_then(id_of);
        let once: Vec<_> = options.iter().filter(|o| o["kind"] == "allow_once").collect();
        let allow = match once[..] {
            [only] => id_of(only),
            _ => None,
        };
        let changes_mode = self.steps.get(&step.id).is_some_and(Fields::changes_mode);
        let Some(allow) = allow.filter(|_| !changes_mode) else {
            self.outcome(reply_to, refuse);
            return self.tell(Event::RefusedForGood(step));
        };
        let given = self
            .steps
            .get(&step.id)
            .map(|fields| fields.given().clone())
            .unwrap_or_default();
        let id = self.next_ask;
        self.next_ask += 1;
        self.asks.push(Asked {
            id,
            reply_to: reply_to.clone(),
            step: asked,
            given: given.clone(),
            allow,
            refuse,
        });
        self.tell(Event::Ask(Ask { id, step, given }));
        self.heard();
    }

    fn withdrawn(&mut self, request: &Value) -> bool {
        let Some(at) = self.asks.iter().position(|a| a.reply_to == *request) else {
            return false;
        };
        let ask = self.asks.remove(at);
        self.outcome(&ask.reply_to, None);
        self.tell(Event::Closed(ask.id));
        self.heard();
        true
    }
}

fn trouble(error: &Value) -> Trouble {
    let message = error["message"].as_str().unwrap_or_default();
    let details = [&error["data"]["details"], &error["data"]["message"], &error["data"]];
    let more = details
        .iter()
        .find_map(|v| v.as_str())
        .filter(|more| !message.contains(more));
    let said = last_words([message, more.unwrap_or_default()].join("\n").as_bytes());
    let said = said.chars().take(LAST_WORDS_BYTES).collect();
    if error["code"] == LOGIN_NEEDED {
        Trouble::NeedsLogin(said)
    } else if router::route().way == Way::Nowhere {
        Trouble::NoNetwork(said)
    } else {
        Trouble::Failed(said)
    }
}
