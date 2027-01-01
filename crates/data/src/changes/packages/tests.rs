use std::collections::HashMap;
use std::io::Write;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::sync::atomic::AtomicBool;
use std::time::{Instant, SystemTime};

use jiff::tz::Offset;
use rusqlite::Connection;

use super::super::Role;
use super::owned::explain_with;
use super::*;
use crate::systemd::Ran;

struct Fake<F: Fn(&str, &[&str]) -> io::Result<Ran> + Send + Sync>(F);

impl<F: Fn(&str, &[&str]) -> io::Result<Ran> + Send + Sync> Runner for Fake<F> {
    fn run(&self, program: &str, args: &[&str]) -> io::Result<Ran> {
        (self.0)(program, args)
    }
}

fn ran(stdout: &str) -> io::Result<Ran> {
    Ok(Ran {
        ok: true,
        stdout: stdout.into(),
        stderr: String::new(),
    })
}

fn none(program: &str, _: &[&str]) -> io::Result<Ran> {
    panic!("{program} must not be run here")
}

fn us(s: &str) -> u64 {
    s.parse::<jiff::Timestamp>().unwrap().as_microsecond() as u64
}

fn march(from: &str, to: &str) -> Range {
    Range {
        from: us(&format!("2026-03-{from}:00Z")),
        to: us(&format!("2026-03-{to}:00Z")),
    }
}

fn put(root: &Path, path: &str, bytes: impl AsRef<[u8]>) -> PathBuf {
    let path = root.join(path);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, bytes).unwrap();
    path
}

fn written_at(path: &Path, when: &str) {
    let at = SystemTime::UNIX_EPOCH + Duration::from_micros(us(when));
    File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_modified(at)
        .unwrap();
}

fn read_in(root: &Path, runner: &dyn Runner, range: Range) -> (Vec<Change>, Vec<String>) {
    read(root, runner, &|_| None, range, &Offset::UTC.to_time_zone(), &|| false)
}

type Short<'a> = (PackageChange, &'a str, Option<&'a str>, Option<&'a str>);

fn short(found: &[Change]) -> Vec<Short<'_>> {
    let what = |c: &Change| match c.kind {
        Kind::Package(what) => what,
        other => panic!("{other:?}"),
    };
    found
        .iter()
        .map(|c| (what(c), c.name.as_str(), c.before.as_deref(), c.after.as_deref()))
        .collect()
}

use PackageChange::*;

const PACMAN: &str = "\
[2026-03-01T10:00:02+0000] [ALPM] transaction started
[2026-03-01T10:00:02+0000] [ALPM] installed early (1.0-1)
[2026-03-01T10:00:03+0000] [ALPM] transaction completed
[mar. 03 mars 2026 10:00:03] [ALPM] upgraded localized (1-1 -> 2-1)
[2026-03-03T10:00:00+0000] [ALPM] transaction started
[2026-03-03T10:00:01+0000] [ALPM] upgraded linux (6.1-1 -> 6.2-1)
[2026-03-03T10:00:02+0000] [ALPM] downgraded pipewire (1.4-1 -> 1.2-1)
[2026-03-03T10:00:03+0000] [ALPM] removed tool (3-1)
[2026-03-03T10:00:09+0000] [ALPM] transaction completed
[2026-03-03T11:00:00+0000] [ALPM] transaction started
[2026-03-03T11:00:01+0000] [ALPM] installed last (1-1)
[2026-03-03T11:00:01+0000] [ALPM] insta";

fn arch(log: &str) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir_all(dir.path().join("var/lib/pacman/local")).unwrap();
    put(dir.path(), "var/log/pacman.log", log);
    dir
}

#[test]
fn pacman_changes_in_the_range_carry_versions_and_what_part_of_the_system_they_are() {
    let dir = arch(PACMAN);
    let (found, unread) = read_in(dir.path(), &Fake(none), march("02T00:00", "04T00:00"));
    assert_eq!(
        short(&found),
        [
            (Upgraded, "linux", Some("6.1-1"), Some("6.2-1")),
            (Downgraded, "pipewire", Some("1.4-1"), Some("1.2-1")),
            (Removed, "tool", Some("3-1"), None),
            (Installed, "last", None, Some("1-1")),
        ],
        "a line in another date format or cut off half-way loses itself, not its neighbours"
    );
    assert_eq!(
        found.iter().map(|c| c.role).collect::<Vec<_>>(),
        [Some(Role::Kernel), Some(Role::Sound), None, None]
    );
    assert_eq!(
        found[0].when,
        When::between(us("2026-03-03T10:00:00Z"), us("2026-03-03T10:00:09Z"))
    );
    assert_eq!(unread, Vec::<String>::new());
}

