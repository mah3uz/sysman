//! Package changes on NixOS and in Nix profiles, told by comparing one generation with another.

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::ffi::OsString;
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use std::time::UNIX_EPOCH;

use super::{Action, Change, Manager, Transaction, order};

/// Runs `nix-store` with these arguments and gives what it wrote, or nothing when it could not.
pub type Run<'a> = &'a dyn Fn(&[&str]) -> Option<String>;

pub const PARTIAL: &str = "nix-store could not be used, so only packages with a program or a menu entry are listed";

const PROFILES: &str = "/nix/var/nix/profiles";
const OUTPUTS: [&str; 15] = [
    "bin", "dev", "doc", "devdoc", "man", "info", "lib", "out", "static", "debug", "su", "host", "getent", "lib32",
    "lib64",
];
const LINK_HOPS: usize = 40;

// a store path never changes, so its references are asked for once
static REFERENCES: LazyLock<Mutex<HashMap<PathBuf, Vec<String>>>> = LazyLock::new(Mutex::default);

type Packages = BTreeMap<String, BTreeSet<String>>;

pub struct Nix {
    root: PathBuf,
    state: PathBuf,
    user: String,
}

#[derive(Debug, Default)]
pub struct History {
    pub transactions: Vec<Transaction>,
    /// The time of the oldest generation still there.
    pub first_us: Option<u64>,
    pub partial: bool,
    pub gap: bool,
}

impl Nix {
    pub fn new(root: &Path, state: &Path, user: &str) -> Nix {
        Nix {
            root: root.to_path_buf(),
            state: state.to_path_buf(),
            user: user.to_owned(),
        }
    }

    /// For the user this runs as.
    pub fn here(root: &Path) -> Nix {
        let var = |name| std::env::var_os(name).filter(|v| !v.is_empty()).map(PathBuf::from);
        let state = var("XDG_STATE_HOME").unwrap_or_else(|| var("HOME").unwrap_or_default().join(".local/state"));
        let user = var("USER").or_else(|| var("LOGNAME")).unwrap_or_default();
        Nix::new(root, &state, &user.to_string_lossy())
    }

    pub fn present(&self) -> bool {
        self.real(Path::new(PROFILES)).is_dir()
    }

    /// One transaction for each generation made between `from_us` and `to_us` whose packages differ from those of
    /// the surviving generation before it.
    pub fn history(&self, from_us: u64, to_us: u64, run: Run) -> History {
        let mut out = History::default();
        if !self.present() {
            return out;
        }
        let mut usable = true;
        for (dir, name) in self.profiles() {
            let generations = self.generations(&dir, name);
            let first = generations.first().map(|g| g.1);
            out.first_us = [out.first_us, first].into_iter().flatten().min();
            for pair in generations.windows(2) {
                let [(before, _, old), (number, at, new)] = pair else {
                    continue;
                };
                if !(from_us..=to_us).contains(at) {
                    continue;
                }
                let Some((changes, partial)) = self.compare(&self.follow(old), &self.follow(new), run, &mut usable)
                else {
                    continue;
                };
                out.partial |= partial;
                if changes.is_empty() {
                    continue;
                }
                let mut tx = Transaction::new(Manager::Nix, *at);
                tx.changes = changes;
                if *number > before + 1 {
                    out.gap = true;
                    tx.warnings.push(format!(
                        "compared with generation {before}, as those between it and {number} were removed"
                    ));
                }
                if partial {
                    tx.warnings.push(PARTIAL.into());
                }
                out.transactions.push(tx);
            }
        }
        out.transactions.sort_by_key(|t| t.start_us);
        out
    }

    /// What changed since `seen`, which holds what each profile and the running system pointed to, and is brought
    /// up to date. Nothing is run while they point where they did.
    pub fn switched(&self, seen: &mut BTreeMap<String, String>, run: Run) -> Vec<Transaction> {
        if !self.present() {
            return Vec::new();
        }
        let before = seen.clone();
        let mut out: Vec<Transaction> = Vec::new();
        let mut usable = true;
        let profiles = self.profiles().into_iter().map(|(dir, name)| dir.join(name));
        for link in profiles.chain([PathBuf::from("/run/current-system")]) {
            let target = self.follow(&link);
            if !self.real(&target).is_dir() {
                continue;
            }
            let (key, now) = (link.to_string_lossy(), target.to_string_lossy());
            let old = seen.insert(key.into_owned(), now.to_string());
            let Some(old) = old.filter(|old| *old != now) else {
                continue;
            };
            // the running system catching up with a profile was told when the profile moved
            if before.values().any(|v| *v == now) {
                continue;
            }
            let Some((changes, partial)) = self.compare(Path::new(&old), &target, run, &mut usable) else {
                continue;
            };
            if changes.is_empty() || out.iter().any(|t| t.changes == changes) {
                continue;
            }
            let mut tx = Transaction::new(Manager::Nix, self.made(&link).unwrap_or(0));
            tx.changes = changes;
            if partial {
                tx.warnings.push(PARTIAL.into());
            }
            out.push(tx);
        }
        out
    }

