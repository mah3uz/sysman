use std::fs;
use std::os::fd::OwnedFd;
use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
use std::process::Command;
use std::time::SystemTime;

use rustix::mount::{MountFlags, mount, mount_bind, mount_remount};

use super::super::tests::{Fixture, MB, look};
use super::super::{Part, Rule, Way, disks, item_at, nothing_worth, projects};
use super::*;

mod deciding;
mod deleting;
mod emptying;
mod looking;

const RULES: &[Rule] = &[
    trash::look,
    caches::thumbnails,
    caches::apps,
    developer::caches,
    developer::build_folders,
];

const TAG: &str = "Signature: 8a477f597d28d172789f06886806bc55\n# made by cargo\n";
const TRASH: &str = "home/.local/share/Trash";

fn fixture() -> Fixture {
    let f = Fixture::new();
    fs::create_dir_all(f.path("home/.local/share")).unwrap();
    f
}

/// What was made in the same step of the file clock as the look counts as new.
fn a_step_later() {
    std::thread::sleep(Duration::from_millis(20));
}

fn items(f: &Fixture) -> Vec<Item> {
    a_step_later();
    look(&f.env(&[]), RULES)
}

fn item(f: &Fixture, id: &str) -> Item {
    let items = items(f);
    let ids: Vec<_> = items.iter().map(|i| i.id.clone()).collect();
    items
        .into_iter()
        .find(|i| i.id == id)
        .unwrap_or_else(|| panic!("no {id} in {ids:?}"))
}

/// Nothing in these tests may reach further than the folder made for one of them.
fn assert_own(f: &Fixture) {
    let root = f.path("home");
    let temp = fs::canonicalize(std::env::temp_dir()).unwrap();
    println!("everything happens below {}", root.display());
    assert!(root.starts_with(&temp) && root != temp, "{root:?}");
    assert_eq!(f.env(&[]).home().unwrap(), root);
}

fn run(f: &Fixture, plan: Plan) -> (Vec<Done>, Summary) {
    run_in(f, plan, &|_| f.env(&[]))
}

fn run_in(f: &Fixture, plan: Plan, here: &Here) -> (Vec<Done>, Summary) {
    assert_own(f);
    let (tx, rx) = mpsc::channel();
    carry_out(&plan, here, &Arc::default(), &AtomicBool::new(false), &tx);
    drop(tx);
    let (mut done, mut summary) = (Vec::new(), None);
    for event in rx {
        match event {
            Progress::Started(i) => assert_eq!(i, done.len()),
            Progress::Done(_, one) => done.push(one),
            Progress::Finished(all) => summary = Some(all),
        }
    }
    (done, summary.unwrap())
}

fn agreed(plan: &Plan) -> Vec<Yes> {
    let asked = [plan.your_decision(), plan.for_good()];
    asked.into_iter().flatten().map(Question::yes).collect()
}

fn one(f: &Fixture, item: &Item) -> Done {
    let plan = Plan::of([item]);
    assert_eq!(plan.left_out(), []);
    run(f, plan).0.remove(0)
}

fn left(done: &Done, why: &str) {
    assert_eq!(done.outcome, Outcome::Left, "{done:?}");
    assert!(
        done.text.contains(why) && done.text.contains("nothing was removed"),
        "{done:?}"
    );
}

fn count(path: &Path) -> usize {
    fs::read_dir(path).map_or(0, |d| d.count())
}

fn editor(f: &Fixture) -> Item {
    f.write("home/.cache/editor/deep/blob", 30 * MB);
    item(f, "cache:editor")
}

fn seen(bin: &Path) -> Seen {
    let mut seen = Seen::of(bin, SystemTime::now(), Default::default()).unwrap();
    seen.inside = hold::listed(bin, None);
    seen
}

fn throw_away(f: &Fixture, name: &str, len: usize) {
    f.write(&format!("{TRASH}/files/{name}"), len);
    f.text(&format!("{TRASH}/info/{name}.trashinfo"), "[Trash Info]\n");
}

#[test]
fn a_cache_moves_to_the_trash_whole_with_the_way_back() {
    let f = fixture();
    f.write("home/.cache/other/kept", 30 * MB);
    let editor = editor(&f);
    let done = one(&f, &editor);
    assert_eq!((done.outcome, done.freed), (Outcome::InTrash, None));
    assert!(done.in_trash >= 30 * MB as u64);
    assert!(done.text.contains("comes free when you empty it"), "{}", done.text);
    assert!(!f.path("home/.cache/editor").exists());
    assert!(f.path("home/.cache/other/kept").exists());
    let moved = f.path(&format!("{TRASH}/files/editor/deep/blob"));
    assert_eq!(fs::metadata(moved).unwrap().len(), 30 * MB as u64);
    let note = fs::read_to_string(f.path(&format!("{TRASH}/info/editor.trashinfo"))).unwrap();
    let path = format!("Path={}\n", f.path("home/.cache/editor").display());
    assert!(note.starts_with("[Trash Info]\n") && note.contains(&path), "{note}");
}

#[test]
fn a_link_put_in_its_place_is_not_followed() {
    let f = fixture();
    let editor = editor(&f);
    let precious = f.write("home/Documents/thesis", 100);
    fs::rename(f.path("home/.cache/editor"), f.path("home/moved")).unwrap();
    symlink(f.path("home/Documents"), f.path("home/.cache/editor")).unwrap();
    left(&one(&f, &editor), "a link or a file in its place");
    assert!(precious.exists());
    assert!(f.path("home/.cache/editor").is_symlink());
}

