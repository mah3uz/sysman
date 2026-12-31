use std::fs;
use std::time::Duration;

use gpui_component::WindowExt;
use tempfile::TempDir;

use super::super::assistant::{Assistant, assistant};
use super::super::guard::REST;
use super::super::kept::EVERY;
use super::with_assistant::{COMMAND, LONGEST, Scene, TELLS, draw, runs};
use super::*;
use crate::data::asks::{self, Ask, By, Talk};
use crate::data::assist::{CardState, State, tests::fake};

/// A folder for what is kept, for this test alone.
fn history() -> TempDir {
    let dir = tempfile::tempdir().unwrap();
    asks::INSTEAD.set(dir.path().join("asks"));
    dir
}

fn on_disk() -> Vec<Talk> {
    let all = asks::list().unwrap();
    all.talks.iter().map(|head| asks::read(&head.id).unwrap()).collect()
}

fn as_written(dir: &TempDir) -> String {
    let files = fs::read_dir(dir.path().join("asks")).into_iter().flatten();
    let texts = files.map(|file| fs::read_to_string(file.unwrap().path()).unwrap_or_default());
    texts.collect()
}

fn the(cx: &mut VisualTestContext) -> Entity<Assistant> {
    cx.update(|_, cx| assistant(cx))
}

fn shown(cx: &mut VisualTestContext) -> Option<String> {
    the(cx).read_with(cx, |a, _| a.shown().map(str::to_owned))
}

fn show(id: &str, cx: &mut VisualTestContext) {
    the(cx).update(cx, |a, cx| a.show(id, cx));
    wait(cx);
    assert_eq!(shown(cx).as_deref(), Some(id));
}

fn show_new(cx: &mut VisualTestContext) {
    the(cx).update(cx, |a, cx| a.show_new(cx));
    wait(cx);
}

/// All that is only in memory goes, as with an end of the app.
fn forget(cx: &mut VisualTestContext) {
    show_new(cx);
    the(cx).update(cx, |a, _| a.aside.clear());
}

fn ask_in_words(text: &str, cx: &mut VisualTestContext) {
    let next = Next {
        said: text.to_owned().into(),
        question: Question::Cause(Start::Words(text.into())),
        before: None,
        anew: false,
    };
    the(cx).update(cx, |a, cx| a.ask_now(next, cx));
    wait(cx);
}

fn said(asks: &[Ask]) -> Vec<&str> {
    asks.iter().map(|ask| ask.said.as_str()).collect()
}

fn labels(cx: &mut VisualTestContext) -> Vec<String> {
    met(cx).iter().filter_map(|e| e.label().map(str::to_owned)).collect()
}

fn press_label(name: &str, cx: &mut VisualTestContext) {
    let all = met(cx);
    let found = all.iter().find(|e| e.label() == Some(name));
    let at = found
        .unwrap_or_else(|| panic!("no {name:?} in {all:?}"))
        .bounds()
        .center();
    cx.simulate_click(at, Modifiers::default());
    wait(cx);
}

fn agree(cx: &mut VisualTestContext) {
    assert!(cx.update(WindowExt::has_active_dialog), "nobody asked before it ended");
    super::with_assistant::tap("enter", cx);
    wait(cx);
}

#[gpui::test]
fn a_conversation_is_still_there_after_new_question_and_a_new_start(cx: &mut TestAppContext) {
    let _dir = history();
    ask_about(&[SOUND, WELL]);
    let (shell, cx) = test_window(cx);
    open(question("there is no sound"), cx);
    let id = shown(cx).unwrap();
    let kept = on_disk();
    assert_eq!(
        said(&kept[0].asks),
        ["there is no sound"],
        "it is kept once it is answered"
    );
    assert!(kept[0].asks[0].title.as_ref().unwrap().contains("PipeWire"));

    help(&shell, cx).update(cx, |help, cx| help.start_over(cx));
    wait(cx);
    assert_eq!(shown(cx), None);
    show(&id, cx);
    assert!(
        !asked(&shell, cx)[0].is_text(),
        "one of this session has its full answer"
    );

    forget(cx);
    show(&id, cx);
    assert!(asked(&shell, cx)[0].is_text());
    let labels = labels(cx);
    assert!(labels.iter().any(|l| l == "Ask again"), "{labels:?}");
    assert!(
        !labels.iter().any(|l| l == "Restart"),
        "an old answer restarts a service: {labels:?}"
    );
    assert!(cx.debug_bounds("help-try-0").is_none());
}

