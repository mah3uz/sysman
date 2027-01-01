use std::sync::atomic::AtomicBool;
use std::time::Instant;

use journal::files::{FileLog, Found, Packing, Part, Source as Log};

use super::made_up::{Made, case, changes, package};
use super::*;
use crate::changes::Stop;
use crate::logs::{current_boot_id, open_journal};

#[test]
#[ignore = "reads this machine's journal, package log and settings folders"]
fn real_starts() {
    let boots = open_journal().unwrap().boots().unwrap();
    let back: usize = std::env::var("BACK").map_or(1, |b| b.parse().unwrap());
    let boot = &boots[boots.len() - 1 - back];
    println!("{} of {} boots, now {}", boot.id, boots.len(), current_boot_id());
    let stop = AtomicBool::new(false);
    for id in [&boot.id, &boots.last().unwrap().id] {
        let began = Instant::now();
        let side = read::side(id, &Stop::new(&stop)).unwrap().unwrap();
        println!(
            "one side: {:?}, {} units, {} patterns, {}..{} s, finished {:?}, signed in {:?}, cut {}",
            began.elapsed(),
            side.units.len(),
            side.lines.len(),
            side.from_us / SECOND,
            side.to_us / SECOND,
            side.finished,
            side.user_finished,
            side.cut,
        );
    }
    let began = Instant::now();
    let found = Reading::default().job(With::Start(boot.id.clone()))().unwrap();
    println!("compared in {:?}", began.elapsed());
    let began = Instant::now();
    let ids = boots.iter().rev().skip(1).take(30).map(|b| b.id.clone()).collect();
    Reading::default().job(With::Usual(ids))().unwrap();
    println!("with the choice of a usual one: {:?}", began.elapsed());
    println!(
        "units {:#?}\nminor {:#?}\nalike {}",
        found.units, found.minor, found.alike
    );
    println!("failed {:#?}", found.failed);
    for s in &found.said {
        println!(
            "{} {:?} {} {}x p{} {}",
            if s.passing { "~" } else { "!" },
            s.which,
            s.source,
            s.times,
            s.priority,
            s.text
        );
    }
    println!("devices {:#?}\nnot compared {:#?}", found.devices, found.not_compared);
    println!("near {} of {}", found.near, found.changes.len());
    for c in found.changes.iter().take(found.near + 3) {
        println!("{:?} {} {:?} {:?} {:?}", c.kind, c.name, c.role, c.before, c.after);
    }
}

const THEN: u64 = 1_798_416_000 * SECOND;
const NOW: u64 = THEN + 86_400 * SECOND;
const LINUX: &str = "6.17.1-arch1-1";

fn plain(this: Made, earlier: Made) -> Comparison {
    compare(&this.side(), &earlier.side(), &Habit::default(), Changes::default())
}

fn names(units: &[UnitTime]) -> Vec<(&str, How)> {
    units.iter().map(|u| (u.name.as_str(), u.how)).collect()
}

#[test]
fn two_ordinary_starts_differ_in_nothing_that_matters() {
    let found = case("same").unwrap();
    assert!(
        found.units.is_empty() && found.failed.is_empty() && found.devices.is_empty(),
        "{found:?}"
    );
    assert!(
        found.said.is_empty(),
        "other numbers make no other message: {:?}",
        found.said
    );
    assert!(found.alike > 5, "what was compared is counted");
    assert_eq!((found.near, found.changes.len()), (0, 1), "ripgrep starts nothing");
    assert!(found.not_compared.is_empty(), "{:?}", found.not_compared);
}

#[test]
fn a_slow_start_names_the_unit_that_took_longest_first_and_the_changes_near_it() {
    let found = case("slow").unwrap();
    assert_eq!(
        names(&found.units),
        [
            ("NetworkManager-wait-online.service", How::Longer),
            ("docker.service", How::Longer),
            ("tailscaled.service", How::New),
            ("cups.service", How::Missing),
        ]
    );
    let first: Vec<&str> = found.changes[..3].iter().map(|c| c.name.as_str()).collect();
    assert_eq!(
        first,
        ["/etc/NetworkManager/conf.d/20-dns.conf", "networkmanager", "Linux"],
        "what has to do with the slow unit stands before the kernel"
    );
    let rest: Vec<&str> = found.changes[found.near..].iter().map(|c| c.name.as_str()).collect();
    assert!(
        rest.contains(&"firefox") && rest.last() == Some(&"/home/alex/.config/btop/btop.conf"),
        "{rest:?}"
    );
    assert_eq!(
        found.said.len(),
        2,
        "the same message twice is one line: {:?}",
        found.said
    );
}

