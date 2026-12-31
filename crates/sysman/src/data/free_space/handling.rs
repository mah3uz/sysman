use std::ffi::{OsStr, OsString};

use super::super::find_files::quoted;
use super::{Item, Removal};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Way {
    /// sysman does it; only these can be ticked.
    Itself,
    /// A command for the person to run.
    Command,
    /// In the program that owns it.
    Program,
    ByItself,
}

/// How an item goes, in words.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Handling {
    pub way: Way,
    /// It can be put back afterwards.
    pub undo: bool,
    /// For a narrow column.
    pub short: String,
    pub text: String,
    /// To show, and to copy where the person runs it.
    pub command: Option<String>,
    /// Why it can't be ticked now, though sysman could do it.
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
        handling.way == Way::Itself && handling.blocked.is_none()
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
        let blocked = (way == Way::Itself).then(|| self.blocked()).flatten();
        let short = match &blocked {
            Some(_) if self.refused.is_none() && self.running => format!("Close {} first", self.user()),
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
            blocked,
        }
    }

    fn user(&self) -> &str {
        self.program.as_deref().unwrap_or("what uses it")
    }

    fn blocked(&self) -> Option<String> {
        if let Some(why) = self.unknown.as_ref().or(self.refused.as_ref()) {
            return Some(why.clone());
        }
        if self.paths.is_empty() || self.place.is_none() || self.seen.len() != self.paths.len() {
            return Some("It changed while sysman looked. Choose Look again.".into());
        }
        self.running.then(|| match &self.program {
            Some(program) => format!("{program} is running. Close it, then choose Look again."),
            None => "A program is using it. Close that, then choose Look again.".into(),
        })
    }
}
