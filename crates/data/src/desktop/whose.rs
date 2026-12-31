use schema::processes::Process;
use serde_json::Value;

use super::{exec_words, file_name};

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
