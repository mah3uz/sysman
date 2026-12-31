mod live;
#[cfg(test)]
mod tests;

use std::path::Path;

pub use live::Live;

use super::why::{SHELLS, app_desktop_id, desktop_candidates, desktop_name, is_terminal, unescape};

/// Against the usual 100, so a fifth of what other programs get while the processor is busy.
const LOW: u64 = 20;
const NORMAL: u64 = 100;
/// systemd's own name for what was set while a unit runs; a weight without it is the unit's usual one.
const SET_BY_HAND: &str = "50-CPUWeight.conf";
/// Slices that hold apps which have nothing to do with each other.
const COMMON_SLICES: [&str; 4] = [
    "app.slice",
    "app-graphical.slice",
    "background.slice",
    "background-graphical.slice",
];
const NAMED: usize = 4;

/// Parts of a desktop that no unit relation, socket, library or bus name gives away on every system.
const DESKTOP_PROGRAMS: &[&str] = &[
    "gnome-shell",
    "mutter",
    "kwin_wayland",
    "kwin_x11",
    "plasmashell",
    "Hyprland",
    "sway",
    "swayfx",
    "river",
    "niri",
    "labwc",
    "wayfire",
    "weston",
    "cage",
    "cosmic-comp",
    "cosmic-panel",
    "cosmic-session",
    "xfwm4",
    "xfce4-session",
    "xfce4-panel",
    "xfdesktop",
    "cinnamon",
    "muffin",
    "marco",
    "mate-session",
    "mate-panel",
    "lxqt-session",
    "lxqt-panel",
    "budgie-panel",
    "budgie-wm",
    "openbox",
    "i3",
    "bspwm",
    "awesome",
    "dwm",
    "qtile",
    "picom",
    "Xorg",
    "Xwayland",
    "xwayland-satellite",
    "waybar",
    "polybar",
    "quickshell",
    "qs",
    "ags",
    "eww",
    "swaync",
    "mako",
    "dunst",
    "fcitx",
    "fcitx5",
    "ibus-daemon",
    "ibus-x11",
    "uim-xim",
    "pipewire",
    "pipewire-pulse",
    "wireplumber",
    "pulseaudio",
    "easyeffects",
    "jamesdsp",
    "swaylock",
    "hyprlock",
    "gtklock",
    "waylock",
    "i3lock",
    "slock",
    "xscreensaver",
    "xsecurelock",
    "light-locker",
    "xss-lock",
    "kscreenlocker_greet",
    "swayidle",
    "hypridle",
    "orca",
    "squeekboard",
    "maliit-keyboard",
    "onboard",
    "gnome-keyring-daemon",
    "kwalletd5",
    "kwalletd6",
    "ssh-agent",
    "gpg-agent",
    "dbus-daemon",
    "dbus-broker",
    "dbus-broker-launch",
    "systemd",
];

/// Names on the session bus that the desktop and other apps call and wait for.
const DESKTOP_NAMES: &[&str] = &[
    "org.freedesktop.",
    "org.a11y.",
    "org.gnome.Shell",
    "org.gnome.Mutter",
    "org.gnome.SessionManager",
    "org.gnome.SettingsDaemon",
    "org.gnome.ScreenSaver",
    "org.gnome.keyring",
    "org.kde.StatusNotifierWatcher",
    "org.kde.StatusNotifierHost",
    "org.kde.KWin",
    "org.kde.plasmashell",
    "org.kde.ksmserver",
    "org.kde.kglobalaccel",
    "org.kde.kded",
    "org.kde.kwalletd",
    "org.kde.screensaver",
    "org.fcitx.",
    "org.pulseaudio.",
    "org.pipewire.",
    "org.gtk.vfs",
    "ca.desrt.dconf",
];
/// A file manager and an app store hold these beside their windows, and nothing waits for them long.
const APP_NAMES: [&str; 2] = ["org.freedesktop.FileManager1", "org.freedesktop.PackageKit"];

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Facts {
    pub control_group: String,
    /// `PartOf`, `Requisite`, `WantedBy`, `OnSuccess` and `OnFailure`.
    pub ties: Vec<String>,
    /// `RequiredBy`, `BoundBy` and `RequisiteOf`: what stops with it.
    pub needed_by: Vec<String>,
    pub triggered_by: Vec<String>,
    pub bus_name: String,
    /// `None` on a systemd too old to pause anything.
    pub can_freeze: Option<bool>,
    pub freezer: String,
    /// `None` when none is set.
    pub weight: Option<u64>,
    pub drop_ins: Vec<String>,
    pub transient: bool,
}

