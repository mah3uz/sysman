use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;
use std::time::SystemTime;

use jiff::civil::Date;

use super::in_use;
use crate::data::systemd::Runner;

const DATABASES: [&str; 5] = [
    "var/lib/pacman/local",
    "var/lib/dpkg/status",
    "usr/lib/sysimage/rpm/rpmdb.sqlite",
    "var/lib/rpm/rpmdb.sqlite",
    "var/lib/rpm/Packages",
];
const RPM_QUERY: &str = "%{NAME}\\t%{EVR}\\t%{SUMMARY}\\t[%{REQUIRENAME}\\x1f]\\t[%{PROVIDENAME}\\x1f]\\n";
const RPM_HINTS: &str = "%{NAME}\\t[%{RECOMMENDNAME}\\x1f]\\t[%{SUGGESTNAME}\\x1f]\\n";

/// Changes when packages are installed or removed.
pub(super) fn stamp(root: &Path) -> Option<SystemTime> {
    DATABASES
        .iter()
        .find_map(|p| fs::metadata(root.join(p)).ok()?.modified().ok())
}

/// Where to look, and the selected process, which doesn't count as the package being in use.
#[derive(Clone, Copy)]
pub(super) struct At<'a> {
    pub root: &'a Path,
    pub runner: &'a dyn Runner,
    pub user_units: &'a Path,
    pub but: Option<u32>,
}

#[derive(Debug, Default)]
struct Package {
    name: String,
    version: String,
    summary: String,
    /// Each entry is satisfied by any one of its names.
    depends: Vec<Vec<String>>,
    optional: Vec<String>,
    provides: Vec<String>,
    root_of_base: bool,
    chosen: Option<bool>,
}

#[derive(Debug, Default)]
pub(super) struct Record {
    pub version: String,
    pub summary: String,
    pub base: bool,
    pub chosen: Option<bool>,
    pub installed: Option<Date>,
    pub needed_by: Vec<String>,
    pub used_by: Vec<String>,
    /// What the computer does with it; `None` when its files couldn't be listed.
    pub uses: Option<Vec<String>>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Manager {
    Pacman,
    Dpkg,
    Rpm,
}

#[derive(Debug)]
pub(super) struct Graph {
    manager: Manager,
    packages: Vec<Package>,
    by_name: HashMap<String, usize>,
    providers: HashMap<String, Vec<usize>>,
    base: HashSet<usize>,
}

impl Graph {
    pub(super) fn read(root: &Path, runner: &dyn Runner) -> Result<Self, String> {
        let (manager, packages) = if root.join("var/lib/pacman/local").is_dir() {
            (Manager::Pacman, pacman(root)?)
        } else if root.join("var/lib/dpkg/status").is_file() {
            (Manager::Dpkg, dpkg(root)?)
        } else {
            (Manager::Rpm, rpm(root, runner)?)
        };
        if packages.is_empty() {
            return Err("the package database lists nothing".into());
        }
        let mut by_name = HashMap::new();
        let mut providers: HashMap<String, Vec<usize>> = HashMap::new();
        for (i, p) in packages.iter().enumerate() {
            by_name.entry(p.name.clone()).or_insert(i);
            for name in &p.provides {
                providers.entry(name.clone()).or_default().push(i);
            }
        }
        let mut graph = Self {
            manager,
            packages,
            by_name,
            providers,
            base: HashSet::new(),
        };
        graph.base = graph.base_set();
        Ok(graph)
    }

    /// Everything a base package cannot do without; a choice between several installed packages binds none.
    fn base_set(&self) -> HashSet<usize> {
        let mut base = HashSet::new();
        let mut queue: Vec<usize> = (0..self.packages.len())
            .filter(|&i| self.packages[i].root_of_base)
            .collect();
        while let Some(i) = queue.pop() {
            if !base.insert(i) {
                continue;
            }
            for group in &self.packages[i].depends {
                let mut met: Vec<usize> = group.iter().filter_map(|n| self.by_name.get(n)).copied().collect();
                if met.is_empty() {
                    met = group
                        .iter()
                        .filter_map(|n| self.providers.get(n))
                        .flatten()
                        .copied()
                        .collect();
                }
                met.sort_unstable();
                met.dedup();
                if let [only] = met[..] {
                    queue.push(only);
                }
            }
        }
        base
    }

