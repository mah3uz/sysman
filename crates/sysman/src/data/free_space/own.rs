use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use super::super::find_files::shown;
use super::{Env, small_file};

const FOLDERS: [&str; 6] = ["build", "cargo-timings", "doc", "package", "rust-analyzer", "tmp"];
const FILES: [&str; 7] = [
    ".cargo-artifact-lock",
    ".cargo-build-lock",
    ".cargo-lock",
    ".future-incompat-report.json",
    ".rustc_info.json",
    ".rustdoc_fingerprint.json",
    "CACHEDIR.TAG",
];
const PROFILE: [&str; 4] = [".fingerprint", "build", "deps", "incremental"];
const RESULTS: [&str; 12] = [
    ".so.dwp", ".rlib", ".rmeta", ".so", ".a", ".dwp", ".wasm", ".js", ".dylib", ".dll", ".exe", ".pdb",
];
const NAMED: usize = 3;
const DEEPEST: usize = 3;

/// What is in a build folder that cargo did not make, and what starts a program from there.
#[derive(Debug, Default, PartialEq)]
pub(super) struct Own {
    pub names: BTreeSet<String>,
    pub starts: BTreeSet<String>,
}

fn some(names: &BTreeSet<String>) -> String {
    let mut out = names.iter().take(NAMED).cloned().collect::<Vec<_>>().join(", ");
    if names.len() > NAMED {
        out += &format!(" and {} more", names.len() - NAMED);
    }
    out
}

impl Own {
    pub(super) fn text(&self) -> Option<String> {
        let kept =
            (!self.names.is_empty()).then(|| format!("There is something of yours in it: {}.", some(&self.names)));
        let starts = (!self.starts.is_empty())
            .then(|| format!("A program in it is started from elsewhere: {}.", some(&self.starts)));
        let all: Vec<_> = kept.into_iter().chain(starts).collect();
        (!all.is_empty()).then(|| all.join(" "))
    }

    pub(super) fn all(self) -> BTreeSet<String> {
        self.names.into_iter().chain(self.starts).collect()
    }
}

pub(super) fn look(env: &Env, folder: &Path) -> Own {
    let mut own = Own::default();
    for (path, name, dir) in entries(folder, "", &mut own.names) {
        let made = if dir { &FOLDERS[..] } else { &FILES[..] };
        // rust-analyzer numbers its folders of that name
        if made.contains(&name.as_str()) || dir && name.starts_with("flycheck") {
            continue;
        }
        if dir && is_profile(&path) {
            profile(&path, &name, &mut own.names);
        } else if dir && is_target(&path) {
            for (path, inner, dir) in entries(&path, &name, &mut own.names) {
                let below = format!("{name}/{inner}");
                if dir && is_profile(&path) {
                    profile(&path, &below, &mut own.names);
                } else if !(dir && FOLDERS.contains(&inner.as_str()) || FILES.contains(&inner.as_str())) {
                    own.names.insert(below);
                }
            }
        } else {
            own.names.insert(name);
        }
    }
    own.starts = starts(env, folder);
    own
}

fn entries(folder: &Path, name: &str, unread: &mut BTreeSet<String>) -> Vec<(PathBuf, String, bool)> {
    let Ok(listing) = fs::read_dir(folder) else {
        unread.insert(format!("{name}/ (can't be read)"));
        return Vec::new();
    };
    let entries = listing.flatten();
    entries
        .map(|e| (e.path(), shown(e.file_name()), e.file_type().is_ok_and(|t| t.is_dir())))
        .collect()
}

fn is_profile(folder: &Path) -> bool {
    let named = ["debug", "release"].iter().any(|n| folder.ends_with(n));
    named || [".fingerprint", ".cargo-lock"].iter().any(|n| folder.join(n).exists())
}

/// The folder of another kind of computer, which only has profiles in it.
fn is_target(folder: &Path) -> bool {
    let inner = fs::read_dir(folder).into_iter().flatten().flatten();
    inner.map(|e| e.path()).any(|p| p.is_dir() && is_profile(&p))
}

