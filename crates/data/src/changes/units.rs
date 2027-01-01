use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use journal::Entry;
use journal::categories::ids;
use journal::findings::trusted_manager_entry;
use journal::reader::{Fields, Filter, Journal, Seek};

use super::files::{changed, times};
use super::{Change, Changes, JournalState, Kind, PackageChange, Range, Source, Stop, Subject, Thing, When, clean};
use crate::logs::open_journal;

const STARTED: &str = "39f53479d3a045ac8e11786248231fbf";
const START_FAILED: &str = "be02cf6855d2428ba40df7e9d022f03d";
const FIELDS: &[&str] = &["UNIT", "USER_UNIT", "_PID", "_UID", "_COMM", "JOB_RESULT"];
const LOOK_BACK_US: u64 = 14 * 86_400_000_000;
const MAX_FAILURES: usize = 50_000;
const MAX_UNITS: usize = 200;
const SAME_US: u64 = 2_000_000;

pub(super) fn load_links(out: &mut Changes, range: Range, _: &Stop) {
    let (found, unread) = links(&roots(), range, Path::new("/etc/NIXOS").exists());
    if found.iter().any(|c| c.source == Source::SnapLinks) || Path::new("/var/lib/snapd/snaps").is_dir() {
        out.check(
            Subject::Snap,
            vec!["Read from the links snapd makes: a snap that was removed leaves none".into()],
        );
    }
    out.add(found);
    out.check(Subject::UnitLinks, unread);
}

pub(super) fn load(out: &mut Changes, range: Range, stop: &Stop) {
    let state = JournalState::read();
    if !Path::new("/run/systemd/system").is_dir() || state.missing {
        let why = "This system keeps no journal of systemd units";
        out.check(Subject::SystemUnits, vec![why.into()]);
        out.check(Subject::UserUnits, vec![why.into()]);
        return;
    }
    let mut unread = Vec::new();
    match failing(range, stop) {
        Ok((found, notes)) => {
            out.add(found);
            unread.extend(notes);
        }
        Err(e) => unread.push(format!("The journal could not be read ({e})")),
    }
    out.check(Subject::UserUnits, unread.clone());
    unread.splice(0..0, state.unread());
    out.check(Subject::SystemUnits, unread);
}

fn roots() -> [(PathBuf, bool); 3] {
    [
        (PathBuf::from("/etc/systemd/system"), false),
        (PathBuf::from("/etc/systemd/user"), true),
        (
            sysman_config::xdg("XDG_CONFIG_HOME", ".config").join("systemd/user"),
            true,
        ),
    ]
}

