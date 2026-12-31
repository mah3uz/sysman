use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::path::PathBuf;
use std::sync::{LazyLock, OnceLock};

use appmarks::Look;
use schema::processes::Process;
use serde_json::Value;

use super::{IconIndex, exec_words, file_name};
use crate::data::about::{Runs, is_interpreter, script};
use crate::data::why::unescape;

/// The kernel keeps this much of a program's name.
pub const KEPT: usize = 15;

/// What stands for a program or a service beside its name.
#[derive(Debug, Clone, PartialEq)]
pub enum Shown {
    Card(Look),
    Icon(PathBuf),
    Nothing,
}

/// A process as far as its row knows it; `cmdline` is empty where it isn't known.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Program<'a> {
    pub comm: &'a str,
    pub cmdline: &'a str,
    pub kernel: bool,
}

impl<'a> Program<'a> {
    pub fn new(comm: &'a str, cmdline: &'a str) -> Self {
        Self {
            comm,
            cmdline,
            kernel: false,
        }
    }

    /// By its file; a path with a space in it, taken for a command line, would end there.
    pub fn file(comm: &'a str, exe: &'a str) -> Self {
        Self::new(comm, if exe.contains(char::is_whitespace) { "" } else { exe })
    }

    /// What a line of a configuration file runs; `None` where that is several programs.
    pub fn run_by(command: &'a str) -> Option<Self> {
        let (program, _) = exec_words(command.trim())?;
        let name = file_name(program);
        if command.contains(['|', '&', ';']) {
            return None;
        }
        Some(match program.contains(char::is_whitespace) {
            true => Self::file(name, program),
            false => Self::new(name, &command[command.find(program)?..]),
        })
    }

    /// From the history, which has no command line only for a kernel thread.
    pub fn recorded(comm: &'a str, cmdline: Option<&'a str>) -> Self {
        Self {
            kernel: cmdline.is_none(),
            ..Self::new(comm, cmdline.unwrap_or_default())
        }
    }
}

impl<'a> From<&'a Process> for Program<'a> {
    fn from(p: &'a Process) -> Self {
        Self {
            // an older history has no parents
            kernel: p.pid == 2 || p.ppid == 2 || (p.ppid == 0 && p.cmdline.is_empty()),
            ..Self::new(&p.comm, &p.cmdline)
        }
    }
}

/// Whose name it is that stands somewhere.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Who<'a> {
    Program(Program<'a>),
    Unit(&'a str),
}

/// The program or the service something happened to or came from, kept with it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Behind {
    /// As [`Program`] has them.
    Program {
        name: String,
        cmdline: String,
    },
    Unit(String),
}

impl From<Who<'_>> for Behind {
    fn from(who: Who) -> Self {
        match who {
            Who::Program(p) => Self::program(p),
            Who::Unit(name) => Self::Unit(name.to_owned()),
        }
    }
}

impl Behind {
    pub fn program(p: Program) -> Self {
        Self::Program {
            name: p.comm.to_owned(),
            cmdline: p.cmdline.to_owned(),
        }
    }

    pub fn who(&self) -> Who<'_> {
        match self {
            Self::Program { name, cmdline } => Who::Program(Program::new(name, cmdline)),
            Self::Unit(name) => Who::Unit(name),
        }
    }

    /// As an event of the collector's has it.
    pub fn of(data: &Value) -> Option<Self> {
        let text = |name: &str| data[name].as_str().filter(|text| !text.is_empty());
        let exe = text("exe").or(text("program"));
        match text("comm").or(exe.map(file_name)) {
            Some(name) => Some(Self::program(Program::file(name, exe.unwrap_or_default()))),
            None => text("unit").map(|unit| Self::Unit(unit.to_owned())),
        }
    }
}

struct Known {
    programs: HashMap<&'static str, OnceLock<Look>>,
    services: HashMap<&'static str, OnceLock<Look>>,
    /// Whole names by the part the kernel keeps, `None` where they don't look the same.
    cut: HashMap<&'static str, Option<&'static str>>,
}

