use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
use std::os::unix::net::UnixListener;

use rustix::fs::{CWD, mknodat};

use super::*;

const SOMEONE_ELSE: u32 = 4242;
/// Whoever runs the tests, no file here belongs to them.
const ROOT: u32 = 4343;

struct Place {
    dir: tempfile::TempDir,
    me: u32,
}

impl Place {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let me = fs::metadata(dir.path()).unwrap().uid();
        Self { dir, me }
    }

    fn at(&self, path: &str) -> PathBuf {
        self.dir.path().join(path)
    }

    fn write(&self, path: &str, text: &str, mode: u32) {
        let path = self.at(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, text).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(mode)).unwrap();
    }

    fn link(&self, to: impl AsRef<Path>, path: &str) {
        fs::create_dir_all(self.at(path).parent().unwrap()).unwrap();
        symlink(to, self.at(path)).unwrap();
    }

    fn files<'a>(&self, mounts: &'a Table, admin: u32) -> Files<'a> {
        Files::new(self.dir.path(), mounts, admin).unwrap()
    }

    fn mounts(&self, extra: &str) -> Table {
        let mut table = Table::new();
        let text = format!("1 0 8:1 / / rw - ext4 /dev/x rw\n{extra}");
        table.add(
            text.replace("ROOT", self.dir.path().to_str().unwrap()).as_bytes(),
            b"/",
            0,
            &|| false,
        );
        table
    }
}

fn read(files: &Files, dir: &str, name: &str, uid: u32) -> Result<String, Refused> {
    files
        .read(&files.dir(Path::new(dir))?, Path::new(name), uid)
        .map(|t| t.text)
}

#[test]
fn both_ways_of_opening_follow_no_link_and_leave_neither_the_folder_nor_its_mount() {
    let p = Place::new();
    p.write("home/ana/.ssh/keys", "hers", 0o600);
    p.write("home/bo/.ssh/keys", "his", 0o600);
    p.link("../bo/.ssh", "home/ana/linked");
    p.link("../../bo/.ssh/keys", "home/ana/.ssh/last");
    let home = fs::File::open(p.at("home/ana")).unwrap();
    let top = fs::File::open("/").unwrap();
    for look in [by_kernel, by_hand] {
        let at = |path: &str| look(home.as_fd(), Path::new(path), true).map(|fd| kind(&fstat(fd).unwrap()));
        assert_eq!(at(".ssh/keys"), Ok(FileType::RegularFile));
        assert_eq!(
            at(".ssh/last"),
            Ok(FileType::Symlink),
            "the link itself, not what it leads to"
        );
        assert_eq!(at("linked/keys"), Err(Errno::LOOP));
        assert_eq!(at("../bo/.ssh/keys"), Err(Errno::XDEV));
        let absolute = p.at("home/bo/.ssh/keys");
        assert_eq!(at(absolute.to_str().unwrap()), Err(Errno::XDEV));
        assert_eq!(at(".ssh/none"), Err(Errno::NOENT));
        let proc = |same_mount| look(top.as_fd(), Path::new("proc/version"), same_mount).map(drop);
        assert_eq!(
            proc(true),
            Err(Errno::XDEV),
            "a user can mount a filesystem of their own in their home"
        );
        assert_eq!(proc(false), Ok(()), "a home folder may be on a disk of its own");
    }
}

