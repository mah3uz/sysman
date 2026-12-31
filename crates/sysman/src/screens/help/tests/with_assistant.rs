use std::fs;
use std::path::{Path, PathBuf};
use std::thread::sleep;
use std::time::{Duration, Instant};

use gpui::{Focusable, px, size};
use serde_json::json;

use super::super::assistant::{Assistant, assistant};
use super::super::guard::REST;
use super::*;
use crate::data::assist::{Body, CardState, Choice, State, made_up, tests::fake};

pub(super) const LONGEST: Duration = Duration::from_secs(20);
pub(super) const TELLS: &str = "asks as it is told";

/// A question with its answer, and an assistant that runs in folders of its own.
pub(super) struct Scene<'a> {
    pub shell: Entity<Shell>,
    pub assistant: Entity<Assistant>,
    pub cx: &'a mut VisualTestContext,
    pub folder: PathBuf,
    _folder: tempfile::TempDir,
}

impl<'a> Scene<'a> {
    pub fn new(manner: &'static str, cx: &'a mut TestAppContext) -> Self {
        ask_about(&[SOUND]);
        let (shell, cx) = test_window(cx);
        let folder = tempfile::tempdir().unwrap();
        let state = folder.path().join("state");
        fs::create_dir(&state).unwrap();
        let assistant = cx.update(|_, cx| assistant(cx));
        assistant.update(cx, |a, _| {
            a.find = made_up::choices;
            a.start = Box::new(move |_, first, files, about| Ok(fake(manner, first, files, about, &state)));
        });
        open(question("there is no sound"), cx);
        Self {
            shell,
            assistant,
            cx,
            folder: folder.path().to_owned(),
            _folder: folder,
        }
    }

    /// With the first message replaced by one that tells the fake assistant what to ask for.
    pub fn asks(
        manner: &'static str,
        call: impl FnOnce(&Path) -> serde_json::Value,
        cx: &'a mut TestAppContext,
    ) -> Self {
        let mut scene = Self::new(manner, cx);
        click("help-continue", scene.cx);
        let first = call(&scene.folder).to_string();
        scene.assistant.update(scene.cx, |a, _| {
            let offer = a.offer.as_mut().unwrap();
            (offer.message, offer.also) = (first, String::new());
        });
        // a card may come at once, and no time may pass for it before it is looked at
        scene.press("help-send-first");
        scene
    }

    pub fn command(command: &str, cx: &'a mut TestAppContext) -> Self {
        let mut scene = Self::asks(TELLS, |to| runs(command, to), cx);
        scene.until(|a| a.open_card().is_some());
        scene
    }

    pub fn picture(scene: &'static str, cx: &'a mut TestAppContext) -> Self {
        let it = Self::new(TELLS, cx);
        let first = asked(&it.shell, it.cx)[0].clone();
        it.assistant.update(it.cx, |a, cx| a.made_up(scene, &first, cx));
        settle(it.cx);
        it
    }

    pub fn until(&mut self, fits: impl Fn(&Assistant) -> bool) {
        let start = Instant::now();
        while !self.assistant.read_with(self.cx, |a, _| fits(a)) {
            assert!(start.elapsed() < LONGEST, "it did not come to that");
            self.cx.executor().advance_clock(POLL);
            draw(self.cx);
            sleep(Duration::from_millis(5));
        }
        draw(self.cx);
    }

    pub fn pass(&mut self, time: Duration) {
        self.cx.executor().advance_clock(time);
        draw(self.cx);
    }

    /// Without letting time pass, unlike `click`.
    pub fn press(&mut self, selector: &'static str) {
        let at = self.cx.debug_bounds(selector).expect(selector).center();
        self.cx.simulate_click(at, Modifiers::default());
        draw(self.cx);
    }

    fn cards(&mut self) -> Vec<CardState> {
        self.assistant.read_with(self.cx, |a, _| {
            let items = a.talking.iter().flat_map(|t| t.assist.items());
            let card = |item: &crate::data::assist::Item| match &item.body {
                Body::Card(card) => Some(card.state.clone()),
                _ => None,
            };
            items.filter_map(card).collect()
        })
    }

    pub fn waits(&mut self) -> bool {
        self.cards().contains(&CardState::Open)
    }

    pub fn ran(&self) -> String {
        fs::read_to_string(self.folder.join("ran")).unwrap_or_default()
    }