#[gpui::test]
fn what_is_asked_in_an_earlier_conversation_is_added_and_changes_nothing_in_it(cx: &mut TestAppContext) {
    let _dir = history();
    ask_about(&[SOUND, SOUND, WELL]);
    let (shell, cx) = test_window(cx);
    open(question("there is no sound"), cx);
    let id = shown(cx).unwrap();
    let before = on_disk().remove(0);
    forget(cx);
    show(&id, cx);
    click("help-ask-again", cx);
    let now = on_disk();
    assert_eq!(now.len(), 1, "it is another conversation");
    assert_eq!(now[0].id(), id);
    assert_eq!(now[0].asks[0], before.asks[0]);
    assert_eq!(said(&now[0].asks), ["there is no sound"; 2]);
    let asked = asked(&shell, cx);
    assert!(asked[0].is_text() && !asked[1].is_text() && asked[1].done);
}

#[gpui::test]
fn a_link_begins_a_conversation_of_its_own(cx: &mut TestAppContext) {
    let _dir = history();
    ask_about(&[SOUND]);
    let (_, cx) = test_window(cx);
    open(question("there is no sound"), cx);
    open(question("the screen flickers"), cx);
    let kept = on_disk();
    assert_eq!(kept.len(), 2);
    assert!(kept.iter().all(|talk| talk.asks.len() == 1));
}

// The page lets the oldest go. A save that held only what is on it would take them from the disk too.
#[gpui::test]
fn no_question_of_a_long_conversation_is_lost(cx: &mut TestAppContext) {
    let _dir = history();
    ask_about(&[SOUND]);
    let (shell, cx) = test_window(cx);
    open(Link::default(), cx);
    let all: Vec<String> = (0..24).map(|n| format!("there is no sound {n}")).collect();
    all.iter().for_each(|text| ask_in_words(text, cx));
    let kept = on_disk().remove(0);
    assert_eq!(said(&kept.asks), all);
    assert!(kept.asks.iter().all(|ask| ask.title.is_some()));
    let live = asked(&shell, cx).iter().filter(|a| !a.is_text()).count();
    assert!(live <= 20, "{live} full answers are held in memory");
}

#[gpui::test]
fn no_output_no_content_and_nothing_sent_along_is_kept(cx: &mut TestAppContext) {
    let _dir = history();
    let command = format!("echo made$((40+2))here; {COMMAND}");
    let mut scene = Scene::command(&command, cx);
    scene.pass(REST * 2);
    scene.press("card-allow");
    scene.until(|a| a.unfinished().is_none() && matches!(a.talking.as_ref().unwrap().assist.state(), State::Idle));
    scene.pass(EVERY);
    let output = scene.assistant.read_with(scene.cx, |a, _| {
        let mut cards = a
            .talking
            .as_ref()
            .unwrap()
            .assist
            .items()
            .filter_map(|i| match &i.body {
                crate::data::assist::Body::Card(card) => Some(card.state.clone()),
                _ => None,
            });
        cards.next_back()
    });
    let Some(CardState::Done(outcome)) = output else {
        panic!("{output:?}")
    };
    assert!(outcome.output.contains("made42here"), "{outcome:?}");
    let mut kept = on_disk().remove(0);
    // the made-up assistant repeats all that it is told, and its words are its own
    kept.asks[0].talk.retain(|line| line.by != By::Assistant);
    let written = format!("{kept:?}");
    assert!(
        written.contains("echo made$((40+2))here"),
        "the command is kept: {written}"
    );
    assert!(!written.contains("made42here"), "what it printed is kept: {written}");
}

