use std::fs;
use std::path::PathBuf;

use gpui_component::WindowExt;

use super::*;
use crate::data::cases::{self as data, Case, INSTEAD, Note, State};
use crate::screens::help::cases::{Cases, Kept};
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
    cx.update(|_, cx| navigate(Tab::Help, View::Cases, Link::default(), cx));
    settle(cx);
}

/// The details slide in, and a click has to land where they come to rest.
fn rest(cx: &mut VisualTestContext) {
    std::thread::sleep(Duration::from_millis(160));
    met(cx);
}

fn show(id: &str, cx: &mut VisualTestContext) {
    let link = Subject::Case(id.into()).into();
    cx.update(|_, cx| navigate(Tab::Help, View::Cases, link, cx));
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
    click("help-keep", cx);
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
    click("help-again", cx);
    assert!(asked(&shell, cx)[1].causes().is_empty());
    click("help-keep", cx);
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

    help(&shell, cx).update(cx, |help, cx| help.start_over(cx));
    open(question(TITLE), cx);
    let said = data::like(&answer)[0].said.clone();
    assert!(said.contains("\"Restarted it\" helped"), "{said}");
    let told = announced(&met(cx));
    assert!(
        told[0].starts_with(&format!("Seen before: {said}")),
        "in the words of the terminal: {told:?}"
    );
    let (before, cause) = (
        cx.debug_bounds("help-like").unwrap(),
        cx.debug_bounds("help-try-0").unwrap(),
    );
    assert!(before.bottom() < cause.top());

    click("help-like", cx);
    assert_eq!(cases(&shell, cx).open, Some(old.id));
}

#[gpui::test]
fn what_was_kept_a_moment_ago_is_not_told_as_an_older_case(cx: &mut TestAppContext) {
    let (_dir, _) = folder();
    ask_about(&[SOUND, SOUND]);
    let (shell, cx) = test_window(cx);
    open(question(TITLE), cx);
    click("help-keep", cx);
    click("help-again", cx);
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
        (Some("old settings"), Some("put them aside"))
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
    click("case-save", cx);
    assert_eq!(all()[0].notes, []);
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
