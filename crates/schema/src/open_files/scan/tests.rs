use std::fmt::Write as _;
use std::io::{Seek, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, symlink};
use std::os::unix::net::UnixStream;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use rustix::fs::{MemfdFlags, memfd_create};
use rustix::mount::{MountFlags, UnmountFlags, mount, unmount};

use super::super::Place;
use super::*;

const ON: Stop<'static> = &|| false;
const REAL: &str = "/";
const READ: u32 = 0o100000;
const FOLDER: u32 = 0o200000;

struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

impl Running {
    fn start(command: &mut Command) -> Self {
        Self(command.stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap()).started()
    }

    /// Under load a new process is still seen as a copy of this one for a moment.
    fn started(mut self) -> Self {
        let own = std::env::current_exe().unwrap();
        let exe = format!("/proc/{}/exe", self.pid());
        until("the program runs", || {
            std::fs::read_link(&exe).is_ok_and(|exe| exe != own) || self.0.try_wait().unwrap().is_some()
        });
        self
    }

    fn pid(&self) -> u32 {
        self.0.id()
    }
}

fn sleep() -> Command {
    let mut c = Command::new("sleep");
    c.arg("60").stdin(Stdio::null());
    c
}

fn file_query(path: &Path) -> Query {
    let st = std::fs::metadata(path).unwrap();
    let dev = Dev(rustix::fs::major(st.dev()), rustix::fs::minor(st.dev()));
    Query::File { dev, ino: st.ino() }
}

fn folder_query(path: &Path) -> Query {
    let own = Table::own().unwrap();
    let (mount, _) = own.at(0, path.as_os_str().as_bytes()).unwrap();
    let inside = mount.inside(path.as_os_str().as_bytes()).unwrap();
    Query::Below(Place {
        mount: mount.id,
        fs: mount.fs,
        path: OsString::from_vec(inside).into(),
    })
}

fn uses(answer: &Answer, pid: u32) -> Vec<Use> {
    let of = answer.processes.iter().filter(|p| p.pid == pid);
    of.flat_map(|p| p.entries.iter().map(|e| e.used)).collect()
}

