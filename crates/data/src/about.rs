mod graph;
mod in_use;
#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, LazyLock, Mutex, PoisonError};
use std::time::{Duration, SystemTime};

use jiff::civil::Date;

use self::graph::{At, Graph, Record};
use super::changes::run_within;
use super::desktop::{data_dirs, exec_name};
use super::prefs::config_dir;
use super::startup::owner;
use super::systemd::{Ran, Runner};
use super::why::unescape;

const LIMIT: Duration = Duration::from_secs(8);
const NAMED: usize = 3;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Target {
    Process {
        pid: u32,
        comm: String,
        exe: Option<String>,
        cmdline: String,
        kernel: bool,
    },
    Unit {
        fragment: Option<String>,
    },
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct About {
    /// The application's name and comment from its desktop entry.
    pub title: Option<String>,
    /// The package's name, version and own description.
    pub package: Option<String>,
    pub notes: Vec<String>,
    pub answer: String,
}

struct Env<'a> {
    root: &'a Path,
    runner: &'a dyn Runner,
    data_dirs: Vec<PathBuf>,
    user_units: PathBuf,
    today: Date,
}

struct Within;

impl Runner for Within {
    fn run(&self, program: &str, args: &[&str]) -> io::Result<Ran> {
        run_within(LIMIT, &AtomicBool::new(false), program, args)
    }
}

type Stamp = (Option<SystemTime>, Option<SystemTime>);

type Kept = HashMap<(Target, Stamp), Arc<About>>;
type KeptGraph = (Option<SystemTime>, Arc<Result<Graph, String>>);

static KEPT: LazyLock<Mutex<Kept>> = LazyLock::new(Mutex::default);
static GRAPH: Mutex<Option<KeptGraph>> = Mutex::new(None);

/// Blocking; answers are kept until the file or the package database changes.
pub fn read(target: &Target) -> Arc<About> {
    if cfg!(any(test, feature = "test-support")) {
        return Arc::default();
    }
    let root = Path::new("/");
    let path = match target {
        Target::Process { exe, .. } => exe.as_deref(),
        Target::Unit { fragment } => fragment.as_deref(),
    };
    let modified = path.and_then(|p| fs::metadata(p).ok()?.modified().ok());
    let key = (target.clone(), (modified, graph::stamp(root)));
    if let Some(known) = KEPT.lock().unwrap_or_else(PoisonError::into_inner).get(&key) {
        return known.clone();
    }
    let env = Env {
        root,
        runner: &Within,
        data_dirs: data_dirs(),
        user_units: config_dir().with_file_name("systemd/user"),
        today: jiff::Zoned::now().date(),
    };
    let about = Arc::new(env.about(target));
    KEPT.lock()
        .unwrap_or_else(PoisonError::into_inner)
        .insert(key, about.clone());
    about
}

/// What systemd says rests on a unit; targets only say when it starts.
pub fn units_line(wanted_by: &[String]) -> Option<String> {
    let names: Vec<String> = wanted_by
        .iter()
        .filter(|n| !n.ends_with(".target"))
        .map(|n| unescape(n))
        .collect();
    (!names.is_empty()).then(|| {
        format!(
            "systemd: {} {} it.",
            listed(&names),
            verb(names.len(), "asks for", "ask for")
        )
    })
}

fn verb(n: usize, one: &'static str, many: &'static str) -> &'static str {
    if n == 1 { one } else { many }
}

fn listed(names: &[String]) -> String {
    let shown = names.iter().take(NAMED).cloned().collect::<Vec<_>>().join(", ");
    match names.len().saturating_sub(NAMED) {
        0 => shown,
        more => format!("{shown} and {more} more"),
    }
}

fn day(date: Date, today: Date) -> String {
    let year = if date.year() == today.year() {
        String::new()
    } else {
        format!(" {}", date.year())
    };
    format!("{}{year}", date.strftime("%-d %B"))
}

