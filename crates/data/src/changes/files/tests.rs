use std::os::unix::fs::{PermissionsExt, symlink};
use std::time::{Duration, SystemTime};

use super::*;

const HOUR: u64 = BUSY_WINDOW_US;
const DAY: u64 = 24 * HOUR;

fn put(root: &Path, path: &str) -> PathBuf {
    let path = root.join(path);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, "x").unwrap();
    path
}

fn age(path: &Path, ago: u64) {
    let at = SystemTime::UNIX_EPOCH + Duration::from_micros(now_us() - ago);
    fs::File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_modified(at)
        .unwrap();
}

fn lately() -> Range {
    Range {
        from: now_us() - DAY,
        to: now_us() + HOUR,
    }
}

fn walked(roots: &[&Path], home: Option<&Path>) -> Walked {
    let roots: Vec<PathBuf> = roots.iter().map(|r| r.to_path_buf()).collect();
    walk(&roots, home, lately(), now_us(), false, &|| false)
}

fn names(walked: &Walked, root: &Path) -> Vec<String> {
    let root = fs::canonicalize(root).unwrap();
    let mut names: Vec<String> = walked
        .found
        .iter()
        .map(|c| match &c.touches[0] {
            Thing::Path(p) => p.strip_prefix(&root).unwrap_or(p).to_string_lossy().into_owned(),
            other => panic!("{other:?}"),
        })
        .collect();
    names.sort();
    names
}

#[test]
fn a_file_time_says_only_when_it_last_changed() {
    let range = Range {
        from: 100 * DAY,
        to: 110 * DAY,
    };
    let at = |d: u64| d * DAY;
    let judged = |written, touched| changed(written, touched, range).map(|(w, k)| (w.from_us, w.to_us, k));
    assert_eq!(judged(at(105), at(105)), Some((at(105), at(105), Kind::FileWritten)));
    assert!(changed(at(105), at(105), range).unwrap().0.earlier_lost);
    assert_eq!(
        judged(at(50), at(105)),
        Some((at(105), at(105), Kind::FileMovedOrPermissions)),
        "an old file put in place or given other permissions now"
    );
    assert_eq!(
        judged(at(103), at(105)),
        Some((at(103), at(105), Kind::FileWritten)),
        "written on one day and touched on another: it may have arrived on either"
    );
    assert_eq!(
        judged(at(105), at(120)),
        Some((at(105), at(105), Kind::FileWritten)),
        "a later change of permissions does not hide the edit"
    );
    assert_eq!(judged(at(50), at(120)), None);
    assert_eq!(
        judged(at(130), at(130)),
        None,
        "changed again since: unknown, so nothing is claimed"
    );
    assert_eq!(
        judged(at(400), at(105)),
        Some((at(105), at(105), Kind::FileWritten)),
        "a written time in the future is a wrong clock, not a later change"
    );
}

#[test]
fn caches_databases_logs_and_locks_are_not_settings() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    for path in [
        "app/settings.conf",
        "app/GPUCache/data_0",
        "app/marked/CACHEDIR.TAG",
        "app/marked/deep/file.conf",
        "app/Local Storage/leveldb/CURRENT",
        "app/Local Storage/leveldb/MANIFEST-000001",
        "app/Local Storage/leveldb/000003.log",
        "app/logs/today.txt",
        "app/History",
        "app/History-journal",
        "app/state.sqlite",
        "app/app.lock",
        "app/SingletonLock",
        "app/.git/index",
        "app/hyprlock.conf",
    ] {
        put(root, path);
    }
    let out = walked(&[root], None);
    assert_eq!(names(&out, root), ["app/hyprlock.conf", "app/settings.conf"]);
    assert_eq!(out.unread, Vec::<String>::new());
}

#[test]
fn in_a_profile_full_of_databases_only_files_people_edit_count() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    for name in ["Cookies", "History", "Web Data"] {
        put(root, &format!("browser/Default/{name}"));
        put(root, &format!("browser/Default/{name}-journal"));
    }
    put(root, "browser/Default/Preferences");
    put(root, "browser/Default/Sessions/Tabs_1");
    put(root, "browser/Default/User/settings.json");
    put(root, "browser/flags.conf");
    let out = walked(&[root], None);
    assert_eq!(
        names(&out, root),
        ["browser/Default/User/settings.json", "browser/flags.conf"]
    );
}

#[test]
fn a_program_that_writes_all_the_time_is_left_out_by_name_but_a_burst_is_kept() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    for i in 0..30 {
        age(&put(root, &format!("busy/{i}.conf")), i * HOUR / 30);
        age(&put(root, &format!("edited/{i}.conf")), 1_000_000);
    }
    let out = walked(&[root], None);
    assert!(names(&out, root).iter().all(|n| n.starts_with("edited/")));
    assert_eq!(out.found.len(), 30, "files checked out together are what just changed");
    let left: Vec<_> = out.left_out.iter().map(|l| l.path.file_name().unwrap()).collect();
    assert_eq!(left, ["busy"]);
}

