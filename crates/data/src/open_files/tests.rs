use std::io::{BufRead, BufReader};
use std::os::unix::fs::symlink;
use std::os::unix::net::{UnixListener, UnixStream};

use schema::open_files::{Held, Process};
use serde_json::json;

use super::*;

fn go() -> Cancel {
    Cancel::default()
}

fn helper(answer: impl FnOnce(String, UnixStream) + Send + 'static) -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("helper.sock");
    let listener = UnixListener::bind(&path).unwrap();
    thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        let mut line = String::new();
        BufReader::new(stream.try_clone().unwrap())
            .read_line(&mut line)
            .unwrap();
        answer(line, stream);
    });
    (dir, path)
}

fn saying(reply: serde_json::Value) -> (tempfile::TempDir, PathBuf) {
    helper(move |_, mut stream| writeln!(stream, "{reply}").unwrap())
}

fn process(pid: u32, entries: usize) -> Process {
    let entry = json!({"use": "read", "kind": "file", "path": "/x", "deleted": false});
    serde_json::from_value(json!({"pid": pid, "start_ticks": 1, "entries": vec![entry; entries]})).unwrap()
}

fn answer(processes: Vec<Process>, unread: u64) -> Answer {
    let missed = Missed {
        unread,
        ..Default::default()
    };
    Answer {
        processes,
        total: None,
        missed,
    }
}

fn pids(answer: &Answer) -> Vec<(u32, usize)> {
    answer.processes.iter().map(|p| (p.pid, p.entries.len())).collect()
}

#[test]
fn without_a_helper_the_answer_is_this_users_and_says_why() {
    let own = |_: Stop| Ok(answer(vec![process(7, 1)], 40));
    let ask = |socket: &Path| join_both(socket, &Request::Deleted, own, merge_users, &go()).unwrap();
    let found = ask(Path::new("/nonexistent/helper.sock"));
    assert_eq!((pids(&found.answer), found.answer.missed.unread), (vec![(7, 1)], 40));
    assert!(found.others.unwrap().contains("not running"));

    let old = r#"expected {"cmd":"status"}, {"cmd":"read"} or {"cmd":"flows"}"#;
    for error in [old, "request line too long"] {
        let (_dir, socket) = saying(json!({ "error": error }));
        let found = ask(&socket);
        assert_eq!(pids(&found.answer), [(7, 1)]);
        assert!(found.others.unwrap().contains("older"), "{error}");
    }
}

#[test]
fn a_whole_answer_from_the_helper_needs_no_second_reading() {
    let (_dir, socket) = saying(serde_json::to_value(answer(vec![process(1, 2)], 0)).unwrap());
    let own = |_: Stop| -> Result<Answer, String> { panic!("read twice") };
    let found = join_both(&socket, &Request::Deleted, own, merge_users, &go()).unwrap();
    assert_eq!((pids(&found.answer), found.others), (vec![(1, 2)], None));
}

#[test]
fn what_the_helper_missed_is_added_and_nothing_counted_twice() {
    let (_dir, socket) = saying(serde_json::to_value(answer(vec![process(1, 2), process(7, 3)], 1)).unwrap());
    let own = |_: Stop| Ok(answer(vec![process(7, 1), process(8, 1)], 300));
    let found = join_both(&socket, &Request::Deleted, own, merge_users, &go()).unwrap();
    assert_eq!(pids(&found.answer), [(1, 2), (7, 3), (8, 1)]);
    assert_eq!(
        found.answer.missed.unread, 1,
        "what is still unread is what the helper could not read"
    );

    let file = |ino, held, pid| Held {
        path: "/gone".into(),
        dev: Dev(8, 1),
        ino,
        size: held,
        held,
        memory: false,
        holders: vec![Holder {
            pid,
            start_ticks: 1,
            uid: None,
        }],
        more_holders: 0,
    };
    let of = |files: Vec<Held>| Deleted {
        bytes: files.iter().map(|f| f.held).sum(),
        files,
        ..Default::default()
    };
    let both = merge_deleted(of(vec![file(1, 10, 5)]), of(vec![file(1, 10, 6), file(2, 90, 6)]));
    assert_eq!(both.bytes, 100);
    let seen: Vec<_> = both.files.iter().map(|f| (f.ino, f.holders.len())).collect();
    assert_eq!(
        seen,
        [(2, 1), (1, 2)],
        "the largest first, and one file with both its holders"
    );
}

