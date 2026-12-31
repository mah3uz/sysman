use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io::{Read, Write};
use std::os::fd::{AsFd, OwnedFd};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use rustix::fs::{
    Access, AtFlags, CWD, FileType, Gid, Mode, OFlags, RawMode, RenameFlags, ResolveFlags, accessat, fchmod, fchown,
    flistxattr, fremovexattr, fstat, openat, openat2, renameat_with, statat, unlinkat,
};
use rustix::io::Errno;
use sha2::{Digest, Sha256};

use super::act::Wanted;

const FILE_BYTES: usize = 1 << 20;

pub(super) const CHANGED: &str = "The file has changed since you were asked, so it was left as it is.";
pub(super) const CHANGED_SINCE: &str = "It was changed or removed since then, so it was left as it is.";
const NOT_AS_SAID: &str = "The file does not hold what the request says is in it now.";
const MOVED: &str = "The folder of this file has changed since you were asked, so the file was left as it is.";
const ANOTHER_WAY: &str = "The request says two different things about what would be in the file.";
const NOT_FOUND: &str = "The folder of this file does not exist, or you may not open it.";
const NOT_PLAIN: &str = "This is not an ordinary file.";
const NOT_YOURS: &str = "This file is not yours, so changing it needs the administrator's rights.";
const READ_ONLY: &str = "This file, or the folder it is in, is protected against changes.";
const TOO_LARGE: &str = "The file is too large to show what would change.";
const NOT_TEXT: &str = "The file does not hold plain text.";
const SHARED: &str = "The file has a second name or extra properties that would be lost.";
const NO_CHANGE: &str = "This would change nothing.";
const NOT_SAFELY: &str = "Files in this place can't be replaced safely, so the file was left as it is.";
const NOT_TAKEN: &str = "The disk did not take the new text, so the file was left as it is.";
const DISK_FULL: &str = "The disk is full, so the file was left as it is.";
const BOTH_KEPT: &str = "Another program changed the file in the same moment. Nothing was lost: one text is in the file \
                         and the other beside it, under a name that begins with .sysman.";

/// The list of who else may open a file, which a new one can get from its folder.
const ACCESS_LIST: &str = "system.posix_acl_access";

type Why = &'static str;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct Was {
    text: String,
    mode: RawMode,
    group: u32,
}

impl Was {
    fn mark(&self) -> Mark {
        Mark {
            sum: sum(&self.text),
            mode: self.mode,
            group: self.group,
        }
    }
}

/// To know a file again without keeping what it holds.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Mark {
    sum: [u8; 32],
    mode: RawMode,
    group: u32,
}

pub(super) fn sum(text: &str) -> [u8; 32] {
    Sha256::digest(text.as_bytes()).into()
}

/// A file that sysman has written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Wrote {
    pub path: PathBuf,
    folder: PathBuf,
    name: OsString,
    place: (u64, u64),
    mark: Mark,
}

impl Wrote {
    /// The change back to the `old` text, as long as the file is still as it was written.
    pub fn back(&self, old: String) -> Result<Edit, Why> {
        let (open, place) = enter(&self.folder).ok_or(MOVED)?;
        if place != self.place {
            return Err(MOVED);
        }
        let was = match look(&open, &self.name) {
            Ok(Some(was)) if was.mark() == self.mark => was,
            Err(SHARED) => return Err(SHARED),
            _ => return Err(CHANGED_SINCE),
        };
        accessat(&open, ".", Access::WRITE_OK, AtFlags::empty()).map_err(|_| READ_ONLY)?;
        Ok(Edit {
            path: self.path.clone(),
            folder: self.folder.clone(),
            name: self.name.clone(),
            place,
            was: Some(was),
            after: old,
        })
    }
}

/// A change to one file as it was read by sysman itself, and not as the agent tells it.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(super) struct Edit {
    /// Without any link in it.
    pub path: PathBuf,
    folder: PathBuf,
    name: OsString,
    place: (u64, u64),
    was: Option<Was>,
    pub after: String,
}

impl Edit {
    pub fn before(&self) -> Option<&str> {
        self.was.as_ref().map(|was| was.text.as_str())
    }