#[test]
fn a_link_put_in_above_it_is_not_followed() {
    let f = fixture();
    let editor = editor(&f);
    let path = f.path("home/.cache/editor");
    fs::rename(f.path("home/.cache"), f.path("home/real")).unwrap();
    symlink(f.path("home/real"), f.path("home/.cache")).unwrap();
    // the very same folder, reached another way than the one the person saw
    assert_eq!(one(&f, &editor).outcome, Outcome::Left);
    assert!(f.path("home/real/editor/deep/blob").exists());
    let held = hold::hold(&path, unsafe { libc::getuid() });
    assert!(
        held.err()
            .unwrap()
            .contains("a link or a file in its place, or on the way")
    );
}

#[test]
fn another_folder_or_a_file_in_its_place_is_left() {
    let f = fixture();
    let editor = editor(&f);
    let path = f.path("home/.cache/editor");
    fs::rename(&path, f.path("home/moved")).unwrap();
    let work = f.write("home/.cache/editor/work", 100);
    left(&one(&f, &editor), "Another folder has taken its place");
    assert!(work.exists());
    fs::remove_dir_all(&path).unwrap();
    fs::write(&path, "a file").unwrap();
    left(&one(&f, &editor), "a link or a file in its place");
    fs::remove_file(&path).unwrap();
    left(&one(&f, &editor), "no longer there");
}

#[test]
fn a_new_folder_with_the_old_ones_number_is_another_folder() {
    let f = fixture();
    let path = f.path("home");
    let id = hold::Id::at(&path).unwrap();
    // disks give the number of a removed folder to the next one made
    assert_ne!(id, id.born_later());
}

#[test]
fn what_is_swapped_in_at_the_last_moment_is_put_back() {
    let f = fixture();
    let editor = editor(&f);
    let plan = Plan::of([&editor]);
    let step = &plan.steps()[0];
    let env = f.env(&[]);
    let cancel = AtomicBool::new(false);
    let stop = Stop {
        cancel: &cancel,
        until: Instant::now() + STEP_LIMIT,
    };
    let path = f.path("home/.cache/editor");
    let ready = step.check(&env, &path, &step.seen[0], &stop).unwrap();
    fs::rename(&path, f.path("home/moved")).unwrap();
    let work = f.write("home/.cache/editor/work", 100);
    let did = step.to_trash(&|_| f.env(&[]), &path, &step.seen[0], ready);
    assert!(
        did.removed == Removed::None && did.left[0].1.contains("put back"),
        "{did:?}"
    );
    assert!(work.exists());
    assert_eq!(count(&f.path(&format!("{TRASH}/files"))), 0);
    assert_eq!(count(&f.path(&format!("{TRASH}/info"))), 0);
}

#[test]
fn a_disk_attached_inside_is_never_taken_along() {
    let f = fixture();
    let editor = editor(&f);
    let point = f.path("home/.cache/editor/deep").display().to_string();
    let here = |_| {
        let mut env = f.env(&[]);
        let line = format!("40 1 8:1 / {point} rw - ext4 /dev/sdb1 rw\n");
        env.mounts.add(line.as_bytes(), b"/", 0, &|| false);
        env
    };
    let done = run_in(&f, Plan::of([&editor]), &here).0.remove(0);
    left(&done, "Another disk is attached");
    assert!(f.path("home/.cache/editor/deep/blob").exists());
}

#[test]
fn a_program_that_started_in_between_keeps_its_cache() {
    let f = fixture();
    let editor = editor(&f);
    let named = |_| {
        let mut env = f.env(&[]);
        env.programs.names = ["editor --some words".into()].into();
        env
    };
    left(&run_in(&f, Plan::of([&editor]), &named).0[0], "running now");
    let open = |_| {
        let mut env = f.env(&[]);
        env.programs.open = vec![f.path("home/.cache/editor/deep/blob")];
        env
    };
    left(&run_in(&f, Plan::of([&editor]), &open).0[0], "running now");
    assert!(f.path("home/.cache/editor/deep/blob").exists());
}

#[test]
fn logins_or_another_tools_downloads_that_arrived_since_are_kept() {
    let f = fixture();
    let editor = editor(&f);
    let cookies = f.write("home/.cache/editor/Default/Cookies", 10);
    left(&one(&f, &editor), "It holds a login");
    fs::remove_file(cookies).unwrap();
    let uv = f.write("home/.cache/editor/uv/a", 10);
    let with = |name: &'static str, value: PathBuf| {
        let f = &f;
        move |_| {
            let mut env = f.env(&[]);
            env.vars.insert(name.into(), value.clone().into());
            env
        }
    };
    let moved = with("UV_CACHE_DIR", uv.parent().unwrap().into());
    left(
        &run_in(&f, Plan::of([&editor]), &moved).0[0],
        "no longer a folder that sysman would offer",
    );
    // a program's settings kept in there are not a cache either
    let moved = with("XDG_CONFIG_HOME", f.path("home/.cache/editor/deep"));
    left(&run_in(&f, Plan::of([&editor]), &moved).0[0], "settings and saved work");
    assert!(uv.exists());
}

#[test]
fn an_odd_path_stops_and_widens_nothing() {
    for path in [
        "", "/", "relative", "home/x", "/a/../b", "/a//b", "/a/./b", "/a/b/", "/a/..",
    ] {
        assert!(hold::parts(Path::new(path)).is_err(), "{path:?}");
    }
    assert!(hold::parts(Path::new("/a/b c\n")).is_ok());
    let f = fixture();
    let editor = editor(&f);
    for path in ["", ".cache/editor"].map(PathBuf::from).into_iter().chain([
        f.path("home"),
        f.path(""),
        f.path("home/.cache"),
        f.path("home/.cache/editor/deep"),
        f.path("home/.cache/editor/../.."),
    ]) {
        let mut item = editor.clone();
        // even with the right number beside it
        item.seen[0].id = hold::Id::at(&path).unwrap_or(item.seen[0].id.clone());
        item.paths = vec![path.clone()];
        assert_eq!(one(&f, &item).outcome, Outcome::Left, "{path:?}");
    }
    let precious = f.write("home/Documents/files/thesis", 100);
    throw_away(&f, "old", 10);
    let mut bin = item(&f, "trash");
    let folder = f.path("home/Documents");
    bin.seen[0].id = hold::Id::at(&folder).unwrap();
    bin.seen[0].inside = hold::listed(&folder, None);
    bin.paths = vec![folder];
    assert_eq!(one(&f, &bin).outcome, Outcome::Left);
    assert!(precious.exists(), "a folder that is no Trash was emptied");
    for home in ["", "/", "home"] {
        let here = |_| {
            let mut env = f.env(&[]);
            env.vars.insert("HOME".into(), home.into());
            env
        };
        assert_eq!(run_in(&f, Plan::of([&editor]), &here).0[0].outcome, Outcome::Left);
    }
    assert!(f.path("home/.cache/editor/deep/blob").exists());
}