#[test]
fn a_log_that_starts_later_than_the_range_is_not_proof_that_nothing_changed_before() {
    let dir = arch(PACMAN);
    let (_, unread) = read_in(dir.path(), &Fake(none), march("01T00:00", "04T00:00"));
    assert_eq!(unread, ["pacman's log begins after the start of this time"]);
}

#[test]
fn a_missing_log_beside_an_installed_package_manager_is_said() {
    let dir = arch(PACMAN);
    fs::remove_file(dir.path().join("var/log/pacman.log")).unwrap();
    let (found, unread) = read_in(dir.path(), &Fake(none), march("01T00:00", "04T00:00"));
    assert!(found.is_empty());
    assert_eq!(unread, ["pacman's log was not found"]);
}

#[test]
fn a_log_that_may_not_be_read_is_said() {
    let dir = arch(PACMAN);
    let log = dir.path().join("var/log/pacman.log");
    fs::set_permissions(&log, fs::Permissions::from_mode(0o000)).unwrap();
    let (found, unread) = read_in(dir.path(), &Fake(none), march("01T00:00", "04T00:00"));
    assert!(found.is_empty());
    assert_eq!(unread.len(), 1, "{unread:?}");
    assert!(
        unread[0].starts_with("/var/log/pacman.log could not be read"),
        "{unread:?}"
    );
}

#[test]
fn a_log_folder_that_may_not_be_read_is_not_called_a_missing_log() {
    let dir = arch(PACMAN);
    let logs = dir.path().join("var/log");
    fs::set_permissions(&logs, fs::Permissions::from_mode(0o000)).unwrap();
    let (_, unread) = read_in(dir.path(), &Fake(none), march("01T00:00", "04T00:00"));
    fs::set_permissions(&logs, fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(unread.len(), 1, "{unread:?}");
    assert!(unread[0].starts_with("/var/log could not be read"), "{unread:?}");
}

#[test]
fn nixos_generations_are_package_changes_and_a_missing_nix_store_is_said() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let profiles = root.join("nix/var/nix/profiles");
    fs::create_dir_all(&profiles).unwrap();
    let mut refs = HashMap::new();
    for (number, version) in [(1, "3.5.1"), (2, "3.5.3")] {
        let [top, sw, htop] = ["nixos-system", "system-path", &format!("htop-{version}")]
            .map(|name| format!("/nix/store/{number:032}-{name}"));
        put(root, &format!("{}/bin/htop", &htop[1..]), "");
        for (at, to) in [
            (format!("{sw}/bin/htop"), format!("{htop}/bin/htop")),
            (format!("{top}/sw"), sw.clone()),
        ] {
            fs::create_dir_all(root.join(&at[1..]).parent().unwrap()).unwrap();
            symlink(to, root.join(&at[1..])).unwrap();
        }
        symlink(&top, profiles.join(format!("system-{number}-link"))).unwrap();
        refs.insert(sw, format!("{htop}\n"));
    }
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_micros() as u64;
    let lately = Range {
        from: now - 3_600_000_000,
        to: now + 3_600_000_000,
    };
    let (found, unread) = read_in(
        root,
        &Fake(|_: &str, _: &[&str]| ran("").map(|r| Ran { ok: false, ..r })),
        lately,
    );
    assert_eq!(short(&found), [(Upgraded, "htop", Some("3.5.1"), Some("3.5.3"))]);
    assert_eq!(found[0].source, Source::NixProfiles);
    assert!(unread.contains(&nix::PARTIAL.to_owned()), "{unread:?}");
    assert!(!unread.iter().any(|why| why.starts_with("No pacman")), "{unread:?}");

    let store = Fake(move |program: &str, args: &[&str]| {
        assert_eq!(program, "nix-store");
        ran(&refs[args[2]])
    });
    let (found, unread) = read_in(root, &store, lately);
    assert_eq!(short(&found), [(Upgraded, "htop", Some("3.5.1"), Some("3.5.3"))]);
    assert!(!unread.contains(&nix::PARTIAL.to_owned()), "{unread:?}");
}