    /// All in `wanted` are about the same file.
    pub fn prepare(wanted: &[Wanted]) -> Result<Self, Why> {
        let asked = Path::new(&wanted.first().ok_or(NOT_FOUND)?.file);
        let path = if asked.symlink_metadata().is_ok() {
            asked.canonicalize().map_err(|_| NOT_FOUND)?
        } else {
            let folder = asked.parent().and_then(|f| f.canonicalize().ok()).ok_or(NOT_FOUND)?;
            folder.join(asked.file_name().ok_or(NOT_PLAIN)?)
        };
        let folder = path.parent().ok_or(NOT_PLAIN)?.to_owned();
        let name = path.file_name().ok_or(NOT_PLAIN)?.to_owned();
        let (open, place) = enter(&folder).ok_or(NOT_FOUND)?;
        let was = look(&open, &name)?;
        accessat(&open, ".", Access::WRITE_OK, AtFlags::empty()).map_err(|_| READ_ONLY)?;
        let now = was.as_ref().map(|was| was.text.as_str());
        let mut after = wanted.iter().map(|w| result(w, now));
        let first = after.next().ok_or(NOT_FOUND)??;
        for other in after {
            if other? != first {
                return Err(ANOTHER_WAY);
            }
        }
        if first.len() > FILE_BYTES {
            return Err(TOO_LARGE);
        }
        if now == Some(&first) {
            return Err(NO_CHANGE);
        }
        Ok(Self {
            path,
            folder,
            name,
            place,
            was,
            after: first,
        })
    }

    fn enter(&self) -> Result<OwnedFd, Why> {
        let (folder, place) = enter(&self.folder).ok_or(MOVED)?;
        if place == self.place { Ok(folder) } else { Err(MOVED) }
    }

    pub fn check(&self) -> Result<(), Why> {
        if look(&self.enter()?, &self.name)? == self.was {
            Ok(())
        } else {
            Err(CHANGED)
        }
    }

    /// The file is either the old one or the new one at any moment, also when the computer loses power.
    pub fn apply(&self) -> Result<Wrote, Why> {
        self.apply_with(|_| {})
    }

    /// `before` is told of each of the two swaps.
    fn apply_with(&self, mut before: impl FnMut(Swap)) -> Result<Wrote, Why> {
        self.check()?;
        let folder = self.enter()?;
        let new = Beside::make(&folder, &self.name, self.was.is_some()).map_err(why)?;
        let mut file = &new.file;
        file.write_all(self.after.as_bytes())
            .map_err(|e| Errno::from_io_error(&e).filter(is_full).map_or(NOT_TAKEN, why))?;
        if let Some(was) = &self.was {
            if fstat(file).map_err(why)?.st_gid != was.group {
                fchown(file, None, Some(Gid::from_raw(was.group))).map_err(|_| SHARED)?;
            }
            match fremovexattr(file, ACCESS_LIST) {
                Ok(()) | Err(Errno::NODATA | Errno::OPNOTSUPP) => {}
                Err(_) => return Err(SHARED),
            }
            fchmod(file, Mode::from_raw_mode(was.mode)).map_err(why)?;
        }
        file.sync_all()
            .map_err(|e| Errno::from_io_error(&e).filter(is_full).map_or(NOT_TAKEN, why))?;
        let written = fstat(file).map_err(why)?;
        before(Swap::There);
        let swap = |how| renameat_with(&folder, &new.name, &folder, &self.name, how).map_err(why);
        if self.was.is_none() {
            swap(RenameFlags::NOREPLACE)?;
        } else {
            swap(RenameFlags::EXCHANGE)?;
            // What was there up to this very moment now has the other name, so nothing can slip in between.
            if look(&folder, &new.name) != Ok(self.was.clone()) {
                before(Swap::Back);
                // Under the other name can now be what somebody else wrote, which must not be deleted.
                if swap(RenameFlags::EXCHANGE).is_err() || !new.is_ours() {
                    std::mem::forget(new);
                    return Err(BOTH_KEPT);
                }
                return Err(CHANGED);
            }
        }
        drop(new);
        File::from(folder).sync_all().ok();
        Ok(Wrote {
            path: self.path.clone(),
            folder: self.folder.clone(),
            name: self.name.clone(),
            place: self.place,
            mark: Mark {
                sum: sum(&self.after),
                mode: written.st_mode & 0o7777,
                group: written.st_gid,
            },
        })
    }

    /// Takes the file away instead, if it is still as it was read.
    pub fn remove(&self) -> Result<(), Why> {
        self.remove_with(|_| {})
    }

