use std::collections::BTreeMap;

use super::*;

#[test]
#[ignore = "reads this machine's logs, journal and settings folders"]
fn real_days() {
    let to = logs::now_us();
    let days = std::env::var("DAYS").map_or(7, |d| d.parse().unwrap());
    let range = Range {
        from: to - days * 86_400_000_000,
        to,
    };
    let cancel = AtomicBool::new(false);
    for (name, _, step) in STEPS {
        let mut out = Changes::default();
        let started = Instant::now();
        step(&mut out, range, &Stop::new(&cancel));
        println!("{name}: {} in {:?}", out.changes.len(), started.elapsed());
    }
    let started = Instant::now();
    let all = load(range.from, range.to, &cancel);
    let mut kinds: BTreeMap<String, usize> = BTreeMap::new();
    for c in &all.changes {
        *kinds
            .entry(format!("{:?} packages={}", c.kind, c.with_packages))
            .or_default() += 1;
    }
    println!("all: {} in {:?}, cut {}", all.changes.len(), started.elapsed(), all.cut);
    println!("{kinds:#?}\n{:#?}", all.checked);
    println!("left out: {}", all.left_out.len());
    if std::env::var_os("SHOW").is_some() {
        println!("{:#?}\n{:#?}", all.changes, all.left_out);
    }
}

#[test]
fn a_cancelled_load_says_what_it_did_not_read_rather_than_that_nothing_changed() {
    let all = load(0, 1, &AtomicBool::new(true));
    assert!(all.changes.is_empty());
    assert!(all.checked.len() >= 11);
    assert!(all.checked.iter().all(|c| c.unread.is_some()), "{:?}", all.checked);
}

#[test]
fn past_the_limit_the_newest_changes_are_kept_and_the_cut_is_said() {
    let at = |us| Change::new(When::at(us), Kind::Kernel, "x", Source::Journal);
    let mut out = Changes::default();
    out.add((0..=MAX_PER_SOURCE as u64).map(at).collect());
    assert!(out.cut);
    assert_eq!(out.changes.len(), MAX_PER_SOURCE);
    assert!(out.changes.iter().all(|c| c.when.from_us > 0));
}

#[test]
fn a_journal_the_user_may_only_partly_read_is_never_called_read() {
    let state = |missing, own_only| JournalState { missing, own_only }.unread();
    assert!(state(true, false).is_some());
    assert!(state(false, true).is_some());
    assert_eq!(state(false, false), None);
}

#[test]
fn alerts_and_crashes_join_the_list_but_packages_and_boots_are_not_told_twice() {
    let event = |kind| events::Event {
        t: 7,
        kind,
        summary: "text".into(),
        alert: None,
        port: None,
        behind: None,
    };
    let kinds = [EventKind::Crash, EventKind::Packages, EventKind::Boot, EventKind::Alert];
    let found = from_events(kinds.map(event).into());
    let kinds: Vec<Kind> = found.iter().map(|c| c.kind).collect();
    assert_eq!(kinds, [Kind::Event(EventKind::Crash), Kind::Event(EventKind::Alert)]);
    assert_eq!(found[0].when, When::at(7_000_000));
}