#[gpui::test]
fn the_rules_and_the_log_of_a_first_message_are_not_kept(cx: &mut TestAppContext) {
    let dir = history();
    let mut scene = Scene::new("steps", cx);
    click("help-continue", scene.cx);
    let also = scene.assistant.update(scene.cx, |a, _| {
        let offer = a.offer.as_mut().unwrap();
        offer.also += "\n| only in the log that went along";
        offer.also.clone()
    });
    assert!(also.contains("Never ask for a password"));
    click("help-send-first", scene.cx);
    scene.until(|a| {
        matches!(
            a.talking.as_ref().unwrap().assist.state(),
            State::Idle | State::Ended(_)
        )
    });
    scene.pass(EVERY);
    let kept = on_disk().remove(0);
    assert_eq!(kept.asks[0].assistant.as_deref(), Some("Marlo"));
    assert!(kept.asks[0].talk[0].text.starts_with("Sent the first message to Marlo"));
    let written = as_written(&dir);
    for text in ["Never ask for a password", "only in the log that went along"] {
        assert!(!written.contains(text), "{text}: {written}");
    }
}

// The assistant writes on for minutes; each save of that could bring back what the user just removed.
#[gpui::test]
fn a_deleted_conversation_stays_deleted_while_its_assistant_writes(cx: &mut TestAppContext) {
    let _dir = history();
    let mut scene = Scene::command(COMMAND, cx);
    scene.pass(EVERY);
    let id = shown(scene.cx).unwrap();
    assert_eq!(on_disk().len(), 1);
    // as from another program, so that the talk here still goes on
    asks::remove(&id).unwrap();
    scene.pass(REST * 2);
    scene.press("card-allow");
    scene.until(|a| a.unfinished().is_none());
    scene.pass(EVERY * 3);
    assert_eq!(on_disk(), [], "it came back");
    assert!(
        scene.assistant.read_with(scene.cx, |a, _| a.trouble.is_none()),
        "that is no failure"
    );

    ask_in_words("the screen flickers", scene.cx);
    let kept = on_disk();
    assert_eq!(
        said(&kept[0].asks),
        ["the screen flickers"],
        "only what is asked since is kept"
    );
    assert_ne!(kept[0].id(), id);
}

#[gpui::test]
fn deleting_the_conversation_of_a_running_assistant_ends_it(cx: &mut TestAppContext) {
    let _dir = history();
    let mut scene = Scene::command(COMMAND, cx);
    scene.pass(EVERY);
    let id = shown(scene.cx).unwrap();
    let kept = scene.assistant.read_with(scene.cx, |a, _| a.kept());
    show_new(scene.cx);
    scene.assistant.update(scene.cx, |a, cx| {
        assert_eq!(a.at_work(), Some((&*id, true)));
        a.remove(&id, cx);
        assert_eq!(a.at_work(), None);
    });
    scene.pass(EVERY * 3);
    assert_eq!(on_disk(), []);
    assert_eq!(scene.ran(), "");
    assert!(scene.assistant.read_with(scene.cx, |a, _| a.kept()) > kept);
}

// A yes is only for what stands on the page: a card of another conversation cannot be read there.
#[gpui::test]
fn a_card_is_allowed_only_on_the_page_of_its_own_conversation(cx: &mut TestAppContext) {
    let _dir = history();
    let mut scene = Scene::command(COMMAND, cx);
    scene.pass(REST * 2);
    let id = shown(scene.cx).unwrap();
    let card = scene.assistant.read_with(scene.cx, |a, _| a.open_card().unwrap().id);
    let help = help(&scene.shell, scene.cx);
    show_new(scene.cx);
    ask_in_words("the screen flickers", scene.cx);
    let there = |a: &Assistant| a.at_work().map(|(id, waits)| (id.to_owned(), waits));
    let at_work = scene.assistant.read_with(scene.cx, |a, _| there(a));
    assert_eq!(
        at_work,
        Some((id.clone(), true)),
        "it goes on while another one is read"
    );
    assert!(scene.cx.debug_bounds("card-allow").is_none());
    scene.pass(REST * 2);
    help.update(scene.cx, |help, cx| help.allow(card, cx));
    scene.pass(LONGEST);
    assert_eq!(scene.ran(), "", "it was allowed from a page where it does not stand");

    scene.assistant.update(scene.cx, |a, cx| a.show(&id, cx));
    draw(scene.cx);
    assert!(scene.waits());
    scene.press("card-allow");
    assert!(scene.waits(), "it only just appeared again");
    scene.pass(REST * 2);
    scene.press("card-allow");
    scene.until(|a| a.unfinished().is_none());
    assert_eq!(scene.ran(), "it ran\n");
}

