use std::fs::{self, DirBuilder, File, OpenOptions, TryLockError};
use std::io::{self, ErrorKind, Read};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use crate::draft;

const PATIENCE: Duration = Duration::from_secs(5);

/// A file that is there and is left as it is, since this version cannot read all of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Broken {
    pub id: String,
    pub path: PathBuf,
    pub why: String,
}

/// Never waits for the other end of a pipe, and never follows a link.
pub(crate) fn open(path: &Path, options: &mut OpenOptions) -> io::Result<File> {
    let file = options
        .custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW | libc::O_NOCTTY)
        .open(path);
    let file = file.map_err(|e| match e.raw_os_error() {
        Some(libc::ELOOP) => io::Error::other("it is a link"),
        Some(libc::ENXIO) => io::Error::other("it is not a file"),
        _ => e,
    })?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::other("it is not a file"));
    }
    Ok(file)
}

pub(crate) fn cannot(path: &Path, why: &str) -> String {
    format!("{} cannot be read: {why}", path.display())
}

pub(crate) fn bytes_of(path: &Path, what: &str, id: &str, most: usize) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    open(path, OpenOptions::new().read(true))
        .and_then(|f| f.take(most as u64 + 1).read_to_end(&mut bytes))
        .map_err(|e| match e.kind() {
            ErrorKind::NotFound => format!("There is no {what} {id}."),
            _ => cannot(path, &e.to_string()),
        })?;
    if bytes.len() > most {
        return Err(cannot(path, &format!("it is larger than a {what} may be")));
    }
    Ok(bytes)
}

fn not_saved(what: &str, e: &io::Error) -> String {
    format!("The {what} could not be saved: {}", draft::why(e))
}

/// Held over every read that a write depends on, by the app and the terminal alike.
pub(crate) fn locked(dir: &Path, what: &str) -> Result<File, String> {
    DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
        .and_then(|()| fs::set_permissions(dir, fs::Permissions::from_mode(0o700)))
        .map_err(|e| not_saved(what, &e))?;
    let path = dir.join(".lock");
    let lock = open(
        &path,
        OpenOptions::new().write(true).create(true).truncate(false).mode(0o600),
    )
    .map_err(|e| format!("{} cannot be used: {}", path.display(), draft::why(&e)))?;
    let end = Instant::now() + PATIENCE;
    loop {
        match lock.try_lock() {
            Ok(()) => return Ok(lock),
            Err(TryLockError::WouldBlock) if Instant::now() < end => thread::sleep(Duration::from_millis(20)),
            Err(TryLockError::WouldBlock) => {
                return Err(format!(
                    "Another program has kept the {what}s locked for 5 seconds. Nothing was written; try again."
                ));
            }
            Err(TryLockError::Error(e)) => return Err(not_saved(what, &e)),
        }
    }
}

pub(crate) fn write(path: &Path, what: &str, text: &str) -> Result<(), String> {
    if path.is_symlink() {
        return Err(format!(
            "{} is a link, and sysman does not write through one. Nothing was written.",
            path.display()
        ));
    }
    draft::write(path, text).map_err(|e| not_saved(what, &e))
}
