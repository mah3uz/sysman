use std::cmp::Reverse;
use std::fs::{self, DirBuilder, File, OpenOptions, Permissions};
use std::io::{self, ErrorKind, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use super::desk::{Stops, in_time};
use super::edit::{CHANGED, CHANGED_SINCE, Edit, Wrote, sum};
use crate::agent::message::revealed;
use crate::draft::{self, Draft};
use crate::logs::now_us;

const KEPT_US: u64 = 30 * 24 * 60 * 60 * 1_000_000;
const KEPT_BYTES: u64 = 50 << 20;

pub(super) const NOT_KEPT: &str = "sysman could not keep the old text, so the file was left as it is.";

#[cfg(any(test, feature = "test-support"))]
thread_local! {
    pub static KEPT_INSTEAD: std::cell::RefCell<PathBuf> = std::cell::RefCell::new("/dev/null/before-changes".into());
}

pub(super) fn folder() -> PathBuf {
    #[cfg(any(test, feature = "test-support"))]
    return KEPT_INSTEAD.with(|p| p.borrow().clone());
    #[cfg(not(any(test, feature = "test-support")))]
    sysman_config::data_dir().join("before-changes")
}

/// The changes whose old texts are kept, each with its time and folder.
fn changes(folder: &Path) -> impl Iterator<Item = (u64, PathBuf)> {
    let entries = fs::read_dir(folder).into_iter().flatten().flatten();
    let folders = entries.filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()));
    folders.filter_map(|entry| Some((entry.file_name().to_str()?.parse().ok()?, entry.path())))
}

fn size(change: &Path) -> u64 {
    let files = fs::read_dir(change).into_iter().flatten().flatten();
    files.filter_map(|file| file.metadata().ok()).map(|m| m.len()).sum()
}

/// How many changes have their old texts kept, and the bytes of these.
pub fn kept_texts() -> (usize, u64) {
    let folder = folder();
    let all = changes(&folder).map(|(_, path)| size(&path));
    all.fold((0, 0), |(count, bytes), size| (count + 1, bytes + size))
}

/// Removes the old texts; the files that were changed stay as they are.
pub fn forget_texts() -> Result<(), String> {
    let folder = folder();
    let why = |e: io::Error| format!("The old texts could not be deleted: {}", draft::why(&e));
    let _turn = locked(&folder).map_err(why)?;
    changes(&folder)
        .try_for_each(|(_, path)| fs::remove_dir_all(path))
        .map_err(why)
}

/// So that nothing is removed while it is written.
fn locked(folder: &Path) -> io::Result<File> {
    private(folder)?;
    let lock = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(folder.join(".lock"))?;
    lock.lock()?;
    Ok(lock)
}

/// Of one file, before sysman changed it.
#[derive(Debug, Clone)]
struct Old {
    file: PathBuf,
    sum: [u8; 32],
}

/// What it takes to go back. It holds no text, only where that is.
#[derive(Debug, Clone)]
pub(super) struct Kept {
    folder: Option<PathBuf>,
    /// For each file in turn. `None` for one that was not there.
    olds: Vec<Option<Old>>,
    /// For the first of them, as far as sysman came.
    wrote: Vec<Wrote>,
}

pub(super) struct Back {
    /// The files that are as they were.
    pub files: Vec<String>,
    pub why: Option<String>,
    /// For another try.
    pub rest: Option<Kept>,
}

fn private(folder: &Path) -> io::Result<()> {
    DirBuilder::new().recursive(true).mode(0o700).create(folder)?;
    fs::set_permissions(folder, Permissions::from_mode(0o700))
}

/// Tries whether as much could be kept now.
pub(super) fn room(folder: &Path, edits: &[Edit]) -> io::Result<()> {
    let bytes: usize = edits.iter().filter_map(Edit::before).map(str::len).sum();
    if edits.iter().all(|edit| edit.before().is_none()) {
        return Ok(());
    }
    private(folder)?;
    let mut probe = Draft::new(&folder.join("room"))?;
    probe.write_all(&vec![0; bytes])?;
    probe.flush()
}

/// To be called before the first of them is applied.
pub(super) fn keep(folder: &Path, edits: &[Edit]) -> io::Result<Kept> {
    if edits.iter().all(|edit| edit.before().is_none()) {
        return Ok(Kept {
            folder: None,
            olds: vec![None; edits.len()],
            wrote: vec![],
        });
    }
    let _turn = locked(folder)?;
    let mut time = now_us();
    let new = loop {
        let new = folder.join(time.to_string());
        match DirBuilder::new().mode(0o700).create(&new) {
            Ok(()) => break new,
            Err(e) if e.kind() == ErrorKind::AlreadyExists => time += 1,
            Err(e) => return Err(e),
        }
    };
    let olds = write(&new, edits).inspect_err(|_| _ = fs::remove_dir_all(&new))?;
    for folder in [&new, folder] {
        File::open(folder).and_then(|folder| folder.sync_all()).ok();
    }
    tidy(folder, time);
    Ok(Kept {
        folder: Some(new),
        olds,
        wrote: vec![],
    })
}