#[test]
fn a_system_with_no_known_package_manager_says_so() {
    let dir = tempfile::tempdir().unwrap();
    let (found, unread) = read_in(dir.path(), &Fake(none), march("01T00:00", "04T00:00"));
    assert!(found.is_empty());
    assert_eq!(unread.len(), 1);
}

const DPKG: &str = "\
2026-03-02 10:00:00 startup archives unpack
2026-03-02 10:00:01 upgrade bluez:amd64 5.70-1 5.72-1
2026-03-02 10:00:02 status installed bluez:amd64 5.72-1
2026-03-02 10:00:02 upgrade docs:all 1 2
2026-03-03 12:00:00 startup archives unpack
2026-03-03 12:00:01 upgrade firmware-iwlwifi:all 1:20260210-1 1:20260110-1
2026-03-03 12:00:02 install by-hand:amd64 <none> 1.0
2026-03-03 12:00:02 insta";

const APT: &str = "
Start-Date: 2026-03-02  09:59:58
Commandline: apt upgrade
Upgrade: bluez:amd64 (5.70-1, 5.72-1), docs:amd64 (1, 2)
End-Date: 2026-03-02  10:00:03

Start-Date: lundi 2 mars 2026
Upgrade: localized:amd64 (1, 2)
End-Date: lundi 2 mars 2026
";

fn debian() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    put(dir.path(), "var/lib/dpkg/status", "Package: bluez\n");
    put(dir.path(), "var/log/dpkg.log", DPKG);
    put(dir.path(), "var/log/apt/history.log", APT);
    dir
}

#[test]
fn a_package_that_apt_and_dpkg_both_logged_is_one_change() {
    let dir = debian();
    let (mut found, unread) = read_in(dir.path(), &Fake(none), march("02T10:00", "04T00:00"));
    found.sort_by_key(|c| c.when.from_us);
    assert_eq!(
        short(&found),
        [
            (Upgraded, "bluez", Some("5.70-1"), Some("5.72-1")),
            (Upgraded, "docs", Some("1"), Some("2")),
            (
                Downgraded,
                "firmware-iwlwifi",
                Some("1:20260210-1"),
                Some("1:20260110-1")
            ),
            (Installed, "by-hand", None, Some("1.0")),
        ],
        "dpkg logs a downgrade as an upgrade; only the versions tell"
    );
    assert_eq!(found[0].source, Source::AptLog);
    assert_eq!(found[0].touches, [Thing::Package("bluez:amd64".into())]);
    assert_eq!(unread, Vec::<String>::new());
}

#[test]
fn rotated_logs_are_read_only_when_the_range_needs_them() {
    let dir = debian();
    let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    gz.write_all(b"2026-02-20 10:00:00 startup archives unpack\n2026-02-20 10:00:01 install old:amd64 <none> 1\n")
        .unwrap();
    let packed = put(dir.path(), "var/log/dpkg.log.2.gz", gz.finish().unwrap());
    written_at(&packed, "2026-02-20T10:00:01Z");
    let damaged = put(dir.path(), "var/log/dpkg.log.3.gz", "not gzip");
    written_at(&damaged, "2026-01-20T10:00:01Z");

    let recent = read_in(dir.path(), &Fake(none), march("01T00:00", "04T00:00"));
    assert!(recent.0.iter().all(|c| c.name != "old"));
    assert_eq!(
        recent.1,
        Vec::<String>::new(),
        "older parts show that the log reaches back, and their damage does not matter"
    );

    let from = us("2026-02-10T00:00:00Z");
    let to = us("2026-03-04T00:00:00Z");
    let (found, unread) = read_in(dir.path(), &Fake(none), Range { from, to });
    assert!(found.iter().any(|c| c.name == "old"));
    assert_eq!(unread, Vec::<String>::new());

    let from = us("2026-01-01T00:00:00Z");
    let (_, unread) = read_in(dir.path(), &Fake(none), Range { from, to });
    assert_eq!(
        unread,
        ["/var/log/dpkg.log.3.gz is damaged, so only its beginning was read"]
    );
}

