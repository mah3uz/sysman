mod owned;
mod role;

use std::cmp::Ordering;
use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::{Duration, UNIX_EPOCH};

use jiff::tz::TimeZone;
use journal::Entry;
use journal::packages::{self as logs, Action, Manager, Transaction, Zypp, dnf, nix, order};
use journal::reader::{Fields, Filter, Seek as To};
use schema::helper::Request;
use schema::zypper::Answer;

use super::run::{Limited, OUTPUT_LIMIT};
use super::{Change, Changes, JournalState, Kind, PackageChange, Range, Source, Stop, Subject, Thing, When};
use crate::desktop::data_dirs;
use crate::logs::{ask_zypper, open_journal};
use crate::systemd::Runner;

pub(super) use owned::explain;
pub(super) use role::of as role;

// Newest lines are kept, so a log over this loses only its oldest.
const LOG_LIMIT: u64 = OUTPUT_LIMIT / 2;
const FLATPAK: &str = "c7b39b1e006b464599465e105b361485";
const FLATPAK_FIELDS: &[&str] = &["OPERATION", "REF", "COMMIT", "OLD_COMMIT"];
const FLATPAK_MAX: usize = 20_000;
const COMMIT_CHARS: usize = 12;

type Ask<'a> = &'a dyn Fn(Request) -> Option<Answer>;

pub(super) fn load(out: &mut Changes, range: Range, stop: &Stop) {
    let helper: Ask = &|request| ask_zypper(request, stop.cancel);
    let stopped = || stop.now();
    let (found, unread) = read(
        Path::new("/"),
        &Limited(*stop),
        helper,
        range,
        &TimeZone::system(),
        &stopped,
    );
    out.add(found);
    out.check(Subject::Packages, unread);
}

fn read(
    root: &Path,
    runner: &dyn Runner,
    helper: Ask,
    range: Range,
    tz: &TimeZone,
    stopped: &dyn Fn() -> bool,
) -> (Vec<Change>, Vec<String>) {
    let mut reading = Reading {
        root,
        runner,
        helper,
        range,
        tz,
        stopped,
        found: Vec::new(),
        unread: Vec::new(),
    };
    let present = |path: &str| fs::symlink_metadata(root.join(path)).is_ok_and(|m| m.is_dir() || m.len() > 0);
    let pacman = present("var/lib/pacman/local");
    let dpkg = present("var/lib/dpkg/status");
    let rpm = present("var/lib/rpm") || present("usr/lib/sysimage/rpm");
    if pacman {
        reading.pacman();
    }
    if dpkg {
        reading.dpkg();
    }
    if rpm {
        reading.rpm(present("run/ostree-booted"));
    }
    let nix = nix::Nix::here(root);
    if nix.present() {
        reading.nix(&nix);
    }
    if !(pacman || dpkg || rpm || nix.present()) {
        let why = "No pacman, dpkg, rpm or Nix was found; other package managers are not read";
        reading.unread.push(why.into());
    }
    let Reading { mut found, unread, .. } = reading;
    for change in &mut found {
        change.role = role(&change.name);
    }
    (found, unread)
}

struct Reading<'a> {
    root: &'a Path,
    runner: &'a dyn Runner,
    helper: Ask<'a>,
    range: Range,
    tz: &'a TimeZone,
    stopped: &'a dyn Fn() -> bool,
    found: Vec<Change>,
    unread: Vec<String>,
}

#[derive(Default)]
struct Parts {
    texts: Vec<String>,
    older: bool,
    seen: bool,
    denied: bool,
}

