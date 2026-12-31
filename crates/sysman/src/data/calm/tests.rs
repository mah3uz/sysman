use std::cell::RefCell;
use std::collections::HashMap;

use super::live::reachable;
use super::*;

const MANAGER: &str = "/user.slice/user-1000.slice/user@1000.service";
const SYSMAN: u32 = 900;

#[derive(Default)]
struct Fake {
    members: Vec<Member>,
    facts: RefCell<HashMap<String, Facts>>,
    names: Vec<(String, u32)>,
    entries: HashMap<String, String>,
    ancestry: Vec<u32>,
    recalled: RefCell<HashMap<String, u64>>,
    no_processor: bool,
    stuck: bool,
    held: bool,
    done: RefCell<Vec<String>>,
}

impl Fake {
    /// A desk with one unit; the processes are (pid, parent, name).
    fn with(path: &str, processes: &[(u32, u32, &str)]) -> Self {
        let mut desk = Self {
            ancestry: vec![SYSMAN, 1],
            ..Self::default()
        };
        desk.add(path, processes);
        desk
    }

    fn add(&mut self, path: &str, processes: &[(u32, u32, &str)]) {
        let cgroup = format!("{MANAGER}/{path}");
        self.members.extend(processes.iter().map(|(pid, ppid, comm)| Member {
            pid: *pid,
            ppid: *ppid,
            start_ticks: u64::from(*pid),
            comm: (*comm).into(),
            exe: Some(format!("/usr/bin/{comm}")),
            cgroup: cgroup.clone(),
            own: true,
            libraries: Some(vec!["libc.so.6".into()]),
            ..Member::default()
        }));
        let mut path = cgroup.as_str();
        while path != MANAGER {
            let (parent, unit) = path.rsplit_once('/').unwrap();
            self.facts.borrow_mut().entry(unit.into()).or_insert(Facts {
                control_group: path.into(),
                can_freeze: Some(true),
                freezer: "running".into(),
                transient: unit.ends_with(".scope"),
                ..Facts::default()
            });
            path = parent;
        }
    }

    fn unit(&self, unit: &str, change: impl FnOnce(&mut Facts)) {
        change(self.facts.borrow_mut().get_mut(unit).unwrap());
    }

    fn look(&self) -> Group {
        let first = &self.members[0];
        look(self, first.pid, u64::from(first.pid)).unwrap()
    }

    fn refused(&self) -> String {
        let group = self.look();
        assert_eq!(
            group.pause, group.slow,
            "what must be left alone is left alone in both ways"
        );
        group.pause.unwrap_err()
    }
}

impl Desk for Fake {
    fn uid(&self) -> u32 {
        1000
    }

    fn cgroup(&self, pid: u32) -> Option<String> {
        Some(self.members.iter().find(|m| m.pid == pid)?.cgroup.clone())
    }

    fn started(&self, pid: u32) -> Option<u64> {
        self.members.iter().find(|m| m.pid == pid).map(|m| u64::from(m.pid))
    }

    fn ancestry(&self) -> Vec<u32> {
        self.ancestry.clone()
    }

    fn facts(&self, unit: &str) -> Result<Facts, String> {
        self.facts.borrow().get(unit).cloned().ok_or("not loaded".into())
    }

    fn members(&self, cgroup: &str) -> Result<Vec<Member>, String> {
        Ok(self
            .members
            .iter()
            .filter(|m| m.cgroup.starts_with(cgroup))
            .cloned()
            .collect())
    }

    fn inside(&self, cgroup: &str) -> Vec<String> {
        let of = self.members.iter().filter_map(|m| {
            let rest = m.cgroup.strip_prefix(cgroup)?.strip_prefix('/')?;
            rest.split('/').next().map(str::to_owned)
        });
        of.collect()
    }

    fn shares_processor(&self, _: &str) -> bool {
        !self.no_processor
    }

    fn bus_names(&self) -> Result<Vec<(String, u32)>, String> {
        Ok(self.names.clone())
    }