#[test]
fn xz_and_zstd_parts_go_through_their_own_tool_and_its_absence_is_said() {
    let dir = debian();
    put(dir.path(), "var/log/dpkg.log-20260302.xz", "x");
    put(dir.path(), "var/log/dpkg.log-20260301.zst", "z");
    let tool = Fake(|program: &str, args: &[&str]| {
        assert_eq!(args[..2], ["-dc", "--"]);
        match program {
            "xz" => ran("2026-03-01 09:00:00 startup archives unpack\n2026-03-01 09:00:01 install packed <none> 1\n"),
            _ => Err(io::ErrorKind::NotFound.into()),
        }
    });
    let (found, unread) = read_in(dir.path(), &tool, march("01T00:00", "04T00:00"));
    assert!(found.iter().any(|c| c.name == "packed"));
    assert_eq!(unread.len(), 1, "{unread:?}");
    assert!(
        unread[0].contains("dpkg.log-20260301.zst could not be read (zstd"),
        "{unread:?}"
    );
}

const ZYPP: &str = "\
# 2026-03-01 09:00:00 something printed by a script
2026-03-01 09:00:00|command|root@host|'zypper' 'dup'|
2026-03-01 09:00:01|install|Mesa|24.1-1.1|x86_64||repo-oss|aa|
2026-03-01 09:00:02|install|bluez|5.71-1.1|x86_64|root@host|repo-oss|aa|
2026-03-03 09:00:01|install|Mesa|24.2-1.1|x86_64||repo-oss|aa|
2026-03-03 09:00:02|install|bluez|5.70-1.1|x86_64||repo-oss|aa|
2026-03-03 09:00:03|install|unknown-before|1-1|noarch||repo-oss|aa|
2026-03-03 09:00:04|remove |gone|2-1|x86_64|root@host|
03.03.2026 09:00:05|install|localized|2-1|x86_64|root@host|
2026-03-03 09:00:06|install|half";

#[test]
fn zypper_logs_no_earlier_version_so_it_comes_from_the_line_before() {
    let dir = tempfile::tempdir().unwrap();
    put(dir.path(), "usr/lib/sysimage/rpm/rpmdb.sqlite", "db");
    put(dir.path(), "var/log/zypp/history", ZYPP);
    let (found, unread) = read_in(dir.path(), &Fake(none), march("02T00:00", "04T00:00"));
    assert_eq!(
        short(&found),
        [
            (Upgraded, "Mesa", Some("24.1-1.1"), Some("24.2-1.1")),
            (Downgraded, "bluez", Some("5.71-1.1"), Some("5.70-1.1")),
            (InstalledOrUpgraded, "unknown-before", None, Some("1-1")),
            (Removed, "gone", Some("2-1"), None),
        ]
    );
    assert_eq!(found[0].role, Some(Role::Graphics));
    assert_eq!(found[0].when, When::at(us("2026-03-03T09:00:01Z")));
    assert_eq!(unread, Vec::<String>::new());
}