#[test]
fn a_missing_device_and_what_failed_without_it_are_found() {
    let found = case("device").unwrap();
    let devices: Vec<_> = found.devices.iter().map(|d| (d.kind, d.name.as_str())).collect();
    assert_eq!(devices, [(Kind::DeviceLost, "Intel AX210 Bluetooth")]);
    let failed: Vec<&str> = found.failed.iter().map(|f| f.name.as_str()).collect();
    assert_eq!(failed, ["bluetooth.service", "wireplumber.service"]);
    assert_eq!(found.failed[0].why, "the program reported an error");
}

#[test]
fn what_an_earlier_start_had_no_time_for_is_not_called_new() {
    let found = case("incomplete").unwrap();
    assert!(
        found.failed.is_empty(),
        "docker might have failed there too: {:?}",
        found.failed
    );
    assert!(found.units.is_empty() && found.earlier.timed.is_none());
    assert_eq!(
        found.said.len(),
        1,
        "but what that start did say is known not to be repeated"
    );
    assert_eq!(found.said[0].which, Which::Earlier);
    let told = found.not_compared.join(" ");
    assert!(
        told.contains("did not finish") && told.contains("ends after 14.0 s"),
        "{told}"
    );
}

#[test]
fn a_start_whose_first_lines_are_gone_loses_no_devices() {
    let whole = || Made::usual(NOW, LINUX);
    let mut pruned = Made::usual(THEN, LINUX).side();
    (pruned.kernel, pruned.from_us) = (Lines::default(), 40 * SECOND);
    let mut this = whole();
    this.kernel(3_000, 3, "ata1: failed command");
    let found = compare(&this.side(), &pruned, &Habit::default(), Changes::default());
    assert!(found.devices.is_empty() && found.said.is_empty(), "{found:?}");
    assert!(
        found.not_compared[0].contains("first 40.0 s"),
        "{:?}",
        found.not_compared
    );
}

#[test]
fn what_starts_before_had_now_and_then_is_not_told_as_new() {
    let mut habit = Habit {
        starts: 1,
        ..Habit::default()
    };
    let mut before = Made::usual(THEN - 86_400 * SECOND, LINUX);
    before.kernel(4_000, 4, "usb 1-4: reset high-speed USB device number 7");
    before.unit("packagekit.service", false, 6_000, 300);
    habit.seen = before.side();
    let mut this = Made::usual(NOW, LINUX);
    this.kernel(4_100, 4, "usb 1-4: reset high-speed USB device number 9");
    this.kernel(4_200, 4, "nvme0: controller is down");
    this.unit("packagekit.service", false, 6_100, 300);
    this.unit("tailscaled.service", false, 7_000, 300);
    let mut earlier = Made::usual(THEN, LINUX);
    earlier.kernel(4_300, 4, "a line of that start alone");
    let found = compare(&this.side(), &earlier.side(), &habit, Changes::default());
    let new: Vec<&str> = found
        .said
        .iter()
        .filter(|s| !s.passing)
        .map(|s| s.text.as_str())
        .collect();
    assert_eq!(new, ["nvme0: controller is down"]);
    assert_eq!(found.said.len(), 3, "the rest is still there to be opened");
    assert_eq!(names(&found.units), [("tailscaled.service", How::New)]);
    assert_eq!(names(&found.minor), [("packagekit.service", How::New)]);
}

#[test]
fn units_that_timers_and_sockets_start_come_and_go() {
    let mut this = Made::usual(NOW, LINUX);
    this.unit("shadow.service", false, 6_000, 100);
    let found = plain(this, Made::usual(THEN, LINUX));
    assert_eq!(names(&found.minor), [("shadow.service", How::New)]);
    assert!(found.units.is_empty());
}

#[test]
fn units_started_before_the_journal_took_over_are_not_called_new() {
    let mut this = Made::usual(NOW, LINUX);
    this.unit("systemd-random-seed.service", false, 4_000, 30);
    this.unit("systemd-journal-flush.service", false, 4_100, 30);
    let mut earlier = Made::usual(THEN, LINUX);
    earlier.unit("systemd-journal-flush.service", false, 4_100, 30);
    assert!(plain(this, earlier).units.is_empty());
}

#[test]
fn own_services_are_not_missing_where_nobody_signed_in() {
    let mut earlier = Made::usual(THEN, LINUX).side();
    earlier.units.retain(|key, _| !key.user);
    earlier.user_finished = None;
    let mut this = Made::usual(NOW, LINUX);
    this.fail("wireplumber.service", true, 21_100, "timeout");
    let found = compare(&this.side(), &earlier, &Habit::default(), Changes::default());
    assert!(found.units.is_empty() && found.failed.is_empty(), "{found:?}");
    assert!(found.not_compared.iter().any(|n| n.contains("signed in")));
}

