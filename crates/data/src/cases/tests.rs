use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::thread;

use jiff::tz::TimeZone;

use super::like::among;
use super::*;
use crate::cause::{Cause, Evidence, Outcome, Problem, Source, Sure};
use crate::logs::names::Names;

fn folder() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let cases = dir.path().join("sysman/cases");
    INSTEAD.set(cases.clone());
    (dir, cases)
}

fn unit(name: &str) -> Thing {
    Thing::Unit {
        name: name.into(),
        user: false,
    }
}

fn answer(all: &[(Problem, &str, &str)]) -> Answer {
    let causes = all
        .iter()
        .map(|(problem, name, line)| Cause {
            thing: unit(name),
            problem: *problem,
            label: name.trim_end_matches(".service").into(),
            sentence: format!("{name} has trouble."),
            sure: Sure::Likely,
            why: vec![],
            evidence: vec![Evidence {
                source: Source::Log,
                at_us: Some(5),
                text: (*line).into(),
            }],
            results: vec![],
            chain: vec![],
            tries: vec![],
        })
        .collect();
    Answer {
        outcome: Outcome::Found,
        causes,
        ..Answer::default()
    }
}

fn made(title: &str) -> Case {
    Case {
        title: title.into(),
        opened_us: 1_773_300_000_000_000,
        ..Case::default()
    }
}

fn note(case: &mut Case, text: &str) {
    case.notes.push(Note {
        at_us: 1,
        by: None,
        text: text.into(),
    });
}

#[test]
fn the_second_writer_of_a_case_is_told_and_nothing_is_lost() {
    let (_dir, path) = folder();
    let mut app = add(made("no sound")).unwrap();
    change(&app.id, |c| note(c, "from the terminal")).unwrap();
    note(&mut app, "from the app");
    let why = save(&mut app).unwrap_err();
    assert!(why.contains("changed by someone else"), "{why}");
    assert_eq!(read(&app.id).unwrap().notes[0].text, "from the terminal");

    let writers: Vec<_> = (0..8)
        .map(|i| {
            let (path, id) = (path.clone(), app.id.clone());
            thread::spawn(move || {
                INSTEAD.set(path);
                change(&id, |c| note(c, &format!("writer {i}"))).unwrap();
                add(made("another")).unwrap().id
            })
        })
        .collect();
    let mut ids: Vec<String> = writers.into_iter().map(|w| w.join().unwrap()).collect();
    ids.sort();
    ids.dedup();
    assert_eq!(ids.len(), 8, "two cases under one id would overwrite one of them");
    assert_eq!(read(&app.id).unwrap().notes.len(), 9);
}

#[test]
fn a_power_cut_before_the_rename_leaves_the_case_as_it_was_for_its_owner_alone() {
    let (_dir, path) = folder();
    let case = add(made("freeze")).unwrap();
    fs::write(path.join(".sysman-1-0.part"), "{\"version\":1,\"tit").unwrap();
    assert_eq!(list().unwrap().cases, std::slice::from_ref(&case));
    assert!(list().unwrap().broken.is_empty());
    change(&case.id, |c| note(c, "after")).unwrap();
    assert_eq!(read(&case.id).unwrap().title, "freeze");
    let mode = |p: &std::path::Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
    assert_eq!((mode(&path), mode(&path.join("c1.json"))), (0o700, 0o600));
}

#[test]
fn a_file_that_is_damaged_or_newer_is_shown_and_never_written_over() {
    let (_dir, path) = folder();
    let case = add(made("one")).unwrap();
    let newer = fs::read_to_string(path.join("c1.json"))
        .unwrap()
        .replace("\"version\": 1", "\"version\": 2");
    for text in ["{ not json", newer.as_str()] {
        fs::write(path.join("c1.json"), text).unwrap();
        let all = list().unwrap();
        assert!(all.cases.iter().all(|c| c.id != "c1"));
        assert_eq!(all.broken[0].id, "c1");
        assert!(change("c1", |c| note(c, "x")).is_err());
        assert!(save(&mut case.clone()).is_err());
        assert_eq!(clear_before(u64::MAX).unwrap(), 0);
        assert_eq!(fs::read_to_string(path.join("c1.json")).unwrap(), text);
        assert_ne!(add(made("two")).unwrap().id, "c1");
    }
}

#[test]
fn a_case_and_their_number_have_a_limit_and_say_so() {
    let (_dir, path) = folder();
    let case = add(made("big")).unwrap();
    let why = change(&case.id, |c| (0..600).for_each(|_| note(c, &"word ".repeat(400)))).unwrap_err();
    assert!(why.contains("is full"), "{why}");
    assert!(read(&case.id).unwrap().notes.is_empty());
    for n in 2..=COUNT_MAX {
        fs::write(path.join(format!("c{n}.json")), "").unwrap();
    }
    let why = add(made("one more")).unwrap_err();
    assert!(why.contains("1,000 cases"), "{why}");
}

