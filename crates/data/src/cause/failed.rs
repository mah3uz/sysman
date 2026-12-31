use super::facts::*;
use super::said::{Clue, Trouble, read};
use super::signs::{Scope, Sign, ago, plain, say};
use super::{Evidence, Source, Try};
use crate::hardware::gib;
use crate::startup::clean;
use crate::units::Id;
use crate::units::log::{Failed, Said, known_status, signal, why};

const MINUTE_US: u64 = 60_000_000;
const RESTARTS_LOOP: u32 = 3;
const RESTART_RECENT_US: u64 = 10 * MINUTE_US;
/// What a program wrote longer before its end is not taken for the reason of it.
const LAST_US: u64 = 10_000_000;
const LINES_AFTER: usize = 6;
const LINES_SHOWN: usize = 4;
const ERROR: u8 = 3;
const WARNING: u8 = 4;
const FULL: f64 = 0.02;

pub fn looping(u: &UnitFact, now_us: u64) -> bool {
    let recent = |t: u64| now_us.saturating_sub(t) < RESTART_RECENT_US;
    u.sub == "auto-restart" || (u.restarts >= RESTARTS_LOOP && u.since_us.is_some_and(recent))
}

pub struct Reason {
    pub clue: Clue,
    /// The line it was read from; none where only the unit's own settings name the thing.
    line: Option<usize>,
    /// It was the program's last word before it ended by itself, so it is why.
    sure: bool,
}

/// What the last words of a failed run say was wrong, if they say it.
pub fn reason(u: &UnitFact, f: &Failed) -> Option<Reason> {
    if f.dependency {
        return None;
    }
    let end = if f.said_before {
        f.said.last().map_or(f.end_us, |s| s.t_us)
    } else {
        f.end_us
    };
    let late = |s: &Said| s.t_us + LAST_US >= end;
    let found = f.said.iter().enumerate().rev().filter(|(_, s)| late(s));
    let mut found = found.filter_map(|(i, s)| Some((i, read(&s.text)?)));
    let Some((mut line, mut clue)) = found.next() else {
        return by_status(u, f);
    };
    if !clue.is_named()
        && let Some((i, named)) = found.find(|(_, c)| c.trouble == clue.trouble && c.is_named())
    {
        (line, clue) = (i, named);
    }
    let after = &f.said[line + 1..];
    let other = after
        .iter()
        .any(|s| s.priority <= ERROR && !s.by_manager && read(&s.text).is_none());
    let ended_itself = matches!(f.result.as_str(), "exit-code" | "resources");
    Some(Reason {
        clue,
        line: Some(line),
        sure: ended_itself && !other && after.len() <= LINES_AFTER,
    })
}

fn by_status(u: &UnitFact, f: &Failed) -> Option<Reason> {
    let path = match f.status.filter(|_| f.result == "exit-code")? {
        200 => u.folder.clone(),
        203 => u.program.clone(),
        _ => None,
    };
    let clue = Clue {
        trouble: Trouble::NotThere,
        path: Some(path?),
        port: None,
        host: None,
    };
    Some(Reason {
        clue,
        line: None,
        sure: false,
    })
}

/// Fits behind the name of the service.
pub fn ended(result: &str, status: Option<i32>, step: &str) -> String {
    let status = status.filter(|s| *s != 0);
    let which = match step {
        "ExecStartPre" | "ExecCondition" => "a command before its start",
        "ExecStartPost" => "a command after its start",
        "ExecStop" | "ExecStopPost" => "a command at its end",
        _ => "it",
    };
    match (result, status) {
        ("oom-kill", _) => "failed because memory ran out".into(),
        ("timeout", _) => "failed because it took too long".into(),
        ("watchdog", _) => "failed because it stopped answering".into(),
        ("start-limit-hit", _) => "failed too often in a short time, so it is no longer tried".into(),
        ("signal" | "core-dump", Some(n)) => match n {
            libc::SIGSYS => "failed because it did something its settings forbid (SIGSYS)".into(),
            libc::SIGKILL => "failed because it was ended by force (SIGKILL)".into(),
            libc::SIGTERM | libc::SIGINT | libc::SIGHUP | libc::SIGQUIT if result == "signal" => {
                format!("failed because it was told to end ({})", signal(n))
            }
            _ => format!("failed because it crashed ({})", signal(n)),
        },
        ("signal" | "core-dump", None) => "failed because it crashed".into(),
        ("resources" | "protocol" | "exec-condition", _) => format!("failed: {}", why(result, None)),
        (_, Some(s)) => match known_status(s) {
            Some(reason) => format!("failed: {reason} (error {s})"),
            None => format!("failed: {which} ended with error {s}"),
        },
        (_, None) => "has failed".into(),
    }
}