#[test]
fn only_regular_files_are_opened_and_a_link_is_not_followed() {
    let p = Place::new();
    p.write("home/ana/real", "text", 0o600);
    p.link("real", "home/ana/link");
    p.link("/dev/null", "home/ana/off");
    let _socket = UnixListener::bind(p.at("home/ana/socket")).unwrap();
    mknodat(
        CWD,
        p.at("home/ana/pipe"),
        FileType::Fifo,
        Mode::from_raw_mode(0o600),
        0,
    )
    .unwrap();
    let mounts = p.mounts("");
    let files = p.files(&mounts, ROOT);
    let read = |name| read(&files, "/home/ana", name, p.me);
    assert_eq!(read("real").as_deref(), Ok("text"));
    assert_eq!(read("link"), Err(Refused::Link));
    assert_eq!(read("off"), Err(Refused::Masked), "how a user turns an entry off");
    for name in ["pipe", "socket", "."] {
        assert_eq!(read(name), Err(Refused::NotAFile), "{name}");
    }
    let home = files.dir(Path::new("/home/ana")).unwrap();
    assert_eq!(files.names(&home, Path::new("link"), p.me), Err(Refused::Link));
    assert_eq!(files.names(&home, Path::new("real"), p.me), Err(Refused::NotAFile));
}

#[test]
fn a_file_of_someone_else_is_not_served_as_this_users() {
    let p = Place::new();
    p.write("home/bo/open", "world", 0o644);
    p.write("home/bo/private", "secret", 0o640);
    fs::create_dir(p.at("home/bo/folder")).unwrap();
    let mounts = p.mounts("");

    let files = p.files(&mounts, ROOT);
    assert_eq!(read(&files, "/home/bo", "open", SOMEONE_ELSE), Err(Refused::Foreign));
    let home = files.dir(Path::new("/home/bo")).unwrap();
    assert_eq!(
        files.names(&home, Path::new("folder"), SOMEONE_ELSE),
        Err(Refused::Foreign)
    );

    let files = p.files(&mounts, p.me);
    assert_eq!(read(&files, "/home/bo", "open", SOMEONE_ELSE).as_deref(), Ok("world"));
    assert_eq!(
        read(&files, "/home/bo", "private", SOMEONE_ELSE),
        Err(Refused::Foreign),
        "a hard link to a file only root may read, such as /etc/shadow"
    );
}

#[test]
fn a_crontab_kept_by_root_is_the_users_unless_it_has_a_second_name() {
    let p = Place::new();
    p.write("spool/bo", "his", 0o600);
    let mounts = p.mounts("");
    let files = p.files(&mounts, p.me);
    let spool = files.dir(Path::new("/spool")).unwrap().of_admin();
    let read = || files.read(&spool, Path::new("bo"), SOMEONE_ELSE).map(|t| t.text);
    assert_eq!(read().as_deref(), Ok("his"));
    fs::hard_link(p.at("spool/bo"), p.at("elsewhere")).unwrap();
    assert_eq!(read(), Err(Refused::Foreign), "cron does not run such a table either");
}

#[test]
fn what_was_checked_is_what_is_read_even_when_the_name_is_moved_in_between() {
    let p = Place::new();
    p.write("home/ana/keys", "hers", 0o600);
    p.write("home/bo/keys", "his", 0o600);
    let mounts = p.mounts("");
    let files = p.files(&mounts, ROOT);
    let home = files.dir(Path::new("/home/ana")).unwrap();
    let found = look(home.fd.as_fd(), Path::new("keys"), true).unwrap();
    fs::remove_file(p.at("home/ana/keys")).unwrap();
    p.link(p.at("home/bo/keys"), "home/ana/keys");
    assert_eq!(files.content(found, false, p.me).map(|t| t.text).as_deref(), Ok("hers"));
}

#[test]
fn a_file_over_the_limit_is_refused_whole() {
    let p = Place::new();
    p.write("home/ana/fits", &"x".repeat(MAX_FILE as usize), 0o600);
    p.write("home/ana/large", &"x".repeat(MAX_FILE as usize + 1), 0o600);
    let mounts = p.mounts("");
    let files = p.files(&mounts, ROOT);
    assert_eq!(
        read(&files, "/home/ana", "fits", p.me).map(|t| t.len()),
        Ok(MAX_FILE as usize)
    );
    assert_eq!(read(&files, "/home/ana", "large", p.me), Err(Refused::TooLarge));
    assert_eq!(
        read(&files, "/proc", "x", p.me),
        Err(Refused::Missing),
        "the fixture's own root, not the machine's"
    );
}