    pub fn written(&mut self) -> String {
        let help = help(&self.shell, self.cx);
        help.read_with(self.cx, |help, cx| {
            help.writing
                .as_ref()
                .map(|w| w.read(cx).value().to_string())
                .unwrap_or_default()
        })
    }

    pub fn write(&mut self, text: &'static str) {
        let help = help(&self.shell, self.cx);
        help.update_in(self.cx, |help, window, cx| {
            let field = help.writing.clone().unwrap();
            field.update(cx, |s, cx| {
                s.select_all(window, cx);
                s.insert(text, window, cx);
            });
        });
        draw(self.cx);
    }
}

/// A button is pressed by the release of the key.
pub(super) fn tap(key: &str, cx: &mut VisualTestContext) {
    cx.simulate_keystrokes(key);
    let keystroke = gpui::Keystroke::parse(key).unwrap();
    cx.simulate_event(gpui::KeyUpEvent { keystroke });
    draw(cx);
}

/// Unlike `settle`, which lets a second pass.
pub(super) fn draw(cx: &mut VisualTestContext) {
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
}

pub(super) fn runs(command: &str, folder: &Path) -> serde_json::Value {
    let ran = folder.join("ran");
    json!({
        "toolCallId": "t", "kind": "execute", "title": "Look",
        "rawInput": { "command": command.replace("RAN", ran.to_str().unwrap()) },
    })
}

pub(super) const COMMAND: &str = "echo it ran >> RAN";

#[gpui::test]
fn nothing_starts_before_the_click_and_what_is_shown_is_what_is_sent(cx: &mut TestAppContext) {
    let mut scene = Scene::new(TELLS, cx);
    click("help-continue", scene.cx);
    let help = help(&scene.shell, scene.cx);
    help.update_in(scene.cx, |help, window, cx| {
        let message = help.boxes.as_ref().unwrap().message.clone();
        message.update(cx, |s, cx| {
            s.set_value("", window, cx);
            s.insert("My own words", window, cx);
        });
    });
    click("offer-also", scene.cx);
    let shown = help.read_with(scene.cx, |help, cx| {
        let boxes = help.boxes.as_ref().unwrap();
        format!("{}\n\n{}", boxes.message.read(cx).value(), boxes.also.read(cx).value())
    });
    tap("enter", scene.cx);
    scene.pass(LONGEST);
    assert!(
        scene.assistant.read_with(scene.cx, |a, _| a.talking.is_none()),
        "nobody agreed yet"
    );
    assert_eq!(
        fs::read_dir(scene.folder.join("state")).unwrap().count(),
        0,
        "something was started"
    );

    let shown = shown.trim().to_owned();
    assert!(shown.starts_with("My own words"), "{shown}");
    click("help-send-first", scene.cx);
    scene.until(|a| {
        let talking = a.talking.as_ref().unwrap();
        matches!(talking.assist.state(), State::Idle)
    });
    scene.assistant.read_with(scene.cx, |a, _| {
        let items: Vec<_> = a.talking.as_ref().unwrap().assist.items().collect();
        let sent = items.iter().find_map(|i| match &i.body {
            Body::Sent { text, .. } => Some(text.clone()),
            _ => None,
        });
        assert_eq!(sent.as_deref(), Some(&*shown));
        let heard = items.iter().find_map(|i| match &i.body {
            Body::Words(words) => Some(words.text.clone()),
            _ => None,
        });
        assert_eq!(
            heard,
            Some(format!("heard: {shown}")),
            "the assistant got something else"
        );
    });
}

#[gpui::test]
fn not_now_sends_nothing(cx: &mut TestAppContext) {
    let mut scene = Scene::new(TELLS, cx);
    click("help-continue", scene.cx);
    click("help-not-now", scene.cx);
    scene.pass(LONGEST);
    assert!(
        scene
            .assistant
            .read_with(scene.cx, |a, _| a.offer.is_none() && a.talking.is_none())
    );
    assert!(
        scene.cx.debug_bounds("help-continue").is_some(),
        "it can still be chosen"
    );
}