fn until(what: &str, mut done: impl FnMut() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(start.elapsed() < Duration::from_secs(20), "{what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn a_file_is_found_by_what_it_is_not_by_what_it_is_called() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("a");
    std::fs::write(&file, "x").unwrap();
    std::fs::hard_link(&file, dir.path().join("other name")).unwrap();
    std::fs::write(dir.path().join("b"), "x").unwrap();
    let holder = Running::start(sleep().stdin(File::open(dir.path().join("other name")).unwrap()));
    let bystander = Running::start(sleep().stdin(File::open(dir.path().join("b")).unwrap()));

    let found = users_of(Path::new(REAL), &file_query(&file), ON).unwrap();
    assert_eq!(uses(&found, holder.pid()), [Use::Read]);
    assert!(uses(&found, bystander.pid()).is_empty());
    let entry = &found.processes[0].entries[0];
    assert_eq!(
        entry.path,
        dir.path().join("other name"),
        "the name the process opened it by"
    );
    assert_eq!(found.processes[0].uid, Some(rustix::process::getuid().as_raw()));
}

#[test]
fn a_folder_is_used_by_who_works_in_it_or_has_something_below_it_open() {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path().canonicalize().unwrap();
    for d in ["used/deep", "used by name only"] {
        std::fs::create_dir_all(base.join(d)).unwrap();
    }
    std::fs::write(base.join("used/deep/log"), "").unwrap();
    std::fs::write(base.join("used by name only/log"), "").unwrap();
    let append = |p: &str| std::fs::OpenOptions::new().append(true).open(base.join(p)).unwrap();
    let worker = Running::start(sleep().current_dir(base.join("used")));
    let writer = Running::start(sleep().stdin(append("used/deep/log")));
    let neighbour = Running::start(sleep().stdin(append("used by name only/log")));

    let found = users_of(Path::new(REAL), &folder_query(&base.join("used")), ON).unwrap();
    assert_eq!(uses(&found, worker.pid()), [Use::Cwd]);
    assert_eq!(uses(&found, writer.pid()), [Use::Write]);
    assert!(
        uses(&found, neighbour.pid()).is_empty(),
        "a name that only starts the same is another folder"
    );
}

#[test]
fn a_running_program_and_the_libraries_it_maps_count_as_users() {
    let dir = tempfile::tempdir().unwrap();
    let program = dir.path().join("sleep");
    std::fs::copy("/usr/bin/sleep", &program).unwrap();
    let mut running = None;
    until("the copy starts", || {
        // until every other test's child has closed the copy it inherited, the kernel calls it busy
        running = Command::new(&program).arg("60").stdin(Stdio::null()).spawn().ok();
        running.is_some()
    });
    let running = Running(running.unwrap()).started();
    let mut libc = None;
    until("libc is mapped", || {
        let maps = std::fs::read_to_string(format!("/proc/{}/maps", running.pid())).unwrap_or_default();
        libc = maps
            .split_whitespace()
            .find(|w| w.contains("/libc.so"))
            .map(PathBuf::from);
        libc.is_some()
    });
    let found = users_of(Path::new(REAL), &file_query(&program), ON).unwrap();
    assert_eq!(
        uses(&found, running.pid()),
        [Use::Program],
        "once, not again as a mapping"
    );
    let found = users_of(Path::new(REAL), &file_query(&libc.unwrap()), ON).unwrap();
    assert_eq!(uses(&found, running.pid()), [Use::Mapped]);

    let size = std::fs::metadata(&program).unwrap().len();
    std::fs::remove_file(&program).unwrap();
    let left = deleted_held(Path::new(REAL), ON);
    let held = left
        .files
        .iter()
        .find(|f| f.path == program)
        .expect("the running program's file");
    assert_eq!((held.size, held.holders[0].pid), (size, running.pid()));
}

#[test]
fn space_is_held_once_by_files_with_no_name_left_and_only_by_those() {
    let dir = tempfile::tempdir_in(std::env::current_exe().unwrap().parent().unwrap()).unwrap();
    let at = |name: &str| dir.path().join(name);
    let full = |name: &str| {
        let mut f = File::options()
            .read(true)
            .write(true)
            .create_new(true)
            .open(at(name))
            .unwrap();
        f.write_all(&vec![7; 1 << 20]).unwrap();
        f.sync_all().unwrap();
        f
    };
    let (gone, _named, _linked) = (full("gone"), full("kept (deleted)"), full("first name"));
    let again = File::open(at("gone")).unwrap();
    std::fs::hard_link(at("first name"), at("second name")).unwrap();
    std::fs::remove_file(at("first name")).unwrap();
    std::fs::remove_file(at("gone")).unwrap();
    let memory = File::from(memfd_create("held in memory", MemfdFlags::CLOEXEC).unwrap());
    memory.set_len(1 << 20).unwrap();
    let child = Running::start(sleep().stdin(again.try_clone().unwrap()));

    let mut left = deleted_held(Path::new(REAL), ON);
    // every other test's child holds what it inherited until its own program starts
    until("the children of other tests have let go", || {
        let inherited = |f: &Held| f.path.starts_with(dir.path()) && f.holders.len() > 2;
        !left.files.iter().any(inherited) || {
            left = deleted_held(Path::new(REAL), ON);
            false
        }
    });
    let mine: Vec<&Held> = left.files.iter().filter(|f| f.path.starts_with(dir.path())).collect();
    let names: Vec<_> = mine.iter().map(|f| f.path.file_name().unwrap()).collect();
    assert_eq!(
        names,
        ["gone"],
        "one with a name left, or named like a deleted one, frees nothing when closed"
    );
    let mut pids: Vec<u32> = mine[0].holders.iter().map(|h| h.pid).collect();
    pids.sort();
    let mut both = [std::process::id(), child.pid()];
    both.sort();
    assert_eq!(pids, both, "each process once, though this one has it open twice");
    assert_eq!(mine[0].size, 1 << 20);
    assert!(mine[0].held >= 1 << 20 && !mine[0].memory && left.bytes >= mine[0].held);
    assert!(
        !left
            .files
            .iter()
            .any(|f| f.path.to_string_lossy().contains("held in memory"))
    );
    drop(gone);
}

#[test]
fn everything_a_process_has_open_is_listed_with_how_it_is_used() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("two\nlines");
    let mut log = File::create(&file).unwrap();
    log.write_all(b"hello").unwrap();
    log.rewind().unwrap();
    let (socket, _other) = UnixStream::pair().unwrap();
    let memory = File::from(memfd_create("shared", MemfdFlags::CLOEXEC).unwrap());
    let me = Proc::open(Path::new(REAL), std::process::id()).unwrap();

    let all = open_of(Path::new(REAL), me.pid, me.start_ticks, ON).unwrap();
    let entries = &all.processes[0].entries;
    let fd = |f: &dyn std::os::fd::AsRawFd| entries.iter().find(|e| e.fd == Some(f.as_raw_fd() as u32)).unwrap();
    let e = fd(&log);
    assert_eq!(
        (e.used, e.kind, e.size, e.deleted),
        (Use::Write, Kind::File, Some(5), Some(false))
    );
    assert_eq!(e.path, file);
    let inode = std::fs::read_link(format!("/proc/self/fd/{}", std::os::fd::AsRawFd::as_raw_fd(&socket))).unwrap();
    assert_eq!(fd(&socket).kind, Kind::Socket);
    assert_eq!(
        inode.to_str().unwrap(),
        format!("socket:[{}]", fd(&socket).ino.unwrap()),
        "to join with connections"
    );
    assert_eq!(
        (fd(&memory).kind, fd(&memory).path.to_str()),
        (Kind::Memory, Some("/memfd:shared"))
    );
    assert_eq!(entries.iter().filter(|e| e.used == Use::Program).count(), 1);
    assert!(entries.iter().any(|e| e.used == Use::Cwd && e.kind == Kind::Folder));

    let reused = open_of(Path::new(REAL), me.pid, me.start_ticks + 1, ON).unwrap_err();
    assert_eq!(
        reused.kind(),
        io::ErrorKind::NotFound,
        "another process with the same pid is not the one asked about"
    );
}