#[test]
fn links_are_followed_neither_round_nor_out_and_that_is_said() {
    let dir = tempfile::tempdir().unwrap();
    let home = fs::canonicalize(dir.path()).unwrap();
    let outside = tempfile::tempdir().unwrap();
    put(outside.path(), "secret.conf");
    let config = home.join("config");
    put(&config, "app/a.conf");
    put(&home, "dotfiles/hypr/hyprland.conf");
    put(&home, "dotfiles/one.toml");
    symlink("../..", config.join("app/loop")).unwrap();
    symlink(&home, config.join("whole-home")).unwrap();
    symlink("self", config.join("self")).unwrap();
    symlink("app", config.join("alias")).unwrap();
    symlink(outside.path(), config.join("out")).unwrap();
    symlink(outside.path(), home.join("hop")).unwrap();
    symlink("../hop", config.join("two-hops")).unwrap();
    symlink("../dotfiles/hypr", config.join("hypr")).unwrap();
    symlink("../dotfiles/one.toml", config.join("one.toml")).unwrap();
    symlink("../../dotfiles/hypr", config.join("app/deep")).unwrap();

    let out = walked(&[&config], Some(&home));
    assert_eq!(
        names(&out, &config),
        [
            "alias",
            "app/a.conf",
            "app/deep",
            "app/loop",
            "hypr/hyprland.conf",
            "one.toml",
            "out",
            "self",
            "two-hops",
            "whole-home",
        ],
        "a new link is a change itself; only a program's own settings folder in the home is entered through one"
    );
    let mut left: Vec<_> = out.left_out.iter().map(|l| l.path.file_name().unwrap()).collect();
    left.sort();
    assert_eq!(left, ["out", "two-hops", "whole-home"]);
}

#[test]
fn folders_that_may_not_be_read_are_named_and_the_rest_is_still_read() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    put(root, "open/a.conf");
    put(root, "closed/b.conf");
    fs::set_permissions(root.join("closed"), fs::Permissions::from_mode(0o000)).unwrap();
    let out = walked(&[root], None);
    fs::set_permissions(root.join("closed"), fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(names(&out, root), ["open/a.conf"]);
    assert_eq!(out.unread.len(), 1);
    assert!(out.unread[0].contains("closed"), "{:?}", out.unread);
    assert_eq!(out.left_out.len(), 1);
}

#[test]
fn a_walk_that_is_stopped_or_finds_no_folder_says_so() {
    let dir = tempfile::tempdir().unwrap();
    put(dir.path(), "a/b.conf");
    let roots = [dir.path().to_path_buf()];
    let stopped = walk(&roots, None, lately(), now_us(), false, &|| true);
    assert!(stopped.found.is_empty());
    assert_eq!(stopped.unread.len(), 1);
    let missing = walk(&[dir.path().join("none")], None, lately(), now_us(), false, &|| false);
    assert_eq!(missing.unread.len(), 1);
}

#[test]
fn a_kernel_file_system_is_not_a_network_one() {
    assert!(local(Path::new("/proc")).unwrap());
    assert!(local(Path::new("/nowhere")).is_err());
}

fn file(path: &str, us: u64) -> Change {
    Change::new(When::last(us, us), Kind::FileWritten, path, Source::FileTimes).touching(Thing::Path(path.into()))
}

#[test]
fn many_files_of_one_program_changed_together_are_one_change() {
    let root = PathBuf::from("/home/u/.config");
    let mut changes: Vec<Change> = (0..60)
        .map(|i| file(&format!("/home/u/.config/app/sub/{i}"), DAY + i))
        .collect();
    changes.push(file("/home/u/.config/app/settings", 2 * DAY));
    changes.push(file("/home/u/.config/other", DAY));
    group_in(&mut changes, &[root]);
    let mut short: Vec<_> = changes
        .iter()
        .map(|c| (c.name.as_str(), c.when.from_us, c.when.to_us, c.touches.len() + c.more))
        .collect();
    short.sort();
    assert_eq!(
        short,
        [
            ("/home/u/.config/app", DAY, DAY + 59, 60),
            ("/home/u/.config/app/settings", 2 * DAY, 2 * DAY, 1),
            ("/home/u/.config/other", DAY, DAY, 1),
        ],
        "an edit on another day stays apart"
    );
}

#[test]
fn files_written_along_with_packages_do_not_hide_a_change_made_by_hand() {
    let mut changes: Vec<Change> = (0..5).map(|i| file(&format!("/etc/p{i}/x"), DAY + i)).collect();
    for c in &mut changes {
        c.with_packages = true;
    }
    changes.push(file("/etc/ssh/sshd_config", DAY + 3));
    group(&mut changes);
    let mut short: Vec<_> = changes.iter().map(|c| (c.name.as_str(), c.with_packages)).collect();
    short.sort();
    assert_eq!(short, [("/etc", true), ("/etc/ssh/sshd_config", false)]);
}

#[test]
fn on_nixos_links_into_the_store_are_not_changed_settings() {
    let made = tempfile::tempdir().unwrap();
    put(made.path(), "real.conf");
    symlink("/nix/store/abc-etc/etc/hosts", made.path().join("hosts")).unwrap();
    symlink("/etc/static/profile", made.path().join("profile")).unwrap();
    symlink("/dev/null", made.path().join("masked")).unwrap();
    let found = |nixos| {
        let walked = walk(&[made.path().to_path_buf()], None, lately(), now_us(), nixos, &|| false);
        (names(&walked, made.path()), walked.left_out.len())
    };
    assert_eq!(found(true), (vec!["masked".to_owned(), "real.conf".to_owned()], 1));
    assert_eq!(found(false).0, ["hosts", "masked", "profile", "real.conf"]);
    assert_eq!(found(false).1, 3);
}