fn need(record: &Record, today: Date) -> String {
    let mut out = Vec::new();
    let on = record
        .installed
        .map(|d| format!(" on {}", day(d, today)))
        .unwrap_or_default();
    if record.base {
        out.push("Part of the base system. Without it this computer may not start.".to_owned());
    } else {
        out.extend(record.uses.iter().flatten().cloned());
        match record.chosen {
            Some(true) => out.push(format!("You, or whoever set up this computer, installed it{on}.")),
            Some(false) => out.push(format!(
                "It was installed{on} as a dependency of something else, not by name."
            )),
            None => {
                if !on.is_empty() {
                    out.push(format!("It was installed{on}."));
                }
                out.push("It isn't recorded whether someone chose it or it came with something else.".to_owned());
            }
        }
    }
    let n = record.needed_by.len();
    if n > 0 {
        let count = if n == 1 {
            "1 installed package".to_owned()
        } else {
            format!("{n} installed packages")
        };
        out.push(format!(
            "{count} {} it: {}.",
            verb(n, "needs", "need"),
            listed(&record.needed_by)
        ));
    } else if !record.base {
        match &record.uses {
            None => out.push("Whether the computer itself uses it couldn't be checked.".to_owned()),
            Some(uses) if uses.is_empty() => {
                out.push("No other installed package asks for it. You may still use it yourself.".to_owned());
            }
            Some(_) => {}
        }
        if !record.used_by.is_empty() {
            out.push(format!("{} can use it as an extra.", listed(&record.used_by)));
        }
    }
    out.join(" ")
}

fn outside(folder: &Path) -> String {
    format!(
        "Not from a package: it is in {}. The package manager did not put it there, so what needs it isn't known.",
        folder.display()
    )
}

pub fn is_interpreter(name: &str) -> bool {
    let bare = name.trim_end_matches(|c: char| c.is_ascii_digit() || c == '.');
    matches!(
        bare,
        "python" | "node" | "nodejs" | "bash" | "sh" | "dash" | "zsh" | "fish" | "java" | "perl" | "ruby" | "php"
    )
}

#[derive(Debug, PartialEq)]
pub enum Runs<'a> {
    File(&'a str),
    Module(&'a str),
    Nothing,
}

/// What an interpreter was told to run.
pub fn script<'a>(interpreter: &str, args: impl Iterator<Item = &'a str>) -> Runs<'a> {
    let python = interpreter.starts_with("python");
    let java = interpreter == "java";
    let mut rest = args.skip(1);
    while let Some(arg) = rest.next() {
        match arg {
            "-jar" if java => return rest.next().map_or(Runs::Nothing, Runs::File),
            "-m" if python => return rest.next().map_or(Runs::Nothing, Runs::Module),
            "-c" | "-e" => return Runs::Nothing,
            "-W" | "-X" if python => drop(rest.next()),
            "-cp" | "-classpath" if java => drop(rest.next()),
            "-r" | "--require" | "--rcfile" | "--init-file" | "-o" => drop(rest.next()),
            "--" => return rest.next().map_or(Runs::Nothing, Runs::File),
            a if a.starts_with(['-', '+']) => {}
            // without -jar it is a class name, not a file
            _ if java => return Runs::Nothing,
            a => return Runs::File(a),
        }
    }
    Runs::Nothing
}

fn file_name(path: &Path) -> String {
    path.file_name().unwrap_or_default().to_string_lossy().into_owned()
}

/// `name-version` out of a store folder such as `<hash>-ripgrep-14.1.0`.
fn nix(path: &str) -> Option<(String, Option<String>)> {
    let folder = path.strip_prefix("/nix/store/")?.split('/').next()?;
    let rest = folder.split_once('-')?.1;
    let version = rest
        .match_indices('-')
        .find(|(i, _)| rest[i + 1..].starts_with(|c: char| c.is_ascii_digit()));
    Some(match version {
        Some((i, _)) => (rest[..i].to_owned(), Some(rest[i + 1..].to_owned())),
        None => (rest.to_owned(), None),
    })
}

fn titled(name: &str, comment: Option<&str>) -> String {
    match comment.filter(|c| !c.is_empty()) {
        Some(comment) => format!("{name}: {comment}"),
        None => name.to_owned(),
    }
}

