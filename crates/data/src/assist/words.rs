use std::time::Duration;

use super::card::{Card, CardState, What};
use super::run::{End, LONGEST, Outcome};
use crate::agent::message::revealed;
use crate::agent::need::sign_in;
use crate::agent::{Held, Kind, Power, Step, Trouble};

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

pub(super) fn minutes(time: Duration) -> String {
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
    let root = if held.stops(Power::AskPrograms) {
        format!("{name} gets no administrator rights, and sysman never asks you for a password.")
    } else {
        format!("sudo gives {name} nothing here, and sysman never asks you for a password.")
    };
    say(true, root);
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

const BLIND: &str = "Other programs' details are hidden from commands run by sysman, so this can leave out who uses \
                     something. The user can see them in sysman's Connections.";

/// How a command went, for the user and for the assistant.
pub fn outcome(done: &Outcome) -> String {
    let how = match &done.end {
        End::Code(0) => "It ended without an error.".to_owned(),
        End::Code(code) => format!("It ended with code {code}. For some commands that only means no."),
        End::Signal(signal) => format!("The command was ended from outside or crashed (signal {signal})."),
        End::TookTooLong => format!("It was ended because it took longer than {}.", minutes(LONGEST)),
        End::Stopped => "It was stopped before it was finished. A part of it may have been done.".to_owned(),
        End::NotStarted(why) => format!("It did not run: {why}."),
    };
    if done.gone {
        how
    } else {
        format!("{how} Something that it started may still be running.")
    }
}

/// For the assistant, which would take what is hidden for what is not there.
pub(super) fn told_outcome(done: &Outcome) -> String {
    match &done.end {
        End::NotStarted(why) => format!("The user allowed it, but it did not run: {why}."),
        _ => {
            let blind = if done.blind { format!(" {BLIND}") } else { String::new() };
            format!(
                "The user allowed it, and sysman ran it once. You were told no only so that it is not run twice: do \
                 not run it again. {}{blind}",
                outcome(done)
            )
        }
    }
}

/// What became of a question, once it is answered.
pub fn answered(card: &Card) -> Option<String> {
    Some(match &card.state {
        CardState::Open => return None,
        CardState::Taking => "You allowed this once. It has not started yet.".into(),
        CardState::Running(_) => "You allowed this once. It is under way.".into(),
        CardState::Done(done) if matches!(done.end, End::NotStarted(_)) => {
            format!("You allowed this once. {}", outcome(done))
        }
        CardState::Done(done) if done.blind => format!(
            "You allowed this once. {} Details of other programs were hidden from it. Connections shows them.",
            outcome(done)
        ),
        CardState::Done(done) => format!("You allowed this once. {}", outcome(done)),
        CardState::Changed(_, None) => match &*card.what {
            What::Files(all) if all.len() > 1 => "You allowed this once. The files hold the new text now.".into(),
            _ => "You allowed this once. The file holds the new text now.".into(),
        },
        CardState::Changed(files, Some(why)) if files.is_empty() => {
            format!("You allowed this once, but nothing was changed. {why}")
        }
        CardState::Changed(_, Some(why)) => format!("You allowed this once, but only a part of it was done. {why}"),
        CardState::TakingBack => "You are taking this back.".into(),
        CardState::TakenBack(_, None) => match &*card.what {
            What::Files(all) if all.len() > 1 => "You took this back. The files are as they were before.".into(),
            What::Files(all) if all.iter().all(|file| file.before.is_none()) => {
                "You took this back. The new file is gone again.".into()
            }
            _ => "You took this back. The file is as it was before.".into(),
        },
        CardState::TakenBack(files, Some(why)) if files.is_empty() => format!("This was not taken back. {why}"),
        CardState::TakenBack(files, Some(why)) => {
            let files = files.iter().map(|file| revealed(file)).collect::<Vec<_>>().join(", ");
            format!("Only a part of this was taken back: {files}. {why}")
        }
        CardState::Allowed => "You allowed this once.".into(),
        CardState::Refused => "You said no, so it was not done.".into(),
        CardState::YouDid => "You did it yourself in a terminal.".into(),
        CardState::Closed => "It was closed before you answered, so it was not done.".into(),
    })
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
            stopped[0].text.starts_with("sudo gives Claude nothing"),
            "Docker or a service of the system could still do something as root for it: {stopped:?}"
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

    #[test]
    fn a_result_is_told_as_it_is_and_not_judged() {
        let ended = |code, blind| Outcome {
            end: End::Code(code),
            output: String::new(),
            cut: false,
            gone: true,
            blind,
        };
        let no = outcome(&ended(1, false));
        assert!(!no.contains("work"), "grep without a hit did work: {no}");
        assert!(!outcome(&ended(0, false)).contains("done"), "`false; true` did nothing");
        assert!(told_outcome(&ended(0, true)).contains("Connections"));
        assert!(!told_outcome(&ended(0, false)).contains("hidden"));
        let never = told_outcome(&Outcome::not_started("x"));
        assert!(!never.contains("once") && never.contains("did not run"), "{never}");
    }
}
