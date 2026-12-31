use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

const FILES: usize = 50_000;
const TOLD: usize = 200;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum How {
    New,
    Changed,
    Deleted,
}

/// A file in the assistant's own folders that is not as it was before the talk. No limit holds what is started from it
/// later. Another program, or the same assistant in a terminal, may have written it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Written {
    pub path: PathBuf,
    pub how: How,
    /// Marked as a program.
    pub runs: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OwnFiles {
    /// Programs first.
    pub written: Vec<Written>,
    /// Those that are not listed, or were too many to be compared.
    pub more: bool,
}

/// The time of the last change of any kind, which a program can't set to what it likes, and the number of the file.
type Mark = (i64, i64, u64, u64, u32);

#[derive(Default)]
pub(super) struct List {
    files: BTreeMap<PathBuf, Mark>,
    cut: bool,
}

/// Reads no contents.
pub(super) fn list(places: &[PathBuf]) -> List {
    let mut list = List::default();
    let mut open: Vec<PathBuf> = places
        .iter()
        .map(|place| place.canonicalize().unwrap_or_else(|_| place.clone()))
        .collect();
    while let Some(path) = open.pop() {
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.is_dir() {
            open.extend(fs::read_dir(&path).into_iter().flatten().flatten().map(|e| e.path()));
        } else if list.files.len() == FILES {
            list.cut = true;
            return list;
        } else {
            let mark = (meta.ctime(), meta.ctime_nsec(), meta.ino(), meta.size(), meta.mode());
            list.files.insert(path, mark);
        }
    }
    list
}

pub(super) fn compare(before: &List, after: &List) -> OwnFiles {
    if before.cut || after.cut {
        return OwnFiles {
            written: vec![],
            more: true,
        };
    }
    let runs = |mark: &Mark| mark.4 & 0o111 != 0 && mark.4 & libc::S_IFMT == libc::S_IFREG;
    let written = |path: &Path, how, mark| Written {
        path: path.to_owned(),
        how,
        runs: runs(mark),
    };
    let mut all: Vec<_> = after
        .files
        .iter()
        .filter_map(|(path, mark)| match before.files.get(path) {
            None => Some(written(path, How::New, mark)),
            Some(old) if old != mark => Some(written(path, How::Changed, mark)),
            Some(_) => None,
        })
        .collect();
    let gone = before.files.iter().filter(|(path, _)| !after.files.contains_key(*path));
    all.extend(gone.map(|(path, mark)| written(path, How::Deleted, mark)));
    all.sort_by_key(|w| !w.runs);
    let more = all.len() > TOLD;
    all.truncate(TOLD);
    OwnFiles { written: all, more }
}

#[cfg(test)]
mod tests {
    use std::fs::{File, FileTimes, Permissions};
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    #[test]
    fn what_the_agent_leaves_in_its_own_folder_is_found_also_when_it_hides_the_time() {
        let home = tempfile::tempdir().unwrap();
        let own = home.path().canonicalize().unwrap();
        let at = |name: &str| own.join(name);
        for name in ["hooks.json", "same", "gone"] {
            fs::write(at(name), "1").unwrap();
        }
        let places = [own.clone(), own.join("not there")];
        let before = list(&places);
        let old = fs::metadata(at("hooks.json")).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(20));
        fs::write(at("hooks.json"), "2").unwrap();
        let times = FileTimes::new().set_modified(old.modified().unwrap());
        File::options()
            .write(true)
            .open(at("hooks.json"))
            .unwrap()
            .set_times(times)
            .unwrap();
        fs::create_dir(at("bin")).unwrap();
        fs::write(at("bin/tool"), "").unwrap();
        fs::set_permissions(at("bin/tool"), Permissions::from_mode(0o755)).unwrap();
        fs::remove_file(at("gone")).unwrap();
        let found = compare(&before, &list(&places));
        let told: Vec<_> = found.written.iter().map(|w| (w.path.clone(), w.how, w.runs)).collect();
        assert_eq!(
            told,
            [
                (at("bin/tool"), How::New, true),
                (at("hooks.json"), How::Changed, false),
                (at("gone"), How::Deleted, false),
            ]
        );
        assert!(!found.more);
    }
}
