use std::os::unix::fs::{PermissionsExt, symlink};
use std::os::unix::net::UnixListener;

use super::*;

struct Machine {
    dir: tempfile::TempDir,
}

impl Machine {
    fn new() -> Machine {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("home")).unwrap();
        Machine { dir }
    }

    fn at(&self, path: &str) -> PathBuf {
        self.dir.path().canonicalize().unwrap().join(path)
    }

    fn file(&self, path: &str, text: impl AsRef<[u8]>) -> PathBuf {
        let at = self.at(path);
        fs::create_dir_all(at.parent().unwrap()).unwrap();
        fs::write(&at, text).unwrap();
        at
    }

    fn aged(&self, path: &str, age: u64) {
        let at = self.file(path, "2026-12-30 10:00:00 INFO x\n");
        let when = std::time::SystemTime::now() - Duration::from_secs(age);
        File::options()
            .write(true)
            .open(at)
            .unwrap()
            .set_modified(when)
            .unwrap();
    }

    fn open(&self, pid: u32, fd: u32, target: &Path, flags: &str) {
        let proc = format!("proc/{pid}");
        self.file(&format!("{proc}/comm"), "some-daemon\n");
        self.file(&format!("{proc}/fdinfo/{fd}"), format!("pos:\t0\nflags:\t{flags}\n"));
        fs::create_dir_all(self.at(&format!("{proc}/fd"))).unwrap();
        symlink(target, self.at(&format!("{proc}/fd/{fd}"))).unwrap();
    }

    fn options(&self) -> Options {
        let home = self.at("home");
        Options {
            places: Places {
                root: self.at(""),
                config: home.join("conf"),
                cache: home.join(".cache"),
                data: home.join(".local/share"),
                state: home.join(".local/state"),
                runtime: self.at("run/user/1000"),
                home,
            },
            added: vec![],
            limit: Duration::from_secs(20),
        }
    }

    fn sources(&self) -> Vec<Source> {
        sources(&self.options()).sources
    }
}

const LINE: &str = "2026-12-30 10:00:00 INFO started\n";

fn names(s: &Source) -> Vec<String> {
    let name = |p: &Part| p.path.file_name().unwrap().to_string_lossy().into_owned();
    s.parts.iter().map(name).collect()
}

#[test]
fn one_file_is_looked_up_with_its_program_and_older_parts_and_without_the_rest() {
    let m = Machine::new();
    let log = m.file("var/log/nginx/shop.access.log", LINE);
    m.file("var/log/nginx/shop.access.log.1", LINE);
    m.file("var/log/pacman.log", LINE);
    let found = one(&log, &m.options()).unwrap();
    assert_eq!((found.program.as_str(), found.closed), ("nginx", None));
    assert_eq!(names(&found), ["shop.access.log", "shop.access.log.1"]);
    let gone = one(&m.at("var/log/gone.log"), &m.options()).unwrap();
    assert_eq!(
        gone.closed,
        Some(Why::Missing),
        "it says why instead of finding nothing"
    );
}

#[test]
fn known_programs_are_found_where_the_xdg_variables_point() {
    let m = Machine::new();
    m.file("home/conf/Code/logs/20261229T101112/main.log", LINE);
    m.file("home/conf/Code/logs/20261230T101112/main.log", LINE);
    m.file("home/conf/Code/logs/20261230T101112/window1/exthost/exthost.log", LINE);
    m.file("run/user/1000/hypr/abc_1767052800_1/hyprland.log", "ERR ]: x\n");
    m.file("run/user/1000/hypr/abc_1767052900_2/hyprland.log", "ERR ]: x\n");
    m.file("var/log/nginx/access.log", "x\n");
    m.file("var/log/nginx/error.log", "");
    m.file("home/conf/Notes/logs/main.log", LINE);
    let all = m.sources();
    let code: Vec<_> = all.iter().filter(|s| s.program == "VS Code").collect();
    assert_eq!(
        code.len(),
        2,
        "one source for each log, not for each start of the editor"
    );
    let main = code.iter().find(|s| s.path.ends_with("main.log")).unwrap();
    assert_eq!(main.parts.len(), 2);
    assert!(
        main.path.to_string_lossy().contains("20261230T"),
        "the newest run comes first"
    );
    assert_eq!(all.iter().filter(|s| s.program == "Hyprland").count(), 1);
    assert_eq!(
        all.iter().find(|s| s.program == "nginx").unwrap().format,
        Some(Format::Access)
    );
    assert!(
        all.iter().any(|s| s.program == "Notes"),
        "a program not in the table is named by its folder"
    );
    assert_eq!(all.len(), 5, "a log nobody ever wrote to is not worth a row");
}