    fn real(&self, path: &Path) -> PathBuf {
        self.root.join(path.strip_prefix("/").unwrap_or(path))
    }

    /// `path` with every link on the way followed, absolute targets staying under the root.
    fn follow(&self, path: &Path) -> PathBuf {
        let parts = |p: &Path| -> Vec<OsString> {
            p.components()
                .filter(|c| matches!(c, Component::Normal(_) | Component::ParentDir))
                .map(|c| c.as_os_str().to_owned())
                .collect()
        };
        let mut done = PathBuf::from("/");
        let mut left: VecDeque<OsString> = parts(path).into();
        let mut hops = 0;
        while let Some(part) = left.pop_front() {
            if part == ".." {
                done.pop();
                continue;
            }
            done.push(part);
            if hops < LINK_HOPS
                && let Ok(to) = fs::read_link(self.real(&done))
            {
                hops += 1;
                done.pop();
                if to.is_absolute() {
                    done = PathBuf::from("/");
                }
                for part in parts(&to).into_iter().rev() {
                    left.push_front(part);
                }
            }
        }
        done
    }

    fn profiles(&self) -> Vec<(PathBuf, &'static str)> {
        let system = Path::new(PROFILES);
        let mut dirs = vec![self.state.join("nix/profiles")];
        if !self.user.is_empty() {
            dirs.push(system.join("per-user").join(&self.user));
        }
        let mut out = vec![(system.to_path_buf(), "system")];
        let mut seen = BTreeSet::new();
        for dir in dirs.into_iter().filter(|d| seen.insert(self.follow(d))) {
            out.extend(["profile", "home-manager"].map(|name| (dir.clone(), name)));
        }
        out
    }

    fn made(&self, link: &Path) -> Option<u64> {
        let dir = self.follow(link.parent()?);
        let meta = fs::symlink_metadata(self.real(&dir.join(link.file_name()?))).ok()?;
        let since = meta.modified().ok()?.duration_since(UNIX_EPOCH).ok()?;
        u64::try_from(since.as_micros()).ok()
    }

    /// Number, time and link of each generation, oldest number first.
    fn generations(&self, dir: &Path, name: &str) -> Vec<(u64, u64, PathBuf)> {
        let Ok(entries) = fs::read_dir(self.real(&self.follow(dir))) else {
            return Vec::new();
        };
        let mut out: Vec<_> = entries
            .flatten()
            .filter_map(|entry| {
                let file = entry.file_name();
                let number = file.to_str()?.strip_prefix(name)?.strip_prefix('-')?;
                let number = number.strip_suffix("-link")?.parse().ok()?;
                let link = dir.join(&file);
                Some((number, self.made(&link)?, link))
            })
            .collect();
        out.sort();
        out
    }

    /// The changes from one generation to another, and whether only a part of the packages could be seen.
    fn compare(&self, old: &Path, new: &Path, run: Run, usable: &mut bool) -> Option<(Vec<Change>, bool)> {
        if old == new {
            return Some((Vec::new(), false));
        }
        if !self.real(old).is_dir() || !self.real(new).is_dir() {
            return None;
        }
        if *usable {
            let exact = |generation| self.packages(generation, &mut |dir| self.referenced(dir, run));
            match exact(old).zip(exact(new)) {
                Some((a, b)) => return Some((diff(&a, &b), false)),
                None => *usable = false,
            }
        }
        // both sides are read the same way, or the difference between the ways would show as changes
        let links = |generation| self.packages(generation, &mut |dir| Some(self.linked(dir)));
        Some((diff(&links(old)?, &links(new)?), true))
    }