impl Reading<'_> {
    fn pacman(&mut self) {
        let parts = self.parts("var/log", "pacman.log");
        let all: Vec<Transaction> = parts.texts.iter().flat_map(|t| logs::parse_pacman(t)).collect();
        self.begins("pacman's log", &parts, all.iter().map(|t| t.start_us).min());
        self.keep(all, Source::PacmanLog);
    }

    fn dpkg(&mut self) {
        let dpkg = self.parts("var/log", "dpkg.log");
        let apt = self.parts("var/log/apt", "history.log");
        let by_apt: Vec<Transaction> = apt
            .texts
            .iter()
            .flat_map(|t| logs::parse_apt_history(t, self.tz))
            .collect();
        let mut by_dpkg: Vec<Transaction> = dpkg.texts.iter().flat_map(|t| logs::parse_dpkg(t, self.tz)).collect();
        // dpkg logs every package, by apt or not, so it alone tells how far back the record goes
        let first = by_dpkg.iter().map(|t| t.start_us).min();
        if dpkg.seen || !apt.seen {
            self.begins("dpkg's log", &dpkg, first);
        } else {
            self.begins("apt's log", &apt, by_apt.iter().map(|t| t.start_us).min());
        }
        for d in &mut by_dpkg {
            let over: Vec<&Transaction> = by_apt
                .iter()
                .filter(|a| d.start_us <= a.end_us && d.end_us >= a.start_us)
                .collect();
            d.changes.retain(|c| {
                let same = |a: &&Transaction| a.changes.iter().any(|b| bare(&b.name) == bare(&c.name));
                !over.iter().any(same)
            });
        }
        self.keep(by_dpkg, Source::DpkgLog);
        self.keep(by_apt, Source::AptLog);
    }

    fn rpm(&mut self, image: bool) {
        if image {
            let why = "This system is updated as a whole image, so its packages are not compared";
            return self.unread.push(why.into());
        }
        let mut read = false;
        for (path, sql) in dnf::HISTORIES {
            match dnf::read(&self.root.join(path), sql, self.range.from, self.range.to) {
                Ok(None) => {}
                Ok(Some(history)) => {
                    read = true;
                    if history.cut {
                        self.unread.push("dnf's history was too long to read whole".into());
                    }
                    if history.first_us.is_none_or(|first| first > self.range.from) {
                        self.unread
                            .push("dnf's history begins after the start of this time".into());
                    }
                    let changes = history.transactions.iter().flat_map(|t| {
                        let when = When::between(t.start_us, t.end_us);
                        t.changes
                            .iter()
                            .map(move |c| from_log(c, when, Source::DnfHistory, false))
                    });
                    for change in changes {
                        let known = self.found.iter().any(|c| {
                            (&c.name, &c.after, c.kind) == (&change.name, &change.after, change.kind)
                                && c.when.touches(change.when.from_us, change.when.to_us)
                        });
                        if !known {
                            self.found.push(change);
                        }
                    }
                }
                Err(e) => self.unread.push(format!("dnf's history could not be read ({e})")),
            }
        }
        if let Some((answer, parts)) = self.zypper() {
            read = true;
            let (lines, first) = logs::zypp_entries(answer, self.tz);
            self.begins("zypper's log", &parts, first);
            let range = self.range;
            let changes = lines.into_iter().filter_map(|(us, line)| match line {
                Zypp::Change(c) => Some(from_log(&c, When::at(us), Source::ZyppLog, false)),
                Zypp::Command(_) => None,
            });
            self.found
                .extend(changes.filter(|c| c.when.touches(range.from, range.to)));
        }
        if !read {
            self.rpm_times();
        }
    }

    fn nix(&mut self, nix: &nix::Nix) {
        let nix_store = |args: &[&str]| {
            let ran = self.runner.run("nix-store", args).ok()?;
            ran.ok.then_some(ran.stdout)
        };
        let history = nix.history(self.range.from, self.range.to, &nix_store);
        if history.first_us.is_some_and(|first| first > self.range.from) {
            let why = "The Nix generations begin after the start of this time";
            self.unread.push(why.into());
        }
        if history.partial {
            self.unread.push(nix::PARTIAL.into());
        }
        if history.gap {
            let why = "Some Nix generations were removed, so what changed across them shows as one step";
            self.unread.push(why.into());
        }
        self.keep(history.transactions, Source::NixProfiles);
    }

    fn zypper(&mut self) -> Option<(Answer, Parts)> {
        if logs::zypp_denied(self.root)
            && let Some(answer) = (self.helper)(logs::zypp_request(self.range.from, self.tz))
        {
            self.unread.extend(answer.unread.iter().map(|why| super::clean(why)));
            let seen = Parts {
                seen: true,
                ..Parts::default()
            };
            return Some((answer, seen));
        }
        let parts = self.parts("var/log/zypp", "history");
        let read = parts.seen && !parts.denied;
        read.then(|| (Answer::of(parts.texts.iter().flat_map(|t| t.lines())), parts))
    }

    fn rpm_times(&mut self) {
        let args = ["-qa", "--qf", "%{INSTALLTIME}\\t%{NAME}\\t%{EVR}\\n"];
        match self.runner.run("rpm", &args) {
            Ok(ran) if ran.ok => {
                self.found.extend(parse_rpm_times(&ran.stdout, self.range));
                let why = "Only the rpm database could be read: it has no removed packages and no earlier versions";
                self.unread.push(why.into());
            }
            Ok(_) => self.unread.push("rpm could not read its database".into()),
            Err(e) => self.unread.push(format!("rpm could not be run ({e})")),
        }
    }

    fn keep(&mut self, all: Vec<Transaction>, source: Source) {
        for t in all {
            let when = When::between(t.start_us, t.end_us);
            if when.touches(self.range.from, self.range.to) {
                let dpkg = t.manager == Manager::Dpkg;
                self.found
                    .extend(t.changes.iter().map(|c| from_log(c, when, source, dpkg)));
            }
        }
    }

    fn begins(&mut self, what: &str, parts: &Parts, first: Option<u64>) {
        if !parts.seen {
            self.unread.push(format!("{what} was not found"));
        } else if !parts.denied && !parts.older && first.is_none_or(|first| first > self.range.from) {
            self.unread.push(format!("{what} begins after the start of this time"));
        }
    }

    fn parts(&mut self, dir: &str, base: &str) -> Parts {
        let mut parts = Parts::default();
        let dir = self.root.join(dir);
        let entries = match fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return parts,
            Err(e) => {
                self.unread
                    .push(format!("/{} could not be read ({e})", self.shown(&dir)));
                (parts.seen, parts.denied) = (true, true);
                return parts;
            }
        };
        let mut files: Vec<(u64, PathBuf)> = Vec::new();
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let ours = name.strip_prefix(base).is_some_and(|rest| {
                rest.is_empty() || (rest.starts_with(['.', '-']) && rest[1..].starts_with(|c: char| c.is_ascii_digit()))
            });
            let Some(meta) = entry.metadata().ok().filter(|m| ours && m.is_file()) else {
                continue;
            };
            parts.seen = true;
            let written = meta
                .modified()
                .ok()
                .and_then(|m| m.duration_since(UNIX_EPOCH).ok())
                .map_or(u64::MAX, |d| d.as_micros() as u64);
            if name != base && written < self.range.from {
                parts.older = true;
            } else {
                files.push((written, entry.path()));
            }
        }
        files.sort();
        for (_, path) in files {
            if (self.stopped)() {
                self.unread.push("The package logs took too long to read".into());
                break;
            }
            let shown = self.shown(&path);
            match text(&path, self.runner) {
                Ok((text, whole)) => {
                    if let Some(why) = whole {
                        self.unread.push(format!("/{shown} {why}"));
                        parts.older = true;
                    }
                    parts.texts.push(text);
                }
                Err(e) => {
                    self.unread.push(format!("/{shown} could not be read ({e})"));
                    parts.denied = true;
                }
            }
        }
        parts
    }

    fn shown(&self, path: &Path) -> String {
        super::clean(&path.strip_prefix(self.root).unwrap_or(path).to_string_lossy())
    }
}