#[gpui::test]
fn a_yes_in_the_first_second_is_not_meant_for_the_card(cx: &mut TestAppContext) {
    let mut scene = Scene::command(COMMAND, cx);
    scene.press("card-allow");
    scene.pass(REST - Duration::from_millis(200));
    scene.press("card-allow");
    assert!(
        scene.waits() && scene.ran().is_empty(),
        "a click for something else said yes"
    );
    scene.pass(REST);
    scene.press("card-allow");
    scene.until(|a| a.unfinished().is_none());
    assert_eq!(scene.ran(), "it ran\n");
}

#[gpui::test]
fn a_card_that_moves_begins_its_second_anew(cx: &mut TestAppContext) {
    let mut scene = Scene::command(COMMAND, cx);
    scene.pass(REST * 2);
    scene.cx.simulate_resize(size(px(900.), px(560.)));
    draw(scene.cx);
    scene.press("card-allow");
    assert!(scene.waits(), "the button came under a pointer that was there before");
    scene.pass(REST);
    scene.press("card-allow");
    assert!(!scene.waits());
}

#[gpui::test]
fn no_key_that_is_pressed_for_something_else_says_yes(cx: &mut TestAppContext) {
    let mut scene = Scene::command(COMMAND, cx);
    for keys in ["enter", "space", "escape", "ctrl-enter"] {
        tap(keys, scene.cx);
        scene.pass(REST * 2);
        assert!(scene.waits(), "{keys} answered the card");
    }
    let field = help(&scene.shell, scene.cx).read_with(scene.cx, |h, _| h.writing.clone().unwrap());
    scene.cx.update(|window, cx| field.focus_handle(cx).focus(window, cx));
    tap("enter", scene.cx);
    scene.pass(REST * 2);
    assert!(
        scene.waits() && scene.ran().is_empty(),
        "Enter in the field answered the card"
    );
}

#[gpui::test]
fn whoever_uses_the_keyboard_can_answer_after_the_second(cx: &mut TestAppContext) {
    let mut scene = Scene::command(COMMAND, cx);
    scene.pass(REST * 2);
    for _ in 0..80 {
        scene.cx.simulate_keystrokes("tab");
        draw(scene.cx);
        let on_allow = met(scene.cx)
            .iter()
            .any(|e| e.label() == Some("Allow once") && e.focused() == Some(true));
        if on_allow {
            tap("enter", scene.cx);
            scene.until(|a| a.unfinished().is_none());
            assert_eq!(scene.ran(), "it ran\n");
            let field = help(&scene.shell, scene.cx).read_with(scene.cx, |h, _| h.writing.clone().unwrap());
            let writes = scene.cx.update(|window, cx| field.focus_handle(cx).is_focused(window));
            assert!(writes, "the keys go nowhere once the button is gone");
            return;
        }
    }
    panic!("Tab never comes to the button");
}

#[gpui::test]
fn a_long_command_is_read_to_its_end_before_a_yes(cx: &mut TestAppContext) {
    let long = format!("{}{COMMAND}", ": a line that does nothing\n".repeat(80));
    let mut scene = Scene::command(&long, cx);
    scene.pass(REST * 3);
    scene.press("card-allow");
    assert!(scene.waits(), "the last line was never on the screen");
    let holds = scene.cx.debug_bounds("card-holds").unwrap();
    scene.cx.simulate_event(gpui::ScrollWheelEvent {
        position: holds.center(),
        delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(-9000.))),
        ..Default::default()
    });
    draw(scene.cx);
    scene.pass(REST * 2);
    scene.press("card-allow");
    scene.until(|a| a.unfinished().is_none());
    assert_eq!(scene.ran(), "it ran\n");
}

#[gpui::test]
fn a_change_to_a_file_can_still_be_taken_back_when_the_talk_is_over(cx: &mut TestAppContext) {
    let edit = |folder: &Path| {
        let file = folder.join("a");
        fs::write(&file, "old").unwrap();
        json!({ "toolCallId": "t", "kind": "edit", "rawInput": { "file_path": file, "content": "new" } })
    };
    let mut scene = Scene::asks(TELLS, edit, cx);
    scene.until(|a| a.open_card().is_some());
    let file = scene.folder.join("a");
    let back = |scene: &mut Scene| scene.cx.debug_bounds("card-back").is_some();
    scene.pass(REST * 2);
    assert!(!back(&mut scene), "nothing was changed yet");
    scene.press("card-allow");
    scene.until(|a| a.unfinished().is_none());
    assert_eq!(fs::read_to_string(&file).unwrap(), "new");
    scene
        .assistant
        .update(scene.cx, |a, cx| a.change(|assist| assist.close(), cx));
    scene.until(|a| a.talking.as_ref().unwrap().assist.over());
    scene.pass(LONGEST);
    scene.press("card-back");
    scene.until(|a| a.talking.as_ref().unwrap().assist.over());
    assert_eq!(fs::read_to_string(&file).unwrap(), "old");
    assert!(matches!(&scene.cards()[..], [CardState::TakenBack(_, None)]));
    assert!(!back(&mut scene), "it was taken back once");
}

