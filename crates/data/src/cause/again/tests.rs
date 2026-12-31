use super::super::made_up::{Fixture, case, thing};
use super::*;

const NOW_US: u64 = 1_760_000_000_000_000;
const MINUTE_US: u64 = 60_000_000;
const HOUR_US: u64 = 60 * MINUTE_US;

/// Closed 5 hours ago and looked at an hour ago.
fn look(text: &str, kind: &str, of: &str) -> Again {
    look_after(text, kind, of, 5 * HOUR_US, HOUR_US)
}

fn look_after(text: &str, kind: &str, of: &str, closed: u64, looked: u64) -> Again {
    let machine = Fixture {
        case: case(text, NOW_US),
        now_us: NOW_US,
        hold: false,
    };
    let (thing, never) = (thing(of), AtomicBool::new(false));
    let signs = [(kind, &thing)];
    let (after, looked) = (NOW_US - closed, NOW_US - looked);
    let (now, mut found) = again_with(&machine, &Areas::load(), &signs, after, looked, &never);
    assert_eq!((now, found.len()), (NOW_US, 1));
    found.remove(0)
}

#[track_caller]
fn back(found: Again) -> (u64, String) {
    let Again::Back { at_us, says, evidence } = found else {
        panic!("{found:?}")
    };
    let texts = says.into_iter().chain(evidence.into_iter().map(|e| e.text));
    ((NOW_US - at_us) / MINUTE_US, texts.collect::<Vec<_>>().join("\n"))
}

#[track_caller]
fn unseen(found: Again) -> String {
    let Again::Unseen(why) = found else { panic!("{found:?}") };
    why
}

fn away(looked: u64, before: &'static str) -> Again {
    Again::Not {
        from_us: NOW_US - looked,
        before,
    }
}

