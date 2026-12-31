use std::collections::HashMap;
use std::ffi::OsString;
use std::fs;
use std::os::fd::OwnedFd;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::process::{Pid, PidfdFlags, Signal, getsid, pidfd_open, pidfd_send_signal};

use super::super::find;
use crate::changes;

pub(super) const MARK: &str = "SYSMAN_SIGN_IN";
const SETTING_TAKES: Duration = Duration::from_secs(2);

/// What stands before a command and its arguments, each a word of its own.
const TERMINALS: &[(&str, &[&str])] = &[
    ("xdg-terminal-exec", &[]),
    ("x-terminal-emulator", &["-e"]),
    ("ptyxis", &["--"]),
    ("kgx", &["--"]),
    ("gnome-terminal", &["--"]),
    ("konsole", &["-e"]),
    ("xfce4-terminal", &["-x"]),
    ("mate-terminal", &["-x"]),
    ("cosmic-term", &["-e"]),
    ("io.elementary.terminal", &["-x"]),
    ("deepin-terminal", &["-x"]),
    ("lxterminal", &["-e"]),
    ("terminator", &["-x"]),
    ("ghostty", &["-e"]),
    ("kitty", &["--"]),
    ("alacritty", &["-e"]),
    ("foot", &["--"]),
    ("wezterm", &["start", "--"]),
    ("urxvt", &["-e"]),
    ("st", &["-e"]),
    ("xterm", &["-e"]),
];

const SCHEMAS: &[(&str, &str)] = &[
    ("GNOME", "org.gnome.desktop.default-applications.terminal"),
    ("X-Cinnamon", "org.cinnamon.desktop.default-applications.terminal"),
    ("MATE", "org.mate.applications-terminal"),
];
const FILES: &[(&str, &str, &str)] = &[
    ("KDE", "kdeglobals", "TerminalApplication="),
    ("XFCE", "xfce4/helpers.rc", "TerminalEmulator="),
];

/// The desktop of the user, for the programs that open there. No assistant that talks to sysman gets these variables.
pub(super) struct Desk {
    pub vars: HashMap<OsString, OsString>,
    pub folders: Vec<PathBuf>,
    pub config: PathBuf,
}

impl Desk {
    pub fn var(&self, name: &str) -> Option<&str> {
        let value = self.vars.get(&OsString::from(name))?.to_str()?;
        (!value.is_empty()).then_some(value)
    }

    pub fn has_screen(&self) -> bool {
        self.var("WAYLAND_DISPLAY").or(self.var("DISPLAY")).is_some()
    }

    pub fn command(&self, program: &Path) -> Command {
        let mut command = Command::new(program);
        command
            .env_clear()
            .envs(&self.vars)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        command
    }

    /// The words that open each terminal, the one the user chose first.
    pub fn terminals(&self) -> Vec<Vec<String>> {
        let chosen = self.var("TERMINAL").and_then(|text| self.named(text));
        let of_desktop = self.setting().and_then(|text| self.named(&text));
        let general = self.named(TERMINALS[0].0);
        let known = TERMINALS.iter().filter_map(|(name, _)| self.named(name));
        let mut all: Vec<Vec<String>> = vec![];
        for words in chosen.into_iter().chain(general).chain(of_desktop).chain(known) {
            if !all.contains(&words) {
                all.push(words);
            }
        }
        all
    }

    fn named(&self, text: &str) -> Option<Vec<String>> {
        let (program, own) = match find::place(text, &self.folders) {
            Some(program) => (program, vec![]),
            None => {
                let mut words = text.split_ascii_whitespace();
                let program = find::place(words.next()?, &self.folders)?;
                (program, words.map(str::to_owned).collect())
            }
        };
        let name = program.file_name()?.to_str()?;
        let known = TERMINALS.iter().find(|(known, _)| *known == name);
        let takes = known.map_or(&["-e"][..], |(_, takes)| takes);
        let mut all = vec![program.to_str()?.to_owned()];
        all.extend(own);
        all.extend(takes.iter().map(|&word| word.to_owned()));
        Some(all)
    }

    fn setting(&self) -> Option<String> {
        let desktops = self.var("XDG_CURRENT_DESKTOP")?;
        desktops.split(':').find_map(|desktop| {
            if let Some((_, file, key)) = FILES.iter().find(|(of, ..)| *of == desktop) {
                let text = fs::read_to_string(self.config.join(file)).ok()?;
                return text
                    .lines()
                    .find_map(|line| Some(line.strip_prefix(key)?.trim().to_owned()));
            }
            let (_, schema) = SCHEMAS.iter().find(|(of, _)| *of == desktop)?;
            let program = find::place("gsettings", &self.folders)?;
            let args = ["get", schema, "exec"];
            let said = changes::run_within(SETTING_TAKES, &AtomicBool::new(false), program.to_str()?, &args).ok()?;
            Some(said.stdout.trim().trim_matches('\'').to_owned())
        })
    }
}

/// The command that a terminal runs. Known by a variable of its own, since many terminals do not start it themselves.
pub(super) struct Seen {
    process: OwnedFd,
    session: Option<Pid>,
}

impl Seen {
    pub fn find(mark: &str) -> Option<Self> {
        let all = marked(mark);
        let first = all
            .iter()
            .find(|(_, parent)| !all.iter().any(|(pid, _)| pid == parent))?
            .0;
        let pid = Pid::from_raw(first)?;
        let process = pidfd_open(pid, PidfdFlags::empty()).ok()?;
        has(first, mark).then(|| Self {
            process,
            session: getsid(Some(pid)).ok(),
        })
    }

    /// Waits for it without end when no time is given.
    pub fn is_over(&self, within: Option<Duration>) -> bool {
        let within = within.map(|time| Timespec {
            tv_sec: time.as_secs() as i64,
            tv_nsec: time.subsec_nanos().into(),
        });
        let mut fds = [PollFd::new(&self.process, PollFlags::IN)];
        loop {
            match poll(&mut fds, within.as_ref()) {
                Err(rustix::io::Errno::INTR) => {}
                done => return done.is_ok_and(|ready| ready > 0),
            }
        }
    }

    /// Leaves out what left its session: that is the browser of the user, which can hold more than this sign-in.
    pub fn end(&self, mark: &str, signal: Signal) {
        for (raw, _) in marked(mark) {
            let Some(pid) = Pid::from_raw(raw) else { continue };
            let Ok(process) = pidfd_open(pid, PidfdFlags::empty()) else {
                continue;
            };
            if has(raw, mark) && getsid(Some(pid)).ok() == self.session {
                pidfd_send_signal(&process, signal).ok();
            }
        }
    }
}

fn has(pid: i32, mark: &str) -> bool {
    let wanted = format!("{MARK}={mark}");
    fs::read(format!("/proc/{pid}/environ"))
        .is_ok_and(|all| all.split(|&byte| byte == 0).any(|one| one == wanted.as_bytes()))
}

/// Each with its parent.
fn marked(mark: &str) -> Vec<(i32, i32)> {
    let entries = fs::read_dir("/proc").into_iter().flatten().flatten();
    entries
        .filter_map(|entry| entry.file_name().to_str()?.parse().ok())
        .filter(|&pid| has(pid, mark))
        .filter_map(|pid| Some((pid, super::super::tree::parent(pid)?)))
        .collect()
}