#[test]
fn processes_of_others_are_counted_when_they_may_not_be_read() {
    if rustix::process::getuid().is_root() || !Path::new("/proc/1").exists() {
        return eprintln!("skipped: needs an ordinary user and pid 1 in sight");
    }
    let init = Proc::open(Path::new(REAL), 1).unwrap();
    let refused = open_of(Path::new(REAL), 1, init.start_ticks, ON).unwrap_err();
    assert_eq!(refused.kind(), io::ErrorKind::PermissionDenied);
    assert!(deleted_held(Path::new(REAL), ON).missed.unread > 0);
}

struct Fake {
    root: tempfile::TempDir,
}

const HOST: &str = "20 1 8:1 / / rw - ext4 /dev/sda1 rw\n21 20 0:5 / /dev rw - devtmpfs dev rw\n";

impl Fake {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir(root.path().join("proc")).unwrap();
        Self { root }
    }

    fn path(&self, pid: u32, name: &str) -> PathBuf {
        self.root.path().join("proc").join(pid.to_string()).join(name)
    }

    fn process(&self, pid: u32, namespace: u32, mountinfo: &str) {
        for d in ["fd", "fdinfo", "ns"] {
            std::fs::create_dir_all(self.path(pid, d)).unwrap();
        }
        let stat = format!(
            "{pid} (a (b) c) S 1 1 1 0 -1 4194560 0 0 0 0 0 0 0 0 20 0 1 0 {} 1 1\n",
            pid * 10
        );
        std::fs::write(self.path(pid, "stat"), stat).unwrap();
        std::fs::write(self.path(pid, "status"), "Name:\tx\nUid:\t1000\t0\t0\t0\n").unwrap();
        std::fs::write(self.path(pid, "maps"), "").unwrap();
        std::fs::write(self.path(pid, "mountinfo"), mountinfo).unwrap();
        symlink(format!("mnt:[{namespace}]"), self.path(pid, "ns/mnt")).unwrap();
        symlink("/", self.path(pid, "root")).unwrap();
    }

    fn fd(&self, pid: u32, fd: u32, target: impl AsRef<Path>, flags: u32, mount: u32) {
        symlink(target, self.path(pid, &format!("fd/{fd}"))).unwrap();
        let info = format!("pos:\t0\nflags:\t0{flags:o}\nmnt_id:\t{mount}\nino:\t77\n");
        std::fs::write(self.path(pid, &format!("fdinfo/{fd}")), info).unwrap();
    }

    fn below(&self, mount: u32, fs: Dev, path: &str) -> Result<Answer, String> {
        let query = Query::Below(Place {
            mount,
            fs,
            path: path.into(),
        });
        users_of(self.root.path(), &query, ON)
    }
}