#[test]
fn a_zypper_log_only_root_may_read_leaves_the_rpm_database_and_says_what_that_lacks() {
    let dir = tempfile::tempdir().unwrap();
    put(dir.path(), "usr/lib/sysimage/rpm/rpmdb.sqlite", "db");
    put(dir.path(), "var/log/zypp/history", ZYPP);
    let zypp = dir.path().join("var/log/zypp");
    fs::set_permissions(&zypp, fs::Permissions::from_mode(0o000)).unwrap();
    let at = us("2026-03-03T09:00:01Z") / 1_000_000;
    let rpm = Fake(move |program: &str, _: &[&str]| {
        assert_eq!(program, "rpm");
        ran(&format!(
            "{at}\tkernel-default\t6.12-1.1\n{at}\tgpg-pubkey\t1-1\n100\told\t1-1\nnonsense\n{at}\thalf"
        ))
    });
    let (found, unread) = read_in(dir.path(), &rpm, march("02T00:00", "04T00:00"));
    fs::set_permissions(&zypp, fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(
        short(&found),
        [(InstalledOrUpgraded, "kernel-default", None, Some("6.12-1.1"))]
    );
    assert_eq!(found[0].what(), "was installed or updated (6.12-1.1)");
    assert_eq!(found[0].role, Some(Role::Kernel));
    assert_eq!(unread.len(), 2, "{unread:?}");
    assert!(unread[0].starts_with("/var/log/zypp could not be read"), "{unread:?}");
    assert!(unread[1].contains("no removed packages"), "{unread:?}");
}

#[test]
fn a_closed_zypper_log_is_asked_of_the_helper_and_then_nothing_is_lacking() {
    let dir = tempfile::tempdir().unwrap();
    put(dir.path(), "usr/lib/sysimage/rpm/rpmdb.sqlite", "db");
    put(dir.path(), "var/log/zypp/history", "");
    let zypp = dir.path().join("var/log/zypp");
    let asked = std::cell::RefCell::new(Vec::new());
    let helper = |request| {
        asked.borrow_mut().push(request);
        let mut answer = Answer::of(ZYPP.lines());
        answer.unread.push("/var/log/zypp/history-1.xz: damaged".into());
        Some(answer)
    };
    let read_it = || {
        let range = march("02T00:00", "04T00:00");
        read(
            dir.path(),
            &Fake(none),
            &helper,
            range,
            &Offset::UTC.to_time_zone(),
            &|| false,
        )
    };
    read_it();
    assert_eq!(*asked.borrow(), [], "its own user may read it");
    fs::set_permissions(&zypp, fs::Permissions::from_mode(0o000)).unwrap();
    let closed = logs::zypp_denied(dir.path());
    let (found, unread) = read_it();
    fs::set_permissions(&zypp, fs::Permissions::from_mode(0o755)).unwrap();
    // root may open it all the same
    if !closed {
        return;
    }
    let since = Some("2026-03-01 00:00:00".into());
    assert_eq!(*asked.borrow(), [Request::Zypper { since }], "a day earlier");
    assert_eq!(
        short(&found)[..2],
        [
            (Upgraded, "Mesa", Some("24.1-1.1"), Some("24.2-1.1")),
            (Downgraded, "bluez", Some("5.71-1.1"), Some("5.70-1.1")),
        ]
    );
    assert_eq!(unread, ["/var/log/zypp/history-1.xz: damaged"]);
}

#[test]
fn an_rpm_that_fails_or_is_missing_is_said() {
    let dir = tempfile::tempdir().unwrap();
    put(dir.path(), "var/lib/rpm/Packages", "db");
    let failed = Fake(|_: &str, _: &[&str]| Ok(Ran::default()));
    let missing = Fake(|_: &str, _: &[&str]| Err(io::ErrorKind::NotFound.into()));
    for runner in [&failed as &dyn Runner, &missing] {
        let (found, unread) = read_in(dir.path(), runner, march("02T00:00", "04T00:00"));
        assert!(found.is_empty());
        assert_eq!(unread.len(), 1, "{unread:?}");
    }
}

#[test]
fn an_image_based_system_is_not_judged_by_the_dates_inside_its_image() {
    let dir = tempfile::tempdir().unwrap();
    put(dir.path(), "usr/lib/sysimage/rpm/rpmdb.sqlite", "db");
    put(dir.path(), "run/ostree-booted", "x");
    let (found, unread) = read_in(dir.path(), &Fake(none), march("02T00:00", "04T00:00"));
    assert!(found.is_empty());
    assert_eq!(unread.len(), 1);
}

pub(crate) fn dnf4(root: &Path) {
    let path = root.join("var/lib/dnf/history.sqlite");
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let t = us("2026-03-03T09:00:00Z") / 1_000_000;
    Connection::open(path)
        .unwrap()
        .execute_batch(&format!(
            "CREATE TABLE trans (id INTEGER PRIMARY KEY, dt_begin INTEGER NOT NULL, dt_end INTEGER, state INTEGER);
             CREATE TABLE trans_item (id INTEGER PRIMARY KEY, trans_id INTEGER, item_id INTEGER, action INTEGER,
                 state INTEGER);
             CREATE TABLE rpm (item_id INTEGER, name TEXT, epoch INTEGER, version TEXT, release TEXT, arch TEXT);
             INSERT INTO trans VALUES (1, 100, 101, 1), (2, {t}, {t} + 60, 1), (3, {t} + 100, NULL, 0);
             INSERT INTO rpm VALUES (1, 'mesa-dri-drivers', 0, '24.1', '1.fc40', 'x86_64'),
                 (2, 'mesa-dri-drivers', 0, '24.2', '1.fc40', 'x86_64'), (3, 'kernel-core', 0, '6.9', '1', 'x86_64'),
                 (4, 'gone', 1, '2', '3', 'noarch'), (5, 'old-name', 0, '1', '1', 'noarch'),
                 (6, 'failed', 0, '1', '1', 'noarch'), (7, 'first', 0, '1', '1', 'noarch'),
                 (8, 'cut-off', 0, '1', '1', 'noarch');
             INSERT INTO trans_item (trans_id, item_id, action, state) VALUES (1, 7, 1, 1), (2, 1, 7, 1), (2, 2, 6, 1),
                 (2, 3, 1, 1), (2, 4, 8, 1), (2, 5, 5, 1), (2, 6, 1, 2), (3, 8, 1, 1);"
        ))
        .unwrap();
}

fn fedora() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    put(dir.path(), "usr/lib/sysimage/rpm/rpmdb.sqlite", "db");
    dir
}

