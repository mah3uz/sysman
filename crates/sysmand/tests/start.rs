mod common;

use std::io::Read;
use std::mem::MaybeUninit;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use common::{Collector, connect, start, sysmand};
use rustix::fs::inotify;

/// Whether it ended well, and all it said.
fn ended(command: &mut Command) -> (bool, String) {
    let child = command.stdout(Stdio::null()).stderr(Stdio::piped()).spawn().unwrap();
    let mut child = Collector(child);
    let deadline = Instant::now() + Duration::from_secs(20);
    let status = loop {
        if let Some(status) = child.0.try_wait().unwrap() {
            break status;
        }
        assert!(Instant::now() < deadline, "it still runs");
        thread::sleep(Duration::from_millis(20));
    };
    let mut said = String::new();
    child.0.stderr.take().unwrap().read_to_string(&mut said).unwrap();
    (status.success(), said)
}

#[test]
fn a_second_collector_leaves_the_history_to_the_first_and_a_killed_one_is_followed() {
    let home = tempfile::tempdir().unwrap();
    let first = start(home.path());
    connect(&home.path().join("sysman.sock"));

    // as from cron, where the socket does not give the first one away
    let (well, said) = ended(sysmand(home.path()).env_remove("XDG_RUNTIME_DIR"));
    assert!(!well);
    assert!(
        said.contains("sysmand.lock is in use; is another sysmand running?"),
        "it stops before it opens the history: {said}"
    );
    for reads in ["--log", "--help", "--once"] {
        let (well, said) = ended(sysmand(home.path()).arg(reads));
        assert!(well, "{reads}: {said}");
    }
    drop(first);
    let _next = start(home.path());
    connect(&home.path().join("sysman.sock"));
}

/// A history from before blocks, too large for its copy to stay in SQLite's memory.
fn old_history(path: &Path) {
    let conn = rusqlite::Connection::open(path).unwrap();
    conn.execute_batch(schema::db::PLAIN).unwrap();
    conn.execute_batch(schema::db::SCHEMA).unwrap();
    conn.execute_batch("INSERT INTO meta VALUES (1, hex(randomblob(8000000)))")
        .unwrap();
}

#[test]
fn the_copy_for_the_vacuum_is_made_on_the_disk_whose_space_was_checked() {
    let home = tempfile::tempdir().unwrap();
    let data = home.path().join("sysman");
    std::fs::create_dir(&data).unwrap();
    std::fs::set_permissions(&data, std::fs::Permissions::from_mode(0o755)).unwrap();
    old_history(&data.join("history.db"));
    let watch = inotify::init(inotify::CreateFlags::NONBLOCK).unwrap();
    inotify::add_watch(&watch, &data, inotify::WatchFlags::CREATE).unwrap();

    let _collector = start(home.path());
    let deadline = Instant::now() + Duration::from_secs(30);
    let mut buffer = [MaybeUninit::uninit(); 4096];
    let mut created = inotify::Reader::new(&watch, &mut buffer);
    loop {
        match created.next() {
            Ok(file) if file.file_name().is_some_and(|n| n.to_bytes().starts_with(b"etilqs_")) => break,
            Ok(_) => {}
            Err(_) => thread::sleep(Duration::from_millis(20)),
        }
        assert!(Instant::now() < deadline, "the copy went elsewhere");
    }
    let mode = std::fs::metadata(&data).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o700, "it holds all of the history for a moment");
}