impl Facts {
    fn frozen(&self) -> bool {
        matches!(self.freezer.as_str(), "frozen" | "freezing")
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Member {
    pub pid: u32,
    pub ppid: u32,
    pub start_ticks: u64,
    pub comm: String,
    pub exe: Option<String>,
    pub cgroup: String,
    /// It runs as this user in every way, so it is not under `sudo`.
    pub own: bool,
    /// Names of the libraries it has loaded; `None` when they can't be read.
    pub libraries: Option<Vec<String>>,
    /// The Unix sockets it answers on, by path.
    pub sockets: Vec<String>,
    /// It reads a keyboard or mouse itself, as a program that remaps keys does.
    pub reads_keys: bool,
}

/// A group of processes that is not as usual, as the kernel shows it.
#[derive(Debug, Clone, PartialEq)]
pub struct Unusual {
    pub cgroup: String,
    pub frozen: bool,
    pub low: bool,
}

/// The user's service manager and the processes in its units; tests put a fake in its place.
pub trait Desk {
    fn uid(&self) -> u32;
    fn cgroup(&self, pid: u32) -> Option<String>;
    /// Unix seconds.
    fn started(&self, pid: u32) -> Option<u64>;
    /// This program and everything it was started by.
    fn ancestry(&self) -> Vec<u32>;
    fn facts(&self, unit: &str) -> Result<Facts, String>;
    fn members(&self, cgroup: &str) -> Result<Vec<Member>, String>;
    /// The units and slices directly in a slice.
    fn inside(&self, cgroup: &str) -> Vec<String>;
    fn shares_processor(&self, cgroup: &str) -> bool;
    fn bus_names(&self) -> Result<Vec<(String, u32)>, String>;
    /// The text of an app's `.desktop` file.
    fn entry(&self, id: &str) -> Option<String>;
    fn unusual(&self) -> Vec<Unusual>;
    /// The weight a unit had before it was given less, for as long as the user is logged in.
    fn recall(&self, unit: &str) -> Option<u64>;
    fn remember(&self, unit: &str, before: Option<u64>) -> Result<(), String>;
    fn freeze(&self, unit: &str) -> Result<(), String>;
    fn thaw(&self, unit: &str) -> Result<(), String>;
    fn weigh(&self, unit: &str, weight: Option<u64>) -> Result<(), String>;
}

/// What pausing or slowing one process reaches: everything in its unit.
#[derive(Debug, Clone, PartialEq)]
pub struct Group {
    pub unit: String,
    pub name: String,
    /// The process that was picked, when the group is another program's.
    pub picked: Option<String>,
    /// The rest, by name and how often, the most frequent first.
    pub others: Vec<(String, usize)>,
    /// They are not all parts of one program, so each is named.
    pub mixed: bool,
    pub pause: Result<(), String>,
    pub slow: Result<(), String>,
    /// What `CPUWeight` is set on: the app's own slice where it has one, as a weight counts only among neighbours.
    weighed: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Kind {
    Paused,
    Slowed,
}

/// A program that is paused or gets less, whoever did it.
#[derive(Debug, Clone, PartialEq)]
pub struct Mark {
    pub kind: Kind,
    pub unit: String,
    pub name: String,
    pub pids: Vec<u32>,
    /// It is over once the program closes, not only at the log out.
    pub until_closed: bool,
}

struct Place<'a> {
    slices: Vec<&'a str>,
    unit: &'a str,
    /// The path up to and with the user's service manager.
    manager: &'a str,
}

impl<'a> Place<'a> {
    fn of(path: &'a str, uid: u32) -> Result<Self, String> {
        let manager = format!("/user@{uid}.service");
        let Some(at) = path.find(&format!("{manager}/")).map(|i| i + manager.len()) else {
            return Err(if path.contains("/session-") {
                "It runs directly in your login session, together with the desktop."
            } else if path.contains("/system.slice/") || path.contains("/user@") {
                "Your account did not start it, so only an administrator can."
            } else {
                "Your system does not keep it in a group of its own."
            }
            .into());
        };
        let mut slices = Vec::new();
        for part in path[at + 1..].split('/') {
            if part.ends_with(".slice") {
                slices.push(part);
            } else if (part.ends_with(".service") || part.ends_with(".scope")) && part != "init.scope" {
                let manager = &path[..at];
                return Ok(Self {
                    slices,
                    unit: part,
                    manager,
                });
            } else {
                break;
            }
        }
        Err("It belongs to the login session as a whole.".into())
    }

    fn slice_path(&self, depth: usize) -> String {
        format!("{}/{}", self.manager, self.slices[..=depth].join("/"))
    }
}

fn is_app(desk: &dyn Desk, unit: &str) -> bool {
    if unit.starts_with("app-") || unit.starts_with("snap.") {
        return true;
    }
    // the bus starts apps under `dbus-:1.2-<name>@0.service`
    let name = unit
        .strip_prefix("dbus-")
        .and_then(|u| u.split_once('-'))
        .and_then(|(_, u)| u.split_once('@'))
        .map(|(name, _)| unescape(name));
    name.is_some_and(|n| in_menu(desk, &n))
}

fn in_menu(desk: &dyn Desk, id: &str) -> bool {
    desk.entry(id)
        .is_some_and(|e| desktop_name(&e).is_some() && e.lines().all(|l| l.trim() != "NoDisplay=true"))
}

fn is_session(target: &str) -> bool {
    target.ends_with(".target") && (target.contains("session") || target.starts_with("plasma"))
}

fn same_name(comm: &str, name: &str) -> bool {
    // the kernel keeps 15 characters
    comm == &name[..name.len().min(15)]
}

/// Why a unit must be left alone. Whatever is not understood is refused: pausing the wrong one takes the desktop away.
fn refusal(desk: &dyn Desk, place: &Place, facts: &Facts, members: &[Member]) -> Option<String> {
    let say = |s: &str| Some(s.to_owned());
    match place.slices.first() {
        Some(&"app.slice" | &"background.slice") => {}
        Some(&"session.slice") => return say("It is a part of the desktop itself."),
        _ => return say("sysman can't tell what else depends on it."),
    }
    if members.is_empty() {
        return say("sysman can't see what runs in it.");
    }
    let ancestry = desk.ancestry();
    if members.iter().any(|m| ancestry.first() == Some(&m.pid)) {
        return say("sysman itself runs in it.");
    }
    if members.iter().any(|m| ancestry.contains(&m.pid)) {
        return say("sysman was started from it.");
    }
    if members.iter().any(|m| m.comm == "sysman" || m.comm == "sysmand") {
        return say("sysman needs it.");
    }
    let app = is_app(desk, place.unit);
    if let Some(other) = facts.needed_by.first() {
        return Some(format!("{} can't work without it.", unescape(other)));
    }
    if facts.triggered_by.iter().any(|t| t.ends_with(".socket")) {
        return say("Other programs talk to it and would wait for its answer.");
    }
    if !app && facts.ties.iter().any(|t| is_session(t)) {
        return say("It starts with the desktop and is a part of it.");
    }
    if (!facts.bus_name.is_empty() || place.unit.starts_with("dbus-")) && !app && !in_menu(desk, &facts.bus_name) {
        return say("Other programs talk to it and would wait for its answer.");
    }
    if let Some(m) = members.iter().find(|m| !m.own) {
        return Some(format!("{} in it runs as another user.", m.comm));
    }
    for m in members {
        // a browser hides its page processes, but not the one that started them
        let Some(libraries) = &m.libraries else {
            if members.iter().any(|p| p.pid == m.ppid) {
                continue;
            }
            return Some(format!(
                "sysman can't look into {}, so it can't tell what it does.",
                m.comm
            ));
        };
        let loads = |name: &str| libraries.iter().any(|l| l.starts_with(name));
        if loads("libpam.so") || loads("libpolkit-agent-1.so") {
            return Some(format!("{} can lock the screen or ask for your password.", m.comm));
        }
        let draws = loads("libgtk-layer-shell") || loads("libgtk4-layer-shell") || loads("libLayerShellQt");
        if draws && !is_terminal(&m.comm) {
            return Some(format!("{} draws a part of the desktop.", m.comm));
        }
        if m.reads_keys {
            return Some(format!("Your keyboard or mouse goes through {}.", m.comm));
        }
        if let Some(what) = m.sockets.iter().find_map(|s| serves(s)) {
            return Some(format!("{} {what}.", m.comm));
        }
        if DESKTOP_PROGRAMS.iter().any(|p| same_name(&m.comm, p)) {
            return Some(format!("{} is a part of the desktop.", m.comm));
        }
    }
    let names = match desk.bus_names() {
        Ok(names) => names,
        Err(e) => return Some(format!("sysman can't tell who else uses it ({e}).")),
    };
    let wanted = |n: &str| DESKTOP_NAMES.iter().any(|d| n.starts_with(d)) && !APP_NAMES.contains(&n);
    let holds = |pid: u32| members.iter().find(|m| m.pid == pid);
    if let Some(m) = names.iter().filter(|(n, _)| wanted(n)).find_map(|(_, pid)| holds(*pid)) {
        return Some(format!(
            "The desktop talks to {} and would wait for its answer.",
            m.comm
        ));
    }
    let main = main(members)?;
    let service = place.unit.ends_with(".service");
    if !app && !service && members.iter().any(|m| is_root(m, members) && !related(m, main)) {
        return say(
            "Programs that were started separately share its group, and sysman can't tell which belong together.",
        );
    }
    None
}

fn serves(socket: &str) -> Option<&'static str> {
    let name = Path::new(socket).file_name()?.to_str()?;
    let parent = Path::new(socket).parent().and_then(|p| p.file_name()?.to_str());
    if parent == Some(".X11-unix") || name.starts_with("wayland-") {
        return Some("puts windows on the screen");
    }
    if name.starts_with("pipewire-") || parent == Some("pulse") {
        return Some("plays the sound of other programs");
    }
    let answers = matches!(parent, Some("keyring" | "at-spi" | "gnupg")) || name == "bus" || name.starts_with("dbus-");
    answers.then_some("answers other programs, which would wait")
}

fn is_root(m: &Member, members: &[Member]) -> bool {
    members.iter().all(|p| p.pid != m.ppid)
}

/// The program that was started first in a group.
fn main(members: &[Member]) -> Option<&Member> {
    let roots = members.iter().filter(|m| is_root(m, members));
    roots.min_by_key(|m| (m.start_ticks, m.pid))
}

fn related(m: &Member, main: &Member) -> bool {
    let folder = |m: &Member| {
        let folder = Path::new(m.exe.as_deref()?).parent()?.to_owned();
        (!folder.ends_with("bin")).then_some(folder)
    };
    m.comm == main.comm || (m.exe.is_some() && m.exe == main.exe) || folder(m).is_some_and(|f| Some(f) == folder(main))
}

fn runs_others(m: &Member) -> bool {
    is_terminal(&m.comm) || SHELLS.contains(&m.comm.as_str())
}

fn called(desk: &dyn Desk, unit: &str, main: &Member) -> String {
    let id = match unit.strip_prefix("dbus-") {
        Some(rest) => rest.split_once('-').map_or(rest, |(_, r)| r),
        None if unit.starts_with("app-") => unit,
        None => return main.comm.clone(),
    };
    let ids = desktop_candidates(&app_desktop_id(id));
    ids.iter()
        .find_map(|id| desktop_name(&desk.entry(id)?))
        .unwrap_or_else(|| main.comm.clone())
}

fn count(names: impl Iterator<Item = String>) -> Vec<(String, usize)> {
    let mut out: Vec<(String, usize)> = Vec::new();
    for name in names {
        match out.iter_mut().find(|(n, _)| *n == name) {
            Some((_, n)) => *n += 1,
            None => out.push((name, 1)),
        }
    }
    out.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    out
}

/// The unit or slice whose weight decides what the app gets, or why there is none.
fn weighed(desk: &dyn Desk, place: &Place) -> Result<String, String> {
    let mut target = place.unit;
    for (depth, slice) in place.slices.iter().enumerate().rev() {
        if depth == 0 || COMMON_SLICES.contains(slice) {
            break;
        }
        let inside = desk.inside(&place.slice_path(depth));
        let id = app_desktop_id(target);
        if inside
            .iter()
            .any(|other| other != target && app_desktop_id(other) != id)
        {
            return Err("It shares what it gets with other programs.".into());
        }
        target = slice;
    }
    Ok(target.to_owned())
}

fn slowed(desk: &dyn Desk, unit: &str, facts: &Facts) -> bool {
    let by_hand = facts.drop_ins.iter().any(|d| d.ends_with(SET_BY_HAND));
    by_hand && facts.weight.is_some_and(|w| w < NORMAL) && facts.weight != desk.recall(unit)
}

fn same_instance(desk: &dyn Desk, pid: u32, start_time: u64) -> bool {
    // the kernel works the boot time out again from a clock that is being corrected, so it can move by a second
    desk.started(pid).is_some_and(|s| s.abs_diff(start_time) <= 1)
}

/// What pausing or slowing this process would reach and whether it may be done; an error when it has no unit.
pub fn look(desk: &dyn Desk, pid: u32, start_time: u64) -> Result<Group, String> {
    if !same_instance(desk, pid, start_time) {
        return Err("It has already exited.".into());
    }
    let path = desk.cgroup(pid).ok_or("sysman can't tell which group it is in.")?;
    let place = Place::of(&path, desk.uid())?;
    let facts = desk.facts(place.unit)?;
    let within = |cgroup: &str| {
        cgroup
            .strip_prefix(&facts.control_group)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
    };
    if facts.control_group.is_empty() || !within(&path) {
        return Err("It moved to another group just now.".into());
    }
    let target = weighed(desk, &place);
    let slice = target.as_ref().ok().filter(|t| *t != place.unit);
    let all = match slice.and_then(|s| place.slices.iter().position(|p| p == s)) {
        Some(depth) => desk.members(&place.slice_path(depth))?,
        None => desk.members(&facts.control_group)?,
    };
    let refused = refusal(desk, &place, &facts, &all);
    let members: Vec<Member> = all.into_iter().filter(|m| within(&m.cgroup)).collect();
    let main = main(&members).ok_or("sysman can't see what runs in it.")?;
    let mixed = members
        .iter()
        .any(|m| runs_others(m) || (is_root(m, &members) && !related(m, main)));
    let weight = match &target {
        Ok(t) if *t != place.unit => desk.facts(t)?,
        _ => facts.clone(),
    };
    let slowed = target.as_ref().is_ok_and(|t| slowed(desk, t, &weight));
    let paused = facts.frozen() || facts.freezer.ends_with("-by-parent");
    let may = refused.map_or(Ok(()), Err);
    let pause = may.clone().and(match facts.can_freeze {
        _ if paused => Err("It is paused already.".into()),
        Some(true) => Ok(()),
        Some(false) => Err("Your system can't pause programs; it needs version 2 of control groups.".into()),
        None => Err("Your system can't pause programs; it needs systemd 246 or newer.".into()),
    });
    let slow = may.and(match &target {
        Err(why) => Err(why.clone()),
        Ok(_) if slowed || weight.weight.is_some_and(|w| w <= LOW) => Err("It gets less already.".into()),
        Ok(_) if !desk.shares_processor(place.manager) => {
            Err("Your system does not let your account share out the processor; it needs systemd 252 or newer.".into())
        }
        Ok(_) => Ok(()),
    });
    let picked = members.iter().find(|m| m.pid == pid).map(|m| m.comm.clone());
    Ok(Group {
        name: called(desk, place.unit, main),
        picked: picked.filter(|_| pid != main.pid && mixed),
        others: count(members.iter().filter(|m| m.pid != main.pid).map(|m| m.comm.clone())),
        mixed,
        pause,
        slow,
        weighed: target.unwrap_or_default(),
        unit: place.unit.to_owned(),
    })
}

/// The same process in the same unit, checked again right before anything is done to it.
fn again(desk: &dyn Desk, (pid, start_time): (u32, u64), unit: &str) -> Result<Group, String> {
    let group = look(desk, pid, start_time)?;
    if group.unit != unit {
        return Err("It moved to another group just now.".into());
    }
    Ok(group)
}

pub fn pause(desk: &dyn Desk, key: (u32, u64), unit: &str) -> Result<(), String> {
    again(desk, key, unit)?.pause?;
    desk.freeze(unit).map_err(|e| {
        // a pause that did not finish must not hold a part of the program
        match desk.facts(unit) {
            Ok(f) if f.freezer == "running" => e,
            _ => match desk.thaw(unit) {
                Ok(()) => e,
                Err(thaw) => format!("{e} It may be half paused: {thaw}"),
            },
        }
    })
}

pub fn slow(desk: &dyn Desk, key: (u32, u64), unit: &str) -> Result<(), String> {
    let group = again(desk, key, unit)?;
    group.slow?;
    let before = desk.facts(&group.weighed)?.weight;
    desk.remember(&group.weighed, before)?;
    desk.weigh(&group.weighed, Some(LOW))
}

/// Takes back what a mark shows. Nothing is asked and nothing refused: this only gives a program back what it had.
pub fn undo(desk: &dyn Desk, kind: Kind, unit: &str) -> Result<(), String> {
    match kind {
        Kind::Paused => desk.thaw(unit),
        Kind::Slowed => desk.weigh(unit, desk.recall(unit)),
    }
}

/// Lets a paused unit run on, since systemd neither stops nor restarts one that is paused.
pub fn wake(desk: &dyn Desk, unit: &str) -> Result<(), String> {
    match desk.facts(unit) {
        Ok(f) if f.frozen() => desk.thaw(unit),
        _ => Ok(()),
    }
}

/// A paused process answers a request to exit only once it continues, so one that can't is not asked: it would exit later.
pub fn continue_to_end(desk: &dyn Desk, unit: &str, end: impl FnOnce() -> Result<(), String>) -> Result<(), String> {
    desk.thaw(unit)
        .map_err(|e| format!("it is paused and could not be continued: {e}"))?;
    end()
}

/// Every program of this user that is paused or gets less now.
pub fn marks(desk: &dyn Desk) -> Vec<Mark> {
    let mut out = Vec::new();
    for seen in desk.unusual() {
        let unit = seen.cgroup.rsplit('/').next().unwrap_or_default();
        if !seen.frozen && COMMON_SLICES.contains(&unit) {
            continue;
        }
        let Ok(facts) = desk.facts(unit) else { continue };
        let kinds = [
            (Kind::Paused, seen.frozen && facts.frozen()),
            (Kind::Slowed, seen.low && slowed(desk, unit, &facts)),
        ];
        if kinds.iter().all(|(_, on)| !on) {
            continue;
        }
        let members = desk.members(&seen.cgroup).unwrap_or_default();
        let Some(main) = main(&members) else { continue };
        let of = main.cgroup.rsplit('/').find(|p| !p.ends_with(".slice")).unwrap_or(unit);
        let name = called(desk, of, main);
        for (kind, _) in kinds.into_iter().filter(|(_, on)| *on) {
            out.push(Mark {
                kind,
                unit: unit.to_owned(),
                name: name.clone(),
                pids: members.iter().map(|m| m.pid).collect(),
                until_closed: facts.transient,
            });
        }
    }
    out
}

fn list(names: &[(String, usize)]) -> String {
    let one = |(name, n): &(String, usize)| match n {
        1 => name.clone(),
        n => format!("{name} ({n})"),
    };
    let mut shown: Vec<String> = names.iter().take(NAMED).map(one).collect();
    let rest: usize = names.iter().skip(NAMED).map(|(_, n)| n).sum();
    if rest > 0 {
        shown.push(format!("{rest} more"));
    }
    let last = shown.pop().unwrap_or_default();
    match shown.is_empty() {
        true => last,
        false => format!("{} and {last}", shown.join(", ")),
    }
}

impl Group {
    /// Everything the group reaches, as the subject of a sentence.
    pub fn reach(&self) -> String {
        let n: usize = self.others.iter().map(|(_, n)| n).sum();
        match n {
            0 => self.name.clone(),
            _ if self.mixed => format!("{} and everything started from it: {}", self.name, list(&self.others)),
            1 => format!("{} and 1 process it started", self.name),
            n => format!("{} and {n} processes it started", self.name),
        }
    }

    pub fn question(&self) -> (String, String) {
        let inside = self
            .picked
            .as_ref()
            .map(|p| format!("{p} can't be paused alone, because it was started from {}. ", self.name))
            .unwrap_or_default();
        let text = format!(
            "{inside}This pauses {}.\n\nNothing is closed and it keeps its memory, but its windows don't answer, a call \
             or a download can break off, and a program that waits for it waits too.\n\nIt stays paused until you press \
             Continue, also when sysman is closed. Continue it before you log out or turn the computer off: paused, it \
             can't save anything and can hold that up for a minute or two.",
            self.reach()
        );
        (format!("Pause “{}”?", self.name), text)
    }
}

impl Mark {
    pub fn lasts(&self) -> &'static str {
        match (self.kind, self.until_closed) {
            (Kind::Paused, _) => {
                "It stays paused until you continue it, also when sysman is closed. Continue it before you log out or \
                 turn the computer off, or it can't save its work."
            }
            (Kind::Slowed, true) => {
                "It gets about a fifth of what other apps get while the processor is busy, until you close it or log out."
            }
            (Kind::Slowed, false) => {
                "It gets about a fifth of what other apps get while the processor is busy, until you log out, also when \
                 you open it again."
            }
        }
    }
}
