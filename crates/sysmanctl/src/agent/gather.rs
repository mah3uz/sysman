use std::fs;
use std::path::{Path, PathBuf};

use jiff::Zoned;
use sysman_data::about::{self as described, Target};
use sysman_data::agent;

use super::World;
use super::programs::{self, Machine, Process};
use super::skill::Facts;
use crate::about;
use crate::here::Here;

fn processes() -> Vec<Process> {
    let mut all: Vec<Process> = fs::read_dir("/proc")
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let pid = entry.file_name().to_str()?.parse().ok()?;
            let comm = fs::read_to_string(entry.path().join("comm")).ok()?;
            Some(Process {
                pid,
                comm: comm.trim_end().to_owned(),
                exe: fs::read_link(entry.path().join("exe")).ok(),
                unit: fs::read_to_string(entry.path().join("cgroup"))
                    .ok()
                    .and_then(|c| unit(&c)),
            })
        })
        .collect();
    all.sort_by_key(|p| p.pid);
    all
}

/// The innermost service of a process, if it has a lasting name of its own.
pub(super) fn unit(cgroup: &str) -> Option<String> {
    let name = cgroup.lines().find_map(|l| l.strip_prefix("0::"))?.rsplit('/').next()?;
    let lasting = name.ends_with(".service")
        && !name.starts_with("user@")
        && (!name.starts_with("app-") || name.ends_with("@autostart.service"));
    // whoever starts a program can name its unit, and a page is read as instructions
    let plain = name.chars().all(|c| c.is_ascii_alphanumeric() || r":_.@\-".contains(c));
    (lasting && plain).then(|| name.to_owned())
}

fn command(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    std::env::split_paths(&path)
        .chain(
            [
                "/usr/bin",
                "/usr/lib/systemd",
                "/usr/lib/bluetooth",
                "/usr/libexec/bluetooth",
            ]
            .map(PathBuf::from),
        )
        .map(|dir| dir.join(name))
        .find(|file| file.is_file())
}

fn package(process: &Process) -> Option<String> {
    let exe = process.exe.as_ref()?.to_string_lossy().into_owned();
    let about = described::read(&Target::Process {
        pid: process.pid,
        comm: process.comm.clone(),
        cmdline: exe.clone(),
        exe: Some(exe),
        kernel: false,
    });
    let line = about.package.as_deref()?;
    Some(line.split(": ").next().unwrap_or(line).to_owned())
}

pub(super) fn world<'a>(here: &Here, help: &'a str, mcp: bool) -> World<'a> {
    let home = std::env::home_dir().unwrap_or_default();
    let config = sysman_config::xdg("XDG_CONFIG_HOME", ".config");
    let seen = about::gather(here);
    let programs = programs::found(&Machine {
        root: Path::new("/"),
        home: &home,
        config: &config,
        processes: processes(),
        commands: &command,
        package: &package,
        managers: &seen.package_managers,
        init: seen.init.as_deref(),
    });
    let graphics = seen
        .graphics
        .iter()
        .map(|g| {
            let driver = g.driver.as_ref().map(|driver| {
                let version = fs::read_to_string(format!("/sys/module/{driver}/version"));
                version.map_or_else(|_| driver.clone(), |v| format!("{driver} {}", v.trim()))
            });
            (g.name.clone(), driver)
        })
        .collect();
    let private = [
        home.file_name().map(|n| n.to_string_lossy().into_owned()),
        std::env::var("USER").ok(),
        fs::read_to_string("/proc/sys/kernel/hostname")
            .ok()
            .map(|h| h.trim().to_owned()),
    ];
    World {
        record: sysman_config::xdg("XDG_STATE_HOME", ".local/state").join("sysman/agent-skill.json"),
        agents: agent::present(),
        facts: Facts {
            system: seen.system,
            desktop: seen.desktop,
            session: seen.session,
            init: seen.init,
            managers: seen.package_managers,
            graphics,
            programs,
            private: private.into_iter().flatten().collect(),
        },
        help,
        date: Zoned::now().date().to_string(),
        mcp,
        sandbox: here.limited,
        patience: super::PATIENCE,
        home,
    }
}
