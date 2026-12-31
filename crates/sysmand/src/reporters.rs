use schema::quiet::{AppCrash as Notices, CrashState};
use zbus::blocking::Connection;

use crate::config::{Alerts, AppCrash};
use crate::crashes::own_processes;
use crate::sys::Sys;

const COREDUMP_ID: &str = journal::categories::ids::COREDUMP;
const UNIT_KINDS: [&str; 3] = [".service", ".socket", ".path"];
/// Reporters by what their units, programs and bus names contain.
const KNOWN: [(&str, &str); 4] = [
    ("drkonqi", "DrKonqi"),
    ("apport", "Apport"),
    ("update-notifier", "Apport"),
    ("abrt", "ABRT"),
];
const APPLET: &str = "org.freedesktop.problems.applet";

#[derive(Debug, Clone, PartialEq)]
pub struct Reporter {
    pub by: String,
    pub why: String,
}

/// Where the kernel sends crashes.
#[derive(Debug, PartialEq)]
enum Kernel {
    Journal,
    Reporter(Reporter),
    Elsewhere(String),
}

/// Whether something else tells this user of crashes already.
#[derive(Clone)]
pub struct Reporters {
    sys: Sys,
    setting: AppCrash,
}

impl Reporters {
    pub fn new(sys: Sys, rules: &Alerts) -> Self {
        let setting = if rules.enabled { rules.app_crash } else { AppCrash::Off };
        Self { sys, setting }
    }

    pub fn sys(&self) -> &Sys {
        &self.sys
    }

    pub fn tells(&self, bus: Option<&Connection>) -> bool {
        self.notices(bus).state == CrashState::Told
    }

    pub fn notices(&self, bus: Option<&Connection>) -> Notices {
        let say = |state, by: Option<String>, why: Option<String>| Notices { state, by, why };
        if self.setting == AppCrash::Off {
            return say(CrashState::Off, None, None);
        }
        let always = self.setting == AppCrash::Always;
        let other = match self.kernel() {
            Kernel::Elsewhere(why) => return say(CrashState::Unseen, None, Some(why)),
            // these crashes never reach the journal, so `always` cannot tell of them either
            Kernel::Reporter(r) if always => return say(CrashState::Unseen, Some(r.by), Some(r.why)),
            Kernel::Reporter(r) => Some(r),
            Kernel::Journal => bus
                .and_then(|bus| applet(bus).or_else(|| unit(bus)))
                .or_else(|| self.process()),
        };
        let state = match other {
            Some(_) if !always => CrashState::Quiet,
            _ => CrashState::Told,
        };
        let (by, why) = other.map(|r| (r.by, r.why)).unzip();
        say(state, by, why)
    }

    fn kernel(&self) -> Kernel {
        let Some(pattern) = self.sys.read_opt("/proc/sys/kernel/core_pattern") else {
            return Kernel::Journal;
        };
        let Some(command) = pattern.strip_prefix('|') else {
            return Kernel::Elsewhere("the kernel writes crashes to files and the journal has none".into());
        };
        let program = command.split_whitespace().next().unwrap_or_default();
        let name = program.rsplit('/').next().unwrap_or_default();
        if name == "systemd-coredump" {
            return Kernel::Journal;
        }
        let why = format!("the kernel gives crashes to {program}");
        match known(name) {
            Some(by) => Kernel::Reporter(Reporter { by: by.into(), why }),
            None => Kernel::Elsewhere(format!("{why} and the journal has none")),
        }
    }

    /// A process of this user that follows the journal for core dumps.
    fn process(&self) -> Option<Reporter> {
        // SAFETY: geteuid has no preconditions and cannot fail.
        own_processes(&self.sys, unsafe { libc::geteuid() }).find_map(|pid| {
            let line = self.sys.read_opt(format!("/proc/{pid}/cmdline"))?;
            follows_crashes(&line).then(|| Reporter {
                by: self.unit_of(pid).unwrap_or_else(|| "another program".into()),
                why: format!("process {pid} follows the journal for crashes"),
            })
        })
    }

    fn unit_of(&self, pid: u32) -> Option<String> {
        let groups = self.sys.read_opt(format!("/proc/{pid}/cgroup"))?;
        let unit = groups.lines().last()?.rsplit('/').next()?;
        unit.ends_with(".service").then(|| unit.to_owned())
    }
}

fn known(name: &str) -> Option<&'static str> {
    KNOWN.iter().find(|(part, _)| name.contains(part)).map(|(_, by)| *by)
}

fn applet(bus: &Connection) -> Option<Reporter> {
    let owned = bus.call_method(
        Some("org.freedesktop.DBus"),
        "/org/freedesktop/DBus",
        Some("org.freedesktop.DBus"),
        "NameHasOwner",
        &(APPLET,),
    );
    let owned: bool = owned.ok()?.body().deserialize().ok()?;
    owned.then(|| Reporter {
        by: "ABRT".into(),
        why: format!("{APPLET} is on the session bus"),
    })
}

type Unit = (
    String,
    String,
    String,
    String,
    String,
    String,
    zbus::zvariant::OwnedObjectPath,
    u32,
    String,
    zbus::zvariant::OwnedObjectPath,
);

