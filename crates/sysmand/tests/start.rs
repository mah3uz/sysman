mod common;

use std::mem::MaybeUninit;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

use common::start;
use rustix::fs::inotify;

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
