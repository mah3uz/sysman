mod terminal;
#[cfg(test)]
mod tests;

use std::cell::Cell;
use std::fs::{self, DirBuilder};
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::os::unix::process::CommandExt;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::process::Child;
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use rustix::process::{Pid, Signal, kill_process};
use serde_json::{Value, json};
use sysman_config::xdg;

use super::find::{self, Launch};
use super::keep::Job;
use super::setup::held::{self, Ended};
use super::setup::{self, Halt};
use super::step::quoted;
use super::talk::{self, LOGIN_NEEDED, Place};
use super::tree;
use crate::folder;
use terminal::{Desk, MARK, Seen};

const ASK: Duration = Duration::from_secs(15);
const LIMIT: Duration = Duration::from_secs(600);
const TICK: Duration = Duration::from_millis(50);
/// A terminal that shows its command at all does so by then.
const APPEARS: Duration = Duration::from_secs(10);
const LOOKS_EVERY: Duration = Duration::from_secs(1);
/// Nobody has signed in by then, so the first answer is how it was before.
const FIRST_ASK: Duration = Duration::from_secs(3);
const ASKS_EVERY: Duration = Duration::from_secs(5);
/// Its end is seen, so asking only finds a login while it stays open.
const ASKS_EVERY_WHILE_SEEN: Duration = Duration::from_secs(10);
const GENTLY: Duration = Duration::from_secs(2);
const AT_MOST: Duration = Duration::from_secs(4);
const CANCELLED: i64 = -32800;
const ADDRESS: &str = "address";
const ADDRESS_BYTES: usize = 8 << 10;
const BROWSER: &str = "sysman-browser";
/// The assistant is held, and a browser that it started itself would be too, and would end with it.
const HAND_OVER: &str = r#"#!/bin/sh
printf '%s' "$1" > "$TMPDIR/address.new" && mv "$TMPDIR/address.new" "$TMPDIR/address"
"#;

/// What the assistant itself says, as a conversation would find it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    SignedIn,
    SignedOut,
    /// It works without an account.
    NotNeeded,
    /// It did not say. This does not mean that the user is not signed in.
    Unknown,
}