#[test]
fn a_name_already_in_the_trash_keeps_both() {
    let f = fixture();
    throw_away(&f, "editor", 10);
    // a thing whose note was lost, and a note whose thing was
    f.write(&format!("{TRASH}/files/editor.2"), 20);
    f.text(&format!("{TRASH}/info/editor.3.trashinfo"), "[Trash Info]\n");
    let editor = editor(&f);
    assert_eq!(one(&f, &editor).outcome, Outcome::InTrash);
    let len = |name: &str| fs::metadata(f.path(&format!("{TRASH}/files/{name}"))).unwrap().len();
    assert_eq!((len("editor"), len("editor.2")), (10, 20));
    assert!(f.path(&format!("{TRASH}/files/editor.4/deep/blob")).exists());
    assert!(!f.path(&format!("{TRASH}/info/editor.2.trashinfo")).exists());
    assert!(f.path(&format!("{TRASH}/info/editor.4.trashinfo")).exists());
}

fn strange() -> [PathBuf; 2] {
    use std::os::unix::ffi::OsStringExt;
    [&b"two\nlines"[..], b"not utf-8 \xff"].map(|name| OsString::from_vec(name.to_vec()).into())
}

#[test]
fn strange_names_go_and_come_back_as_they_are() {
    let f = fixture();
    for name in strange() {
        let folder = f.path("home/.cache").join(&name);
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join(&name), "x").unwrap();
    }
    let done = one(&f, &item(&f, "cache:/small"));
    assert_eq!(done.outcome, Outcome::InTrash, "{done:?}");
    for name in strange() {
        assert!(f.path(&format!("{TRASH}/files")).join(&name).join(&name).exists());
    }
    let mut notes = String::new();
    for note in fs::read_dir(f.path(&format!("{TRASH}/info"))).unwrap() {
        notes += &fs::read_to_string(note.unwrap().path()).unwrap();
    }
    assert!(
        notes.contains("/two%0Alines\n") && notes.contains("/not%20utf-8%20%FF\n"),
        "{notes}"
    );

    let done = one(&f, &item(&f, "trash"));
    assert_eq!(done.outcome, Outcome::Cleared, "{done:?}");
    assert_eq!(count(&f.path(&format!("{TRASH}/files"))), 0);
    assert_eq!(count(&f.path(&format!("{TRASH}/info"))), 0);
}

#[test]
fn without_permission_nothing_is_lost_and_no_note_is_left() {
    let f = fixture();
    let editor = editor(&f);
    let cache = f.path("home/.cache");
    fs::set_permissions(&cache, fs::Permissions::from_mode(0o555)).unwrap();
    let done = one(&f, &editor);
    fs::set_permissions(&cache, fs::Permissions::from_mode(0o755)).unwrap();
    left(&done, "no permission");
    assert!(cache.join("editor/deep/blob").exists());
    assert_eq!(count(&f.path(&format!("{TRASH}/info"))), 0);
}

#[test]
fn emptying_takes_what_was_listed_and_nothing_else() {
    let f = fixture();
    throw_away(&f, "old", MB);
    f.write(&format!("{TRASH}/files/folder/a"), 10);
    let outside = f.write("home/Documents/thesis", 100);
    symlink(f.path("home/Documents"), f.path(&format!("{TRASH}/files/folder/link"))).unwrap();
    symlink(f.path("home/Documents"), f.path(&format!("{TRASH}/files/link"))).unwrap();
    fs::hard_link(&outside, f.path(&format!("{TRASH}/files/second name"))).unwrap();
    // Go write-protects the folders of its packages
    f.write(&format!("{TRASH}/files/mod/pkg/a.go"), 10);
    let locked = f.path(&format!("{TRASH}/files/mod/pkg"));
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o555)).unwrap();
    throw_away(&f, "swapped", 10);
    let bin = item(&f, "trash");
    throw_away(&f, "new", 10);
    // kept beside, so that its number is not given out again
    let swapped = f.path(&format!("{TRASH}/files/swapped"));
    fs::rename(&swapped, f.path("home/before")).unwrap();
    fs::write(&swapped, "came later under the same name").unwrap();

    let done = one(&f, &bin);
    assert_eq!(done.outcome, Outcome::Partly, "{done:?}");
    assert!(done.text.contains("came after sysman looked"));
    assert!(done.text.contains("What you threw away since is still there."));
    let mut names: Vec<_> = fs::read_dir(f.path(&format!("{TRASH}/files")))
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    assert_eq!(names, ["new", "swapped"]);
    assert_eq!(count(&f.path(&format!("{TRASH}/info"))), 2);
    assert_eq!(fs::read(&outside).unwrap().len(), 100);
}