    fn entry(&self, id: &str) -> Option<String> {
        self.entries.get(id).cloned()
    }

    fn unusual(&self) -> Vec<Unusual> {
        let facts = self.facts.borrow();
        let all = facts.values().map(|f| Unusual {
            cgroup: f.control_group.clone(),
            frozen: f.frozen(),
            low: f.weight.is_some_and(|w| w < NORMAL),
        });
        all.filter(|u| u.frozen || u.low).collect()
    }

    fn recall(&self, unit: &str) -> Option<u64> {
        self.recalled.borrow().get(unit).copied()
    }

    fn remember(&self, unit: &str, before: Option<u64>) -> Result<(), String> {
        if let Some(before) = before {
            self.recalled.borrow_mut().insert(unit.into(), before);
        }
        Ok(())
    }

    fn freeze(&self, unit: &str) -> Result<(), String> {
        self.done.borrow_mut().push(format!("freeze {unit}"));
        self.unit(unit, |f| {
            f.freezer = if self.stuck { "freezing" } else { "frozen" }.into()
        });
        if self.stuck { Err("timed out".into()) } else { Ok(()) }
    }

    fn thaw(&self, unit: &str) -> Result<(), String> {
        if self.held {
            return Err("frozen by a parent".into());
        }
        self.done.borrow_mut().push(format!("thaw {unit}"));
        self.unit(unit, |f| f.freezer = "running".into());
        Ok(())
    }

    fn weigh(&self, unit: &str, weight: Option<u64>) -> Result<(), String> {
        self.done.borrow_mut().push(format!("weigh {unit} {weight:?}"));
        self.unit(unit, |f| {
            f.weight = weight;
            f.drop_ins = vec![format!("/run/user/1000/{unit}.d/{SET_BY_HAND}")];
        });
        Ok(())
    }
}

const FIREFOX: &str = "app.slice/app-gnome-firefox-3422.scope";

fn firefox() -> Fake {
    let mut desk = Fake::with(
        FIREFOX,
        &[(10, 1, "firefox"), (11, 10, "Web Content"), (12, 10, "Web Content")],
    );
    desk.entries
        .insert("firefox".into(), "[Desktop Entry]\nName=Firefox\nExec=firefox\n".into());
    desk
}

fn key(pid: u32) -> (u32, u64) {
    (pid, u64::from(pid))
}

#[test]
fn an_app_is_paused_whole_and_the_question_says_so_before() {
    let desk = firefox();
    let group = look(&desk, 11, 11).unwrap();
    assert_eq!((group.pause.clone(), group.slow.clone()), (Ok(()), Ok(())));
    let (title, text) = group.question();
    assert_eq!(title, "Pause “Firefox”?");
    assert!(text.contains("Firefox and 2 processes it started"), "{text}");
    assert!(
        text.contains("windows don't answer") && text.contains("log out"),
        "{text}"
    );
    pause(&desk, key(11), &group.unit).unwrap();
    assert_eq!(*desk.done.borrow(), ["freeze app-gnome-firefox-3422.scope"]);
}

#[test]
fn a_command_in_a_terminal_takes_the_terminal_along_and_every_name_is_said() {
    let desk = Fake::with(
        "app.slice/app-kitty-77.scope",
        &[
            (20, 1, "kitty"),
            (21, 20, "zsh"),
            (22, 20, "zsh"),
            (23, 21, "cargo"),
            (24, 1, "syncthing"),
        ],
    );
    let group = look(&desk, 23, 23).unwrap();
    let (title, text) = group.question();
    assert_eq!(
        title, "Pause “kitty”?",
        "the name in the title is what stops, not what was picked"
    );
    assert!(text.starts_with("cargo can't be paused alone"), "{text}");
    for name in ["zsh (2)", "cargo", "syncthing"] {
        assert!(text.contains(name), "{name} would stop unannounced: {text}");
    }
}

