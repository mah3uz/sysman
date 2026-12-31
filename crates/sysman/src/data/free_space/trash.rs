use std::collections::HashSet;
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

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

/// The folder the home Trash stands in.
pub(super) fn data(env: &Env) -> Result<PathBuf, String> {
    env.folder("XDG_DATA_HOME", ".local/share")?
        .ok_or_else(|| "There is no folder for the Trash.".into())
}

/// Why `seen` can't be moved to the home Trash.
pub(super) fn refuses(env: &Env, seen: &[Seen]) -> Option<String> {
    let data = match data(env) {
        Ok(data) => data,
        Err(why) => return Some(why),
    };
    let trash = Id::at(&data.join("Trash")).or_else(|| Id::at(&data))?;
    let other = seen.iter().any(|s| !s.id.same_disk(&trash));
    other.then(|| hold::ELSEWHERE.into())
}

/// Every place where a Trash of the user's may be, with the disk's top for those outside home.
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
        let (id, name) = match top {
            None => ("trash".into(), "Trash".into()),
            Some(top) => (
                format!("trash:{}", trash.display()),
                format!("Trash on {}", super::find_files::shown(top)),
            ),
        };
        bin(env, out, trash, id, name, &mut seen);
    }
}

fn bin(env: &Env, out: &Out, trash: PathBuf, id: String, name: String, seen: &mut HashSet<(u64, u64)>) {
    let Ok(meta) = fs::symlink_metadata(&trash) else {
        return;
    };
    if !meta.is_dir() || meta.uid() != env.uid || !seen.insert((meta.dev(), meta.ino())) {
        return;
    }
    let listed = Id::at(&trash).map(|id| Seen {
        id,
        inside: hold::listed(&trash),
    });
    let files = trash.join("files");
    let mut size = measure::folder(env, &files, &[]);
    if size.files == 0 && size.bytes() == 0 {
        if fs::read_dir(&files).is_err_and(|e| e.kind() == std::io::ErrorKind::PermissionDenied) {
            out.send(item(id, name).cant_tell("It could not be read"));
        }
        return;
    }
    let mut item = item(id, name);
    let info = measure::folder(env, &trash.join("info"), &[]);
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