static KNOWN: LazyLock<Known> = LazyLock::new(|| {
    let names = |table: &[(&'static str, &str, u32)]| table.iter().map(|(name, ..)| (*name, OnceLock::new())).collect();
    Known {
        programs: names(&appmarks::PROGRAMS),
        services: names(&appmarks::SERVICES),
        cut: cut_names(&appmarks::PROGRAMS),
    }
});

fn cut_names(programs: &[(&'static str, &'static str, u32)]) -> HashMap<&'static str, Option<&'static str>> {
    let mut cut = HashMap::new();
    let mut looks: HashMap<&str, (&str, u32)> = HashMap::new();
    for &(name, mark, colour) in programs {
        let Some(kept) = name.get(..KEPT) else { continue };
        match looks.entry(kept) {
            Entry::Vacant(entry) => {
                entry.insert((mark, colour));
                cut.insert(kept, Some(name));
            }
            Entry::Occupied(entry) if *entry.get() != (mark, colour) => {
                cut.insert(kept, None);
            }
            Entry::Occupied(_) => {}
        }
    }
    cut
}

/// The crate goes through its whole list for a name, so each is asked for once.
fn look(name: &str) -> Option<Look> {
    let slot = KNOWN.programs.get(name)?;
    Some(*slot.get_or_init(|| appmarks::look(name).expect("it is in the list")))
}

fn service_look(name: &str) -> Option<Look> {
    match KNOWN.services.get(name) {
        Some(slot) => Some(*slot.get_or_init(|| appmarks::service_look(name).expect("it is in the list"))),
        None => look(name),
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Name<'a> {
    Whole(&'a str),
    Cut(&'a str),
}

impl<'a> Name<'a> {
    /// A name of full length may have been cut; `words` of the command line that begin with it have the rest.
    fn of(comm: &'a str, words: [Option<&'a str>; 2]) -> Self {
        if comm.len() != KEPT {
            return Self::Whole(comm);
        }
        let whole = words.into_iter().flatten().find(|word| word.starts_with(comm));
        whole.map_or(Self::Cut(comm), Self::Whole)
    }

    fn look(self) -> Option<Look> {
        match self {
            Self::Whole(name) => look(name),
            Self::Cut(kept) => look(KNOWN.cut.get(kept).copied()??),
        }
    }

    fn runs_others(self) -> bool {
        let (Self::Whole(name) | Self::Cut(name)) = self;
        runs_others(name)
    }
}

fn is_electron(name: &str) -> bool {
    name.trim_end_matches(|c: char| c.is_ascii_digit()) == "electron"
}

/// Whether a program is known for what it is given to run and not for itself.
pub fn runs_others(name: &str) -> bool {
    is_interpreter(name) || is_electron(name)
}

/// What a program that runs others was given: a file, a folder or a module.
pub fn given<'a>(runtime: &str, args: impl Iterator<Item = &'a str> + Clone) -> Option<&'a str> {
    let folder = || args.clone().find_map(|arg| arg.strip_prefix("--app-path="));
    if let Some(folder) = is_electron(runtime).then(folder).flatten() {
        return Some(folder);
    }
    match script(runtime, args) {
        Runs::File(name) | Runs::Module(name) => Some(name),
        Runs::Nothing => None,
    }
}

/// The file itself, or the folder of an Electron app, inside which every app has the same names.
fn program_of<'a>(runtime: &str, given: &'a str) -> &'a str {
    let mut parts = given.rsplit('/').filter(|part| !part.is_empty());
    let part = if is_electron(runtime) {
        parts.find(|part| !matches!(*part, "app.asar" | "app" | "resources"))
    } else {
        parts.next()
    };
    part.unwrap_or(given)
}

/// A login shell has a dash before its name, and a program that tells its state there a colon after it.
fn called(word: &str) -> &str {
    file_name(word).trim_start_matches('-').trim_end_matches(':')
}

impl IconIndex {
    fn icon(&self, name: Name) -> Option<Shown> {
        let path = match name {
            Name::Whole(name) => self.by_name.get(&name.to_lowercase()),
            Name::Cut(kept) => self.by_cut.get(&kept.to_lowercase())?.as_ref(),
        };
        path.cloned().map(Shown::Icon)
    }

    pub fn who(&self, who: Who) -> Shown {
        match who {
            Who::Program(p) => self.program(p),
            Who::Unit(name) => self.service(name),
        }
    }

    pub fn program(&self, p: Program) -> Shown {
        if p.kernel {
            let own = Name::of(p.comm, [None; 2]).look();
            return own.or_else(|| look("kthreadd")).map_or(Shown::Nothing, Shown::Card);
        }
        let words = p.cmdline.split_whitespace();
        let exe = words.clone().next().map(called);
        let script = exe.filter(|exe| runs_others(exe)).and_then(|exe| {
            let given = given(exe, words)?;
            Some((given, program_of(exe, given)))
        });
        if let Some((path, name)) = script
            && let Some(icon) = [path, name].into_iter().find_map(|n| self.icon(Name::Whole(n)))
        {
            return look(name).map_or(icon, Shown::Card);
        }
        let comm = Name::of(p.comm, [exe, script.map(|(_, name)| name)]);
        let names = [exe.map(Name::Whole), Some(comm)];
        let which = |runtime: bool| names.into_iter().flatten().filter(move |n| n.runs_others() == runtime);
        let card = |runtime: bool| which(runtime).find_map(Name::look).map(Shown::Card);
        let icon = |runtime: bool| which(runtime).find_map(|n| self.icon(n));
        card(false)
            .or_else(|| icon(false))
            .or_else(|| card(true))
            .or_else(|| icon(true))
            .unwrap_or(Shown::Nothing)
    }

    /// `.service` goes without saying; a mount or a target is no program, whatever it is called.
    pub fn service(&self, unit: &str) -> Shown {
        let name = match unit.rsplit_once('.') {
            Some((name, "service" | "socket" | "timer" | "path")) => name,
            Some((_, "mount" | "automount" | "swap" | "target" | "slice" | "scope" | "device")) => {
                return Shown::Nothing;
            }
            _ => unit,
        };
        let name = unescape(name.split_once('@').map_or(name, |(template, _)| template));
        service_look(&name)
            .map(Shown::Card)
            .or_else(|| self.icon(Name::Whole(&name)))
            .unwrap_or(Shown::Nothing)
    }
}

#[cfg(test)]
mod tests;
