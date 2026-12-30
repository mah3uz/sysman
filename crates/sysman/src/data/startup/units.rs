use std::path::{Path, PathBuf};

use journal::redact;

use super::{Found, Kind, hash};
use crate::data::units::{self, Manager, get};

const ENABLED: [&str; 2] = ["enabled", "enabled-runtime"];

pub struct Session {
    pub system: Result<Box<dyn Manager>, String>,
    pub user: Result<Box<dyn Manager>, String>,
    pub config_home: PathBuf,
    pub config_dirs: Vec<PathBuf>,
    pub desktops: Vec<String>,
    pub path: Vec<PathBuf>,
}

impl Session {
    pub fn config_home(home: &Path) -> PathBuf {
        std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .unwrap_or_else(|| home.join(".config"))
    }

    pub fn current(home: &Path) -> Self {
        let list = |var: &str, fallback: &str| -> Vec<String> {
            let value = std::env::var(var).ok().filter(|v| !v.is_empty());
            let value = value.unwrap_or_else(|| fallback.to_owned());
            value.split(':').filter(|v| !v.is_empty()).map(str::to_owned).collect()
        };
        Self {
            system: units::connect(false),
            user: units::connect(true),
            config_home: Self::config_home(home),
            config_dirs: list("XDG_CONFIG_DIRS", "/etc/xdg")
                .into_iter()
                .map(PathBuf::from)
                .filter(|p| p.is_absolute())
                .collect(),
            desktops: list("XDG_CURRENT_DESKTOP", ""),
            path: list("PATH", "/usr/local/bin:/usr/bin:/bin")
                .into_iter()
                .map(PathBuf::from)
                .collect(),
        }
    }
}

pub(super) fn load(found: &mut Found, home: &Path, session: &Session) {
    for (user_manager, manager) in [(false, &session.system), (true, &session.user)] {
        let scope = if user_manager { "user" } else { "system" };
        let listed = manager
            .as_ref()
            .map_err(Clone::clone)
            .and_then(|m| Ok((m, m.list_unit_files()?)));
        let (manager, mut files) = match listed {
            Ok(listed) => listed,
            Err(why) => {
                found.unreadable(format!("{scope} units"), why);
                continue;
            }
        };
        files.sort();
        for (path, state) in files {
            if ENABLED.contains(&state.as_str()) {
                let dirs = drop_in_dirs(user_manager, home, session);
                unit(found, manager.as_ref(), Path::new(&path), user_manager, &dirs);
            }
        }
    }
}

fn unit(found: &mut Found, manager: &dyn Manager, listed: &Path, user_manager: bool, dirs: &[PathBuf]) {
    let Some(name) = listed.file_name().map(|n| n.to_string_lossy().into_owned()) else {
        return;
    };
    let scope = if user_manager { "user" } else { "system" };
    let kind = if name.ends_with(".timer") {
        Kind::Timer
    } else {
        Kind::Unit
    };
    let files = Files::of(found, manager, &name, listed, dirs);
    let mut texts = vec![found.text(&files.fragment).unwrap_or_default()];
    let drop_ins: Vec<(PathBuf, String)> = files
        .drop_ins
        .iter()
        .map(|p| (p.clone(), found.text(p).unwrap_or_default()))
        .collect();
    texts.extend(drop_ins.iter().map(|(_, t)| t.clone()));
    let mut runs = shown(&commands(&texts));
    let mut fingerprint = found.content(&files.fragment);
    if kind == Kind::Timer {
        let started = files.triggers.unwrap_or_else(|| name.replace(".timer", ".service"));
        let target = Files::of(found, manager, &started, Path::new(""), dirs);
        let texts: Vec<String> = std::iter::once(&target.fragment)
            .chain(&target.drop_ins)
            .filter(|p| !p.as_os_str().is_empty())
            .filter_map(|p| found.text(p))
            .collect();
        let command = commands(&texts);
        runs = if command.is_empty() {
            started.clone()
        } else {
            format!("{started}: {}", shown(&command))
        };
        fingerprint = hash(&[&fingerprint, &started, &command.join("; ")]);
    }
    let user = if user_manager {
        found.user.clone()
    } else {
        setting(&texts, "User").unwrap_or_else(|| "root".to_owned())
    };
    let item = found.add(
        kind,
        format!("unit:{scope}:{name}"),
        &name,
        &runs,
        &files.fragment,
        fingerprint,
    );
    item.user = super::clean(&user);
    item.user_manager = user_manager;
    item.description = super::clean(&setting(&texts, "Description").unwrap_or_default());

    for (path, text) in drop_ins {
        let file = path.file_name().unwrap_or_default().to_string_lossy();
        let runs = shown(&commands(std::slice::from_ref(&text)));
        let item = found.add(
            Kind::DropIn,
            format!("dropin:{scope}:{name}:{}", path.display()),
            &format!("{name}: {file}"),
            &runs,
            &path,
            hash(&[&text]),
        );
        item.user = super::clean(&user);
        item.user_manager = user_manager;
    }
}