fn paths(answer: &Answer) -> Vec<(u32, String)> {
    let all = answer
        .processes
        .iter()
        .flat_map(|p| p.entries.iter().map(|e| (p.pid, e)));
    let mut out: Vec<_> = all
        .map(|(pid, e)| (pid, e.path.to_string_lossy().into_owned()))
        .collect();
    out.sort();
    out
}

#[test]
fn a_file_that_could_be_on_a_dead_server_is_never_looked_at() {
    // each link leads to a real file, so a stat would show as a size
    let real = tempfile::NamedTempFile::new().unwrap();
    let dir = real.path().parent().unwrap().to_str().unwrap();
    for fstype in ["nfs4", "cifs", "fuse.sshfs", "fuseblk", "somethingnew"] {
        let f = Fake::new();
        f.process(
            5,
            1,
            &format!("{HOST}30 20 0:44 /export {dir} rw - {fstype} server:/export rw\n"),
        );
        f.fd(5, 3, real.path(), READ, 30);
        f.fd(5, 4, format!("{dir}/x (deleted)"), READ, 30);
        f.fd(5, 5, dir, FOLDER, 30);
        symlink(real.path(), f.path(5, "cwd")).unwrap();
        symlink(real.path(), f.path(5, "exe")).unwrap();
        std::fs::write(
            f.path(5, "maps"),
            format!("1000-2000 r-xp 00000000 00:2c 9    {dir}/lib.so\n"),
        )
        .unwrap();

        let found = f.below(30, Dev(0, 44), "/export").unwrap();
        let entries = &found.processes[0].entries;
        assert_eq!(entries.len(), 6, "{fstype}: found by name all the same");
        for e in entries {
            assert_eq!((e.size, e.dev), (None, Some(Dev(0, 44))), "{fstype}: {e:?}");
        }
        let fd = |n| entries.iter().find(|e| e.fd == Some(n)).unwrap();
        assert_eq!(
            (fd(3).ino, fd(5).kind),
            (Some(77), Kind::Folder),
            "what fdinfo tells without asking the server"
        );
        assert_eq!(fd(4).deleted, None, "it may just be called that");
        let left = deleted_held(f.root.path(), ON);
        assert_eq!((left.files.len(), left.missed.unchecked), (0, 1));

        // lazily unmounted: no longer in any mountinfo, and just as dead
        let g = Fake::new();
        g.process(5, 1, HOST);
        g.fd(5, 3, real.path(), READ, 30);
        let found = users_of(g.root.path(), &file_query(real.path()), ON).unwrap();
        assert_eq!(
            (found.processes.len(), found.missed.unchecked),
            (0, 1),
            "not said to be unused"
        );
    }
}

#[test]
fn a_folder_is_recognised_through_bind_mounts_containers_and_mounts_inside_it() {
    let f = Fake::new();
    let host = format!(
        "{HOST}25 20 8:17 / /home/a/usb rw - vfat /dev/sdb1 rw\n26 20 8:1 /home/a /mnt/b rw - ext4 /dev/sda1 rw\n"
    );
    f.process(5, 1, &host);
    f.fd(5, 3, "/home/a/x", READ, 20);
    f.fd(5, 4, "/home/ab/x", READ, 20);
    f.fd(5, 5, "/mnt/b/y", READ, 26);
    f.fd(5, 6, "/home/a/usb/z", READ, 25);
    f.process(
        6,
        2,
        "90 80 0:60 / / rw - overlay overlay rw\n91 90 8:1 /home/a/data /data rw - ext4 /dev/sda1 rw\n",
    );
    f.fd(6, 3, "/data/db", READ, 91);
    f.fd(6, 4, "/home/a/x", READ, 90);
    let found = f.below(20, Dev(8, 1), "/home/a").unwrap();
    let want = [(5, "/home/a/usb/z"), (5, "/home/a/x"), (5, "/mnt/b/y"), (6, "/data/db")];
    assert_eq!(paths(&found), want.map(|(pid, p)| (pid, p.to_string())));
    let stick = f.below(25, Dev(8, 17), "/").unwrap();
    assert_eq!(paths(&stick), [(5, "/home/a/usb/z".to_string())]);
    assert!(
        f.below(25, Dev(8, 33), "/").is_err(),
        "a mount number taken over by another filesystem"
    );
}

