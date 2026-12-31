use std::path::{Path, PathBuf};

use rusqlite::{Connection, OpenFlags, OptionalExtension};
use serde::{Deserialize, Serialize};

use super::history::db_path;
use super::prefs::{Prefs, config_dir, prefs};

const KEY: &str = "app.first_look";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Look {
    Offered,
    Done,
}

/// Before any window opens, as those save preferences of their own.
pub fn decide() {
    let data = sysman_config::data_dir();
    let own = ["recent.json", "marks.json", "startup.json"].map(|name| data.join(name));
    let config = [sysman_config::config_path(), config_dir().join("bookmarks.toml")];
    let traces: Vec<PathBuf> = own.into_iter().chain(config).collect();
    if let Ok(mut prefs) = prefs().lock() {
        settle(&mut prefs, &traces, &db_path());
    }
}

fn settle(prefs: &mut Prefs, traces: &[PathBuf], history: &Path) {
    if prefs.get::<Look>(KEY).is_some() {
        return;
    }
    let used = prefs.on_disk() || traces.iter().any(|path| path.exists()) || recorded_before(history);
    prefs.set(KEY, &if used { Look::Done } else { Look::Offered });
}

/// Every start is noted in the history, and without the key `history` until this version. An unreadable one counts.
fn recorded_before(history: &Path) -> bool {
    let older = || {
        let conn = Connection::open_with_flags(history, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        let of_before = "SELECT 1 FROM meta WHERE json_type(data, '$.history') IS NULL LIMIT 1";
        conn.query_row(of_before, [], |_| Ok(())).optional()
    };
    history.exists() && !matches!(older(), Ok(None))
}

/// Never where the answer could not be kept, or it would come back each time.
pub fn offered() -> bool {
    prefs().lock().is_ok_and(|prefs| is_offered(&prefs))
}

fn is_offered(prefs: &Prefs) -> bool {
    prefs.on_disk() && prefs.get(KEY) == Some(Look::Offered)
}

pub fn done() {
    if let Ok(mut prefs) = prefs().lock() {
        prefs.set(KEY, &Look::Done);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn history(path: &Path, starts: &[&str]) {
        let conn = Connection::open(path).unwrap();
        conn.execute_batch(schema::db::SCHEMA).unwrap();
        for (t, data) in starts.iter().enumerate() {
            conn.execute("INSERT INTO meta (t, data) VALUES (?1, ?2)", (t as i64, data))
                .unwrap();
        }
    }

    const NEW: &str = r#"{"type":"meta","schema":3,"history":null}"#;
    const OLD: &str = r#"{"type":"meta","schema":3}"#;

    #[test]
    fn only_who_never_had_an_older_version_is_offered_a_look() {
        // the collector is often started by the package, so a history alone does not mean an old installation
        let at = |starts: Option<&[&str]>, trace: Option<&str>| {
            let dir = tempfile::tempdir().unwrap();
            let db = dir.path().join("history.db");
            if let Some(starts) = starts {
                history(&db, starts);
            }
            if let Some(name) = trace {
                std::fs::write(dir.path().join(name), "").unwrap();
            }
            let traces = ["config.toml", "marks.json"].map(|name| dir.path().join(name));
            let mut prefs = Prefs::load(dir.path().join("ui.toml"));
            settle(&mut prefs, &traces, &db);
            is_offered(&prefs)
        };
        assert!(at(None, None), "nothing is there yet");
        assert!(at(Some(&[NEW, NEW]), None), "a collector of this version was first");
        assert!(at(Some(&[]), None));
        assert!(!at(Some(&[OLD, NEW]), None), "it recorded before the update");
        for trace in ["ui.toml", "config.toml", "marks.json"] {
            assert!(!at(None, Some(trace)), "{trace} is of somebody who used it");
        }
        assert!(!at(None, Some("history.db")), "one that can't be read is no proof");
    }

    #[test]
    fn it_is_asked_for_until_it_was_answered_and_never_again() {
        // the file of preferences is there from the first start on, and must not count as an old one then
        let dir = tempfile::tempdir().unwrap();
        let (path, none) = (dir.path().join("ui.toml"), dir.path().join("history.db"));
        let start = || {
            let mut prefs = Prefs::load(path.clone());
            settle(&mut prefs, &[], &none);
            prefs
        };
        assert!(is_offered(&start()));
        let mut second = start();
        assert!(is_offered(&second), "closing the window is no answer");
        second.set(KEY, &Look::Done);
        assert!(!is_offered(&start()));
    }

    #[test]
    fn what_can_not_be_kept_is_not_offered() {
        let mut prefs = Prefs::load("/dev/null/ui.toml".into());
        settle(&mut prefs, &[], Path::new("/dev/null/history.db"));
        assert!(!is_offered(&prefs), "it would come back at every start");
    }
}