fn links(roots: &[(PathBuf, bool)], range: Range, nixos: bool) -> (Vec<Change>, Vec<String>) {
    let mut out = Vec::new();
    let mut unread = Vec::new();
    let mut present = false;
    let mut rebuilt = false;
    let mut list = |dir: &Path| match fs::read_dir(dir) {
        Ok(entries) => {
            present = true;
            entries.flatten().map(|e| e.path()).collect()
        }
        Err(e) => {
            if e.kind() != io::ErrorKind::NotFound {
                unread.push(format!("{} could not be read ({e})", clean(&dir.to_string_lossy())));
            }
            Vec::new()
        }
    };
    let mut snaps: BTreeMap<String, Vec<(u64, u64)>> = BTreeMap::new();
    for (root, user) in roots {
        // NixOS builds the whole folder anew, so its links tell of no change
        if nixos && super::files::of_the_system(root) {
            rebuilt = true;
            continue;
        }
        for path in list(root) {
            let Ok(meta) = fs::symlink_metadata(&path) else {
                continue;
            };
            let name = file_name(&path);
            let (written, touched) = times(&meta);
            if meta.file_type().is_symlink() {
                let Some((when, _)) = changed(written, touched, range) else {
                    continue;
                };
                let target = fs::read_link(&path).unwrap_or_default();
                let masked = target == Path::new("/dev/null");
                let kind = if masked { Kind::UnitMasked } else { Kind::UnitEnabled };
                let mut change = unit(when, kind, &name, *user, &path);
                let real = file_name(&target);
                if !masked && real != name {
                    change = change.versions(None, Some(&real)).touching(Thing::Unit {
                        name: real,
                        user: *user,
                    });
                }
                out.push(change);
                continue;
            }
            if !meta.is_dir() || ![".wants", ".requires", ".upholds"].iter().any(|e| name.ends_with(e)) {
                continue;
            }
            let mut made = Vec::new();
            for link in list(&path) {
                let Ok(meta) = fs::symlink_metadata(&link) else {
                    continue;
                };
                let (written, touched) = times(&meta);
                made.push(touched);
                let unit_name = file_name(&link);
                if let Some((snap, revision)) = snap(&unit_name) {
                    snaps.entry(snap).or_default().push((revision, written));
                } else if meta.file_type().is_symlink()
                    && let Some((when, _)) = changed(written, touched, range)
                {
                    out.push(unit(when, Kind::UnitEnabled, &unit_name, *user, &link));
                }
            }
            // a link made then changes its folder too; otherwise one was taken away
            if range.holds(written) && !made.iter().any(|m| m.abs_diff(written) <= SAME_US) {
                let target = name.rsplit_once('.').map_or(name.as_str(), |(target, _)| target);
                let change = Change::new(
                    When::last(written, written),
                    Kind::UnitLinkRemoved,
                    target,
                    Source::FileTimes,
                );
                out.push(change.touching(Thing::Path(path)));
            }
        }
    }
    for (name, mut revisions) in snaps {
        revisions.sort();
        revisions.dedup_by_key(|r| r.0);
        for (i, &(revision, made)) in revisions.iter().enumerate().filter(|(_, r)| range.holds(r.1)) {
            let old = i.checked_sub(1).map(|i| revisions[i].0.to_string());
            let what = if old.is_some() {
                PackageChange::Upgraded
            } else {
                PackageChange::InstalledOrUpgraded
            };
            let change = Change::new(When::last(made, made), Kind::Package(what), &name, Source::SnapLinks)
                .versions(old.as_deref(), Some(&revision.to_string()));
            out.push(change.touching(Thing::Package(name.clone())));
        }
    }
    if !present && !rebuilt && unread.is_empty() {
        unread.push("There are no systemd unit folders on this system".into());
    }
    (out, unread)
}

fn unit(when: When, kind: Kind, name: &str, user: bool, path: &Path) -> Change {
    Change::new(when, kind, name, Source::FileTimes)
        .touching(Thing::Unit {
            name: name.to_owned(),
            user,
        })
        .touching(Thing::Path(path.to_owned()))
}

fn file_name(path: &Path) -> String {
    path.file_name().unwrap_or_default().to_string_lossy().into_owned()
}