#[test]
fn no_password_or_escape_sequence_is_kept_and_evidence_is_cut_to_size() {
    let (_dir, path) = folder();
    let line = "\u{1b}]0;x\u{7}\u{1b}[31mlogin password=hunter2\u{1b}[0m\r\nnext\u{202e}";
    let mut new = made(line);
    new.evidence = evidence_of(&answer(&[(Problem::Failed, "web.service", line)]));
    let long = Line {
        source: "Log".into(),
        at_us: None,
        text: "é".repeat(5000),
    };
    new.evidence.extend(std::iter::repeat_n(long, 500));
    new.tried.push(Tried {
        at_us: 1,
        by: None,
        what: line.into(),
        command: Some("mysql -phunter2".into()),
        helped: None,
    });
    add(new).unwrap();
    let kept = fs::read_to_string(path.join("c1.json")).unwrap();
    assert!(!kept.contains("hunter2") && !kept.contains("\\u001b"), "{kept}");
    let case = read("c1").unwrap();
    let text = format!("{case:?}");
    assert!(!text.contains("\\u{1b}") && !text.contains("\\u{202e}"), "{text}");
    assert_eq!(case.evidence.len(), LINES_MAX);
    assert!(case.evidence.iter().all(|l| l.text.chars().count() <= LINE_MAX));
}

#[test]
fn the_evidence_is_in_the_case_itself_and_stays_when_the_history_is_gone() {
    let (dir, _) = folder();
    let history = dir.path().join("sysman/history.db");
    fs::create_dir_all(history.parent().unwrap()).unwrap();
    fs::write(&history, "made up").unwrap();
    let mut new = made("gone");
    new.evidence = evidence_of(&answer(&[(Problem::Crashed, "editor.service", "editor segfault")]));
    add(new).unwrap();
    fs::remove_file(history).unwrap();
    let texts: Vec<String> = read("c1").unwrap().evidence.into_iter().map(|l| l.text).collect();
    assert!(texts.contains(&"editor segfault".into()), "{texts:?}");
}

#[test]
fn the_same_signs_find_the_case_and_what_helped_and_other_signs_do_not() {
    let (_dir, _) = folder();
    let old = |problem, name, state, fix: &str| {
        let mut case = made("title says bluetooth");
        case.signs = signs_of(&answer(&[(problem, name, "")]));
        case.state = state;
        case.fix = Some(fix.into());
        add(case).unwrap().id
    };
    let other = old(Problem::Failed, "cups.service", State::Helped, "restarting cups");
    let same = old(
        Problem::Failed,
        "bluetooth.service",
        State::Helped,
        "restarting bluetooth",
    );
    old(
        Problem::Crashed,
        "bluetooth.service",
        State::Helped,
        "another kind of trouble",
    );
    old(Problem::LogErrors, "cups.service", State::Unknown, "");

    let now = answer(&[
        (Problem::Failed, "bluetooth.service", ""),
        (Problem::LogErrors, "bluetooth.service", ""),
    ]);
    let found = among(&now, list().unwrap().cases, &TimeZone::UTC);
    let ids: Vec<&str> = found.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(ids, [&same, &other]);
    assert_eq!(
        found[0].said,
        "Looked like this on 12 March 2026; \"restarting bluetooth\" helped."
    );
    assert!(
        !found[1].same_thing && found[1].said.contains("with cups"),
        "{}",
        found[1].said
    );
    assert_eq!(like(&now).len(), 2);
    assert!(like(&Answer::default()).is_empty());

    let mut failed = read(&same).unwrap();
    failed.state = State::DidNotHelp;
    save(&mut failed).unwrap();
    let said = like(&now).remove(0).said;
    assert!(said.ends_with("did not help."), "{said}");
}

#[test]
fn an_id_is_not_given_again_and_clearing_keeps_what_is_open() {
    let (_dir, _) = folder();
    let first = add(made("one")).unwrap();
    let second = add(made("two")).unwrap();
    remove(&second.id).unwrap();
    assert_eq!(add(made("three")).unwrap().id, "c3");
    assert!(remove("c2").is_err() && read("../c1").is_err());
    let before = size();
    change(&first.id, |c| c.closed_us = Some(100)).unwrap();
    assert!(before > 0);
    assert_eq!(clear_before(100).unwrap(), 0);
    assert_eq!(clear_before(101).unwrap(), 1);
    let left: Vec<String> = list().unwrap().cases.into_iter().map(|c| c.id).collect();
    assert_eq!(left, ["c3"]);
}

#[test]
fn the_report_has_no_host_user_or_address_in_it() {
    let mut names = Names::default();
    names.user("alice");
    names.host("shopfront");
    let mut case = made("alice cannot print on shopfront");
    case.signs = vec![Sign {
        kind: "gone".into(),
        thing: Thing::Device("usb-serial-1".into()),
        label: "alice's mouse".into(),
    }];
    case.evidence.push(Line {
        source: "Log".into(),
        at_us: Some(0),
        text: "shopfront: /home/alice/x from 192.168.1.44 dev_AA_BB_CC_DD_EE_FF ```".into(),
    });
    case.tried.push(Tried {
        at_us: 0,
        by: Some("alice".into()),
        what: "ssh alice@shopfront".into(),
        command: Some("ping 192.168.1.44".into()),
        helped: Some(false),
    });
    note(&mut case, "ask alice");
    case.cause = Some("shopfront".into());
    let text = report(&case, &mut names, &TimeZone::UTC);
    for private in ["alice", "shopfront", "192.168", "AA_BB"] {
        assert!(!text.contains(private), "{private}: {text}");
    }
    assert!(text.contains("````\n"), "a log line must not end the block: {text}");
}
