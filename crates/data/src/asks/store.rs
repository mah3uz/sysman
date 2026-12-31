use std::collections::HashSet;
use std::fs::{self, File};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use serde::Deserialize;
use serde::de::DeserializeOwned;

use super::{
    ALL_MAX, COUNT_MAX, DAYS_MAX, FILE_MAX, Revision, Saved, Talk, VERSION, began, hidden, on, plain, title_of,
};
use crate::draft;
use crate::folder::{self, Broken, cannot};
use crate::logs::now_us;

const WHAT: &str = "conversation";
const DAY_US: u64 = 86_400_000_000;
// The start of 2020. A clock that says less was not set.
const CLOCK_SET_US: u64 = 1_577_836_800_000_000;

#[cfg(any(test, feature = "test-support"))]
thread_local! {
    pub static INSTEAD: std::cell::RefCell<PathBuf> = std::cell::RefCell::new("/dev/null/asks".into());
}

pub fn path() -> PathBuf {
    #[cfg(any(test, feature = "test-support"))]
    return INSTEAD.with(|p| p.borrow().clone());
    #[cfg(not(any(test, feature = "test-support")))]
    sysman_config::data_dir().join("asks")
}

/// As much of a talk as a list shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Head {
    pub id: String,
    pub title: String,
    pub started_us: u64,
    pub last_us: u64,
    pub asks: usize,
}

#[derive(Debug, Default)]
pub struct All {
    /// The one with the newest question or line first.
    pub talks: Vec<Head>,
    pub broken: Vec<Broken>,
}

#[derive(Deserialize)]
struct Version {
    version: u32,
}

#[derive(Deserialize)]
struct Short {
    name: Option<String>,
    started_us: u64,
    last_us: u64,
    asks: Vec<Said>,
}

#[derive(Deserialize)]
struct Said {
    #[serde(default)]
    said: String,
}

fn file(dir: &Path, id: &str) -> Result<PathBuf, String> {
    began(id).ok_or_else(|| format!("{id:?} is not the id of a conversation."))?;
    Ok(dir.join(format!("{id}.json")))
}

fn ids(dir: &Path) -> Result<Vec<String>, String> {
    let cannot = |e: std::io::Error| cannot(dir, &e.to_string());
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => return Ok(vec![]),
        Err(e) => return Err(cannot(e)),
    };
    let mut all = Vec::new();
    for entry in entries {
        let name = entry.map_err(cannot)?.file_name();
        let id = name.to_str().and_then(|n| n.strip_suffix(".json"));
        all.extend(id.filter(|id| began(id).is_some()).map(str::to_owned));
    }
    Ok(all)
}

fn is_there(path: &Path) -> bool {
    !path.symlink_metadata().is_err_and(|e| e.kind() == ErrorKind::NotFound)
}

fn parsed<T: DeserializeOwned>(path: &Path, id: &str) -> Result<T, String> {
    let bytes = folder::bytes_of(path, WHAT, id, FILE_MAX)?;
    let why = |e: serde_json::Error| cannot(path, &e.to_string());
    if serde_json::from_slice::<Version>(&bytes).map_err(why)?.version > VERSION {
        return Err(cannot(path, "a newer sysman wrote it"));
    }
    serde_json::from_slice(&bytes).map_err(why)
}

fn load(path: &Path, id: &str) -> Result<Talk, String> {
    let mut talk: Talk = parsed(path, id)?;
    talk.id = id.into();
    talk.each_text(&mut |text| *text = plain(text));
    Ok(talk)
}

pub fn read(id: &str) -> Result<Talk, String> {
    load(&file(&path(), id)?, id)
}

fn head(path: &Path, id: &str) -> Result<Head, String> {
    let short: Short = parsed(path, id)?;
    let first = short.asks.first().map(|a| &a.said);
    Ok(Head {
        id: id.into(),
        title: short.name.as_ref().or(first).map_or_else(String::new, |t| title_of(t)),
        started_us: short.started_us,
        last_us: short.last_us,
        asks: short.asks.len(),
    })
}