/// The few lines that say most: what names the reason, errors, then the last words, in the order they were written.
fn telling(f: &Failed, reason: Option<&Reason>) -> Vec<Evidence> {
    let line = reason.and_then(|r| r.line);
    let mut order: Vec<usize> = (0..f.said.len()).rev().collect();
    order.sort_by_key(|i| {
        let s = &f.said[*i];
        (Some(*i) != line, s.by_manager, s.priority.max(ERROR))
    });
    let mut texts: Vec<&str> = Vec::new();
    order.retain(|i| {
        let new = !texts.contains(&f.said[*i].text.as_str());
        texts.push(&f.said[*i].text);
        new
    });
    let warned = |s: &Said| s.priority <= WARNING && !s.by_manager;
    let last = f.said.iter().rposition(|s| !s.by_manager);
    if f.said.iter().any(warned) {
        order.retain(|i| warned(&f.said[*i]) || Some(*i) == line || Some(*i) == last);
    }
    order.truncate(LINES_SHOWN);
    order.sort();
    let shown = order.into_iter().map(|i| &f.said[i]);
    shown
        .map(|s| Evidence {
            source: Source::Log,
            at_us: Some(s.t_us),
            text: clean(&s.text),
        })
        .collect()
}

#[derive(Default)]
pub struct Checked {
    pub why: Vec<String>,
    pub tries: Vec<Try>,
    /// What was wrong then is right now, so another start may do.
    pub over: bool,
}

