use std::fs;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::sync::mpsc::{Receiver, Sender};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use rustix::io::Errno;
use rustix::process::{Pid, Signal, WaitId, WaitIdOptions, waitid};

use super::output::Output;
use super::tree::{Place, Process, Tree, group};
use super::{Ended, Event, Measured, Missing, Numbers, Report, SHELL, Tools};

/// Waits until sysman is ready to count, leaves a process behind that keeps the group, and becomes the user's shell.
const STARTER: &str = r#"read -r _sysman_group <"$1" && printf '%s\n' "$_sysman_group" && read -r _sysman_go || exit 125
_sysman_unit=$2
shift 2
exec 3<&0
(
  {
    trap '' HUP INT QUIT TERM
    # no word before the end means that sysman is gone
    read -r _sysman_go <&3 || systemctl --user --no-block stop "$_sysman_unit" || kill 0
  } </dev/null >/dev/null 2>&1 &
  printf '%s\n' "$!"
)
exec "$@" </dev/null 2>&1 3<&-"#;
const PATIENCE: Duration = Duration::from_secs(10);
const LOOK: Duration = Duration::from_secs(1);
const TICK: Duration = Duration::from_millis(20);
/// For what is only just ending when the command itself has.
const SETTLE: Duration = Duration::from_millis(500);
const AFTER_KILL: Duration = Duration::from_secs(2);
const REDRAW: Duration = Duration::from_millis(100);
const SAID: u64 = 4 << 10;
const STOPPED: &str = "You stopped it.";
/// `/proc/uptime` has hundredths, and it is read a moment before or after the clock.
const SLEPT: Duration = Duration::from_secs(1);

pub(super) enum Msg {
    Stop,
    StopNow,
    Dropped,
    /// These carry the process they are about.
    Group(u32, String),
    Holder(u32, Option<i32>),
    Exited(u32, Instant),
}

pub(super) struct Job {
    pub tools: Tools,
    pub command: String,
    pub folder: PathBuf,
    pub runs: u32,
    pub warm_up: bool,
    pub output: Arc<Output>,
    pub events: async_channel::Sender<Event>,
    pub asks: Sender<Msg>,
    pub inbox: Receiver<Msg>,
}

struct Ready {
    child: Child,
    go: ChildStdin,
    tree: Tree,
}

enum NotReady {
    Stopped,
    Failed(String),
}

struct Done {
    measured: Measured,
    tree: Tree,
    left: Vec<Process>,
}

impl Job {
    pub fn run(self) {
        let mut report = Report::default();
        let mut tree = None;
        let of = self.runs + u32::from(self.warm_up);
        for n in 0..of {
            let warm_up = self.warm_up && n == 0;
            let run = n + 1 - u32::from(self.warm_up && !warm_up);
            self.output.clear();
            self.tell(Event::Started {
                run,
                of: self.runs,
                warm_up,
            });
            let done = match self.once() {
                Ok(done) => done,
                Err(why) => {
                    report.cut = Some(why);
                    break;
                }
            };
            let ended = done.measured.ended;
            self.tell(Event::Measured(done.measured.clone()));
            if warm_up {
                report.warm_up = Some(done.measured);
            } else {
                report.runs.push(done.measured);
            }
            let why = match ended {
                Ended::Stopped => Some(STOPPED),
                Ended::OutOfMemory => Some("Memory ran out, so it was not run again."),
                _ if !done.left.is_empty() => {
                    Some("What it started is still running and would disturb the next run, so it was not run again.")
                }
                _ => None,
            };
            (tree, report.left) = (Some(done.tree), done.left);
            if why.is_some() {
                report.cut = why.filter(|_| n + 1 < of).map(str::to_owned);
                break;
            }
        }
        let left = !report.left.is_empty();
        self.tell(Event::Finished(report));
        if let Some(tree) = tree.filter(|_| left) {
            self.watch_left(&tree);
        }
    }

    fn tell(&self, event: Event) {
        self.events.try_send(event).ok();
    }

    fn watch_left(&self, tree: &Tree) {
        loop {
            let asked = self.inbox.recv_timeout(LOOK);
            if matches!(asked, Ok(Msg::Dropped)) {
                return;
            }
            if tree.processes().is_empty() {
                return self.tell(Event::LeftEnded(Vec::new()));
            }
            match asked {
                Ok(Msg::Stop) => {
                    tree.signal(Signal::TERM);
                    self.wait_empty(tree, self.tools.grace);
                }
                Ok(Msg::StopNow) => {}
                _ => continue,
            }
            tree.kill();
            self.wait_empty(tree, AFTER_KILL);
            return self.tell(Event::LeftEnded(tree.processes()));
        }
    }

    fn wait_empty(&self, tree: &Tree, most: Duration) {
        let until = Instant::now() + most;
        while !tree.processes().is_empty() && Instant::now() < until {
            if let Ok(Msg::StopNow) = self.inbox.recv_timeout(TICK) {
                return;
            }
        }
    }