    fn files(&self, name: &str, root: &Path, runner: &dyn Runner) -> Option<Vec<String>> {
        let text = match self.manager {
            Manager::Pacman => {
                let version = &self.packages[*self.by_name.get(name)?].version;
                fs::read_to_string(root.join(format!("var/lib/pacman/local/{name}-{version}/files"))).ok()?
            }
            Manager::Dpkg => {
                let info = root.join("var/lib/dpkg/info");
                fs::read_to_string(info.join(format!("{name}.list"))).ok().or_else(|| {
                    let of_arch = |f: &str| f.strip_prefix(name)?.strip_prefix(':')?.strip_suffix(".list").map(drop);
                    let found = fs::read_dir(&info)
                        .ok()?
                        .flatten()
                        .find(|e| of_arch(&e.file_name().to_string_lossy()).is_some())?;
                    fs::read_to_string(found.path()).ok()
                })?
            }
            Manager::Rpm => runner.run("rpm", &["-ql", name]).ok().filter(|r| r.ok)?.stdout,
        };
        let mut section = "%FILES%";
        let mut out = Vec::new();
        for line in text.lines().filter(|l| !l.is_empty()) {
            if line.starts_with('%') {
                section = line;
            } else if section == "%FILES%" {
                out.push(match self.manager {
                    Manager::Pacman => in_use::merged(&format!("/{line}")),
                    _ => in_use::merged(line),
                });
            }
        }
        Some(out)
    }

    /// A package of nothing but notes, such as Debian's kernel one, stands for what it brings in.
    fn parts(&self, i: usize, files: &[String], root: &Path, runner: &dyn Runner) -> Vec<String> {
        let own = in_use::parts(root, files);
        if !own.is_empty()
            || files
                .iter()
                .any(|f| !f.starts_with("/usr/share") && !root.join(f.trim_start_matches('/')).is_dir())
        {
            return own.into_iter().map(str::to_owned).collect();
        }
        let brought = self.packages[i].depends.iter().flatten();
        brought
            .filter_map(|name| {
                let files = self.files(name, root, runner)?;
                let part = in_use::parts(root, &files).first().copied()?;
                Some(format!("It brings in {name}. {part}"))
            })
            .take(1)
            .collect()
    }