#[test]
fn programs_that_only_share_a_scope_are_not_paused_for_one_of_them() {
    let shared = "app.slice/run-u5.scope";
    let desk = Fake::with(shared, &[(20, 1, "encoder"), (21, 1, "backup")]);
    assert!(desk.refused().contains("started separately"));
    let one = Fake::with(shared, &[(20, 1, "encoder"), (21, 20, "backup")]);
    assert_eq!(
        one.look().pause,
        Ok(()),
        "one started the other, so it is clear what stops"
    );
}

#[test]
fn everything_the_desktop_stands_on_is_left_alone() {
    let refused = |path: &str, comm: &str| Fake::with(path, &[(30, 1, comm)]).refused();
    assert!(refused("session.slice/wayland-wm@hyprland.service", "x").contains("desktop itself"));
    assert!(refused("app.slice/app-graphical.slice/app-Hyprland-waybar-1.scope", "waybar").contains("desktop"));
    assert!(refused("my.slice/thing.service", "thing").contains("can't tell"));
    assert!(
        refused("own.service", "thing").contains("can't tell"),
        "no slice, as before systemd sorted them"
    );
    assert!(
        refused("app.slice/a.service", "kscreenlocker_g").contains("desktop"),
        "the kernel cuts names at 15"
    );

    let desk = |change: fn(&mut Facts)| {
        let desk = Fake::with("app.slice/dms.service", &[(30, 1, "dms")]);
        desk.unit("dms.service", change);
        desk.refused()
    };
    assert!(desk(|f| f.ties = vec!["graphical-session.target".into()]).contains("starts with the desktop"));
    assert!(desk(|f| f.ties = vec!["wayland-session-shutdown.target".into()]).contains("starts with the desktop"));
    assert!(desk(|f| f.ties = vec!["plasma-core.target".into()]).contains("starts with the desktop"));
    assert!(desk(|f| f.needed_by = vec!["wireplumber.service".into()]).contains("wireplumber.service"));
    assert!(desk(|f| f.triggered_by = vec!["ssh-agent.socket".into()]).contains("wait"));
    assert!(desk(|f| f.bus_name = "ca.desrt.dconf".into()).contains("wait"));
    let desk = Fake::with("app.slice/backup.service", &[(30, 1, "restic")]);
    desk.unit("backup.service", |f| {
        f.ties = vec!["default.target".into()];
        f.triggered_by = vec!["backup.timer".into()];
    });
    assert_eq!(
        desk.look().pause,
        Ok(()),
        "a timed backup is what one wants to calm down"
    );
}

#[test]
fn what_a_program_does_gives_it_away_whatever_it_is_called() {
    let refused = |change: fn(&mut Member)| {
        let mut desk = Fake::with("app.slice/app-custom-1.scope", &[(30, 1, "custom"), (31, 30, "part")]);
        change(&mut desk.members[1]);
        desk.refused()
    };
    let loads = |lib: &str| Some(vec![lib.to_owned()]);
    assert!(refused(|m| m.libraries = Some(vec!["libpam.so.0.85.1".into()])).contains("lock the screen"));
    assert!(refused(|m| m.libraries = Some(vec!["libpolkit-agent-1.so.0".into()])).contains("password"));
    assert!(refused(|m| m.libraries = Some(vec!["libgtk-layer-shell.so.0".into()])).contains("draws"));
    assert!(refused(|m| m.sockets = vec!["/run/user/1000/wayland-1".into()]).contains("screen"));
    assert!(refused(|m| m.sockets = vec!["@/tmp/.X11-unix/X0".into()]).contains("screen"));
    assert!(refused(|m| m.sockets = vec!["/run/user/1000/pipewire-0".into()]).contains("sound"));
    assert!(refused(|m| m.reads_keys = true).contains("keyboard"));
    assert!(refused(|m| m.own = false).contains("another user"));

    let mut ghostty = Fake::with("app.slice/app-ghostty-1.scope", &[(30, 1, "ghostty")]);
    ghostty.members[0].libraries = loads("libgtk4-layer-shell.so.0");
    assert_eq!(
        ghostty.look().pause,
        Ok(()),
        "a terminal that can drop down from the edge is still an app"
    );
}