#[test]
fn a_descriptor_passed_on_by_a_service_in_its_own_namespace_is_still_placed() {
    let f = Fake::new();
    f.process(900, 1, HOST);
    f.fd(900, 3, "/dev/null", 2, 51);
    // like a login service: its links may not be read here, but its mounts may
    f.process(
        4,
        2,
        "50 40 8:1 / / rw - ext4 /dev/sda1 rw\n51 50 0:5 / /dev rw - devtmpfs dev rw\n",
    );
    std::fs::remove_file(f.path(4, "ns/mnt")).unwrap();
    let null = Query::Device {
        block: false,
        numbers: vec![Dev(1, 3)],
        filesystems: Vec::new(),
    };
    let found = users_of(f.root.path(), &null, ON).unwrap();
    assert_eq!(paths(&found), [(900, "/dev/null".to_string())]);
    assert_eq!(found.missed.unchecked, 0);
}

#[test]
fn a_device_is_found_by_number_and_a_disk_by_its_filesystem_too() {
    let f = Fake::new();
    let usb = format!("{HOST}25 20 8:17 / /usb rw - vfat /dev/sdb1 rw\n");
    f.process(5, 1, &usb);
    f.fd(5, 3, "/dev/null", 2, 21);
    f.fd(5, 4, "/dev/zero", 2, 21);
    f.fd(5, 5, "/usb/film", READ, 25);
    let ask = |block, numbers: &[Dev], filesystems: &[Dev]| {
        let (numbers, filesystems) = (numbers.to_vec(), filesystems.to_vec());
        paths(
            &users_of(
                f.root.path(),
                &Query::Device {
                    block,
                    numbers,
                    filesystems,
                },
                ON,
            )
            .unwrap(),
        )
    };
    assert_eq!(ask(false, &[Dev(1, 3)], &[]), [(5, "/dev/null".to_string())]);
    assert!(
        ask(true, &[Dev(1, 3)], &[]).is_empty(),
        "block and character devices are numbered separately"
    );
    assert_eq!(ask(true, &[Dev(8, 17)], &[Dev(8, 17)]), [(5, "/usb/film".to_string())]);
}

#[test]
fn a_kernel_without_inodes_in_fdinfo_is_enough() {
    // Linux before 5.14, such as Debian 11
    let real = tempfile::NamedTempFile::new().unwrap();
    let f = Fake::new();
    f.process(5, 1, HOST);
    f.fd(5, 3, real.path(), READ, 20);
    std::fs::write(f.path(5, "fdinfo/3"), "pos:\t0\nflags:\t0100002\nmnt_id:\t20\n").unwrap();
    let found = users_of(f.root.path(), &file_query(real.path()), ON).unwrap();
    assert_eq!(uses(&found, 5), [Use::ReadWrite]);
}

#[test]
fn a_cut_answer_says_so_and_one_busy_process_hides_no_other() {
    let f = Fake::new();
    for pid in [5, 6, 7] {
        f.process(pid, 1, HOST);
    }
    let busy = MAX_ENTRIES as u32 + 2000;
    (0..busy).for_each(|n| f.fd(6, n, "/data/x", READ, 20));
    f.fd(5, 3, "/data/y", READ, 20);
    f.fd(7, 3, "/data/y", READ, 20);
    let found = f.below(20, Dev(8, 1), "/data").unwrap();
    let sizes: Vec<_> = found
        .processes
        .iter()
        .map(|p| (p.pid, p.entries.len(), p.total))
        .collect();
    assert_eq!(sizes[0], (5, 1, None));
    assert_eq!(sizes[2], (7, 1, None));
    assert_eq!((sizes[1].0, sizes[1].2), (6, Some(u64::from(busy))));
    assert!(
        sizes[1].1 >= MAX_ENTRIES / 2 && sizes[1].1 <= MAX_ENTRIES - 2,
        "{sizes:?}"
    );
    assert_eq!(found.total, Some(u64::from(busy) + 2));

    let long = format!("/data/{}", "n".repeat(4000));
    f.process(8, 1, HOST);
    (0..3000).for_each(|n| f.fd(8, n, &long, READ, 20));
    let all = open_of(f.root.path(), 8, 80, ON).unwrap();
    let json = serde_json::to_string(&all).unwrap();
    assert!(
        json.len() <= MAX_BYTES + 1000 && all.total == Some(3001),
        "{} {:?}",
        json.len(),
        all.total
    );
}