    fn packages(&self, generation: &Path, list: &mut dyn FnMut(&Path) -> Option<Vec<String>>) -> Option<Packages> {
        let inside = |path: &str| {
            let found = self.follow(&generation.join(path));
            self.real(&found).exists().then_some(found)
        };
        let dirs = match inside("sw") {
            Some(sw) => {
                let of_user = (!self.user.is_empty()).then(|| inside(&format!("etc/profiles/per-user/{}", self.user)));
                [Some(sw), of_user.flatten()].into_iter().flatten().collect()
            }
            None => vec![inside("home-path").unwrap_or_else(|| generation.to_path_buf())],
        };
        let mut paths = Vec::new();
        for dir in dirs {
            paths.extend(list(&dir)?);
        }
        // the kernel is not among the packages of `sw`
        paths.extend(inside("kernel").map(|k| k.to_string_lossy().into_owned()));
        let mut out = Packages::new();
        for (name, version) in paths.iter().filter_map(|p| package(p)) {
            out.entry(name).or_default().insert(version);
        }
        Some(out)
    }

    fn referenced(&self, dir: &Path, run: Run) -> Option<Vec<String>> {
        let key = self.real(dir);
        if let Some(known) = REFERENCES.lock().ok()?.get(&key) {
            return Some(known.clone());
        }
        let text = run(&["--query", "--references", dir.to_str()?])?;
        let found: Vec<String> = text.lines().map(str::to_owned).collect();
        REFERENCES.lock().ok()?.insert(key, found.clone());
        Some(found)
    }

    fn linked(&self, dir: &Path) -> Vec<String> {
        let mut out = Vec::new();
        for sub in ["bin", "sbin", "share/applications"] {
            let sub = self.follow(&dir.join(sub));
            let Ok(entries) = fs::read_dir(self.real(&sub)) else {
                continue;
            };
            let targets = entries.flatten().map(|e| self.follow(&sub.join(e.file_name())));
            out.extend(targets.map(|t| t.to_string_lossy().into_owned()));
        }
        out
    }
}

/// The name and version in a store path, the version empty where there is none.
fn package(path: &str) -> Option<(String, String)> {
    let base = path.strip_prefix("/nix/store/")?.split('/').next()?;
    let full = base.get(33..)?;
    if full == "home-manager-path" || full == "env-manifest.nix" {
        return None;
    }
    let split = full
        .match_indices('-')
        .find(|(i, _)| full[i + 1..].starts_with(|c: char| !c.is_ascii_alphabetic()));
    let (name, mut version) = match split {
        Some((i, _)) => (&full[..i], &full[i + 1..]),
        None => (full, ""),
    };
    while let Some((rest, output)) = version.rsplit_once('-')
        && OUTPUTS.contains(&output)
    {
        version = rest;
    }
    Some((name.to_owned(), version.to_owned()))
}

fn diff(old: &Packages, new: &Packages) -> Vec<Change> {
    let names: BTreeSet<&String> = old.keys().chain(new.keys()).collect();
    let text = |versions: &BTreeSet<String>| {
        let all: Vec<&str> = versions.iter().map(String::as_str).filter(|v| !v.is_empty()).collect();
        (!all.is_empty()).then(|| all.join(", "))
    };
    names
        .into_iter()
        .filter_map(|name| {
            let (a, b) = (old.get(name), new.get(name));
            let action = match (a, b) {
                (None, _) => Action::Installed,
                (_, None) => Action::Removed,
                (Some(a), Some(b)) if a == b => return None,
                (Some(a), Some(b)) => direction(a, b),
            };
            Some(Change {
                action,
                name: name.clone(),
                old: a.and_then(text),
                new: b.and_then(text),
            })
        })
        .collect()
}

/// By the newest version of each side, and where those are the same by the oldest.
fn direction(old: &BTreeSet<String>, new: &BTreeSet<String>) -> Action {
    let sorted = |set: &BTreeSet<String>| {
        let mut all: Vec<String> = set.iter().cloned().collect();
        all.sort_by(|a, b| order(a, b));
        all
    };
    let (old, new) = (sorted(old), sorted(new));
    let newest = order(new.last().map_or("", |v| v), old.last().map_or("", |v| v));
    let oldest = order(new.first().map_or("", |v| v), old.first().map_or("", |v| v));
    if newest.then(oldest).is_lt() {
        Action::Downgraded
    } else {
        Action::Upgraded
    }
}

#[cfg(test)]
mod tests;