#[test]
fn what_cannot_be_looked_into_is_refused_but_a_browsers_own_pages_are_not() {
    let mut desk = firefox();
    desk.members[2].libraries = None;
    assert_eq!(desk.look().pause, Ok(()));
    desk.members[0].libraries = None;
    assert!(desk.refused().contains("can't look into firefox"));
}

#[test]
fn the_holder_of_a_name_the_desktop_calls_is_refused_and_a_file_manager_is_not() {
    let mut desk = firefox();
    desk.names = vec![
        ("org.mpris.MediaPlayer2.firefox".into(), 10),
        ("org.freedesktop.FileManager1".into(), 10),
    ];
    assert_eq!(desk.look().pause, Ok(()));
    desk.names.push(("org.freedesktop.secrets".into(), 12));
    assert!(desk.refused().contains("wait for its answer"));
}

#[test]
fn an_app_the_bus_started_is_still_an_app() {
    let unit = "dbus-:1.2-org.gnome.Nautilus@0.service";
    let path = format!("app.slice/app-dbus\\x2d:1.2\\x2dorg.gnome.Nautilus.slice/{unit}");
    let mut desk = Fake::with(&path, &[(40, 1, "nautilus")]);
    assert!(
        desk.refused().contains("wait"),
        "without an app of that name it is a helper others wait for"
    );
    let entry = "[Desktop Entry]\nName=Files\n";
    desk.entries.insert("org.gnome.Nautilus".into(), entry.into());
    assert_eq!((desk.look().pause, desk.look().name), (Ok(()), "Files".into()));
    desk.entries
        .insert("org.gnome.Nautilus".into(), format!("{entry}NoDisplay=true\n"));
    assert!(desk.refused().contains("wait"));
}

#[test]
fn sysman_never_stops_itself_or_what_it_was_started_from() {
    let mut desk = firefox();
    desk.ancestry = vec![SYSMAN, 12, 1];
    assert!(desk.refused().contains("started from it"));
    desk.ancestry = vec![12, 1];
    assert!(desk.refused().contains("itself"));
    let collector = Fake::with("app.slice/sysmand.service", &[(50, 1, "sysmand")]);
    assert!(collector.refused().contains("sysman needs it"));
}

#[test]
fn a_program_without_a_unit_of_its_own_says_why_nothing_is_offered() {
    let why = |path: &str| Place::of(path, 1000).err().unwrap();
    assert!(why("/user.slice/user-1000.slice/session-2.scope").contains("login session"));
    assert!(why("/system.slice/cups.service").contains("administrator"));
    assert!(why("/user.slice/user-1001.slice/user@1001.service/app.slice/a.scope").contains("administrator"));
    assert!(why("/").contains("group of its own"));
    assert!(why(&format!("{MANAGER}/init.scope")).contains("as a whole"));
    let path = format!("{MANAGER}/app.slice/podman.service/inner.scope");
    assert_eq!(
        Place::of(&path, 1000).unwrap().unit,
        "podman.service",
        "the user's manager knows only the outer one"
    );
}

#[test]
fn a_system_that_cannot_do_it_says_what_is_missing() {
    let unit = "app-gnome-firefox-3422.scope";
    let mut desk = firefox();
    desk.unit(unit, |f| f.can_freeze = None);
    desk.no_processor = true;
    let group = desk.look();
    assert!(group.pause.unwrap_err().contains("systemd 246"));
    assert!(group.slow.unwrap_err().contains("systemd 252"));
    desk.unit(unit, |f| f.can_freeze = Some(false));
    assert!(desk.look().pause.unwrap_err().contains("control groups"));
}

#[test]
fn a_service_that_must_report_in_is_slowed_but_not_paused_as_that_would_end_it() {
    let desk = Fake::with("app.slice/indexer.service", &[(30, 1, "indexer")]);
    desk.unit("indexer.service", |f| f.watchdog = true);
    let group = desk.look();
    assert!(group.pause.unwrap_err().contains("end it"));
    assert_eq!(group.slow, Ok(()));
}