#[test]
fn stopping_frees_the_caller_even_from_a_helper_or_a_disk_that_never_answers() {
    let (_dir, socket) = helper(|_, stream| {
        thread::sleep(Duration::from_secs(30));
        drop(stream);
    });
    let stop_soon = || {
        let cancel = go();
        let later = cancel.clone();
        thread::spawn(move || {
            thread::sleep(Duration::from_millis(100));
            later.store(true, Ordering::Relaxed);
        });
        cancel
    };
    let started = Instant::now();
    let own = |_: Stop| Ok(answer(Vec::new(), 0));
    let stopped = join_both(&socket, &Request::Deleted, own, merge_users, &stop_soon());
    assert_eq!(stopped.unwrap_err(), STOPPED);
    let stuck = run(&stop_soon(), |_| thread::sleep(Duration::from_secs(30)));
    assert_eq!(stuck.unwrap_err(), STOPPED);
    assert!(started.elapsed() < Duration::from_secs(5), "{:?}", started.elapsed());
}

fn table(lines: &str) -> Table {
    let mut table = Table::new();
    table.add(lines.as_bytes(), b"/", 0, &|| false);
    table
}

#[test]
fn a_target_is_followed_through_links_but_never_onto_a_server() {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path().canonicalize().unwrap();
    for d in ["real/deep", "net"] {
        std::fs::create_dir_all(base.join(d)).unwrap();
    }
    std::fs::write(base.join("real/file"), "").unwrap();
    symlink("real/deep/..", base.join("link")).unwrap();
    symlink("loop", base.join("loop")).unwrap();
    symlink(base.join("net"), base.join("to net")).unwrap();
    symlink("/etc", base.join("net/etc")).unwrap();
    let at = base.display();
    let mounts = table(&format!(
        "20 1 8:1 / / rw - ext4 /dev/sda1 rw\n30 20 0:44 /export {at}/net rw - nfs4 server:/export rw\n31 20 8:17 / {at}/real/deep rw - vfat /dev/sdb1 rw\n"
    ));
    let ask = |p: &str| resolve(&mounts, Target::Path(base.join(p)));

    let meta = base.join("real/file").metadata().unwrap();
    let file = Query::File {
        dev: numbers(meta.dev()),
        ino: meta.ino(),
    };
    assert_eq!(ask("link/./file").unwrap().query, file);
    assert!(ask("loop").unwrap_err().contains("too many"));
    assert!(
        ask("missing").is_err(),
        "a target that does not exist is not one nobody uses"
    );
    assert!(resolve(&mounts, Target::Path("relative".into())).is_err());

    let folder = ask("link").unwrap();
    assert_eq!(folder.mounts_inside, [base.join("real/deep")]);
    let Query::Below(place) = folder.query else {
        panic!("{:?}", folder.query)
    };
    assert_eq!((place.mount, place.fs, place.path), (20, Dev(8, 1), base.join("real")));

    // looked at, both would lead to /etc or fail
    for (name, inside) in [("to net/etc", "/export/etc"), ("net/missing", "/export/missing")] {
        let Query::Below(place) = ask(name).unwrap().query else {
            panic!("{name} was looked at")
        };
        assert_eq!((place.mount, place.path), (30, PathBuf::from(inside)));
    }
}

#[test]
fn a_disk_stands_for_its_partitions_and_what_is_stacked_on_them() {
    let sys = tempfile::tempdir().unwrap();
    let add = |dir: &str, dev: &str| {
        std::fs::create_dir_all(sys.path().join(dir)).unwrap();
        std::fs::write(sys.path().join(dir).join("dev"), dev).unwrap();
    };
    add("8:16/sdb1", "8:17\n");
    std::fs::write(sys.path().join("8:16/sdb1/partition"), "1\n").unwrap();
    add("8:16/queue", "9:9\n");
    add("8:17/holders/dm-3", "253:3\n");
    assert_eq!(
        stacked(sys.path(), vec![Dev(8, 16)]),
        [Dev(8, 16), Dev(8, 17), Dev(253, 3)]
    );

    let mounts = table("20 1 8:1 / / rw - ext4 /dev/sda1 rw\n25 20 8:17 / /usb rw - vfat /dev/sdb1 rw\n");
    let of = |block, n| device(&mounts, block, vec![n]).query;
    let Query::Device { filesystems, .. } = of(true, Dev(8, 17)) else {
        panic!()
    };
    assert_eq!(filesystems, [Dev(8, 17)]);
    let Query::Device { filesystems, .. } = of(false, Dev(8, 17)) else {
        panic!()
    };
    assert!(
        filesystems.is_empty(),
        "a character device with the same number is no disk"
    );
}