#[test]
fn rotated_parts_belong_to_their_log_newest_first() {
    let m = Machine::new();
    m.aged("var/log/nginx/error.log", 10);
    m.aged("var/log/nginx/error.log.1", 100);
    m.aged("var/log/nginx/error.log.2.gz", 50);
    m.aged("var/log/nginx/error.log.10.gz", 60);
    m.aged("var/log/Xorg.0.log", 10);
    m.aged("var/log/Xorg.1.log", 10);
    m.aged("var/log/Xorg.0.log.old", 10);
    let all = m.sources();
    let nginx = all.iter().find(|s| s.program == "nginx").unwrap();
    assert_eq!(
        names(nginx),
        ["error.log", "error.log.1", "error.log.2.gz", "error.log.10.gz"],
        "by number: copying a folder changes the times"
    );
    assert_eq!(nginx.total(), nginx.size * 4);
    let mut xorg: Vec<_> = all.iter().filter(|s| s.program == "Xorg").map(names).collect();
    xorg.sort();
    assert_eq!(xorg, [vec!["Xorg.0.log", "Xorg.0.log.old"], vec!["Xorg.1.log"]]);
}

#[test]
fn files_held_open_for_writing_are_found_whatever_the_program() {
    let m = Machine::new();
    let log = m.file("srv/thing/app.log", "x\n");
    let odd = m.file("srv/thing/journal-of-events", LINE.repeat(3));
    let read = m.file("srv/thing/read.log", LINE);
    let notes = m.file("srv/thing/notes", "remember the milk\n");
    let cache = m.file("srv/x/target/debug/build.log", LINE);
    m.open(41, 5, &log, "0100002");
    m.open(41, 6, &odd, "0102001");
    m.open(41, 7, &read, "0100000");
    m.open(41, 8, &notes, "0102001");
    m.open(41, 9, &cache, "0102001");
    let mut found: Vec<_> = m.sources().into_iter().map(|s| (s.path.clone(), s)).collect();
    found.sort_by(|a, b| a.0.cmp(&b.0));
    let paths: Vec<_> = found.iter().map(|(p, _)| p).collect();
    assert_eq!(
        paths,
        [&log, &odd],
        "not what is only read, a text without times, or a build's output"
    );
    assert_eq!(found[0].1.found, [Found::Open(41)]);
    assert_eq!(found[0].1.program, "some-daemon");
}

#[test]
fn a_known_log_that_is_open_too_is_one_log() {
    let m = Machine::new();
    let log = m.file("run/user/1000/hypr/a_1/hyprland.log", LINE);
    m.open(41, 1, &log, "0102001");
    let found = m.sources();
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].found, [Found::Known, Found::Open(41)]);
    assert_eq!((found[0].parts.len(), found[0].program.as_str()), (1, "Hyprland"));
}

