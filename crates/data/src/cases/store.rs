use std::fs::{self, OpenOptions};
use std::io::{ErrorKind, Read};
use std::path::{Path, PathBuf};

use serde::Deserialize;

use super::{ALL_MAX, COUNT_MAX, Case, FILE_MAX, State, TITLE_MAX, VERSION, Watch, clean, not_said, tidy_name};
use crate::draft;
use crate::folder::{self, Broken, cannot, open};

const WHAT: &str = "case";
const ROOM: &str = "Delete closed ones first: Settings, Storage, or sysmanctl case remove.";

#[cfg(any(test, feature = "test-support"))]
thread_local! {
    pub static INSTEAD: std::cell::RefCell<PathBuf> = std::cell::RefCell::new("/dev/null/cases".into());
}

pub fn path() -> PathBuf {
    #[cfg(any(test, feature = "test-support"))]
    return INSTEAD.with(|p| p.borrow().clone());
    #[cfg(not(any(test, feature = "test-support")))]
    sysman_config::data_dir().join("cases")
}

#[derive(Debug)]
pub struct All<T = Case> {
    /// The newest first.
    pub cases: Vec<T>,
    pub broken: Vec<Broken>,
}

/// As much of a case as a list shows.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Head {
    version: u32,
    #[serde(skip)]
    pub id: String,
    pub title: String,
    pub state: State,
    pub opened_us: u64,
    pub by: Option<String>,
    #[serde(default = "not_said")]
    pub closed_by: Option<String>,
    pub watch: Option<Watch>,
}

fn number(id: &str) -> Option<u32> {
    let n: u32 = id.strip_prefix('c')?.parse().ok()?;
    (id == format!("c{n}")).then_some(n)
}

fn file(dir: &Path, id: &str) -> Result<PathBuf, String> {
    number(id).ok_or_else(|| format!("{id:?} is not the id of a case, such as c12."))?;
    Ok(dir.join(format!("{id}.json")))
}

fn numbers(dir: &Path) -> Result<Vec<u32>, String> {
    let cannot = |e: std::io::Error| format!("{} cannot be read: {e}", dir.display());
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => return Ok(vec![]),
        Err(e) => return Err(cannot(e)),
    };
    let mut all = Vec::new();
    for entry in entries {
        let name = entry.map_err(cannot)?.file_name();
        all.extend(name.to_str().and_then(|n| number(n.strip_suffix(".json")?)));
    }
    all.sort_unstable();
    Ok(all)
}

fn load(path: &Path, id: &str) -> Result<Case, String> {
    let bytes = folder::bytes_of(path, WHAT, id, FILE_MAX)?;
    let cannot = |why: String| cannot(path, &why);
    let value: serde_json::Value = serde_json::from_slice(&bytes).map_err(|e| cannot(e.to_string()))?;
    if value["version"].as_u64().is_some_and(|v| v > u64::from(VERSION)) {
        return Err(cannot("a newer sysman wrote it".into()));
    }
    let mut case: Case = serde_json::from_value(value).map_err(|e| cannot(e.to_string()))?;
    case.id = id.into();
    case.tidy();
    Ok(case)
}

pub fn read(id: &str) -> Result<Case, String> {
    load(&file(&path(), id)?, id)
}

fn head(path: &Path, id: &str) -> Result<Head, String> {
    let bytes = folder::bytes_of(path, WHAT, id, FILE_MAX)?;
    let mut head = match serde_json::from_slice::<Head>(&bytes) {
        Ok(head) if head.version <= VERSION => head,
        Ok(_) => return Err(cannot(path, "a newer sysman wrote it")),
        // says why, also of one from a newer sysman
        Err(e) => return Err(load(path, id).err().unwrap_or_else(|| cannot(path, &e.to_string()))),
    };
    head.id = id.into();
    head.title = clean(&head.title, TITLE_MAX);
    tidy_name(&mut head.by);
    tidy_name(&mut head.closed_by);
    Ok(head)
}

/// Reads one after the other, the newest first, and only when it is asked for.
fn each<T>(read: fn(&Path, &str) -> Result<T, String>) -> Result<impl Iterator<Item = Result<T, Broken>>, String> {
    let dir = path();
    let all = numbers(&dir)?.into_iter().rev();
    Ok(all.map(move |n| {
        let id = format!("c{n}");
        let path = dir.join(format!("{id}.json"));
        read(&path, &id).map_err(|why| Broken { id, path, why })
    }))
}

fn all<T>(read: fn(&Path, &str) -> Result<T, String>) -> Result<All<T>, String> {
    let (mut cases, mut broken) = (Vec::new(), Vec::new());
    for one in each(read)? {
        match one {
            Ok(case) => cases.push(case),
            Err(why) => broken.push(why),
        }
    }
    Ok(All { cases, broken })
}

pub fn list() -> Result<All, String> {
    all(load)
}

/// Quick also where the cases are large. A case in it may still turn out damaged once all of it is read.
pub fn heads() -> Result<All<Head>, String> {
    all(head)
}