    fn once(&self) -> Result<Done, String> {
        let ready = match self.prepare(true) {
            // the command has not begun then, so it is not run twice
            Err(NotReady::Failed(why)) => {
                eprintln!("sysman: measure: no group for the command: {why}");
                self.prepare(false)
            }
            other => other,
        };
        match ready {
            Ok(ready) => Ok(self.follow(ready)),
            Err(NotReady::Stopped) => Err(STOPPED.into()),
            Err(NotReady::Failed(why)) => Err(format!("The command could not be started: {why}")),
        }
    }

    pub fn starter(&self, unit: &str, counted: bool) -> Command {
        let mut command = if counted {
            let mut command = Command::new(&self.tools.systemd_run);
            command.args(["--user", "--scope", "--collect", "--quiet"]);
            // named by its own line otherwise, which the journal would keep with any password in it
            command.args(["--unit", unit, "--description", "Measured by sysman"]);
            command.args(["-p", "MemoryAccounting=yes", "-p", "IOAccounting=yes"]);
            command.args(["-p", "TimeoutStopSec=5"]);
            let version = version(&self.tools);
            if version >= 253 {
                command.args(["-p", "OOMPolicy=continue"]);
            }
            if version >= 254 {
                command.arg("--expand-environment=no");
            }
            command.args(["--", SHELL]);
            command
        } else {
            Command::new(SHELL)
        };
        command.args(["-c", STARTER, "sysman-measure"]);
        command.arg(&self.tools.own_group).arg(unit);
        command.arg(&self.tools.shell).arg("-c").arg(&self.command);
        command.current_dir(&self.folder);
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        // SAFETY: the closure only makes a system call.
        unsafe {
            // a terminal that sysman was started from is not for the command
            command.pre_exec(|| Ok(rustix::process::setsid().map(drop)?));
        }
        command
    }

    fn prepare(&self, counted: bool) -> Result<Ready, NotReady> {
        let since = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
        let unit = format!("{}-{}-{}.scope", self.tools.name, std::process::id(), since.as_nanos());
        let failed = |e: io::Error| NotReady::Failed(e.to_string());
        let mut child = self.starter(&unit, counted).spawn().map_err(failed)?;
        let (Some(go), Some(out), Some(said)) = (child.stdin.take(), child.stdout.take(), child.stderr.take()) else {
            unreachable!("all three are piped");
        };
        let id = child.id();
        let said = thread::spawn(move || {
            let mut text = String::new();
            said.take(SAID).read_to_string(&mut text).ok();
            text
        });
        self.watch(id);
        self.listen(id, out);
        let until = Instant::now() + PATIENCE;
        let why = loop {
            match self.inbox.recv_timeout(until.saturating_duration_since(Instant::now())) {
                Ok(Msg::Group(of, line)) if of == id => {
                    let place = if counted {
                        group(&self.tools.groups, line.trim_end(), &unit)
                    } else {
                        Err(Missing::NoSession)
                    };
                    let place = place.map_or_else(|why| Place::Session(id as i32, why), Place::Group);
                    let tree = Tree { place, holder: None };
                    return Ok(Ready { child, go, tree });
                }
                Ok(Msg::Exited(of, _)) if of == id => break None,
                Ok(Msg::Stop | Msg::StopNow | Msg::Dropped) => break Some(NotReady::Stopped),
                Ok(_) => {}
                Err(_) => break Some(NotReady::Failed("systemd did not answer".into())),
            }
        };
        // without its `go` the command cannot begin any more
        drop(go);
        child.kill().ok();
        child.wait().ok();
        Err(why.unwrap_or_else(|| NotReady::Failed(said.join().unwrap_or_default().trim().to_owned())))
    }

    /// Tells the moment it ends and leaves it to be waited for, so that its number is not given to another.
    fn watch(&self, id: u32) {
        let asks = self.asks.clone();
        thread::spawn(move || {
            let Some(pid) = Pid::from_raw(id as i32) else { return };
            let options = WaitIdOptions::EXITED | WaitIdOptions::NOWAIT;
            while matches!(waitid(WaitId::Pid(pid), options), Err(Errno::INTR)) {}
            asks.send(Msg::Exited(id, Instant::now())).ok();
        });
    }

    /// Reads to the very end, also what was left running, which would otherwise be ended by its next line.
    fn listen(&self, id: u32, out: ChildStdout) {
        let (asks, events, output) = (self.asks.clone(), self.events.clone(), self.output.clone());
        thread::spawn(move || {
            let mut out = BufReader::with_capacity(64 << 10, out);
            let mut line = String::new();
            if !out.read_line(&mut line).is_ok_and(|n| n > 0) {
                return;
            }
            asks.send(Msg::Group(id, std::mem::take(&mut line))).ok();
            out.read_line(&mut line).ok();
            asks.send(Msg::Holder(id, line.trim_end().parse().ok())).ok();
            let mut told: Option<Instant> = None;
            while let Ok(bytes @ [_, ..]) = out.fill_buf() {
                output.push(bytes);
                let read = bytes.len();
                out.consume(read);
                if told.is_none_or(|t| t.elapsed() >= REDRAW) {
                    told = Some(Instant::now());
                    events.try_send(Event::Output).ok();
                }
            }
            output.closed.store(true, Ordering::Relaxed);
        });
    }