    pub(super) fn record(&self, name: &str, at: &At) -> Option<Record> {
        let At { root, runner, .. } = *at;
        let i = *self.by_name.get(name)?;
        let package = &self.packages[i];
        let mut names: HashSet<String> = package.provides.iter().cloned().collect();
        names.insert(name.to_owned());
        // rpm packages also require single files, such as /usr/bin/python3
        let files = self.files(name, root, runner);
        if self.manager == Manager::Rpm {
            names.extend(files.iter().flatten().filter(|l| l.contains("bin/")).cloned());
        }
        let uses = files.map(|files| {
            let mut uses = self.parts(i, &files, root, runner);
            uses.extend(in_use::now(root, at.user_units, &files, at.but));
            uses
        });
        let others = |wants: &dyn Fn(&Package) -> bool| {
            let mut found: Vec<String> = self
                .packages
                .iter()
                .filter(|p| p.name != name && wants(p))
                .map(|p| p.name.clone())
                .collect();
            found.sort();
            found.dedup();
            found
        };
        Some(Record {
            uses,
            version: package.version.clone(),
            summary: package.summary.clone(),
            base: self.base.contains(&i),
            chosen: package.chosen,
            installed: installed(self.manager, root, name),
            needed_by: others(&|p| p.depends.iter().flatten().any(|d| names.contains(d))),
            used_by: others(&|p| p.optional.iter().any(|d| names.contains(d))),
        })
    }
}

/// The first install since the last removal; the databases' own dates move with every update.
fn installed(manager: Manager, root: &Path, name: &str) -> Option<Date> {
    let logs: &[&str] = match manager {
        Manager::Pacman => &["var/log/pacman.log"],
        Manager::Dpkg => &["var/log/dpkg.log.1", "var/log/dpkg.log"],
        Manager::Rpm => return None,
    };
    let mut found = None;
    for log in logs {
        let Ok(bytes) = fs::read(root.join(log)) else { continue };
        for line in String::from_utf8_lossy(&bytes).lines() {
            let after = match manager {
                Manager::Pacman => line.split_once("[ALPM] installed ").map(|(_, rest)| rest),
                _ => line
                    .split_once(" install ")
                    .map(|(_, rest)| rest)
                    .filter(|r| r.contains(" <none> ")),
            };
            let Some(rest) = after else { continue };
            if rest.split([' ', ':']).next() == Some(name) {
                let date = line.trim_start_matches('[').get(..10);
                found = date.and_then(|d| d.parse().ok());
            }
        }
    }
    found
}

/// A dependency's bare name, without its version or architecture.
fn bare(name: &str) -> String {
    let name = name.trim();
    let end = name.find([' ', '<', '>', '=', ':']).unwrap_or(name.len());
    name[..end].to_owned()
}

fn pacman(root: &Path) -> Result<Vec<Package>, String> {
    let entries = fs::read_dir(root.join("var/lib/pacman/local")).map_err(|e| e.to_string())?;
    let mut out = Vec::new();
    for dir in entries.flatten().map(|e| e.path()).filter(|p| p.is_dir()) {
        // a missing description would hide that this package needs another
        let text = fs::read_to_string(dir.join("desc")).map_err(|e| format!("{}: {e}", dir.display()))?;
        let mut package = Package {
            chosen: Some(true),
            ..Package::default()
        };
        let mut section = "";
        for line in text.lines().filter(|l| !l.is_empty()) {
            if line.starts_with('%') {
                section = line;
                continue;
            }
            match section {
                "%NAME%" => package.name = line.to_owned(),
                "%VERSION%" => package.version = line.to_owned(),
                "%DESC%" => package.summary = line.to_owned(),
                "%REASON%" => package.chosen = Some(line != "1"),
                "%DEPENDS%" => package.depends.push(vec![bare(line)]),
                "%OPTDEPENDS%" => package.optional.push(bare(line)),
                "%PROVIDES%" => package.provides.push(bare(line)),
                _ => {}
            }
        }
        package.root_of_base = package.name == "base";
        out.push(package);
    }
    Ok(out)
}

fn dpkg(root: &Path) -> Result<Vec<Package>, String> {
    let text = fs::read_to_string(root.join("var/lib/dpkg/status")).map_err(|e| e.to_string())?;
    // without apt's record, which packages someone chose isn't known
    let auto: Option<HashSet<(String, String)>> = fs::read_to_string(root.join("var/lib/apt/extended_states"))
        .ok()
        .map(|states| {
            states
                .split("\n\n")
                .filter(|s| field(s, "Auto-Installed") == Some("1"))
                .filter_map(|s| {
                    let arch = field(s, "Architecture").unwrap_or_default();
                    Some((field(s, "Package")?.to_owned(), arch.to_owned()))
                })
                .collect()
        });
    let names = |value: &str| {
        value
            .split(',')
            .map(|group| group.split('|').map(bare).filter(|n| !n.is_empty()).collect::<Vec<_>>())
            .filter(|group| !group.is_empty())
            .collect::<Vec<_>>()
    };
    let mut out = Vec::new();
    for stanza in text.split("\n\n") {
        let Some(name) = field(stanza, "Package") else { continue };
        if !field(stanza, "Status").is_some_and(|s| s.ends_with(" installed")) {
            continue;
        }
        let list = |key| field(stanza, key).map(names).unwrap_or_default();
        let arch = field(stanza, "Architecture").unwrap_or_default();
        let mut depends = list("Depends");
        depends.extend(list("Pre-Depends"));
        out.push(Package {
            name: name.to_owned(),
            version: field(stanza, "Version").unwrap_or_default().to_owned(),
            summary: field(stanza, "Description").unwrap_or_default().to_owned(),
            depends,
            optional: list("Recommends")
                .into_iter()
                .chain(list("Suggests"))
                .flatten()
                .collect(),
            provides: list("Provides").into_iter().flatten().collect(),
            root_of_base: field(stanza, "Essential") == Some("yes")
                || field(stanza, "Protected") == Some("yes")
                || field(stanza, "Priority") == Some("required"),
            chosen: auto.as_ref().map(|a| !a.contains(&(name.to_owned(), arch.to_owned()))),
        });
    }
    Ok(out)
}

fn field<'a>(stanza: &'a str, key: &str) -> Option<&'a str> {
    stanza
        .lines()
        .find_map(|l| l.strip_prefix(key)?.strip_prefix(':'))
        .map(str::trim)
}