#[test]
fn the_largest_deleted_files_survive_a_cut_and_the_sum_counts_them_all() {
    let file = |ino: u64, name: String, memory| Held {
        path: name.into(),
        dev: Dev(8, 1),
        ino,
        size: ino,
        held: ino,
        memory,
        holders: Vec::new(),
        more_holders: 0,
    };
    let holder = |pid| Holder {
        pid,
        start_ticks: 1,
        uid: None,
    };
    let mut found = Leftovers::default();
    let count = 5 * MAX_ENTRIES as u64;
    for ino in 1..=count {
        found.add(file(ino, format!("/f{ino}"), false), holder(1));
    }
    (2..MAX_HOLDERS as u32 + 6).for_each(|pid| found.add(file(count, String::new(), false), holder(pid)));
    found.add(file(count + 1, "/dev/shm/x".into(), true), holder(1));
    let answer = found.answer(Missed::default());
    assert_eq!(answer.total, Some(count + 1));
    assert_eq!(
        answer.bytes,
        count * (count + 1) / 2,
        "each once, and memory is not disk space"
    );
    assert_eq!((answer.files[0].ino, answer.files[1].ino), (count + 1, count));
    assert_eq!(
        (answer.files[1].holders.len(), answer.files[1].more_holders),
        (MAX_HOLDERS, 5)
    );
    assert!(answer.files.len() <= MAX_ENTRIES);
}

#[test]
fn stopping_ends_the_walk_and_says_how_much_is_missing() {
    let f = Fake::new();
    for pid in 1..=20 {
        f.process(pid, 1, HOST);
        f.fd(pid, 3, "/data/x", READ, 20);
    }
    let left = std::cell::Cell::new(30u32);
    let soon = || left.replace(left.get().saturating_sub(1)) == 0;
    let query = Query::Device {
        block: true,
        numbers: Vec::new(),
        filesystems: vec![Dev(8, 1)],
    };
    let found = users_of(f.root.path(), &query, &soon).unwrap();
    assert!(found.missed.unreached > 0 && !found.processes.is_empty());
    let whole = found.processes.len() as u64 + found.missed.unreached;
    assert!((20..=21).contains(&whole), "{whole}");
    assert!(found.processes.iter().any(|p| p.pid == 20), "the newest come first");
}

#[test]
fn only_processes_that_can_hold_files_are_counted_as_unread() {
    let f = Fake::new();
    for (pid, state, flags, threads) in [(2, "S", 2129984, 1), (3, "Z", 4194560, 1), (4, "Z", 4194560, 3)] {
        f.process(pid, 1, HOST);
        let stat = format!("{pid} (x) {state} 1 1 1 0 -1 {flags} 0 0 0 0 0 0 0 0 20 0 {threads} 0 9 1 1\n");
        std::fs::write(f.path(pid, "stat"), stat).unwrap();
    }
    let missed = deleted_held(f.root.path(), ON).missed;
    assert_eq!(
        missed.unread, 1,
        "threads that outlive the first one keep its files, out of sight"
    );
    assert!(missed.hidden, "no pid 1: hidepid");
    f.process(1, 1, HOST);
    assert!(!deleted_held(f.root.path(), ON).missed.hidden);
}

#[test]
fn names_survive_the_kernels_escapes_and_json() {
    let map =
        Map::parse(b"7f0-7f8 r-xp 00000000 fd:0a 12                         /a b\\012c\\134 (deleted)\n").unwrap();
    assert_eq!((map.range, map.dev, map.ino), ((0x7f0, 0x7f8), Dev(0xfd, 10), 12));
    assert_eq!(map.name, b"/a b\nc\\134 (deleted)", "only a newline is escaped there");
    assert!(Map::parse(b"7f0-7f8 rw-p 00000000 00:00 0 \n").is_none());

    let mut table = Table::default();
    let view = table.add(
        b"9 1 8:1 /a\\040b /mnt\\134x rw shared:1 - ext4 /dev/sda1 rw\n".as_slice(),
        b"/",
        0,
        ON,
    );
    let (mount, _) = table.at(view, b"/mnt\\x/f").unwrap();
    assert_eq!(mount.inside(b"/mnt\\x/f").unwrap(), b"/a b/f");

    for name in [&b"/plain"[..], b"/new\nline", b"/not utf-8 \xff"] {
        let place = Place {
            mount: 1,
            fs: Dev(8, 1),
            path: OsString::from_vec(name.to_vec()).into(),
        };
        let json = serde_json::to_string(&place).unwrap();
        assert_eq!(serde_json::from_str::<Place>(&json).unwrap(), place, "{json}");
    }
}