#[test]
fn a_unit_that_failed_and_then_started_is_said_to_have_recovered() {
    let mut this = Made::usual(NOW, LINUX);
    this.fail("cups.service", false, 6_000, "timeout");
    let mut side = this.side();
    let again = Entry {
        t_us: NOW + 9 * SECOND,
        fields: [
            ("MESSAGE_ID", STARTED),
            ("UNIT", "cups.service"),
            ("JOB_RESULT", "done"),
            (MONOTONIC, "9000000"),
        ]
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .into(),
    };
    side.note_unit(&again);
    let earlier = Made::usual(THEN, LINUX).side();
    let found = compare(&side, &earlier, &Habit::default(), Changes::default());
    assert!(found.failed[0].recovered, "{:?}", found.failed);
}

#[test]
fn a_package_of_the_missing_device_comes_before_the_kernel() {
    let mut this = Made::usual(NOW, "6.17.2-arch1-1");
    this.without_device("pci 0000:0c");
    let update = vec![
        package("mesa", "1", "2", Some(Role::Graphics), THEN),
        package("pipewire", "1", "2", Some(Role::Sound), THEN),
    ];
    let earlier = Made::usual(THEN, LINUX).side();
    let found = compare(&this.side(), &earlier, &Habit::default(), changes(update));
    let order: Vec<&str> = found.changes.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(order, ["pipewire", "Linux", "mesa"]);
}

#[test]
fn without_a_journal_two_starts_in_the_kernels_log_file_are_compared() {
    let line = |day: u32, second: u32, text: &str| format!("Dec {day} 10:00:{second:02} box kernel: {text}\n");
    let mut log = String::new();
    for (day, mouse) in [(27, true), (28, true), (29, false)] {
        log += &line(day, 0, &format!("[    0.000000] Linux version 6.1.{day} (build@host)"));
        if mouse {
            log += &line(
                day,
                1,
                "[    1.000000] usb 1-2: New USB device found, idVendor=046d, idProduct=c08b, bcdDevice=27.03",
            );
            log += &line(day, 1, "[    1.000100] usb 1-2: Product: Gaming Mouse");
        }
        log += &line(day, 40, "[  900.000000] later than the start");
    }
    log += "Dec 29 10:20:00 box cron: Linux version of another program\n";
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("kern.log");
    std::fs::write(&path, &log).unwrap();
    let source = Log {
        path: path.clone(),
        program: "syslog".into(),
        found: vec![Found::Known],
        size: log.len() as u64,
        modified_us: NOW,
        closed: None,
        format: None,
        parts: vec![Part {
            path,
            size: log.len() as u64,
            modified_us: NOW,
            packing: Packing::None,
            guard: Default::default(),
        }],
    };
    let mut file = FileLog::open(&source).unwrap();
    let stop = AtomicBool::new(false);
    let lines = kernel_log::last_two(&mut file, &Stop::new(&stop)).unwrap();
    let (this, earlier) = kernel_log::split(lines).unwrap();
    let found = compare(&this, &earlier, &Habit::default(), Changes::default());
    assert_eq!(found.this.kernel.as_deref(), Some("6.1.29"));
    assert_eq!(
        found.earlier.kernel.as_deref(),
        Some("6.1.28"),
        "not the oldest in the file"
    );
    let devices: Vec<_> = found.devices.iter().map(|d| (d.kind, d.name.as_str())).collect();
    assert_eq!(devices, [(Kind::DeviceLost, "Gaming Mouse")]);
    assert!(found.not_compared[0].contains("Only the kernel's messages"));
}

#[test]
fn a_kernel_warning_is_one_message_without_its_registers() {
    let mut this = Made::usual(NOW, LINUX);
    this.kernel(4_000, 4, "------------[ cut here ]------------");
    this.kernel(
        4_000,
        4,
        "WARNING: drm/crtc.c:371 at flip_event+0x1f8/0x210, CPU#9: modeset/385",
    );
    this.kernel(4_001, 4, "RIP: 0010:flip_event+0x1f8/0x210");
    this.kernel(4_001, 4, "Call Trace:");
    this.kernel(4_002, 4, "---[ end trace 0000000000000000 ]---");
    this.kernel(4_003, 4, "nvme0: controller is down");
    let found = plain(this, Made::usual(THEN, LINUX));
    let said: Vec<&str> = found.said.iter().map(|s| s.text.as_str()).collect();
    assert_eq!(said.len(), 2, "{said:?}");
    assert!(said.iter().any(|s| s.starts_with("WARNING")) && said.contains(&"nvme0: controller is down"));
}

#[test]
fn a_start_that_never_finished_can_be_picked() {
    let start = |id: &str, first_us| journal::reader::Boot {
        id: id.into(),
        first_us,
        last_us: first_us + SECOND,
    };
    let starts = [start("cleared", 1), start("done", 2), start("cut", 3), start("now", 4)];
    let mut done = Made::usual(THEN, LINUX).side().timed.unwrap();
    done.id = "done".into();
    let found = unfinished(&starts, &[done], "now");
    assert_eq!(
        found,
        [Unfinished {
            id: "cut".into(),
            began_us: 3
        }],
        "not the running one, a finished one, or the oldest, whose lines may be gone"
    );
}