#[test]
fn a_reused_pid_or_another_unit_is_never_touched() {
    let desk = firefox();
    let unit = "app-gnome-firefox-3422.scope";
    assert!(pause(&desk, (10, 500), unit).unwrap_err().contains("exited"));
    assert!(slow(&desk, (10, 500), unit).unwrap_err().contains("exited"));
    assert!(
        pause(&desk, key(10), "app-other-1.scope")
            .unwrap_err()
            .contains("another group")
    );
    desk.unit(unit, |f| f.needed_by = vec!["new.service".into()]);
    assert!(
        pause(&desk, key(10), unit).is_err(),
        "the rules hold at the last moment too"
    );
    assert!(desk.done.borrow().is_empty());
}

#[test]
fn a_pause_that_does_not_finish_is_taken_back() {
    let mut desk = firefox();
    desk.stuck = true;
    let unit = "app-gnome-firefox-3422.scope";
    assert_eq!(pause(&desk, key(10), unit), Err("timed out".into()));
    assert_eq!(*desk.done.borrow(), [format!("freeze {unit}"), format!("thaw {unit}")]);
}

#[test]
fn back_to_normal_gives_back_the_share_it_had() {
    let desk = firefox();
    let unit = "app-gnome-firefox-3422.scope";
    slow(&desk, key(10), unit).unwrap();
    assert_eq!(desk.look().slow, Err("It gets less already.".into()));
    undo(&desk, Kind::Slowed, unit).unwrap();
    assert_eq!(desk.facts(unit).unwrap().weight, None, "none was set before");

    desk.unit(unit, |f| (f.weight, f.drop_ins) = (Some(50), Vec::new()));
    slow(&desk, key(10), unit).unwrap();
    assert_eq!(marks(&desk).len(), 1);
    undo(&desk, Kind::Slowed, unit).unwrap();
    assert_eq!(desk.facts(unit).unwrap().weight, Some(50));
    assert!(marks(&desk).is_empty(), "its usual share is not a mark, however small");
}

#[test]
fn an_app_with_a_slice_of_its_own_is_weighed_there_or_nothing_would_change() {
    let slice = "app-org.chromium.Chromium.slice";
    let mut desk = Fake::with(
        &format!("app.slice/{slice}/app-org.chromium.Chromium-5.scope"),
        &[(60, 1, "chromium")],
    );
    desk.add(
        &format!("app.slice/{slice}/app-org.chromium.Chromium-6.scope"),
        &[(61, 1, "chromium")],
    );
    slow(&desk, key(60), "app-org.chromium.Chromium-5.scope").unwrap();
    assert_eq!(*desk.done.borrow(), [format!("weigh {slice} Some(20)")]);
    let marks = marks(&desk);
    assert_eq!(
        (marks[0].unit.as_str(), marks[0].pids.len(), marks[0].until_closed),
        (slice, 2, false)
    );

    let mut shared = Fake::with("app.slice/app-mine.slice/a.service", &[(60, 1, "a")]);
    shared.add("app.slice/app-mine.slice/b.service", &[(61, 1, "b")]);
    assert!(shared.look().slow.unwrap_err().contains("shares"));
}

#[test]
fn a_mark_shows_what_was_done_elsewhere_and_leads_back_even_for_what_sysman_would_not_touch() {
    let desk = Fake::with("app.slice/dms.service", &[(30, 1, "dms"), (31, 30, "qs")]);
    desk.unit("dms.service", |f| {
        f.ties = vec!["graphical-session.target".into()];
        f.freezer = "frozen".into();
    });
    let found = marks(&desk);
    assert_eq!(
        (found[0].kind, found[0].name.as_str(), found[0].pids.len()),
        (Kind::Paused, "dms", 2)
    );
    undo(&desk, found[0].kind, &found[0].unit).unwrap();
    assert!(marks(&desk).is_empty());

    desk.unit("dms.service", |f| f.weight = Some(30));
    assert!(
        marks(&desk).is_empty(),
        "a small share from its unit file is how it always runs"
    );
}