/// Quick also where the talks are long. One in it may still turn out damaged once all of it is read.
pub fn list() -> Result<All, String> {
    let dir = path();
    let mut all = All::default();
    for id in ids(&dir)? {
        let path = file(&dir, &id)?;
        match head(&path, &id) {
            Ok(head) => all.talks.push(head),
            // removed since the folder was read
            Err(_) if !is_there(&path) => {}
            Err(why) => all.broken.push(Broken { id, path, why }),
        }
    }
    all.talks.sort_by(|a, b| (b.last_us, &b.id).cmp(&(a.last_us, &a.id)));
    all.broken.sort_by(|a, b| b.id.cmp(&a.id));
    Ok(all)
}

/// The ids of the talks with every one of the words, in the order of the list. What was found by then once cancelled.
pub fn search(words: &str, cancel: &AtomicBool) -> Result<Vec<String>, String> {
    let words = words.to_lowercase();
    let dir = path();
    let mut found = Vec::new();
    for id in ids(&dir)? {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        let Ok(mut talk) = load(&file(&dir, &id)?, &id) else {
            continue;
        };
        let mut missing: Vec<&str> = words.split_whitespace().collect();
        talk.each_text(&mut |text| {
            if !missing.is_empty() {
                let text = text.to_lowercase();
                missing.retain(|word| !text.contains(word));
            }
        });
        if missing.is_empty() {
            found.push((talk.last_us, id));
        }
    }
    found.sort_by(|a, b| b.cmp(a));
    Ok(found.into_iter().map(|(_, id)| id).collect())
}

/// What a crash left half-written goes too: nobody else writes here now.
fn locked(dir: &Path) -> Result<File, String> {
    let turn = folder::locked(dir, WHAT)?;
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
        if entry.file_name().to_str().is_some_and(draft::is_left) {
            fs::remove_file(entry.path()).ok();
        }
    }
    Ok(turn)
}

fn write(path: &Path, talk: &Talk) -> Result<(), String> {
    let text = serde_json::to_string(talk).map_err(|e| e.to_string())?;
    folder::write(path, WHAT, &text)
}

/// Writes the whole talk in place of what was saved of it. Copies are to be saved in the order they were made.
pub fn save(talk: &Talk) -> Result<Saved, String> {
    save_at(talk, now_us(), on)
}

pub(super) fn save_at(talk: &Talk, now_us: u64, on: impl Fn() -> bool) -> Result<Saved, String> {
    if !on() {
        return Ok(Saved::Off);
    }
    let dir = path();
    let path = file(&dir, &talk.id)?;
    let _turn = locked(&dir)?;
    // it may have been turned off and cleared during the wait
    if !on() {
        return Ok(Saved::Off);
    }
    let revision = talk.revision.get();
    let mut next = talk.clone();
    next.name = None;
    let mut there = HashSet::new();
    match (revision, is_there(&path)) {
        (0, false) => {}
        (0, true) => {
            return Err(format!(
                "There is a conversation {} already. Nothing was written.",
                talk.id
            ));
        }
        (_, false) => return Ok(Saved::Gone),
        (_, true) => {
            let mut before = load(&path, &talk.id)?;
            if before.revision.get() != revision {
                return Ok(Saved::Changed);
            }
            next.name = before.name.clone();
            next.last_us = before.last_us;
            next.cut |= before.cut;
            before.each_text(&mut |text| {
                there.insert(std::mem::take(text));
            });
        }
    }
    next.version = VERSION;
    next.revision = Revision::from(revision + 1);
    next.last_us = next.last_us();
    next.hide(&there);
    next.fit();
    write(&path, &next)?;
    talk.revision.0.store(revision + 1, Ordering::Relaxed);
    // it is saved; what could not be tidied is tried again
    trim(&dir, Some(&talk.id), now_us).ok();
    Ok(Saved::Kept)
}

