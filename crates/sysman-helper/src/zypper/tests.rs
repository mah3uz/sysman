use std::fs;
use std::io::Write;
use std::os::unix::fs::{MetadataExt, symlink};
use std::path::PathBuf;
use std::time::{Duration, SystemTime};

use flate2::Compression;
use flate2::write::GzEncoder;
use lzma_rust2::{XzOptions, XzWriter};

use super::*;

struct Machine(tempfile::TempDir);

impl Machine {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("var/log/zypp")).unwrap();
        Self(dir)
    }

    fn at(&self, name: &str) -> PathBuf {
        self.0.path().join("var/log/zypp").join(name)
    }

    /// `days` ago is when it was last written to.
    fn write(&self, name: &str, days: u64, bytes: impl AsRef<[u8]>) {
        fs::write(self.at(name), bytes).unwrap();
        let when = SystemTime::now() - Duration::from_secs(days * 86400);
        let file = fs::File::options().write(true).open(self.at(name)).unwrap();
        file.set_modified(when).unwrap();
    }

    fn read_within(&self, since: Option<&str>, limits: Limits) -> Answer {
        let mut mounts = Table::new();
        mounts.add(&b"1 0 8:1 / / rw - ext4 /dev/x rw\n"[..], b"/", 0, &|| false);
        let me = fs::metadata(self.0.path()).unwrap().uid();
        read_with(self.0.path(), &mounts, me, since, limits, &|| false).unwrap()
    }

    fn read(&self) -> Answer {
        self.read_within(None, LIMITS)
    }
}

fn gz(text: impl AsRef<[u8]>) -> Vec<u8> {
    let mut packed = GzEncoder::new(Vec::new(), Compression::fast());
    packed.write_all(text.as_ref()).unwrap();
    packed.finish().unwrap()
}

fn xz(text: impl AsRef<[u8]>) -> Vec<u8> {
    let mut packed = XzWriter::new(Vec::new(), XzOptions::with_preset(1)).unwrap();
    packed.write_all(text.as_ref()).unwrap();
    packed.finish().unwrap()
}

fn install(day: u32, name: &str, version: &str) -> String {
    format!("2026-12-{day:02} 10:00:00|install|{name}|{version}|x86_64||repo-oss|aa|\n")
}

fn names(answer: &Answer) -> Vec<&str> {
    let entries = answer.entries.iter();
    entries
        .map(|e| match &e.what {
            What::Install { name, .. } | What::Remove { name, .. } => name.as_str(),
            What::Command { line } => line.as_str(),
        })
        .collect()
}

#[test]
fn packed_parts_are_read_oldest_first_and_give_the_version_before() {
    let m = Machine::new();
    m.write("history-20261203.xz", 9, xz(install(1, "oldest", "1-1")));
    m.write("history.1.gz", 5, gz(install(5, "packed", "1-1")));
    m.write("history-20261210", 3, install(9, "older", "1-1"));
    m.write("history", 0, install(20, "packed", "1-2"));
    let answer = m.read();
    assert_eq!(names(&answer), ["oldest", "packed", "older", "packed"]);
    assert_eq!(answer.first.as_deref(), Some("2026-12-01 10:00:00"));
    assert_eq!(answer.unread, Vec::<String>::new());

    let answer = m.read_within(Some("2026-12-20 10:00:00"), LIMITS);
    let old = Some("1-1".to_string());
    let want = What::Install {
        name: "packed".into(),
        version: "1-2".into(),
        old,
    };
    assert_eq!(answer.entries.len(), 1, "{answer:?}");
    assert_eq!(answer.entries[0].what, want);
}

#[test]
fn links_and_other_names_are_not_opened() {
    let m = Machine::new();
    let secret = m.0.path().join("secret");
    fs::write(&secret, install(1, "secret", "1")).unwrap();
    symlink(&secret, m.at("history-20261201")).unwrap();
    symlink(&secret, m.at("history")).unwrap();
    m.write("historyx", 0, install(1, "other", "1"));
    m.write("zypper.log", 0, install(1, "other", "1"));
    fs::create_dir(m.at("history.d")).unwrap();
    m.write("history.1", 0, install(2, "new", "1"));
    let answer = m.read();
    assert_eq!(names(&answer), ["new"]);
    assert_eq!(answer.unread.len(), 3, "{answer:?}");
    assert!(answer.unread.iter().any(|u| u.contains("symbolic link")), "{answer:?}");

    fs::remove_dir_all(m.at("")).unwrap();
    fs::create_dir(m.0.path().join("elsewhere")).unwrap();
    fs::write(m.0.path().join("elsewhere/history"), install(1, "new", "1")).unwrap();
    symlink("../../elsewhere", m.0.path().join("var/log/zypp")).unwrap();
    let mut mounts = Table::new();
    mounts.add(&b"1 0 8:1 / / rw - ext4 /dev/x rw\n"[..], b"/", 0, &|| false);
    let other = fs::metadata(m.0.path()).unwrap().uid() + 1;
    let refused = read_with(m.0.path(), &mounts, other, None, LIMITS, &|| false);
    assert!(
        refused.unwrap_err().contains("symbolic link"),
        "a link that is not root's"
    );
}