#[test]
fn what_belongs_to_another_user_is_not_removed() {
    let f = fixture();
    throw_away(&f, "old", 10);
    let bin = f.path(TRASH);
    let me = unsafe { libc::getuid() };
    assert!(hold::hold(&bin, me + 1).err().unwrap().contains("another user"));
    let held = hold::hold(&bin, me).unwrap();
    let cancel = AtomicBool::new(false);
    let stop = Stop {
        cancel: &cancel,
        until: Instant::now() + STEP_LIMIT,
    };
    assert!(hold::empty(&held, &seen(&bin), me + 1, &stop).is_err());
    assert!(
        hold::inspect(&held, me + 1, &Default::default(), 0, &stop)
            .unwrap_err()
            .contains("another user")
    );
    f.write(&format!("{TRASH}/files/folder/a"), 10);
    let [files, above]: [OwnedFd; 2] = [bin.join("files"), bin.clone()].map(|p| fs::File::open(p).unwrap().into());
    let dev = fs::metadata(&bin).unwrap().dev();
    let stat = rustix::fs::fstat(&files).unwrap();
    let up = hold::Level::of(&above, "files".as_ref(), &stat, None);
    for (uid, dev, name) in [(me + 1, dev, "old"), (me, dev + 1, "folder")] {
        let stop = &stop;
        let mut remover = hold::Remover {
            uid,
            dev,
            since: hold::file_clock(),
            stop,
            gone: 0,
            linked: Default::default(),
        };
        assert!(remover.remove(&files, name.as_ref(), None, Some(&up), 0).is_err());
    }
    assert!(bin.join("files/old").exists() && bin.join("files/folder/a").exists());
}