fn text(path: &Path, runner: &dyn Runner) -> io::Result<(String, Option<&'static str>)> {
    let packed = path.extension().and_then(|e| e.to_str()).unwrap_or_default();
    let tool = match packed {
        "xz" => "xz",
        "zst" => "zstd",
        "bz2" => "bzip2",
        _ => "",
    };
    if !tool.is_empty() {
        File::open(path)?;
        let ran = runner
            .run(tool, &["-dc", "--", &path.to_string_lossy()])
            .map_err(|e| io::Error::new(e.kind(), format!("{tool}: {e}")))?;
        let damaged = (!ran.ok).then_some("is damaged, so only its beginning was read");
        return Ok((ran.stdout, damaged));
    }
    let mut file = File::open(path)?;
    let mut bytes = Vec::new();
    let mut note = None;
    if packed == "gz" {
        let mut plain = flate2::read::MultiGzDecoder::new(file).take(LOG_LIMIT);
        if plain.read_to_end(&mut bytes).is_err() {
            note = Some("is damaged, so only its beginning was read");
        }
    } else {
        let size = file.metadata()?.len();
        if size > LOG_LIMIT {
            file.seek(SeekFrom::Start(size - LOG_LIMIT))?;
            note = Some("is too large, so only its end was read");
        }
        file.take(LOG_LIMIT).read_to_end(&mut bytes)?;
    }
    Ok((String::from_utf8_lossy(&bytes).into_owned(), note))
}

fn bare(name: &str) -> &str {
    name.split(':').next().unwrap_or(name)
}

fn change(when: When, what: PackageChange, name: &str, source: Source) -> Change {
    Change::new(when, Kind::Package(what), bare(name), source).touching(Thing::Package(name.to_owned()))
}

