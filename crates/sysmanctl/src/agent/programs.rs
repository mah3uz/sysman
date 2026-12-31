use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

use crate::common::outside;

const HEADER_BYTES: u64 = 2048;
const HEADER_LINES: usize = 10;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Part {
    Desktop,
    Sound,
    Network,
    Bluetooth,
    Graphics,
    Startup,
    Packages,
    Containers,
}

impl Part {
    pub const ALL: [Self; 8] = [
        Self::Desktop,
        Self::Sound,
        Self::Network,
        Self::Bluetooth,
        Self::Graphics,
        Self::Startup,
        Self::Packages,
        Self::Containers,
    ];

    pub fn file(self) -> &'static str {
        match self {
            Self::Desktop => "desktop.md",
            Self::Sound => "sound.md",
            Self::Network => "network.md",
            Self::Bluetooth => "bluetooth.md",
            Self::Graphics => "graphics.md",
            Self::Startup => "start-up.md",
            Self::Packages => "packages.md",
            Self::Containers => "containers.md",
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Self::Desktop => "Desktop session",
            Self::Sound => "Sound",
            Self::Network => "Network",
            Self::Bluetooth => "Bluetooth",
            Self::Graphics => "Graphics",
            Self::Startup => "Start-up and services",
            Self::Packages => "Packages",
            Self::Containers => "Containers",
        }
    }
}

