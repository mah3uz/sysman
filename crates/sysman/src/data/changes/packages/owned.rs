use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use super::{bare, spans};
use crate::data::changes::run::Limited;
use crate::data::changes::{Change, Kind, Source, Stop, Thing};
use crate::data::systemd::Runner;

const RPM_BATCH: usize = 200;
const LEFTOVERS: [&str; 8] = [
    ".pacnew",
    ".pacsave",
    ".dpkg-dist",
    ".dpkg-new",
    ".dpkg-old",
    ".ucf-dist",
    ".rpmnew",
    ".rpmsave",
];

pub(in crate::data::changes) fn explain(changes: &mut Vec<Change>, root: &Path, stop: &Stop) {
    explain_with(changes, root, &Limited(*stop));
}

pub(super) fn explain_with(changes: &mut Vec<Change>, root: &Path, runner: &dyn Runner) {
    let spans = spans(changes);
    let mut wanted: HashMap<PathBuf, Vec<usize>> = HashMap::new();
    for (i, c) in changes.iter_mut().enumerate() {
        let at = c.when.to_us;
        let Some(path) = system_path(c).filter(|_| spans.iter().any(|s| (s.0..=s.1).contains(&at))) else {
            continue;
        };
        if matches!(c.kind, Kind::FileWritten | Kind::FileMovedOrPermissions) {
            wanted.entry(shipped(&path)).or_default().push(i);
        }
        c.with_packages = true;
    }
    if wanted.is_empty() {
        return;
    }
    let mut packages: HashMap<String, Vec<usize>> = HashMap::new();
    let (mut pacman, mut dpkg, mut rpm) = (HashSet::new(), HashSet::new(), HashSet::new());
    for (i, c) in changes.iter().enumerate() {
        let Some(Thing::Package(full)) = c.touches.first() else {
            continue;
        };
        let names = match c.source {
            Source::PacmanLog => &mut pacman,
            Source::DpkgLog | Source::AptLog => &mut dpkg,
            Source::DnfHistory | Source::RpmDatabase | Source::ZyppLog => &mut rpm,
            _ => continue,
        };
        names.insert(full.clone());
        packages.entry(bare(full).to_owned()).or_default().push(i);
    }
    let mut owners: Vec<(PathBuf, String)> = Vec::new();
    let mut own = |package: &str, path: &str| {
        let path = Path::new(path);
        if wanted.contains_key(path) {
            owners.push((path.to_owned(), package.to_owned()));
        }
    };
    pacman_files(root, &pacman, &mut own);
    dpkg_files(root, &dpkg, &mut own);
    rpm_files(runner, &rpm, &mut own);

    let mut explained = HashSet::new();
    for (path, package) in owners {
        for &file in &wanted[&path] {
            let at = changes[file].when.to_us;
            let nearest = packages[&package]
                .iter()
                .filter(|&&p| {
                    spans
                        .iter()
                        .any(|s| within(*s, at) && within(*s, changes[p].when.to_us))
                })
                .min_by_key(|&&p| changes[p].when.to_us.abs_diff(at));
            if let Some(&p) = nearest
                && explained.insert(file)
            {
                let touched = std::mem::take(&mut changes[file].touches);
                changes[p].touches.extend(touched);
            }
        }
    }
    let mut i = 0;
    changes.retain(|_| {
        i += 1;
        !explained.contains(&(i - 1))
    });
}

fn within(span: (u64, u64), us: u64) -> bool {
    (span.0..=span.1).contains(&us)
}

fn system_path(c: &Change) -> Option<PathBuf> {
    c.touches.iter().find_map(|t| match t {
        Thing::Path(path) if path.starts_with("/etc") => Some(path.clone()),
        _ => None,
    })
}

fn shipped(path: &Path) -> PathBuf {
    let text = path.to_string_lossy();
    let base = LEFTOVERS.iter().find_map(|end| text.strip_suffix(end));
    base.map_or_else(|| path.to_owned(), PathBuf::from)
}

fn pacman_files(root: &Path, names: &HashSet<String>, own: &mut dyn FnMut(&str, &str)) {
    if names.is_empty() {
        return;
    }
    let Ok(entries) = fs::read_dir(root.join("var/lib/pacman/local")) else {
        return;
    };
    for entry in entries.flatten() {
        let folder = entry.file_name().to_string_lossy().into_owned();
        let Some(name) = folder.rsplitn(3, '-').nth(2).filter(|n| names.contains(*n)) else {
            continue;
        };
        let list = fs::read_to_string(entry.path().join("files")).unwrap_or_default();
        for line in list.lines().filter(|l| l.starts_with("etc/") && !l.ends_with('/')) {
            // the backup list has a checksum after the path
            let path = line.split('\t').next().unwrap_or(line);
            own(name, &format!("/{path}"));
        }
    }
}

fn dpkg_files(root: &Path, names: &HashSet<String>, own: &mut dyn FnMut(&str, &str)) {
    let info = root.join("var/lib/dpkg/info");
    for full in names.iter().filter(|n| !n.contains('/')) {
        let list = [full.as_str(), bare(full)]
            .iter()
            .find_map(|n| fs::read_to_string(info.join(format!("{n}.list"))).ok());
        for line in list.unwrap_or_default().lines().filter(|l| l.starts_with("/etc/")) {
            own(bare(full), line);
        }
    }
}

fn rpm_files(runner: &dyn Runner, names: &HashSet<String>, own: &mut dyn FnMut(&str, &str)) {
    let names: Vec<&str> = names
        .iter()
        .map(String::as_str)
        .filter(|n| n.starts_with(|c: char| c.is_ascii_alphanumeric()))
        .collect();
    for batch in names.chunks(RPM_BATCH) {
        let mut args = vec!["-q", "--qf", "[%{=NAME}\\t%{FILENAMES}\\n]"];
        args.extend(batch);
        let Ok(ran) = runner.run("rpm", &args) else {
            return;
        };
        for line in ran.stdout.lines() {
            if let Some((name, path)) = line.split_once('\t').filter(|(_, p)| p.starts_with("/etc/")) {
                own(name, path);
            }
        }
    }
}
