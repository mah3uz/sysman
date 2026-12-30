//! Which package installed each item's file, and whether it has changed since, from pacman's or dpkg's own lists or by
//! asking rpm. Only the paths asked about are kept; the lists are read line by line.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{self, BufRead, BufReader, Read};
use std::path::Path;

use flate2::read::GzDecoder;
use md5::Md5;
use sha2::{Digest, Sha256};

use super::{Items, Owner, Unreadable, hex, open, resolve, under};
use crate::data::systemd::Runner;

const RPM_BATCH: usize = 100;
const HASH_LIMIT: u64 = 64 * 1024 * 1024;

#[derive(Debug, Clone)]
enum Sum {
    Md5(String),
    Sha256(String),
}

/// Answers for the paths asked about: the package and the checksum it recorded.
#[derive(Default)]
struct Answers {
    owners: HashMap<String, (String, Option<Sum>)>,
    /// Why a path without an owner may still have one.
    unsure: HashMap<String, String>,
    /// Why no path without an owner can be called unowned.
    broken: Option<String>,
}

/// The names a merged `/usr` gives one file, made one.
struct Merged(Vec<&'static str>);

impl Merged {
    fn of(root: &Path) -> Self {
        Self(
            ["/bin/", "/sbin/", "/lib/", "/lib32/", "/lib64/"]
                .into_iter()
                .filter(|d| fs::read_link(under(root, Path::new(d.trim_end_matches('/')))).is_ok())
                .collect(),
        )
    }

    fn name(&self, path: &str) -> String {
        if self.0.iter().any(|d| path.starts_with(d)) {
            format!("/usr{path}")
        } else {
            path.to_owned()
        }
    }
}

pub(super) fn fill(root: &Path, runner: &dyn Runner, out: &mut Items) {
    let merged = Merged::of(root);
    let targets: Vec<Option<String>> = out
        .items
        .iter()
        .map(|item| {
            let absolute = item.path.is_absolute();
            // a loop of links leads to no file, so the link itself is asked about
            absolute.then(|| {
                let target = resolve(root, &item.path).unwrap_or_else(|_| item.path.clone());
                merged.name(&target.to_string_lossy())
            })
        })
        .collect();
    let wanted: HashSet<String> = targets.iter().flatten().cloned().collect();

    let answers = if has_entries(&under(root, Path::new("/var/lib/pacman/local")), "") {
        pacman(root, &wanted, &merged)
    } else if has_entries(&under(root, Path::new("/var/lib/dpkg/info")), ".list") {
        dpkg(root, &wanted, &merged)
    } else if ["/var/lib/rpm", "/usr/lib/sysimage/rpm"]
        .iter()
        .any(|d| has_entries(&under(root, Path::new(d)), ""))
    {
        rpm(runner, &wanted, &merged)
    } else {
        Answers {
            broken: Some("No package database of pacman, dpkg or rpm was found".to_owned()),
            ..Answers::default()
        }
    };
    if let Some(why) = &answers.broken {
        out.unreadable.push(Unreadable {
            what: "package ownership".to_owned(),
            why: super::clean(why),
        });
    }

    let mut checked: HashMap<&str, Option<bool>> = HashMap::new();
    for (item, target) in out.items.iter_mut().zip(&targets) {
        // a table that is not a file, such as the user's own crontab, comes from no package
        let Some(target) = target else {
            continue;
        };
        match answers.owners.get(target) {
            Some((package, sum)) => {
                item.owner = Owner::Package(super::clean(package));
                item.modified_since_install = *checked
                    .entry(target)
                    .or_insert_with(|| differs(root, Path::new(target), sum.as_ref()?));
            }
            None => {
                if let Some(why) = answers.unsure.get(target).or(answers.broken.as_ref()) {
                    item.owner = Owner::Unknown(super::clean(why));
                }
            }
        }
    }
}

fn has_entries(dir: &Path, suffix: &str) -> bool {
    match fs::read_dir(dir) {
        Ok(entries) => entries
            .flatten()
            .any(|e| e.file_name().to_string_lossy().ends_with(suffix)),
        // a database that is there but closed must be asked, so that the answer is "unknown" and not "none"
        Err(e) => e.kind() == io::ErrorKind::PermissionDenied,
    }
}

fn differs(root: &Path, path: &Path, sum: &Sum) -> Option<bool> {
    let (file, meta) = open(root, path).ok()?;
    if meta.len() > HASH_LIMIT {
        return None;
    }
    fn digest<D: Digest>(mut file: impl Read) -> Option<String> {
        let mut hasher = D::new();
        let mut buffer = [0; 16 * 1024];
        loop {
            match file.read(&mut buffer).ok()? {
                0 => return Some(hex(&hasher.finalize())),
                n => hasher.update(&buffer[..n]),
            }
        }
    }
    let file = file.take(HASH_LIMIT);
    match sum {
        Sum::Md5(recorded) => Some(digest::<Md5>(file)? != *recorded),
        Sum::Sha256(recorded) => Some(digest::<Sha256>(file)? != *recorded),
    }
}

/// Calls `each` with every line of `file`, without holding the file in memory.
fn each_line(file: impl Read, mut each: impl FnMut(&str)) -> io::Result<()> {
    let mut reader = BufReader::new(file);
    let mut line = Vec::new();
    loop {
        line.clear();
        if reader.read_until(b'\n', &mut line)? == 0 {
            return Ok(());
        }
        if line.last() == Some(&b'\n') {
            line.pop();
        }
        each(&String::from_utf8_lossy(&line));
    }
}

fn pacman(root: &Path, wanted: &HashSet<String>, merged: &Merged) -> Answers {
    let mut answers = Answers::default();
    let local = under(root, Path::new("/var/lib/pacman/local"));
    let entries = match fs::read_dir(&local) {
        Ok(entries) => entries,
        Err(e) => {
            answers.broken = Some(format!("The pacman database could not be read: {e}"));
            return answers;
        }
    };
    for entry in entries {
        let dir = match entry {
            Ok(entry) if entry.path().is_dir() => entry.path(),
            Ok(_) => continue,
            Err(e) => {
                answers.broken = Some(format!("The pacman database could not be read: {e}"));
                continue;
            }
        };
        let folder = dir.file_name().unwrap_or_default().to_string_lossy().into_owned();
        // name-version-release
        let package = folder.rsplitn(3, '-').nth(2).unwrap_or(&folder).to_owned();
        let mut held = Vec::new();
        let mut listing = false;
        let read = fs::File::open(dir.join("files")).and_then(|file| {
            each_line(file, |line| {
                if line.starts_with('%') {
                    listing = line == "%FILES%";
                } else if listing && !line.is_empty() && !line.ends_with('/') {
                    let path = merged.name(&format!("/{line}"));
                    if wanted.contains(&path) {
                        held.push(path);
                    }
                }
            })
        });
        match read {
            Ok(()) => {}
            // a package with no files has no list
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => answers.broken = Some(format!("The files of {package} could not be read: {e}")),
        }
        if held.is_empty() {
            continue;
        }
        let mut sums = mtree(&dir.join("mtree"), &held, merged);
        for path in held {
            let sum = sums.remove(&path);
            answers.owners.insert(path, (package.clone(), sum));
        }
    }
    answers
}

/// The recorded SHA-256 of each of `held`; a list that cannot be read records none.
fn mtree(path: &Path, held: &[String], merged: &Merged) -> HashMap<String, Sum> {
    let mut sums = HashMap::new();
    let Ok(file) = fs::File::open(path) else {
        return sums;
    };
    let read = each_line(GzDecoder::new(file), |line| {
        let Some((name, rest)) = line.strip_prefix('.').and_then(|l| l.split_once(' ')) else {
            return;
        };
        let name = merged.name(&unescape(name));
        if held.contains(&name)
            && let Some(sum) = rest.split(' ').find_map(|w| w.strip_prefix("sha256digest="))
        {
            sums.insert(name, Sum::Sha256(sum.to_owned()));
        }
    });
    if read.is_err() {
        sums.clear();
    }
    sums
}

/// mtree writes spaces and other bytes as `\ooo`.
fn unescape(name: &str) -> String {
    let bytes = name.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let octal = (bytes[i] == b'\\')
            .then(|| name.get(i + 1..i + 4))
            .flatten()
            .and_then(|o| u8::from_str_radix(o, 8).ok());
        out.push(octal.unwrap_or(bytes[i]));
        i += if octal.is_some() { 4 } else { 1 };
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// A path as the lists name it, and the package whose copy is or is not the one on disk.
struct Listed {
    name: String,
    only: Option<String>,
    not: Option<String>,
}

fn dpkg(root: &Path, wanted: &HashSet<String>, merged: &Merged) -> Answers {
    let mut answers = Answers::default();
    let info = under(root, Path::new("/var/lib/dpkg/info"));
    let mut asked: HashMap<&str, Listed> = wanted
        .iter()
        .map(|w| {
            let listed = Listed {
                name: w.clone(),
                only: None,
                not: None,
            };
            (w.as_str(), listed)
        })
        .collect();
    // triples of: the path a package ships, where its file went instead, and who moved it (`:` for the admin)
    let mut triple = Vec::new();
    let diversions = fs::File::open(under(root, Path::new("/var/lib/dpkg/diversions"))).and_then(|file| {
        each_line(file, |line| {
            triple.push(line.to_owned());
            let [from, to, by] = &triple[..] else {
                return;
            };
            let (from, to) = (merged.name(from), merged.name(to));
            if let Some(listed) = asked.get_mut(to.as_str()) {
                listed.name = from.clone();
                listed.not = Some(by.clone());
            }
            if let Some(listed) = asked.get_mut(from.as_str()) {
                listed.only = Some(by.clone());
            }
            triple.clear();
        })
    });
    if let Err(e) = diversions
        && e.kind() != io::ErrorKind::NotFound
    {
        answers.broken = Some(format!("The dpkg diversions could not be read: {e}"));
    }

    let entries = match fs::read_dir(&info) {
        Ok(entries) => entries,
        Err(e) => {
            answers.broken = Some(format!("The dpkg database could not be read: {e}"));
            return answers;
        }
    };
    let names: HashSet<&str> = asked.values().map(|l| l.name.as_str()).collect();
    let mut found: HashMap<String, Vec<String>> = HashMap::new();
    for entry in entries.flatten() {
        let file = entry.file_name().to_string_lossy().into_owned();
        let Some(package) = file.strip_suffix(".list") else {
            continue;
        };
        let read = fs::File::open(entry.path()).and_then(|f| {
            each_line(f, |line| {
                let path = merged.name(line);
                if names.contains(path.as_str()) {
                    found.entry(path).or_default().push(package.to_owned());
                }
            })
        });
        if let Err(e) = read {
            answers.broken = Some(format!("The files of {package} could not be read: {e}"));
        }
    }
    // the wanted paths of each owning package
    let mut held: HashMap<String, Vec<(&str, &str)>> = HashMap::new();
    for (path, listed) in &asked {
        let bare = |p: &str| p.split(':').next().unwrap_or(p).to_owned();
        let owner = found.get(&listed.name).and_then(|owners| {
            owners
                .iter()
                .filter(|p| listed.only.as_ref().is_none_or(|only| bare(p) == *only))
                .filter(|p| listed.not.as_ref().is_none_or(|not| bare(p) != *not))
                .min()
        });
        if let Some(owner) = owner {
            held.entry(owner.clone()).or_default().push((path, &listed.name));
        }
    }

    let mut conffiles: HashMap<String, String> = HashMap::new();
    let mut package = String::new();
    let mut inside = false;
    // without the status file no conffile has a checksum, which reads as unknown
    let _ = fs::File::open(under(root, Path::new("/var/lib/dpkg/status"))).and_then(|file| {
        each_line(file, |line| {
            if let Some(name) = line.strip_prefix("Package: ") {
                package = name.to_owned();
            }
            if !line.starts_with(' ') {
                inside = line == "Conffiles:";
                return;
            }
            let mut words = line.split_whitespace();
            if inside
                && let (Some(path), Some(sum)) = (words.next(), words.next())
                && held.keys().any(|p| p.split(':').next() == Some(&package))
            {
                conffiles.insert(merged.name(path), sum.to_owned());
            }
        })
    });

    for (package, paths) in &held {
        let mut sums: HashMap<String, String> = HashMap::new();
        let _ = fs::File::open(info.join(format!("{package}.md5sums"))).and_then(|file| {
            each_line(file, |line| {
                if let Some((sum, path)) = line.split_once("  ") {
                    let path = merged.name(&format!("/{path}"));
                    if paths.iter().any(|(_, name)| *name == path) {
                        sums.insert(path, sum.to_owned());
                    }
                }
            })
        });
        let bare = package.split(':').next().unwrap_or(package);
        for (path, name) in paths {
            let sum = conffiles.get(*name).or_else(|| sums.get(*name));
            answers
                .owners
                .insert((*path).to_owned(), (bare.to_owned(), sum.cloned().map(Sum::Md5)));
        }
    }
    answers
}

fn rpm(runner: &dyn Runner, wanted: &HashSet<String>, merged: &Merged) -> Answers {
    let mut answers = Answers::default();
    let mut paths: Vec<&String> = wanted.iter().collect();
    paths.sort();
    for batch in paths.chunks(RPM_BATCH) {
        // every file of each owning package, so that lines need not be matched to arguments by their order
        let mut args = vec![
            "LC_ALL=C",
            "rpm",
            "-qf",
            "--qf",
            "[%{=NAME}\\t%{FILENAMES}\\t%{FILEDIGESTS}\\n]",
        ];
        args.extend(batch.iter().map(|p| p.as_str()));
        let ran = match runner.run("env", &args) {
            Ok(ran) => ran,
            Err(e) => {
                answers.broken = Some(format!("Could not run rpm: {e}"));
                break;
            }
        };
        let mut unowned = HashSet::new();
        for line in ran.stdout.lines() {
            let mut fields = line.split('\t');
            if let (Some(package), Some(path), Some(sum)) = (fields.next(), fields.next(), fields.next()) {
                let path = merged.name(path);
                if wanted.contains(&path) {
                    let sum = match sum.len() {
                        32 => Some(Sum::Md5(sum.to_owned())),
                        64 => Some(Sum::Sha256(sum.to_owned())),
                        _ => None,
                    };
                    answers.owners.insert(path, (package.to_owned(), sum));
                }
            } else if let Some(path) = line
                .strip_prefix("file ")
                .and_then(|l| l.strip_suffix(" is not owned by any package"))
            {
                unowned.insert(path);
            }
        }
        // only rpm saying so makes a file unowned: a locked or damaged database answers neither way
        for path in batch {
            if !unowned.contains(path.as_str()) && !answers.owners.contains_key(*path) {
                let why = ran.stderr.lines().next().unwrap_or("rpm gave no answer for this file");
                answers.unsure.insert((*path).clone(), why.to_owned());
            }
        }
    }
    answers
}