/// Those that can be read, each in memory only while it is looked at.
pub(super) fn one_by_one() -> Result<impl Iterator<Item = Case>, String> {
    Ok(each(load)?.flatten())
}

/// Bytes that the cases take, without the one of this path.
fn others(dir: &Path, path: &Path) -> Result<u64, String> {
    let all = numbers(dir)?.into_iter().map(|n| dir.join(format!("c{n}.json")));
    let sizes = all.filter(|p| p != path).filter_map(|p| p.symlink_metadata().ok());
    Ok(sizes.map(|m| m.len()).sum())
}

fn put(dir: &Path, case: &mut Case) -> Result<(), String> {
    if let Some(why) = case.too_long() {
        return Err(why);
    }
    case.version = VERSION;
    case.revision += 1;
    case.tidy();
    let text = serde_json::to_string_pretty(case).map_err(|e| e.to_string())?;
    if text.len() > FILE_MAX {
        return Err(format!(
            "Case {} is full (1 MB). Open a new case for what comes next.",
            case.id
        ));
    }
    let path = file(dir, &case.id)?;
    let before = path.symlink_metadata().map_or(0, |m| m.len());
    let after = text.len() as u64;
    if after > before && others(dir, &path)? + after > ALL_MAX {
        return Err(format!(
            "The cases together may take 20 MB, and this would be more. {ROOM}"
        ));
    }
    folder::write(&path, WHAT, &text)
}

/// Gives the case the next id, which no case had before, and writes it.
pub fn add(mut case: Case) -> Result<Case, String> {
    let dir = path();
    let _turn = folder::locked(&dir, WHAT)?;
    let taken = numbers(&dir)?;
    if taken.len() >= COUNT_MAX {
        return Err(format!("There are 1,000 cases already. {ROOM}"));
    }
    let next = dir.join("next");
    let mut counted = String::new();
    // where it cannot be read, the cases that are there still say which numbers are taken
    open(&next, OpenOptions::new().read(true))
        .and_then(|f| f.take(20).read_to_string(&mut counted))
        .ok();
    let counted: u32 = counted.trim().parse().unwrap_or(1);
    let n = taken
        .last()
        .map_or(Some(1), |n| n.checked_add(1))
        .map(|n| n.max(counted));
    let Some((n, after)) = n.and_then(|n| Some((n, n.checked_add(1)?))) else {
        return Err(format!(
            "There is no higher number left for a new case. Remove the case with the highest one, and the file {}.",
            next.display()
        ));
    };
    folder::write(&next, WHAT, &after.to_string())?;
    case.id = format!("c{n}");
    if file(&dir, &case.id)?.symlink_metadata().is_ok() {
        return Err(format!("There is a case {} already. Nothing was written.", case.id));
    }
    case.revision = 0;
    put(&dir, &mut case)?;
    Ok(case)
}

/// Writes a case that was read before, unless someone else wrote it since.
pub fn save(case: &mut Case) -> Result<(), String> {
    let dir = path();
    let _turn = folder::locked(&dir, WHAT)?;
    let now = load(&file(&dir, &case.id)?, &case.id)?;
    if now.revision != case.revision {
        return Err(format!(
            "Case {} was changed by someone else since it was read. Read it again; nothing was written.",
            case.id
        ));
    }
    let mut next = case.clone();
    put(&dir, &mut next)?;
    *case = next;
    Ok(())
}

/// Reads the case, changes it and writes it, with no other writer in between.
pub fn change(id: &str, f: impl FnOnce(&mut Case)) -> Result<Case, String> {
    let dir = path();
    // so that asking for a case that is not there makes no folder
    load(&file(&dir, id)?, id)?;
    let _turn = folder::locked(&dir, WHAT)?;
    let mut case = load(&file(&dir, id)?, id)?;
    f(&mut case);
    put(&dir, &mut case)?;
    Ok(case)
}

/// Also one that cannot be read: it is asked for by name.
pub fn remove(id: &str) -> Result<(), String> {
    let dir = path();
    let path = file(&dir, id)?;
    if path.symlink_metadata().is_err() {
        return Err(format!("There is no case {id}."));
    }
    let _turn = folder::locked(&dir, WHAT)?;
    fs::remove_file(path).map_err(|e| format!("Case {id} could not be removed: {}", draft::why(&e)))
}

/// Bytes that the cases take on disk.
pub fn size() -> u64 {
    let entries = fs::read_dir(path()).into_iter().flatten().flatten();
    entries.filter_map(|e| e.metadata().ok()).map(|m| m.len()).sum()
}

/// Removes the cases closed before then. Open ones and files that cannot be read stay.
pub fn clear_before(t_us: u64) -> Result<usize, String> {
    let dir = path();
    if !dir.is_dir() {
        return Ok(0);
    }
    let _turn = folder::locked(&dir, WHAT)?;
    let mut removed = 0;
    for case in one_by_one()? {
        if case.closed_us.is_some_and(|t| t < t_us) {
            fs::remove_file(file(&dir, &case.id)?).map_err(|e| draft::why(&e))?;
            removed += 1;
        }
    }
    Ok(removed)
}