impl Scope<'_> {
    pub fn run(&self, u: &UnitFact) -> Option<&Failed> {
        let id = Id {
            name: u.name.clone(),
            user: u.user,
        };
        self.facts.runs.get(&id)?.as_ref().ok()?.as_ref()
    }

    /// The end of a failed run in words, and whether they name the reason.
    pub fn how_it_ended(&self, u: &UnitFact, f: &Failed) -> (String, bool) {
        let named = reason(u, f).filter(|r| r.sure && r.clue.is_named());
        // a file that is looked for only because of the status has to be missing indeed
        let gone = || reason(u, f).filter(|r| r.line.is_none() && self.is_gone(&r.clue));
        match named.or_else(gone) {
            Some(r) => (format!("failed: {}", r.clue.words()), true),
            None => (ended(&f.result, f.status, &f.step), false),
        }
    }

    fn is_gone(&self, clue: &Clue) -> bool {
        let path = clue.path.as_ref().and_then(|p| self.facts.paths.get(p));
        path.is_some_and(|p| p.there == Some(false))
    }

    pub fn tell_run(&self, sign: &mut Sign, u: &UnitFact, f: &Failed, is_told: bool) {
        let reason = reason(u, f).filter(|r| r.line.is_some() || is_told);
        sign.evidence.extend(telling(f, reason.as_ref()));
        sign.said = f
            .said
            .iter()
            .rev()
            .filter(|s| !s.by_manager)
            .take(LINES_SHOWN)
            .map(|s| s.text.clone())
            .collect();
        let checked = reason
            .as_ref()
            .map(|r| self.check(&r.clue, Some(u)))
            .unwrap_or_default();
        if let Some(r) = reason.as_ref().filter(|_| !is_told) {
            let sure = if r.sure {
                "That is very likely why."
            } else {
                "That may be why."
            };
            sign.why
                .push(format!("Its own words say that {}. {sure}", r.clue.words()));
        }
        sign.why.extend(checked.why);
        let spoke = f.said.iter().any(|s| !s.by_manager);
        if f.said_before {
            sign.why.push(
                "It wrote nothing this time. The lines below are from the start before, which failed too.".into(),
            );
        }
        if reason.is_none() && known_status(f.status.unwrap_or(0)).is_none() {
            sign.why.push(if spoke {
                "What it wrote before its end is below. sysman does not know what that message means.".into()
            } else {
                "It wrote nothing to the log that says why.".into()
            });
        }
        if f.too_often {
            sign.why
                .push("It failed again and again in a short time, so systemd no longer tries to start it.".into());
        }
        let now = self.facts.now_us;
        let again = f.in_a_row >= 2 && !checked.over;
        if f.in_a_row >= 2 {
            let never = f.whole && f.worked_us.is_none();
            let log = if never {
                ", and the log knows of none that went well"
            } else {
                ""
            };
            sign.why.push(format!(
                "Its last {} starts all failed, the first of them {}{log}.",
                f.in_a_row,
                ago(f.first_us, now)
            ));
        }
        sign.began = Some((f.worked_us, f.first_us));
        if u.one_shot && u.needed_by.is_empty() && u.triggered_by.is_empty() && self.is_read(u) {
            sign.why
                .push("It does its work once and ends, and no other service requires it.".into());
        }
        if u.active == "active" {
            sign.why.extend(
                u.since_us
                    .filter(|t| *t >= f.end_us)
                    .map(|t| format!("It runs again: it was started {}.", ago(t, now))),
            );
        }
        sign.tries = self.tries_after(u, checked.tries, checked.over, again, spoke, reason.is_some());
    }

    fn is_read(&self, u: &UnitFact) -> bool {
        let id = Id {
            name: u.name.clone(),
            user: u.user,
        };
        self.facts.details.get(&id).is_some_and(Result::is_ok)
    }

    fn tries_after(
        &self,
        u: &UnitFact,
        first: Vec<Try>,
        over: bool,
        again: bool,
        spoke: bool,
        known: bool,
    ) -> Vec<Try> {
        let (looks, restart): (Vec<Try>, Vec<Try>) = self
            .unit_tries(u, false)
            .into_iter()
            .partition(|t| matches!(t, Try::Look { .. }));
        let runs = u.active == "active";
        let mut out = Vec::new();
        let search = "Search the web for its own message, without names, addresses and file names. The lines above, with the name of the service, find others who had it.";
        if known {
            let repair = !first.is_empty() && !over;
            if !repair && !runs {
                out.extend(restart.iter().cloned());
            }
            out.extend(first);
            if repair && !runs {
                out.extend(restart.into_iter().map(then));
            }
        } else if runs {
            out.push(say(
                "Nothing has to be done now. It runs, so look into it when it fails again.",
            ));
            out.extend(spoke.then(|| say(search)));
        } else if again {
            out.push(say(
                "Do not count on a restart. Its last starts all failed, so the next one would most likely fail too.",
            ));
            out.extend(spoke.then(|| say(search)));
        } else {
            out.extend(restart);
            out.extend(spoke.then(|| say(search)));
        }
        out.extend(looks);
        out
    }

    /// Compares what a line says with how it is now. `u` is the service that wrote it.
    pub fn check(&self, clue: &Clue, u: Option<&UnitFact>) -> Checked {
        let mut out = Checked::default();
        match clue.trouble {
            Trouble::PortTaken => self.check_port(clue, &mut out),
            Trouble::Refused => self.check_refused(clue, &mut out),
            Trouble::NotThere => self.check_missing(clue, u, &mut out),
            Trouble::NotAllowed => self.check_rights(clue, u, &mut out),
            Trouble::DiskFull => self.check_space(clue, &mut out),
            Trouble::ReadOnly => self.check_read_only(clue, u, &mut out),
            Trouble::WatchesUsedUp => out.tries.push(say(
                "Close programs that watch many folders. If it comes back, raise the limit named fs.inotify.max_user_watches.",
            )),
            Trouble::TooManyFiles => {
                out.over = true;
                out.tries.push(say(
                    "Raise its limit if it comes back. A service has its own, LimitNOFILE in its unit file.",
                ));
            }
            Trouble::NoSuchName => {
                out.over = true;
                out.tries.push(say(
                    "Check the network and the spelling of the name. At start-up it can also be that the network was not ready yet.",
                ));
            }
            Trouble::Expired => out.tries.push(say(
                "Renew the certificate. If it should still be good, look first whether the date and time of this computer are right.",
            )),
            Trouble::NoMemory => {
                out.over = true;
                out.tries.push(say(
                    "Close programs you do not need. If memory was free, a limit of its own (MemoryMax, LimitAS) may be too low.",
                ));
            }
            Trouble::NoLibrary | Trouble::OtherVersion => out.tries.push(say(
                "Install all updates of your system, so that programs and libraries fit each other. What did not come from \
                 your system's packages has to be built or downloaded again.",
            )),
        }
        out
    }

    fn check_port(&self, clue: &Clue, out: &mut Checked) {
        let decide = "Decide which of the two shall have it. Stop the other one, or give one of them another port in its settings.";
        let Some(port) = clue.port else {
            out.tries.push(say(
                "Look which other program uses its port. Often a second copy of the same service is running.",
            ));
            return;
        };
        let Some(Ok(now)) = self.facts.ports.get(&port) else {
            out.tries.push(say(decide));
            return;
        };
        if !now.open {
            out.over = true;
            out.why.push(format!("Nothing uses port {port} any more."));
            return;
        }
        out.why.push(match holders(now) {
            Some(by) => format!("Port {port} is now in use by {by}."),
            None => format!("Port {port} is in use now too; only an administrator can see by which program."),
        });
        out.tries.push(say(decide));
        if now.by.is_empty() {
            out.tries.push(Try::Copy {
                command: "sudo ss -ltnp".into(),
                says: "Shows which program uses which port; it changes nothing.".into(),
            });
        }
    }

    fn check_refused(&self, clue: &Clue, out: &mut Checked) {
        let Some(port) = clue.port else {
            out.tries
                .push(say("Look whether the service it connects to is running."));
            return;
        };
        if !clue.is_here() {
            out.over = true;
            out.tries.push(say(
                "Look whether the other computer is on and its service runs. A firewall in between can refuse it too.",
            ));
            return;
        }
        let Some(Ok(now)) = self.facts.ports.get(&port) else {
            out.tries.push(say("Start the service that should answer there."));
            return;
        };
        if now.open {
            out.over = true;
            let by = holders(now).unwrap_or_else(|| "a program".into());
            out.why.push(format!(
                "Now {by} answers on port {port}, so it may only have been too early."
            ));
            return;
        }
        let usual = now.usual.as_deref().filter(|n| plain(n));
        let usual = usual.map_or_else(String::new, |n| format!(" That port is usually for {n}."));
        out.why
            .push(format!("Nothing listens on port {port} of this computer now.{usual}"));
        out.tries
            .push(say(&format!("Start the service that should answer on port {port}.")));
    }

    fn check_missing(&self, clue: &Clue, u: Option<&UnitFact>, out: &mut Checked) {
        let put_back = "Put it back, or change the setting that names it.";
        let Some(path) = &clue.path else {
            out.tries
                .push(say("Look at its settings. One of the files they name is not there."));
            return;
        };
        let Some(now) = self.facts.paths.get(path) else {
            out.tries.push(say(put_back));
            return;
        };
        match (now.there, &now.package) {
            (Some(true), _) if u.is_some_and(|u| u.program.as_ref() == Some(path)) => {
                out.why.push(format!("{} is there now.", clean(path)));
                out.tries.push(say(
                    "Look at the first line of that file. If it is a script, the program named there may be missing.",
                ));
            }
            (Some(true), _) => {
                out.over = true;
                out.why.push(format!("{} is there now.", clean(path)));
            }
            (Some(false), Some(package)) => {
                out.why.push(format!(
                    "It is still missing. The package {} brings it, so something removed it since.",
                    clean(package)
                ));
                if let Some(again) = now.again.as_ref().filter(|_| plain(package)) {
                    out.tries.push(Try::Copy {
                        command: format!("{again} {package}"),
                        says: "Install its package again. That puts the missing file back; it asks for an administrator's password."
                            .into(),
                    });
                }
            }
            (Some(false), None) => {
                out.why
                    .push("It is still missing, and no installed package is known to bring it.".into());
                out.tries.push(say(put_back));
            }
            (None, _) => out.tries.push(say(put_back)),
        }
    }

    fn check_rights(&self, clue: &Clue, u: Option<&UnitFact>, out: &mut Checked) {
        let runs_as = u
            .map(|u| if u.runs_as.is_empty() { "root" } else { &u.runs_as })
            .filter(|_| u.is_some_and(|u| !u.user));
        let now = clue
            .path
            .as_ref()
            .and_then(|p| self.facts.paths.get(p))
            .filter(|p| p.there == Some(true));
        if let Some(p) = now {
            let who = runs_as.map_or_else(String::new, |who| format!(", and the service runs as {}", clean(who)));
            out.why.push(format!(
                "It belongs to {} with the rights {:03o}{who}.",
                clean(&p.owner),
                p.mode
            ));
            if is_plain_path(&p.path) {
                out.tries.push(Try::Look {
                    command: format!("ls -ld {}", p.path),
                    says: "Shows who may use it; it changes nothing.".into(),
                });
            }
        }
        out.tries.insert(
            0,
            say(
                "Give the account it runs as the right to use it, and nobody else. If the rights look right, a protection \
                 such as SELinux or AppArmor may forbid it.",
            ),
        );
    }

    fn check_space(&self, clue: &Clue, out: &mut Checked) {
        let volumes = self.facts.volumes.iter().flat_map(|v| &v.0);
        let path = clue.path.as_deref();
        let volume = match path {
            Some(path) => volumes
                .filter(|v| std::path::Path::new(path).starts_with(&v.mount))
                .max_by_key(|v| v.mount.len()),
            None => volumes.min_by(|a, b| free(a).total_cmp(&free(b))),
        };
        if let Some(v) = volume {
            let left = format!(
                "{} has {} of {} left now.",
                clean(&v.mount),
                gib(v.available),
                gib(v.total)
            );
            out.over = free(v) >= FULL;
            out.why.push(left);
        }
        out.tries.push(say(
            "Make room on the disk. Open Disk usage to see which folders are largest.",
        ));
    }

    fn check_read_only(&self, clue: &Clue, u: Option<&UnitFact>, out: &mut Checked) {
        let now = clue.path.as_ref().and_then(|p| self.facts.paths.get(p));
        if now.is_some_and(|p| p.read_only) {
            out.why.push(
                "The file system it is on can only be read now. The system does that after an error of the disk."
                    .into(),
            );
            out.tries.push(say(
                "Look at the disk before anything else. Save what matters from it, and read what the log says about it.",
            ));
        } else if u.is_some_and(|u| u.guarded) {
            out.why
                .push("Its unit file lets it write to chosen folders only (ProtectSystem).".into());
            out.tries.push(say(
                "Name the folder in its unit file. The setting ReadWritePaths lists where it may write.",
            ));
        } else {
            out.tries.push(say(
                "Look whether that disk may be written. An error of the disk can make the system close it for writing.",
            ));
        }
    }
}

fn free(v: &VolumeFact) -> f64 {
    v.available as f64 / v.total.max(1) as f64
}

fn holders(now: &PortFact) -> Option<String> {
    let names: Vec<String> = now
        .by
        .iter()
        .map(|h| format!("{} (process {})", clean(&h.name), h.pid))
        .collect();
    (!names.is_empty()).then(|| names.join(" and "))
}

/// The path comes from the log, so it only enters a command when no shell can read it as anything else.
fn is_plain_path(path: &str) -> bool {
    path.starts_with('/')
        && path
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"/@._:+-".contains(&b))
}

fn then(t: Try) -> Try {
    match t {
        Try::Copy { command, says } => {
            let says = match says.strip_prefix("Restart") {
                Some(rest) => format!("Then restart{rest}"),
                None => says,
            };
            Try::Copy { command, says }
        }
        other => other,
    }
}