#[gpui::test]
fn no_works_at_once_and_nothing_runs(cx: &mut TestAppContext) {
    let long = format!("{}{COMMAND}", ": a line that does nothing\n".repeat(80));
    let mut scene = Scene::command(&long, cx);
    scene.press("card-no");
    assert!(!scene.waits());
    scene.until(|a| matches!(a.talking.as_ref().unwrap().assist.state(), State::Idle));
    assert_eq!(scene.ran(), "");
}

#[gpui::test]
fn a_double_click_answers_one_card_and_not_the_next(cx: &mut TestAppContext) {
    let two = |to: &Path| {
        let mut call = runs("echo {n} >> RAN", to);
        call["times"] = 2.into();
        call
    };
    let mut scene = Scene::asks("asks many times", two, cx);
    scene.until(|a| a.open_cards() == 2);
    let status = announced(&met(scene.cx)).join(" ");
    assert!(status.contains("1 more question comes after this one"), "{status}");
    scene.pass(REST * 2);
    scene.press("card-allow");
    scene.press("card-allow");
    scene.until(|a| a.open_cards() == 1 && !a.unfinished().is_some_and(|why| why.contains("running")));
    scene.press("card-allow");
    assert!(scene.waits());
    assert_eq!(scene.ran(), "0\n", "the second one was not read yet");
    scene.pass(REST * 2);
    scene.press("card-allow");
    scene.until(|a| a.unfinished().is_none());
    assert_eq!(scene.ran(), "0\n1\n");
}

#[gpui::test]
fn a_card_that_is_withdrawn_under_the_pointer_takes_no_click(cx: &mut TestAppContext) {
    let mut scene = Scene::command(COMMAND, cx);
    scene.pass(REST * 2);
    let allow = scene.cx.debug_bounds("card-allow").unwrap().center();
    let id = scene.assistant.read_with(scene.cx, |a, _| a.open_card().unwrap().id);
    // no drawing in between: the button is still where the pointer is
    scene
        .assistant
        .update(scene.cx, |a, _| a.talking.as_mut().unwrap().assist.stop());
    let help = help(&scene.shell, scene.cx);
    help.update(scene.cx, |help, cx| help.allow(id, cx));
    scene.cx.simulate_click(allow, Modifiers::default());
    scene.pass(REST);
    assert!(!scene.waits());
    assert_eq!(scene.ran(), "");
}

#[gpui::test]
fn stop_gives_back_what_was_not_sent(cx: &mut TestAppContext) {
    let mut scene = Scene::command(COMMAND, cx);
    scene.write("Look at the cable too");
    click("help-say", scene.cx);
    assert_eq!(scene.written(), "", "it waits to be sent");
    click("help-stop", scene.cx);
    scene.until(|a| {
        matches!(
            a.talking.as_ref().unwrap().assist.state(),
            State::Idle | State::Ended(_)
        )
    });
    assert_eq!(
        scene.written(),
        "Look at the cable too",
        "the words of the user are lost"
    );
}

#[gpui::test]
fn what_would_lose_an_open_question_asks_first(cx: &mut TestAppContext) {
    let mut scene = Scene::command(COMMAND, cx);
    open(question("the screen flickers"), scene.cx);
    assert!(scene.cx.update(gpui_component::WindowExt::has_active_dialog));
    assert!(scene.waits(), "it ended before the user agreed");
    scene.cx.simulate_keystrokes("escape");
    wait(scene.cx);
    assert!(scene.waits() && !scene.cx.update(gpui_component::WindowExt::has_active_dialog));
    assert!(!scene.cx.simulate_close(), "the window closed over an open question");
    draw(scene.cx);
    assert!(scene.cx.update(gpui_component::WindowExt::has_active_dialog));
    assert!(scene.waits());
    scene.cx.simulate_keystrokes("escape");
    wait(scene.cx);
    click("card-no", scene.cx);
    scene.until(|a| matches!(a.talking.as_ref().unwrap().assist.state(), State::Idle));
    assert!(scene.cx.simulate_close(), "nothing would be lost");
}

