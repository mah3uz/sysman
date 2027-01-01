use std::os::unix::fs::{PermissionsExt, symlink};

use super::*;
use crate::logs::now_us;

const DAY: u64 = 86_400_000_000;

fn entry(t_us: u64, field: &str, name: &str) -> Entry {
    Entry {
        t_us,
        fields: [(field.to_owned(), name.to_owned())].into(),
    }
}

fn judged(entries: &[(u64, &str)], started: &[(u64, &str)]) -> Vec<(Kind, String, u64)> {
    let range = Range {
        from: 10 * DAY,
        to: 20 * DAY,
    };
    let mut units = BTreeMap::new();
    for (t, name) in entries {
        tally(&mut units, &entry(*t, "UNIT", name), range);
    }
    let next = |key: &Key, after: u64| {
        let found = started.iter().find(|(t, name)| *name == key.name && *t > after);
        Ok(found.map(|(t, _)| *t))
    };
    let found = judge(&units, next).unwrap();
    found.into_iter().map(|c| (c.kind, c.name, c.when.from_us)).collect()
}

#[test]
fn a_unit_begins_to_fail_only_when_it_did_not_fail_before() {
    assert_eq!(
        judged(
            &[
                (12 * DAY, "new.service"),
                (11 * DAY, "new.service"),
                (3 * DAY, "old.service"),
                (12 * DAY, "old.service")
            ],
            &[]
        ),
        [(Kind::BeganFailing, "new.service".to_owned(), 11 * DAY)],
        "one that failed the week before was not broken by a change in this time"
    );
}

#[test]
fn a_unit_works_again_only_after_its_last_failure() {
    assert_eq!(
        judged(
            &[(11 * DAY, "a.service"), (13 * DAY, "a.service"), (9 * DAY, "b.service")],
            &[(12 * DAY, "a.service"), (15 * DAY, "b.service")],
        ),
        [
            (Kind::BeganFailing, "a.service".to_owned(), 11 * DAY),
            (Kind::StoppedFailing, "b.service".to_owned(), 15 * DAY),
        ]
    );
}

#[test]
fn units_with_a_random_name_are_the_same_unit_each_time_and_one_off_runs_are_none() {
    assert_eq!(
        judged(
            &[
                (3 * DAY, "app-org.example.Term@0123456789abcdef.service"),
                (12 * DAY, "app-org.example.Term@fedcba9876543210.service"),
                (12 * DAY, "run-u123.service"),
                (12 * DAY, "session-4.scope"),
                (12 * DAY, "systemd-coredump@1-22-0.service"),
            ],
            &[],
        ),
        []
    );
    assert_eq!(
        key(&entry(1, "UNIT", "getty@tty1.service")).unwrap().0.name,
        "getty@tty1.service"
    );
    assert!(key(&entry(1, "USER_UNIT", "a.service")).unwrap().0.user);
    assert!(key(&entry(1, "MESSAGE", "a.service")).is_none());
}

#[test]
fn links_tell_what_was_enabled_masked_or_removed() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("system");
    let wants = root.join("multi-user.target.wants");
    std::fs::create_dir_all(&wants).unwrap();
    symlink("/usr/lib/systemd/system/ssh.service", wants.join("ssh.service")).unwrap();
    symlink("/dev/null", root.join("cups.service")).unwrap();
    symlink(
        "/usr/lib/systemd/system/sddm.service",
        root.join("display-manager.service"),
    )
    .unwrap();
    std::fs::create_dir(root.join("ssh.service.d")).unwrap();
    let range = Range {
        from: now_us() - DAY,
        to: now_us() + DAY,
    };
    let (mut found, unread) = links(&[(root.clone(), false)], range, false);
    found.sort_by(|a, b| a.name.cmp(&b.name));
    let short: Vec<_> = found
        .iter()
        .map(|c| (c.kind, c.name.as_str(), c.after.as_deref(), c.when.earlier_lost))
        .collect();
    assert_eq!(
        short,
        [
            (Kind::UnitMasked, "cups.service", None, true),
            (Kind::UnitEnabled, "display-manager.service", Some("sddm.service"), true),
            (Kind::UnitEnabled, "ssh.service", None, true),
        ]
    );
    assert_eq!(unread, Vec::<String>::new());

    std::fs::remove_file(wants.join("ssh.service")).unwrap();
    let (found, _) = links(&[(root, false)], range, false);
    let removed: Vec<_> = found.iter().filter(|c| c.kind == Kind::UnitLinkRemoved).collect();
    assert_eq!(removed.len(), 1);
    assert_eq!(removed[0].name, "multi-user.target");
}

#[test]
fn snapd_mounts_are_updates_of_snaps_not_units_a_person_turned_on() {
    let dir = tempfile::tempdir().unwrap();
    let wants = dir.path().join("multi-user.target.wants");
    std::fs::create_dir_all(&wants).unwrap();
    for name in ["snap-gnome\\x2d42-141.mount", "snap-gnome\\x2d42-99.mount"] {
        symlink(format!("/etc/systemd/system/{name}"), wants.join(name)).unwrap();
    }
    let range = Range {
        from: now_us() - DAY,
        to: now_us() + DAY,
    };
    let (found, _) = links(&[(dir.path().to_owned(), false)], range, false);
    let newest = found.last().unwrap();
    assert_eq!(newest.kind, Kind::Package(PackageChange::Upgraded));
    assert_eq!(newest.name, "gnome-42");
    assert_eq!(
        (newest.before.as_deref(), newest.after.as_deref()),
        (Some("99"), Some("141"))
    );
    assert!(found.iter().all(|c| c.source == Source::SnapLinks));
}

#[test]
fn unit_folders_that_are_closed_or_absent_are_said() {
    let dir = tempfile::tempdir().unwrap();
    let range = Range { from: 0, to: now_us() };
    assert_eq!(links(&[(dir.path().join("none"), false)], range, false).1.len(), 1);
    let closed = dir.path().join("closed");
    std::fs::create_dir(&closed).unwrap();
    std::fs::set_permissions(&closed, std::fs::Permissions::from_mode(0o000)).unwrap();
    let (found, unread) = links(&[(closed.clone(), false)], range, false);
    std::fs::set_permissions(&closed, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert!(found.is_empty());
    assert_eq!(unread.len(), 1, "{unread:?}");
    assert!(unread[0].contains("could not be read"), "{unread:?}");
}

#[test]
fn on_nixos_a_unit_folder_built_with_the_system_is_not_read() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("system");
    std::os::unix::fs::symlink("/etc/static/systemd/none-here", &root).unwrap();
    let range = Range { from: 0, to: u64::MAX };
    assert_eq!(links(&[(root.clone(), false)], range, true), (Vec::new(), Vec::new()));
    assert_eq!(
        links(&[(root, false)], range, false).1.len(),
        1,
        "elsewhere it is looked for"
    );
}