    fn remove_with(&self, mut before: impl FnMut(Swap)) -> Result<(), Why> {
        self.check()?;
        let folder = self.enter()?;
        let aside = passing(&self.name);
        let go =
            |from: &OsStr, to: &OsStr| renameat_with(&folder, from, &folder, to, RenameFlags::NOREPLACE).map_err(why);
        before(Swap::There);
        go(&self.name, &aside)?;
        // Under its own name it could still become another one between the look and the end.
        if look(&folder, &aside) != Ok(self.was.clone()) || unlinkat(&folder, &aside, AtFlags::empty()).is_err() {
            before(Swap::Back);
            return Err(go(&aside, &self.name).map_or(BOTH_KEPT, |()| CHANGED));
        }
        File::from(folder).sync_all().ok();
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Swap {
    There,
    Back,
}

fn is_full(error: &Errno) -> bool {
    matches!(*error, Errno::NOSPC | Errno::DQUOT)
}

fn why(error: Errno) -> Why {
    match error {
        Errno::EXIST | Errno::NOENT => CHANGED,
        Errno::INVAL | Errno::NOSYS | Errno::OPNOTSUPP => NOT_SAFELY,
        full if is_full(&full) => DISK_FULL,
        _ => READ_ONLY,
    }
}

/// `None` also when any part of the way there has become a link.
fn enter(folder: &Path) -> Option<(OwnedFd, (u64, u64))> {
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC;
    let how = ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_MAGICLINKS;
    let open = openat2(CWD, folder, flags, Mode::empty(), how).ok()?;
    let stat = fstat(&open).ok()?;
    Some((open, (stat.st_dev, stat.st_ino)))
}

fn look(folder: impl AsFd, name: &OsStr) -> Result<Option<Was>, Why> {
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::NOCTTY | OFlags::CLOEXEC;
    let file = match openat(folder, name, flags, Mode::empty()) {
        Ok(file) => File::from(file),
        Err(Errno::NOENT) => return Ok(None),
        Err(Errno::LOOP | Errno::NXIO) => return Err(NOT_PLAIN),
        Err(_) => return Err("You may not read this file, so what would change can't be shown."),
    };
    let stat = fstat(&file).map_err(|_| NOT_PLAIN)?;
    if FileType::from_raw_mode(stat.st_mode) != FileType::RegularFile {
        return Err(NOT_PLAIN);
    }
    if stat.st_uid != rustix::process::geteuid().as_raw() {
        return Err(NOT_YOURS);
    }
    if stat.st_mode & 0o200 == 0 {
        return Err(READ_ONLY);
    }
    if stat.st_nlink > 1 || has_properties(&file) {
        return Err(SHARED);
    }
    let mut text = vec![];
    (&file)
        .take(FILE_BYTES as u64 + 1)
        .read_to_end(&mut text)
        .map_err(|_| NOT_PLAIN)?;
    if text.len() > FILE_BYTES {
        return Err(TOO_LARGE);
    }
    Ok(Some(Was {
        text: String::from_utf8(text).map_err(|_| NOT_TEXT)?,
        mode: stat.st_mode & 0o7777,
        group: stat.st_gid,
    }))
}

/// Access lists and the like. The label of a security system is given to the new file by that system.
fn has_properties(file: &File) -> bool {
    let mut names = [0u8; 4096];
    match flistxattr(file, &mut names) {
        Ok(n) => names[..n]
            .split(|&b| b == 0)
            .any(|name| !name.is_empty() && !name.starts_with(b"security.")),
        Err(Errno::OPNOTSUPP) => false,
        Err(_) => true,
    }
}

fn result(wanted: &Wanted, now: Option<&str>) -> Result<String, Why> {
    match &wanted.before {
        Some(before) if wanted.part => {
            let now = now.ok_or(NOT_AS_SAID)?;
            let at = now.find(before.as_str()).ok_or(NOT_AS_SAID)?;
            if now.rfind(before.as_str()) != Some(at) {
                return Err("The text to change is in the file more than once, so it is not clear which one is meant.");
            }
            Ok([&now[..at], &wanted.after, &now[at + before.len()..]].concat())
        }
        Some(before) if now.unwrap_or_default() != before => Err(NOT_AS_SAID),
        _ => Ok(wanted.after.clone()),
    }
}

fn passing(of: &OsStr) -> OsString {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
    let mut name = OsString::from(".sysman-");
    name.push(format!("{}-{}-", std::process::id(), now.as_nanos()));
    name.push(if of.len() < 128 { of } else { OsStr::new("new") });
    name
}

/// A file under a passing name in the same folder. It goes when this is dropped.
struct Beside<'a> {
    folder: &'a OwnedFd,
    name: OsString,
    file: File,
}

impl<'a> Beside<'a> {
    fn make(folder: &'a OwnedFd, of: &OsStr, private: bool) -> Result<Self, Errno> {
        let name = passing(of);
        let flags = OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        let mode = Mode::from_raw_mode(if private { 0o600 } else { 0o666 });
        let file = File::from(openat(folder, &name, flags, mode)?);
        Ok(Self { folder, name, file })
    }

