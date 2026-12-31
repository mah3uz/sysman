use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, OpenOptions, Permissions};
use std::io::{self, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::skill::DATED;

const READ_BYTES: u64 = 1024 * 1024;

/// What sysman wrote, so that it can tell its own files from changed and foreign ones.
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Written {
    pub files: BTreeMap<PathBuf, String>,
    pub folders: BTreeSet<PathBuf>,
    pub mcp: BTreeSet<String>,
}

impl Written {
    pub fn load(path: &Path) -> Result<Self, String> {
        match fs::read(path) {
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(|e| format!("{}: {e}", path.display())),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(format!("{}: {e}", path.display())),
        }
    }

    pub fn save(&self, path: &Path) -> io::Result<()> {
        if self.files.is_empty() && self.mcp.is_empty() {
            return match fs::remove_file(path) {
                Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
                _ => Ok(()),
            };
        }
        if let Some(folder) = path.parent() {
            fs::create_dir_all(folder)?;
        }
        replace(path, &serde_json::to_vec_pretty(self)?)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Absent,
    Current,
    Older,
    Changed,
    Foreign,
    Link,
}

fn hash(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

/// The bytes of a plain file; a pipe or a link is never opened.
fn content(path: &Path) -> Option<Vec<u8>> {
    if !fs::symlink_metadata(path).ok()?.is_file() {
        return None;
    }
    let mut bytes = Vec::new();
    File::open(path).ok()?.take(READ_BYTES).read_to_end(&mut bytes).ok()?;
    Some(bytes)
}

fn undated(text: &[u8]) -> Vec<&[u8]> {
    text.split(|b| *b == b'\n')
        .filter(|l| !l.starts_with(DATED.as_bytes()))
        .collect()
}

/// `wanted` is `None` for a file that is no longer to be there.
pub fn state(path: &Path, wanted: Option<&str>, written: &Written) -> State {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return State::Absent;
    };
    if meta.is_symlink() {
        return State::Link;
    }
    let (Some(there), Some(ours)) = (content(path), written.files.get(path)) else {
        return State::Foreign;
    };
    if &hash(&there) != ours {
        State::Changed
    } else if wanted.is_some_and(|w| undated(w.as_bytes()) == undated(&there)) {
        State::Current
    } else {
        State::Older
    }
}

/// The folders from the skill's own one down to the file's: none of them may be a link.
pub fn linked(skill: &Path, file: &Path) -> Option<PathBuf> {
    file.ancestors()
        .skip(1)
        .take_while(|a| a.starts_with(skill))
        .find(|a| fs::symlink_metadata(a).is_ok_and(|m| !m.is_dir()))
        .map(Path::to_owned)
}

fn folder(path: &Path, written: &mut Written) -> io::Result<()> {
    if path.is_dir() {
        return Ok(());
    }
    if let Some(parent) = path.parent() {
        folder(parent, written)?;
    }
    fs::create_dir(path)?;
    written.folders.insert(path.to_owned());
    fs::set_permissions(path, Permissions::from_mode(0o755))
}

fn replace(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut name = path.file_name().unwrap_or_default().to_owned();
    name.push(format!(".sysman-{}", std::process::id()));
    let new = path.with_file_name(name);
    let write = || {
        let mut file = OpenOptions::new().write(true).create_new(true).open(&new)?;
        file.set_permissions(Permissions::from_mode(0o644))?;
        file.write_all(bytes)?;
        file.sync_all()?;
        fs::rename(&new, path)
    };
    write().inspect_err(|_| {
        let _gone = fs::remove_file(&new);
    })
}

pub fn write(path: &Path, text: &str, written: &mut Written) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        folder(parent, written)?;
    }
    replace(path, text.as_bytes())?;
    written.files.insert(path.to_owned(), hash(text.as_bytes()));
    Ok(())
}

pub fn keep(path: &Path) -> io::Result<PathBuf> {
    let mut name = path.as_os_str().to_owned();
    name.push(".bak");
    let mut kept = PathBuf::from(&name);
    let mut n = 1;
    while fs::symlink_metadata(&kept).is_ok() {
        n += 1;
        let mut numbered = name.clone();
        numbered.push(n.to_string());
        kept = numbered.into();
    }
    fs::rename(path, &kept)?;
    Ok(kept)
}

/// What `keep` put beside the pages of a skill.
pub fn kept(skill: &Path) -> Vec<PathBuf> {
    let mut all: Vec<PathBuf> = [skill.to_owned(), skill.join("references")]
        .iter()
        .filter_map(|folder| fs::read_dir(folder).ok())
        .flat_map(|entries| entries.flatten())
        .filter(|e| e.file_name().to_string_lossy().contains(".md.bak"))
        .map(|e| e.path())
        .collect();
    all.sort();
    all
}

pub fn delete(path: &Path, written: &mut Written) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    written.files.remove(path);
    Ok(())
}

/// Folders sysman made that hold nothing any more.
pub fn sweep(written: &mut Written) {
    for path in written.folders.clone().into_iter().rev() {
        let used = written.files.keys().any(|f| f.starts_with(&path));
        if !used && fs::symlink_metadata(&path).is_ok_and(|m| m.is_dir()) {
            // fails, as it should, where others have put something
            let _others = fs::remove_dir(&path);
        }
        if !used {
            written.folders.remove(&path);
        }
    }
}