#[gpui::test]
fn the_talk_goes_on_while_another_screen_is_looked_at(cx: &mut TestAppContext) {
    let mut scene = Scene::command(COMMAND, cx);
    scene.pass(REST * 2);
    scene
        .cx
        .update(|_, cx| navigate(Tab::Logs, View::Main, Link::default(), cx));
    wait(scene.cx);
    scene
        .cx
        .update(|_, cx| navigate(Tab::Help, View::Main, Link::default(), cx));
    draw(scene.cx);
    assert!(scene.waits());
    assert_eq!(asked(&scene.shell, scene.cx).len(), 1, "the question it is about");
    scene.press("card-allow");
    assert!(scene.waits(), "it only just appeared again");
    scene.pass(REST * 2);
    scene.press("card-allow");
    scene.until(|a| a.unfinished().is_none());
    assert_eq!(scene.ran(), "it ran\n");
}

#[gpui::test]
fn a_new_card_is_told_with_its_warnings(cx: &mut TestAppContext) {
    let scene = Scene::picture("warnings", cx);
    let warnings = scene
        .assistant
        .read_with(scene.cx, |a, _| a.open_card().unwrap().warnings.clone());
    assert!(!warnings.is_empty());
    let all = met(scene.cx);
    let card = names(&all, Role::Group)
        .into_iter()
        .find(|n| n.starts_with("Marlo asks to run a command"));
    let status = announced(&all).join(" ");
    for warning in &warnings {
        assert!(status.contains(warning), "{warning:?} is not read out: {status}");
        assert!(card.as_ref().is_some_and(|c| c.contains(warning)), "{card:?}");
    }
}

#[gpui::test]
fn every_state_has_names_for_all_that_can_be_pressed(cx: &mut TestAppContext) {
    let scene = Scene::picture("before", cx);
    let first = asked(&scene.shell, scene.cx)[0].clone();
    for width in [460., 1280.] {
        scene.cx.simulate_resize(size(px(width), px(720.)));
        for state in made_up::SCENES {
            scene.assistant.update(scene.cx, |a, cx| {
                a.clear(cx);
                a.made_up(state, &first, cx);
            });
            draw(scene.cx);
            assert_eq!(nameless(&met(scene.cx)), Vec::<String>::new(), "{state} at {width}");
        }
    }
}

fn only_in_a_terminal() -> Choice {
    Choice::of(crate::data::agent::Agent {
        name: "Goose",
        program: "/nonexistent".into(),
        version: None,
        hosting: Err(crate::data::agent::Missing::NotTried),
    })
}

fn copied(cx: &mut VisualTestContext) -> String {
    settle(cx);
    cx.read_from_clipboard().and_then(|c| c.text()).unwrap_or_default()
}

#[gpui::test]
fn an_assistant_that_works_only_in_a_terminal_can_be_given_what_sysman_found(cx: &mut TestAppContext) {
    // else the way on ends at a button that can't be pressed
    let scene = Scene::new(TELLS, cx);
    scene.assistant.update(scene.cx, |a, cx| {
        a.find = || vec![only_in_a_terminal()];
        a.look(cx);
    });
    settle(scene.cx);
    click("help-report", scene.cx);
    assert!(copied(scene.cx).contains("no sound"));

    scene.assistant.update(scene.cx, |a, cx| {
        a.find = || made_up::choices().into_iter().chain([only_in_a_terminal()]).collect();
        a.look(cx);
    });
    settle(scene.cx);
    click("help-continue", scene.cx);
    scene.assistant.update(scene.cx, |a, cx| a.choose("Goose", cx));
    settle(scene.cx);
    assert!(scene.cx.debug_bounds("help-send-first").is_none());
    click("help-copy-first", scene.cx);
    let whole = scene
        .assistant
        .read_with(scene.cx, |a, _| a.offer.as_ref().unwrap().whole());
    assert_eq!(copied(scene.cx), whole);
}
