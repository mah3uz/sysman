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

mod watched {
    use std::sync::atomic::AtomicBool;

    use super::*;
    use crate::cause::made_up::ask_about;
    use crate::cause::{Again, Start, find};
    use crate::logs::now_us;

    const HOUR_US: u64 = 3_600_000_000;
    const DAY_US: u64 = 24 * HOUR_US;
    const FAILED: &str = r#"
        unit = [{ name = "web.service", load = "loaded", active = "failed", sub = "failed", since_ago = "20m" }]
        run = [{ of = "system:web.service", ended = { end_ago = "20m", first_ago = "20m", result = "exit-code", in_a_row = 1, said = [{ t_ago = "20m", priority = 3, text = "password=hunter2 refused" }] } }]"#;
    const WELL: &str = r#"
        unit = [{ name = "web.service", load = "loaded", active = "active", sub = "running", since_ago = "9d" }]"#;
    const HIDDEN: &str = "[unread]\nsystem_units = \"No permission\"";

    /// Closed and watched since then, and looked at an hour ago.
    fn watched(since_us: u64) -> Case {
        let mut case = made("no web");
        case.signs = signs_of(&answer(&[(Problem::Failed, "web.service", "")]));
        (case.state, case.closed_us) = (State::Helped, Some(now_us() - since_us));
        case.watch_for_a_week(now_us() - since_us);
        case.watch.as_mut().unwrap().looked_us = now_us() - HOUR_US;
        add(case).unwrap()
    }

    fn look() -> bool {
        look_due(&AtomicBool::new(false)).unwrap()
    }

    fn ended(id: &str) -> Option<Ended> {
        read(id).unwrap().watch.unwrap().ended
    }

    #[test]
    fn a_return_ends_the_watching_and_is_told_with_its_evidence_and_no_password() {
        let (_dir, _) = folder();
        ask_about(&[FAILED]);
        let id = watched(DAY_US).id;
        assert!(look());
        let case = read(&id).unwrap();
        let (at, lines) = case.came_back().unwrap();
        assert!(now_us() - at >= 20 * 60_000_000 && now_us() - at < 21 * 60_000_000);
        let text = format!("{lines:?}");
        assert!(
            text.contains("web.service") && text.contains("refused") && !text.contains("hunter2"),
            "{text}"
        );
        assert_eq!(
            case.state,
            State::Helped,
            "whether to open it again is for a person to say"
        );
        assert!(case.watched().is_none() && case.came_back_lately(now_us()));
        assert!(!case.came_back_lately(now_us() + 8 * DAY_US));
        assert!(!look(), "what was found is not looked for again");
    }

    #[test]
    fn a_failure_between_the_start_of_the_watching_and_the_last_fix_is_no_return() {
        let (_dir, _) = folder();
        ask_about(&[FAILED]);
        let id = watched(DAY_US).id;
        change(&id, |c| c.closed_us = Some(now_us() - 60_000_000)).unwrap();
        look();
        assert_eq!(ended(&id), None);
    }

    #[test]
    fn a_week_without_it_is_told_only_when_most_of_it_was_looked_at() {
        let (_dir, _) = folder();
        ask_about(&[WELL]);
        let id = watched(7 * DAY_US + 1).id;
        look();
        assert_eq!(ended(&id), Some(Ended::StayedAway));

        ask_about(&[HIDDEN]);
        let id = watched(7 * DAY_US + 1).id;
        change(&id, |c| c.watch.as_mut().unwrap().missed_us = 4 * DAY_US).unwrap();
        look();
        assert_eq!(ended(&id), Some(Ended::NotKnown));
        let (title, says) = read(&id).unwrap().watch_says(&TimeZone::UTC).unwrap();
        assert_eq!(title, "Not known if it came back");
        assert!(
            says.contains("4 days of it could not be looked at: No permission."),
            "{says}"
        );
    }

    #[test]
    fn what_could_not_be_looked_at_is_kept_and_said_while_it_is_watched() {
        let (_dir, _) = folder();
        ask_about(&[HIDDEN, WELL]);
        let id = watched(DAY_US).id;
        change(&id, |c| c.watch.as_mut().unwrap().looked_us -= 4 * HOUR_US).unwrap();
        look();
        let case = read(&id).unwrap();
        assert!(case.watched().is_some());
        let says = case.watch_says(&TimeZone::UTC).unwrap().1;
        assert!(
            says.contains("5 hours of it could not be looked at: No permission."),
            "{says}"
        );
    }