fn profile(folder: &Path, name: &str, own: &mut BTreeSet<String>) {
    let inner = entries(folder, name, own);
    let written: BTreeSet<String> = inner.iter().filter(|e| !e.2).map(|e| e.1.clone()).collect();
    for (path, inner, dir) in inner {
        let below = format!("{name}/{inner}");
        if dir {
            match inner.as_str() {
                "examples" => profile(&path, &below, own),
                known if PROFILE.contains(&known) => {}
                _ => _ = own.insert(below),
            }
        } else if !FILES.contains(&inner.as_str()) && !is_result(&inner, &written) {
            own.insert(below);
        }
    }
}

/// Beside each finished program or library cargo writes a list of what it was made from.
fn is_result(name: &str, written: &BTreeSet<String>) -> bool {
    let plain = RESULTS.iter().find_map(|end| name.strip_suffix(end)).unwrap_or(name);
    name.ends_with(".d") || [name, plain].iter().any(|n| written.contains(&format!("{n}.d")))
}

fn starts(env: &Env, folder: &Path) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let Ok(home) = env.home() else { return out };
    let wanted = spellings(env, &home, folder);
    let data = env.folder("XDG_DATA_HOME", ".local/share").ok().flatten();
    let config = env.folder("XDG_CONFIG_HOME", ".config").ok().flatten();
    let below = |base: &Option<PathBuf>, below: &str| base.as_ref().map(|b| b.join(below));
    let folders = [
        below(&config, "systemd/user"),
        below(&config, "autostart"),
        below(&data, "systemd/user"),
        below(&data, "applications"),
        Some(home.join("Desktop")),
        Some(home.join(".local/bin")),
        Some(home.join(".cargo/bin")),
        Some(home.join("bin")),
        Some(env.root.join("etc/systemd/system")),
        Some(env.root.join("etc/systemd/user")),
        Some(env.root.join("etc/xdg/autostart")),
        Some(env.root.join("usr/local/bin")),
        Some(env.root.join("usr/local/share/applications")),
    ];
    for start in folders.into_iter().flatten() {
        read(env, &start, folder, &wanted, 0, &mut out);
    }
    out
}

/// The ways a settings file can write this folder.
fn spellings(env: &Env, home: &Path, folder: &Path) -> Vec<Vec<u8>> {
    let mut out = vec![folder.as_os_str().as_bytes().to_vec()];
    if let Ok(below) = folder.strip_prefix(home) {
        let own = env.vars.get("HOME").map(|h| h.as_os_str());
        let homes = [
            own,
            Some("%h".as_ref()),
            Some("$HOME".as_ref()),
            Some("${HOME}".as_ref()),
            Some("~".as_ref()),
        ];
        let written = |home: &OsStr| [home.as_bytes(), b"/", below.as_os_str().as_bytes()].concat();
        out.extend(homes.into_iter().flatten().map(written));
    }
    out.iter_mut().for_each(|s| s.push(b'/'));
    out
}

fn read(env: &Env, from: &Path, folder: &Path, wanted: &[Vec<u8>], depth: usize, out: &mut BTreeSet<String>) {
    for entry in fs::read_dir(from).into_iter().flatten().flatten() {
        if env.stopped() {
            return;
        }
        let path = entry.path();
        let Ok(kind) = entry.file_type() else { continue };
        if kind.is_dir() {
            if depth < DEEPEST {
                read(env, &path, folder, wanted, depth + 1, out);
            }
            continue;
        }
        let leads = kind.is_symlink() && fs::canonicalize(&path).is_ok_and(|p| p.starts_with(folder));
        let names = |text: Vec<u8>| wanted.iter().any(|w| text.windows(w.len()).any(|part| part == w));
        if leads || small_file(&path).is_ok_and(|text| text.is_some_and(names)) {
            out.insert(shown(entry.file_name()));
        }
    }
}