struct Files {
    fragment: PathBuf,
    drop_ins: Vec<PathBuf>,
    triggers: Option<String>,
}

impl Files {
    /// What the manager says it loaded. A template has no loaded unit, so its drop-in folders are read instead.
    fn of(found: &mut Found, manager: &dyn Manager, name: &str, listed: &Path, dirs: &[PathBuf]) -> Self {
        match manager.properties(name) {
            Ok(props) => Self {
                fragment: get::<String>(&props, "FragmentPath")
                    .filter(|p| !p.is_empty())
                    .map_or_else(|| listed.to_owned(), PathBuf::from),
                drop_ins: get::<Vec<String>>(&props, "DropInPaths")
                    .unwrap_or_default()
                    .into_iter()
                    .map(PathBuf::from)
                    .collect(),
                triggers: get::<Vec<String>>(&props, "Triggers").and_then(|t| t.into_iter().next()),
            },
            Err(e) => {
                if !name.contains('@') {
                    found.unreadable(format!("unit {name}"), format!("{e:?}"));
                }
                let dirs: Vec<PathBuf> = dirs.iter().map(|d| d.join(format!("{name}.d"))).collect();
                Self {
                    fragment: listed.to_owned(),
                    drop_ins: found.layered(&dirs, ".conf").into_iter().map(|(_, p)| p).collect(),
                    triggers: None,
                }
            }
        }
    }
}

fn drop_in_dirs(user_manager: bool, home: &Path, session: &Session) -> Vec<PathBuf> {
    if user_manager {
        vec![
            session.config_home.join("systemd/user"),
            "/etc/systemd/user".into(),
            "/run/systemd/user".into(),
            home.join(".local/share/systemd/user"),
            "/usr/local/lib/systemd/user".into(),
            "/usr/lib/systemd/user".into(),
        ]
    } else {
        [
            "/etc/systemd/system",
            "/run/systemd/system",
            "/usr/local/lib/systemd/system",
            "/usr/lib/systemd/system",
        ]
        .map(PathBuf::from)
        .to_vec()
    }
}

fn settings(texts: &[String]) -> Vec<(String, String)> {
    let said = |text: &String| -> Vec<(String, String)> {
        // a comment between two halves of a line would otherwise become part of it
        let lines: Vec<&str> = text
            .lines()
            .filter(|l| !l.trim_start().starts_with(['#', ';']))
            .collect();
        let joined = lines.join("\n").replace("\\\n", " ");
        let pairs = joined.lines().filter_map(|l| l.split_once('='));
        pairs.map(|(k, v)| (k.trim().to_owned(), v.trim().to_owned())).collect()
    };
    texts.iter().flat_map(said).collect()
}

fn setting(texts: &[String], key: &str) -> Option<String> {
    let last = settings(texts).into_iter().rfind(|(k, _)| k == key)?.1;
    (!last.is_empty()).then_some(last)
}

/// The programs the unit starts, an empty assignment clearing those before it as systemd does.
fn commands(texts: &[String]) -> Vec<String> {
    let mut all: Vec<(String, String)> = Vec::new();
    for (key, value) in settings(texts).into_iter().filter(|(k, _)| k.starts_with("Exec")) {
        if value.is_empty() {
            all.retain(|(k, _)| *k != key);
        } else {
            all.push((key, value));
        }
    }
    let started = all.iter().any(|(k, _)| k == "ExecStart");
    all.retain(|(k, _)| !started || k == "ExecStart");
    all.into_iter().map(|(_, v)| v).collect()
}

fn shown(commands: &[String]) -> String {
    let each: Vec<String> = commands.iter().map(|c| redact::command(c)).collect();
    each.join("; ")
}
