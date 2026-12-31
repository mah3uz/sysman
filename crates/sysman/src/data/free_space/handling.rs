use std::ffi::{OsStr, OsString};

use super::super::find_files::quoted;
use super::{Item, Level, Place, Removal};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Way {
    /// sysman does it; only these two can be ticked.
    Itself,
    /// sysman does it, but the Trash can't take it.
    ForGood,
    Command,
    Program,
    ByItself,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Handling {
    pub way: Way,
    pub undo: bool,
    pub short: String,
    pub text: String,
    pub command: Option<String>,
    /// What a person has to say yes to before it goes.
    pub warnings: Vec<String>,
    pub blocked: Option<String>,
}

pub(super) fn line(program: &str, words: &[OsString]) -> String {
    let words = words.iter().map(|w| quoted(w));
    [quoted(OsStr::new(program))]
        .into_iter()
        .chain(words)
        .collect::<Vec<_>>()
        .join(" ")
}

impl Item {
    pub fn can_tick(&self) -> bool {
        let handling = self.handling();
        matches!(handling.way, Way::Itself | Way::ForGood) && handling.blocked.is_none()
    }

    pub fn handling(&self) -> Handling {
        let (way, short, text, command) = match &self.removal {
            Removal::Trash => {
                let them = if self.paths.len() == 1 {
                    "the folder"
                } else {
                    "these folders"
                };
                let it = if self.paths.len() == 1 { "it" } else { "them" };
                (
                    Way::Itself,
                    format!("sysman moves {it} to the Trash"),
                    format!(
                        "sysman moves {them} to the Trash, so you can put {it} back. The space comes free when you \
                         empty the Trash."
                    ),
                    None,
                )
            }
            Removal::Delete { why } => (
                Way::ForGood,
                "sysman deletes it for good".into(),
                format!("The Trash can't take this. It is deleted for good and can't be put back. {why}"),
                None,
            ),
            Removal::Empty => (
                Way::Itself,
                "sysman empties it".into(),
                "Tick it, and sysman empties this Trash. The space comes free at once, and you can't put anything \
                 in it back."
                    .into(),
                None,
            ),
            Removal::Tool { program, words } => (
                Way::Itself,
                format!("sysman asks {program} to do it"),
                "Tick it, and sysman runs this command. The files don't go to the Trash, so the space comes free at \
                 once and you can't put them back."
                    .into(),
                Some(line(program, words)),
            ),
            Removal::Command { line, root: true } => (
                Way::Command,
                "You, as administrator".into(),
                "This needs administrator rights, so sysman doesn't do it. Copy the command and run it in a \
                 terminal. It asks for your password."
                    .into(),
                Some(format!("sudo {line}")),
            ),
            Removal::Command { line, root: false } => (
                Way::Command,
                "You, in a terminal".into(),
                "sysman doesn't run this. Copy the command and run it in a terminal. What it removes doesn't go to \
                 the Trash."
                    .into(),
                Some(line.clone()),
            ),
            Removal::InProgram(program) => (
                Way::Program,
                format!("You, in {program}"),
                format!("Only {program} knows what it still needs, so clear it there."),
                None,
            ),
            Removal::ByItself { when, text } => (Way::ByItself, when.clone(), text.clone(), None),
        };
        let own = matches!(way, Way::Itself | Way::ForGood);
        let blocked = own.then(|| self.blocked()).flatten();
        let short = match &blocked {
            Some(_) => "sysman can't do it".into(),
            None => short,
        };
        Handling {
            way,
            undo: self.removal == Removal::Trash,
            short,
            text,
            // one that would act on another folder is not handed out to be run by hand either
            command: command.filter(|_| self.refused.is_none()),
            warnings: if own { self.warnings() } else { Vec::new() },
            blocked,
        }
    }

    fn warnings(&self) -> Vec<String> {
        let running = self.running.then(|| {
            let program = self.program.as_deref().unwrap_or("A program that uses it");
            format!("{program} is running. Close it first, or it may lose what it is doing.")
        });
        self.warning.clone().into_iter().chain(running).collect()
    }

    fn blocked(&self) -> Option<String> {
        if let Some(why) = self.unknown.as_ref().or(self.refused.as_ref()) {
            return Some(why.clone());
        }
        let unsure = self.place == Some(Place::Unknown) || self.seen.iter().any(|s| !s.told.is_empty());
        let told = self.level == Level::YourDecision && self.warning.is_some();
        if self.level == Level::Never || (unsure || self.level == Level::YourDecision) && !told {
            return Some("It is not one that sysman removes.".into());
        }
        if self.paths.is_empty() || self.place.is_none() || self.seen.len() != self.paths.len() {
            return Some("It changed while sysman looked. Choose Look again.".into());
        }
        None
    }
}
