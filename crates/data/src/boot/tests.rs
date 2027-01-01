use std::os::unix::fs::PermissionsExt;

use jiff::tz::TimeZone;
use journal::packages::{Action, Manager};
use zbus::zvariant::{OwnedValue, Value};

use super::*;
use crate::changes::packages_tests::{dnf4, dnf5};

struct Fake {
    manager: Vec<(&'static str, u64)>,
    virtualization: &'static str,
    units: Vec<(&'static str, u64, u64, u64, Vec<&'static str>)>,
}

fn value(v: impl Into<Value<'static>>) -> OwnedValue {
    OwnedValue::try_from(v.into()).unwrap()
}

impl System for Fake {
    fn manager(&self) -> Result<Props, String> {
        let mut props: Props = self.manager.iter().map(|&(k, v)| (k.to_owned(), value(v))).collect();
        props.insert("Virtualization".into(), value(self.virtualization));
        Ok(props)
    }

    fn units(&self) -> Result<Vec<Props>, String> {
        Ok(self
            .units
            .iter()
            .map(|(name, activating, active, inactive, after)| {
                let after: Vec<String> = after.iter().map(|&a| a.to_owned()).collect();
                Props::from([
                    ("Id".to_owned(), value(*name)),
                    ("InactiveExitTimestampMonotonic".to_owned(), value(*activating)),
                    ("ActiveEnterTimestampMonotonic".to_owned(), value(*active)),
                    ("InactiveEnterTimestampMonotonic".to_owned(), value(*inactive)),
                    ("After".to_owned(), value(after)),
                ])
            })
            .collect())
    }

