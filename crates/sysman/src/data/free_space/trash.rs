use std::collections::HashSet;
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use super::{Env, Group, Item, Out, Removal, bytes_path, measure};

fn item(id: String, name: String) -> Item {
    Item::new(id, name, Group::LookFirst)
        .says(
            "Files you moved to the Trash.",
            "They are gone for good and cannot be brought back.",
        )
        .by(Removal::InProgram("your file manager".into()))
}

pub(super) fn look(env: &Env, out: &Out) {
    let mut seen = HashSet::new();
    let home = env.folder("XDG_DATA_HOME", ".local/share");
    match home {
        Ok(Some(data)) => bin(env, out, data.join("Trash"), "trash".into(), "Trash".into(), &mut seen),
        Ok(None) => {}
        Err(why) => out.send(item("trash".into(), "Trash".into()).cant_tell(why)),
    }
    let mut tops: Vec<&Path> = env
        .mounts
        .all()
        .filter(|m| m.local() && !m.memory() && !m.point.is_empty())
        .map(|m| bytes_path(&m.point))
        .collect();
    tops.sort();
    tops.dedup();
    let uid = env.uid;
    for top in tops {
        let name = format!("Trash on {}", super::find_files::shown(top));
        let shared = top.join(".Trash");
        // the trash spec trusts a shared folder only when it is sticky and not a link
        if fs::symlink_metadata(&shared).is_ok_and(|m| m.is_dir() && m.mode() & 0o1000 != 0) {
            let id = format!("trash:{}", shared.display());
            bin(env, out, shared.join(uid.to_string()), id, name.clone(), &mut seen);
        }
        let own = top.join(format!(".Trash-{uid}"));
        bin(
            env,
            out,
            own.clone(),
            format!("trash:{}", own.display()),
            name,
            &mut seen,
        );
    }
}

fn bin(env: &Env, out: &Out, trash: PathBuf, id: String, name: String, seen: &mut HashSet<(u64, u64)>) {
    let Ok(meta) = fs::symlink_metadata(&trash) else {
        return;
    };
    if !meta.is_dir() || meta.uid() != env.uid || !seen.insert((meta.dev(), meta.ino())) {
        return;
    }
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
    out.send(item);
}
