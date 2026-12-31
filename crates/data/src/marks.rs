use std::cell::RefCell;
use std::fs::{self, File, OpenOptions};
use std::io::{self, ErrorKind, Read, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use jiff::{Timestamp, tz::TimeZone};
use serde::{Deserialize, Serialize};
use sysman_config::edit::Stamp;

use crate::text::Text;

pub const WORDS_MAX: usize = 200;
const KEPT: usize = 50;
/// Well above what `KEPT` marks can take, so a file of another making is not read whole.
const FILE_MAX: u64 = 256 * 1024;

/// A moment the user wanted to remember, in Unix seconds.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Mark {
    pub t: i64,
    #[serde(default)]
    pub words: String,
}

#[cfg(any(test, feature = "test-support"))]
thread_local! {
    pub static INSTEAD: RefCell<PathBuf> = RefCell::new("/dev/null/marks.json".into());
}

pub fn path() -> PathBuf {
    #[cfg(any(test, feature = "test-support"))]
    return INSTEAD.with(|p| p.borrow().clone());
    #[cfg(not(any(test, feature = "test-support")))]
    sysman_config::data_dir().join("marks.json")
}

pub fn words(text: &str) -> String {
    let text = Text::from(text.replace(['\n', '\r', '\t'], " "));
    let plain = text.as_str().chars().filter(|c| !c.is_control());
    plain.take(WORDS_MAX).collect::<String>().trim_end().to_owned()
}

pub fn clock(t: i64, pattern: &str) -> String {
    let at = Timestamp::from_second(t).unwrap_or_default();
    at.to_zoned(TimeZone::system()).strftime(pattern).to_string()
}

fn load(path: &Path) -> io::Result<Vec<Mark>> {
    let mut bytes = Vec::new();
    match File::open(path) {
        Ok(file) => file.take(FILE_MAX).read_to_end(&mut bytes)?,
        Err(e) if e.kind() == ErrorKind::NotFound => 0,
        Err(e) => return Err(e),
    };
    // one damaged mark does not take the others with it
    let stored: Vec<serde_json::Value> = serde_json::from_slice(&bytes).unwrap_or_default();
    let mut all: Vec<Mark> = stored
        .into_iter()
        .filter_map(|v| serde_json::from_value(v).ok())
        .map(|m: Mark| Mark {
            words: words(&m.words),
            ..m
        })
        .collect();
    tidy(&mut all);
    Ok(all)
}

fn tidy(all: &mut Vec<Mark>) {
    all.sort_by_key(|m| m.t);
    all.drain(..all.len().saturating_sub(KEPT));
}

/// The oldest first.
pub fn read(path: &Path) -> Vec<Mark> {
    load(path).unwrap_or_default()
}

fn change(path: &Path, with: impl FnOnce(&mut Vec<Mark>)) -> io::Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let owner_only = || {
        let mut open = OpenOptions::new();
        open.write(true).create(true).mode(0o600);
        open
    };
    // held over the read and the write, so that of two calls at once neither is lost
    let lock = owner_only().truncate(false).open(path.with_extension("lock"))?;
    lock.lock()?;
    let mut all = load(path)?;
    with(&mut all);
    tidy(&mut all);
    let new = path.with_extension("tmp");
    let mut file = owner_only().truncate(true).open(&new)?;
    file.set_permissions(fs::Permissions::from_mode(0o600))?;
    file.write_all(&serde_json::to_vec(&all)?)?;
    fs::rename(&new, path)
}

pub fn add(path: &Path, t: i64, text: &str) -> io::Result<Mark> {
    let mark = Mark { t, words: words(text) };
    change(path, |all| all.push(mark.clone()))?;
    Ok(mark)
}

pub fn remove(path: &Path, mark: &Mark) -> io::Result<()> {
    change(path, |all| {
        if let Some(at) = all.iter().position(|m| m == mark) {
            all.remove(at);
        }
    })
}

type Cached = (PathBuf, Stamp, Rc<[Mark]>);

/// For drawing: the file is read again only after it changed, by this program or by `sysman mark`.
pub fn shown() -> Rc<[Mark]> {
    thread_local! {
        static CACHE: RefCell<Option<Cached>> = RefCell::default();
    }
    let path = path();
    let stamp = Stamp::of(&path);
    CACHE.with_borrow_mut(|cache| match cache {
        Some((known, at, all)) if *known == path && *at == stamp => all.clone(),
        _ => {
            let all: Rc<[Mark]> = read(&path).into();
            *cache = Some((path, stamp, all.clone()));
            all
        }
    })
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::MetadataExt;
    use std::thread;

    use super::*;

    fn file() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sysman/marks.json");
        (dir, path)
    }

    // a shortcut pressed twice, or a script beside it, must not lose the moment the other kept
    #[test]
    fn marks_made_at_once_are_all_kept_and_only_the_owner_reads_them() {
        let (_dir, path) = file();
        thread::scope(|s| {
            for n in 0..24 {
                let path = &path;
                s.spawn(move || add(path, n, "x").unwrap());
            }
        });
        assert_eq!(read(&path).len(), 24);
        assert_eq!(fs::metadata(&path).unwrap().mode() & 0o777, 0o600);
        (24..80).for_each(|n| drop(add(&path, n, "").unwrap()));
        let all = read(&path);
        assert_eq!((all.len(), all[0].t, all[49].t), (KEPT, 30, 79), "the last are kept");
    }

    // the file is the user's to break, and a broken one must not stop the next mark
    #[test]
    fn a_damaged_file_costs_only_what_is_damaged() {
        let (_dir, path) = file();
        add(&path, 1, "kept").unwrap();
        fs::write(&path, r#"[{"t":1,"words":"kept"}, {"t":"soon"}, 7]"#).unwrap();
        assert_eq!(read(&path).len(), 1);
        fs::write(&path, "[{\"t\":1,").unwrap();
        assert_eq!(read(&path), []);
        add(&path, 2, "after").unwrap();
        assert_eq!(read(&path)[0].words, "after");
    }

    // the words are drawn and printed, so none of them may drive a terminal or reorder the text
    #[test]
    fn words_are_plain_and_short() {
        assert_eq!(words("  it\nfroze\u{1b}[31m \u{202e}now\u{0} "), "it froze now");
        assert_eq!(words(&"é".repeat(999)).chars().count(), WORDS_MAX);
        let (_dir, path) = file();
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, r#"[{"t":1,"words":"a\u0007b"}]"#).unwrap();
        assert_eq!(read(&path)[0].words, "ab", "a file written by hand too");
    }

    #[test]
    fn a_mark_taken_back_leaves_the_others() {
        let (_dir, path) = file();
        let first = add(&path, 5, "one").unwrap();
        add(&path, 5, "two").unwrap();
        remove(&path, &first).unwrap();
        assert_eq!(read(&path).iter().map(|m| &m.words[..]).collect::<Vec<_>>(), ["two"]);
    }
}