/// How a program is seen to do its job.
#[derive(Debug, Clone, Copy)]
enum Seen {
    Process(&'static str),
    Command(&'static str),
    Manager(&'static str),
    Init(&'static str),
}

struct Known {
    part: Part,
    name: &'static str,
    seen: Seen,
    program: &'static str,
    unit: Option<&'static str>,
    files: &'static [&'static str],
    check: Option<&'static str>,
    reload: Option<&'static str>,
    restart: Option<&'static str>,
}

const NONE: Known = Known {
    part: Part::Desktop,
    name: "",
    seen: Seen::Process(""),
    program: "",
    unit: None,
    files: &[],
    check: None,
    reload: None,
    restart: None,
};

const fn running(part: Part, name: &'static str, comm: &'static str) -> Known {
    Known {
        part,
        name,
        seen: Seen::Process(comm),
        program: comm,
        ..NONE
    }
}

const fn manager(name: &'static str, files: &'static [&'static str]) -> Known {
    Known {
        part: Part::Packages,
        name,
        seen: Seen::Manager(name),
        program: name,
        files,
        ..NONE
    }
}

/// Every command here was read in the program's own help or manual page; where none was, none is given.
const KNOWN: &[Known] = &[
    Known {
        files: &["~/.config/hypr/hyprland.conf", "~/.config/hypr/hyprland.lua"],
        check: Some("hyprctl configerrors"),
        reload: Some("hyprctl reload"),
        ..running(Part::Desktop, "Hyprland", "Hyprland")
    },
    Known {
        files: &["~/.config/sway/config", "/etc/sway/config"],
        check: Some("sway --validate"),
        reload: Some("swaymsg reload"),
        ..running(Part::Desktop, "sway", "sway")
    },
    Known {
        files: &["~/.config/niri/config.kdl", "/etc/niri/config.kdl"],
        check: Some("niri validate"),
        ..running(Part::Desktop, "niri", "niri")
    },
    running(Part::Desktop, "GNOME Shell", "gnome-shell"),
    running(Part::Desktop, "KWin", "kwin_wayland"),
    Known {
        files: &["~/.config/hypr/hypridle.conf"],
        restart: Some("systemctl --user restart hypridle"),
        unit: Some("hypridle.service"),
        ..running(Part::Desktop, "hypridle", "hypridle")
    },
    Known {
        files: &["~/.config/DankMaterialShell/settings.json"],
        check: Some("dms doctor"),
        restart: Some("dms restart"),
        unit: Some("dms.service"),
        ..running(Part::Desktop, "DankMaterialShell", "dms")
    },
    Known {
        files: &["~/.config/pipewire", "/etc/pipewire"],
        check: Some("wpctl status"),
        restart: Some("systemctl --user restart pipewire pipewire-pulse"),
        unit: Some("pipewire.service"),
        ..running(Part::Sound, "PipeWire", "pipewire")
    },
    Known {
        files: &["~/.config/wireplumber", "/etc/wireplumber"],
        check: Some("wpctl status"),
        restart: Some("systemctl --user restart wireplumber"),
        unit: Some("wireplumber.service"),
        ..running(Part::Sound, "WirePlumber", "wireplumber")
    },
    running(Part::Sound, "PulseAudio", "pulseaudio"),
    Known {
        files: &["/etc/NetworkManager/NetworkManager.conf", "/etc/NetworkManager/conf.d"],
        check: Some("nmcli general status"),
        reload: Some("nmcli general reload"),
        restart: Some("sudo systemctl restart NetworkManager"),
        unit: Some("NetworkManager.service"),
        ..running(Part::Network, "NetworkManager", "NetworkManager")
    },
    Known {
        files: &["/etc/systemd/network"],
        check: Some("networkctl status"),
        reload: Some("sudo networkctl reload"),
        restart: Some("sudo systemctl restart systemd-networkd"),
        unit: Some("systemd-networkd.service"),
        program: "systemd-networkd",
        ..running(Part::Network, "systemd-networkd", "systemd-network")
    },
    Known {
        files: &["/etc/systemd/resolved.conf", "/etc/resolv.conf"],
        check: Some("resolvectl status"),
        restart: Some("sudo systemctl restart systemd-resolved"),
        unit: Some("systemd-resolved.service"),
        program: "systemd-resolved",
        ..running(Part::Network, "systemd-resolved (name lookup)", "systemd-resolve")
    },
    Known {
        files: &["/etc/bluetooth/main.conf"],
        check: Some("bluetoothctl show"),
        restart: Some("sudo systemctl restart bluetooth"),
        unit: Some("bluetooth.service"),
        ..running(Part::Bluetooth, "BlueZ", "bluetoothd")
    },
    running(Part::Startup, "SDDM (sign-in screen)", "sddm"),
    running(Part::Startup, "GDM (sign-in screen)", "gdm"),
    running(Part::Startup, "LightDM (sign-in screen)", "lightdm"),
    running(Part::Startup, "greetd (sign-in screen)", "greetd"),
    Known {
        part: Part::Startup,
        name: "systemd",
        seen: Seen::Init("systemd"),
        program: "systemctl",
        files: &["/etc/systemd/system", "~/.config/systemd/user"],
        check: Some("systemctl --failed"),
        reload: Some("sudo systemctl daemon-reload"),
        ..NONE
    },
    Known {
        files: &["/etc/docker/daemon.json"],
        check: Some("docker info"),
        restart: Some("sudo systemctl restart docker"),
        unit: Some("docker.service"),
        ..running(Part::Containers, "Docker", "dockerd")
    },
    Known {
        seen: Seen::Command("podman"),
        files: &["~/.config/containers", "/etc/containers"],
        ..running(Part::Containers, "Podman", "podman")
    },
    Known {
        check: Some("pacman -Dk"),
        ..manager(
            "pacman",
            &["/etc/pacman.conf", "/etc/pacman.d/mirrorlist", "/etc/makepkg.conf"],
        )
    },
    manager("apt", &["/etc/apt/sources.list", "/etc/apt/sources.list.d"]),
    manager("dnf", &["/etc/dnf/dnf.conf", "/etc/yum.repos.d"]),
    manager("zypper", &["/etc/zypp/zypp.conf", "/etc/zypp/repos.d"]),
    manager("apk", &["/etc/apk/repositories"]),
    manager("xbps", &["/etc/xbps.d"]),
    manager("portage", &["/etc/portage/make.conf"]),
    manager("nix", &["/etc/nix/nix.conf"]),
    manager("flatpak", &[]),
    manager("snap", &[]),
];

#[derive(Debug, Clone, Default)]
pub struct Process {
    pub pid: u32,
    pub comm: String,
    pub exe: Option<PathBuf>,
}

/// What of the running computer the pages are made from.
pub struct Machine<'a> {
    /// `/`, or a made-up one.
    pub root: &'a Path,
    pub home: &'a Path,
    pub config: &'a Path,
    pub processes: Vec<Process>,
    pub commands: &'a dyn Fn(&str) -> Option<PathBuf>,
    /// Name, version of the package a program belongs to.
    pub package: &'a dyn Fn(&Process) -> Option<String>,
    pub managers: &'a [&'static str],
    pub init: Option<&'a str>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Settings {
    pub path: String,
    /// Where the path really leads, when it is a link.
    pub real: Option<String>,
    /// Said by the file's own first lines.
    pub generated: Option<Option<String>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Program {
    pub part: Part,
    pub name: &'static str,
    pub package: Option<String>,
    pub files: Vec<Settings>,
    pub check: Option<&'static str>,
    pub reload: Option<&'static str>,
    pub restart: Option<&'static str>,
    pub log: Option<String>,
}

pub fn found(machine: &Machine) -> Vec<Program> {
    KNOWN.iter().filter_map(|known| one(known, machine)).collect()
}

fn one(known: &Known, machine: &Machine) -> Option<Program> {
    let process = match known.seen {
        Seen::Process(comm) => Some(machine.processes.iter().find(|p| p.comm == comm)?.clone()),
        Seen::Command(name) => {
            (machine.commands)(name)?;
            None
        }
        Seen::Manager(name) => {
            if !machine.managers.contains(&name) {
                return None;
            }
            None
        }
        Seen::Init(name) => {
            if machine.init != Some(name) {
                return None;
            }
            None
        }
    };
    // the program of a service of the system can't be read by its user
    let exe = process
        .as_ref()
        .and_then(|p| p.exe.clone())
        .or_else(|| (machine.commands)(known.program));
    let package = exe.and_then(|exe| {
        (machine.package)(&Process {
            pid: process.as_ref().map_or(0, |p| p.pid),
            comm: known.program.to_owned(),
            exe: Some(exe),
        })
    });
    let log = match (known.unit, known.seen) {
        (Some(unit), _) => Some(format!(
            "sysmanctl logs unit:{} since:1h",
            unit.trim_end_matches(".service")
        )),
        (None, Seen::Process(comm)) => Some(format!("sysmanctl logs source:{comm} since:1h")),
        (None, Seen::Manager(_)) => Some("sysmanctl changes --since 7d".to_owned()),
        (None, _) => None,
    };
    Some(Program {
        part: known.part,
        name: known.name,
        package: package.map(|p| outside(&p)),
        files: known.files.iter().filter_map(|file| settings(file, machine)).collect(),
        check: known.check,
        reload: known.reload,
        restart: known.restart,
        log,
    })
}

fn settings(file: &str, machine: &Machine) -> Option<Settings> {
    let real_of = |path: &Path| fs::canonicalize(path).unwrap_or_else(|_| path.to_owned());
    let (path, unlinked) = if let Some(rest) = file.strip_prefix("~/.config/") {
        (machine.config.join(rest), real_of(machine.config).join(rest))
    } else {
        let rest = file.trim_start_matches('/');
        (machine.root.join(rest), real_of(machine.root).join(rest))
    };
    fs::symlink_metadata(&path).ok()?;
    let real = fs::canonicalize(&path).ok()?;
    let shown = |p: &Path| match p.strip_prefix(real_of(machine.home)) {
        Ok(rest) => format!("~/{}", rest.display()),
        Err(_) => match p.strip_prefix(real_of(machine.root)) {
            Ok(rest) => format!("/{}", rest.display()),
            Err(_) => p.display().to_string(),
        },
    };
    Some(Settings {
        path: file.to_owned(),
        real: (real != unlinked).then(|| outside(&shown(&real))),
        generated: generated(&real),
    })
}

/// Only the one word after "generated by" is taken from the file: the rest of a header may name people and computers.
fn generated(path: &Path) -> Option<Option<String>> {
    if !fs::metadata(path).is_ok_and(|m| m.is_file()) {
        return None;
    }
    let mut bytes = Vec::new();
    fs::File::open(path)
        .ok()?
        .take(HEADER_BYTES)
        .read_to_end(&mut bytes)
        .ok()?;
    let text = String::from_utf8_lossy(&bytes);
    let header = text.lines().take(HEADER_LINES).map(str::trim_start).filter(|l| {
        ["#", "//", "/*", "*", ";", "<!--", "--"]
            .iter()
            .any(|m| l.starts_with(m))
    });
    let mut said = None;
    for line in header {
        let lower = line.to_ascii_lowercase();
        if let Some(at) = lower.find("generated by ") {
            let word = line[at + "generated by ".len()..].split_whitespace().next();
            let word = word.map(|w| w.trim_matches(|c: char| !c.is_ascii_alphanumeric()));
            let plain = |w: &&str| {
                !w.is_empty() && w.len() <= 30 && w.chars().all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c))
            };
            let by = word.filter(plain).filter(|w| !["a", "an", "the"].contains(w));
            return Some(by.map(str::to_owned));
        }
        if ["do not edit", "don't edit", "automatically generated", "auto-generated"]
            .iter()
            .any(|mark| lower.contains(mark))
        {
            said = Some(None);
        }
    }
    said
}
