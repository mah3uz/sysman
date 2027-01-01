use std::fs;
use std::path::PathBuf;

use gpui_component::WindowExt;

use super::*;
use crate::data::cases::{self as data, Case, INSTEAD, Note, State};
use crate::screens::ask::cases::{Cases, Kept};
use crate::ui::places::Keep as _;

const TITLE: &str = "there is no sound";

fn folder() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let cases = dir.path().join("cases");
    INSTEAD.set(cases.clone());
    (dir, cases)
}

fn made(title: &str) -> Case {
    data::add(Case {
        title: title.into(),
        opened_us: AT,
        from_us: AT,
        ..Case::default()
    })
    .unwrap()
}

fn all() -> Vec<Case> {
    data::list().unwrap().cases
}

fn cases(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> Kept {
    let cases = shell.read_with(cx, |shell, _| shell.screen::<Cases>()).unwrap();
    cx.read(|cx| cases.read(cx).keep(cx))
}

fn show_all(cx: &mut VisualTestContext) {
    cx.update(|_, cx| navigate(Tab::Ask, View::Cases, Link::default(), cx));
    settle(cx);
}

/// The details slide in, and a click has to land where they come to rest.
fn rest(cx: &mut VisualTestContext) {
    std::thread::sleep(Duration::from_millis(160));
    met(cx);
}

fn show(id: &str, cx: &mut VisualTestContext) {
    let link = Subject::Case(id.into()).into();
    cx.update(|_, cx| navigate(Tab::Ask, View::Cases, link, cx));
    settle(cx);
    rest(cx);
}

fn labels(cx: &mut VisualTestContext) -> Vec<String> {
    met(cx).iter().filter_map(|e| e.label().map(str::to_owned)).collect()
}

fn says(text: &str, cx: &mut VisualTestContext) -> bool {
    labels(cx).iter().any(|l| l.contains(text))
}

fn press(name: &str, cx: &mut VisualTestContext) {
    let all = met(cx);
    let found: Vec<_> = all.iter().filter(|e| e.label() == Some(name)).collect();
    let [one] = found[..] else {
        panic!("{} of {name}: {:?}", found.len(), labels(cx))
    };
    cx.simulate_click(one.bounds().center(), Modifiers::default());
    settle(cx);
}

/// The button behind the question has the same name; the answer stands beside "Cancel".
fn say_yes(name: &str, cx: &mut VisualTestContext) {
    let all = met(cx);
    let at = |name: &str, y: Option<Pixels>| {
        let mut named = all.iter().filter(|e| e.label() == Some(name));
        let found = named.find(|e| y.is_none_or(|y| e.bounds().center().y == y));
        found.unwrap_or_else(|| panic!("no {name}")).bounds().center()
    };
    let yes = at(name, Some(at("Cancel", None).y));
    cx.simulate_click(yes, Modifiers::default());
    settle(cx);
}

fn write(text: &str, cx: &mut VisualTestContext) {
    cx.simulate_input(text);
    settle(cx);
}

#[gpui::test]
fn an_answer_that_is_kept_has_its_signs_and_is_there_after_a_restart(cx: &mut TestAppContext) {
    let (_dir, _) = folder();
    ask_about(&[SOUND]);
    let (shell, cx) = test_window(cx);
    open(question(TITLE), cx);
    click("ask-keep", cx);
    let kept = all();
    let Some(Reply::Cause(answer)) = asked(&shell, cx)[0].reply.as_deref().cloned() else {
        panic!()
    };
    assert_eq!(kept.len(), 1);
    assert_eq!(kept[0].title, TITLE);
    assert!(!kept[0].signs.is_empty(), "or it is never found again");
    assert_eq!(kept[0].signs, data::signs_of(&answer));
    assert_eq!(kept[0].evidence, data::evidence_of(&answer));
    assert!(says("Show case", cx) && !says("Keep as a case", cx));

    let mut again = cx.cx.clone();
    let (_, cx) = test_window(&mut again);
    show_all(cx);
    assert!(says(TITLE, cx));
}

// The usual end: it was repaired, "Check again" finds nothing any more, and then it is worth keeping.
#[gpui::test]
fn a_problem_that_is_gone_is_kept_with_what_was_wrong(cx: &mut TestAppContext) {
    let (_dir, _) = folder();
    ask_about(&[SOUND, WELL]);
    let (shell, cx) = test_window(cx);
    open(question(TITLE), cx);
    click("ask-check-again", cx);
    assert!(asked(&shell, cx)[1].causes().is_empty());
    click("ask-keep", cx);
    let kept = all();
    assert_eq!(kept[0].title, TITLE, "not “Check again”");
    assert_eq!(kept[0].signs[0].thing, unit("pipewire.service"));
}

#[gpui::test]
fn an_older_case_with_the_same_signs_is_told_before_the_answer(cx: &mut TestAppContext) {
    let (_dir, _) = folder();
    ask_about(&[SOUND]);
    let (shell, cx) = test_window(cx);
    open(question(TITLE), cx);
    let Some(Reply::Cause(answer)) = asked(&shell, cx)[0].reply.as_deref().cloned() else {
        panic!()
    };
    assert_eq!(asked(&shell, cx)[0].like, []);
    let mut old = made("the speakers were silent");
    (old.signs, old.state) = (data::signs_of(&answer), State::Helped);
    (old.fix, old.closed_us) = (Some("Restarted it".into()), Some(AT));
    data::save(&mut old).unwrap();

    ask_screen(&shell, cx).update(cx, |screen, cx| screen.start_over(cx));
    open(question(TITLE), cx);
    let said = data::like(&answer)[0].said.clone();
    assert!(said.contains("\"Restarted it\" helped"), "{said}");
    let told = announced(&met(cx));
    assert!(
        told[0].starts_with(&format!("Seen before: {said}")),
        "in the words of the terminal: {told:?}"
    );
    let (before, cause) = (
        cx.debug_bounds("ask-like").unwrap(),
        cx.debug_bounds("ask-try-0").unwrap(),
    );
    assert!(before.bottom() < cause.top());

    click("ask-like", cx);
    assert_eq!(cases(&shell, cx).open, Some(old.id));
}

#[gpui::test]
fn what_was_kept_a_moment_ago_is_not_told_as_an_older_case(cx: &mut TestAppContext) {
    let (_dir, _) = folder();
    ask_about(&[SOUND, SOUND]);
    let (shell, cx) = test_window(cx);
    open(question(TITLE), cx);
    click("ask-keep", cx);
    click("ask-check-again", cx);
    assert_eq!(asked(&shell, cx)[1].like, []);
}

#[gpui::test]
fn a_case_is_deleted_only_after_a_yes(cx: &mut TestAppContext) {
    let (_dir, _) = folder();
    let (_, cx) = test_window(cx);
    let id = made(TITLE).id;
    show(&id, cx);
    press("Delete case", cx);
    assert!(cx.update(WindowExt::has_active_dialog));
    assert_eq!(all().len(), 1);
    press("Cancel", cx);
    assert_eq!(all().len(), 1);
    press("Delete case", cx);
    say_yes("Delete case", cx);
    assert_eq!(all(), []);
    assert!(!says(TITLE, cx));
}

#[gpui::test]
fn a_case_that_someone_else_changed_is_shown_anew_and_nothing_typed_is_lost(cx: &mut TestAppContext) {
    let (_dir, _) = folder();
    let (_, cx) = test_window(cx);
    let id = made(TITLE).id;
    show(&id, cx);
    press("Add note", cx);
    write("mine", cx);
    let theirs = Note {
        at_us: AT,
        by: Some("Claude".into()),
        text: "theirs".into(),
    };
    data::change(&id, |c| c.notes.push(theirs.clone())).unwrap();
    click("case-save", cx);
    assert_eq!(all()[0].notes, [theirs], "it is not written over");
    assert!(says("was changed by someone else", cx));

    click("case-save", cx);
    let notes: Vec<String> = all()[0].notes.iter().map(|n| n.text.clone()).collect();
    assert_eq!(notes, ["theirs", "mine"], "what was typed was still there");
    assert!(!says("was changed by someone else", cx));
}

#[gpui::test]
fn what_is_typed_for_a_case_waits_while_another_tab_is_open(cx: &mut TestAppContext) {
    let (_dir, _) = folder();
    let (_, cx) = test_window(cx);
    let id = made(TITLE).id;
    show(&id, cx);
    press("Add what was tried", cx);
    write("turned it off and on", cx);
    cx.update(|_, cx| navigate(Tab::Services, View::Main, Link::default(), cx));
    settle(cx);
    show_all(cx);
    rest(cx);
    press("Yes", cx);
    click("case-save", cx);
    let tried = &all()[0].tried[0];
    assert_eq!(
        (tried.what.as_str(), tried.helped),
        ("turned it off and on", Some(true))
    );
}

#[gpui::test]
fn a_closed_case_says_what_was_wrong_and_what_helped(cx: &mut TestAppContext) {
    let (_dir, _) = folder();
    let (_, cx) = test_window(cx);
    let id = made(TITLE).id;
    show(&id, cx);
    press("Close case", cx);
    write("old settings", cx);
    cx.simulate_keystrokes("tab");
    write("put them aside", cx);
    press("Yes", cx);
    click("case-save", cx);
    let case = &all()[0];
    assert_eq!(
        (case.cause.as_deref(), case.helped()),
        (Some("old settings"), Some(("put them aside", None)))
    );
    assert!(case.closed_us.is_some(), "or it is never cleared");
    press("Change how it ended", cx);
    assert!(says("Save", cx) && !says("Close case", cx), "it is closed already");
}

#[gpui::test]
fn a_text_that_a_case_would_cut_is_not_taken(cx: &mut TestAppContext) {
    let (_dir, _) = folder();
    let (_, cx) = test_window(cx);
    let id = made(TITLE).id;
    show(&id, cx);
    press("Add note", cx);
    write(&"x".repeat(data::WORDS_MAX + 1), cx);
    assert!(cx.debug_bounds("case-too-long").is_some(), "said before it is sent");
    click("case-save", cx);
    assert_eq!(all()[0].notes, []);
}

#[gpui::test]
fn what_an_assistant_wrote_is_shown_with_its_name_and_stays_when_the_person_closes_anew(cx: &mut TestAppContext) {
    let (_dir, _) = folder();
    let (_, cx) = test_window(cx);
    let id = made(TITLE).id;
    let close = |c: &mut Case| {
        c.close(
            Some("claude".into()),
            [None, Some("run this".into())],
            State::Helped,
            AT,
        )
    };
    data::change(&id, close).unwrap();
    show(&id, cx);
    assert!(says("\"claude\" says: “run this”", cx), "in the list: {:?}", labels(cx));
    assert!(cx.debug_bounds("case-by-another").is_some(), "beside the text");
    press("Change how it ended", cx);
    press("No", cx);
    click("case-save", cx);
    let case = &all()[0];
    assert_eq!((case.closed_by.as_deref(), case.state), (None, State::DidNotHelp));
    let kept = &case.notes[0];
    assert_eq!(
        (kept.by.as_deref(), kept.text.as_str()),
        (Some("claude"), "Until then: helped. Fix: run this")
    );
}

#[gpui::test]
fn a_file_that_cannot_be_read_is_shown_and_stays_as_it_is(cx: &mut TestAppContext) {
    const NEWER: &str = r#"{"version": 99, "title": "from the future"}"#;
    let (_dir, dir) = folder();
    let (_, cx) = test_window(cx);
    let id = made(TITLE).id;
    fs::write(dir.join("c2.json"), NEWER).unwrap();
    show_all(cx);
    assert!(says("c2.json, Cannot be read", cx));
    show("c2", cx);
    assert!(!says("Add note", cx));
    show(&id, cx);
    press("Add note", cx);
    write("x", cx);
    click("case-save", cx);
    assert_eq!(fs::read_to_string(dir.join("c2.json")).unwrap(), NEWER);
}

#[gpui::test]
fn the_keys_move_in_the_list_and_never_while_something_is_typed(cx: &mut TestAppContext) {
    let (_dir, _) = folder();
    let (shell, cx) = test_window(cx);
    made("first");
    made("second");
    show_all(cx);
    let opened = |cx: &mut VisualTestContext| cases(&shell, cx).open;
    cx.simulate_keystrokes("down");
    settle(cx);
    assert_eq!(opened(cx).as_deref(), Some("c2"), "the newest is on top");
    cx.simulate_keystrokes("down");
    settle(cx);
    assert_eq!(opened(cx).as_deref(), Some("c1"));
    rest(cx);
    press("Add note", cx);
    cx.simulate_keystrokes("up home");
    settle(cx);
    assert_eq!(opened(cx).as_deref(), Some("c1"));
}

#[gpui::test]
fn whoever_cannot_see_a_case_can_tell_what_every_button_does(cx: &mut TestAppContext) {
    let (_dir, _) = folder();
    let (_, cx) = test_window(cx);
    let id = made(TITLE).id;
    data::change(&id, |c| {
        c.tried.push(data::Tried {
            at_us: AT,
            by: Some("Claude".into()),
            what: "restarted it".into(),
            command: Some("systemctl --user restart pipewire".into()),
            helped: None,
        });
    })
    .unwrap();
    show(&id, cx);
    for form in ["Add note", "Add what was tried", "Close case"] {
        assert_eq!(nameless(&met(cx)), Vec::<String>::new());
        press(form, cx);
        assert_eq!(nameless(&met(cx)), Vec::<String>::new(), "{form}");
        press("Cancel", cx);
    }
}

mod watched {
    use super::*;
    use crate::data::cause::made_up;
    use crate::ui::now::{cases_changed, watch_cases};

    const FAILED: &str = r#"
        unit = [{ name = "pipewire.service", user = true, load = "loaded", active = "failed", sub = "failed", since_ago = "20m" }]
        run = [{ of = "user:pipewire.service", ended = { end_ago = "20m", first_ago = "20m", result = "exit-code", in_a_row = 1, said = [{ t_ago = "20m", priority = 3, text = "no such card" }] } }]"#;
    const HOUR_US: u64 = 3_600_000_000;

    fn sign(kind: &str) -> data::Sign {
        data::Sign {
            kind: kind.into(),
            thing: Thing::Unit {
                name: "pipewire.service".into(),
                user: true,
            },
            label: "pipewire.service".into(),
        }
    }

    fn with_sign(kind: &str) -> String {
        let id = made(TITLE).id;
        data::change(&id, |c| c.signs = vec![sign(kind)]).unwrap();
        id
    }

    /// Watched since yesterday, and looked at two hours ago.
    fn since_yesterday() -> String {
        let id = with_sign("failed");
        data::change(&id, |c| {
            (c.state, c.fix) = (State::Helped, Some("Restarted it".into()));
            c.watch_for_a_week(now_us() - 24 * HOUR_US);
            c.watch.as_mut().unwrap().looked_us = now_us() - 2 * HOUR_US;
        })
        .unwrap();
        id
    }

    fn pass(seconds: u64, cx: &mut VisualTestContext) {
        cx.executor().advance_clock(Duration::from_secs(seconds));
        settle(cx);
    }

    #[gpui::test]
    fn a_case_that_helped_is_watched_only_when_that_was_asked_for(cx: &mut TestAppContext) {
        let (_dir, _) = folder();
        let (_, cx) = test_window(cx);
        for (answer, tick, watched) in [("Yes", true, true), ("Yes", false, false), ("No", true, false)] {
            let id = with_sign("failed");
            show(&id, cx);
            press("Close case", cx);
            press("Yes", cx);
            if tick {
                press("Watch for a week", cx);
            }
            press(answer, cx);
            click("case-save", cx);
            assert_eq!(data::read(&id).unwrap().watched().is_some(), watched, "{answer} {tick}");
        }
    }

    #[gpui::test]
    fn watching_starts_and_stops_on_the_case_and_a_note_of_someone_else_stays(cx: &mut TestAppContext) {
        let (_dir, _) = folder();
        let (_, cx) = test_window(cx);
        let id = with_sign("failed");
        show(&id, cx);
        let theirs = |c: &mut Case| {
            c.notes.push(Note {
                at_us: AT,
                by: None,
                text: "theirs".into(),
            })
        };
        data::change(&id, theirs).unwrap();
        press("Watch for a week", cx);
        let case = data::read(&id).unwrap();
        assert!(case.watched().is_some() && case.notes.len() == 1);
        assert!(says("Stop watching", cx) && cx.debug_bounds("case-watched").is_some());
        press("Stop watching", cx);
        assert_eq!(data::read(&id).unwrap().watch, None);

        let id = with_sign("log-errors");
        show(&id, cx);
        assert!(!says("Watch for a week", cx), "sysman could not look for it");
    }

    #[gpui::test]
    fn what_came_back_is_told_on_the_start_page_which_leads_to_the_case(cx: &mut TestAppContext) {
        let (_dir, _) = folder();
        let (shell, cx) = test_window(cx);
        let id = since_yesterday();
        made_up::ask_about(&[FAILED]);
        cx.update(|_, cx| watch_cases(cx));
        cx.update(|_, cx| navigate(Tab::Ask, View::Main, Link::default(), cx));
        pass(30, cx);
        assert!(
            data::read(&id).unwrap().watched().is_some(),
            "not at once, when all starts"
        );
        pass(60, cx);
        assert!(data::read(&id).unwrap().came_back().is_some());
        assert!(says(&format!("“{TITLE}” came back"), cx));
        click("ask-noticed-0", cx);
        rest(cx);
        assert_eq!(cases(&shell, cx).open, Some(id.clone()));
        assert!(cx.debug_bounds("case-watched").is_some());
        assert_eq!(nameless(&met(cx)), Vec::<String>::new());
        assert_eq!(
            data::read(&id).unwrap().state,
            State::Helped,
            "nothing is opened again by itself"
        );

        press("Ask again", cx);
        let last = asked(&shell, cx).pop().unwrap();
        assert!(last.said.contains("pipewire"), "{}", last.said);
        data::change(&id, |c| c.state = State::DidNotHelp).unwrap();
        ask_screen(&shell, cx).update(cx, |screen, cx| screen.start_over(cx));
        cx.update(|_, cx| cases_changed(cx));
        settle(cx);
        assert!(!says("came back", cx), "whoever wrote that it did not help knows");
    }

    #[gpui::test]
    fn what_is_typed_while_sysman_looks_can_still_be_saved(cx: &mut TestAppContext) {
        let (_dir, _) = folder();
        let (_, cx) = test_window(cx);
        let id = since_yesterday();
        made_up::ask_about(&[FAILED]);
        cx.update(|_, cx| watch_cases(cx));
        show(&id, cx);
        press("Add note", cx);
        write("mine", cx);
        pass(90, cx);
        assert!(data::read(&id).unwrap().came_back().is_some());
        click("case-save", cx);
        let case = data::read(&id).unwrap();
        assert_eq!(case.notes[0].text, "mine", "without having to press it twice");
        assert!(case.came_back().is_some());
    }

    #[gpui::test]
    fn what_came_back_while_the_answer_was_written_is_not_wiped_by_it(cx: &mut TestAppContext) {
        let (_dir, _) = folder();
        let (_, cx) = test_window(cx);
        let id = since_yesterday();
        made_up::ask_about(&[FAILED]);
        cx.update(|_, cx| watch_cases(cx));
        show(&id, cx);
        press("Change how it ended", cx);
        pass(90, cx);
        click("case-save", cx);
        assert!(data::read(&id).unwrap().came_back().is_some());
    }

    #[gpui::test]
    fn without_a_watched_case_nothing_is_read(cx: &mut TestAppContext) {
        let (_dir, dir) = folder();
        let (_, cx) = test_window(cx);
        let id = with_sign("failed");
        let text = || fs::read_to_string(dir.join(format!("{id}.json"))).unwrap();
        let before = text();
        made_up::ask_about(&[FAILED, WELL]);
        cx.update(|_, cx| watch_cases(cx));
        pass(2 * 3600, cx);
        assert_eq!(text(), before);
        let unit = Start::Thing {
            thing: sign("failed").thing,
            at_us: None,
        };
        let never = std::sync::atomic::AtomicBool::new(false);
        let first = crate::data::cause::find(&unit, &never, &mut |_| {});
        assert_eq!(first.causes.len(), 1, "the first computer was still to be asked");
    }
}