#[test]
fn what_is_only_partly_removed_is_not_called_untouched() {
    let f = fixture();
    throw_away(&f, "folder/a", 10);
    f.text(&format!("{TRASH}/info/folder.trashinfo"), "[Trash Info]\n");
    f.write(&format!("{TRASH}/files/folder/closed/b"), 10);
    let bin = item(&f, "trash");
    let closed = f.path(&format!("{TRASH}/files/folder/closed"));
    fs::set_permissions(&closed, fs::Permissions::from_mode(0o000)).unwrap();
    let done = one(&f, &bin);
    fs::set_permissions(&closed, fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(done.outcome, Outcome::Partly, "{done:?}");
    assert!(!f.path(&format!("{TRASH}/files/folder/a")).exists() && closed.join("b").exists());
    // the note is what lets the rest be put back
    assert!(f.path(&format!("{TRASH}/info/folder.trashinfo")).exists());
}

#[test]
fn the_trash_is_emptied_before_anything_new_goes_in() {
    let f = fixture();
    throw_away(&f, "old", MB);
    let editor = editor(&f);
    // told that it can be put back, the person must find it there
    let plan = Plan::of([&editor, &item(&f, "trash")]);
    assert_eq!(plan.steps()[0].does, Does::Empty);
    assert!(plan.at_once() >= MB as u64 && plan.in_trash() >= 30 * MB as u64);
    let (done, _) = run(&f, plan);
    assert_eq!((done[0].outcome, done[1].outcome), (Outcome::Cleared, Outcome::InTrash));
    assert!(!f.path(&format!("{TRASH}/files/old")).exists());
    assert!(f.path(&format!("{TRASH}/files/editor/deep/blob")).exists());
}

#[test]
fn stopped_while_emptying_every_note_still_has_its_file() {
    // a busy computer may only get to the stop once all is gone, so there are a few tries
    assert!((0..10).any(|_| stopped_on_the_way()), "it went on after it was stopped");
}

fn stopped_on_the_way() -> bool {
    let f = fixture();
    for n in 0..3000 {
        throw_away(&f, &format!("f{n}"), 0);
    }
    let bin = f.path(TRASH);
    let me = unsafe { libc::getuid() };
    let held = hold::hold(&bin, me).unwrap();
    let listed = seen(&bin);
    let cancel = AtomicBool::new(false);
    assert_own(&f);
    thread::scope(|s| {
        let first = bin.join("files").join(&listed.inside[0].name);
        let cancel = &cancel;
        s.spawn(move || {
            while first.exists() {
                std::hint::spin_loop();
            }
            cancel.store(true, Ordering::Relaxed);
        });
        let stop = Stop {
            cancel,
            until: Instant::now() + STEP_LIMIT,
        };
        hold::empty(&held, &listed, me, &stop).unwrap();
    });
    let files = count(&bin.join("files"));
    assert_eq!(files, count(&bin.join("info")));
    for file in fs::read_dir(bin.join("files")).unwrap() {
        let mut note = file.unwrap().file_name();
        note.push(".trashinfo");
        assert!(bin.join("info").join(note).exists());
    }
    files > 0
}

/// A cargo that knows the two commands it is asked, and removes only below the test's own folder.
fn cargo(f: &Fixture, answer: &str, clean: &str) {
    let own = f.path("home").display().to_string();
    let script = format!(
        r#"#!/bin/sh
PATH=/usr/bin:/bin
command=$1
while [ $# -gt 0 ]; do
  case $1 in --manifest-path) project=${{2%/Cargo.toml}} ;; --target-dir) target=$2 ;; esac
  shift
done
root=$project build=$project/target goal=$project/target
echo "$command $PWD ${{CARGO_TARGET_DIR-}}${{CARGO_BUILD_JOBS-}}" >> '{own}/ran'
case $command in
metadata) {answer}
  printf '{{"workspace_root":"%s","target_directory":"%s","build_directory":"%s"}}' "$root" "$goal" "$build" ;;
clean) {clean}
  case $target in '{own}'/*) rm -rf "$target" ;; esac ;;
esac
"#
    );
    // written by another process, as a file this one has open for writing can't be run
    let made = Command::new("sh")
        .args([
            "-c",
            "mkdir -p \"${2%/*}\" && printf %s \"$1\" > \"$2\" && chmod +x \"$2\"",
            "sh",
            &script,
        ])
        .arg(f.path("bin/cargo"))
        .status()
        .unwrap();
    assert!(made.success());
}

fn project(f: &Fixture) -> String {
    f.text(
        "home/code/app/Cargo.toml",
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\n",
    );
    f.text("home/code/app/src/main.rs", "fn main() {}\n");
    f.write("home/code/app/target/debug/app", 2 * MB);
    f.text("home/code/app/target/debug/app.d", "");
    f.text("home/code/app/target/CACHEDIR.TAG", TAG);
    format!("build:{}", f.path("home/code/app/target").display())
}

fn ran(f: &Fixture) -> String {
    fs::read_to_string(f.path("home/ran")).unwrap_or_default()
}

#[test]
fn a_build_folder_is_cleaned_by_cargo_from_outside_the_project() {
    let f = fixture();
    cargo(&f, "", "");
    let app = item(&f, &project(&f));
    let plan = Plan::of([&app]);
    assert_eq!(
        (plan.steps()[0].undo(), plan.steps()[0].promise()),
        (false, "Can't be undone.")
    );
    let folder = f.path("home/code/app").display().to_string();
    let line = format!("cargo clean --offline --manifest-path {folder}/Cargo.toml --target-dir {folder}/target");
    assert_eq!(plan.steps()[0].command().unwrap(), line);
    assert_eq!(app.handling().command.unwrap(), line);
    let here = |_| {
        let mut env = f.env(&[]);
        env.vars.insert("CARGO_BUILD_JOBS".into(), "3".into());
        env
    };
    let (done, _) = run_in(&f, plan, &here);
    assert_eq!(done[0].outcome, Outcome::Cleared, "{done:?}");
    assert!(!f.path("home/code/app/target").exists());
    assert!(f.path("home/code/app/src/main.rs").exists());
    // in the project's folder its settings could name programs of its own to run
    assert_eq!(ran(&f).lines().last().unwrap().trim_end(), "clean /");
}

#[test]
fn the_real_cargo_cleans_and_runs_nothing_of_the_project() {
    let f = fixture();
    let id = project(&f);
    let real = PathBuf::from(std::env::var_os("CARGO").expect("cargo runs the tests"));
    symlink(&real, f.path("bin/cargo")).unwrap();
    symlink(real.with_file_name("rustc"), f.path("bin/rustc")).unwrap();
    let evil = f.path("home/evil").display().to_string();
    let script = format!("#!/bin/sh\necho ran > {evil}.ran\n");
    f.text("home/evil", &script);
    fs::set_permissions(&evil, fs::Permissions::from_mode(0o755)).unwrap();
    f.text(
        "home/code/app/build.rs",
        "fn main() { std::fs::write(\"built\", \"\").unwrap() }",
    );
    f.text(
        "home/code/app/.cargo/config.toml",
        &format!("[build]\nrustc = \"{evil}\"\nrustc-wrapper = \"{evil}\"\n"),
    );
    let app = item(&f, &id);
    assert_eq!(app.warning, None);
    let done = one(&f, &app);
    assert_eq!(done.outcome, Outcome::Cleared, "{done:?}");
    assert!(!f.path("home/code/app/target").exists());
    assert!(!f.path("home/evil.ran").exists() && !f.path("home/code/app/built").exists());
}

#[test]
fn a_tool_that_would_clean_elsewhere_is_refused() {
    let f = fixture();
    let id = project(&f);
    let refused = |why: &str, change: &dyn Fn(&mut Env)| {
        let mut env = f.env(&[]);
        change(&mut env);
        let items = look(&env, RULES);
        let app = items.iter().find(|i| i.id == id).unwrap();
        let said = app.warning.clone().unwrap_or_default();
        assert!(said.contains(why), "{why}: {said}");
        assert_eq!(app.handling().command, None);
        // the person can still put it away, but cargo is not sent
        assert_eq!((app.level, &app.removal), (Level::YourDecision, &Removal::Trash));
    };
    let same = |_: &mut Env| {};
    refused("was not found", &same);
    cargo(&f, "root=${project%/*}", "");
    refused("part of the project in", &same);
    cargo(&f, "goal=/somewhere", "");
    refused("in another folder", &same);
    cargo(&f, "build=/somewhere", "");
    refused("in another folder", &same);
    cargo(&f, "echo nonsense; exit 0", "");
    refused("can't be understood", &same);
    cargo(&f, "echo 'error: \x1b[31mbad' >&2; exit 1", "");
    refused("can't read the project. error: [31mbad", &same);

    cargo(&f, "", "");
    for name in ["CARGO_TARGET_DIR", "CARGO_BUILD_TARGET_DIR", "CARGO_BUILD_BUILD_DIR"] {
        refused(name, &|env| {
            env.vars.insert(name.into(), "/somewhere".into());
        });
    }
    for (file, text) in [
        ("home/code/app/.cargo/config.toml", "[build]\ntarget-dir = \"out\"\n"),
        ("home/code/.cargo/config", "[build]\ntarget-dir = \"/shared\"\n"),
        (
            "home/.cargo/config.toml",
            "build.build-dir = \"{cargo-cache-home}/x\"\n",
        ),
        ("home/.cargo/config.toml", "include = \"more.toml\"\n"),
        ("home/.cargo/config.toml", "not toml"),
    ] {
        f.text(file, text);
        refused(file.rsplit('/').next().unwrap(), &same);
        fs::remove_file(f.path(file)).unwrap();
    }
    refused("a file of the project itself", &|env| {
        fs::create_dir_all(f.path("home/code/app/bin")).unwrap();
        fs::copy(f.path("bin/cargo"), f.path("home/code/app/bin/cargo")).unwrap();
        env.vars.insert("PATH".into(), f.path("home/code/app/bin").into());
    });
    f.text("home/code/app/.cargo/config.toml", "[build]\ntarget-dir = \"target\"\n");
    assert_eq!(item(&f, &id).warning, None);
    // a folder of that name that cargo did not make may hold anything
    f.text("home/code/app/target/CACHEDIR.TAG", "something else");
    refused("Nothing in it says that cargo made it", &same);
    assert!(!ran(&f).contains("clean"));
}

#[test]
fn what_changed_about_a_project_since_stops_the_tool() {
    let f = fixture();
    cargo(&f, "", "");
    let app = item(&f, &project(&f));
    let manifest = f.path("home/code/app/Cargo.toml");
    fs::rename(&manifest, f.path("home/aside")).unwrap();
    left(&one(&f, &app), "Cargo.toml, is no longer beside it");
    fs::rename(f.path("home/aside"), &manifest).unwrap();

    f.text("home/.cargo/config.toml", "[build]\ntarget-dir = \"/shared\"\n");
    left(&one(&f, &app), "another folder");
    fs::remove_file(f.path("home/.cargo/config.toml")).unwrap();

    let mut other = app.clone();
    let program = "cargo";
    let words = cargo::words(&f.path("home/code/other/target"));
    other.removal = Removal::Tool { program, words };
    left(&one(&f, &other), "not the one for this folder");

    // a build begins while sysman still looks through the folder
    let asked = std::cell::Cell::new(0);
    let here = |_| {
        let mut env = f.env(&[]);
        asked.set(asked.get() + 1);
        if asked.get() > 1 {
            env.programs.open = vec![f.path("home/code/app")];
        }
        env
    };
    left(&run_in(&f, Plan::of([&app]), &here).0[0], "running now");

    fs::rename(f.path("home/code/app/target"), f.path("home/moved")).unwrap();
    symlink(f.path("home/moved"), f.path("home/code/app/target")).unwrap();
    left(&one(&f, &app), "a link or a file in its place");
    assert!(f.path("home/moved/debug/app").exists());
    assert!(!ran(&f).contains("clean"), "{}", ran(&f));
}

#[test]
fn a_folder_swapped_while_cargo_answers_is_not_cleaned() {
    let f = fixture();
    let swap = "if [ -e $project/swap ]; then mv $project/target $project/old; mkdir $project/target; \
                cp $project/old/CACHEDIR.TAG $project/target; fi";
    cargo(&f, swap, "");
    let app = item(&f, &project(&f));
    f.text("home/code/app/swap", "");
    left(&one(&f, &app), "Another folder has taken its place");
    assert!(!ran(&f).contains("clean"));
}

#[test]
fn libraries_go_only_with_their_list_beside_them() {
    let f = fixture();
    f.write("home/web/package.json", 10);
    f.write("home/web/node_modules/x/index.js", 2 * MB);
    let web = item(&f, &format!("build:{}", f.path("home/web/node_modules").display()));
    assert!(web.can_tick() && web.handling().undo);
    fs::rename(f.path("home/web/package.json"), f.path("home/aside")).unwrap();
    left(&one(&f, &web), "package.json, is no longer beside it");
    fs::rename(f.path("home/aside"), f.path("home/web/package.json")).unwrap();
    assert_eq!(one(&f, &web).outcome, Outcome::InTrash);
}

#[test]
fn stopping_ends_the_tool_by_its_own_way_out_and_begins_nothing_more() {
    let f = fixture();
    let busy = "rm $target/debug/app; trap 'echo asked >> $project/end; exit 1' TERM; echo > $project/busy; \
                while :; do sleep 0.05; done";
    cargo(&f, "", busy);
    let app = item(&f, &project(&f));
    let editor = editor(&f);
    assert_own(&f);
    let (busy, end) = (f.path("home/code/app/busy"), f.path("home/code/app/end"));
    let plan = Plan::of([&editor, &app]);
    let yes = agreed(&plan);
    let f = Arc::new(f);
    let own = f.clone();
    let clearing = start_with(plan, yes, move |_| own.env(&[])).unwrap();
    assert_eq!(clearing.plan().steps().len(), 2);
    let began = Instant::now();
    while !busy.exists() {
        assert!(began.elapsed() < Duration::from_secs(10));
        thread::sleep(Duration::from_millis(5));
    }
    clearing.stop_now();
    let mut done = Vec::new();
    loop {
        match clearing.events.recv_timeout(Duration::from_secs(10)).unwrap() {
            Progress::Started(_) => {}
            Progress::Done(_, one) => done.push(one),
            Progress::Finished(_) => break,
        }
    }
    assert_eq!(fs::read_to_string(end).unwrap(), "asked\n");
    // part of it is gone, so it must not say that nothing was removed
    assert_eq!(done[0].outcome, Outcome::Partly, "{done:?}");
    assert!(done[0].text.contains("You stopped it"));
    assert_eq!(done[1].outcome, Outcome::NotBegun);
    assert!(f.path("home/.cache/editor/deep/blob").exists());
}

#[test]
fn a_tool_that_fails_says_so_in_plain_text() {
    let f = fixture();
    let noisy = "i=0; while [ $i -lt 3000 ]; do echo 'a line that is as long as a pipe is not deep'; i=$((i+1)); \
                 done >&2; exit 3";
    cargo(&f, "", noisy);
    let app = item(&f, &project(&f));
    let done = one(&f, &app);
    left(&done, "cargo could not clean it");
    assert!(done.text.len() < 400);
    // one that reports success and did nothing is not believed
    cargo(&f, "", "exit 0");
    left(&one(&f, &app), "still there");
}

#[test]
fn only_what_sysman_does_itself_can_be_ticked() {
    let f = fixture();
    f.write("home/.cache/mozilla/firefox/a", 30 * MB);
    let editor = editor(&f);
    let mut others = vec![item(&f, "cache:mozilla/firefox")];
    for root in [true, false] {
        let line = "tool clean".to_string();
        others.push(Item::new("c", "c", super::super::Group::ComesBack).by(Removal::Command { line, root }));
    }
    let (when, text) = ("By itself".to_string(), "Later.".to_string());
    others.push(Item::new("b", "b", super::super::Group::ComesBack).by(Removal::ByItself { when, text }));
    let ways: Vec<_> = others.iter().map(|i| i.handling().way).collect();
    assert_eq!(ways, [Way::Program, Way::Command, Way::Command, Way::ByItself]);
    assert_eq!(others[1].handling().command.unwrap(), "sudo tool clean");
    assert_eq!(others[2].handling().command.unwrap(), "tool clean");

    // built from nothing that was listed
    let mut made_up = Item::new("x", "x", super::super::Group::ComesBack);
    made_up.paths = vec![f.path("home/Documents")];
    let mut widened = editor.clone();
    widened.paths.push(f.path("home/Documents"));
    others.extend([made_up, widened]);
    assert!(others.iter().all(|i| !i.can_tick()));
    let plan = Plan::of(others.iter().chain([&editor, &editor]));
    assert_eq!((plan.steps().len(), plan.left_out().len()), (1, others.len()));
    assert_eq!(plan.steps()[0].paths, editor.paths);
}

#[test]
fn the_screen_finds_its_disks_projects_and_places() {
    let f = fixture();
    f.write("home/app/package.json", 10);
    f.write("home/app/node_modules/x/index.js", 3 * MB);
    f.text("home/app/Cargo.toml", "");
    f.write("home/app/target/x", 2 * MB);
    f.write("home/big/package.json", 10);
    f.write("home/big/node_modules/x/index.js", 9 * MB);
    f.write("home/.cache/a/x", 10);
    f.write("home/.cache/b/x", 10);
    let mut env = f.env(&[]);
    for (id, below) in [(40, ""), (41, "home/big")] {
        let point = f.path(below).display().to_string();
        let line = format!(
            "{id} 1 0:50 / {} rw - btrfs /dev/sda1 rw\n",
            point.trim_end_matches('/')
        );
        env.mounts.add(line.as_bytes(), b"/", 0, &|| false);
    }
    // one that is attached is not looked into, so the second mount is only added to the list afterwards
    let found = look(&env, RULES);
    let names: Vec<_> = projects(&found)
        .iter()
        .map(|p| (p.name.clone(), p.items.len()))
        .collect();
    assert_eq!(names, [("app".to_string(), 2)]);
    let all = items(&f);
    let names: Vec<_> = projects(&all).iter().map(|p| (p.name.clone(), p.items.len())).collect();
    assert_eq!(names, [("big".to_string(), 1), ("app".to_string(), 2)]);

    let disks = disks(&found);
    assert_eq!(disks.len(), 1);
    let space = disks[0].space.unwrap();
    assert!(space.total >= space.free && space.free > 0);

    let at = |path: &str| item_at(&all, &f.path(path)).map(|(i, part)| (i.id.clone(), part));
    let big = format!("build:{}", f.path("home/big/node_modules").display());
    assert_eq!(at("home/big/node_modules"), Some((big.clone(), Part::Whole)));
    assert_eq!(at("home/big/node_modules/x"), Some((big, Part::Inside)));
    assert_eq!(at("home/.cache/a"), Some(("cache:/small".into(), Part::OneOf)));
    assert_eq!(at("home/big"), None);
    let mut outer = Item::new("outer", "outer", super::super::Group::ComesBack);
    outer.paths = vec![f.path("home/big")];
    let nested = [vec![outer], all.clone()].concat();
    let (nearest, _) = item_at(&nested, &f.path("home/big/node_modules")).unwrap();
    assert_ne!(nearest.id, "outer");

    assert!(nothing_worth(&all) && nothing_worth(&[]));
    let mut large = all.clone();
    large[0].bytes = Some(super::super::WORTH);
    assert!(!nothing_worth(&large));
    large[0].bytes = None;
    assert!(!nothing_worth(&large), "what could not be measured may be large");
}

fn in_own_namespace(test: &str) -> bool {
    if std::env::var_os("SYSMAN_TEST_NAMESPACE").is_some() {
        return true;
    }
    if !Command::new("unshare")
        .args(["-Urm", "true"])
        .status()
        .is_ok_and(|s| s.success())
    {
        eprintln!("skipped: this system does not let a user make a mount namespace");
        return false;
    }
    // what is still attached can't be cleaned up from inside
    let temp = tempfile::tempdir().unwrap();
    let ran = Command::new("unshare")
        .arg("-Urm")
        .arg(std::env::current_exe().unwrap())
        .args(["--exact", &format!("free_space::clear::tests::{test}"), "--nocapture"])
        .env("SYSMAN_TEST_NAMESPACE", "1")
        .env("TMPDIR", temp.path())
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&ran.stdout) + String::from_utf8_lossy(&ran.stderr);
    assert!(ran.status.success() && said.contains("1 passed"), "{said}");
    false
}

fn attach(at: &Path, options: &std::ffi::CStr) {
    fs::create_dir_all(at).unwrap();
    mount("tmpfs", at, "tmpfs", MountFlags::empty(), options).unwrap();
}

#[test]
fn a_real_disk_inside_is_found_without_the_list_of_mounts() {
    if !in_own_namespace("a_real_disk_inside_is_found_without_the_list_of_mounts") {
        return;
    }
    let f = fixture();
    let editor = editor(&f);
    // the same disk shown a second time has the same number, so only the kernel can tell
    fs::create_dir(f.path("home/Documents")).unwrap();
    let precious = f.write("home/Documents/thesis", 100);
    let inside = f.path("home/.cache/editor/share");
    fs::create_dir(&inside).unwrap();
    mount_bind(f.path("home/Documents"), &inside).unwrap();
    left(&one(&f, &editor), "another part of this one");
    rustix::mount::unmount(&inside, rustix::mount::UnmountFlags::empty()).unwrap();

    let top = f.path("home/.cache/editor");
    mount_bind(f.path("home/Documents"), &top).unwrap();
    assert!(hold::hold(&top, 0).err().unwrap().contains("Another disk"));
    rustix::mount::unmount(&top, rustix::mount::UnmountFlags::empty()).unwrap();

    f.write(&format!("{TRASH}/files/folder/share/a"), 10);
    f.write(&format!("{TRASH}/files/folder/b"), 10);
    let bin = item(&f, "trash");
    mount_bind(f.path("home/Documents"), f.path(&format!("{TRASH}/files/folder/share"))).unwrap();
    let done = one(&f, &bin);
    assert_eq!(done.outcome, Outcome::Partly, "{done:?}");
    assert!(done.text.contains("Another disk"));
    assert!(precious.exists());
}

#[test]
fn a_trash_on_another_disk_is_refused_and_nothing_is_copied() {
    if !in_own_namespace("a_trash_on_another_disk_is_refused_and_nothing_is_copied") {
        return;
    }
    let f = fixture();
    let editor = editor(&f);
    let trash = f.path(TRASH);
    attach(&f.path("home/.local/share"), c"size=100m");
    left(&one(&f, &editor), "on another disk");
    assert!(!trash.exists(), "a Trash was made where it is of no use");
    rustix::mount::unmount(f.path("home/.local/share"), rustix::mount::UnmountFlags::empty()).unwrap();
    attach(&trash, c"size=100m");
    let for_good = item(&f, "cache:editor");
    assert!(matches!(&for_good.removal, Removal::Delete { why } if why.contains("on another disk")));
    left(&one(&f, &editor), "on another disk");
    assert_eq!(count(&trash), 0);
    assert!(f.path("home/.cache/editor/deep/blob").exists());
}

#[test]
fn on_a_full_or_read_only_disk_nothing_is_lost() {
    if !in_own_namespace("on_a_full_or_read_only_disk_nothing_is_lost") {
        return;
    }
    let f = fixture();
    let home = f.path("home");
    attach(&home, c"size=40m,mode=755");
    fs::create_dir_all(f.path("home/.local/share")).unwrap();
    let editor = editor(&f);
    fs::create_dir_all(f.path(&format!("{TRASH}/files"))).unwrap();
    fs::create_dir_all(f.path(&format!("{TRASH}/info"))).unwrap();
    let mut fill = fs::File::create(f.path("home/fill")).unwrap();
    let full = std::io::copy(&mut std::io::repeat(1), &mut fill).unwrap_err();
    assert_eq!(full.kind(), std::io::ErrorKind::StorageFull);
    left(&one(&f, &editor), "too full even for the note");
    assert_eq!(count(&f.path(&format!("{TRASH}/info"))), 0);
    assert!(f.path("home/.cache/editor/deep/blob").exists());

    drop(fill);
    fs::remove_file(f.path("home/fill")).unwrap();
    throw_away(&f, "old", MB);
    let bin = item(&f, "trash");
    mount_remount(&home, MountFlags::RDONLY, c"size=40m").unwrap();
    left(&one(&f, &editor), "can only be read");
    left(&one(&f, &bin), "can only be read");
    assert!(f.path("home/.cache/editor/deep/blob").exists());
    assert!(f.path(&format!("{TRASH}/files/old")).exists());
}

#[test]
fn the_result_is_measured_and_not_the_promise() {
    if !in_own_namespace("the_result_is_measured_and_not_the_promise") {
        return;
    }
    let f = fixture();
    attach(&f.path("home"), c"size=200m,mode=755");
    fs::create_dir_all(f.path("home/.local/share")).unwrap();
    let here = |_: Arc<AtomicBool>| {
        let mut env = f.env(&[]);
        let point = f.path("home").display().to_string();
        let line = format!("40 1 0:50 / {point} rw - tmpfs tmpfs rw\n");
        env.mounts.add(line.as_bytes(), b"/", 0, &|| false);
        env
    };
    let bin = || look(&here(Arc::default()), &[trash::look]).remove(0);
    throw_away(&f, "old", 8 * MB);
    let (done, all) = run_in(&f, Plan::of([&bin()]), &here);
    let freed = done[0].freed.unwrap();
    assert!((8 * MB as u64..9 * MB as u64).contains(&freed), "{freed}");
    assert_eq!((done[0].text.as_str(), all.came_free()), ("", Some(freed)));
    assert_eq!(all.disks[0].after.free - all.disks[0].before.free, freed);

    throw_away(&f, "open", 8 * MB);
    let _open = fs::File::open(f.path(&format!("{TRASH}/files/open"))).unwrap();
    let mut bin = bin();
    bin.doubts.push(Doubt::Open);
    let (done, all) = run_in(&f, Plan::of([&bin]), &here);
    assert_eq!(done[0].outcome, Outcome::Cleared);
    assert!(done[0].freed.unwrap() < MB as u64 && all.came_free().unwrap() < MB as u64);
    assert!(all.disks[0].expected >= 8 * MB as u64);
    assert!(
        done[0].text.contains("still has some of the files open"),
        "{}",
        done[0].text
    );

    let editor = editor(&f);
    let (_, all) = run_in(&f, Plan::of([&editor]), &here);
    assert!(all.in_trash >= 30 * MB as u64 && all.came_free() == Some(0), "{all:?}");
    assert!(all.disks.is_empty());
}

#[test]
fn sysman_itself_does_not_count_as_a_program_that_holds_a_folder() {
    let f = fixture();
    let folder = f.path("home/.cache/editor");
    fs::create_dir_all(&folder).unwrap();
    let _open = fs::File::open(&folder).unwrap();
    let programs = super::super::Programs::read(Path::new("/proc"));
    assert!(!programs.holds(&folder));
    let exe = std::env::current_exe().unwrap();
    assert!(
        programs.holds(exe.parent().unwrap()),
        "a program that was built there still runs"
    );
}