#[test]
fn a_file_its_owner_holds_a_lease_on_does_not_keep_the_helper_waiting() {
    let p = Place::new();
    p.write("home/ana/held", "text", 0o600);
    let held = fs::OpenOptions::new().write(true).open(p.at("home/ana/held")).unwrap();
    // SAFETY: only asks that the signal a broken lease sends, which would end the tests, be ignored.
    unsafe { libc::signal(libc::SIGIO, libc::SIG_IGN) };
    // SAFETY: held is an open file, and the command takes an integer.
    let leased = unsafe { libc::fcntl(held.as_raw_fd(), libc::F_SETLEASE, libc::F_WRLCK) };
    assert_eq!(leased, 0, "{}", std::io::Error::last_os_error());
    let mounts = p.mounts("");
    let started = std::time::Instant::now();
    assert_eq!(
        read(&p.files(&mounts, ROOT), "/home/ana", "held", p.me),
        Err(Refused::Busy)
    );
    assert!(started.elapsed().as_secs() < 5, "the kernel would wait 45 s");
}

#[test]
fn on_the_way_to_a_home_only_the_administrators_links_are_followed() {
    let p = Place::new();
    p.write("var/home/ana/keys", "hers", 0o600);
    p.link("var/home", "home");
    p.link("/home/../home", "again");
    p.link("loop", "loop");
    let mounts = p.mounts("");
    let trusted = p.files(&mounts, p.me);
    assert_eq!(read(&trusted, "/home/ana", "keys", p.me).as_deref(), Ok("hers"));
    assert_eq!(read(&trusted, "/again/ana", "keys", p.me).as_deref(), Ok("hers"));
    assert_eq!(read(&trusted, "/loop", "keys", p.me), Err(Refused::Link));
    let files = p.files(&mounts, ROOT);
    assert_eq!(
        read(&files, "/home/ana", "keys", p.me),
        Err(Refused::Link),
        "a user whose folder holds another's home could lead it anywhere"
    );
}

#[test]
fn a_folder_that_may_wait_for_a_server_is_not_touched() {
    let p = Place::new();
    p.write("far/ana/keys", "hers", 0o600);
    p.link("/far", "home");
    let mounts = p.mounts("2 1 0:50 / ROOT/far rw - nfs4 server:/ rw\n3 2 8:2 / ROOT/far/disk rw - ext4 /dev/y rw\n");
    let files = p.files(&mounts, p.me);
    for home in ["/far/ana", "/home/ana", "/far/disk"] {
        assert_eq!(read(&files, home, "keys", p.me), Err(Refused::Remote), "{home}");
    }
}

#[test]
fn a_home_the_service_hides_is_told_from_one_with_nothing_in_it() {
    let p = Place::new();
    p.write("root/keys", "", 0o600);
    let hidden = "/systemd/inaccessible/dir";
    let mounts = p.mounts(&format!(
        "2 1 0:25 {hidden} ROOT/home ro - tmpfs tmpfs ro\n3 1 0:25 {hidden} ROOT/root ro - tmpfs tmpfs ro\n"
    ));
    let files = p.files(&mounts, p.me);
    for home in ["/home/ana", "/root"] {
        assert_eq!(read(&files, home, "keys", p.me), Err(Refused::Hidden), "{home}");
    }
}

#[test]
fn a_folder_with_too_many_names_is_cut_and_says_so() {
    let p = Place::new();
    for n in 0..=MAX_NAMES {
        p.write(&format!("home/ana/full/{n}"), "", 0o600);
    }
    let mounts = p.mounts("");
    let files = p.files(&mounts, ROOT);
    let home = files.dir(Path::new("/home/ana")).unwrap();
    let (names, cut) = files.names(&home, Path::new("full"), p.me).unwrap();
    assert_eq!((names.len(), cut), (MAX_NAMES, true));
}