    fn default_target(&self) -> Result<String, String> {
        Ok("multi.target".into())
    }
}

const S: u64 = 1_000_000;

fn machine() -> Fake {
    Fake {
        manager: vec![
            ("FirmwareTimestampMonotonic", 19 * S),
            ("LoaderTimestampMonotonic", 5 * S),
            ("InitRDTimestampMonotonic", 2 * S),
            ("UserspaceTimestampMonotonic", 3 * S),
            ("FinishTimestampMonotonic", 20 * S),
        ],
        virtualization: "",
        units: vec![
            (
                "multi.target",
                12 * S,
                12 * S,
                0,
                vec!["web.service", "early.service", "gone.service"],
            ),
            (
                "web.service",
                10 * S + 1000,
                12 * S - 1000,
                0,
                vec!["net.service", "early.service"],
            ),
            ("net.service", 4 * S, 10 * S, 0, vec!["early.service"]),
            ("early.service", 3 * S + 100, 3 * S + 200, 0, vec![]),
            ("oneshot.service", 5 * S, 0, 8 * S, vec![]),
            ("slow.service", 6 * S, 0, 0, vec![]),
            ("never.service", 0, 0, 0, vec![]),
            ("restarted.service", 30 * S, 31 * S, 30 * S - 1, vec![]),
        ],
    }
}

fn names(chain: &[Link]) -> Vec<&str> {
    chain.iter().map(|l| l.name.as_str()).collect()
}

fn phases(boot: &Boot) -> Vec<(PhaseKind, i64, Option<u64>)> {
    boot.phases.iter().map(|p| (p.kind, p.start_us, p.length_us)).collect()
}

#[test]
fn phases_follow_each_other_from_power_on() {
    let boot = read_from(&machine()).unwrap();
    let s = S as i64;
    assert_eq!(
        phases(&boot),
        [
            (PhaseKind::Firmware, -19 * s, Some(14 * S)),
            (PhaseKind::Loader, -5 * s, Some(5 * S)),
            (PhaseKind::Kernel, 0, Some(2 * S)),
            (PhaseKind::Initrd, 2 * s, Some(S)),
            (PhaseKind::Userspace, 3 * s, Some(17 * S)),
        ]
    );
    assert!(!boot.starting);
}

#[test]
fn zero_values_leave_their_phase_out() {
    let mut fake = machine();
    fake.manager = vec![
        ("FirmwareTimestampMonotonic", 0),
        ("UserspaceTimestampMonotonic", 3 * S),
        ("FinishTimestampMonotonic", 20 * S),
    ];
    let kinds: Vec<_> = read_from(&fake).unwrap().phases.iter().map(|p| p.kind).collect();
    assert_eq!(kinds, [PhaseKind::Kernel, PhaseKind::Userspace]);
}

#[test]
fn a_container_has_only_userspace_and_starts_at_zero() {
    let mut fake = machine();
    fake.virtualization = "lxc";
    let boot = read_from(&fake).unwrap();
    assert_eq!(phases(&boot), [(PhaseKind::Userspace, 0, Some(17 * S))]);
    assert_eq!(boot.units[0].start_us, 100);
}

#[test]
fn units_are_those_activated_during_boot() {
    let boot = read_from(&machine()).unwrap();
    let listed: Vec<_> = boot.units.iter().map(|u| (u.name.as_str(), u.length_us)).collect();
    assert_eq!(
        listed,
        [
            ("early.service", Some(100)),
            ("net.service", Some(6 * S)),
            ("oneshot.service", Some(3 * S)),
            ("slow.service", None),
            ("web.service", Some(2 * S - 2000)),
            ("multi.target", Some(0)),
        ]
    );
    let longest: Vec<_> = boot.longest().iter().map(|u| u.name.as_str()).collect();
    assert_eq!(longest[..3], ["net.service", "oneshot.service", "web.service"]);
    assert_eq!(longest.last(), Some(&"slow.service"));
}

#[test]
fn the_critical_chain_follows_the_latest_of_what_each_unit_is_ordered_after() {
    let boot = read_from(&machine()).unwrap();
    assert_eq!(
        names(&boot.chain),
        ["multi.target", "web.service", "net.service", "early.service"]
    );
    let waited: Vec<_> = boot.chain.iter().map(|l| l.waited_for.as_deref()).collect();
    assert_eq!(
        waited,
        [Some("web.service"), Some("net.service"), None, None],
        "net.service began 800ms after early.service, so was not waiting on it"
    );
}

#[test]
fn a_unit_started_just_after_what_it_follows_waited_for_it_on_a_slow_machine_too() {
    for (gap_us, expected) in [(53_000, true), (100_000, true), (100_001, false)] {
        let mut fake = machine();
        fake.units = vec![
            ("first.service", S, 2 * S, 0, vec![]),
            ("next.service", 2 * S + gap_us, 3 * S, 0, vec!["first.service"]),
        ];
        let boot = read_from(&fake).unwrap();
        let next = boot.units.iter().find(|u| u.name == "next.service").unwrap();
        assert_eq!(next.waited_for.is_some(), expected, "{gap_us} us after");
    }
}

#[test]
fn what_began_long_after_a_target_was_reached_did_not_hold_it_up() {
    let mut fake = machine();
    fake.units = vec![
        ("multi.target", 12 * S, 12 * S, 0, vec!["local.target"]),
        ("local.target", 3 * S, 3 * S, 0, vec!["disk.mount", "container.mount"]),
        ("disk.mount", 2 * S, 3 * S, 0, vec![]),
        ("container.mount", 11 * S, 11 * S, 0, vec![]),
    ];
    assert_eq!(
        names(&read_from(&fake).unwrap().chain),
        ["multi.target", "local.target", "disk.mount"]
    );
}

#[test]
fn a_cycle_ends_the_chain() {
    let mut fake = machine();
    fake.units = vec![
        ("multi.target", 5 * S, 5 * S, 0, vec!["a.service"]),
        ("a.service", 4 * S, 5 * S, 0, vec!["multi.target"]),
    ];
    assert_eq!(names(&read_from(&fake).unwrap().chain), ["multi.target", "a.service"]);
}

#[test]
fn a_boot_still_starting_says_so() {
    let mut fake = machine();
    fake.manager.retain(|(k, _)| *k != "FinishTimestampMonotonic");
    let boot = read_from(&fake).unwrap();
    assert!(boot.starting);
    assert_eq!(boot.phases.last().unwrap().length_us, None);
    assert!(boot.chain.is_empty());
}

fn entry(t_us: u64, boot: &str, uid: &str, pid: &str, message: &str) -> Entry {
    let fields = [
        ("MESSAGE_ID", STARTUP_FINISHED),
        ("_BOOT_ID", boot),
        ("_UID", uid),
        ("_PID", pid),
        ("KERNEL_USEC", "2000000"),
        ("USERSPACE_USEC", "3000000"),
        ("MESSAGE", message),
    ];
    Entry {
        t_us,
        fields: fields.iter().map(|&(k, v)| (k.to_owned(), v.to_owned())).collect(),
    }
}

#[test]
fn a_startup_entry_from_anyone_but_the_system_manager_is_ignored() {
    let entries = [
        entry(100 * S, "a", "1000", "1", ""),
        entry(101 * S, "b", "0", "812", ""),
        entry(102 * S, "c", "1000", "812", ""),
        entry(103 * S, "d", "0", "1", ""),
        entry(900 * S, "d", "0", "1", ""),
    ];
    let boots = recorded(&entries);
    assert_eq!(boots.len(), 1, "one per boot, from PID 1 as root");
    assert_eq!((boots[0].id.as_str(), boots[0].finished_us), ("d", 103 * S));
}

#[test]
fn firmware_and_loader_times_are_read_from_the_message() {
    let message =
        "Startup finished in 1min 2.500s (firmware) + 372ms (loader) + 2s (kernel) + 3s (userspace) = 1min 7.872s.";
    let boot = &recorded(&[entry(100 * S, "a", "0", "1", message)])[0];
    assert_eq!(boot.firmware_us, Some(62_500_000));
    assert_eq!(boot.loader_us, Some(372_000));
    assert_eq!(boot.initrd_us, None);
    assert_eq!(boot.total_us(), 67_872_000);
}

#[test]
fn package_changes_are_listed_with_the_boot_that_followed_them() {
    let change = |name: &str, end_us| Transaction {
        manager: Manager::Pacman,
        start_us: end_us,
        end_us,
        command: None,
        requested_by: None,
        changes: vec![Change {
            action: Action::Upgraded,
            name: name.into(),
            old: None,
            new: None,
        }],
        warnings: Vec::new(),
    };
    let mut boots = recorded(&[entry(100 * S, "a", "0", "1", ""), entry(200 * S, "b", "0", "1", "")]);
    add_changes(
        &mut boots,
        &[
            change("before", 90 * S),
            change("between", 150 * S),
            change("after", 198 * S),
        ],
    );
    let names: Vec<_> = boots[1].changes.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(names, ["between"]);
    assert!(boots[0].changes.is_empty());
}

#[test]
fn fedora_and_opensuse_history_is_read_and_listed_with_the_boot_that_followed_it() {
    let dir = tempfile::tempdir().unwrap();
    dnf4(dir.path());
    dnf5(dir.path());
    let t = "strftime('%s', '2026-03-03 09:00:00')";
    // the same transaction in both databases is listed once
    rusqlite::Connection::open(dir.path().join("var/lib/dnf/history.sqlite"))
        .unwrap()
        .execute_batch(&format!(
            "INSERT INTO trans VALUES (4, {t}, {t} + 5, 1);
             INSERT INTO rpm VALUES (9, 'pipewire', 0, '1.4', '1', 'noarch'), (10, 'pipewire', 0, '1.2', '1', 'x86_64');
             INSERT INTO trans_item (trans_id, item_id, action, state) VALUES (4, 9, 7, 1), (4, 10, 2, 1);"
        ))
        .unwrap();
    let zypp = dir.path().join("var/log/zypp");
    std::fs::create_dir_all(&zypp).unwrap();
    std::fs::write(
        zypp.join("history-20260302"),
        "2026-03-01 09:00:00|install|Mesa|24.1-1|x86_64||repo|aa|\n",
    )
    .unwrap();
    std::fs::write(
        zypp.join("history"),
        "2026-03-03 10:00:00|command|root@host|'zypper' 'dup'|\n\
         2026-03-03 10:00:01|install|Mesa|24.2-1|x86_64||repo|aa|\n",
    )
    .unwrap();

    let at = |s: &str| s.parse::<jiff::Timestamp>().unwrap().as_microsecond() as u64;
    let history = packages::read_history_under(dir.path(), at("2026-03-02T00:00:00Z"), &TimeZone::UTC, |_| None);
    let managers: Vec<_> = history.iter().map(|t| t.manager).collect();
    assert_eq!(managers, [Manager::Dnf, Manager::Dnf, Manager::Dnf, Manager::Zypp]);
    assert_eq!(history[3].command.as_deref(), Some("zypper dup"));
    assert_eq!(history[3].changes[0].action, Action::Upgraded);
    assert_eq!(history[3].changes[0].old.as_deref(), Some("24.1-1"));

    let boot = |t: &str, id| entry(at(t), id, "0", "1", "");
    let mut boots = recorded(&[boot("2026-03-02T00:00:00Z", "a"), boot("2026-03-04T00:00:00Z", "b")]);
    add_changes(&mut boots, &history);
    for name in ["mesa-dri-drivers", "pipewire", "Mesa"] {
        assert!(boots[1].changes.iter().any(|c| c.name == name), "{name}");
    }

    std::fs::create_dir_all(dir.path().join("run")).unwrap();
    std::fs::write(dir.path().join("run/ostree-booted"), "").unwrap();
    assert!(
        packages::read_history_under(dir.path(), 0, &TimeZone::UTC, |_| None)
            .iter()
            .all(|t| t.manager != Manager::Dnf),
        "an image's databases tell how it was built"
    );
}

#[test]
fn a_zypper_history_that_only_the_helper_may_read_is_listed_as_an_open_one_is() {
    let dir = tempfile::tempdir().unwrap();
    let zypp = dir.path().join("var/log/zypp");
    std::fs::create_dir_all(&zypp).unwrap();
    let text = "2026-03-01 09:00:00|install|Mesa|24.1-1|x86_64||repo|aa|\n\
                2026-03-03 10:00:00|command|root@host|'zypper' 'dup'|\n\
                2026-03-03 10:00:01|install|Mesa|24.2-1|x86_64||repo|aa|\n";
    std::fs::write(zypp.join("history"), text).unwrap();
    let since = "2026-03-03T10:00:01Z"
        .parse::<jiff::Timestamp>()
        .unwrap()
        .as_microsecond() as u64;
    let history = |helper: Option<schema::zypper::Answer>| {
        packages::read_history_under(dir.path(), since, &TimeZone::UTC, |_| helper)
    };
    let open = history(None);
    assert_eq!(open.len(), 1);
    assert_eq!(open[0].changes[0].action, Action::Upgraded);
    std::fs::set_permissions(&zypp, std::fs::Permissions::from_mode(0o000)).unwrap();
    let closed = packages::zypp_denied(dir.path());
    let without = history(None);
    let with = history(Some(schema::zypper::Answer::of(text.lines())));
    std::fs::set_permissions(&zypp, std::fs::Permissions::from_mode(0o755)).unwrap();
    // root may open it all the same
    if closed {
        assert_eq!(without, []);
        assert_eq!(with, open);
    }
}