/// What [`start`] opens, with the words that tell the user before.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Way {
    Terminal(&'static str),
    Browser(&'static str),
    Nothing,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// A conversation finds the login.
    Done,
    /// The sign-in is over, and the assistant does not say whether it went well.
    Unsure,
    Stopped,
    Failed(Problem),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Problem {
    /// It is not connected, or can't be used here.
    Setup(setup::Problem),
    /// Another sign-in is open in this program.
    Busy(&'static str),
    NoWay,
    /// There is no terminal program here, or none that opened. With the command for the user to run.
    NoTerminal(&'static str, String),
    /// The same for a browser.
    NoBrowser(&'static str, String),
    /// It ended, and the user is not signed in.
    NotSignedIn(&'static str),
    /// It says that it went well, but a conversation does not find the login.
    NotFound(&'static str),
    TooLong(&'static str),
    DidNotWork(&'static str),
}

impl Problem {
    pub fn text(&self) -> String {
        match self {
            Self::Setup(problem) => problem.text(),
            Self::Busy(name) => format!("The sign-in to {name} is still open. Finish or stop it first."),
            Self::NoWay => {
                "sysman can't open a sign-in for this assistant. Start it in a terminal and sign in there.".into()
            }
            Self::NoTerminal(name, _) => format!(
                "sysman found no terminal program that it could open. Run this command in a terminal to sign in to \
                 {name}, then check again."
            ),
            Self::NoBrowser(name, _) => format!(
                "sysman could not open a browser. Run this command in a terminal to sign in to {name}, then check again."
            ),
            Self::NotSignedIn(name) => format!("The sign-in ended, and {name} does not know you yet. Try again."),
            Self::NotFound(name) => format!(
                "You signed in, but {name} does not find that inside sysman. It may keep logins in the key ring, which \
                 a conversation in sysman can't open. Set {name} to keep them in a file, then sign in again."
            ),
            Self::TooLong(name) => format!(
                "The sign-in to {name} was not finished within 10 minutes. If it still is open, finish it and check \
                 again, or start it once more."
            ),
            Self::DidNotWork(name) => {
                format!("The sign-in of {name} did not work. Check the connection to the internet, then try again.")
            }
        }
    }

    /// For the user to copy.
    pub fn command(&self) -> Option<&str> {
        match self {
            Self::NoTerminal(_, command) | Self::NoBrowser(_, command) => Some(command),
            _ => None,
        }
    }
}

#[derive(Default)]
struct Going {
    outcome: Option<Outcome>,
    stop: bool,
}

struct Shared {
    name: &'static str,
    going: Mutex<Going>,
    changed: Condvar,
}

/// A sign-in that is open or over. Clones are the same one; dropping them all does not stop it.
#[derive(Clone)]
pub struct SignIn(Arc<Shared>);

impl SignIn {
    fn new(name: &'static str, outcome: Option<Outcome>) -> Self {
        Self(Arc::new(Shared {
            name,
            going: Mutex::new(Going { outcome, stop: false }),
            changed: Condvar::new(),
        }))
    }

    #[cfg(any(test, debug_assertions, feature = "test-support"))]
    pub fn made_up(name: &'static str, outcome: Option<Outcome>) -> Self {
        Self::new(name, outcome)
    }

    pub fn name(&self) -> &'static str {
        self.0.name
    }

    /// `None` while it is open.
    pub fn outcome(&self) -> Option<Outcome> {
        self.0.going.lock().unwrap().outcome.clone()
    }

    /// Returns at once; an outcome follows.
    pub fn stop(&self) {
        self.0.going.lock().unwrap().stop = true;
        self.0.changed.notify_all();
    }

    fn is_stopped(&self) -> bool {
        self.0.going.lock().unwrap().stop
    }

    fn sleep(&self, time: Duration) {
        let going = self.0.going.lock().unwrap();
        drop(self.0.changed.wait_timeout_while(going, time, |g| !g.stop).unwrap());
    }

    fn end(&self, outcome: Outcome) {
        self.0.going.lock().unwrap().outcome = Some(outcome);
        self.0.changed.notify_all();
    }

    pub fn wait(&self) -> Outcome {
        let going = self.0.going.lock().unwrap();
        let going = self.0.changed.wait_while(going, |g| g.outcome.is_none()).unwrap();
        going.outcome.clone().unwrap_or(Outcome::Stopped)
    }
}

struct Known {
    name: &'static str,
    way: Way,
    opens: Opens,
    asks: Asks,
    /// Where the user's own program is named, and what makes the connector pass words on to the program.
    program: Option<(&'static str, &'static str)>,
    /// For the terminal, or for the user to copy.
    command: &'static [&'static str],
    /// The names that decide where the login goes.
    folders: &'static [&'static str],
}

type Variables = &'static [(&'static str, &'static str)];

enum Opens {
    Terminal(Variables),
    /// By this method of `authenticate`.
    Browser(&'static str, Variables),
}

/// None of these opens a conversation.
enum Asks {
    /// By `auth/status`, else by its own command, which says this without a login. Its exit code also stands for failures.
    Status(Option<(&'static [&'static str], &'static str)>),
    /// By a command that lists the accounts. It works without one.
    Accounts(&'static [&'static str]),
    /// By the provider that its user chose.
    Provider,
}

static KNOWN: &[Known] = &[
    Known {
        name: "Claude",
        way: Way::Terminal(
            "A terminal opens with Claude's own sign-in. It asks which kind of account you have and opens your \
             browser for it. If the browser shows a code, paste it into the terminal. Close the terminal when you are \
             done.",
        ),
        opens: Opens::Terminal(&[]),
        asks: Asks::Status(Some((&["auth", "status"], r#""authMethod":"none""#))),
        program: Some(("CLAUDE_CODE_EXECUTABLE", "--cli")),
        command: &["/login"],
        folders: &["CLAUDE_CONFIG_DIR"],
    },
    Known {
        name: "Codex",
        way: Way::Browser(
            "Your browser opens the sign-in page of ChatGPT. OpenAI asks for your account there, and sysman does not \
             see it.",
        ),
        opens: Opens::Browser("chat-gpt", &[]),
        asks: Asks::Status(Some((&["login", "status"], "Notloggedin"))),
        program: Some(("CODEX_PATH", "cli")),
        command: &["login", "--device-auth"],
        folders: &["CODEX_HOME"],
    },
    Known {
        name: "Gemini",
        way: Way::Browser(
            "Your browser opens the sign-in page of Google, and sysman does not see your account. Gemini takes \
             accounts of companies and schools; for private ones Google has Antigravity.",
        ),
        // It opens no browser where it believes that there is no screen; this name says so and leads to none.
        opens: Opens::Browser("oauth-personal", &[("MIR_SOCKET", "none")]),
        asks: Asks::Status(None),
        program: None,
        command: &[],
        folders: &["GEMINI_CLI_HOME"],
    },
    Known {
        name: "OpenCode",
        way: Way::Terminal(
            "A terminal opens with OpenCode's own sign-in. It asks which provider you use, then for its key or for \
             your account in the browser. OpenCode also works without one, with its free models.",
        ),
        opens: Opens::Terminal(&[]),
        asks: Asks::Accounts(&["auth", "list", "--format", "json", "--standalone"]),
        program: None,
        // Otherwise it starts a service that stays.
        command: &["auth", "login", "--standalone"],
        folders: &["XDG_CONFIG_HOME", "XDG_DATA_HOME", "XDG_STATE_HOME", "XDG_CACHE_HOME"],
    },
    Known {
        name: "goose",
        way: Way::Terminal(
            "A terminal opens with goose's own setup. It asks which provider and model you use, and for the key. goose \
             keeps the key in a file that only you can read, where a conversation in sysman finds it.",
        ),
        // A conversation can't open the key ring.
        opens: Opens::Terminal(&[("GOOSE_DISABLE_KEYRING", "1")]),
        asks: Asks::Provider,
        program: None,
        command: &["configure"],
        folders: &["XDG_CONFIG_HOME", "XDG_DATA_HOME", "XDG_STATE_HOME"],
    },
];

fn known(name: &str) -> Option<&'static Known> {
    KNOWN.iter().find(|known| known.name == name)
}

/// Whether the assistant knows its user. Blocks for some seconds, opens no conversation and costs nothing.
pub fn state(name: &str) -> State {
    Ground::real().state(name)
}

pub fn way(name: &str) -> Way {
    known(name).map_or(Way::Nothing, |known| known.way)
}

/// Opens the assistant's own sign-in, one at a time. The one that is open already if it is the same.
pub fn start(name: &str) -> Result<SignIn, Problem> {
    Ground::real().start(name, &NOW)
}

/// The one that is open in this program, in whichever window it was started.
pub fn running() -> Option<SignIn> {
    NOW.lock().unwrap().clone().filter(|open| open.outcome().is_none())
}

static NOW: Mutex<Option<SignIn>> = Mutex::new(None);

struct Ground {
    /// For what lasts as long as one question or sign-in.
    folder: PathBuf,
    launch: Box<dyn Fn(&str) -> Result<Launch, setup::Problem> + Send>,
    desk: Desk,
    limit: Duration,
}

type GoesOn<'a> = &'a dyn Fn() -> Result<(), Halt>;

/// What stays after a sign-in in a terminal: the lock on its folder, and the command if it is still open.
#[derive(Default)]
struct Left {
    in_use: Option<fs::File>,
    seen: Option<Seen>,
}

impl Ground {
    #[cfg(not(any(test, feature = "test-support")))]
    fn real() -> Self {
        Self {
            folder: xdg("XDG_STATE_HOME", ".local/state").join("sysman/sign-in"),
            launch: Box::new(launch),
            desk: Desk {
                vars: std::env::vars_os().collect(),
                folders: find::usual(),
                config: xdg("XDG_CONFIG_HOME", ".config"),
            },
            limit: LIMIT,
        }
    }

    /// No test finds a terminal, a browser or an assistant of the user.
    #[cfg(any(test, feature = "test-support"))]
    fn real() -> Self {
        Self {
            folder: "/nonexistent".into(),
            launch: Box::new(|_| Err(setup::Problem::NotOffered)),
            desk: Desk {
                vars: [].into(),
                folders: vec![],
                config: "/nonexistent".into(),
            },
            limit: LIMIT,
        }
    }

    fn state(&self, name: &str) -> State {
        let Some((known, launch)) = known(name).zip((self.launch)(name).ok()) else {
            return State::Unknown;
        };
        let Ok(_in_use) = launch.in_use.as_deref().map(setup::hold).transpose() else {
            return State::Unknown;
        };
        self.ask(known, &launch, &|| Ok(()))
    }

    /// In the very environment of a conversation, so that a login only counts if a conversation finds it.
    fn ask(&self, known: &Known, launch: &Launch, go_on: GoesOn) -> State {
        let Ok(place) = Place::make(&self.folder, launch.settings.as_ref()) else {
            return State::Unknown;
        };
        let mut job = talk::job(launch, &place);
        let state = match known.asks {
            Asks::Status(command) => ask_status(&job, go_on).unwrap_or_else(|| {
                command.map_or(State::Unknown, |(words, without)| {
                    (job.program, job.args) = words_of(known, launch, words);
                    ask_command(&job, without, go_on)
                })
            }),
            Asks::Accounts(words) => {
                (job.program, job.args) = words_of(known, launch, words);
                ask_accounts(&job, go_on)
            }
            Asks::Provider => ask_provider(&job, go_on),
        };
        fs::remove_dir_all(&place.folder).ok();
        state
    }

    fn start(self, name: &str, now: &Mutex<Option<SignIn>>) -> Result<SignIn, Problem> {
        let known = known(name).ok_or(Problem::NoWay)?;
        let mut now = now.lock().unwrap();
        if let Some(open) = now.as_ref().filter(|open| open.outcome().is_none()) {
            return if open.name() == known.name {
                Ok(open.clone())
            } else {
                Err(Problem::Busy(open.name()))
            };
        }
        let open = SignIn::new(known.name, None);
        *now = Some(open.clone());
        let ours = open.clone();
        thread::spawn(move || {
            let mut left = Left::default();
            let went = catch_unwind(AssertUnwindSafe(|| self.open(known, &ours, &mut left)));
            ours.end(went.unwrap_or_else(|_| Outcome::Failed(Problem::DidNotWork(known.name))));
            if let Some(seen) = left.seen.filter(|_| left.in_use.is_some()) {
                seen.is_over(None);
            }
        });
        Ok(open)
    }

    fn open(&self, known: &Known, open: &SignIn, left: &mut Left) -> Outcome {
        let launch = match (self.launch)(known.name) {
            Ok(launch) => launch,
            Err(problem) => return Outcome::Failed(Problem::Setup(problem)),
        };
        match launch.in_use.as_deref().map(setup::hold).transpose() {
            Ok(in_use) => left.in_use = in_use,
            Err(_) => return Outcome::Failed(Problem::Setup(setup::Problem::Busy)),
        }
        match known.opens {
            Opens::Terminal(variables) => self.in_terminal(known, &launch, variables, open, &mut left.seen),
            Opens::Browser(method, variables) => self.in_browser(known, &launch, (method, variables), open),
        }
    }

    fn in_browser(&self, known: &Known, launch: &Launch, how: (&str, Variables), open: &SignIn) -> Outcome {
        let (method, variables) = how;
        let failed = |problem: fn(&'static str) -> Problem| Outcome::Failed(problem(known.name));
        let without = || Outcome::Failed(Problem::NoBrowser(known.name, self.to_copy(known, launch, &[])));
        let opener = find::place("xdg-open", &self.desk.folders).filter(|_| self.desk.has_screen());
        let Some(opener) = opener else {
            return without();
        };
        let Ok(place) = Place::make(&self.folder, launch.settings.as_ref()) else {
            return failed(Problem::DidNotWork);
        };
        let mut job = talk::job(launch, &place);
        job.env.extend(owned(variables));
        if hand_over(&place, &mut job).is_err() {
            fs::remove_dir_all(&place.folder).ok();
            return failed(Problem::DidNotWork);
        }
        // `Some(None)` when it went well, else its number for what went wrong.
        let mut reply = None;
        let hear = |line: &[u8], out: &mut fs::File| {
            let line: Value = serde_json::from_slice(line).unwrap_or_default();
            if line.get("method").is_some() {
                return false;
            }
            if line["id"] == 0 && line["result"].is_object() {
                let params = json!({ "methodId": method });
                return writeln!(out, "{}", request(1, "authenticate", params)).is_err();
            }
            if line["id"] == 1 {
                let well = line.get("error").is_none_or(Value::is_null);
                reply = Some((!well).then(|| line["error"]["code"].as_i64().unwrap_or(0)));
            }
            line["id"] == 0 || line["id"] == 1
        };
        let no_browser = Cell::new(false);
        let stopping = Cell::new(None::<Instant>);
        let go_on = || {
            if open.is_stopped() && stopping.get().is_none() {
                stopping.set(Some(Instant::now()));
            }
            if no_browser.get() || stopping.get().is_some_and(|since| since.elapsed() > GENTLY) {
                return Err(Halt::Stopped);
            }
            Ok(())
        };
        let mut browser = None::<Child>;
        let mut cancelled = false;
        let meanwhile = |out: &mut fs::File| {
            if stopping.get().is_some() {
                if !std::mem::replace(&mut cancelled, true) {
                    let params = json!({ "requestId": 1 });
                    let cancel = json!({ "jsonrpc": "2.0", "method": "$/cancel_request", "params": params });
                    writeln!(out, "{cancel}").ok();
                }
            } else if let Some(child) = &mut browser {
                no_browser.set(matches!(child.try_wait(), Ok(Some(status)) if !status.success()));
            } else if let Some(address) = address(&place) {
                browser = self.desk.command(&opener).arg(address).process_group(0).spawn().ok();
                no_browser.set(browser.is_none());
            }
        };
        let ended = held::run(&job, Some(&hello()), hear, self.limit, go_on, meanwhile);
        browser.map(|mut child| thread::spawn(move || child.wait()));
        fs::remove_dir_all(&place.folder).ok();
        match (reply, ended) {
            (Some(None), _) => match self.ask(known, launch, &|| Ok(())) {
                State::SignedOut => failed(Problem::NotFound),
                _ => Outcome::Done,
            },
            (Some(Some(CANCELLED)), _) => Outcome::Stopped,
            _ if open.is_stopped() => Outcome::Stopped,
            _ if no_browser.get() => without(),
            (Some(Some(LOGIN_NEEDED)), _) => failed(Problem::NotSignedIn),
            (_, Ok(Ended { late: true, .. })) => failed(Problem::TooLong),
            _ => failed(Problem::DidNotWork),
        }
    }

    fn in_terminal(
        &self,
        known: &Known,
        launch: &Launch,
        variables: Variables,
        open: &SignIn,
        seen: &mut Option<Seen>,
    ) -> Outcome {
        let without = || Outcome::Failed(Problem::NoTerminal(known.name, self.to_copy(known, launch, variables)));
        // Always the same and empty, so that an assistant that asks whether to trust it asks once.
        let folder = self.folder.join("terminal");
        let made = DirBuilder::new().recursive(true).mode(0o700).create(&folder);
        if !self.desk.has_screen() || made.is_err() {
            return without();
        }
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
        let mark = format!("{}-{}", now.as_nanos(), std::process::id());
        let command = self.in_env(known, launch, variables, &mark);
        let mut terminals = self.desk.terminals().into_iter();
        let mut next = || {
            terminals.find_map(|words| {
                let mut terminal = self.desk.command(Path::new(&words[0]));
                terminal.args(&words[1..]).args(&command);
                terminal.current_dir(&folder).process_group(0).spawn().ok()
            })
        };
        let Some(mut terminal) = next() else {
            return without();
        };
        let ask = || {
            let go_on = || if open.is_stopped() { Err(Halt::Stopped) } else { Ok(()) };
            self.ask(known, launch, &go_on)
        };
        let start = Instant::now();
        let mut ask_at = start + FIRST_ASK;
        let mut before = None;
        let outcome = loop {
            if seen.is_none() {
                *seen = Seen::find(&mark);
            }
            if open.is_stopped() {
                end_all(&mark, seen, &mut terminal);
                break Outcome::Stopped;
            }
            if let Some(command) = seen {
                if command.is_over(Some(Duration::ZERO)) {
                    break match ask() {
                        _ if open.is_stopped() => Outcome::Stopped,
                        State::SignedIn => Outcome::Done,
                        State::SignedOut | State::NotNeeded => Outcome::Failed(Problem::NotSignedIn(known.name)),
                        State::Unknown => Outcome::Unsure,
                    };
                }
            } else if matches!(terminal.try_wait(), Ok(Some(status)) if !status.success()) {
                match next() {
                    Some(other) => terminal = other,
                    None => break without(),
                }
            }
            if start.elapsed() > self.limit {
                break Outcome::Failed(Problem::TooLong(known.name));
            }
            if Instant::now() > ask_at {
                let state = ask();
                let is_new = before.is_some_and(|before| before != State::SignedIn);
                if state == State::SignedIn && (is_new || seen.is_none()) {
                    break Outcome::Done;
                }
                before.get_or_insert(state);
                ask_at = Instant::now()
                    + if seen.is_some() {
                        ASKS_EVERY_WHILE_SEEN
                    } else {
                        ASKS_EVERY
                    };
            }
            let looks_often = seen.is_some() || start.elapsed() < APPEARS;
            open.sleep(if looks_often { TICK } else { LOOKS_EVERY });
        };
        thread::spawn(move || terminal.wait());
        outcome
    }

    /// Many terminals run it in the environment of another process, so what decides where the login goes is named here.
    fn in_env(&self, known: &Known, launch: &Launch, variables: Variables, mark: &str) -> Vec<String> {
        let mut words = vec!["/usr/bin/env".to_owned()];
        let unset = known.folders.iter().filter(|name| self.desk.var(name).is_none());
        words.extend(unset.flat_map(|name| ["-u".to_owned(), (*name).to_owned()]));
        words.extend(self.set(&["HOME"]).chain(self.set(known.folders)));
        words.extend(launch.env.get("PATH").map(|path| format!("PATH={path}")));
        words.extend(owned(variables).map(|(name, value)| format!("{name}={value}")));
        words.push(format!("{MARK}={mark}"));
        let (program, args) = words_of(known, launch, known.command);
        words.push(program.to_string_lossy().into_owned());
        words.extend(args);
        words
    }

    fn set(&self, names: &[&str]) -> impl Iterator<Item = String> {
        names
            .iter()
            .filter_map(|name| Some(format!("{name}={}", self.desk.var(name)?)))
    }

    fn to_copy(&self, known: &Known, launch: &Launch, variables: Variables) -> String {
        let (program, args) = words_of(known, launch, known.command);
        let assigned = self
            .set(known.folders)
            .chain(owned(variables).map(|(name, value)| format!("{name}={value}")));
        let assigned = assigned.filter_map(|text| {
            let (name, value) = text.split_once('=')?;
            Some(format!("{name}={}", quoted(value)))
        });
        let words = [program.to_string_lossy().into_owned()].into_iter().chain(args);
        assigned
            .chain(words.map(|word| quoted(&word)))
            .collect::<Vec<_>>()
            .join(" ")
    }
}

fn owned(variables: Variables) -> impl Iterator<Item = (String, String)> {
    variables
        .iter()
        .map(|&(name, value)| (name.to_owned(), value.to_owned()))
}

#[cfg_attr(any(test, feature = "test-support"), allow(dead_code))]
fn launch(name: &str) -> Result<Launch, setup::Problem> {
    let name = known(name).ok_or(setup::Problem::NotOffered)?.name;
    let agent = find::find_one(name).ok_or(setup::Problem::NotInstalled(name))?;
    agent.hosting.map_err(|missing| setup::problem(name, missing))
}

/// The assistant's own program with these words: the user's, or through the connector the one that came with it.
fn words_of(known: &Known, launch: &Launch, words: &[&str]) -> (PathBuf, Vec<String>) {
    let words = words.iter().map(|&word| word.to_owned());
    let Some((variable, passes_on)) = known.program else {
        return (launch.program.clone(), words.collect());
    };
    match launch.env.get(variable) {
        Some(own) => (own.into(), words.collect()),
        None => {
            let args = launch.args.iter().cloned().chain([passes_on.to_owned()]);
            (launch.program.clone(), args.chain(words).collect())
        }
    }
}

/// `None` where it can't be asked in this way.
fn ask_status(job: &Job, go_on: GoesOn) -> Option<State> {
    let mut can = true;
    let mut state = State::Unknown;
    let hear = |line: &[u8], out: &mut fs::File| {
        let line: Value = serde_json::from_slice(line).unwrap_or_default();
        let method = line["method"].as_str();
        if method.is_none() && line["id"] == 0 {
            can = line["result"]["agentCapabilities"]["auth"]["status"].is_object();
            return !can || writeln!(out, "{}", request(1, "auth/status", json!({}))).is_err();
        }
        let said = match method {
            None if line["id"] == 1 => &line["result"]["state"],
            Some("auth/status_update") => &line["params"]["state"],
            _ => return false,
        };
        state = match said.as_str() {
            Some("authenticated") => State::SignedIn,
            Some("unauthenticated") => State::SignedOut,
            Some("not_required") => State::NotNeeded,
            _ => State::Unknown,
        };
        // While it is still looking it says that it does not know, and later more by itself.
        said != "unknown"
    };
    held::run(job, Some(&hello()), hear, ASK, go_on, |_| {}).ok()?;
    can.then_some(state)
}

fn ask_command(job: &Job, without: &str, go_on: GoesOn) -> State {
    let says = |text: &[u8]| {
        let text: String = String::from_utf8_lossy(text).split_whitespace().collect();
        text.contains(without)
    };
    let mut signed_out = false;
    let hear = |line: &[u8], _: &mut fs::File| {
        signed_out |= says(line);
        false
    };
    match held::run(job, None, hear, ASK, go_on, |_| {}) {
        Ok(ended) if ended.well => State::SignedIn,
        Ok(ended) if signed_out || says(ended.said.as_bytes()) => State::SignedOut,
        _ => State::Unknown,
    }
}

fn ask_accounts(job: &Job, go_on: GoesOn) -> State {
    let mut said = vec![];
    let hear = |line: &[u8], _: &mut fs::File| {
        said.extend_from_slice(line);
        false
    };
    let ended = held::run(job, None, hear, ASK, go_on, |_| {});
    if !ended.is_ok_and(|ended| ended.well) {
        return State::Unknown;
    }
    match serde_json::from_slice::<Vec<Value>>(&said) {
        Ok(accounts) if accounts.is_empty() => State::NotNeeded,
        Ok(_) => State::SignedIn,
        Err(_) => State::Unknown,
    }
}

/// Without a provider it can't answer anybody. With one that is not complete, only a conversation tells.
fn ask_provider(job: &Job, go_on: GoesOn) -> State {
    let mut state = State::Unknown;
    let hear = |line: &[u8], out: &mut fs::File| {
        let line: Value = serde_json::from_slice(line).unwrap_or_default();
        let result = &line["result"];
        let next = match line["id"].as_u64() {
            _ if line.get("method").is_some() => return false,
            Some(0) if result.is_object() => request(1, "_goose/unstable/defaults/read", json!({})),
            Some(1) if result["providerId"].is_string() => {
                let params = json!({ "providerIds": [result["providerId"]] });
                request(2, "_goose/unstable/providers/config/status", params)
            }
            Some(1) if result.get("providerId").is_some_and(Value::is_null) => {
                state = State::SignedOut;
                return true;
            }
            Some(2) if result["statuses"][0]["isConfigured"] == true => {
                state = State::SignedIn;
                return true;
            }
            id => return id.is_some(),
        };
        writeln!(out, "{next}").is_err()
    };
    held::run(job, Some(&hello()), hear, ASK, go_on, |_| {}).ok();
    state
}

fn request(id: u64, method: &str, params: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params })
}

fn hello() -> Value {
    request(0, "initialize", talk::hello())
}

/// Leads the assistant to a program that leaves the address of the page for sysman, which then opens it.
fn hand_over(place: &Place, job: &mut Job) -> std::io::Result<()> {
    let folder = place.folder.join("browser");
    fs::create_dir(&folder)?;
    for name in [BROWSER, "xdg-open"] {
        let file = folder.join(name);
        fs::write(&file, HAND_OVER)?;
        fs::set_permissions(&file, fs::Permissions::from_mode(0o700))?;
    }
    let path = job.env.get("PATH").map_or("/usr/bin:/bin", String::as_str);
    let path = format!("{}:{path}", folder.display());
    job.env.insert("PATH".into(), path);
    job.env.insert("BROWSER".into(), BROWSER.into());
    Ok(())
}

fn address(place: &Place) -> Option<String> {
    let bytes = folder::bytes_of(&place.temporary.join(ADDRESS), ADDRESS, "", ADDRESS_BYTES).ok()?;
    let address = String::from_utf8(bytes).ok()?;
    let is_page = address.starts_with("https://") && address.chars().all(|c| c.is_ascii_graphic());
    is_page.then_some(address)
}

fn end_all(mark: &str, seen: &mut Option<Seen>, terminal: &mut Child) {
    let start = Instant::now();
    while start.elapsed() < AT_MOST {
        let signal = if start.elapsed() < GENTLY {
            Signal::TERM
        } else {
            Signal::KILL
        };
        if seen.is_none() {
            *seen = Seen::find(mark);
        }
        let over = seen.as_ref().is_some_and(|command| {
            command.end(mark, signal);
            command.is_over(Some(TICK))
        });
        let is_open = matches!(terminal.try_wait(), Ok(None));
        if over && !is_open {
            return;
        }
        let pid = terminal.id() as i32;
        // One that has other windows of the user open stays.
        if is_open && (over || seen.is_none()) && tree::children(pid).is_empty() {
            Pid::from_raw(pid).map(|pid| kill_process(pid, signal));
        }
        thread::sleep(TICK);
    }
}