fn from_log(c: &logs::Change, when: When, source: Source, dpkg: bool) -> Change {
    let (old, new) = (c.old.as_deref(), c.new.as_deref());
    let what = match c.action {
        // zypper writes "install" for an upgrade too, and the log may not reach the version before
        Action::Installed if source == Source::ZyppLog => PackageChange::InstalledOrUpgraded,
        Action::Installed => PackageChange::Installed,
        // dpkg writes "upgrade" for a downgrade too
        Action::Upgraded if dpkg => between(old, new),
        Action::Upgraded => PackageChange::Upgraded,
        Action::Downgraded => PackageChange::Downgraded,
        Action::Removed | Action::Purged => PackageChange::Removed,
        Action::Reinstalled => PackageChange::Reinstalled,
    };
    change(when, what, &c.name, source).versions(old, new)
}

fn between(old: Option<&str>, new: Option<&str>) -> PackageChange {
    match old.zip(new).map(|(old, new)| order(new, old)) {
        Some(Ordering::Less) => PackageChange::Downgraded,
        Some(Ordering::Equal) => PackageChange::Reinstalled,
        Some(Ordering::Greater) => PackageChange::Upgraded,
        None => PackageChange::InstalledOrUpgraded,
    }
}

fn parse_rpm_times(text: &str, range: Range) -> Vec<Change> {
    text.lines()
        .filter_map(|line| {
            let mut fields = line.split('\t');
            let us = fields.next()?.parse::<u64>().ok()?.checked_mul(1_000_000)?;
            let (name, version) = (fields.next()?, fields.next()?);
            // signing keys are kept as packages
            (range.holds(us) && name != "gpg-pubkey").then(|| {
                let what = PackageChange::InstalledOrUpgraded;
                change(When::at(us), what, name, Source::RpmDatabase).versions(None, Some(version))
            })
        })
        .collect()
}

pub(super) fn load_flatpak(out: &mut Changes, range: Range, stop: &Stop) {
    let user = data_dirs().into_iter().next().unwrap_or_default().join("flatpak");
    if !Path::new("/var/lib/flatpak").is_dir() && !user.is_dir() {
        return;
    }
    let state = JournalState::read();
    let mut unread: Vec<String> = state.unread().into_iter().collect();
    if !state.missing {
        match flatpaks(range, stop) {
            Ok((found, cut)) => {
                out.add(found);
                if cut {
                    unread.push("The journal was too large or slow to read it all".into());
                }
            }
            Err(e) => unread.push(format!("The journal could not be read ({e})")),
        }
    }
    out.check(Subject::Flatpak, unread);
}

fn flatpaks(range: Range, stop: &Stop) -> anyhow::Result<(Vec<Change>, bool)> {
    let mut journal = open_journal()?;
    journal.set_filter(&Filter::default().any([("MESSAGE_ID", FLATPAK)]))?;
    journal.seek(To::Realtime(range.from))?;
    let mut found = Vec::new();
    while let Some(e) = journal.next(Fields::Only(FLATPAK_FIELDS))? {
        if e.t_us > range.to {
            break;
        }
        found.extend(flatpak(&e));
        if found.len() >= FLATPAK_MAX || stop.now() {
            return Ok((found, true));
        }
    }
    Ok((found, false))
}

fn flatpak(e: &Entry) -> Option<Change> {
    let what = match e.get("OPERATION")? {
        "deploy install" => PackageChange::Installed,
        "deploy update" => PackageChange::Upgraded,
        "uninstall" => PackageChange::Removed,
        _ => return None,
    };
    let name = e.get("REF")?.split('/').nth(1)?;
    let commit = |field| {
        let id = e.get(field).filter(|c| !c.is_empty())?;
        Some(id.chars().take(COMMIT_CHARS).collect::<String>())
    };
    let (old, new) = (commit("OLD_COMMIT"), commit("COMMIT"));
    let mut found = change(When::at(e.t_us), what, name, Source::Journal).versions(old.as_deref(), new.as_deref());
    found.role = role(name);
    Some(found)
}

fn spans(changes: &[Change]) -> Vec<(u64, u64)> {
    const BEFORE_US: u64 = Duration::from_secs(2).as_micros() as u64;
    // hooks go on writing files after the package manager logs that it is done
    const AFTER_US: u64 = Duration::from_secs(60).as_micros() as u64;
    let mut spans: Vec<(u64, u64)> = changes
        .iter()
        .filter(|c| matches!(c.kind, Kind::Package(_)) && !matches!(c.source, Source::Journal | Source::SnapLinks))
        .map(|c| (c.when.from_us.saturating_sub(BEFORE_US), c.when.to_us + AFTER_US))
        .collect();
    spans.sort();
    spans.dedup_by(|next, last| {
        let joined = next.0 <= last.1;
        if joined {
            last.1 = last.1.max(next.1);
        }
        joined
    });
    spans
}

#[cfg(test)]
pub(crate) mod tests;