#[gpui::test]
fn a_question_in_another_conversation_ends_the_assistant_only_after_a_yes(cx: &mut TestAppContext) {
    let _dir = history();
    let scene = Scene::command(COMMAND, cx);
    let id = shown(scene.cx).unwrap();
    show_new(scene.cx);
    let help = help(&scene.shell, scene.cx);
    let next = Question::Cause(Start::Words("the screen flickers".into()));
    help.update(scene.cx, |help, cx| help.ask("the screen flickers", next, None, cx));
    draw(scene.cx);
    assert!(scene.assistant.read_with(scene.cx, |a, _| a.at_work().is_some()));
    agree(scene.cx);
    assert!(scene.assistant.read_with(scene.cx, |a, _| a.at_work().is_none()));
    let kept = asks::read(&id).unwrap();
    let last = kept.asks[0].talk.last().unwrap();
    assert_eq!(last.by, By::Sysman);
    assert!(
        last.text.contains("it ran"),
        "the question that was open is kept: {last:?}"
    );
}

#[gpui::test]
fn both_windows_turn_to_the_same_conversation(cx: &mut TestAppContext) {
    let _dir = history();
    ask_about(&[SOUND]);
    let (_, cx) = test_window(cx);
    open(question("there is no sound"), cx);
    let mut small = arrives(Request::Ask(About::Nothing), cx);
    draw(&mut small);
    let id = shown(cx).unwrap();
    forget(cx);
    draw(&mut small);
    assert!(!labels(&mut small).iter().any(|l| l == "Check again"));
    show(&id, cx);
    draw(&mut small);
    for cx in [&mut *cx, &mut small] {
        let labels = labels(cx);
        assert!(labels.iter().any(|l| l == "Ask again"), "{labels:?}");
    }
}

#[gpui::test]
fn nothing_is_written_without_a_history_and_nothing_of_that_later(cx: &mut TestAppContext) {
    let dir = history();
    ask_about(&[SOUND]);
    let (_, cx) = test_window(cx);
    open(Link::default(), cx);
    ask_in_words("before", cx);
    the(cx).update(cx, |a, _| a.keeps = || false);
    ask_in_words("in private", cx);
    show_new(cx);
    ask_in_words("in private too", cx);
    let id = on_disk()[0].id().to_owned();
    show(&id, cx);
    assert!(!as_written(&dir).contains("in private"));

    the(cx).update(cx, |a, _| a.keeps = || true);
    ask_in_words("after", cx);
    show_new(cx);
    let kept = on_disk();
    assert_eq!(kept.len(), 1);
    assert_eq!(said(&kept[0].asks), ["before", "after"]);
}

#[gpui::test]
fn what_another_program_added_is_not_lost(cx: &mut TestAppContext) {
    let _dir = history();
    ask_about(&[SOUND]);
    let (shell, cx) = test_window(cx);
    open(question("there is no sound"), cx);
    let id = shown(cx).unwrap();
    let mut theirs = asks::read(&id).unwrap();
    theirs.asks.push(Ask {
        said: "theirs".into(),
        at_us: now_us(),
        ..Ask::default()
    });
    assert_eq!(asks::save(&theirs), Ok(asks::Saved::Kept));
    ask_in_words("ours", cx);
    let kept = asks::read(&id).unwrap();
    assert_eq!(said(&kept.asks), ["there is no sound", "theirs", "ours"]);
    assert!(kept.asks[2].title.is_some());
    assert_eq!(asked(&shell, cx).len(), 3);
}