fn package_line(name: &str, version: Option<&str>, summary: Option<&str>) -> String {
    let version = version.map(|v| format!(" {v}")).unwrap_or_default();
    titled(&format!("{name}{version}"), summary)
}

impl Env<'_> {
    fn at(&self, path: &str) -> PathBuf {
        self.root.join(path.trim_start_matches('/'))
    }

    fn about(&self, target: &Target) -> About {
        match target {
            Target::Unit { fragment } => self.unit(fragment.as_deref()),
            Target::Process {
                pid,
                comm,
                exe,
                cmdline,
                kernel,
            } => {
                if *kernel {
                    return About {
                        answer: "Part of the Linux kernel itself, not a separate program. It cannot be removed.".into(),
                        ..About::default()
                    };
                }
                self.process(*pid, comm, exe.as_deref(), cmdline)
            }
        }
    }

    fn unit(&self, fragment: Option<&str>) -> About {
        let said = |answer: &str| About {
            answer: answer.to_owned(),
            ..About::default()
        };
        let Some(path) = fragment else {
            return said("It has no unit file, so where it came from isn't known.");
        };
        if path.starts_with("/run/systemd/generator") {
            return said(
                "systemd made it from another file, such as fstab or an autostart entry. No package ships it.",
            );
        }
        if path.starts_with("/run/systemd/transient") {
            return said("A program made it for this run only. It is gone after a restart.");
        }
        self.file(Path::new(path), None, None)
    }

    fn args(&self, pid: u32, cmdline: &str) -> Vec<String> {
        // the file keeps arguments with spaces apart, which the joined command line cannot
        let raw = fs::read(self.at(&format!("proc/{pid}/cmdline"))).unwrap_or_default();
        let args: Vec<String> = raw
            .split(|b| *b == 0)
            .filter(|a| !a.is_empty())
            .map(|a| String::from_utf8_lossy(a).into_owned())
            .collect();
        if args.is_empty() {
            cmdline.split_whitespace().map(str::to_owned).collect()
        } else {
            args
        }
    }

    fn process(&self, pid: u32, comm: &str, exe: Option<&str>, cmdline: &str) -> About {
        if let Some(about) = self.flatpak(pid) {
            return about;
        }
        let args = self.args(pid, cmdline);
        let mut notes = Vec::new();
        let path = match exe {
            Some(exe) => match exe.strip_suffix(" (deleted)") {
                Some(path) => {
                    notes.push(if self.at(path).exists() {
                        "Its file was replaced, by an update or a change, after it started. It runs the old one until \
                         it is restarted."
                            .to_owned()
                    } else {
                        "Its file was deleted after it started.".to_owned()
                    });
                    path.to_owned()
                }
                None => exe.to_owned(),
            },
            None => match args.first().filter(|a| a.starts_with('/') && self.at(a).is_file()) {
                Some(first) => {
                    notes.push(
                        "Going by its command line: the program file itself can't be seen without administrator rights."
                            .to_owned(),
                    );
                    first.clone()
                }
                None => {
                    return About {
                        answer: "Its program file can't be seen without administrator rights, so what it belongs to \
                                 isn't known."
                            .into(),
                        ..About::default()
                    };
                }
            },
        };
        let path = PathBuf::from(path);
        if let Some(mut about) = self.appimage(pid, &path) {
            about.notes = notes;
            return about;
        }
        let name = file_name(&path);
        let interpreter = if is_interpreter(&name) {
            name.clone()
        } else {
            String::new()
        };
        let mut about = match (!interpreter.is_empty()).then(|| script(&interpreter, args.iter().map(String::as_str))) {
            Some(Runs::File(file)) => {
                let full = if file.starts_with('/') {
                    Some(PathBuf::from(file))
                } else {
                    fs::read_link(self.at(&format!("proc/{pid}/cwd")))
                        .ok()
                        .map(|cwd| cwd.join(file))
                };
                match full.filter(|f| self.at(&f.to_string_lossy()).is_file()) {
                    Some(full) => {
                        notes.push(format!("It is the script {}, run by {interpreter}.", full.display()));
                        self.file(&full, Some(&file_name(&full)), Some(pid))
                    }
                    None => {
                        notes.push(format!(
                            "It runs the script {file}, which wasn't found. What follows is about {interpreter}."
                        ));
                        self.file(&path, None, Some(pid))
                    }
                }
            }
            Some(Runs::Module(module)) => {
                notes.push(format!(
                    "It runs the Python module {module}. What follows is about {interpreter}."
                ));
                self.file(&path, None, Some(pid))
            }
            Some(Runs::Nothing) => self.file(&path, None, Some(pid)),
            None => self.file(&path, Some(if name.is_empty() { comm } else { &name }), Some(pid)),
        };
        notes.append(&mut about.notes);
        about.notes = notes;
        about
    }

    fn file(&self, path: &Path, program: Option<&str>, pid: Option<u32>) -> About {
        let text = path.to_string_lossy();
        if let Some(about) = self.snap(&text) {
            return about;
        }
        let title = program.and_then(|p| self.desktop(p));
        if let Some((name, version)) = nix(&text) {
            return About {
                title,
                package: Some(package_line(&name, version.as_deref(), None)),
                answer: "It comes from the Nix store. What needs it isn't looked up.".into(),
                ..About::default()
            };
        }
        let folder = path.parent().unwrap_or(path);
        let name = match owner(self.root, self.runner, path) {
            Ok(Some(name)) => name,
            Ok(None) => {
                return About {
                    title,
                    answer: outside(folder),
                    ..About::default()
                };
            }
            Err(why) => {
                return About {
                    title,
                    answer: format!("Its package couldn't be looked up: {why}."),
                    ..About::default()
                };
            }
        };
        let graph = self.graph();
        let at = At {
            root: self.root,
            runner: self.runner,
            user_units: &self.user_units,
            but: pid,
        };
        match graph.as_ref().as_ref().map(|g| g.record(&name, &at)) {
            Ok(Some(record)) => About {
                title,
                package: Some(package_line(&name, Some(&record.version), Some(&record.summary))),
                answer: need(&record, self.today),
                notes: vec![],
            },
            Ok(None) => About {
                title,
                package: Some(name),
                answer: "The package database says no more about it, so what needs it isn't known.".into(),
                notes: vec![],
            },
            Err(why) => About {
                title,
                package: Some(name),
                answer: format!("What needs it couldn't be checked: {why}."),
                notes: vec![],
            },
        }
    }

    fn graph(&self) -> Arc<Result<Graph, String>> {
        if cfg!(any(test, feature = "test-support")) {
            return Arc::new(Graph::read(self.root, self.runner));
        }
        let stamp = graph::stamp(self.root);
        let mut kept = GRAPH.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some((at, graph)) = kept.as_ref()
            && *at == stamp
        {
            return graph.clone();
        }
        let graph = Arc::new(Graph::read(self.root, self.runner));
        *kept = Some((stamp, graph.clone()));
        graph
    }

    fn desktop(&self, program: &str) -> Option<String> {
        let program = program.to_lowercase();
        let mut found = Vec::new();
        for dir in &self.data_dirs {
            let Ok(entries) = fs::read_dir(
                self.root
                    .join(dir.strip_prefix("/").unwrap_or(dir))
                    .join("applications"),
            ) else {
                continue;
            };
            for path in entries.flatten().map(|e| e.path()) {
                let Some(stem) = path.file_name().and_then(|n| n.to_str()?.strip_suffix(".desktop")) else {
                    continue;
                };
                let named = stem.to_lowercase();
                let exact = named == program || named.ends_with(&format!(".{program}"));
                let Ok(text) = fs::read_to_string(&path) else { continue };
                let (name, comment, exec, hidden) = entry(&text);
                if let Some(name) = name.filter(|_| !hidden && exec.and_then(exec_name) == Some(program.clone())) {
                    found.push((exact, titled(name, comment)));
                }
            }
            if found.iter().any(|f| f.0) {
                break;
            }
        }
        // several entries that only run the program are as likely to be other apps built on it
        match found.iter().find(|f| f.0) {
            Some(f) => Some(f.1.clone()),
            None => (found.len() == 1).then(|| found.remove(0).1),
        }
    }

    fn flatpak(&self, pid: u32) -> Option<About> {
        let info = fs::read_to_string(self.at(&format!("proc/{pid}/root/.flatpak-info"))).ok()?;
        let id = info
            .lines()
            .skip_while(|l| *l != "[Application]")
            .find_map(|l| l.strip_prefix("name="))?;
        if !id.starts_with(|c: char| c.is_ascii_alphanumeric()) {
            return None;
        }
        let ran = self.runner.run("flatpak", &["info", id]).ok().filter(|r| r.ok);
        let out = ran.map(|r| r.stdout).unwrap_or_default();
        let mut lines = out.lines().map(str::trim).filter(|l| !l.is_empty());
        let title = lines
            .next()
            .filter(|l| !l.contains(": "))
            .map(|l| match l.split_once(" - ") {
                Some((name, comment)) => titled(name, Some(comment)),
                None => l.to_owned(),
            });
        let version = lines.find_map(|l| l.strip_prefix("Version:")).map(str::trim);
        Some(About {
            title,
            package: Some(package_line(id, version, None)),
            notes: vec![],
            answer: "A Flatpak app, installed apart from the system's packages. The system does not depend on it."
                .into(),
        })
    }

    fn snap(&self, path: &str) -> Option<About> {
        let name = path.strip_prefix("/snap/")?.split('/').next()?;
        let yaml = fs::read_to_string(self.at(&format!("snap/{name}/current/meta/snap.yaml"))).ok()?;
        let value = |key: &str| {
            yaml.lines()
                .find_map(|l| l.strip_prefix(key)?.strip_prefix(':'))
                .map(|v| v.trim().trim_matches(['"', '\'']))
        };
        let answer = match value("type") {
            Some("base" | "snapd" | "os" | "kernel" | "gadget") => {
                "A Snap that other Snaps run on top of. They may stop working without it."
            }
            _ => "A Snap, installed apart from the system's packages. The system does not depend on it.",
        };
        Some(About {
            package: Some(package_line(name, value("version"), value("summary"))),
            answer: answer.into(),
            ..About::default()
        })
    }

    fn appimage(&self, pid: u32, path: &Path) -> Option<About> {
        let text = path.to_string_lossy();
        let is = |p: &str| p.to_lowercase().ends_with(".appimage");
        let file = if is(&text) {
            text.into_owned()
        } else if text.starts_with("/tmp/.mount_") {
            let environ = fs::read(self.at(&format!("proc/{pid}/environ"))).unwrap_or_default();
            environ
                .split(|b| *b == 0)
                .find_map(|v| v.strip_prefix(b"APPIMAGE="))
                .map_or_else(|| text.into_owned(), |v| String::from_utf8_lossy(v).into_owned())
        } else {
            return None;
        };
        Some(About {
            answer: format!(
                "An AppImage, {file}: one file that runs without being installed, so no package keeps track of it."
            ),
            ..About::default()
        })
    }
}

fn entry(text: &str) -> (Option<&str>, Option<&str>, Option<&str>, bool) {
    let (mut name, mut comment, mut exec, mut hidden) = (None, None, None, false);
    let mut inside = false;
    for line in text.lines().map(str::trim) {
        if line.starts_with('[') {
            inside = line == "[Desktop Entry]";
        } else if let Some((key, value)) = line.split_once('=').filter(|_| inside) {
            match key.trim() {
                "Name" => name = Some(value.trim()),
                "Comment" => comment = Some(value.trim()),
                "Exec" => exec = Some(value.trim()),
                "NoDisplay" | "Hidden" => hidden |= value.trim() == "true",
                _ => {}
            }
        }
    }
    (name, comment, exec, hidden)
}