fn write(new: &Path, edits: &[Edit]) -> io::Result<Vec<Option<Old>>> {
    let mut list = "The files as they were before sysman changed them:\n\n".to_owned();
    let mut olds = vec![];
    for (n, edit) in edits.iter().enumerate() {
        let Some(text) = edit.before() else {
            olds.push(None);
            continue;
        };
        let name = edit.path.file_name().unwrap_or_default().to_string_lossy();
        let name = if name.len() < 128 { &*name } else { "text" };
        let name = format!("{}-{name}", n + 1);
        let file = new.join(&name);
        draft::write(&file, text)?;
        list += &format!("{}  is  {}\n", revealed(&name), revealed(&edit.path.to_string_lossy()));
        olds.push(Some(Old { file, sum: sum(text) }));
    }
    draft::write(&new.join("where.txt"), &list)?;
    Ok(olds)
}

/// Removes what is too old or too much, but never the `new` one.
fn tidy(folder: &Path, new: u64) {
    let mut all: Vec<(u64, PathBuf)> = changes(folder).collect();
    all.sort_unstable_by_key(|(time, _)| (*time != new, Reverse(*time)));
    let mut bytes = 0;
    for (time, path) in all {
        bytes += size(&path);
        if bytes > KEPT_BYTES || time < new.saturating_sub(KEPT_US) {
            fs::remove_dir_all(path).ok();
        }
    }
}

impl Kept {
    pub fn wrote(&mut self, wrote: Wrote) {
        self.wrote.push(wrote);
    }

    /// `None` when no file was changed after all.
    pub fn used(self) -> Option<Self> {
        if self.wrote.is_empty() {
            self.forget();
            return None;
        }
        Some(self)
    }

    fn forget(&self) {
        if let Some(folder) = &self.folder {
            fs::remove_dir_all(folder).ok();
        }
    }

    fn says(&self, path: &Path, why: &str) -> String {
        let mut says = why.to_owned();
        if self.wrote.len() > 1 {
            says = format!("{}: {says}", revealed(&path.to_string_lossy()));
        }
        if let Some(folder) = &self.folder {
            says += &format!(" The old text is kept in {}.", revealed(&folder.to_string_lossy()));
        }
        says
    }

    fn ways(&self) -> Result<Vec<Edit>, String> {
        let way = |(old, wrote): (&Option<Old>, &Wrote)| {
            let text = match old {
                Some(old) => fs::read_to_string(&old.file)
                    .ok()
                    .filter(|text| sum(text) == old.sum)
                    .ok_or("sysman does not have the old text any more, so nothing was changed.")?,
                None => String::new(),
            };
            wrote.back(text).map_err(|why| self.says(&wrote.path, why))
        };
        self.olds.iter().zip(&self.wrote).map(way).collect()
    }

    /// All are looked at before the first is written.
    pub fn take_back(self) -> Back {
        self.take_back_with(|_| {})
    }

