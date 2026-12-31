use std::time::Duration;

use super::run::{End, LONGEST, Outcome};
use crate::data::agent::{Held, Kind, Power, Step, Trouble};

/// Something to tell the user: what is, and what to do about it. `details` are the assistant's own last words.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notice {
    pub title: String,
    pub text: String,
    pub details: Option<String>,
}

impl Notice {
    pub(super) fn new(title: impl Into<String>, text: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            text: text.into(),
            details: None,
        }
    }
}

pub(super) fn no_network(name: &str) -> Notice {
    Notice::new(
        "This computer is not connected to a network",
        format!("{name} works over the internet. Connect first, then try again. Nothing was sent."),
    )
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
        Trouble::NeedsLogin(said) => with(
            Notice::new(
                format!("You are not signed in to {name}"),
                format!("Start {name} in a terminal once and sign in there. Then come back and try again."),
            ),
            said,
        ),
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
    }
}

fn no_network_now(name: &str) -> Notice {
    Notice::new(
        "The connection to the network is gone",
        format!("{name} works over the internet. Connect again, then go on."),
    )
}

fn minutes(time: Duration) -> String {
    match time.as_secs() {
        0..=119 => format!("{} seconds", time.as_secs()),
        secs => format!("{} minutes", secs / 60),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Limit {
    pub stopped: bool,
    pub text: String,
}

/// What this computer stops the assistant from doing and what it does not. Every kind of power is in one of the lines.
pub fn limits(held: &Held, name: &str) -> Vec<Limit> {
    let mut all: Vec<Limit> = vec![];
    let mut say = |stopped, text: String| all.push(Limit { stopped, text });
    if held.stops(Power::WriteFiles) && held.stops(Power::EmptyFiles) {
        say(
            true,
            format!("{name} can't change or delete your files. Only its own folders are open to it."),
        );
    } else {
        say(
            false,
            format!(
                "{name} could change your files without asking. It is told to ask first, but this version of Linux \
                 can't make sure of that."
            ),
        );
    }
    if held.stops(Power::AskPrograms) {
        say(
            true,
            format!("{name} can't tell other programs or system services to do something."),
        );
    } else {
        say(
            false,
            format!(
                "{name} could tell other programs to do something for it. A window that asks for your password during \
                 the talk may come from {name}: do not type it there."
            ),
        );
    }
    if held.stops(Power::SignalPrograms) {
        say(true, format!("{name} can't stop other programs."));
    } else {
        say(false, format!("{name} could stop programs that you have open."));
    }
    say(
        true,
        format!("{name} gets no administrator rights, and sysman never asks you for a password."),
    );
    say(
        false,
        format!("{name} can read every file that you can read, also private ones."),
    );
    say(
        false,
        format!("{name} can use the network, so what it reads can leave this computer."),
    );
    say(
        false,
        format!("{name} could read or write in your other terminal windows."),
    );
    say(
        false,
        format!("{name} could change who may open a file of yours. What is in the file stays."),
    );
    say(
        false,
        format!(
            "What {name} writes in its own folders can run later without these limits, when you use {name} yourself. \
             sysman shows you which files those are when the talk ends."
        ),
    );
    all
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

/// In a sentence of its own, for the user and for the assistant.
pub fn outcome(done: &Outcome) -> String {
    let how = match &done.end {
        End::Code(0) => "It was done.".to_owned(),
        End::Code(code) => format!("It did not work: the command ended with error {code}."),
        End::Signal(signal) => format!("The command was ended from outside or crashed (signal {signal})."),
        End::TookTooLong => format!("It was ended because it took longer than {}.", minutes(LONGEST)),
        End::Stopped => "It was stopped before it was finished. A part of it may have been done.".to_owned(),
        End::NotStarted(why) => format!("It could not be started: {why}."),
    };
    if done.gone {
        how
    } else {
        format!("{how} Something that it started may still be running.")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_is_said_to_be_stopped_that_this_kernel_does_not_stop() {
        let old = limits(&Held::under(8), "Claude");
        let stopped: Vec<_> = old.iter().filter(|l| l.stopped).collect();
        assert_eq!(stopped.len(), 1, "{stopped:?}");
        assert!(
            stopped[0].text.contains("administrator"),
            "sudo gives nothing on any kernel"
        );
        assert!(
            old.iter()
                .any(|l| !l.stopped && l.text.contains("asks for your password")),
            "a password window may be its own"
        );
        let new = limits(&Held::under(9), "Claude");
        assert!(!new.iter().any(|l| l.text.contains("window that asks")));
        for never in ["read every file", "use the network", "other terminal", "run later"] {
            for all in [&old, &new] {
                assert!(all.iter().any(|l| !l.stopped && l.text.contains(never)), "{never}");
            }
        }
    }
}