    fn is_ours(&self) -> bool {
        let there = statat(self.folder, &self.name, AtFlags::SYMLINK_NOFOLLOW);
        let ours = fstat(&self.file);
        matches!((there, ours), (Ok(a), Ok(b)) if (a.st_dev, a.st_ino) == (b.st_dev, b.st_ino))
    }
}

impl Drop for Beside<'_> {
    fn drop(&mut self) {
        unlinkat(self.folder, &self.name, AtFlags::empty()).ok();
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::{PermissionsExt, symlink};

    use super::*;

    struct Scene {
        home: tempfile::TempDir,
    }

    impl Scene {
        fn new() -> Self {
            let home = tempfile::tempdir().unwrap();
            fs::write(home.path().join("a"), "one\ntwo\n").unwrap();
            Self { home }
        }

        fn at(&self, name: &str) -> PathBuf {
            self.home.path().canonicalize().unwrap().join(name)
        }

        fn wanted(&self, name: &str, before: Option<&str>, after: &str, part: bool) -> Wanted {
            Wanted {
                file: self.at(name).to_str().unwrap().into(),
                before: before.map(str::to_owned),
                after: after.into(),
                part,
            }
        }

        fn edit(&self, name: &str, before: &str, after: &str) -> Result<Edit, Why> {
            Edit::prepare(&[self.wanted(name, Some(before), after, true)])
        }

        fn read(&self, name: &str) -> String {
            fs::read_to_string(self.at(name)).unwrap()
        }

        fn names(&self) -> usize {
            fs::read_dir(self.home.path()).unwrap().count()
        }
    }

    #[test]
    fn a_change_is_made_as_shown_and_keeps_who_may_read_the_file() {
        let scene = Scene::new();
        fs::set_permissions(scene.at("a"), fs::Permissions::from_mode(0o640)).unwrap();
        let edit = scene.edit("a", "two", "2").unwrap();
        assert_eq!(
            edit.before(),
            Some("one\ntwo\n"),
            "what is there now, not what the agent says"
        );
        assert_eq!(edit.after, "one\n2\n");
        assert_eq!(scene.read("a"), "one\ntwo\n", "nothing happens before the yes");
        edit.apply().unwrap();
        assert_eq!(scene.read("a"), "one\n2\n");
        assert_eq!(fs::metadata(scene.at("a")).unwrap().permissions().mode() & 0o777, 0o640);
        assert_eq!(scene.names(), 1, "nothing is left beside it");
        assert_eq!(edit.apply(), Err(CHANGED), "one yes is for one time");
    }

    #[test]
    fn a_file_that_changed_after_the_question_is_left_alone() {
        let scene = Scene::new();
        let edit = scene.edit("a", "two", "2").unwrap();
        fs::write(scene.at("a"), "one\ntwo\nthree\n").unwrap();
        assert_eq!(edit.apply(), Err(CHANGED));
        assert_eq!(scene.read("a"), "one\ntwo\nthree\n");

        let edit = scene.edit("a", "two", "2").unwrap();
        fs::set_permissions(scene.at("a"), fs::Permissions::from_mode(0o600)).unwrap();
        fs::remove_file(scene.at("a")).unwrap();
        assert_eq!(edit.apply(), Err(CHANGED), "it is gone");
        assert_eq!(scene.names(), 0);
    }

    #[test]
    fn a_change_at_the_last_moment_is_not_lost() {
        let scene = Scene::new();
        let edit = scene.edit("a", "two", "2").unwrap();
        let at = scene.at("a");
        assert_eq!(edit.apply_with(|_| fs::write(&at, "mine").unwrap()), Err(CHANGED));
        assert_eq!(scene.read("a"), "mine");

        let new = Edit::prepare(&[scene.wanted("new", None, "x", false)]).unwrap();
        let at = scene.at("new");
        assert_eq!(new.apply_with(|_| fs::write(&at, "mine").unwrap()), Err(CHANGED));
        assert_eq!(scene.read("new"), "mine");
        assert_eq!(scene.names(), 2);
    }

    #[test]
    fn two_changes_at_the_last_moment_are_both_kept() {
        let scene = Scene::new();
        let edit = scene.edit("a", "two", "2").unwrap();
        let at = scene.at("a");
        let done = edit.apply_with(|swap| {
            let text = if swap == Swap::There { "first" } else { "second" };
            fs::write(scene.at("new"), text).unwrap();
            fs::rename(scene.at("new"), &at).unwrap();
        });
        assert_eq!(done, Err(BOTH_KEPT));
        let mut left: Vec<_> = fs::read_dir(scene.home.path())
            .unwrap()
            .map(|e| fs::read_to_string(e.unwrap().path()).unwrap())
            .collect();
        left.sort();
        assert_eq!(left, ["first", "second"], "neither is ours to delete");
    }

    #[test]
    fn going_back_loses_nothing_that_came_in_the_last_moment() {
        let scene = Scene::new();
        let new = Edit::prepare(&[scene.wanted("new", None, "x", false)]).unwrap();
        let back = new.apply().unwrap().back(String::new()).unwrap();
        let at = scene.at("new");
        let first = |swap| {
            if swap == Swap::There {
                fs::write(&at, "mine").unwrap();
            }
        };
        assert_eq!(back.remove_with(first), Err(CHANGED));
        assert_eq!(scene.read("new"), "mine", "it is there again under its name");

        fs::write(&at, "x").unwrap();
        let both = back.remove_with(|swap| {
            if swap == Swap::There {
                fs::write(&at, "first").unwrap();
            } else {
                fs::write(&at, "second").unwrap();
            }
        });
        assert_eq!(both, Err(BOTH_KEPT));
        assert_eq!(scene.read("new"), "second");
        assert_eq!(scene.names(), 3, "and the first beside it");
    }

    #[test]
    fn a_change_opens_the_file_to_nobody_else() {
        let scene = Scene::new();
        fs::set_permissions(scene.at("a"), fs::Permissions::from_mode(0o640)).unwrap();
        // For everything new in the folder: the owner, one other user, the group and the mask, all with every right.
        let entry = |tag: u16, id: u32| [&tag.to_le_bytes()[..], &7u16.to_le_bytes(), &id.to_le_bytes()].concat();
        let none = u32::MAX;
        let entries = [(1, none), (2, 65534), (4, none), (16, none), (32, none)].map(|(tag, id)| entry(tag, id));
        let list = [&2u32.to_le_bytes()[..], &entries.concat()].concat();
        let set = rustix::fs::setxattr(
            scene.home.path(),
            "system.posix_acl_default",
            &list,
            rustix::fs::XattrFlags::empty(),
        );
        assert!(set.is_ok(), "this file system has no access lists: {set:?}");
        fs::write(scene.at("other"), "").unwrap();
        let listed = |name: &str| {
            let file = File::open(scene.at(name)).unwrap();
            has_properties(&file)
        };
        assert!(listed("other"), "or this shows nothing");
        scene.edit("a", "two", "2").unwrap().apply().unwrap();
        assert!(!listed("a"));
        assert_eq!(fs::metadata(scene.at("a")).unwrap().permissions().mode() & 0o777, 0o640);
    }

    #[test]
    fn a_link_put_there_after_the_question_is_not_followed() {
        let scene = Scene::new();
        fs::write(scene.at("other"), "one\ntwo\n").unwrap();
        let edit = scene.edit("a", "two", "2").unwrap();
        let swap = |at| {
            if at == Swap::Back {
                return;
            }
            fs::remove_file(scene.at("a")).unwrap();
            symlink("other", scene.at("a")).unwrap();
        };
        assert_eq!(edit.apply_with(swap), Err(CHANGED), "in the last moment");
        assert!(edit.apply().is_err(), "before that");
        assert_eq!(
            scene.read("other"),
            "one\ntwo\n",
            "the same text is no reason to follow it"
        );
        assert!(scene.at("a").is_symlink());

        fs::create_dir(scene.at("folder")).unwrap();
        fs::create_dir(scene.at("elsewhere")).unwrap();
        let new = Edit::prepare(&[scene.wanted("folder/new", None, "x", false)]).unwrap();
        fs::remove_dir(scene.at("folder")).unwrap();
        symlink("elsewhere", scene.at("folder")).unwrap();
        assert_eq!(new.apply(), Err(MOVED));
        fs::remove_file(scene.at("folder")).unwrap();
        fs::rename(scene.at("elsewhere"), scene.at("folder")).unwrap();
        assert_eq!(new.apply(), Err(MOVED), "another folder under the same name");

        let new = Edit::prepare(&[scene.wanted("folder/new", None, "x", false)]).unwrap();
        fs::rename(scene.at("folder"), scene.at("moved")).unwrap();
        symlink("moved", scene.at("folder")).unwrap();
        assert_eq!(
            new.apply(),
            Err(MOVED),
            "the same folder, but not where it was shown to be"
        );
        assert!(!scene.at("folder/new").exists());
    }

    #[test]
    fn a_link_that_was_there_before_is_shown_with_the_file_it_leads_to() {
        let scene = Scene::new();
        symlink("a", scene.at("link")).unwrap();
        let edit = scene.edit("link", "two", "2").unwrap();
        assert_eq!(edit.path, scene.at("a"));
        edit.apply().unwrap();
        assert!(scene.at("link").is_symlink());
        assert_eq!(scene.read("a"), "one\n2\n");
    }

    #[test]
    fn what_would_come_out_must_be_certain() {
        let scene = Scene::new();
        assert_eq!(scene.edit("a", "three", "3"), Err(NOT_AS_SAID));
        assert_eq!(scene.edit("gone", "two", "2"), Err(NOT_AS_SAID));
        assert_eq!(scene.edit("a", "two", "two"), Err(NO_CHANGE));
        fs::write(scene.at("a"), "aaa").unwrap();
        assert!(scene.edit("a", "aa", "b").is_err(), "it fits in two places");
        let whole = scene.wanted("a", Some("a"), "b", false);
        assert_eq!(
            Edit::prepare(std::slice::from_ref(&whole)),
            Err(NOT_AS_SAID),
            "a part is not the whole"
        );
        let told = [
            scene.wanted("a", Some("aaa"), "b", true),
            scene.wanted("a", Some("aaa"), "c", false),
        ];
        assert_eq!(Edit::prepare(&told), Err(ANOTHER_WAY));
        let over = Edit::prepare(&[scene.wanted("a", None, "new", false)]).unwrap();
        assert_eq!(
            over.before(),
            Some("aaa"),
            "called new by the agent, yet it replaces something"
        );
    }

    #[test]
    fn a_file_that_would_lose_something_by_the_change_is_not_changed() {
        let scene = Scene::new();
        fs::hard_link(scene.at("a"), scene.at("b")).unwrap();
        assert_eq!(scene.edit("a", "two", "2"), Err(SHARED));
        fs::remove_file(scene.at("b")).unwrap();
        fs::set_permissions(scene.at("a"), fs::Permissions::from_mode(0o444)).unwrap();
        assert_eq!(scene.edit("a", "two", "2"), Err(READ_ONLY));
        fs::set_permissions(scene.at("a"), fs::Permissions::from_mode(0o644)).unwrap();
        fs::write(scene.at("a"), b"two\xff").unwrap();
        assert_eq!(scene.edit("a", "two", "2"), Err(NOT_TEXT));
        assert_eq!(scene.edit(".", "two", "2"), Err(NOT_PLAIN));
        let fifo = std::process::Command::new("mkfifo").arg(scene.at("pipe")).status();
        assert!(fifo.unwrap().success());
        assert_eq!(
            scene.edit("pipe", "two", "2"),
            Err(NOT_PLAIN),
            "and does not wait for a writer"
        );
        assert!(
            Edit::prepare(&[Wanted {
                file: "/etc/passwd".into(),
                before: None,
                after: "x".into(),
                part: false,
            }])
            .is_err()
        );
    }
}