#[test]
fn a_file_of_someone_else_is_refused() {
    let m = Machine::new();
    m.write("history", 0, install(1, "new", "1"));
    let mut mounts = Table::new();
    mounts.add(&b"1 0 8:1 / / rw - ext4 /dev/x rw\n"[..], b"/", 0, &|| false);
    let other = fs::metadata(m.0.path()).unwrap().uid() + 1;
    assert!(read_with(m.0.path(), &mounts, other, None, LIMITS, &|| false).is_err());
}

#[test]
fn of_a_history_too_long_to_read_the_newest_end_is_kept() {
    let m = Machine::new();
    m.write("history-20261201", 9, install(1, "oldest", "1"));
    let both = install(5, "older", "1") + &install(6, "new", "1");
    m.write("history", 0, &both);
    let text = both.len() as u64 - 10;
    let answer = m.read_within(None, Limits { text, ..LIMITS });
    assert_eq!(names(&answer), ["new"]);
    assert_eq!(answer.first.as_deref(), Some("2026-12-06 10:00:00"));

    let answer = m.read_within(None, Limits { lines: 1, ..LIMITS });
    assert_eq!(names(&answer), ["new"]);
    assert_eq!(answer.first.as_deref(), Some("2026-12-06 10:00:00"));

    let answer = m.read_within(None, Limits { answer: 100, ..LIMITS });
    assert_eq!(names(&answer), ["new"]);
    assert_eq!(answer.first.as_deref(), Some("2026-12-06 10:00:00"));
}

#[test]
fn a_small_file_that_unpacks_to_a_huge_one_is_left_and_said() {
    let m = Machine::new();
    let huge = install(1, "older", "1") + &"#\n".repeat(1 << 20);
    for (name, packed) in [("history-1.gz", gz(&huge)), ("history-1.xz", xz(&huge))] {
        assert!(packed.len() < 64 << 10);
        m.write(name, 5, packed);
        m.write("history", 0, install(9, "new", "1"));
        let limits = Limits {
            text: 1 << 20,
            ..LIMITS
        };
        let answer = m.read_within(None, limits);
        assert_eq!(names(&answer), ["new"], "{name}");
        assert!(answer.unread[0].contains("larger than is read"), "{answer:?}");

        let answer = m.read_within(None, Limits { packed: 100, ..LIMITS });
        assert_eq!(names(&answer), ["new"], "{name}");
        assert!(answer.unread[0].contains("larger than is read"), "{answer:?}");
        fs::remove_file(m.at(name)).unwrap();
    }
}

#[test]
fn a_damaged_part_does_not_take_the_others_with_it() {
    let m = Machine::new();
    m.write("history-1.xz", 9, xz(install(1, "oldest", "1")));
    m.write("history-2.xz", 8, "not xz");
    let whole = gz(install(2, "older", "1"));
    m.write("history-3.gz", 7, &whole[..whole.len() - 9]);
    m.write("history-4.zst", 6, "x");
    m.write("history", 0, install(9, "new", "1"));
    let answer = m.read();
    assert_eq!(names(&answer), ["oldest", "new"]);
    assert_eq!(answer.unread.len(), 3, "{answer:?}");
}

#[test]
fn a_line_without_end_is_not_kept_and_its_rest_is_no_entry() {
    let m = Machine::new();
    let long = "x".repeat(MAX_LINE as usize) + &install(1, "older", "1");
    m.write("history", 0, long + &install(2, "new", "1"));
    assert_eq!(names(&m.read()), ["new"]);
}

#[test]
fn no_time_left_keeps_what_was_read() {
    let m = Machine::new();
    m.write("history-1", 9, install(1, "older", "1"));
    m.write("history", 0, install(2, "new", "1"));
    let mut mounts = Table::new();
    mounts.add(&b"1 0 8:1 / / rw - ext4 /dev/x rw\n"[..], b"/", 0, &|| false);
    let me = fs::metadata(m.0.path()).unwrap().uid();
    let asked = std::cell::Cell::new(0);
    let stop = || {
        asked.set(asked.get() + 1);
        asked.get() > 2
    };
    let answer = read_with(m.0.path(), &mounts, me, None, LIMITS, &stop).unwrap();
    assert_eq!(names(&answer), ["new"]);
    assert_eq!(answer.first.as_deref(), Some("2026-12-02 10:00:00"));
}

#[test]
fn nothing_but_packages_and_commands_without_passwords_leaves() {
    let m = Machine::new();
    let text = "\
# 2026-12-01 10:00:00 at-3.2.5.x86_64.rpm installed ok
# Additional rpm output:
# the admin password is hunter2
2026-12-01 10:00:00|radd   |repo|https://ana:hunter2@host/repo|
2026-12-01 10:00:01|command|root@host|'zypper' 'ar' 'https://ana:hun\\|ter2@host/repo'|
2026-12-01 10:00:02|install|new|1-1|x86_64|root@host|repo-oss|checksum|
";
    m.write("history", 0, text);
    let sent = serde_json::to_value(m.read()).unwrap();
    assert_eq!(
        sent,
        serde_json::json!({
            "entries": [
                {"at": "2026-12-01 10:00:01", "what": "command", "line": sent["entries"][0]["line"]},
                {"at": "2026-12-01 10:00:02", "what": "install", "name": "new", "version": "1-1"},
            ],
            "first": "2026-12-01 10:00:00",
        })
    );
    let line = sent["entries"][0]["line"].as_str().unwrap();
    assert!(line.starts_with("zypper ar https://"), "{line}");
    assert!(!line.contains("hun") && !line.contains("ter2"), "{line}");
}
