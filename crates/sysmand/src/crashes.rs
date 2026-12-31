use std::collections::{BTreeMap, HashSet};
use std::io::Read;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use jiff::tz::TimeZone;
use journal::Entry;
use journal::categories::ids;
use schema::startup::clean;
use serde::{Deserialize, Serialize};

use crate::daemon::unix_now;
use crate::listeners::clock;
use crate::ports::stable;
use crate::quiet::day_end;
use crate::sys::Sys;

/// The journal fields read beside those every entry is read with.
pub const FIELDS: [&str; 4] = [
    "COREDUMP_UID",
    "COREDUMP_EXE",
    "COREDUMP_TIMESTAMP",
    "COREDUMP_PROC_STATUS",
];
pub const FRESH_S: i64 = 120;
const NAME_MAX: usize = 60;
/// What `/proc/<pid>/comm` keeps of a name, in bytes.
const COMM_MAX: usize = 15;
const DESKTOP_FILE_MAX: u64 = 1 << 20;
const SCRIPT_MAX: u64 = 64 * 1024;
const PASSING: [&str; 4] = ["/tmp/", "/var/tmp/", "/dev/shm/", "/run/"];
const INSTALLED: [&str; 5] = ["/usr/", "/opt/", "/app/", "/nix/store/", "/gnu/store/"];

/// Whether something that happened at `t` is news, also right after the clock was set.
pub fn fresh(t: i64) -> bool {
    (unix_now() as i64 - t).abs() <= FRESH_S
}

/// A program with an entry in the menu of applications.
#[derive(Debug, PartialEq)]
pub struct App {
    pub name: String,
    /// What it is told and silenced by.
    pub program: String,
    /// Its file and `comm`, to find it running again; empty when they could be another app's.
    pub exe: String,
    pub comm: String,
    /// When it crashed; it is logged once its memory is saved, which can take a while.
    pub died: i64,
}

/// Tells the crashes of this user's apps from all others.
pub struct Crashes {
    sys: Sys,
    uid: u32,
    home: PathBuf,
    data: Vec<PathBuf>,
    path: Vec<PathBuf>,
}

impl Crashes {
    pub fn of_user(sys: Sys) -> Self {
        let dirs = |name: &str, default: &str| -> Vec<PathBuf> {
            let set = std::env::var(name).ok().filter(|v| !v.is_empty());
            std::env::split_paths(&set.unwrap_or_else(|| default.into()))
                .filter(|d| d.is_absolute())
                .collect()
        };
        let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
        let mut data = dirs("XDG_DATA_HOME", "");
        if data.is_empty() {
            data.push(home.join(".local/share"));
        }
        data.push(home.join(".local/share/flatpak/exports/share"));
        data.extend(dirs("XDG_DATA_DIRS", "/usr/local/share:/usr/share"));
        data.push("/var/lib/flatpak/exports/share".into());
        let mut path = dirs("PATH", "/usr/local/bin:/usr/bin");
        path.push(home.join(".local/bin"));
        Self {
            sys,
            // SAFETY: geteuid has no preconditions and cannot fail.
            uid: unsafe { libc::geteuid() },
            home,
            data,
            path,
        }
    }

    pub fn app(&self, e: &Entry) -> Option<App> {
        if e.get("MESSAGE_ID") != Some(ids::COREDUMP) || !fresh((e.t_us / 1_000_000) as i64) {
            return None;
        }
        self.judge(e)
    }

    fn judge(&self, e: &Entry) -> Option<App> {
        // journald sets the unit itself, so nobody else can log a crash that did not happen
        if !e.get("_SYSTEMD_UNIT")?.starts_with("systemd-coredump@") || e.get("COREDUMP_UID")?.parse() != Ok(self.uid) {
            return None;
        }
        let exe = alive(e.get("COREDUMP_EXE")?);
        if self.is_part(e, exe) {
            return None;
        }
        let comm = e.get("COREDUMP_COMM").unwrap_or_default();
        let (name, program) = self.known(exe, comm, e.get("COREDUMP_USER_UNIT").unwrap_or_default())?;
        let boxed = program.starts_with("flatpak:");
        let died = e.get("COREDUMP_TIMESTAMP").and_then(|t| t.parse::<i64>().ok());
        Some(App {
            name: clean(&name).trim().chars().take(NAME_MAX).collect(),
            program: clean(&stable(&program)),
            exe: if boxed { String::new() } else { exe.to_owned() },
            comm: comm.to_owned(),
            died: died.map_or((e.t_us / 1_000_000) as i64, |us| us / 1_000_000),
        })
    }