/// Gives the talk a title of the user's own. An empty one goes back to the first question.
pub fn rename(id: &str, title: &str) -> Result<(), String> {
    let dir = path();
    let path = file(&dir, id)?;
    if !is_there(&path) {
        return Err(format!("There is no conversation {id}."));
    }
    let _turn = locked(&dir)?;
    let mut talk = load(&path, id)?;
    talk.name = Some(title_of(&hidden(title))).filter(|t| !t.is_empty());
    write(&path, &talk)
}

/// Removes what is too old or too much. For the start of the app; a save does the same.
pub fn tidy(now_us: u64) -> Result<usize, String> {
    let dir = path();
    if !dir.is_dir() {
        return Ok(0);
    }
    let _turn = locked(&dir)?;
    trim(&dir, None, now_us)
}

/// A time after now is as good as now. Files that cannot be read stay and do not count.
fn trim(dir: &Path, saved: Option<&str>, now_us: u64) -> Result<usize, String> {
    let old = now_us.saturating_sub(DAYS_MAX * DAY_US);
    let mut all = Vec::new();
    for id in ids(dir)? {
        let path = file(dir, &id)?;
        let size = path.symlink_metadata().map_or(0, |m| m.len());
        all.push((id, path, size));
    }
    let too_much = |count: usize, bytes: u64| count > COUNT_MAX || bytes > ALL_MAX;
    // a talk that began a short while ago is not old, which saves reading it
    if saved.is_some() && !too_much(all.len(), all.iter().map(|(_, _, size)| size).sum()) {
        all.retain(|(id, ..)| began(id).is_some_and(|at| at < old));
    }
    let mut all: Vec<_> = all
        .into_iter()
        .filter_map(|(id, path, size)| Some((head(&path, &id).ok()?.last_us, id, path, size)))
        .collect();
    all.sort();
    let mut count = all.len();
    let mut bytes: u64 = all.iter().map(|(.., size)| size).sum();
    let mut removed = 0;
    for (last_us, id, path, size) in all {
        let is_old = (CLOCK_SET_US..old).contains(&last_us);
        if saved == Some(&*id) || !(is_old || too_much(count, bytes)) {
            continue;
        }
        fs::remove_file(&path).map_err(|e| not_removed(&id, &e))?;
        removed += 1;
        count -= 1;
        bytes -= size;
    }
    Ok(removed)
}

fn not_removed(id: &str, e: &std::io::Error) -> String {
    format!("The conversation {id} could not be removed: {}", draft::why(e))
}

/// Also one that cannot be read: it is asked for by name.
pub fn remove(id: &str) -> Result<(), String> {
    let dir = path();
    let path = file(&dir, id)?;
    if !is_there(&path) {
        return Err(format!("There is no conversation {id}."));
    }
    let _turn = locked(&dir)?;
    fs::remove_file(path).map_err(|e| not_removed(id, &e))
}

/// Also those that cannot be read. One that stays does not keep the others.
pub fn remove_all() -> Result<usize, String> {
    let dir = path();
    if !dir.is_dir() {
        return Ok(0);
    }
    let _turn = locked(&dir)?;
    let mut removed = 0;
    let mut why = None;
    for id in ids(&dir)? {
        match fs::remove_file(file(&dir, &id)?) {
            Ok(()) => removed += 1,
            Err(e) => why = Some(not_removed(&id, &e)),
        }
    }
    why.map_or(Ok(removed), Err)
}

/// How many talks there are and the bytes they take, also of those that cannot be read.
pub fn count_and_size() -> (usize, u64) {
    let dir = path();
    let all = ids(&dir).unwrap_or_default();
    let sizes = all.iter().filter_map(|id| file(&dir, id).ok()?.symlink_metadata().ok());
    sizes.fold((0, 0), |(count, bytes), m| (count + 1, bytes + m.len()))
}