    #[test]
    fn a_clock_that_jumps_moves_the_end_of_the_week_by_no_more_than_the_jump() {
        let start = 1_760_000_000_000_000;
        let mut case = made("no web");
        case.signs = signs_of(&answer(&[(Problem::Failed, "web.service", "")]));
        case.watch_for_a_week(start);
        let never = |from_us| vec![Again::Not { from_us, before: "" }];
        for jump in [-3 * DAY_US as i64, 0, 2 * DAY_US as i64] {
            let mut watch = case.watch.clone().unwrap();
            // the clock jumps on the third day
            let end = (1..24 * 14).find(|hour| {
                let wrong = if *hour > 48 { jump } else { 0 };
                let now = (start + hour * HOUR_US).saturating_add_signed(wrong);
                watch = watch.after(now, never(watch.looked_us));
                watch.ended.is_some()
            });
            assert_eq!(end.unwrap() as i64, 7 * 24 - jump / HOUR_US as i64, "{jump}");
            assert_eq!(watch.ended, Some(Ended::StayedAway));
        }
    }

    #[test]
    fn a_note_written_during_a_look_stays_and_a_case_no_longer_watched_is_left_alone() {
        let (_dir, _) = folder();
        ask_about(&[FAILED]);
        let (noted, stopped, removed) = (watched(DAY_US).id, watched(DAY_US).id, watched(DAY_US).id);
        let before: Vec<Case> = [&noted, &stopped, &removed]
            .iter()
            .map(|id| read(id).unwrap())
            .collect();
        change(&noted, |c| note(c, "while it looked")).unwrap();
        change(&stopped, Case::stop_watching).unwrap();
        remove(&removed).unwrap();
        for (i, case) in before.iter().enumerate() {
            assert_eq!(watch::look_at(case, &AtomicBool::new(false)).is_err(), i == 2);
        }
        let now = read(&noted).unwrap();
        assert_eq!(now.notes[0].text, "while it looked");
        assert!(now.came_back().is_some());
        assert_eq!(read(&stopped).unwrap().watch, None);
        assert!(read(&removed).is_err());
    }

    #[test]
    fn nothing_is_looked_at_when_no_case_is_watched_or_its_turn_has_not_come() {
        let (_dir, path) = folder();
        ask_about(&[FAILED, WELL]);
        let mut case = watched(DAY_US);
        change(&case.id, |c| c.watch.as_mut().unwrap().looked_us = now_us()).unwrap();
        case.watch = None;
        add(case).unwrap();
        let text = || fs::read_to_string(path.join("c1.json")).unwrap();
        let before = text();
        assert!(!look());
        assert_eq!(text(), before);
        let web = Start::Thing {
            thing: unit("web.service"),
            at_us: None,
        };
        let first = find(&web, &AtomicBool::new(false), &mut |_| {});
        assert_eq!(first.causes.len(), 1, "the first computer was still to be asked");
    }

    #[test]
    fn only_what_can_be_looked_for_is_watched_and_the_rest_is_named() {
        let mut case = made("log");
        case.signs = signs_of(&answer(&[(Problem::LogErrors, "mail.service", "")]));
        case.watch_for_a_week(5);
        assert_eq!(case.watch, None);
        case.signs
            .extend(signs_of(&answer(&[(Problem::Failed, "web.service", "")])));
        case.watch_for_a_week(5);
        let says = case.watch_says(&TimeZone::UTC).unwrap().1;
        assert!(says.contains("It cannot look for the trouble with mail."), "{says}");
    }

    #[test]
    fn a_case_from_before_there_was_watching_is_still_read() {
        let (_dir, path) = folder();
        add(made("old")).unwrap();
        let text = fs::read_to_string(path.join("c1.json")).unwrap();
        let old = text.replace(",\n  \"watch\": null", "");
        assert_ne!(old, text);
        fs::write(path.join("c1.json"), old).unwrap();
        assert_eq!(read("c1").unwrap().title, "old");
    }
}