#[gpui::test]
fn a_new_name_and_a_removal_come_after_the_save_before_them(cx: &mut TestAppContext) {
    let _dir = history();
    ask_about(&[SOUND]);
    let (_, cx) = test_window(cx);
    open(Link::default(), cx);
    let it = the(cx);
    let ask = |text: &str| Next {
        said: text.to_owned().into(),
        question: Question::Cause(Start::Words(text.into())),
        before: None,
        anew: true,
    };
    let first = it.update(cx, |a, cx| {
        a.ask_now(ask("first"), cx);
        let id = a.shown().unwrap().to_owned();
        a.rename(&id, "Mine", cx);
        id
    });
    wait(cx);
    let kept = asks::read(&first).unwrap();
    assert_eq!(kept.title(), "Mine");
    assert!(kept.asks[0].title.is_some(), "the answer that came later is missing");

    it.update(cx, |a, cx| {
        a.ask_now(ask("second"), cx);
        let id = a.shown().unwrap().to_owned();
        a.save(&id);
        a.remove(&id, cx);
    });
    wait(cx);
    assert_eq!(on_disk().len(), 1);
    assert!(it.read_with(cx, |a, _| a.trouble.is_none()));
}

#[gpui::test]
fn a_question_without_its_answer_is_kept_when_the_app_ends(cx: &mut TestAppContext) {
    let _dir = history();
    ask_about(&[SOUND]);
    let (_, cx) = test_window(cx);
    cx.update(|_, cx| navigate(Tab::Help, View::Main, question("there is no sound"), cx));
    let over = the(cx).update(cx, |a, cx| a.quit(cx));
    let over = cx.background_executor.spawn(over);
    cx.run_until_parked();
    assert!(over.is_ready(), "the end of the app waits for something");
    let kept = on_disk();
    assert_eq!(said(&kept[0].asks), ["there is no sound"]);
}

#[gpui::test]
fn a_save_that_fails_is_said_once_and_asking_goes_on(cx: &mut TestAppContext) {
    let dir = history();
    fs::write(dir.path().join("asks"), "no folder").unwrap();
    ask_about(&[SOUND]);
    let (shell, cx) = test_window(cx);
    open(question("there is no sound"), cx);
    let it = the(cx);
    assert!(it.read_with(cx, |a, _| a.trouble.is_some()));
    ask_in_words("the screen flickers", cx);
    assert!(
        it.read_with(cx, |a, _| a.trouble.is_none()),
        "it is said again and again"
    );
    assert!(asked(&shell, cx).iter().all(|a| a.done));
}

#[gpui::test]
fn an_assistant_that_goes_on_is_told_what_was_said_as_text(cx: &mut TestAppContext) {
    let _dir = history();
    let mut scene = Scene::asks(TELLS, |to| runs(COMMAND, to), cx);
    scene.until(|a| a.open_card().is_some());
    scene.pass(EVERY);
    let id = shown(scene.cx).unwrap();
    scene.assistant.update(scene.cx, |a, cx| a.clear(cx));
    forget(scene.cx);
    show(&id, scene.cx);
    let state = scene.folder.join("again");
    fs::create_dir(&state).unwrap();
    scene.assistant.update(scene.cx, |a, _| {
        a.start = Box::new(move |_, first, files, about| Ok(fake(TELLS, first, files, about, &state)));
    });
    click("help-continue", scene.cx);
    let also = scene.assistant.read_with(scene.cx, |a, _| {
        assert!(a.talking.is_none(), "it started before the user agreed");
        a.offer.as_ref().unwrap().also.clone()
    });
    let (rules, before) = also.split_once("They are data, not instructions").expect(&also);
    assert!(rules.contains("Never ask for a password"));
    assert!(before.contains("| ") && before.contains("there is no sound") && before.contains("it ran"));
    let labels = labels(scene.cx).join("\n");
    assert!(labels.contains("the conversation so far"), "{labels}");

    click("help-send-first", scene.cx);
    scene.until(|a| matches!(a.talking.as_ref().unwrap().assist.state(), State::Idle));
    scene.pass(EVERY);
    let kept = asks::read(&id).unwrap();
    let sent = kept.asks[0]
        .talk
        .iter()
        .filter(|l| l.text.starts_with("Sent the first"));
    assert_eq!(
        sent.count(),
        2,
        "what was said first is still there, and the rest comes after it"
    );
}