#[test]
fn a_path_that_means_another_file_inside_a_container_is_not_shown() {
    let m = Machine::new();
    let log = m.file("srv/app.log", LINE);
    m.open(41, 5, &log, "0102001");
    let fd = m.at("proc/41/fd/5");
    let other = m.file("srv/other", LINE);
    let w = Walk::new(&m.options());
    let places = m.options().places;
    let mut s = Search {
        walk: w,
        places: &places,
        logs: vec![],
        by_key: HashMap::new(),
        by_path: HashMap::new(),
        own: HashSet::new(),
    };
    let flags = libc::O_APPEND | libc::O_WRONLY;
    assert!(s.is_written_log(&log, &fd, flags, false));
    fs::remove_file(&fd).unwrap();
    symlink(other, &fd).unwrap();
    assert!(!s.is_written_log(&log, &fd, flags, false));
}

#[test]
fn a_database_that_names_its_files_log_is_left_out() {
    let m = Machine::new();
    let db = m.file("home/conf/Browser/logs/000003.log", LINE);
    m.file("home/conf/Browser/logs/CURRENT", "MANIFEST-000001\n");
    m.file("home/conf/Chat/logs/000004.log", LINE);
    m.file("home/conf/Chat/logs/MANIFEST-000001", "");
    m.open(7, 3, &db, "0102001");
    assert_eq!(
        m.sources(),
        [],
        "the lines look like a log, the files beside them say otherwise"
    );
    let mut o = m.options();
    o.added = vec![db];
    assert_eq!(
        sources(&o).sources[0].closed,
        Some(Why::Database),
        "named by the user: say why not"
    );
}

#[test]
fn what_is_not_text_or_not_a_file_is_left_out_unless_the_user_named_it() {
    let m = Machine::new();
    let bin = m.file("var/log/thing/state.log", [0u8, 1, 2, 3, 255, 254].repeat(200));
    m.file("var/log/btmp.log", LINE);
    m.file("etc/logrotate.d/btmp", format!("{} {{\n}}\n", "/var/log/btmp"));
    m.file("var/log/btmp", LINE);
    let _socket = UnixListener::bind(m.at("var/log/thing/s.log")).unwrap();
    let fifo = m.at("var/log/thing/f.log");
    let c = CString::new(fifo.as_os_str().as_bytes()).unwrap();
    assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0);
    let all = m.sources();
    assert_eq!(all.len(), 1, "{all:?}");
    assert!(
        all[0].path.ends_with("btmp.log"),
        "btmp itself can hold passwords typed as names"
    );
    let mut o = m.options();
    o.added = vec![bin, fifo.clone(), m.at("nowhere.log")];
    let l = sources(&o);
    let why = |end: &str| l.sources.iter().find(|s| s.path.ends_with(end)).unwrap().closed;
    assert_eq!(why("state.log"), Some(Why::Binary));
    assert_eq!(why("f.log"), Some(Why::NotAFile));
    assert_eq!(why("nowhere.log"), Some(Why::Missing));
    assert!(
        open_to_read(&fifo).is_err(),
        "and reading it does not wait for a writer"
    );
}