fn in_own_namespace(test: &str) -> bool {
    if std::env::var_os("SYSMAN_TEST_NAMESPACE").is_some() {
        return true;
    }
    if !Command::new("unshare")
        .args(["-Urm", "mount", "--bind", "/tmp", "/tmp"])
        .status()
        .is_ok_and(|s| s.success())
    {
        eprintln!("skipped: this system does not let a user make a mount namespace");
        return false;
    }
    let ran = Command::new("unshare")
        .arg("-Urm")
        .arg(std::env::current_exe().unwrap())
        .args(["--exact", &format!("open_files::scan::tests::{test}"), "--nocapture"])
        .env("SYSMAN_TEST_NAMESPACE", "1")
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&ran.stdout) + String::from_utf8_lossy(&ran.stderr);
    assert!(ran.status.success() && said.contains("1 passed"), "{said}");
    false
}

/// Nothing that waits for the filesystem can be killed, this process included, until it is taken away by force.
struct Dead(PathBuf);

impl Drop for Dead {
    fn drop(&mut self) {
        let _ = unmount(&self.0, UnmountFlags::FORCE | UnmountFlags::DETACH);
    }
}

/// Answers what is needed to open and enter the root folder, and never a `stat`.
fn dead_filesystem(at: &Path) -> Option<Dead> {
    const INIT: u32 = 26;
    const LOOKUP: u32 = 1;
    const GETATTR: u32 = 3;
    let mut device = File::options().read(true).write(true).open("/dev/fuse").ok()?;
    let mut options = String::new();
    let fd = std::os::fd::AsRawFd::as_raw_fd(&device);
    write!(options, "fd={fd},rootmode=40000,user_id=0,group_id=0").unwrap();
    let options = std::ffi::CString::new(options).unwrap();
    mount("dead", at, "fuse", MountFlags::empty(), options.as_c_str()).ok()?;
    std::thread::spawn(move || {
        let mut request = vec![0; 1 << 17];
        while device.read(&mut request).is_ok_and(|n| n >= 40) {
            let word = |i: usize| u32::from_ne_bytes(request[i..i + 4].try_into().unwrap());
            let (operation, unique) = (word(4), request[8..16].to_vec());
            if operation == GETATTR {
                continue;
            }
            let mut body = Vec::new();
            if operation == INIT {
                body.extend([7u32, 31, 4096, 0, 0, 4096].map(u32::to_ne_bytes).concat());
                body.resize(64, 0);
            }
            let error: i32 = match operation {
                INIT => 0,
                LOOKUP => -2,
                _ => -38,
            };
            let mut reply = (16 + body.len() as u32).to_ne_bytes().to_vec();
            reply.extend(error.to_ne_bytes());
            reply.extend(unique);
            reply.extend(body);
            let _ = device.write_all(&reply);
        }
    });
    Some(Dead(at.to_path_buf()))
}

#[test]
fn a_filesystem_that_never_answers_does_not_stop_the_walk() {
    if !in_own_namespace("a_filesystem_that_never_answers_does_not_stop_the_walk") {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let dead = dir.path().canonicalize().unwrap();
    // a dropped folder would be removed, which asks the dead filesystem
    std::mem::forget(dir);
    let beside = tempfile::NamedTempFile::new().unwrap();
    let Some(_trap) = dead_filesystem(&dead) else {
        return eprintln!("skipped: this system does not let a user mount a FUSE filesystem");
    };
    let inside = Running::start(sleep().current_dir(&dead).stdin(File::open(&dead).unwrap()));
    let other = Running::start(sleep().stdin(File::open(beside.path()).unwrap()));

    fn within<T: Send + 'static>(time: u64, work: impl FnOnce() -> T + Send + 'static) -> Option<T> {
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || tx.send(work()));
        rx.recv_timeout(Duration::from_millis(time)).ok()
    }
    let cwd = format!("/proc/{}/cwd", inside.pid());
    assert!(within(500, move || std::fs::metadata(cwd)).is_none(), "the trap is set");

    let folder = folder_query(&dead);
    let found = within(10_000, move || users_of(Path::new(REAL), &folder, ON))
        .expect("an answer")
        .unwrap();
    let mut used = uses(&found, inside.pid());
    used.sort_by_key(|u| *u as u8);
    assert_eq!(used, [Use::Read, Use::Cwd]);
    let file = file_query(beside.path());
    let found = within(10_000, move || users_of(Path::new(REAL), &file, ON))
        .expect("an answer")
        .unwrap();
    assert_eq!(uses(&found, other.pid()), [Use::Read], "and the rest is still found");
    assert!(within(10_000, || deleted_held(Path::new(REAL), ON)).is_some());
    drop((inside, other));
}