    fn follow(&self, ready: Ready) -> Done {
        let Ready {
            mut child,
            mut go,
            mut tree,
        } = ready;
        let id = child.id();
        let before = tree.now();
        let at_us = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
        let (up, begun) = (uptime(), Instant::now());
        go.write_all(b"\n").ok();

        let mut look = begun + LOOK;
        let mut exited = None;
        let mut settled = None;
        let mut kill_at: Option<Instant> = None;
        let mut killed: Option<(Instant, Numbers)> = None;
        let left = loop {
            let now = Instant::now();
            if killed.is_none() && kill_at.is_some_and(|at| now >= at) {
                killed = Some((now + AFTER_KILL, tree.total()));
                tree.kill();
            }
            let until = killed.as_ref().map(|k| k.0).or(kill_at).or(settled);
            if exited.is_some() || killed.is_some() {
                let mut left = tree.processes();
                // it can be listed until it was waited for
                left.retain(|p| exited.is_none() || p.pid != id as i32);
                let over = until.is_some_and(|until| now >= until) && (killed.is_some() || kill_at.is_none());
                if over || exited.is_some() && left.is_empty() {
                    break left;
                }
            } else if now >= look {
                look = now + LOOK;
                self.tell(Event::Live {
                    time: now - begun,
                    numbers: tree.now().since(&before),
                });
            }
            let next = if exited.is_some() || killed.is_some() {
                now + TICK
            } else {
                kill_at.map_or(look, |at| at.min(look))
            };
            match self.inbox.recv_timeout(next.saturating_duration_since(now)) {
                Ok(Msg::Holder(of, pid)) if of == id => tree.holder = pid,
                Ok(Msg::Exited(of, at)) if of == id => {
                    exited = Some(at);
                    settled = Some(at + SETTLE);
                }
                Ok(Msg::Stop) if kill_at.is_none() => {
                    tree.signal(Signal::TERM);
                    kill_at = Some(Instant::now() + self.tools.grace);
                }
                Ok(Msg::StopNow | Msg::Dropped) => kill_at = Some(Instant::now()),
                _ => {}
            }
        };

        let time = exited.unwrap_or_else(Instant::now) - begun;
        let slept = uptime().saturating_sub(up).saturating_sub(begun.elapsed());
        let out_of_memory = tree.ran_out_of_memory();
        let numbers = killed
            .map_or_else(|| tree.total(), |(_, numbers)| numbers)
            .since(&before);
        let status = if exited.is_some() {
            child.wait().ok()
        } else {
            thread::spawn(move || child.wait());
            None
        };
        let ended = match status.map(|s| (s.code(), s.signal())) {
            _ if kill_at.is_some() => Ended::Stopped,
            Some((Some(0), _)) => Ended::Code(0),
            _ if out_of_memory => Ended::OutOfMemory,
            Some((Some(code), _)) => Ended::Code(code),
            Some((_, Some(signal))) => Ended::Signal(signal),
            _ => Ended::Stopped,
        };
        let drained = Instant::now() + if left.is_empty() { SETTLE } else { REDRAW };
        while !self.output.closed.load(Ordering::Relaxed) && Instant::now() < drained {
            thread::sleep(TICK / 4);
        }
        go.write_all(b"\n").ok();
        Done {
            measured: Measured {
                at_us: at_us.as_micros() as u64,
                time,
                slept: if slept >= SLEPT { slept } else { Duration::ZERO },
                ended,
                numbers,
            },
            tree,
            left,
        }
    }
}

/// Counts the time the computer slept, unlike `Instant`.
fn uptime() -> Duration {
    let text = fs::read_to_string("/proc/uptime").unwrap_or_default();
    let seconds = text.split(' ').next().and_then(|s| s.parse().ok());
    Duration::from_secs_f64(seconds.unwrap_or(0.))
}

/// 0 where it cannot be told, which leaves out what an older one would refuse.
fn version(tools: &Tools) -> u32 {
    let said = Command::new(&tools.systemd_run)
        .arg("--version")
        .stdin(Stdio::null())
        .output();
    let said = said
        .map(|out| String::from_utf8_lossy(&out.stdout).into_owned())
        .unwrap_or_default();
    let digits = said.split_whitespace().nth(1).unwrap_or("");
    let digits = digits.split(|c: char| !c.is_ascii_digit()).next();
    digits.and_then(|n| n.parse().ok()).unwrap_or(0)
}