    /// `before` is told of each file.
    fn take_back_with(mut self, mut before: impl FnMut(&Path)) -> Back {
        let all = self.clone();
        let ways = in_time(&Stops::default(), 0, move || all.ways());
        let mut files = vec![];
        let mut why = None;
        match ways.unwrap_or_else(|| Err("It could not be read.".into())) {
            Err(e) => why = Some(e),
            Ok(ways) => {
                for (edit, old) in ways.iter().zip(&self.olds) {
                    before(&edit.path);
                    let done = match old {
                        Some(_) => edit.apply().map(drop),
                        None => edit.remove(),
                    };
                    if let Err(e) = done {
                        let e = if e == CHANGED { CHANGED_SINCE } else { e };
                        why = Some(self.says(&edit.path, e));
                        break;
                    }
                    files.push(edit.path.to_string_lossy().into_owned());
                }
            }
        }
        self.olds.drain(..files.len());
        self.wrote.drain(..files.len());
        Back {
            files,
            why,
            rest: self.used(),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::symlink;

    use super::super::act::Wanted;
    use super::*;

    struct Scene {
        home: tempfile::TempDir,
        kept: PathBuf,
    }

    impl Scene {
        fn new() -> Self {
            let home = tempfile::tempdir().unwrap();
            let kept = home.path().join("data/kept");
            fs::write(home.path().join("a"), "one\r\ntwo").unwrap();
            fs::write(home.path().join("b"), "b\n").unwrap();
            Self { home, kept }
        }

        fn at(&self, name: &str) -> PathBuf {
            self.home.path().canonicalize().unwrap().join(name)
        }

        fn read(&self, name: &str) -> Option<String> {
            fs::read_to_string(self.at(name)).ok()
        }

        fn edits(&self, names: &[&str]) -> Vec<Edit> {
            let wanted = |name: &&str| Wanted {
                file: self.at(name).to_str().unwrap().into(),
                before: None,
                after: "new".into(),
                part: false,
            };
            names
                .iter()
                .map(|name| Edit::prepare(&[wanted(name)]).unwrap())
                .collect()
        }

        fn change(&self, names: &[&str]) -> Kept {
            let edits = self.edits(names);
            let mut kept = keep(&self.kept, &edits).unwrap();
            edits.iter().for_each(|edit| kept.wrote(edit.apply().unwrap()));
            kept.used().unwrap()
        }

        fn folders(&self) -> Vec<PathBuf> {
            let all = fs::read_dir(&self.kept).unwrap().map(|entry| entry.unwrap().path());
            all.filter(|path| path.is_dir()).collect()
        }
    }

    fn mode(path: &Path) -> u32 {
        fs::metadata(path).unwrap().permissions().mode() & 0o7777
    }

    #[test]
    fn all_is_as_it_was_before_to_the_last_byte() {
        let scene = Scene::new();
        fs::set_permissions(scene.at("a"), Permissions::from_mode(0o750)).unwrap();
        let kept = scene.change(&["a", "new", "b"]);
        assert_eq!(scene.read("new").as_deref(), Some("new"));
        let back = kept.take_back();
        assert_eq!((back.files.len(), &back.why), (3, &None));
        assert!(back.rest.is_none());
        assert_eq!(scene.read("a").as_deref(), Some("one\r\ntwo"));
        assert_eq!(
            mode(&scene.at("a")),
            0o750,
            "a script that no longer starts is not as it was"
        );
        assert_eq!(scene.read("b").as_deref(), Some("b\n"));
        assert!(!scene.at("new").exists());
        assert_eq!(scene.folders().len(), 0);
    }

    #[test]
    fn one_file_that_was_changed_since_keeps_all_of_them_as_they_are() {
        for (name, touch) in [("b", "text"), ("b", "mode"), ("b", "gone"), ("new", "text")] {
            let scene = Scene::new();
            let kept = scene.change(&["a", "b", "new"]);
            let file = scene.at(name);
            match touch {
                "text" => fs::write(&file, "mine").unwrap(),
                "mode" => fs::set_permissions(&file, Permissions::from_mode(0o600)).unwrap(),
                _ => fs::remove_file(&file).unwrap(),
            }
            let before = ["a", "b", "new"].map(|name| scene.read(name));
            let back = kept.take_back();
            assert_eq!(back.files.len(), 0);
            assert_eq!(["a", "b", "new"].map(|name| scene.read(name)), before, "{name} {touch}");
            let why = back.why.unwrap();
            let folder = scene.folders().remove(0);
            assert!(
                why.contains(file.to_str().unwrap()) && why.contains(folder.to_str().unwrap()),
                "{why}"
            );
            assert_eq!(fs::read_to_string(folder.join("1-a")).unwrap(), "one\r\ntwo");
            assert!(back.rest.is_some(), "once the user has put that right");
        }
    }

    #[test]
    fn a_link_that_took_the_place_of_the_file_is_not_followed() {
        let scene = Scene::new();
        let kept = scene.change(&["a"]);
        fs::rename(scene.at("a"), scene.at("other")).unwrap();
        symlink("other", scene.at("a")).unwrap();
        let back = kept.take_back();
        assert_eq!(
            scene.read("other").as_deref(),
            Some("new"),
            "the same text is no reason"
        );
        assert!(scene.at("a").is_symlink() && back.files.is_empty());

        fs::create_dir(scene.at("folder")).unwrap();
        let kept = scene.change(&["folder/new"]);
        fs::rename(scene.at("folder"), scene.at("moved")).unwrap();
        symlink("moved", scene.at("folder")).unwrap();
        assert!(kept.take_back().files.is_empty());
        assert_eq!(scene.read("moved/new").as_deref(), Some("new"));
    }

    #[test]
    fn only_the_very_text_that_was_kept_is_put_back() {
        for link in [false, true] {
            let scene = Scene::new();
            let kept = scene.change(&["a"]);
            let copy = scene.folders().remove(0).join("1-a");
            fs::remove_file(&copy).unwrap();
            if link {
                symlink(scene.at("b"), &copy).unwrap();
            }
            let back = kept.take_back();
            assert!(back.why.unwrap().contains("does not have the old text"));
            assert_eq!(scene.read("a").as_deref(), Some("new"));
        }
    }

    #[test]
    fn what_went_back_before_a_failure_is_named_and_the_rest_can_be_tried_again() {
        let scene = Scene::new();
        let b = scene.at("b");
        let back = scene.change(&["a", "b", "new"]).take_back_with(|path| {
            if path == b {
                fs::write(path, "mine").unwrap();
            }
        });
        assert_eq!(back.files, [scene.at("a").to_str().unwrap()]);
        let why = back.why.unwrap();
        assert!(
            why.starts_with(b.to_str().unwrap()) && why.contains(CHANGED_SINCE),
            "{why}"
        );
        let all = ["a", "b", "new"].map(|name| scene.read(name).unwrap());
        assert_eq!(all, ["one\r\ntwo", "mine", "new"]);
        fs::write(&b, "new").unwrap();
        let back = back.rest.unwrap().take_back();
        assert_eq!((back.files.len(), back.why), (2, None));
        assert_eq!(scene.read("b").as_deref(), Some("b\n"));
        assert!(!scene.at("new").exists());
    }

    #[test]
    fn a_change_that_was_not_made_leaves_nothing_behind() {
        let scene = Scene::new();
        let kept = keep(&scene.kept, &scene.edits(&["a"])).unwrap();
        assert_eq!(scene.folders().len(), 1);
        assert!(kept.used().is_none());
        assert_eq!(scene.folders().len(), 0);
    }

    #[test]
    fn nobody_else_can_read_what_is_kept() {
        let scene = Scene::new();
        fs::set_permissions(scene.at("a"), Permissions::from_mode(0o644)).unwrap();
        fs::create_dir_all(&scene.kept).unwrap();
        fs::set_permissions(&scene.kept, Permissions::from_mode(0o755)).unwrap();
        scene.change(&["a"]);
        let folder = scene.folders().remove(0);
        assert_eq!((mode(&scene.kept), mode(&folder)), (0o700, 0o700));
        for file in ["1-a", "where.txt"] {
            assert_eq!(mode(&folder.join(file)), 0o600, "{file}");
        }
        let list = fs::read_to_string(folder.join("where.txt")).unwrap();
        assert!(
            list.contains(scene.at("a").to_str().unwrap()),
            "to find it by hand: {list}"
        );
    }

    #[test]
    fn the_oldest_go_first_and_the_new_one_never() {
        let scene = Scene::new();
        let put = |time: u64, bytes: u64| {
            let folder = scene.kept.join(time.to_string());
            fs::create_dir_all(&folder).unwrap();
            File::create(folder.join("1-x")).unwrap().set_len(bytes).unwrap();
            folder
        };
        let now = now_us();
        let day = KEPT_US / 30;
        let too_old = put(now - 31 * day, 1);
        let old = put(now - 29 * day, 1);
        scene.change(&["a"]);
        assert!(!too_old.exists() && old.exists());

        let [first, second] = [3, 2].map(|days| put(now - days * day, KEPT_BYTES / 2));
        let last = put(now - day, KEPT_BYTES / 3);
        scene.change(&["b"]);
        assert!(!old.exists() && !first.exists());
        assert!(second.exists() && last.exists());

        fs::write(scene.at("c"), "c").unwrap();
        let later = put(now + day, KEPT_BYTES);
        let kept = scene.change(&["c"]);
        assert!(!later.exists());
        assert!(kept.folder.unwrap().exists(), "also when the clock went back");
    }

    #[test]
    fn what_can_not_be_kept_whole_is_not_kept_at_all() {
        let scene = Scene::new();
        let mut edits = scene.edits(&["a", "b"]);
        private(&scene.kept).unwrap();
        assert!(room(&scene.kept, &edits).is_ok());
        assert_eq!(fs::read_dir(&scene.kept).unwrap().count(), 0, "a try leaves nothing");
        edits[1].path = format!("/nowhere/{}", "\u{1}".repeat(100)).into();
        assert!(keep(&scene.kept, &edits).is_ok(), "any name will do");
        fs::write(scene.at("file"), "").unwrap();
        assert!(room(&scene.at("file/kept"), &edits).is_err());
        assert!(keep(&scene.at("file/kept"), &edits).is_err());
    }
}