#[test]
fn dnf4_history_pairs_the_version_that_left_with_the_one_that_came() {
    let dir = fedora();
    dnf4(dir.path());
    let (mut found, unread) = read_in(dir.path(), &Fake(none), march("02T00:00", "04T00:00"));
    found.sort_by(|a, b| a.name.cmp(&b.name));
    assert_eq!(
        short(&found),
        [
            (Installed, "cut-off", None, Some("1-1")),
            (Removed, "gone", Some("1:2-3"), None),
            (Installed, "kernel-core", None, Some("6.9-1")),
            (Upgraded, "mesa-dri-drivers", Some("24.1-1.fc40"), Some("24.2-1.fc40")),
            (Removed, "old-name", Some("1-1"), None),
        ],
        "a package that failed to install changed nothing"
    );
    assert_eq!(unread, Vec::<String>::new());
}

pub(crate) fn dnf5(root: &Path) {
    let path = root.join("usr/lib/sysimage/libdnf5/transaction_history.sqlite");
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let t = us("2026-03-03T09:00:00Z") / 1_000_000;
    Connection::open(path)
        .unwrap()
        .execute_batch(&format!(
            "CREATE TABLE trans (id INTEGER PRIMARY KEY, dt_begin INTEGER NOT NULL, dt_end INTEGER, state_id INTEGER);
             CREATE TABLE trans_item (id INTEGER PRIMARY KEY, trans_id INTEGER, item_id INTEGER, action_id INTEGER,
                 state_id INTEGER);
             CREATE TABLE trans_item_action (id INTEGER PRIMARY KEY, name TEXT);
             INSERT INTO trans_item_action VALUES (1, 'Install'), (2, 'Upgrade'), (3, 'Downgrade'), (4, 'Reinstall'),
                 (5, 'Remove'), (6, 'Replaced'), (7, 'Reason Change');
             CREATE TABLE trans_item_state (id INTEGER PRIMARY KEY, name TEXT);
             INSERT INTO trans_item_state VALUES (1, 'Started'), (2, 'Ok'), (3, 'Error');
             CREATE TABLE trans_state (id INTEGER PRIMARY KEY, name TEXT);
             INSERT INTO trans_state VALUES (1, 'Started'), (2, 'Ok'), (3, 'Error');
             CREATE TABLE pkg_name (id INTEGER PRIMARY KEY, name TEXT);
             INSERT INTO pkg_name VALUES (1, 'pipewire'), (2, 'user-pick'), (3, 'gone'), (4, 'failed-item'),
                 (5, 'failed-run');
             CREATE TABLE arch (id INTEGER PRIMARY KEY, name TEXT);
             INSERT INTO arch VALUES (1, 'x86_64'), (2, 'noarch');
             CREATE TABLE rpm (item_id INTEGER, name_id INTEGER, epoch INTEGER, version TEXT, release TEXT,
                 arch_id INTEGER);
             INSERT INTO trans VALUES (1, 100, 101, 2), (2, {t}, {t} + 5, 2), (3, {t} + 100, {t} + 105, 3);
             INSERT INTO rpm VALUES (1, 1, 0, '1.4', '1', 2), (2, 1, 0, '1.2', '1', 1), (3, 2, 0, '1', '1', 1),
                 (4, 3, 0, '1', '1', 1), (5, 4, 0, '1', '1', 1), (6, 5, 0, '1', '1', 1);
             INSERT INTO trans_item (trans_id, item_id, action_id, state_id) VALUES (2, 1, 6, 1), (2, 2, 3, 1),
                 (2, 3, 7, 1), (2, 4, 5, 1), (2, 5, 1, 3), (3, 6, 1, 1);"
        ))
        .unwrap();
}