#[test]
fn a_whole_slice_paused_elsewhere_is_continued_as_a_whole() {
    let desk = firefox();
    desk.unit("app.slice", |f| f.freezer = "frozen".into());
    desk.unit("app-gnome-firefox-3422.scope", |f| {
        f.freezer = "frozen-by-parent".into()
    });
    let found = marks(&desk);
    assert_eq!(
        (found.len(), found[0].unit.as_str()),
        (1, "app.slice"),
        "systemd refuses to continue only the app"
    );
    assert_eq!(desk.look().pause, Err("It is paused already.".into()));
}

#[test]
fn a_paused_unit_is_woken_before_systemd_is_asked_to_stop_it() {
    let desk = firefox();
    let unit = "app-gnome-firefox-3422.scope";
    wake(&desk, unit).unwrap();
    assert!(desk.done.borrow().is_empty());
    desk.freeze(unit).unwrap();
    wake(&desk, unit).unwrap();
    assert_eq!(desk.done.borrow().last().unwrap(), &format!("thaw {unit}"));
}

#[test]
fn a_paused_program_is_asked_to_exit_only_once_it_can_hear_it() {
    let mut desk = firefox();
    let unit = "app-gnome-firefox-3422.scope";
    desk.freeze(unit).unwrap();
    let mut heard = None;
    continue_to_end(&desk, unit, || {
        heard = Some(desk.facts(unit)?.freezer);
        Ok(())
    })
    .unwrap();
    assert_eq!(heard.as_deref(), Some("running"));

    desk.held = true;
    let failed = continue_to_end(&desk, unit, || {
        panic!("it would exit by surprise when it is continued later")
    });
    assert!(failed.unwrap_err().contains("could not be continued"));
}

#[test]
fn a_test_build_cannot_reach_the_desktop_it_runs_on() {
    for unit in [
        "dms.service",
        "app.slice",
        "app-gnome-firefox-3422.scope",
        "my-sysman-test-1.scope",
    ] {
        assert!(reachable(unit).is_err(), "{unit}");
    }
    assert_eq!(reachable("sysman-test-1.scope"), Ok(()));
    assert_eq!(reachable("app-sysman-test-1.scope"), Ok(()));
}

