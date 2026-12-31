use std::fs::{self, File, OpenOptions};
use std::io::{self, BufWriter, ErrorKind, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// A file only its owner may read, which gets its name once it is complete; dropped before that, it is removed.
pub struct Draft {
    out: BufWriter<File>,
    temp: PathBuf,
    path: PathBuf,
}

impl Draft {
    pub fn new(path: &Path) -> io::Result<Draft> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        // a link is written through, not replaced
        let path = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
        let dir = path.parent().unwrap_or(Path::new("."));
        fs::create_dir_all(dir)?;
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let temp = dir.join(format!(".sysman-{}-{n}.part", std::process::id()));
        let file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&temp)?;
        Ok(Draft::over(file, temp, path))
    }

    fn over(file: File, temp: PathBuf, path: PathBuf) -> Draft {
        Draft {
            out: BufWriter::with_capacity(1 << 18, file),
            temp,
            path,
        }
    }

    pub fn keep(mut self) -> io::Result<()> {
        self.out.flush()?;
        // a full disk may only be told here, and not every file system can answer
        match self.out.get_ref().sync_all() {
            Err(e) if !matches!(e.kind(), ErrorKind::InvalidInput | ErrorKind::Unsupported) => return Err(e),
            _ => {}
        }
        fs::rename(&self.temp, &self.path)
    }
}

impl Write for Draft {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.out.write(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.out.flush()
    }
}

impl Drop for Draft {
    fn drop(&mut self) {
        // gone already once it was kept
        fs::remove_file(&self.temp).ok();
    }
}

pub fn write(path: &Path, text: &str) -> io::Result<()> {
    let mut draft = Draft::new(path)?;
    draft.write_all(text.as_bytes())?;
    draft.keep()
}

/// The name of a draft. One that nobody writes any more was left by a crash.
pub(crate) fn is_left(name: &str) -> bool {
    let numbers = name.strip_prefix(".sysman-").and_then(|n| n.strip_suffix(".part"));
    let numbers = numbers.and_then(|n| n.split_once('-'));
    let is_number = |n: &str| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit());
    numbers.is_some_and(|(process, n)| is_number(process) && is_number(n))
}

pub fn why(e: &io::Error) -> String {
    match e.kind() {
        ErrorKind::StorageFull => "the disk is full".into(),
        ErrorKind::QuotaExceeded => "your share of this disk is used up".into(),
        ErrorKind::PermissionDenied => "you may not write in this folder".into(),
        ErrorKind::ReadOnlyFilesystem => "this disk can only be read".into(),
        ErrorKind::FileTooLarge => "the file is larger than this disk allows".into(),
        ErrorKind::IsADirectory => "there is a folder with this name".into(),
        _ => e.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::{PermissionsExt, symlink};

    use super::*;

    fn names(dir: &Path) -> Vec<String> {
        let entries = fs::read_dir(dir).unwrap();
        let mut names: Vec<String> = entries.map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
        names.sort();
        names
    }

    #[test]
    fn nobody_else_can_read_it_at_any_moment_and_it_has_no_name_before_it_is_complete() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("log.txt");
        let mut draft = Draft::new(&path).unwrap();
        draft.write_all(b"half").unwrap();
        draft.flush().unwrap();
        let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&draft.temp), 0o600, "private from the first byte on");
        assert!(!path.exists(), "half a file must not look like a whole one");
        draft.keep().unwrap();
        assert_eq!((mode(&path), names(dir.path())), (0o600, vec!["log.txt".to_string()]));
    }

    #[test]
    fn one_that_is_given_up_leaves_nothing_and_keeps_the_older_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("log.txt");
        write(&path, "older").unwrap();
        let mut draft = Draft::new(&path).unwrap();
        draft.write_all(b"newer").unwrap();
        drop(draft);
        assert_eq!(fs::read_to_string(&path).unwrap(), "older");
        assert_eq!(names(dir.path()), ["log.txt"]);
    }

    #[test]
    fn a_full_disk_is_told_and_leaves_no_file() {
        let dir = tempfile::tempdir().unwrap();
        let (temp, path) = (dir.path().join(".part"), dir.path().join("log.txt"));
        fs::write(&temp, "").unwrap();
        let full = OpenOptions::new().write(true).open("/dev/full").unwrap();
        let mut draft = Draft::over(full, temp, path);
        draft.write_all(b"a line").unwrap();
        let e = draft.keep().unwrap_err();
        assert_eq!(why(&e), "the disk is full");
        assert!(
            names(dir.path()).is_empty(),
            "neither the file nor what was written of it"
        );
    }

    #[test]
    fn a_folder_that_may_not_be_written_is_told_in_words() {
        // the tests may run as root, whom no mode stops
        let e = Draft::new(Path::new("/proc/log.txt")).map(drop).unwrap_err();
        assert!(!e.to_string().is_empty());
        let denied = io::Error::from(ErrorKind::PermissionDenied);
        assert_eq!(why(&denied), "you may not write in this folder");
    }

    #[test]
    fn a_linked_file_stays_a_link() {
        let dir = tempfile::tempdir().unwrap();
        let (real, link) = (dir.path().join("real"), dir.path().join("link"));
        write(&real, "1").unwrap();
        symlink(&real, &link).unwrap();
        write(&link, "2").unwrap();
        assert!(link.is_symlink(), "someone keeps their settings in another folder");
        assert_eq!(fs::read_to_string(&real).unwrap(), "2");
    }
}
