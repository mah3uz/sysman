use std::sync::{Arc, Condvar, Mutex};

use super::setup;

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
    NotConnected(setup::Problem),
    /// Another sign-in is open in this program.
    Busy(&'static str),
    NoWay(&'static str),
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
            Self::NotConnected(problem) => problem.text(),
            Self::Busy(name) => format!("The sign-in to {name} is still open. Finish or stop it first."),
            Self::NoWay(name) => format!("sysman can't open the sign-in of {name}. Start {name} and sign in there."),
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

    pub fn wait(&self) -> Outcome {
        let going = self.0.going.lock().unwrap();
        let going = self.0.changed.wait_while(going, |g| g.outcome.is_none()).unwrap();
        going.outcome.clone().unwrap_or(Outcome::Stopped)
    }
}

/// Whether the assistant knows its user. Blocks for some seconds, opens no conversation and costs nothing.
pub fn state(_name: &str) -> State {
    State::Unknown
}

pub fn way(name: &str) -> Way {
    match name {
        "Claude" => Way::Terminal(
            "A terminal opens with Claude's own sign-in. It asks which kind of account you have and opens your \
             browser for it. If the browser shows a code, paste it into the terminal.",
        ),
        "Codex" => Way::Browser(
            "Your browser opens the sign-in page of ChatGPT. OpenAI asks for your account there, and sysman does not \
             see it.",
        ),
        "OpenCode" => Way::Terminal(
            "A terminal opens with OpenCode's own sign-in. It asks which provider you use, then for its key or for \
             your account in the browser.",
        ),
        "goose" => Way::Terminal(
            "A terminal opens with goose's own setup. It asks which provider and model you use, and for the key. goose \
             keeps the key in a file that only you can read.",
        ),
        _ => Way::Nothing,
    }
}

/// Opens the assistant's own sign-in, one at a time. The one that is open already if it is the same.
pub fn start(name: &str) -> Result<SignIn, Problem> {
    let _ = name;
    Err(Problem::NotConnected(setup::Problem::NotOffered))
}

/// The one that is open in this program, in whichever window it was started.
pub fn running() -> Option<SignIn> {
    NOW.lock().unwrap().clone().filter(|open| open.outcome().is_none())
}

static NOW: Mutex<Option<SignIn>> = Mutex::new(None);