    /// Whether it was a process of an app that goes on, such as a browser's tab.
    fn is_part(&self, e: &Entry, exe: &str) -> bool {
        let status = e.get("COREDUMP_PROC_STATUS").unwrap_or_default();
        status
            .lines()
            .find_map(|l| l.strip_prefix("PPid:")?.trim().parse().ok())
            .and_then(|parent: u32| exe_of(&self.sys, parent))
            .is_some_and(|parent| parent == exe)
    }

    /// The app's name, and the program it is.
    fn known(&self, exe: &str, comm: &str, unit: &str) -> Option<(String, String)> {
        if !exe.starts_with('/') || PASSING.iter().any(|dir| exe.starts_with(dir)) {
            return None;
        }
        let installed = INSTALLED.iter().any(|dir| exe.starts_with(dir));
        if !installed && self.is_built_here(Path::new(exe)) {
            return None;
        }
        let entries = self.entries();
        if let Some(id) = flatpak_id(unit) {
            let app = entries
                .into_iter()
                .find(|e| e.flatpak.as_deref() == Some(id.as_str()))?;
            return exe.starts_with("/app/").then(|| (app.name, format!("flatpak:{id}")));
        }
        let real = self.sys.path(exe).canonicalize().ok();
        let root = self.sys.path("/").canonicalize().ok()?;
        let program = |entry: &Launcher| {
            let file = self.find(&entry.program)?;
            if Some(&file) == real.as_ref() {
                return Some(exe.to_owned());
            }
            let text = head(&file, SCRIPT_MAX).filter(|t| installed && t.starts_with("#!"))?;
            if !is_called(&file, comm) {
                return self.starts(&file, &text, Path::new(exe)).then(|| exe.to_owned());
            }
            // an interpreter is the program of many scripts
            Some(match Path::new(exe).parent()?.ends_with("bin") {
                true => format!("/{}", file.strip_prefix(&root).ok()?.display()),
                false => exe.to_owned(),
            })
        };
        let mut found: Vec<_> = entries.into_iter().filter_map(|e| Some((program(&e)?, e))).collect();
        found.sort_by_key(|(_, e)| (unlike(exe, &e.id, &e.name), e.args));
        found.into_iter().next().map(|(program, e)| (e.name, program))
    }

    /// Whether the script `text` in `file` names `exe`, by its whole path or as what lies beside it.
    fn starts(&self, file: &Path, text: &str, exe: &Path) -> bool {
        let (Some(dir), Some(name)) = (exe.parent(), exe.file_name().and_then(|n| n.to_str())) else {
            return false;
        };
        // a shell in a folder of all programs is named by scripts that have nothing to do with it
        if dir.ends_with("bin") {
            return false;
        }
        let beside = self.sys.path(dir).canonicalize().ok().as_deref() == file.parent();
        let what = if beside {
            format!("/{name}")
        } else {
            format!("{}/{name}", dir.display())
        };
        text.match_indices(&what).any(|(at, _)| {
            let next = text[at + what.len()..].chars().next();
            next.is_none_or(|c| !(c.is_alphanumeric() || "-_./".contains(c)))
        })
    }

    /// Whether a program of the user lies in a build folder or among sources.
    fn is_built_here(&self, exe: &Path) -> bool {
        exe.ancestors()
            .skip(1)
            .take_while(|dir| *dir != self.home && *dir != Path::new("/"))
            .any(|dir| {
                ["CACHEDIR.TAG", ".git"]
                    .iter()
                    .any(|f| self.sys.path(dir.join(f)).exists())
            })
    }

    fn find(&self, program: &str) -> Option<PathBuf> {
        if program.starts_with('/') {
            return self.sys.path(program).canonicalize().ok();
        }
        self.path
            .iter()
            .find_map(|dir| self.sys.path(dir.join(program)).canonicalize().ok())
    }

