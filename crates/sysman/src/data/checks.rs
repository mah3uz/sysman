mod accounts;
#[cfg(any(test, debug_assertions))]
pub mod demo;
mod disks;
mod firewall;
mod ports;
mod programs;
mod ssh;
mod system;
#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, HashSet};
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use schema::listeners::{Listeners, read_net};

use super::changes::{self, Changes};
use super::logs::now_us;
use super::prefs::prefs;
use super::systemd::{Runner, System};
use super::{live, process, units};
use crate::charts::trend::clock;

const READ_LIMIT: u64 = 1024 * 1024;
const SECOND: u64 = 1_000_000;
const DAY: u64 = 86_400 * SECOND;
const UPDATES_US: u64 = 90 * DAY;
// "Reset layout" keeps only the keys that start with "app." or "display."
const IGNORED_KEY: &str = "app.security.ignored";

/// Worst first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum State {
    Look,
    Unknown,
    Fine,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Kind {
    Ports,
    Firewall,
    SshPassword,
    SshRoot,
    RootAccounts,
    Administrators,
    Preload,
    Programs,
    Updates,
    Restart,
    Disk,
    SecureBoot,
    Confinement,
}

impl Kind {
    pub fn id(self) -> &'static str {
        match self {
            Self::Ports => "ports",
            Self::Firewall => "firewall",
            Self::SshPassword => "ssh-password",
            Self::SshRoot => "ssh-root",
            Self::RootAccounts => "root-accounts",
            Self::Administrators => "administrators",
            Self::Preload => "preload",
            Self::Programs => "programs",
            Self::Updates => "updates",
            Self::Restart => "restart",
            Self::Disk => "disk",
            Self::SecureBoot => "secure-boot",
            Self::Confinement => "confinement",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Ports => "Open ports",
            Self::Firewall => "Firewall",
            Self::SshPassword => "SSH passwords",
            Self::SshRoot => "SSH as root",
            Self::RootAccounts => "Accounts like root",
            Self::Administrators => "Administrators",
            Self::Preload => "Preloaded libraries",
            Self::Programs => "Temporary programs",
            Self::Updates => "Updates",
            Self::Restart => "Restart after updates",
            Self::Disk => "Disk encryption",
            Self::SecureBoot => "Secure Boot",
            Self::Confinement => "Program limits",
        }
    }

    pub fn why(self) -> &'static str {
        match self {
            Self::Ports => {
                "A program that accepts connections can be used by whoever can reach this computer: people on the same \
                 network, or everyone when it has a public address. Databases often ask for no password, because they \
                 expect to be reached from this computer only."
            }
            Self::Firewall => {
                "A firewall decides which connections from other computers reach the programs here. It helps most on \
                 networks shared with strangers, and when a program accepts connections without your knowing."
            }
            Self::SshPassword => {
                "A password can be guessed, and a computer that can be reached from the internet is tried all day. A \
                 key cannot be guessed."
            }
            Self::SshRoot => {
                "Every computer has an account named root, so only its password is left to guess. The log also does \
                 not say which person signed in."
            }
            Self::RootAccounts => {
                "The user number 0 is what lets root do everything. Another account with that number can do the same \
                 under a different name."
            }
            Self::Administrators => {
                "An administrator can change everything on this computer, so the list should hold only the people you \
                 chose."
            }
            Self::Preload => {
                "A library listed in /etc/ld.so.preload is loaded into every program, root's included. Few systems \
                 need one."
            }
            Self::Programs => {
                "Installed programs run from folders that only an administrator can change. Any program can write to a \
                 temporary folder, so one that keeps running from there is worth knowing by name."
            }
            Self::Updates => "Updates repair faults that are public by the time the update arrives.",
            Self::Restart => {
                "An update replaces files on the disk. A program that is already running keeps the old version until \
                 it is started again."
            }
            Self::Disk => {
                "Whoever has a disk that is not encrypted can read it without a password: after a theft, a sale or a \
                 repair."
            }
            Self::SecureBoot => {
                "With Secure Boot the computer starts only software with a signature it knows. It helps when someone \
                 else could change the disk while the computer is off or out of your sight."
            }
            Self::Confinement => {
                "AppArmor and SELinux limit what a program may touch, even one that runs as root, so that a fault in \
                 one program does not reach the rest."
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum How {
    Say(String),
    Run(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Check {
    pub kind: Kind,
    pub state: State,
    pub found: String,
    pub evidence: Vec<(String, String)>,
    /// What was not looked at, or limits what the evidence says.
    pub notes: Vec<String>,
    pub how: Vec<How>,
    /// An ignored check comes back when this is no longer the same.
    pub print: String,
}

impl Check {
    fn new(kind: Kind, state: State, found: impl Into<String>) -> Self {
        let found = found.into();
        Self {
            kind,
            state,
            print: found.clone(),
            found,
            evidence: vec![],
            notes: vec![],
            how: vec![],
        }
    }

    fn fact(mut self, label: impl Into<String>, value: impl Into<String>) -> Self {
        self.evidence.push((label.into(), value.into()));
        self
    }

    fn note(mut self, text: impl Into<String>) -> Self {
        self.notes.push(text.into());
        self
    }

    fn say(mut self, text: impl Into<String>) -> Self {
        self.how.push(How::Say(text.into()));
        self
    }

    fn run(mut self, command: impl Into<String>) -> Self {
        self.how.push(How::Run(command.into()));
        self
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Family {
    Arch,
    Debian,
    Fedora,
    Suse,
    Other,
}

#[derive(Debug, Clone)]
pub(super) struct Os {
    pub(super) family: Family,
    id: String,
    name: String,
}

impl Os {
    pub(super) fn read(root: &Path) -> Self {
        let text = ["etc/os-release", "usr/lib/os-release"]
            .iter()
            .find_map(|p| fs::read_to_string(root.join(p)).ok())
            .unwrap_or_default();
        let value = |key: &str| {
            let line = text.lines().find_map(|l| l.strip_prefix(key)?.strip_prefix('='));
            clean(line.unwrap_or_default().trim_matches(['"', '\'']))
        };
        let (id, like) = (value("ID"), value("ID_LIKE"));
        let is = |name: &str| id == name || like.split_whitespace().any(|w| w == name);
        let family = match () {
            _ if is("arch") => Family::Arch,
            _ if is("debian") || is("ubuntu") => Family::Debian,
            _ if is("fedora") || is("rhel") => Family::Fedora,
            _ if is("suse") || is("opensuse") => Family::Suse,
            _ => Family::Other,
        };
        let name = match value("NAME") {
            name if name.is_empty() => "this distribution".to_owned(),
            name => name,
        };
        Self { family, id, name }
    }
}

struct Machine<'a> {
    root: &'a Path,
    home: &'a Path,
    now_us: u64,
    os: Os,
    container: bool,
    /// Names of the services that run, or why they are not known.
    services: Result<HashSet<String>, String>,
    ports: Result<Listeners, String>,
    packages: Changes,
    runner: &'a dyn Runner,
}

impl Machine<'_> {
    fn text(&self, path: &str) -> io::Result<String> {
        let path = self.root.join(path);
        // a pipe would block for ever
        if !fs::metadata(&path)?.is_file() {
            return Err(io::Error::other("not a regular file"));
        }
        let mut bytes = Vec::new();
        File::open(path)?.take(READ_LIMIT).read_to_end(&mut bytes)?;
        Ok(String::from_utf8_lossy(&bytes).into_owned())
    }

    fn has(&self, path: &str) -> bool {
        self.root.join(path).exists()
    }

    /// `None` when it is not known which services run.
    fn on(&self, service: &str) -> Option<bool> {
        self.services.as_ref().ok().map(|s| s.contains(service))
    }

    fn reachable(&self) -> Option<usize> {
        self.ports.as_ref().ok().map(|l| ports::reachable(l).len())
    }

    fn day(&self, us: u64) -> String {
        clock((us / SECOND) as f64, "%-d %b %Y")
    }
}

fn clean(text: &str) -> String {
    schema::startup::clean(text).trim().to_owned()
}

fn why(e: &io::Error) -> &'static str {
    match e.kind() {
        io::ErrorKind::PermissionDenied => "only an administrator may read it",
        io::ErrorKind::NotFound => "it is not there",
        _ => "it could not be read",
    }
}

fn listed(names: &[String]) -> String {
    match names {
        [] => String::new(),
        [one] => one.clone(),
        [a, b] => format!("{a} and {b}"),
        [a, b, c] => format!("{a}, {b} and {c}"),
        [a, b, rest @ ..] => format!("{a}, {b} and {} more", rest.len()),
    }
}

fn count(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

fn assess(m: &Machine) -> Vec<Check> {
    let programs = programs::read(m);
    let mut out = vec![
        ports::check(m),
        firewall::check(m),
        accounts::like_root(m),
        accounts::administrators(m),
        system::preload(m),
        programs::temporary(&programs),
        system::updates(m),
        programs::restart(m, &programs),
        disks::check(m),
        system::confinement(m),
    ];
    out.extend(ssh::checks(m, &programs));
    out.extend(system::secure_boot(m));
    out.sort_by_key(|c| (c.state, c.kind));
    out
}

fn running(root: &Path) -> Result<HashSet<String>, String> {
    let listed = units::connect(false).and_then(|m| m.list_units());
    let openrc = |_| {
        let started = fs::read_dir(root.join("run/openrc/started")).map_err(|_| "no systemd or OpenRC to ask")?;
        Ok(started
            .flatten()
            .map(|e| format!("{}.service", e.file_name().to_string_lossy()))
            .collect())
    };
    listed
        .map(|all| {
            let on = all.into_iter().filter(|u| u.active == "active");
            on.map(|u| u.name).collect()
        })
        .or_else(openrc)
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Guard {
    Off,
    #[default]
    Unknown,
    On {
        name: &'static str,
        /// Whether it is set to log what it blocks; `None` when that can't be read.
        logging: Option<bool>,
    },
}

/// What could stop a program or a connection here.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Guards {
    pub apparmor: bool,
    /// Whether it enforces, when it is on.
    pub selinux: Option<bool>,
    pub firewall: Guard,
    /// It takes the audit messages into a file only an administrator can read.
    pub auditd: bool,
}

fn guards_of(m: &Machine) -> Guards {
    let read = |path| m.text(path).map(|v| v.trim().to_owned()).ok();
    Guards {
        apparmor: read("sys/module/apparmor/parameters/enabled").as_deref() == Some("Y"),
        selinux: read("sys/fs/selinux/enforce").map(|v| v == "1"),
        firewall: firewall::guard(m),
        auditd: m.on("auditd.service") == Some(true),
    }
}

pub fn guards() -> Guards {
    let root = Path::new("/");
    guards_of(&Machine {
        root,
        home: root,
        now_us: 0,
        os: Os::read(root),
        container: super::now::in_container(root),
        services: running(root),
        ports: Err(String::new()),
        packages: Changes::default(),
        runner: &System,
    })
}

/// Blocks, for up to tens of seconds on a slow machine: call it off the UI thread.
pub fn load() -> Vec<Check> {
    #[cfg(debug_assertions)]
    if let Some(made_up) = demo::chosen() {
        return made_up;
    }
    let root = Path::new("/");
    let home = std::env::home_dir().unwrap_or_else(|| PathBuf::from("/root"));
    let now_us = now_us();
    let asked = live::socket_path()
        .ok_or(())
        .and_then(|p| process::listeners(&p).map_err(|_| ()));
    assess(&Machine {
        root,
        home: &home,
        now_us,
        os: Os::read(root),
        container: super::now::in_container(root),
        services: running(root),
        ports: asked.or_else(|()| {
            let listeners = read_net(Path::new("/proc/net")).map_err(|e| e.to_string())?;
            let holders_error = Some("the collector (sysmand) did not answer".to_owned());
            Ok(Listeners {
                listeners,
                holders_error,
            })
        }),
        packages: changes::load_packages(now_us.saturating_sub(UPDATES_US), now_us, &AtomicBool::new(false)),
        runner: &System,
    })
}

/// What the user chose to ignore, each with what was found then.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Ignored(BTreeMap<String, String>);

impl Ignored {
    pub fn load() -> Self {
        Self(prefs().lock().ok().and_then(|p| p.get(IGNORED_KEY)).unwrap_or_default())
    }

    fn save(&self) {
        if let Ok(mut p) = prefs().lock() {
            p.set(IGNORED_KEY, &self.0);
        }
    }

    pub fn holds(&self, check: &Check) -> bool {
        check.state != State::Fine && self.0.get(check.kind.id()) == Some(&check.print)
    }

    pub fn set(&mut self, check: &Check, ignored: bool) {
        if ignored {
            self.0.insert(check.kind.id().to_owned(), check.print.clone());
        } else {
            self.0.remove(check.kind.id());
        }
        self.save();
    }
}
