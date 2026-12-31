use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use serde::{Deserialize, Serialize};

use super::draft;

pub const TEXT_MAX: usize = 1000;
pub const NOTE_MAX: usize = 500;
pub const COUNT_MAX: usize = 1000;

/// An entry worth finding again, with its text, since the journal drops entries as it fills up.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Bookmark {
    pub t_us: u64,
    /// Of the source and the text, in hexadecimal; empty for a package.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub hash: String,
    pub source: String,
    pub priority: u8,
    pub text: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub note: String,
    /// The log file it was read from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<PathBuf>,
}

pub type Key = (u64, u64);

impl Bookmark {
    pub fn key(&self) -> Key {
        (self.t_us, u64::from_str_radix(&self.hash, 16).unwrap_or(0))
    }

    pub fn in_journal(&self) -> bool {
        self.file.is_none() && !self.hash.is_empty()
    }
}

// Unknown fields are refused, so a file of a newer version is not written back without what this one cannot read.
#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Stored {
    #[serde(default)]
    bookmark: Vec<Bookmark>,
}

#[cfg(any(test, feature = "test-support"))]
thread_local! {
    pub static INSTEAD: std::cell::RefCell<PathBuf> = std::cell::RefCell::new("/dev/null/bookmarks.toml".into());
}

pub fn path() -> PathBuf {
    #[cfg(any(test, feature = "test-support"))]
    return INSTEAD.with(|p| p.borrow().clone());
    #[cfg(not(any(test, feature = "test-support")))]
    super::prefs::config_dir().join("bookmarks.toml")
}

/// In order of time.
pub fn read(path: &Path) -> Result<Vec<Bookmark>, String> {
    let cannot = |why: String| format!("{} cannot be read: {why}", path.display());
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => return Ok(vec![]),
        Err(e) => return Err(cannot(e.to_string())),
    };
    let stored: Stored = toml::from_str(&text).map_err(|e| {
        let line = e.span().map(|s| text[..s.start].matches('\n').count() + 1);
        let line = line.map(|n| format!("line {n}: ")).unwrap_or_default();
        cannot(format!("{line}{}", e.message()))
    })?;
    let mut all = stored.bookmark;
    all.sort_by_key(Bookmark::key);
    Ok(all)
}

/// Reads the file, changes it and writes it back whole. One that cannot be read is left as it is.
pub fn change(path: &Path, f: impl FnOnce(&mut Vec<Bookmark>) -> Result<(), String>) -> Result<Vec<Bookmark>, String> {
    static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());
    let _turn = ONE_AT_A_TIME.lock().unwrap_or_else(PoisonError::into_inner);
    let mut all = read(path)?;
    f(&mut all)?;
    all.sort_by_key(Bookmark::key);
    let stored = Stored { bookmark: all };
    let text = toml::to_string(&stored).map_err(|e| e.to_string())?;
    draft::write(path, &text).map_err(|e| format!("The bookmarks could not be saved: {}", draft::why(&e)))?;
    Ok(stored.bookmark)
}

/// One that is there already keeps its note.
pub fn add(all: &mut Vec<Bookmark>, new: Vec<Bookmark>) -> Result<(), String> {
    for mut b in new {
        if all.iter().any(|a| a.key() == b.key()) {
            continue;
        }
        if all.len() >= COUNT_MAX {
            return Err(format!(
                "There are {COUNT_MAX} bookmarks already. Save them as a timeline and remove some first."
            ));
        }
        b.text = cut(&b.text, TEXT_MAX);
        all.push(b);
    }
    Ok(())
}

pub fn set_note(all: &mut [Bookmark], key: Key, note: &str) {
    if let Some(b) = all.iter_mut().find(|b| b.key() == key) {
        b.note = cut(note.trim(), NOTE_MAX);
    }
}

fn cut(text: &str, max: usize) -> String {
    match text.char_indices().nth(max) {
        Some((at, _)) => format!("{}…", &text[..at]),
        None => text.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    fn mark(t_us: u64, text: &str) -> Bookmark {
        Bookmark {
            t_us,
            hash: format!("{:x}", u64::MAX - t_us),
            source: "web".into(),
            priority: 3,
            text: text.into(),
            note: String::new(),
            file: None,
        }
    }

    #[test]
    fn bookmarks_come_back_in_order_of_time_with_their_notes_and_for_their_owner_alone() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sysman/bookmarks.toml");
        change(&path, |all| {
            add(all, vec![mark(20, "second\n\"quoted\""), mark(10, "first")])
        })
        .unwrap();
        change(&path, |all| {
            set_note(all, mark(20, "").key(), " the start of it ");
            Ok(())
        })
        .unwrap();
        change(&path, |all| add(all, vec![mark(20, "again")])).unwrap();
        let all = read(&path).unwrap();
        assert_eq!(all.iter().map(|b| b.t_us).collect::<Vec<_>>(), [10, 20]);
        assert_eq!(
            (all[1].text.as_str(), all[1].note.as_str()),
            ("second\n\"quoted\"", "the start of it")
        );
        assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
    }

    #[test]
    fn a_file_that_cannot_be_read_is_never_written_over() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("bookmarks.toml");
        for text in [
            "[[bookmark]]\nt_us = oops",
            "[[bookmark]]\nt_us = 1\nsource = \"a\"\npriority = 3\ntext = \"b\"\ncolour = \"red\"",
        ] {
            fs::write(&path, text).unwrap();
            let e = change(&path, |all| add(all, vec![mark(1, "x")])).unwrap_err();
            assert!(e.contains("cannot be read: line "), "{e}");
            assert_eq!(fs::read_to_string(&path).unwrap(), text);
        }
    }

    #[test]
    fn what_is_kept_stays_small() {
        let mut all = vec![];
        add(&mut all, vec![mark(1, &"é".repeat(5000))]).unwrap();
        assert_eq!(all[0].text.chars().count(), TEXT_MAX + 1);
        set_note(&mut all, mark(1, "").key(), &"n".repeat(5000));
        assert_eq!(all[0].note.chars().count(), NOTE_MAX + 1);
        let many = (2..5000).map(|i| mark(i, "x")).collect();
        assert!(add(&mut all, many).unwrap_err().contains("already"));
        assert_eq!(all.len(), COUNT_MAX);
    }

    #[test]
    fn a_disk_that_takes_nothing_is_said_and_loses_nothing() {
        let e = change(Path::new("/dev/null/bookmarks.toml"), |all| {
            add(all, vec![mark(1, "x")])
        })
        .unwrap_err();
        assert!(e.starts_with("The bookmarks could not be saved: "), "{e}");
    }
}