    /// The applications a person can start from the menu; the first file of a name stands for the others.
    fn entries(&self) -> Vec<Launcher> {
        let mut seen = HashSet::new();
        let mut found = Vec::new();
        for dir in &self.data {
            let dir = dir.join("applications");
            for file in self.sys.list(&dir) {
                let Some(id) = file.strip_suffix(".desktop") else {
                    continue;
                };
                if seen.insert(id.to_owned())
                    && let Some(text) = head(&self.sys.path(dir.join(&file)), DESKTOP_FILE_MAX)
                {
                    found.extend(Launcher::parse(id, &text));
                }
            }
        }
        found
    }
}

/// The path of a program that was replaced by an update while it ran.
fn alive(exe: &str) -> &str {
    exe.strip_suffix(" (deleted)").unwrap_or(exe)
}

fn exe_of(sys: &Sys, pid: u32) -> Option<String> {
    let exe = std::fs::read_link(sys.path(format!("/proc/{pid}/exe"))).ok()?;
    Some(alive(exe.to_str()?).to_owned())
}

/// The first bytes of a regular file, as text.
fn head(path: &Path, most: u64) -> Option<String> {
    if !std::fs::metadata(path).ok()?.is_file() {
        return None;
    }
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .ok()?
        .take(most)
        .read_to_end(&mut bytes)
        .ok()?;
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

fn is_called(file: &Path, comm: &str) -> bool {
    let name = file.file_name().unwrap_or_default().as_encoded_bytes();
    !comm.is_empty() && &name[..name.len().min(COMM_MAX)] == comm.as_bytes()
}

fn flatpak_id(unit: &str) -> Option<String> {
    let (id, _) = unit
        .strip_prefix("app-flatpak-")?
        .strip_suffix(".scope")?
        .rsplit_once('-')?;
    Some(id.replace("\\x2d", "-"))
}

/// What is needed of a `.desktop` file.
#[derive(Debug, PartialEq)]
struct Launcher {
    id: String,
    name: String,
    program: String,
    args: usize,
    flatpak: Option<String>,
}

impl Launcher {
    /// None for what is not in the menu, and for what runs in a terminal, which shows a crash itself.
    fn parse(id: &str, text: &str) -> Option<Self> {
        let mut keys = BTreeMap::new();
        let mut inside = false;
        for line in text.lines().map(str::trim) {
            if line.starts_with('[') {
                inside = line == "[Desktop Entry]";
            } else if inside && let Some((key, value)) = line.split_once('=') {
                keys.entry(key.trim()).or_insert(value.trim());
            }
        }
        let is = |key: &str| keys.get(key) == Some(&"true");
        if keys.get("Type") != Some(&"Application") || is("Hidden") || is("NoDisplay") || is("Terminal") {
            return None;
        }
        let name = keys.get("Name").filter(|n| !n.is_empty())?.to_string();
        let mut words = words(keys.get("Exec")?).into_iter().peekable();
        if words.peek().is_some_and(|w| w == "env" || w.ends_with("/env")) {
            words.next();
            while words.next_if(|w| w.contains('=') || w.starts_with('-')).is_some() {}
        }
        let program = words.next()?;
        let args: Vec<String> = words.filter(|w| !w.starts_with('%')).collect();
        let flatpak = keys.get("X-Flatpak").map(|id| id.to_string());
        // `sh -c …` or `steam steam://…` is the program of many entries, and a crash of it is none of theirs
        if flatpak.is_none() && args.iter().any(|a| !a.starts_with('-')) && unlike(&program, id, &name) == 2 {
            return None;
        }
        Some(Self {
            id: id.to_owned(),
            name,
            program,
            args: args.len(),
            flatpak,
        })
    }
}

/// 0 for an entry named as its program is, 1 for one with that word in its name or id, 2 for any other.
fn unlike(program: &str, id: &str, name: &str) -> u8 {
    let program = Path::new(program).file_name().unwrap_or_default().to_string_lossy();
    let same = |text: &str| {
        let plain = text
            .chars()
            .filter(|c| c.is_alphanumeric())
            .flat_map(char::to_lowercase);
        plain.eq(program
            .chars()
            .filter(|c| c.is_alphanumeric())
            .flat_map(char::to_lowercase))
    };
    let mut words = id.split(['.', '-', '_']).chain(name.split_whitespace()).chain([id]);
    match same(name) {
        true => 0,
        false if words.any(same) => 1,
        false => 2,
    }
}

/// The words of an `Exec` line.
fn words(exec: &str) -> Vec<String> {
    let mut out = Vec::new();
    let (mut word, mut started, mut quoted) = (String::new(), false, false);
    let mut chars = exec.chars();
    while let Some(c) = chars.next() {
        match c {
            '"' => (quoted, started) = (!quoted, true),
            '\\' => {
                word.extend(chars.next());
                started = true;
            }
            c if c.is_whitespace() && !quoted => {
                if std::mem::take(&mut started) {
                    out.push(std::mem::take(&mut word));
                }
            }
            c => {
                word.push(c);
                started = true;
            }
        }
    }
    if started {
        out.push(word);
    }
    out
}

/// The processes of `uid`.
pub fn own_processes(sys: &Sys, uid: u32) -> impl Iterator<Item = u32> {
    let mine = move |pid: &u32| std::fs::metadata(sys.path(format!("/proc/{pid}"))).is_ok_and(|m| m.uid() == uid);
    sys.list("/proc")
        .into_iter()
        .filter_map(|d| d.parse().ok())
        .filter(mine)
}

/// Whether a program was started after `died`; what an instance that was there before starts does not count.
pub fn runs_again(sys: &Sys, uid: u32, exe: &str, comm: &str, died: i64) -> bool {
    let Ok((boot, ticks)) = clock(sys) else {
        return false;
    };
    let started = |pid: u32| {
        let stat = sys.read_opt(format!("/proc/{pid}/stat"))?;
        let (called, rest) = stat.split_once('(')?.1.rsplit_once(')')?;
        let fields: Vec<&str> = rest.split_whitespace().collect();
        let parent = exe_of(sys, fields.get(1)?.parse().ok()?);
        (called == comm && parent.as_deref() != Some(exe))
            .then_some(boot + fields.get(19)?.parse::<u64>().ok()? / ticks)
    };
    // the boot time is only known to the second
    !exe.is_empty()
        && own_processes(sys, uid)
            .filter(|pid| exe_of(sys, *pid).as_deref() == Some(exe))
            .any(|pid| started(pid).is_some_and(|t| t as i64 + 1 >= died))
}

/// The programs told of lately, each with when and until when it is not told again. By a number, so that a deleted
/// history is not still named here.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Told(BTreeMap<u32, (i64, i64)>);

impl Told {
    pub fn read(saved: Option<&str>) -> Self {
        saved.and_then(|s| serde_json::from_str(s).ok()).unwrap_or_default()
    }

    pub fn lately(&mut self, program: &str, now: i64, zone: TimeZone) -> bool {
        self.0.retain(|_, (since, until)| {
            // the clock was set back, which must neither tell again nor keep it quiet for a year
            if now < *since {
                (*since, *until) = (now, day_end(now as f64, zone.clone()));
            }
            now < *until
        });
        self.0.contains_key(&crc32fast::hash(program.as_bytes()))
    }

    pub fn note(&mut self, program: &str, now: i64, zone: TimeZone) {
        let until = day_end(now as f64, zone);
        self.0.insert(crc32fast::hash(program.as_bytes()), (now, until));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "reads this machine's journal"]
    fn what_this_machine_would_have_told() {
        use journal::reader::{Fields, Filter, Journal, Seek};
        let days: i64 = 30;
        let mut journal = Journal::open().unwrap();
        journal
            .set_filter(&Filter::default().any([("MESSAGE_ID", ids::COREDUMP)]))
            .unwrap();
        let from = unix_now() as i64 - days * 86400;
        journal.seek(Seek::Realtime(from as u64 * 1_000_000)).unwrap();
        let fields: Vec<&str> = journal::categories::INDEX_FIELDS
            .iter()
            .copied()
            .chain(FIELDS)
            .collect();
        let crashes = Crashes::of_user(Sys::host());
        let mut told = Told::default();
        let (mut all, mut apps) = (0, 0);
        while let Some(e) = journal.next(Fields::Only(&fields)).unwrap() {
            all += 1;
            let Some(app) = crashes.judge(&e) else { continue };
            apps += 1;
            let t = (e.t_us / 1_000_000) as i64;
            let again = told.lately(&app.program, t, TimeZone::system());
            if !again {
                told.note(&app.program, t, TimeZone::system());
            }
            let at = jiff::Timestamp::from_second(t).unwrap().to_zoned(TimeZone::system());
            println!(
                "{} {} {app:?}",
                at.strftime("%m-%d %H:%M"),
                if again { "    " } else { "TOLD" }
            );
        }
        println!("{all} crashes in {days} days, {apps} of apps");
    }
}
