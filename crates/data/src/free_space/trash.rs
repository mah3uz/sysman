use std::collections::HashSet;
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use rustix::fs::{Access, access};

use super::hold::{self, Id, Seen};
use super::{Env, Group, Item, Out, Place, Removal, bytes_path, measure};

fn item(id: String, name: String) -> Item {
    Item::new(id, name, Group::LookFirst)
        .says(
            "Files you moved to the Trash.",
            "They are gone for good and cannot be brought back.",
        )
        .by(Removal::Empty)
}

pub(super) fn data(env: &Env) -> Result<PathBuf, String> {
    env.folder("XDG_DATA_HOME", ".local/share")?
        .ok_or_else(|| "There is no folder for the Trash.".into())
}

/// A Trash that may take a thing: the folder it is in, its name there, and what its notes count paths from.
pub(super) struct Candidate {
    pub base: PathBuf,
    pub name: String,
    pub top: Option<PathBuf>,
}

/// The Trash at home first, then that of the disk `path` is on.
pub(super) fn candidates(env: &Env, path: &Path) -> Vec<Candidate> {
    let disk = env.mount(path).map(|m| bytes_path(&m.point));
    let own = places(env)
        .0
        .into_iter()
        .filter(|(_, top)| top.is_none() || top.as_deref() == disk);
    own.filter_map(|(place, top)| {
        Some(Candidate {
            base: place.parent()?.to_path_buf(),
            name: place.file_name()?.to_str()?.to_owned(),
            top,
        })
    })
    .collect()
}

/// Looks only; whether it really can shows when something is moved.
pub(super) fn takes(env: &Env, path: &Path, id: &Id) -> Result<(), String> {
    let mut why = data(env).err();
    for Candidate { base, name, .. } in candidates(env, path) {
        let trash = base.join(name);
        let there = fs::symlink_metadata(&trash);
        let usable = match &there {
            Ok(meta) => meta.is_dir() && meta.uid() == env.uid,
            Err(_) => access(&base, Access::WRITE_OK | Access::EXEC_OK).is_ok(),
        };
        let on = Id::at(if there.is_ok() { &trash } else { &base });
        if usable && on.is_some_and(|on| on.same_disk(id)) {
            return Ok(());
        }
        why.get_or_insert(hold::ELSEWHERE.into());
    }
    Err(why.unwrap_or_else(|| "There is no folder for the Trash.".into()))
}

pub(super) fn places(env: &Env) -> (Vec<(PathBuf, Option<PathBuf>)>, Option<String>) {
    let mut out = Vec::new();
    let mut unknown = None;
    match env.folder("XDG_DATA_HOME", ".local/share") {
        Ok(Some(data)) => out.push((data.join("Trash"), None)),
        Ok(None) => {}
        Err(why) => unknown = Some(why),
    }
    let mut tops: Vec<&Path> = env
        .mounts
        .all()
        .filter(|m| m.local() && !m.memory() && !m.point.is_empty())
        .map(|m| bytes_path(&m.point))
        .collect();
    tops.sort();
    tops.dedup();
    for top in tops {
        let shared = top.join(".Trash");
        // the trash spec trusts a shared folder only when it is sticky and not a link
        if fs::symlink_metadata(&shared).is_ok_and(|m| m.is_dir() && m.mode() & 0o1000 != 0) {
            out.push((shared.join(env.uid.to_string()), Some(top.to_path_buf())));
        }
        out.push((top.join(format!(".Trash-{}", env.uid)), Some(top.to_path_buf())));
    }
    (out, unknown)
}

pub(super) fn look(env: &Env, out: &Out) {
    let mut seen = HashSet::new();
    let (places, unknown) = places(env);
    if let Some(why) = unknown {
        out.send(item("trash".into(), "Trash".into()).cant_tell(why));
    }
    for (trash, top) in places {
        let (id, name) = match &top {
            None => ("trash".into(), "Trash".into()),
            Some(top) => (
                format!("trash:{}", trash.display()),
                format!("Trash on {}", super::find_files::shown(top)),
            ),
        };
        bin(env, out, (trash, top), id, name, &mut seen);
    }
}

type At = (PathBuf, Option<PathBuf>);

fn bin(env: &Env, out: &Out, (trash, top): At, id: String, name: String, seen: &mut HashSet<(u64, u64)>) {
    let Ok(meta) = fs::symlink_metadata(&trash) else {
        return;
    };
    if !meta.is_dir() || meta.uid() != env.uid || !seen.insert((meta.dev(), meta.ino())) {
        return;
    }
    let listed = Id::at(&trash).map(|id| Seen {
        id,
        at: SystemTime::now(),
        told: Default::default(),
        inside: hold::listed(&trash, top.as_deref()),
    });
    let files = trash.join("files");
    let mut size = measure::folder(env, &files, 0);
    if size.files == 0 && size.bytes() == 0 {
        if fs::read_dir(&files).is_err_and(|e| e.kind() == std::io::ErrorKind::PermissionDenied) {
            out.send(item(id, name).cant_tell("It could not be read"));
        }
        return;
    }
    let mut item = item(id, name);
    let info = measure::folder(env, &trash.join("info"), 0);
    let (oldest, newest) = info.ages();
    size.merge(info);
    size.fill(&mut item);
    // a file keeps its own date in the Trash; its note says when it was thrown away
    item.oldest = oldest.or(item.oldest);
    item.newest = newest.or(item.newest);
    item.paths = vec![trash];
    item.place = Some(Place::Trash);
    item.seen = listed.into_iter().collect();
    out.send(item);
}