#[test]
fn a_container_with_the_folder_mounted_elsewhere_is_a_user_of_it() {
    if !in_own_namespace("a_container_with_the_folder_mounted_elsewhere_is_a_user_of_it") {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path().canonicalize().unwrap();
    for d in ["data", "container"] {
        std::fs::create_dir(base.join(d)).unwrap();
    }
    std::fs::write(base.join("data/db"), "x").unwrap();
    let script = "mount --bind data container && cd / && exec 3<\"$0/container/db\" && exec sleep 60";
    let container = Running::start(
        Command::new("unshare")
            .args(["-m", "sh", "-c", script])
            .arg(&base)
            .current_dir(&base)
            .stdin(Stdio::null()),
    );
    let link = format!("/proc/{}/fd/3", container.pid());
    until("the container has the file open", || {
        std::fs::read_link(&link).is_ok_and(|l| l.ends_with("container/db"))
    });
    for query in [folder_query(&base.join("data")), file_query(&base.join("data/db"))] {
        let found = users_of(Path::new(REAL), &query, ON).unwrap();
        assert_eq!(uses(&found, container.pid()), [Use::Read], "{query:?}");
        let of = found.processes.iter().find(|p| p.pid == container.pid()).unwrap();
        assert_eq!(
            of.entries[0].path,
            base.join("container/db"),
            "as the container sees it"
        );
    }
}

#[test]
#[ignore = "measures this machine's processes; run with --release --nocapture"]
fn measure() {
    let time = |what: &str, work: &mut dyn FnMut() -> String| {
        let mut times: Vec<Duration> = Vec::new();
        let mut said = String::new();
        for _ in 0..7 {
            let t = Instant::now();
            said = work();
            times.push(t.elapsed());
        }
        times.sort();
        println!("{what}: median {:?}, worst {:?}; {said}", times[3], times[6]);
    };
    let real = Path::new(REAL);
    let about = |a: Answer| {
        let entries: usize = a.processes.iter().map(|p| p.entries.len()).sum();
        format!(
            "{} processes, {entries} entries, total {:?}, {:?}",
            a.processes.len(),
            a.total,
            a.missed
        )
    };
    let exe = file_query(&std::env::current_exe().unwrap());
    let null = Query::Device {
        block: false,
        numbers: vec![Dev(1, 3)],
        filesystems: Vec::new(),
    };
    let top = folder_query(real);
    let usr = folder_query(Path::new("/usr"));
    for (name, q) in [("file", exe), ("device", null), ("folder /usr", usr), ("mount /", top)] {
        time(&format!("users_of {name}"), &mut || {
            about(users_of(real, &q, ON).unwrap())
        });
    }
    time("deleted_held", &mut || {
        let d = deleted_held(real, ON);
        format!("{} files, total {:?}, {:?}", d.files.len(), d.total, d.missed)
    });
    let limit = rustix::process::getrlimit(rustix::process::Resource::Nofile);
    let raised = rustix::process::Rlimit {
        current: limit.maximum,
        ..limit
    };
    rustix::process::setrlimit(rustix::process::Resource::Nofile, raised).unwrap();
    let file = tempfile::NamedTempFile::new().unwrap();
    let held: Vec<File> = (0..50_000).map(|_| File::open(file.path()).unwrap()).collect();
    let me = Proc::open(real, std::process::id()).unwrap();
    time("open_of with 50,000 descriptors", &mut || {
        about(open_of(real, me.pid, me.start_ticks, ON).unwrap())
    });
    let q = file_query(file.path());
    time("users_of file with 50,000 descriptors", &mut || {
        about(users_of(real, &q, ON).unwrap())
    });
    drop(held);
}
