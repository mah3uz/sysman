use std::time::Duration;

use super::card::{Card, CardState};
use crate::agent::local::NAME as LOCAL;
use crate::agent::need::sign_in;
use crate::agent::{Kind, Step, Trouble};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Matter {
    SignIn,
    Network,
    /// The assistant stopped by itself and can go on.
    Limit,
    Other,
}

/// Something to tell the user: what is, and what to do about it. `details` are the assistant's own last words.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notice {
    pub matter: Matter,
    pub title: String,
    pub text: String,
    pub details: Option<String>,
    /// To be run in a terminal by the user.
    pub command: Option<&'static str>,
}

impl Notice {
    pub(super) fn new(title: impl Into<String>, text: impl Into<String>) -> Self {
        Self {
            matter: Matter::Other,
            title: title.into(),
            text: text.into(),
            details: None,
            command: None,
        }
    }

    pub(super) fn about(self, matter: Matter) -> Self {
        Self { matter, ..self }
    }
}

pub(super) fn no_network(name: &str) -> Notice {
    Notice::new(
        "This computer is not connected to a network",
        format!("{name} works over the internet. Connect first, then try again. Nothing was sent."),
    )
    .about(Matter::Network)
}

pub(super) fn notice(trouble: &Trouble, name: &str) -> Notice {
    let with = |notice: Notice, said: &str| Notice {
        details: Some(said.trim().to_owned()).filter(|said| !said.is_empty()),
        ..notice
    };
    match trouble {
        Trouble::NotStarted(why) => with(
            Notice::new(
                format!("{name} could not be started"),
                "Try it in a terminal, or install it again.",
            ),
            why,
        ),
        Trouble::Crashed { said, .. } => with(
            Notice::new(
                format!("{name} ended unexpectedly"),
                "What was found so far stays here. You can start again.",
            ),
            said,
        ),
        // It needs neither an account nor a network.
        Trouble::NeedsLogin(said) | Trouble::NoNetwork(said) | Trouble::Failed(said) if name == LOCAL => with(
            Notice::new(
                "The model on this computer reported a problem",
                "Look whether its server still runs and has enough memory for it, then try again.",
            ),
            said,
        ),
        Trouble::NeedsLogin(said) => with(not_signed_in(name, sign_in(name)), said),
        Trouble::NoNetwork(said) => with(no_network_now(name), said),
        Trouble::Failed(said) => with(
            Notice::new(
                format!("{name} reported a problem"),
                "It may help to wait a little and try again, or to look at your account with its maker.",
            ),
            said,
        ),
        Trouble::Silent(time) => Notice::new(
            format!("{name} did not answer"),
            format!("sysman waited {} and then ended it.", minutes(*time)),
        ),
        Trouble::Garbled => Notice::new(
            format!("sysman could not understand {name}"),
            "Its version may be too new or too old for sysman.",
        ),
        Trouble::TooMuch => Notice::new(
            format!("{name} sent far too much at once"),
            "sysman ended it to keep this computer usable.",
        ),
        Trouble::OtherVersion(_) => Notice::new(
            format!("This version of {name} does not work with sysman"),
            format!("Update {name} and sysman, then try again."),
        ),
        Trouble::DoesNotAsk => Notice::new(
            format!("{name} would not ask before it acts"),
            "sysman only works with an assistant that asks first, so it was ended.",
        ),
        Trouble::OtherModel => Notice::new(
            "The model on this computer would not be the one to answer",
            "OpenCode would use, or could use, another model, which may be far from this computer. So it was ended, and \
             nothing was sent.",
        ),
        Trouble::ActsThrough(other) => Notice::new(
            format!("{name} would let another assistant do the work"),
            format!(
                "It is set up to work through {other}, which does not ask here before it acts. Choose a model in \
                 {name}, or use that assistant itself."
            ),
        ),
    }
}

pub(super) fn not_signed_in(name: &str, command: Option<&'static str>) -> Notice {
    let how = match command {
        Some(_) => "Run this in a terminal and sign in there. Then try again.".into(),
        None => format!("Start {name} in a terminal once and sign in there. Then come back and try again."),
    };
    let notice = Notice::new(format!("You are not signed in to {name}"), how).about(Matter::SignIn);
    Notice { command, ..notice }
}

fn no_network_now(name: &str) -> Notice {
    Notice::new(
        "The connection to the network is gone",
        format!("{name} works over the internet. Connect again, then go on."),
    )
    .about(Matter::Network)
}

fn minutes(time: Duration) -> String {
    match time.as_secs() {
        0..=119 => format!("{} seconds", time.as_secs()),
        secs => format!("{} minutes", secs / 60),
    }
}

pub(super) fn step(step: &Step) -> String {
    if let Some(note) = step.note.as_deref().map(str::trim).filter(|note| !note.is_empty()) {
        return note.to_owned();
    }
    let file = step.files.first().map(|file| file.rsplit('/').next().unwrap_or(file));
    match (step.kind, file) {
        (Kind::Read, Some(file)) => format!("Reading {file}"),
        (Kind::Read, None) => "Reading a file".into(),
        (Kind::Search, _) => "Searching this computer".into(),
        (Kind::Fetch, _) => "Looking something up on the internet".into(),
        (Kind::Run, _) => "Running a command".into(),
        (Kind::Edit, Some(file)) => format!("Changing {file}"),
        (Kind::Edit, None) => "Changing a file".into(),
        (Kind::Delete, _) => "Deleting a file".into(),
        (Kind::Move, _) => "Moving a file".into(),
        (Kind::Think, _) => "Thinking".into(),
        (Kind::Other, _) if step.title.trim().is_empty() => "Using a tool".into(),
        (Kind::Other, _) => step.title.lines().next().unwrap_or_default().to_owned(),
    }
}

/// What became of a question, once it is answered.
pub fn answered(card: &Card) -> Option<&'static str> {
    Some(match card.state {
        CardState::Open => return None,
        CardState::Allowed => "You allowed this once.",
        CardState::AllowedAlways => "You allowed this, and the same from now on.",
        CardState::Refused => "You said no, so it was not done.",
        CardState::Closed => "It was closed before you answered, so it was not done.",
    })
}
