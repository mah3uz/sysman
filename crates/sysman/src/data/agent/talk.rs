use std::collections::{HashMap, VecDeque};
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::Child;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, SyncSender};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};
use sysman_config::xdg;

use super::find::{Launch, SETTINGS};
use super::keep::{self, Job, Kept, Word};
use super::limit::{self, Held, Power};
use super::message::{Message, last_words, plain};
use super::step::{Fields, Kind, Step};
use super::tree::{self, Use};
use crate::data::router::{self, Way};

const PROTOCOL: u64 = 1;
const LOGIN_NEEDED: i64 = -32000;
const NO_SUCH_METHOD: i64 = -32601;
const WRONG_PARAMETERS: i64 = -32602;

const LINE_BYTES: u64 = 8 << 20;
const TURN_BYTES: usize = 128 << 20;
const TURN_KEPT_BYTES: usize = 16 << 20;
const STRAY_LINES: usize = 50;
const LINES_AHEAD: usize = 32;
const ASKS: usize = 32;
const LAST_WORDS_BYTES: usize = 4096;
const LAST_WORDS_TAKE: Duration = Duration::from_secs(1);

#[derive(Debug, Clone, Copy)]
pub(super) struct Patience {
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
    /// It ended by itself; with its exit code or signal and the last it printed.
    Crashed {
        code: Option<i32>,
        signal: Option<i32>,
        said: String,
    },
    NeedsLogin(String),
    /// It reports a failure while this computer has no way out to a network.
    NoNetwork(String),
    /// It reports a failure, in its own words.
    Failed(String),
    Silent(Duration),
    /// It speaks something else than the protocol.
    Garbled,
    /// It sent more than a talk can hold.
    TooMuch,
    /// It speaks another version of the protocol.
    OtherVersion(u64),
    /// It could not be put, or did not stay, in the mode in which it asks first.
    DoesNotAsk,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stop {
    Finished,
    Stopped,
    /// It reached a limit of its own and could be asked to go on.
    Limit,
    Refused,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ask {
    pub id: u64,
    pub step: Step,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answer {
    AllowOnce,
    No,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// It waits for a message. Nothing was sent to it yet.
    Ready(Held),
    /// A piece of its answer; another number starts another paragraph.
    Text(u64, String),
    /// A new step, or an earlier one with the same id that went on.
    Step(Step),
    Ask(Ask),
    /// This question is no longer open. Without an answer from the user it was not allowed.
    Closed(u64),
    /// It asked only for a lasting permission, which is never given, so it was refused.
    RefusedForGood(Step),
    TurnOver(Stop),
    /// The turn failed; the talk goes on.
    TurnFailed(Trouble),
    /// Nothing that it started runs any more. With `None` the user ended it.
    Ended(Option<Trouble>),
}

enum Order {
    Say(Message),
    Answer(u64, Answer),
    Stop,
    End,
}

enum In {
    Order(Order),
    Line(Value, usize),
    Stray,
    TooLong,
    Word(Word),
    Gone,
}

/// A running agent. Dropping it ends the agent and everything that it started.
pub struct Talk {
    orders: Sender<In>,
    keeper: i32,
}

impl Talk {
    /// Returns at once; the first event says whether it is ready.
    pub fn start(launch: &Launch) -> Result<(Self, Receiver<Event>), Trouble> {
        let state = xdg("XDG_STATE_HOME", ".local/state").join("sysman/talks");
        Self::start_in(launch, &state, PATIENCE)
    }

    pub(super) fn start_in(
        launch: &Launch,
        state: &Path,
        patience: Patience,
    ) -> Result<(Self, Receiver<Event>), Trouble> {
        let failed = |e: io::Error| Trouble::NotStarted(e.to_string());
        let held = limit::held();
        let place = Place::make(state, launch.settings.as_ref()).map_err(failed)?;
        let kept = keep::start(&job(launch, &place, &held)).map_err(|e| {
            place.clear();
            failed(e)
        })?;
        let keeper = kept.keeper.id() as i32;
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
        let session = Session {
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
            stray: 0,
        };
        thread::spawn(move || session.run((child, control), &place, &inbox, &credits, &said));
        Ok((Self { orders, keeper }, outbox))
    }

    /// Waits its turn while the agent still works on the one before.
    pub fn say(&self, message: Message) {
        self.order(Order::Say(message));
    }

    /// An answer to a question that is no longer open does nothing.
    pub fn answer(&self, ask: u64, answer: Answer) {
        self.order(Order::Answer(ask, answer));
    }

    /// Stops what it does now. Open questions are closed as not allowed.
    pub fn stop(&self) {
        self.order(Order::Stop);
    }

    /// `None` once it has ended.
    pub fn usage(&self) -> Option<Use> {
        tree::usage(self.keeper)
    }

    #[cfg(test)]
    pub(super) fn keeper(&self) -> i32 {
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

/// The folder of one talk. The agent writes only in `work`, so it cannot change the settings beside it.
struct Place {
    folder: PathBuf,
    work: PathBuf,
    settings: Option<PathBuf>,
}

impl Place {
    fn make(state: &Path, settings: Option<&(String, String)>) -> io::Result<Self> {
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
        let folder = state.join(format!("{}-{}", now.as_nanos(), std::process::id()));
        let work = folder.join("work");
        fs::create_dir_all(&work)?;
        let settings = settings
            .map(|(name, text)| {
                let file = folder.join(name);
                fs::write(&file, text).map(|()| file)
            })
            .transpose()?;
        Ok(Self { folder, work, settings })
    }

    /// Keeps what the agent wrote there for the user.
    fn clear(&self) {
        if let Some(file) = &self.settings {
            fs::remove_file(file).ok();
        }
        fs::remove_dir(&self.work).ok();
        fs::remove_dir(&self.folder).ok();
    }
}

fn job(launch: &Launch, place: &Place, held: &Held) -> Job {
    let hold = held.stops(Power::WriteFiles);
    let mut env = launch.env.clone();
    if hold {
        env.extend(launch.env_held.clone());
    }
    // Held, an agent could not make them itself.
    for folder in launch
        .own
        .iter()
        .filter(|own| own.extension().is_none() && !own.exists())
    {
        fs::create_dir_all(folder).ok();
    }
    let settings = place.settings.as_deref().unwrap_or(Path::new("")).to_string_lossy();
    let temporary = [
        std::env::temp_dir(),
        "/tmp".into(),
        "/var/tmp".into(),
        "/dev/shm".into(),
    ];
    let mut writable = limit::narrow(
        launch.own.iter().cloned().chain(temporary),
        &std::env::home_dir().unwrap_or_default(),
    );
    writable.push(place.work.clone());
    Job {
        program: launch.program.clone(),
        args: launch.args.iter().map(|arg| arg.replace(SETTINGS, &settings)).collect(),
        env,
        folder: place.work.clone(),
        writable,
        hold,
    }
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
            match serde_json::from_slice::<Value>(&line) {
                Ok(value) if value.is_object() => In::Line(value, line.len()),
                _ => In::Stray,
            }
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

fn read_errors(mut stderr: File) -> Vec<u8> {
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
    allow: String,
    refuse: Option<String>,
}

struct Session {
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
    queue: VecDeque<Message>,
    steps: HashMap<String, Fields>,
    asks: Vec<Asked>,
    next_ask: u64,
    paragraph: u64,
    message: Option<String>,
    /// Bytes since the last message to it, all of them and those passed on.
    received: usize,
    retained: usize,
    stray: usize,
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
        let mut over = None;
        let ended = self.talk(inbox, credits, &mut over);
        let Self { out, events, .. } = self;
        drop((out, control));
        keeper.wait().ok();
        place.clear();
        let trouble = match (ended, over) {
            (Ok(()), _) => None,
            (Err(Trouble::Crashed { .. }), over) => {
                let (code, signal) = over.unwrap_or_default();
                Some(Trouble::Crashed {
                    code,
                    signal,
                    said: last_words(&said.recv_timeout(LAST_WORDS_TAKE).unwrap_or_default()),
                })
            }
            (Err(trouble), _) => Some(trouble),
        };
        events.send(Event::Ended(trouble)).ok();
    }

    fn talk(
        &mut self,
        inbox: &Receiver<In>,
        credits: &Receiver<()>,
        over: &mut Option<(Option<i32>, Option<i32>)>,
    ) -> Going {
        self.request(
            "initialize",
            json!({
                "protocolVersion": PROTOCOL,
                "clientCapabilities": {},
                "clientInfo": { "name": "sysman", "title": "sysman", "version": env!("CARGO_PKG_VERSION") },
            }),
            self.patience.start,
        );
        loop {
            let message = match self.deadline {
                Some(at) => inbox.recv_timeout(at.saturating_duration_since(Instant::now())),
                None => inbox.recv().map_err(|_| RecvTimeoutError::Disconnected),
            };
            match message {
                Ok(In::Order(Order::End)) | Err(RecvTimeoutError::Disconnected) => return Ok(()),
                Ok(In::Order(order)) => self.order(order),
                Ok(In::Line(line, bytes)) => {
                    credits.recv().ok();
                    self.received += bytes;
                    if self.received > TURN_BYTES {
                        return Err(Trouble::TooMuch);
                    }
                    self.line(&line)?;
                    if self.retained > TURN_KEPT_BYTES {
                        return Err(Trouble::TooMuch);
                    }
                }
                Ok(In::Stray) => {
                    credits.recv().ok();
                    self.stray += 1;
                    if self.stray > STRAY_LINES {
                        return Err(Trouble::Garbled);
                    }
                }
                Ok(In::TooLong) => return Err(Trouble::TooMuch),
                Ok(In::Word(Word::Up)) => {}
                Ok(In::Word(Word::NotStarted(why))) => return Err(Trouble::NotStarted(why)),
                Ok(In::Word(Word::Over(code, signal))) => *over = Some((code, signal)),
                Ok(In::Gone) => {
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
            Order::Say(message) => {
                self.queue.push_back(message);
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
            Order::Stop => {
                self.queue.clear();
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

    fn next(&mut self) {
        if self.phase != Phase::Idle {
            return;
        }
        let Some(message) = self.queue.pop_front() else {
            return;
        };
        self.phase = Phase::Working;
        (self.received, self.retained, self.stray) = (0, 0, 0);
        self.steps.retain(|_, fields| !fields.finished());
        self.paragraph += 1;
        self.message = None;
        self.request(
            "session/prompt",
            json!({
                "sessionId": self.session,
                "prompt": [{ "type": "text", "text": message.as_str() }],
            }),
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
            (Some("$/cancel_request"), None) => self.withdrawn(params),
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
                let version = result?.get("protocolVersion").and_then(Value::as_u64).unwrap_or(0);
                if version != PROTOCOL {
                    return Err(Trouble::OtherVersion(version));
                }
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
                if let Some(step) = self.step(update) {
                    self.paragraph += 1;
                    self.message = None;
                    self.tell(Event::Step(step));
                }
            }
            "current_mode_update" => return self.stays(update["currentModeId"].as_str()),
            "config_option_update" => {
                let options = update["configOptions"].as_array().map_or(&[][..], Vec::as_slice);
                let mode = options.iter().find(|o| o["id"] == "mode" && o["category"] == "mode");
                return self.stays(mode.and_then(|o| o["currentValue"].as_str()));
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

    fn step(&mut self, update: &Value) -> Option<Step> {
        let id = update["toolCallId"].as_str()?;
        let fields = self.steps.entry(id.to_owned()).or_default();
        fields.update(update);
        let step = fields.step(id);
        self.retained += step.bytes();
        Some(step)
    }

    fn permission(&mut self, reply_to: &Value, params: &Value) {
        if self.session.is_empty() || params["sessionId"] != *self.session {
            return self.refuse(reply_to, WRONG_PARAMETERS, "Unknown session");
        }
        let working = matches!(self.phase, Phase::Working | Phase::Idle);
        let step = self
            .step(&params["toolCall"])
            .filter(|_| working && self.asks.len() < ASKS);
        let Some(mut step) = step else {
            return self.outcome(reply_to, None);
        };
        if step.kind == Kind::Run && step.command.is_none() && step.input.is_none() {
            step.command = Some(step.title.clone());
        }
        let options = params["options"].as_array().map_or(&[][..], Vec::as_slice);
        let once = |kind: &str| {
            let id = options.iter().find(|o| o["kind"] == kind)?["optionId"].as_str()?;
            let same = options.iter().filter(|o| o["optionId"] == id).count();
            (same == 1).then(|| id.to_owned())
        };
        let refuse = once("reject_once");
        let changes_mode = self.steps.get(&step.id).is_some_and(Fields::changes_mode);
        let Some(allow) = once("allow_once").filter(|_| !changes_mode) else {
            self.outcome(reply_to, refuse);
            return self.tell(Event::RefusedForGood(step));
        };
        let id = self.next_ask;
        self.next_ask += 1;
        self.asks.push(Asked {
            id,
            reply_to: reply_to.clone(),
            allow,
            refuse,
        });
        self.tell(Event::Ask(Ask { id, step }));
        self.heard();
    }

    fn withdrawn(&mut self, params: &Value) {
        if let Some(at) = self.asks.iter().position(|a| a.reply_to == params["requestId"]) {
            let ask = self.asks.remove(at);
            self.outcome(&ask.reply_to, None);
            self.tell(Event::Closed(ask.id));
            self.heard();
        }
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