/// A unit of the user's systemd that waits for crashes, such as a socket the system hands them to.
fn unit(bus: &Connection) -> Option<Reporter> {
    let patterns = ["*crash*", "*coredump*", "*drkonqi*", "*apport*", "*abrt*"];
    let units = bus.call_method(
        Some("org.freedesktop.systemd1"),
        "/org/freedesktop/systemd1",
        Some("org.freedesktop.systemd1.Manager"),
        "ListUnitsByPatterns",
        &(["active", "activating"].as_slice(), patterns.as_slice()),
    );
    let units: Vec<Unit> = units.ok()?.body().deserialize().ok()?;
    units
        .iter()
        .filter(|u| ["listening", "waiting", "running"].contains(&u.4.as_str()))
        .map(|u| u.0.as_str())
        .find(|name| waits_for_crashes(name))
        .map(|name| Reporter {
            by: known(name).unwrap_or(name).into(),
            why: format!("{name} is active"),
        })
}

fn waits_for_crashes(unit: &str) -> bool {
    let named = |word: &str| ["crash", "crashes", "coredump", "coredumps", "drkonqi", "apport", "abrt"].contains(&word);
    UNIT_KINDS.iter().any(|kind| unit.ends_with(kind)) && unit.split(|c: char| !c.is_alphanumeric()).any(named)
}

fn follows_crashes(cmdline: &str) -> bool {
    let mut args = cmdline.split('\0');
    let program = args.next().and_then(|p| p.rsplit('/').next());
    let args: Vec<&str> = args.collect();
    let follows = |a: &&str| *a == "--follow" || (a.starts_with('-') && !a.starts_with("--") && a.contains('f'));
    program == Some("journalctl")
        && args.iter().any(follows)
        && args
            .iter()
            .any(|a| a.contains(COREDUMP_ID) || a.contains("systemd-coredum"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::Fixture;

    const SYSTEMD: &str = "|/usr/lib/systemd/systemd-coredump %P %u %g %s %t %c %h %d %F";

    fn notices(root: &Fixture, setting: AppCrash) -> Notices {
        let rules = Alerts {
            app_crash: setting,
            ..Alerts::default()
        };
        Reporters::new(root.sys(), &rules).notices(None)
    }

    fn pattern(text: &str) -> Fixture {
        Fixture::new().file("proc/sys/kernel/core_pattern", text)
    }

    #[test]
    fn crashes_the_kernel_gives_to_another_reporter_are_its_to_tell() {
        let told = notices(&pattern(SYSTEMD), AppCrash::On);
        assert_eq!((told.state, told.by), (CrashState::Told, None));
        assert_eq!(
            notices(&Fixture::new(), AppCrash::On).state,
            CrashState::Told,
            "not known"
        );
        for (text, by) in [
            ("|/usr/share/apport/apport -p%p -s%s", "Apport"),
            ("|/usr/libexec/abrt-hook-ccpp %s %c", "ABRT"),
        ] {
            let on = notices(&pattern(text), AppCrash::On);
            assert_eq!((on.state, on.by.as_deref()), (CrashState::Quiet, Some(by)));
            let always = notices(&pattern(text), AppCrash::Always);
            assert_eq!(always.state, CrashState::Unseen, "a promise that could not be kept");
        }
        for elsewhere in ["core", "|/usr/bin/false %p"] {
            let on = notices(&pattern(elsewhere), AppCrash::On);
            assert_eq!((on.state, on.by), (CrashState::Unseen, None), "{elsewhere}");
        }
        assert_eq!(notices(&pattern(SYSTEMD), AppCrash::Off).state, CrashState::Off);
        let off = Alerts {
            enabled: false,
            ..Alerts::default()
        };
        assert_eq!(
            Reporters::new(pattern(SYSTEMD).sys(), &off).notices(None).state,
            CrashState::Off
        );
    }

    #[test]
    fn a_program_that_follows_the_journal_for_crashes_tells_of_them() {
        let id = format!("MESSAGE_ID={COREDUMP_ID}");
        let root = |args: &[&str]| {
            pattern(SYSTEMD).file("proc/70/cmdline", &args.join("\0")).file(
                "proc/70/cgroup",
                "0::/user.slice/user@1000.service/app.slice/desk-watch.service\n",
            )
        };
        for args in [
            ["/usr/bin/journalctl", "-f", "-n", "0", &id].as_slice(),
            &["journalctl", "--user", "--follow", "-t", "systemd-coredump"],
            &["journalctl", "-fn0", &id],
        ] {
            let on = notices(&root(args), AppCrash::On);
            assert_eq!(
                (on.state, on.by.as_deref()),
                (CrashState::Quiet, Some("desk-watch.service")),
                "{args:?}"
            );
            let always = notices(&root(args), AppCrash::Always);
            assert_eq!((always.state, always.by.is_some()), (CrashState::Told, true));
        }
        for args in [
            ["journalctl", "-f"].as_slice(),
            &["journalctl", "-n", "5", &id],
            &["grep", "-f", "x", &id],
        ] {
            assert_eq!(notices(&root(args), AppCrash::On).state, CrashState::Told, "{args:?}");
        }
    }

    #[test]
    fn only_a_unit_about_crashes_counts() {
        for name in [
            "drkonqi-coredump-launcher.socket",
            "update-notifier-crash.path",
            "desk-crash-watch.service",
        ] {
            assert!(waits_for_crashes(name), "{name}");
        }
        for name in [
            "crashplan.service",
            "app-game-crash-4242.scope",
            "drkonqi-coredump-cleanup.timer",
            "pipewire.socket",
        ] {
            assert!(!waits_for_crashes(name), "{name}");
        }
    }
}