fn rpm(root: &Path, runner: &dyn Runner) -> Result<Vec<Package>, String> {
    let query = |format: &str| match runner.run("rpm", &["-qa", "--qf", format]) {
        Ok(ran) if ran.ok => Ok(ran.stdout),
        Ok(_) => Err("rpm could not read its database".to_owned()),
        Err(e) => Err(format!("rpm could not be run ({e})")),
    };
    let list = |text: &str| -> Vec<String> {
        // a rich dependency such as "(a or b)" names each of its packages
        text.split('\x1f')
            .flat_map(|d| {
                if d.starts_with('(') {
                    d.split([' ', '(', ')']).collect()
                } else {
                    vec![d]
                }
            })
            .filter(|d| !d.is_empty())
            .map(str::to_owned)
            .collect()
    };
    // older rpm has no weak dependencies and rejects their names
    let hints = query(RPM_HINTS).unwrap_or_default();
    let hints: HashMap<&str, Vec<String>> = hints
        .lines()
        .filter_map(|l| {
            let (name, rest) = l.split_once('\t')?;
            Some((name, list(&rest.replace('\t', "\x1f"))))
        })
        .collect();
    // libzypp lists what it pulled in by itself; dnf's record of that is not read
    let auto: Option<HashSet<String>> = fs::read_to_string(root.join("var/lib/zypp/AutoInstalled"))
        .ok()
        .map(|t| t.lines().filter(|l| !l.starts_with('#')).map(bare).collect());
    let protected = protected(root);
    let mut out = Vec::new();
    for line in query(RPM_QUERY)?.lines() {
        let mut parts = line.split('\t');
        let (Some(name), Some(version), Some(summary)) = (parts.next(), parts.next(), parts.next()) else {
            continue;
        };
        out.push(Package {
            name: name.to_owned(),
            version: version.to_owned(),
            summary: summary.to_owned(),
            depends: list(parts.next().unwrap_or_default())
                .into_iter()
                .map(|d| vec![d])
                .collect(),
            optional: hints.get(name).cloned().unwrap_or_default(),
            provides: list(parts.next().unwrap_or_default()),
            root_of_base: protected.contains(name),
            chosen: auto.as_ref().map(|a| !a.contains(name)),
        });
    }
    Ok(out)
}

/// The packages dnf refuses to remove.
fn protected(root: &Path) -> HashSet<String> {
    let Ok(entries) = fs::read_dir(root.join("etc/dnf/protected.d")) else {
        return HashSet::new();
    };
    entries
        .flatten()
        .filter_map(|e| fs::read_to_string(e.path()).ok())
        .flat_map(|t| t.lines().map(str::trim).map(str::to_owned).collect::<Vec<_>>())
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .collect()
}