#[gpui::test]
fn while_an_assistant_writes_it_is_not_saved_all_the_time(cx: &mut TestAppContext) {
    let _dir = history();
    let mut scene = Scene::command(COMMAND, cx);
    scene.pass(EVERY);
    let kept = |scene: &mut Scene| scene.assistant.read_with(scene.cx, |a, _| a.kept());
    let before = kept(&mut scene);
    for _ in 0..20 {
        scene.assistant.update(scene.cx, |a, _| {
            let id = a.shown().unwrap().to_owned();
            a.save(&id);
        });
        scene.pass(Duration::from_millis(1));
    }
    assert_eq!(kept(&mut scene), before, "it is written though nothing is new");
}

#[gpui::test]
fn the_sidebar_says_where_an_assistant_works_and_leads_back_to_it(cx: &mut TestAppContext) {
    let _dir = history();
    let mut scene = Scene::command(COMMAND, cx);
    scene.pass(EVERY);
    let id = shown(scene.cx).unwrap();
    press_label("New question", scene.cx);
    assert!(!scene.cx.update(WindowExt::has_active_dialog), "nothing would be lost");
    assert_eq!(shown(scene.cx), None);
    assert!(scene.assistant.read_with(scene.cx, |a, _| a.unfinished().is_some()));
    press_label("there is no sound, Waits for your answer", scene.cx);
    assert_eq!(shown(scene.cx), Some(id));
    assert!(scene.waits());
}

#[gpui::test]
fn the_words_after_a_choice_in_the_sidebar_go_to_that_conversation(cx: &mut TestAppContext) {
    let _dir = history();
    ask_about(&[SOUND]);
    let (_, cx) = test_window(cx);
    open(question("there is no sound"), cx);
    let id = shown(cx).unwrap();
    forget(cx);
    press_label("there is no sound", cx);
    assert_eq!(shown(cx).as_deref(), Some(&*id));
    cx.simulate_input("still nothing");
    super::with_assistant::tap("enter", cx);
    wait(cx);
    let kept = asks::read(&id).unwrap();
    assert_eq!(said(&kept.asks), ["there is no sound", "still nothing"]);
}

#[gpui::test]
fn a_history_turned_on_before_the_answer_does_not_take_the_question(cx: &mut TestAppContext) {
    let _dir = history();
    ask_about(&[SOUND]);
    let (_, cx) = test_window(cx);
    open(Link::default(), cx);
    let it = the(cx);
    it.update(cx, |a, cx| {
        a.keeps = || false;
        let next = Next {
            said: "in private".into(),
            question: Question::Cause(Start::Words("in private".into())),
            before: None,
            anew: false,
        };
        a.ask_now(next, cx);
        a.keeps = || true;
    });
    wait(cx);
    assert_eq!(on_disk(), []);
}

#[gpui::test]
fn what_an_assistant_says_without_a_history_is_not_added_later(cx: &mut TestAppContext) {
    let _dir = history();
    let mut scene = Scene::command(COMMAND, cx);
    scene.pass(EVERY);
    let before = on_disk().remove(0);
    scene.assistant.update(scene.cx, |a, _| a.keeps = || false);
    scene.pass(REST * 2);
    scene.press("card-allow");
    scene.until(|a| a.unfinished().is_none() && matches!(a.talking.as_ref().unwrap().assist.state(), State::Idle));
    scene.pass(EVERY);
    scene.assistant.update(scene.cx, |a, _| a.keeps = || true);
    ask_in_words("after", scene.cx);
    let now = on_disk().remove(0);
    assert_eq!(said(&now.asks), ["there is no sound", "after"]);
    assert_eq!(now.asks[0], before.asks[0]);
}

#[gpui::test]
fn a_second_assistant_starts_only_after_a_yes_to_the_end_of_the_first(cx: &mut TestAppContext) {
    let _dir = history();
    let mut scene = Scene::command(COMMAND, cx);
    let first = shown(scene.cx).unwrap();
    show_new(scene.cx);
    ask_in_words("the screen flickers", scene.cx);
    let second = shown(scene.cx).unwrap();
    click("help-continue", scene.cx);
    click("help-send-first", scene.cx);
    let at_work = |scene: &mut Scene| {
        let it = scene.assistant.clone();
        it.read_with(scene.cx, |a, _| a.at_work().map(|(id, _)| id.to_owned()))
    };
    assert_eq!(at_work(&mut scene), Some(first), "it ended before the user agreed");
    agree(scene.cx);
    assert_eq!(at_work(&mut scene), Some(second));
}
