use std::collections::HashSet;
use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{self, BufReader, ErrorKind, Read, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, symlink};
use std::path::{Component, Path, PathBuf};

use flate2::read::GzDecoder;
use lzma_rust2::XzReader;
use tar::EntryType;

use super::catalogue::{Archive, Packed};
use super::{Halt, Phase, Problem, Work, disk};

const BLOCK: usize = 1 << 18;
const ENTRIES: usize = 50_000;
/// For the headers beside the files themselves.
const BESIDE: u64 = 64 << 20;

/// Into an empty folder that nobody else writes to. After an error, what is there is to be thrown away.
pub(super) fn unpack(archive: &Archive, from: &Path, into: &Path, work: &Work) -> Result<(), Halt> {
    let file = BufReader::with_capacity(BLOCK, File::open(from).map_err(disk)?);
    let plain: Box<dyn Read> = match archive.packed {
        Packed::Gz => Box::new(GzDecoder::new(file)),
        Packed::Xz => Box::new(XzReader::new(file, true)),
    };
    let mut tar = tar::Archive::new(plain.take(archive.installed + BESIDE));
    let mut folders = HashSet::from([PathBuf::new()]);
    let mut links = vec![];
    let mut done = 0;
    for (count, entry) in tar.entries().map_err(bad)?.enumerate() {
        work.go_on()?;
        let mut entry = entry.map_err(bad)?;
        let kind = entry.header().entry_type();
        if kind == EntryType::XGlobalHeader {
            continue;
        }
        let name = inside(&entry.path().map_err(bad)?, archive.strip)?;
        if name.as_os_str().is_empty() && kind == EntryType::Directory {
            continue;
        }
        if name.as_os_str().is_empty() || count > ENTRIES {
            return Err(Problem::WrongContent.into());
        }
        let parent = name.parent().unwrap_or(Path::new(""));
        folder(
            into,
            if kind == EntryType::Directory { &name } else { parent },
            &mut folders,
        )?;
        match kind {
            EntryType::Directory => {}
            EntryType::Regular | EntryType::Continuous => {
                if done + entry.size() > archive.installed {
                    return Err(Problem::WrongContent.into());
                }
                let runs = entry.header().mode().map_err(bad)? & 0o111 != 0;
                let mut out = OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .mode(if runs { 0o755 } else { 0o644 })
                    .open(into.join(&name))
                    .map_err(twice)?;
                let mut left = entry.size();
                let mut block = vec![0; BLOCK];
                while left > 0 {
                    work.go_on()?;
                    let n = entry.read(&mut block).map_err(bad)?;
                    if n == 0 {
                        return Err(Problem::WrongContent.into());
                    }
                    out.write_all(&block[..n]).map_err(disk)?;
                    left -= n as u64;
                    done += n as u64;
                    work.tell(Phase::Unpacking(archive.what), done, archive.installed);
                }
            }
            EntryType::Symlink => {
                let target = entry.link_name().map_err(bad)?.ok_or(Problem::WrongContent)?;
                links.push((name, target.into_owned()));
            }
            _ => return Err(Problem::WrongContent.into()),
        }
    }
    // Last, so that nothing is ever written through one.
    for (name, target) in &links {
        if target.is_absolute() {
            return Err(Problem::WrongContent.into());
        }
        symlink(target, into.join(name)).map_err(twice)?;
    }
    let whole = into.canonicalize().map_err(disk)?;
    let stays = |name: &PathBuf| {
        into.join(name)
            .canonicalize()
            .is_ok_and(|real| real.starts_with(&whole))
    };
    if !links.iter().all(|(name, _)| stays(name)) {
        return Err(Problem::WrongContent.into());
    }
    Ok(())
}

fn bad(_: io::Error) -> Problem {
    Problem::WrongContent
}

/// The folder was empty, so what is in the way came from the same archive.
fn twice(e: io::Error) -> Problem {
    match e.kind() {
        ErrorKind::AlreadyExists | ErrorKind::NotADirectory => Problem::WrongContent,
        _ => disk(e),
    }
}

fn inside(path: &Path, strip: usize) -> Result<PathBuf, Problem> {
    let mut parts = vec![];
    for part in path.components() {
        match part {
            Component::Normal(part) => parts.push(part),
            Component::CurDir => {}
            _ => return Err(Problem::WrongContent),
        }
    }
    Ok(parts.into_iter().skip(strip).collect())
}

fn folder(into: &Path, name: &Path, made: &mut HashSet<PathBuf>) -> Result<(), Problem> {
    if made.contains(name) {
        return Ok(());
    }
    folder(into, name.parent().unwrap_or(Path::new("")), made)?;
    DirBuilder::new().mode(0o755).create(into.join(name)).map_err(twice)?;
    made.insert(name.to_owned());
    Ok(())
}

pub(super) fn size(of: &Path) -> u64 {
    let entries = fs::read_dir(of).into_iter().flatten().flatten();
    entries
        .map(|e| match e.metadata() {
            Ok(m) if m.is_dir() => size(&e.path()),
            Ok(m) => m.len(),
            Err(_) => 0,
        })
        .sum()
}
