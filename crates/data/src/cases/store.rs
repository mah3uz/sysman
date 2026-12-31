use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{ErrorKind, Read};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use super::{COUNT_MAX, Case, FILE_MAX, VERSION};
use crate::draft;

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

/// A file that is there and is left as it is, since this version cannot read all of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Broken {
    pub id: String,
    pub path: PathBuf,
    pub why: String,
}

#[derive(Debug, Default)]
pub struct All {
    /// The newest first.
    pub cases: Vec<Case>,
    pub broken: Vec<Broken>,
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
    let cannot = |why: String| format!("{} cannot be read: {why}", path.display());
    let mut bytes = Vec::new();
    File::open(path)
        .and_then(|f| f.take(FILE_MAX as u64 + 1).read_to_end(&mut bytes))
        .map_err(|e| match e.kind() {
            ErrorKind::NotFound => format!("There is no case {id}."),
            _ => cannot(e.to_string()),
        })?;
    if bytes.len() > FILE_MAX {
        return Err(cannot("it is larger than a case may be".into()));
    }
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

pub fn list() -> Result<All, String> {
    let dir = path();
    let mut all = All::default();
    for n in numbers(&dir)?.into_iter().rev() {
        let id = format!("c{n}");
        let path = file(&dir, &id)?;
        match load(&path, &id) {
            Ok(case) => all.cases.push(case),
            Err(why) => all.broken.push(Broken { id, path, why }),
        }
    }
    Ok(all)
}

fn not_saved(e: &std::io::Error) -> String {
    format!("The case could not be saved: {}", draft::why(e))
}

/// Held over every read that a write depends on, by the app and the terminal alike.
fn locked(dir: &Path) -> Result<File, String> {
    DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
        .and_then(|()| fs::set_permissions(dir, fs::Permissions::from_mode(0o700)))
        .and_then(|()| {
            let lock = OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(false)
                .mode(0o600)
                .open(dir.join(".lock"))?;
            lock.lock()?;
            Ok(lock)
        })
        .map_err(|e| not_saved(&e))
}

fn put(dir: &Path, case: &mut Case) -> Result<(), String> {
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
    draft::write(&file(dir, &case.id)?, &text).map_err(|e| not_saved(&e))
}

/// Gives the case the next id, which no case had before, and writes it.
pub fn add(mut case: Case) -> Result<Case, String> {
    let dir = path();
    let _turn = locked(&dir)?;
    let taken = numbers(&dir)?;
    if taken.len() >= COUNT_MAX {
        return Err("There are 1,000 cases already. Remove some first.".into());
    }
    let next = dir.join("next");
    let counted = fs::read_to_string(&next).ok().and_then(|n| n.trim().parse().ok());
    let n: u32 = counted
        .unwrap_or(1)
        .max(taken.last().map_or(1, |n| n.saturating_add(1)));
    draft::write(&next, &n.saturating_add(1).to_string()).map_err(|e| not_saved(&e))?;
    case.id = format!("c{n}");
    case.revision = 0;
    put(&dir, &mut case)?;
    Ok(case)
}

/// Writes a case that was read before, unless someone else wrote it since.
pub fn save(case: &mut Case) -> Result<(), String> {
    let dir = path();
    let _turn = locked(&dir)?;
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
    let _turn = locked(&dir)?;
    let mut case = load(&file(&dir, id)?, id)?;
    f(&mut case);
    put(&dir, &mut case)?;
    Ok(case)
}

/// Also one that cannot be read: it is asked for by name.
pub fn remove(id: &str) -> Result<(), String> {
    let dir = path();
    let path = file(&dir, id)?;
    if !path.exists() {
        return Err(format!("There is no case {id}."));
    }
    let _turn = locked(&dir)?;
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
    let _turn = locked(&dir)?;
    let mut removed = 0;
    for case in list()?.cases {
        if case.closed_us.is_some_and(|t| t < t_us) {
            fs::remove_file(file(&dir, &case.id)?).map_err(|e| draft::why(&e))?;
            removed += 1;
        }
    }
    Ok(removed)
}