#[test]
fn a_process_is_known_by_its_start_in_the_process_tables_seconds() {
    let started = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let mut child = std::process::Command::new("sleep").arg("60").spawn().unwrap();
    // the clock may tick over while the child starts
    let real = (started..started + 3)
        .find(|&t| start_ticks(child.id(), t).is_some())
        .expect("its own start");
    let found = open_of(child.id(), real, &go()).unwrap();
    assert_eq!(found.answer.processes[0].pid, child.id());
    assert_eq!(
        open_of(child.id(), real - 60, &go()).unwrap_err(),
        "The process has ended",
        "a reused pid"
    );
    child.kill().unwrap();
    child.wait().unwrap();
    assert!(open_of(child.id(), real, &go()).is_err());
}

#[test]
#[ignore = "asks a helper at SYSMAN_TEST_HELPER about this machine and prints counts only"]
fn against_a_real_helper() {
    let socket = PathBuf::from(std::env::var_os("SYSMAN_TEST_HELPER").expect("SYSMAN_TEST_HELPER"));
    let usr = resolve(&Table::own().unwrap(), Target::Path("/usr".into()))
        .unwrap()
        .query;
    for _ in 0..5 {
        let t = Instant::now();
        let found: Answer = ask(&socket, &Request::Users { of: usr.clone() }, &go()).unwrap();
        println!(
            "users_of: {:?}; {} processes, {:?}, {:?}",
            t.elapsed(),
            found.processes.len(),
            found.total,
            found.missed
        );
        let t = Instant::now();
        let left: Deleted = ask(&socket, &Request::Deleted, &go()).unwrap();
        println!(
            "deleted: {:?}; {} files, {:?}",
            t.elapsed(),
            left.files.len(),
            left.missed
        );
    }
}

#[test]
fn a_short_list_says_so_and_offers_the_helper_only_where_it_would_help() {
    let missed = |unread, hidden| Missed {
        unread,
        hidden,
        ..Default::default()
    };
    let off = Some("The privileged helper is not running");
    assert!(why_short(&missed(0, false), None).is_empty());
    assert!(
        why_short(&missed(0, false), off).is_empty(),
        "nothing is missing, so there is nothing to switch on"
    );
    let short = &why_short(&missed(312, false), off)[0];
    assert!(
        short.helper && short.line.contains("312 programs") && short.line.contains("not running"),
        "{short:?}"
    );
    let short = &why_short(&missed(1, false), None)[0];
    assert!(short.line.starts_with("1 program could"));
    assert!(!short.helper, "the helper already did what it can");
    assert!(
        !why_short(&missed(0, true), Some("off")).is_empty(),
        "hidepid hides even their number"
    );
}

#[test]
fn a_running_program_whose_name_is_no_text_is_not_said_to_have_ended() {
    use std::os::unix::fs::PermissionsExt;
    use std::process::{Command, Stdio};
    let dir = tempfile::tempdir().unwrap();
    let program = dir.path().join(OsStr::from_bytes(b"\xff\xfehidden"));
    std::fs::write(&program, "#!/bin/sh\necho up\nread end\n").unwrap();
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
    let mut child = Command::new(&program)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut up = String::new();
    BufReader::new(child.stdout.take().unwrap()).read_line(&mut up).unwrap();
    let name = std::fs::read(format!("/proc/{}/comm", child.id())).unwrap();
    let (started, answer) = (start_time(child.id()), {
        let since = start_time(child.id()).unwrap_or(0);
        open_of(child.id(), since, &go())
    });
    drop(child.stdin.take());
    child.wait().unwrap();
    assert!(std::str::from_utf8(&name).is_err(), "{name:?}");
    assert!(started.is_some());
    assert_eq!(answer.map(|a| a.answer.processes.len()), Ok(1));
}