fn web(state: &str, failed_ago: &str) -> String {
    format!(
        "unit = [{{ name = \"web.service\", load = \"loaded\", {state} }}]
        run = [{{ of = \"system:web.service\", ended = {{ start_ago = \"{failed_ago}\", end_ago = \"{failed_ago}\", first_ago = \"{failed_ago}\", result = \"exit-code\", status = 1, in_a_row = 1, said = [{{ t_ago = \"{failed_ago}\", priority = 3, text = \"no more room for sessions\" }}] }} }}]"
    )
}

const FAILED: &str = "active = \"failed\", sub = \"failed\", result = \"exit-code\"";
const RUNS: &str = "active = \"active\", sub = \"running\"";

#[test]
fn a_failure_from_before_the_case_was_closed_is_not_a_return() {
    let runs = web(&format!("{RUNS}, since_ago = \"30m\""), "6h");
    assert_eq!(look(&runs, "failed", "system:web.service"), away(HOUR_US, SHORT));
    let still = web(&format!("{FAILED}, since_ago = \"6h\""), "6h");
    let why = unseen(look(&still, "failed", "system:web.service"));
    assert!(
        why.contains("still as it was"),
        "it never was well, so it did not stay away: {why}"
    );
}

#[test]
fn a_failure_since_then_is_a_return_also_when_it_runs_again() {
    let (ago, text) = back(look(
        &web(&format!("{FAILED}, since_ago = \"20m\""), "20m"),
        "failed",
        "system:web.service",
    ));
    assert_eq!(ago, 20);
    assert!(text.contains("no more room for sessions"), "{text}");
    let over = web(&format!("{RUNS}, since_ago = \"30m\""), "31m");
    assert_eq!(back(look(&over, "failed", "system:web.service")).0, 31);
    // one that failed too often to be tried again was called a loop before
    let ended = web(&format!("{FAILED}, since_ago = \"20m\""), "20m");
    assert_eq!(back(look(&ended, "restart-loop", "system:web.service")).0, 20);
}

#[test]
fn the_failure_of_another_service_is_not_a_return() {
    let other = web(&format!("{FAILED}, since_ago = \"20m\""), "20m").replace("web", "mail");
    let both = other.replacen(
        "unit = [",
        "unit = [{ name = \"web.service\", load = \"loaded\", active = \"active\", sub = \"running\", since_ago = \"3h\" },",
        1,
    );
    assert_eq!(look(&both, "failed", "system:web.service"), away(HOUR_US, CLOSED));
    assert_eq!(
        back(look(&both, "failed", "system:mail.service")).0,
        20,
        "or nothing is tested"
    );
}

#[test]
fn what_cannot_be_read_is_never_said_to_have_stayed_away() {
    let hidden = |source: &str, rest: &str| format!("{rest}\n[unread]\n{source} = \"No permission\"");
    let runs = web(&format!("{RUNS}, since_ago = \"30m\""), "6h");
    for (text, kind, of) in [
        (hidden("system_units", ""), "failed", "system:web.service"),
        (hidden("log", &runs), "failed", "system:web.service"),
        (hidden("runs", &runs), "failed", "system:web.service"),
        (hidden("log", ""), "crashed", "program:webfox"),
        (hidden("log", ""), "out-of-memory", "program:webfox"),
        (hidden("hardware", ""), "no-driver", "device:net:wlan0"),
        (hidden("sound", ""), "switched-off", "device:sound:output"),
        (hidden("start_up", ""), "slow-start", "computer"),
        (hidden("history", ""), "high-memory", "program:webfox"),
    ] {
        assert_eq!(unseen(look(&text, kind, of)), "No permission", "{kind} {of}");
    }
    let disk = |which: &str| {
        look(
            &format!("[unread]\ndisks = \"{which}: No answer\""),
            "disk-full",
            "mount:/",
        )
    };
    assert_eq!(unseen(disk("/")), "/: No answer");
    assert_eq!(
        disk("/mnt/share"),
        away(HOUR_US, CLOSED),
        "another disk says nothing of this one"
    );
    unseen(look("", "failed", "system:gone.service"));
    unseen(look("", "disk-full", "mount:/mnt/stick"));
    unseen(look("", "switched-off", "device:usb:1-2"));
    unseen(look("", "log-errors", "system:web.service"));
}

#[test]
fn a_crash_is_found_in_the_log_only_after_the_case_was_closed() {
    let crash = |ago: &str, name: &str| {
        format!(
            "log = [{{ t_ago = \"{ago}\", kind = \"crash\", program = \"{name}\", pid = 4400, priority = 2, text = \"{name} dumped core\" }}]"
        )
    };
    let of = "program:starpilot";
    let (ago, text) = back(look(&crash("4m", "starpilot"), "crashed", of));
    assert_eq!((ago, text.as_str()), (4, "starpilot dumped core"));
    // closed 2 hours ago
    let old = look_after(&crash("121m", "starpilot"), "crashed", of, 2 * HOUR_US, 2 * HOUR_US);
    assert_eq!(old, away(2 * HOUR_US, SHORT));
    assert_eq!(look(&crash("4m", "notepad"), "crashed", of), away(HOUR_US, SHORT));
    assert_eq!(
        look(&crash("4m", "starpilot"), "out-of-memory", of),
        away(HOUR_US, SHORT)
    );
}

#[test]
fn what_is_only_seen_while_it_lasts_leaves_a_gap_when_nobody_looked() {
    let full = "volume = [{ mount = \"/\", total = 200000000000, used = 199000000000, available = 1000000000 }]";
    assert_eq!(back(look(full, "disk-full", "mount:/")).0, 0);
    assert_eq!(look("", "disk-full", "mount:/"), away(HOUR_US, CLOSED));
    let days = 72 * HOUR_US;
    assert_eq!(look_after("", "disk-full", "mount:/", days, days), away(0, CLOSED));
    // the log tells of the days between
    assert_eq!(
        look_after("", "crashed", "program:webfox", days, days),
        away(days, SHORT)
    );
}

#[test]
fn each_kind_that_can_be_looked_for_is_found_again() {
    let hot = |now: u32| {
        format!(
            "measure = [{{ of = \"computer\", what = \"temperature\", label = \"Processor temperature\", now = {now}, usual = {{ low = 40, typical = 50, high = 70, days = 14 }} }}]"
        )
    };
    assert_eq!(back(look(&hot(90), "hot", "computer")).1, "Processor temperature: 90.0");
    assert_eq!(look(&hot(50), "hot", "computer"), away(HOUR_US, CLOSED));
    let busy = "process = [{ pid = 2100, name = \"webfox\", state = \"S\", cpu_pct = 700.0, memory = 1900000000 }]
        measure = [{ of = \"program:webfox\", what = \"cpu\", label = \"webfox\", now = 0, usual = { low = 1, typical = 5, high = 40, days = 7 } }]";
    assert_eq!(back(look(busy, "high-cpu", "program:webfox")).0, 0);
    let muted = "sound_output = { id = \"sound:output\", label = \"Speakers\", kind = \"sound output\", off = \"it is muted\" }";
    assert_eq!(
        back(look(muted, "switched-off", "device:sound:output")).1,
        "Speakers: it is muted."
    );
    let off = "change = [{ at_ago = \"30m\", kind = \"unclean_end\", name = \"\" }]";
    assert_eq!(back(look(off, "power-loss", "computer")).0, 30);
    let old = off.replace("30m", "6h");
    assert_eq!(look(&old, "power-loss", "computer"), away(HOUR_US, CLOSED));
    let slow = |began: &str| {
        format!(
            "start_up = {{ began_ago = \"{began}\", total_s = 95, usual_s = 20, longest_usual_s = 24, starts = 9 }}"
        )
    };
    assert_eq!(back(look(&slow("3h"), "slow-start", "computer")).0, 180);
    assert_eq!(look(&slow("6h"), "slow-start", "computer"), away(HOUR_US, CLOSED));
}

#[test]
fn a_part_beside_it_that_has_the_same_trouble_is_not_a_return() {
    let pair = |own: &str| {
        format!(
            "device = [
                {{ id = \"pci:1\", label = \"Card\", kind = \"sound card\", needs_driver = true }},
                {{ id = \"usb:1\", label = \"Radio\", kind = \"bluetooth adapter\", needs_driver = true, parent = \"pci:1\" {own} }},
            ]"
        )
    };
    let of = "device:usb:1";
    assert_eq!(
        look(&pair(", driver = \"btusb\""), "no-driver", of),
        away(HOUR_US, CLOSED)
    );
    assert_eq!(back(look(&pair(""), "no-driver", of)).0, 0);
}

#[test]
fn a_clock_that_was_set_back_hides_nothing_and_proves_nothing() {
    let crash = "log = [{ t_ago = \"40m\", kind = \"crash\", program = \"starpilot\", pid = 4400, priority = 2, text = \"dumped core\" }]";
    let machine = Fixture {
        case: case(crash, NOW_US),
        now_us: NOW_US,
        hold: false,
    };
    let (of, never) = (thing("program:starpilot"), AtomicBool::new(false));
    let ask = |after, looked| {
        let found = again_with(&machine, &Areas::load(), &[("crashed", &of)], after, looked, &never);
        found.1.into_iter().next().unwrap()
    };
    let later = NOW_US + HOUR_US;
    assert!(unseen(ask(later, later)).contains("clock"));
    assert_eq!(
        back(ask(NOW_US - HOUR_US, later)).0,
        40,
        "the time that comes again is looked at whole"
    );
}

// or a case is watched for a week for something that this search is blind to
#[test]
fn whatever_the_search_for_causes_finds_is_found_again() {
    let folder = concat!(env!("CARGO_MANIFEST_DIR"), "/src/cause/cases");
    let long_ago = NOW_US - 60 * 24 * HOUR_US;
    let never = AtomicBool::new(false);
    let mut kinds = std::collections::BTreeSet::new();
    let mut missed = Vec::new();
    for file in std::fs::read_dir(folder).unwrap() {
        let path = file.unwrap().path();
        let text = std::fs::read_to_string(&path).unwrap();
        let fixture = || {
            let mut case = case(&text, NOW_US);
            case.start_up.began_us = Some(NOW_US - HOUR_US);
            Fixture {
                case,
                now_us: NOW_US,
                hold: false,
            }
        };
        let (start, machine) = (fixture().case.start(), std::sync::Arc::new(fixture()));
        let answer = super::super::find_with(machine, &Areas::load(), &start, &never, &mut |_| {});
        for cause in answer.causes {
            let sign = (cause.problem.name(), &cause.thing);
            if !can_look(sign.0, sign.1) {
                continue;
            }
            kinds.insert(sign.0);
            let found = again_with(&fixture(), &Areas::load(), &[sign], long_ago, long_ago, &never).1;
            if !matches!(&found[..], [Again::Back { .. }]) {
                missed.push(path.file_stem().unwrap().to_string_lossy().into_owned());
            }
        }
    }
    missed.sort();
    assert_eq!(
        missed,
        [
            // made up without the failed run that the log holds
            "it_just_happened_and_a_service_failed_but_runs_again",
            // no history tells whether it is trouble at all, or it tells that it is not
            "why_is_it_slow_and_there_is_no_history_to_compare_with",
            "why_is_it_slow_now_while_a_program_does_its_usual_heavy_work",
        ]
    );
    assert!(kinds.len() >= 14, "{kinds:?}");
}
