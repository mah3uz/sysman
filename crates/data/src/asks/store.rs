use std::collections::HashSet;
use std::fs::{self, File};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, UNIX_EPOCH};

use serde::de::{DeserializeOwned, IgnoredAny};
use serde::{Deserialize, Serialize};

use super::{
    ALL_MAX, By, COUNT_MAX, DAYS_MAX, FILE_MAX, Revision, Saved, Stand, Talk, VERSION, began, known, on, plain,
    title_of, without_secrets,
};
use crate::draft;
use crate::folder::{self, Broken, cannot};
use crate::logs::now_us;

const WHAT: &str = "conversation";
const NOTE: &str = ".tidied";
const NOTE_MAX: usize = 1000;
const HOUR_US: u64 = 3_600_000_000;
const DAY_US: u64 = 24 * HOUR_US;
// More than this since the last look may be a wrong clock.
const JUMP_US: u64 = 2 * DAY_US;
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
    /// Stands above the others, and does not go by its age.
    pub pinned: bool,
    /// The last one that was asked.
    pub assistant: Option<String>,
    pub stand: Stand,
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
    #[serde(default)]
    pinned: bool,
    started_us: u64,
    last_us: u64,
    asks: Vec<Said>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Said {
    said: String,
    title: Option<IgnoredAny>,
    parts: Vec<IgnoredAny>,
    talk: Vec<Told>,
    assistant: Option<String>,
    unfinished: Option<bool>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Told {
    #[serde(deserialize_with = "known")]
    by: By,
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
        pinned: short.pinned,
        assistant: short.asks.iter().rev().find_map(|a| a.assistant.as_deref()).map(plain),
        stand: short.asks.last().map_or(Stand::Stopped, |a| {
            let answered = a.title.is_some() || !a.parts.is_empty();
            Stand::of(a.unfinished, answered, a.talk.last().map(|l| l.by))
        }),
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
            next.pinned = before.pinned;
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
    change(id, |talk| {
        talk.name = Some(title_of(&without_secrets(title))).filter(|t| !t.is_empty());
    })
}

pub fn pin(id: &str, pinned: bool) -> Result<(), String> {
    change(id, |talk| talk.pinned = pinned)
}

fn change(id: &str, change: impl FnOnce(&mut Talk)) -> Result<(), String> {
    let dir = path();
    let path = file(&dir, id)?;
    if !is_there(&path) {
        return Err(format!("There is no conversation {id}."));
    }
    let _turn = locked(&dir)?;
    let mut talk = load(&path, id)?;
    change(&mut talk);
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

#[derive(Default, Deserialize, Serialize)]
struct Note {
    /// When it was tidied last.
    last_us: Option<u64>,
    /// Where the clock jumped to since then.
    jumped_us: Option<u64>,
}

/// Whether so much time has really passed. A clock that jumped is believed once it goes on from there on another day.
fn is_right(dir: &Path, now_us: u64) -> bool {
    if now_us < CLOCK_SET_US {
        return false;
    }
    let path = dir.join(NOTE);
    let bytes = folder::bytes_of(&path, WHAT, NOTE, NOTE_MAX).ok();
    let before: Note = bytes
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default();
    let near = before.last_us.is_some_and(|at| now_us < at.saturating_add(JUMP_US));
    let jumped = before.jumped_us.filter(|at| *at <= now_us);
    let is_right = near || jumped.is_some_and(|at| (DAY_US..=DAYS_MAX * DAY_US).contains(&(now_us - at)));
    let next = match is_right {
        true => Note {
            last_us: Some(now_us),
            jumped_us: None,
        },
        false => Note {
            last_us: before.last_us,
            jumped_us: jumped.filter(|at| now_us - at < DAY_US).or(Some(now_us)),
        },
    };
    let moved = |a: Option<u64>, b: Option<u64>| a.unwrap_or(0).abs_diff(b.unwrap_or(0)) >= HOUR_US;
    if (moved(before.last_us, next.last_us) || moved(before.jumped_us, next.jumped_us))
        && let Ok(text) = serde_json::to_string(&next)
    {
        folder::write(&path, WHAT, &text).ok();
    }
    is_right
}

/// Nobody can read it, also no newer sysman.
fn is_damaged(path: &Path, id: &str) -> bool {
    let bytes = folder::bytes_of(path, WHAT, id, FILE_MAX);
    bytes.is_ok_and(|bytes| !serde_json::from_slice::<Version>(&bytes).is_ok_and(|v| v.version > VERSION))
}

/// Where a wrong clock wrote `last_us`, the later of its start and the file's own time, which is made now if that is wrong too.
fn used_us(path: &Path, id: &str, last_us: u64, now_us: u64, is_right: bool) -> u64 {
    let real = |at: &u64| (CLOCK_SET_US..=now_us.saturating_add(DAY_US)).contains(at);
    if real(&last_us) {
        return last_us;
    }
    let written = path.symlink_metadata().and_then(|m| m.modified()).ok();
    let written = written.and_then(|at| at.duration_since(UNIX_EPOCH).ok());
    let written = written.map(|at| at.as_micros() as u64);
    if let Some(at) = began(id).into_iter().chain(written).filter(real).max() {
        return at.min(now_us);
    }
    if is_right && let Ok(file) = folder::open(path, File::options().write(true)) {
        file.set_modified(UNIX_EPOCH + Duration::from_micros(now_us)).ok();
    }
    now_us
}

/// Files that cannot be read do not count. They stay, but for those that are damaged and old.
fn trim(dir: &Path, saved: Option<&str>, now_us: u64) -> Result<usize, String> {
    let is_right = is_right(dir, now_us);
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
        all.retain(|(id, ..)| is_right && began(id).is_some_and(|at| at < old));
    }
    let mut removed = 0;
    let mut whole = Vec::new();
    for (id, path, size) in all {
        match head(&path, &id) {
            Ok(head) => {
                let used = used_us(&path, &id, head.last_us, now_us, is_right);
                whole.push((head.pinned, used, head.last_us, id, path, size));
            }
            Err(_) if is_right && is_damaged(&path, &id) => {
                if used_us(&path, &id, began(&id).unwrap_or_default(), now_us, is_right) < old {
                    fs::remove_file(&path).map_err(|e| not_removed(&id, &e))?;
                    removed += 1;
                }
            }
            Err(_) => {}
        }
    }
    whole.sort();
    let mut count = whole.len();
    let mut bytes: u64 = whole.iter().map(|(.., size)| size).sum();
    for (pinned, used, _, id, path, size) in whole {
        let is_old = is_right && used < old && !pinned;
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

/// Also one that cannot be read: it is asked for by name. One that is gone already is removed.
pub fn remove(id: &str) -> Result<(), String> {
    let dir = path();
    let path = file(&dir, id)?;
    if !is_there(&path) {
        return Ok(());
    }
    let _turn = locked(&dir)?;
    match fs::remove_file(path) {
        Err(e) if e.kind() != ErrorKind::NotFound => Err(not_removed(id, &e)),
        _ => Ok(()),
    }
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