fn snap(unit: &str) -> Option<(String, u64)> {
    let (name, revision) = unit.strip_prefix("snap-")?.strip_suffix(".mount")?.rsplit_once('-')?;
    let revision = revision.strip_prefix('x').unwrap_or(revision).parse().ok()?;
    Some((name.replace("\\x2d", "-"), revision))
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Key {
    pub name: String,
    pub user: bool,
}

#[derive(Debug, Clone, Default)]
struct Failures {
    name: String,
    before: bool,
    first: Option<u64>,
    last: u64,
}

pub(crate) fn key(e: &Entry) -> Option<(Key, String)> {
    let (name, user) = match (e.get("UNIT"), e.get("USER_UNIT")) {
        (Some(name), _) => (name, false),
        (_, Some(name)) => (name, true),
        _ => return None,
    };
    // made for one run and never seen again
    if name.ends_with(".scope") || name.starts_with("run-") || name.starts_with("systemd-coredump@") {
        return None;
    }
    let steady = match name.split_once('@') {
        Some((template, instance)) => {
            let id = instance.rsplit_once('.').map_or(instance, |(id, _)| id);
            let random = id.len() >= 8 && id.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-');
            if random {
                format!("{template}@")
            } else {
                name.to_owned()
            }
        }
        None => name.to_owned(),
    };
    Some((Key { name: steady, user }, name.to_owned()))
}

fn tally(units: &mut BTreeMap<Key, Failures>, e: &Entry, range: Range) {
    let Some((key, name)) = key(e) else { return };
    let unit = units.entry(key).or_default();
    if e.t_us >= unit.last {
        (unit.last, unit.name) = (e.t_us, name);
    }
    if range.holds(e.t_us) {
        unit.first = Some(unit.first.map_or(e.t_us, |f| f.min(e.t_us)));
    } else {
        unit.before = true;
    }
}

fn judge(
    units: &BTreeMap<Key, Failures>,
    mut started: impl FnMut(&Key, u64) -> anyhow::Result<Option<u64>>,
) -> anyhow::Result<Vec<Change>> {
    let mut out = Vec::new();
    for (key, unit) in units {
        let mut found = |kind, us| {
            let change = Change::new(When::at(us), kind, &unit.name, Source::Journal);
            out.push(change.touching(Thing::Unit {
                name: unit.name.clone(),
                user: key.user,
            }));
        };
        if let Some(first) = unit.first.filter(|_| !unit.before) {
            found(Kind::BeganFailing, first);
        }
        if let Some(us) = started(key, unit.last)? {
            found(Kind::StoppedFailing, us);
        }
    }
    Ok(out)
}

fn failing(range: Range, stop: &Stop) -> anyhow::Result<(Vec<Change>, Vec<String>)> {
    // SAFETY: geteuid has no preconditions and cannot fail.
    let me = unsafe { libc::geteuid() };
    let mut journal = open_journal()?;
    journal.set_filter(&Filter::default().any([("MESSAGE_ID", ids::UNIT_FAILURE), ("MESSAGE_ID", START_FAILED)]))?;
    journal.seek(Seek::Realtime(range.to.saturating_add(1)))?;
    let since = range.from.saturating_sub(LOOK_BACK_US);
    let mut units = BTreeMap::new();
    let mut notes = Vec::new();
    let mut read = 0;
    while let Some(e) = journal.previous(Fields::Only(FIELDS))? {
        if e.t_us < since {
            break;
        }
        if trusted_manager_entry(&e, me) && e.t_us <= range.to {
            tally(&mut units, &e, range);
        }
        read += 1;
        if read == MAX_FAILURES || stop.now() {
            notes.push("There were too many failures to read them all, so some may have begun earlier".into());
            break;
        }
    }
    if units.len() > MAX_UNITS {
        notes.push(format!(
            "Only {MAX_UNITS} of {} failing units were looked at",
            units.len()
        ));
        let mut last: Vec<u64> = units.values().map(|u| u.last).collect();
        last.sort();
        let from = last[last.len() - MAX_UNITS];
        units.retain(|_, u| u.last >= from);
    }
    let mut late = false;
    let found = judge(&units, |key, after| {
        if stop.now() {
            late = true;
            return Ok(None);
        }
        next_start(&mut journal, key, after, range, me)
    })?;
    if late {
        notes.push("There was no time to see whether every unit works again".into());
    }
    Ok((found, notes))
}

fn next_start(journal: &mut Journal, key: &Key, after: u64, range: Range, me: u32) -> anyhow::Result<Option<u64>> {
    // the next run of such a unit has another name
    if key.name.ends_with('@') {
        return Ok(None);
    }
    let field = if key.user { "USER_UNIT" } else { "UNIT" };
    journal.set_filter(
        &Filter::default()
            .any([(field, key.name.as_str())])
            .any([("MESSAGE_ID", STARTED)]),
    )?;
    journal.seek(Seek::Realtime(after + 1))?;
    while let Some(e) = journal.next(Fields::Only(FIELDS))? {
        if e.t_us > range.to {
            break;
        }
        if e.t_us >= range.from && trusted_manager_entry(&e, me) && e.get("JOB_RESULT").is_none_or(|r| r == "done") {
            return Ok(Some(e.t_us));
        }
    }
    Ok(None)
}

#[cfg(test)]
mod tests;
