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

    #[cfg(test)]
    pub fn at(sys: Sys, uid: u32) -> Self {
        Self {
            sys,
            uid,
            home: "/home/ana".into(),
            data: ["/home/ana/.local/share", "/usr/share", "/var/lib/flatpak/exports/share"]
                .map(PathBuf::from)
                .to_vec(),
            path: vec!["/usr/bin".into()],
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
pub mod tests {
    use std::os::unix::fs::symlink;

    use super::*;
    use crate::testutil::Fixture;

    const FIREFOX: &str = "/usr/lib/firefox/firefox";

    fn entry(name: &str, exec: &str, more: &str) -> String {
        format!(
            "[Desktop Entry]\nType=Application\nName={name}\nName[de]=x\nExec={exec}\n{more}\n[Desktop Action a]\nName=New Window\nExec=other\n"
        )
    }

    struct Machine {
        root: Fixture,
        crashes: Crashes,
    }

    impl Machine {
        /// A computer with some apps, each started in another of the usual ways.
        fn new() -> Self {
            let app = |id: &str| format!("usr/share/applications/{id}.desktop");
            let root = Fixture::new()
                .file(&app("firefox"), &entry("Firefox", "firefox %u", ""))
                .file("usr/bin/firefox", "#!/bin/sh\nexec /usr/lib/firefox/firefox \"$@\"\n")
                .file("usr/lib/firefox/firefox", "ELF")
                .file("usr/lib/firefox/firefox-probe", "ELF")
                .file(&app("web"), &entry("Web", "env A=b \"web\" --new-window %U", ""))
                .file(
                    "opt/web/start",
                    "#!/bin/bash\nHERE=$(dirname $0)\nexec \"$HERE/web\" $@\n",
                )
                .file("opt/web/web", "ELF")
                .file("opt/web/web-helper", "ELF")
                .file("opt/web/we", "ELF")
                .file(&app("scratch"), &entry("Scratch", "/tmp/t/scratch", ""))
                .file("tmp/t/scratch", "ELF")
                .file(
                    &app("org.example.Notes"),
                    &entry("Notes", "/usr/bin/notes-applet-long", ""),
                )
                .file("usr/bin/notes-applet-long", "#!/usr/bin/python3\nimport notes\n")
                .file("usr/bin/python3", "ELF")
                .file("usr/bin/bash", "ELF")
                .file(&app("office"), &entry("Office", "office %U", ""))
                .file(&app("office-writer"), &entry("Writer", "office --writer %U", ""))
                .file("usr/bin/office", "ELF")
                .file(&app("menu"), &entry("Menu", "bash -c \"menu | run\"", ""))
                .file(&app("shot"), &entry("Shot", "shot open %f", ""))
                .file("usr/bin/shot", "ELF")
                .file(&app("top"), &entry("Top", "top", "Terminal=true"))
                .file("usr/bin/top", "ELF")
                .file(&app("part"), &entry("Part", "part", "NoDisplay=true"))
                .file("usr/bin/part", "ELF")
                .file(&app("gone"), &entry("Gone", "gone", ""))
                .file(
                    "home/ana/.local/share/applications/gone.desktop",
                    &entry("Gone", "gone", "Hidden=true"),
                )
                .file("usr/bin/gone", "ELF")
                .file(
                    "home/ana/.local/share/applications/mine.desktop",
                    &entry("Mine", "/home/ana/apps/mine", ""),
                )
                .file("home/ana/apps/mine", "ELF")
                .file(
                    "home/ana/.local/share/applications/dev.desktop",
                    &entry("Dev", "/home/ana/src/dev/target/debug/dev", ""),
                )
                .file("home/ana/src/dev/target/debug/dev", "ELF")
                .file("home/ana/src/dev/target/CACHEDIR.TAG", "")
                .file("home/ana/.git/HEAD", "")
                .file(
                    "var/lib/flatpak/exports/share/applications/org.example.Draw.desktop",
                    &entry(
                        "Draw",
                        "/usr/bin/flatpak run org.example.Draw @@u %u @@",
                        "X-Flatpak=org.example.Draw",
                    ),
                )
                .file("tmp/t/firefox", "ELF")
                .file("proc/stat", "btime 1000\n");
            symlink("../../opt/web/start", root.path().join("usr/bin/web")).unwrap();
            let crashes = Crashes::at(root.sys(), 1000);
            Self { root, crashes }
        }

        fn told(&self, exe: &str, comm: &str, more: &[(&str, &str)]) -> Option<App> {
            self.crashes.app(&crash(unix_now() as i64, exe, comm, more))
        }

        fn name(&self, exe: &str, comm: &str) -> Option<String> {
            self.told(exe, comm, &[]).map(|a| a.name)
        }

        fn process(&self, pid: u32, parent: u32, exe: &str, comm: &str, started: i64) {
            let dir = self.root.path().join(format!("proc/{pid}"));
            std::fs::create_dir_all(&dir).unwrap();
            symlink(exe, dir.join("exe")).unwrap();
            // SAFETY: sysconf has no preconditions.
            let ticks = started * unsafe { libc::sysconf(libc::_SC_CLK_TCK) };
            let stat = format!("{pid} ({comm}) S {parent} {} {ticks} 0", ["0"; 17].join(" "));
            std::fs::write(dir.join("stat"), stat).unwrap();
        }
    }

    pub fn crash(t: i64, exe: &str, comm: &str, more: &[(&str, &str)]) -> Entry {
        let mut fields: BTreeMap<String, String> = [
            ("MESSAGE_ID", ids::COREDUMP),
            ("_SYSTEMD_UNIT", "systemd-coredump@3-48300-0.service"),
            ("COREDUMP_UID", "1000"),
            ("COREDUMP_COMM", comm),
            ("COREDUMP_EXE", exe),
        ]
        .iter()
        .chain(more)
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
        fields.insert("__CURSOR".into(), format!("{t}{exe}"));
        Entry {
            t_us: t as u64 * 1_000_000,
            fields,
        }
    }

    #[test]
    fn an_app_is_known_however_its_menu_entry_starts_it() {
        let m = Machine::new();
        for (exe, comm, name) in [
            (FIREFOX, "GeckoMain", "Firefox"),
            ("/opt/web/web", "web-main", "Web"),
            ("/usr/bin/python3", "notes-applet-lo", "Notes"),
            ("/usr/bin/office", "office", "Office"),
            ("/usr/bin/shot", "shot", "Shot"),
            ("/home/ana/apps/mine", "mine", "Mine"),
            // replaced by an update while it ran
            ("/usr/lib/firefox/firefox (deleted)", "GeckoMain", "Firefox"),
        ] {
            assert_eq!(m.name(exe, comm).as_deref(), Some(name), "{exe}");
        }
        let unit = [("COREDUMP_USER_UNIT", "app-flatpak-org.example.Draw-4242.scope")];
        let draw = m.told("/app/bin/draw", "draw", &unit).unwrap();
        assert_eq!(
            (draw.name.as_str(), draw.program.as_str()),
            ("Draw", "flatpak:org.example.Draw")
        );
        assert_eq!(m.told("/usr/bin/bash", "bash", &unit), None, "a shell in its sandbox");
    }

    #[test]
    fn what_is_no_app_of_the_menu_is_not_told() {
        // on a developer's machine these are nearly all crashes there are
        let m = Machine::new();
        for (exe, comm, why) in [
            (
                "/tmp/t/firefox",
                "firefox",
                "a test in a temporary folder that has an app's name",
            ),
            (
                "/home/ana/src/dev/target/debug/dev",
                "dev",
                "a build, though the menu has it",
            ),
            ("/home/ana/src/x/build/probe", "probe", "no entry"),
            ("/usr/bin/bash", "sh", "a shell that a script started"),
            (
                "/usr/bin/bash",
                "bash",
                "the program of an entry that is about something else",
            ),
            ("/usr/bin/python3", "python3", "any script"),
            ("/usr/bin/top", "top", "the terminal shows it"),
            ("/usr/bin/part", "part", "a part of the desktop"),
            ("/usr/bin/gone", "gone", "the user took it out of the menu"),
            ("/usr/lib/firefox/firefox-probe", "firefox-probe", "Firefox goes on"),
            ("/opt/web/web-helper", "web-helper", "so does this"),
            ("/opt/web/we", "we", "and this, whose name another begins with"),
            (
                "/tmp/t/scratch",
                "scratch",
                "it will be gone tomorrow, though the menu has it",
            ),
            ("relative", "firefox", "no path"),
        ] {
            assert_eq!(m.told(exe, comm, &[]), None, "{exe}: {why}");
        }
    }

    #[test]
    fn a_crash_of_another_user_or_one_only_claimed_is_not_told() {
        let m = Machine::new();
        assert!(m.told(FIREFOX, "firefox", &[]).is_some());
        assert_eq!(m.told(FIREFOX, "firefox", &[("COREDUMP_UID", "1001")]), None);
        // any program can log these fields, but not from that unit
        assert_eq!(
            m.told(FIREFOX, "firefox", &[("_SYSTEMD_UNIT", "user@1000.service")]),
            None
        );
        assert_eq!(m.told(FIREFOX, "firefox", &[("MESSAGE_ID", ids::UNIT_FAILURE)]), None);
    }

    #[test]
    fn a_crash_read_late_or_from_before_the_clock_was_set_back_is_no_news() {
        let m = Machine::new();
        let now = unix_now() as i64;
        let told = |t| m.crashes.app(&crash(t, FIREFOX, "firefox", &[])).is_some();
        assert!(told(now - FRESH_S + 5));
        assert!(!told(now - FRESH_S - 5));
        assert!(
            !told(now + 6 * 3600),
            "yesterday's crash, when the clock was six hours ahead"
        );
    }

    #[test]
    fn a_tab_that_crashes_is_not_the_browser() {
        let m = Machine::new();
        m.process(70, 1, FIREFOX, "firefox", 10);
        m.process(71, 1, "/usr/bin/bash", "bash", 10);
        let child_of = |pid: u32| {
            let status = format!("Name:\tfirefox\nPid:\t90\nPPid:\t{pid}\n");
            m.told(FIREFOX, "firefox", &[("COREDUMP_PROC_STATUS", &status)])
        };
        assert_eq!(child_of(70), None);
        assert!(child_of(71).is_some());
        assert!(child_of(99).is_some(), "its parent is gone as well");
    }

    #[test]
    fn a_name_is_one_short_line_whatever_the_file_says() {
        let root = Fixture::new()
            .file(
                "usr/share/applications/x.desktop",
                &entry(&format!("a\u{202e}\u{7}b{}", "c".repeat(500)), "x", ""),
            )
            .file("usr/bin/x", "ELF");
        let m = Machine {
            crashes: Crashes::at(root.sys(), 1000),
            root,
        };
        let name = m.name("/usr/bin/x", "x").unwrap();
        assert!(
            name.starts_with("a  bccc") && name.chars().count() == NAME_MAX,
            "{name:?}"
        );
    }

    #[test]
    fn running_again_means_started_after_the_crash() {
        let m = Machine::new();
        // SAFETY: geteuid has no preconditions and cannot fail.
        let uid = unsafe { libc::geteuid() };
        let again = |exe, comm| runs_again(&m.root.sys(), uid, exe, comm, 1500);
        m.process(70, 1, FIREFOX, "firefox", 100);
        assert!(!again(FIREFOX, "firefox"), "another window that was there before");
        m.process(71, 70, FIREFOX, "firefox", 600);
        assert!(!again(FIREFOX, "firefox"), "a new tab of that one");
        m.process(72, 1, "/usr/bin/python3", "other", 600);
        assert!(!again("/usr/bin/python3", "notes-applet-lo"), "another script");
        m.process(73, 1, FIREFOX, "firefox", 600);
        assert!(again(FIREFOX, "firefox"));
        assert!(!runs_again(&m.root.sys(), uid + 1, FIREFOX, "firefox", 1500));
        assert!(!runs_again(&m.root.sys(), uid, "", "firefox", 1500));
    }

    #[test]
    fn a_program_is_told_once_a_day_also_around_midnight() {
        const HOUR: i64 = 3600;
        let midnight = 1_800_000_000 / 86400 * 86400;
        let mut told = Told::default();
        let noted = |t: i64| {
            let mut told = Told::default();
            told.note(FIREFOX, t, TimeZone::UTC);
            Told::read(Some(&serde_json::to_string(&told).unwrap()))
        };
        assert!(!told.lately(FIREFOX, midnight, TimeZone::UTC));
        let mut told = noted(midnight + 10 * HOUR);
        assert!(told.lately(FIREFOX, midnight + 23 * HOUR, TimeZone::UTC));
        assert!(
            !told.lately("/opt/other/firefox", midnight + 11 * HOUR, TimeZone::UTC),
            "another of that name"
        );
        assert!(
            !told.lately(FIREFOX, midnight + 24 * HOUR, TimeZone::UTC),
            "the next day"
        );
        let mut told = noted(midnight - 60);
        assert!(
            told.lately(FIREFOX, midnight + 60, TimeZone::UTC),
            "two minutes later is no new day"
        );
        assert_eq!(Told::read(Some("{broken")), Told::default());
    }

    #[test]
    fn a_clock_set_back_neither_tells_again_nor_keeps_it_quiet_for_a_year() {
        let (now, year, day) = (1_800_000_000, 365 * 86400, 86400);
        let mut told = Told::default();
        told.note(FIREFOX, now + year, TimeZone::UTC);
        assert!(told.lately(FIREFOX, now, TimeZone::UTC));
        assert!(!told.lately(FIREFOX, now + day, TimeZone::UTC));
    }

    #[test]
    fn what_was_told_does_not_name_the_program() {
        // it outlives a delete of the history by up to a day
        let mut told = Told::default();
        told.note(FIREFOX, 1_800_000_000, TimeZone::UTC);
        assert!(!serde_json::to_string(&told).unwrap().contains("firefox"));
    }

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