#[test]
#[ignore = "pauses and slows a sleep of its own in this user's service manager"]
fn on_this_machine_a_program_stands_still_and_runs_on() {
    use std::process::{Command, Stdio};
    use std::time::Duration;

    let unit = format!("sysman-test-{}.scope", std::process::id());
    let mut run = Command::new("systemd-run")
        .args(["--user", "--scope", "--quiet", "--slice=app.slice", "--unit", &unit])
        .args([
            "sh",
            "-c",
            "while :; do :; done & bash -c 'trap \"exit 3\" TERM; while :; do sleep 0.05; done'",
        ])
        .stdin(Stdio::null())
        .spawn()
        .unwrap();
    std::thread::sleep(Duration::from_secs(1));
    let desk = Live::default();
    let path = format!("{MANAGER}/app.slice/{unit}").replace("1000", &desk.uid().to_string());
    let members = desk.members(&path).unwrap();
    let busy = members.iter().rfind(|m| m.comm == "sh").unwrap().pid;
    let key = (busy, desk.started(busy).unwrap());
    let used = || {
        let stat = std::fs::read_to_string(format!("/sys/fs/cgroup{path}/cpu.stat")).unwrap();
        stat.lines().next().unwrap().to_owned()
    };
    let moves = || {
        let before = used();
        std::thread::sleep(Duration::from_millis(300));
        before != used()
    };
    let marked = || -> Vec<Kind> {
        let all = marks(&Live::default());
        all.into_iter().filter(|m| m.unit == unit).map(|m| m.kind).collect()
    };
    let group = look(&desk, key.0, key.1).unwrap();
    println!("{group:?}\n{}", group.question().1);
    assert!(moves());
    pause(&desk, key, &unit).unwrap();
    assert!(!moves() && marked() == [Kind::Paused]);
    let stop = |verb: &str| {
        let ran = Command::new("systemctl")
            .args(["--user", verb, &unit])
            .output()
            .unwrap();
        println!(
            "systemctl {verb} while paused: {}",
            String::from_utf8_lossy(&ran.stderr)
        );
    };
    stop("stop");
    if desk.facts(&unit).is_ok() {
        undo(&desk, Kind::Paused, &unit).unwrap();
        assert!(moves() && marked().is_empty());
        slow(&desk, key, &unit).unwrap();
        let weight = || std::fs::read_to_string(format!("/sys/fs/cgroup{path}/cpu.weight"));
        assert_eq!((weight().unwrap().trim(), marked()), ("20", vec![Kind::Slowed]));
        undo(&desk, Kind::Slowed, &unit).unwrap();
        assert!(marked().is_empty() && weight().map_or(true, |w| w.trim() == "100"));
        pause(&desk, key, &unit).unwrap();
        let child = members.iter().find(|m| m.comm == "bash").unwrap().pid;
        let term = || match unsafe { libc::kill(child as i32, libc::SIGTERM) } {
            0 => Ok(()),
            _ => Err("it was not reached".to_owned()),
        };
        let gone = || {
            std::thread::sleep(Duration::from_millis(200));
            desk.members(&path).unwrap().iter().all(|m| m.pid != child)
        };
        term().unwrap();
        assert!(!gone(), "it would save its work first, and cannot while it is paused");
        continue_to_end(&desk, &unit, || Ok(())).unwrap();
        assert!(gone(), "it does once it runs on");
        pause(&desk, key, &unit).unwrap();
        wake(&desk, &unit).unwrap();
        stop("stop");
    }
    assert!(desk.facts(&unit).is_err(), "it is gone after it was woken and stopped");
    run.wait().unwrap();
}

#[test]
#[ignore = "reads what every program of this user would offer and changes nothing"]
fn on_this_machine_what_each_program_would_offer() {
    let desk = Live::default();
    let mut seen = std::collections::BTreeMap::new();
    let started = std::time::Instant::now();
    for entry in std::fs::read_dir("/proc").unwrap().flatten() {
        let Some(pid) = entry.file_name().to_str().and_then(|n| n.parse::<u32>().ok()) else {
            continue;
        };
        let Some(path) = desk.cgroup(pid).filter(|p| p.contains("/user.slice/")) else {
            continue;
        };
        let (Some(start), false) = (desk.started(pid), seen.contains_key(&path)) else {
            continue;
        };
        let line = match look(&desk, pid, start) {
            Ok(g) => format!("{} | pause: {:?} | slow: {:?} | {}", g.name, g.pause, g.slow, g.reach()),
            Err(e) => e,
        };
        seen.insert(path, line);
    }
    let n = seen.len() as u32;
    for (path, line) in seen {
        println!("{}\n    {line}", path.rsplit('/').next().unwrap());
    }
    println!("{n} units, {:?} each", started.elapsed() / n);
    let started = std::time::Instant::now();
    println!("marks {:?} in {:?}", marks(&Live::default()), started.elapsed());
}

thread_local! {
    static SCREEN: RefCell<Option<std::rc::Rc<Fake>>> = RefCell::default();
}

/// Stands in for the desktop under the Processes screen on this test's thread: Firefox, whose first pid is 10.
pub(crate) fn on_screen() {
    SCREEN.set(Some(std::rc::Rc::new(firefox())));
}

pub(crate) fn installed() -> Option<std::rc::Rc<dyn Desk>> {
    SCREEN.with_borrow(|desk| desk.clone().map(|desk| desk as std::rc::Rc<dyn Desk>))
}

/// What was done to it.
pub(crate) fn done() -> Vec<String> {
    SCREEN.with_borrow(|desk| desk.as_ref().map(|d| d.done.borrow().clone()).unwrap_or_default())
}