#[test]
fn an_unreadable_log_is_listed_as_such_and_so_is_an_unreadable_folder() {
    if unsafe { libc::geteuid() } == 0 {
        return;
    }
    let m = Machine::new();
    let log = m.file("var/log/fail2ban.log", LINE);
    fs::set_permissions(&log, fs::Permissions::from_mode(0o0)).unwrap();
    m.file("var/log/audit/audit.log", LINE);
    let folder = m.at("var/log/audit");
    fs::set_permissions(&folder, fs::Permissions::from_mode(0o0)).unwrap();
    let l = sources(&m.options());
    fs::set_permissions(&folder, fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(l.sources.len(), 1);
    assert_eq!(l.sources[0].closed, Some(Why::Denied));
    assert_eq!(
        l.closed,
        [folder],
        "nothing found there is not the same as nothing there"
    );
}

#[test]
fn network_and_fuse_mounts_are_not_touched_even_through_a_link() {
    let m = Machine::new();
    m.file("mnt/share/app.log", LINE);
    let link = m.at("home/app.log");
    symlink(m.at("mnt/share/app.log"), &link).unwrap();
    let at = m.at("mnt/share");
    let table = |kind: &str| format!("36 35 98:0 / {} rw - {kind} x rw\n", at.display());
    let mut o = m.options();
    o.added = vec![link];
    for (kind, closed) in [
        ("nfs4", Some(Why::Remote)),
        ("fuse.sshfs", Some(Why::Remote)),
        ("ext4", None),
    ] {
        m.file("proc/self/mountinfo", table(kind));
        assert_eq!(sources(&o).sources[0].closed, closed, "{kind}");
    }
}

#[test]
fn rotation_rules_give_logs_their_old_folder_and_their_program() {
    let m = Machine::new();
    m.file("etc/logrotate.conf", "weekly\ninclude /etc/logrotate.d\n");
    m.file(
        "etc/logrotate.d/shop",
        "# x\n\"/srv/my shop/*.log\"\n/srv/shop/out.txt {\n  olddir /srv/old\n  postrotate\n    [ -f /x ] && { kill; }\n }\n  endscript\n}\n/srv/two/b.log { daily }\n",
    );
    m.file("etc/logrotate.d/shop.rpmsave", "/srv/saved/z.log {\n}\n");
    m.file("srv/my shop/orders.log", LINE);
    m.file("srv/shop/out.txt", LINE);
    m.file("srv/old/out.txt.1", LINE);
    m.file("srv/two/b.log", LINE);
    m.file("srv/saved/z.log", LINE);
    let all = m.sources();
    assert_eq!(all.len(), 3, "{all:?}");
    assert!(all.iter().all(|s| s.program == "shop" && s.found == [Found::Rotation]));
    let out = all.iter().find(|s| s.path.ends_with("out.txt")).unwrap();
    assert_eq!(names(out), ["out.txt", "out.txt.1"]);
}

#[test]
fn units_that_write_to_files_are_found_with_their_specifiers() {
    let m = Machine::new();
    m.file(
        "home/conf/systemd/user/sync@.service",
        "[Service]\nStandardOutput=append:%h/out/%i.txt\nLogsDirectory=sync\n",
    );
    m.file(
        "etc/systemd/system/web.service.d/log.conf",
        "[Service]\nStandardError=file:/srv/web/errors\n",
    );
    m.file("home/out/photos.txt", LINE);
    m.file("home/.local/state/log/sync/run.log", LINE);
    m.file("home/.local/state/log/sync/state.bin", LINE);
    m.file("srv/web/errors", LINE);
    let mut found: Vec<_> = m
        .sources()
        .iter()
        .map(|s| (s.program.clone(), names(s)[0].clone()))
        .collect();
    found.sort();
    let pair = |a: &str, b: &str| (a.to_string(), b.to_string());
    assert_eq!(
        found,
        [
            pair("sync", "photos.txt"),
            pair("sync", "run.log"),
            pair("web", "errors")
        ]
    );
}

#[test]
fn a_folder_the_user_added_is_searched_to_a_limited_depth() {
    let m = Machine::new();
    m.file("data/a.log", LINE);
    m.file("data/1/2/3/b.log", LINE);
    m.file("data/1/2/3/4/c.log", LINE);
    m.file("data/node_modules/d.log", LINE);
    m.file("data/picture.png", LINE);
    let mut o = m.options();
    o.added = vec![m.at("data")];
    let mut found: Vec<_> = sources(&o).sources.iter().map(|s| names(s)[0].clone()).collect();
    found.sort();
    assert_eq!(found, ["a.log", "b.log"]);
}

#[test]
fn running_out_of_time_is_reported() {
    let m = Machine::new();
    m.file("var/log/pacman.log", LINE);
    let mut o = m.options();
    o.limit = Duration::ZERO;
    let l = sources(&o);
    assert!(l.cut_short && l.sources.is_empty());
}