#[test]
fn dnf5_history_is_read_from_its_own_tables() {
    let dir = fedora();
    dnf5(dir.path());
    let (mut found, unread) = read_in(dir.path(), &Fake(none), march("02T00:00", "04T00:00"));
    found.sort_by(|a, b| a.name.cmp(&b.name));
    assert_eq!(
        short(&found),
        [
            (Removed, "gone", Some("1-1"), None),
            (Downgraded, "pipewire", Some("1.4-1"), Some("1.2-1")),
        ],
        "marking a package as wanted, or one that failed, is no change"
    );
    assert_eq!(unread, Vec::<String>::new());
}

#[test]
fn a_history_another_user_keeps_in_a_closed_folder_is_still_read() {
    let dir = fedora();
    dnf4(dir.path());
    let folder = dir.path().join("var/lib/dnf");
    let path = folder.join("history.sqlite");
    let writer = Connection::open(&path).unwrap();
    writer.execute_batch("PRAGMA journal_mode = WAL").unwrap();
    drop(writer);
    fs::set_permissions(&path, fs::Permissions::from_mode(0o444)).unwrap();
    fs::set_permissions(&folder, fs::Permissions::from_mode(0o555)).unwrap();
    let (found, unread) = read_in(dir.path(), &Fake(none), march("02T00:00", "04T00:00"));
    fs::set_permissions(&folder, fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(unread, Vec::<String>::new());
    assert_eq!(found.len(), 5);
}

#[test]
fn a_damaged_dnf_history_is_said_and_the_rpm_database_asked() {
    let dir = fedora();
    put(
        dir.path(),
        "var/lib/dnf/history.sqlite",
        "this is not a database, only text",
    );
    let (_, unread) = read_in(
        dir.path(),
        &Fake(|_: &str, _: &[&str]| ran("")),
        march("02T00:00", "04T00:00"),
    );
    assert_eq!(unread.len(), 2, "{unread:?}");
    assert!(unread[0].starts_with("dnf's history could not be read"), "{unread:?}");
}

fn flat(operation: &str, reference: &str, old: &str, new: &str) -> Entry {
    let fields = [
        ("OPERATION", operation),
        ("REF", reference),
        ("OLD_COMMIT", old),
        ("COMMIT", new),
    ];
    Entry {
        t_us: 5,
        fields: fields.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(),
    }
}

#[test]
fn flatpak_keeps_commits_for_versions_and_its_other_operations_are_no_change() {
    let app = "app/org.example.Player/x86_64/stable";
    let found = flatpak(&flat("deploy update", app, "0123456789abcdef", "fedcba9876543210")).unwrap();
    assert_eq!(
        short(std::slice::from_ref(&found)),
        [(
            Upgraded,
            "org.example.Player",
            Some("0123456789ab"),
            Some("fedcba987654")
        )]
    );
    assert!(flatpak(&flat("pull", app, "", "")).is_none());
    assert!(
        flatpak(&flat("uninstall", "", "", "")).is_none(),
        "a reference with no name"
    );
}

#[test]
fn versions_are_ordered_as_their_package_managers_order_them() {
    use Ordering::*;
    for (a, b, by) in [
        ("1.10-1", "1.9-1", Greater),
        ("1:1.0-1", "2.0-1", Greater),
        ("1.0~rc1-1", "1.0-1", Less),
        ("1.0^git1-1", "1.0-1", Greater),
        ("1.0^git1-1", "1.0.1-1", Less),
        ("1.0-1ubuntu2", "1.0-1ubuntu10", Less),
        ("1.01-1", "1.1-1", Equal),
        ("99999999999999999999999-1", "99999999999999999999998-1", Greater),
        ("", "", Equal),
    ] {
        assert_eq!(order(a, b), by, "{a} {b}");
        assert_eq!(order(b, a), by.reverse(), "{b} {a}");
    }
}

#[test]
fn roles_do_not_take_one_part_for_another() {
    for (name, expected) in [
        ("linux", Some(Role::Kernel)),
        ("linux-image-6.8.0-50-generic", Some(Role::Kernel)),
        ("linux-headers", None),
        ("linux-firmware", Some(Role::Firmware)),
        ("kernel-firmware-amdgpu", Some(Role::Firmware)),
        ("intel-ucode", Some(Role::Firmware)),
        ("libgl1-mesa-dri", Some(Role::Graphics)),
        ("network-manager", Some(Role::Network)),
        ("bluez", Some(Role::Bluetooth)),
        ("firefox", None),
    ] {
        assert_eq!(role(name), expected, "{name}");
    }
}

fn file(path: &str, when: &str) -> Change {
    let at = us(when);
    Change::new(When::last(at, at), Kind::FileWritten, path, Source::FileTimes).touching(Thing::Path(path.into()))
}

fn paths(c: &Change) -> Vec<&str> {
    c.touches
        .iter()
        .filter_map(|t| match t {
            Thing::Path(p) => p.to_str(),
            _ => None,
        })
        .collect()
}

#[test]
fn a_package_explains_only_its_own_files_and_only_while_it_was_being_installed() {
    let dir = arch(PACMAN);
    put(
        dir.path(),
        "var/lib/pacman/local/pipewire-1.2-1/files",
        "%FILES%\netc/\netc/pipewire/pipewire.conf\netc/pipewire/other.conf\n\n%BACKUP%\netc/pipewire/pipewire.conf\tabc\n",
    );
    let (mut changes, _) = read_in(dir.path(), &Fake(none), march("02T00:00", "04T00:00"));
    changes.extend([
        file("/etc/pipewire/pipewire.conf.pacnew", "2026-03-03T10:00:02Z"),
        file("/etc/pipewire/other.conf", "2026-03-03T18:00:00Z"),
        file("/etc/ld.so.cache", "2026-03-03T10:00:12Z"),
        file("/home/u/.config/app", "2026-03-03T10:00:02Z"),
    ]);
    explain_with(&mut changes, dir.path(), &Fake(none));
    let pipewire = changes.iter().find(|c| c.name == "pipewire").unwrap();
    assert_eq!(paths(pipewire), ["/etc/pipewire/pipewire.conf.pacnew"]);
    let files: Vec<(&str, bool)> = changes
        .iter()
        .filter(|c| c.kind == Kind::FileWritten)
        .map(|c| (c.name.as_str(), c.with_packages))
        .collect();
    assert_eq!(
        files,
        [
            ("/etc/pipewire/other.conf", false),
            ("/etc/ld.so.cache", true),
            ("/home/u/.config/app", false),
        ],
        "a file edited hours after the update is the user's own change"
    );
}

#[test]
fn dpkg_and_rpm_packages_explain_their_files_too() {
    let at = "2026-03-03T10:00:00Z";
    let package = |name: &str, source| change(When::at(us(at)), Upgraded, name, source);
    let dir = tempfile::tempdir().unwrap();
    put(
        dir.path(),
        "var/lib/dpkg/info/libfoo:amd64.list",
        "/.\n/etc\n/etc/foo.conf\n",
    );
    put(dir.path(), "var/lib/dpkg/info/bar.list", "/etc/bar.conf\n");
    let mut changes = vec![
        package("libfoo:amd64", Source::AptLog),
        package("bar:amd64", Source::AptLog),
        file("/etc/foo.conf", at),
        file("/etc/bar.conf.dpkg-dist", at),
    ];
    explain_with(&mut changes, dir.path(), &Fake(none));
    assert_eq!(changes.len(), 2);
    assert_eq!(paths(&changes[0]), ["/etc/foo.conf"]);
    assert_eq!(paths(&changes[1]), ["/etc/bar.conf.dpkg-dist"]);

    let rpm = Fake(|_: &str, args: &[&str]| {
        assert_eq!(args[3..], ["baz"], "a name that reads as an option is not passed on");
        ran("baz\t/etc/baz.conf\nbaz\t/usr/bin/baz\n")
    });
    let mut changes = vec![
        package("baz", Source::DnfHistory),
        package("--eval", Source::DnfHistory),
        file("/etc/baz.conf", at),
    ];
    explain_with(&mut changes, dir.path(), &rpm);
    assert_eq!(changes.len(), 2);
    assert_eq!(paths(&changes[0]), ["/etc/baz.conf"]);
}

#[test]
fn a_tool_that_hangs_is_ended_and_its_output_is_bounded_by_time() {
    let cancel = AtomicBool::new(false);
    let stop = Stop {
        cancel: &cancel,
        deadline: Instant::now() + Duration::from_millis(100),
    };
    let started = Instant::now();
    let ran = Limited(stop).run("sleep", &["30"]);
    assert_eq!(ran.unwrap_err().kind(), io::ErrorKind::TimedOut);
    let closed = Limited(stop).run("sh", &["-c", "exec >&-; sleep 30"]);
    assert_eq!(closed.unwrap_err().kind(), io::ErrorKind::TimedOut);
    assert!(started.elapsed() < Duration::from_secs(10));
}
