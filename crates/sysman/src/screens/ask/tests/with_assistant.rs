use std::fs;
use std::path::{Path, PathBuf};
use std::thread::sleep;
use std::time::{Duration, Instant};

use gpui::{Focusable, px, size};
use serde_json::json;

use super::super::assistant::{Assistant, assistant};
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
        click("ask-continue", scene.cx);
        let first = call(&scene.folder).to_string();
        scene.assistant.update(scene.cx, |a, _| {
            let offer = a.offer.as_mut().unwrap();
            (offer.message, offer.also) = (first, String::new());
        });
        scene.press("ask-send-first");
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
                Body::Card(card) => Some(card.state),
                _ => None,
            };
            items.filter_map(card).collect()
        })
    }

    pub fn waits(&mut self) -> bool {
        self.cards().contains(&CardState::Open)
    }

    /// Whether the assistant did what the card was about.
    pub fn did(&self) -> bool {
        self.folder.join("state/the agent did it").exists()
    }

    pub fn has(&mut self, selector: &'static str) -> bool {
        self.cx.debug_bounds(selector).is_some()
    }

    pub fn idle(&mut self) {
        self.until(|a| matches!(a.talking.as_ref().unwrap().assist.state(), State::Idle));
    }

    /// Every message as it came to the fake assistant, which says it back. Passwords in it are masked once more.
    pub fn heard(&mut self) -> Vec<String> {
        self.assistant.read_with(self.cx, |a, _| {
            let items = a.talking.iter().flat_map(|t| t.assist.items());
            let words = items.filter_map(|item| match &item.body {
                Body::Words(words) => Some(words.text.clone()),
                _ => None,
            });
            words.collect()
        })
    }

    pub fn written(&mut self) -> String {
        let screen = ask_screen(&self.shell, self.cx);
        screen.read_with(self.cx, |screen, cx| {
            screen
                .writing
                .as_ref()
                .map(|w| w.read(cx).value().to_string())
                .unwrap_or_default()
        })
    }

    pub fn write(&mut self, text: &'static str) {
        let screen = ask_screen(&self.shell, self.cx);
        screen.update_in(self.cx, |screen, window, cx| {
            let field = screen.writing.clone().unwrap();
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
    click("ask-continue", scene.cx);
    let screen = ask_screen(&scene.shell, scene.cx);
    screen.update_in(scene.cx, |screen, window, cx| {
        let message = screen.boxes.as_ref().unwrap().message.clone();
        message.update(cx, |s, cx| {
            s.set_value("", window, cx);
            s.insert("My own words", window, cx);
        });
    });
    click("offer-also", scene.cx);
    let shown = screen.read_with(scene.cx, |screen, cx| {
        let boxes = screen.boxes.as_ref().unwrap();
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
    click("ask-send-first", scene.cx);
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
    click("ask-continue", scene.cx);
    click("ask-not-now", scene.cx);
    scene.pass(LONGEST);
    assert!(
        scene
            .assistant
            .read_with(scene.cx, |a, _| a.offer.is_none() && a.talking.is_none())
    );
    assert!(
        scene.cx.debug_bounds("ask-continue").is_some(),
        "it can still be chosen"
    );
}

// Nobody waits for a button, and none of a long command has to be scrolled through first.
#[gpui::test]
fn a_yes_counts_at_once_and_leaves_one_line(cx: &mut TestAppContext) {
    let long = format!("{}{COMMAND}", ": a line that does nothing\n".repeat(80));
    let mut scene = Scene::command(&long, cx);
    assert!(!scene.did(), "it was done before the yes");
    scene.press("card-allow");
    scene.idle();
    assert!(scene.did());
    assert_eq!(scene.cards(), [CardState::Allowed]);
    assert!(!scene.has("card") && scene.has("card-answered"));
    let lines = names(&met(scene.cx), Role::Button);
    let line = lines.iter().find(|l| l.starts_with("You allowed this once."));
    assert!(line.is_some_and(|l| l.contains("does nothing")), "{lines:?}");
}

#[gpui::test]
fn no_works_at_once_and_nothing_is_done(cx: &mut TestAppContext) {
    let mut scene = Scene::command(COMMAND, cx);
    scene.press("card-no");
    assert!(!scene.waits());
    scene.idle();
    assert!(!scene.did());
}

#[gpui::test]
fn no_key_that_is_pressed_for_something_else_answers(cx: &mut TestAppContext) {
    let mut scene = Scene::command(COMMAND, cx);
    for keys in ["enter", "space", "escape", "ctrl-enter"] {
        tap(keys, scene.cx);
        scene.pass(POLL);
        assert!(scene.waits(), "{keys} answered the card");
    }
    scene.write("go on then");
    let field = ask_screen(&scene.shell, scene.cx).read_with(scene.cx, |h, _| h.writing.clone().unwrap());
    scene.cx.update(|window, cx| field.focus_handle(cx).focus(window, cx));
    tap("enter", scene.cx);
    scene.pass(POLL);
    let sent = scene.assistant.read_with(scene.cx, |a, _| {
        let mut items = a.talking.as_ref().unwrap().assist.items();
        items.any(|i| matches!(&i.body, Body::Sent { text, .. } if text.contains("go on then")))
    });
    assert!(sent, "Enter sends what was written");
    assert!(scene.waits() && !scene.did(), "Enter in the field answered the card");
}

#[gpui::test]
fn whoever_uses_the_keyboard_can_answer(cx: &mut TestAppContext) {
    let mut scene = Scene::command(COMMAND, cx);
    for _ in 0..80 {
        scene.cx.simulate_keystrokes("tab");
        draw(scene.cx);
        let on_allow = met(scene.cx)
            .iter()
            .any(|e| e.label() == Some("Allow once") && e.focused() == Some(true));
        if on_allow {
            tap("enter", scene.cx);
            scene.idle();
            assert!(scene.did());
            let field = ask_screen(&scene.shell, scene.cx).read_with(scene.cx, |h, _| h.writing.clone().unwrap());
            let writes = scene.cx.update(|window, cx| field.focus_handle(cx).is_focused(window));
            assert!(writes, "the keys go nowhere once the button is gone");
            return;
        }
    }
    panic!("Tab never comes to the button");
}

/// The second half of a double click says so, wherever it lands.
fn click_again(selector: &'static str, cx: &mut VisualTestContext) {
    let position = cx.debug_bounds(selector).expect(selector).center();
    let (button, modifiers, click_count) = (gpui::MouseButton::Left, Modifiers::default(), 2);
    cx.simulate_event(gpui::MouseDownEvent {
        button,
        position,
        modifiers,
        click_count,
        first_mouse: false,
    });
    cx.simulate_event(gpui::MouseUpEvent {
        button,
        position,
        modifiers,
        click_count,
    });
    draw(cx);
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
    scene.press("card-allow");
    click_again("card-allow", scene.cx);
    assert_eq!(scene.cards(), [CardState::Allowed, CardState::Open]);
    scene.press("card-allow");
    assert_eq!(scene.cards(), [CardState::Allowed; 2]);
}

#[gpui::test]
fn a_card_that_the_assistant_takes_back_can_not_be_answered_any_more(cx: &mut TestAppContext) {
    let mut scene = Scene::asks("takes back its question", |to| runs(COMMAND, to), cx);
    scene.until(|a| a.open_card().is_some());
    let allow = scene.cx.debug_bounds("card-allow").unwrap().center();
    let id = scene.assistant.read_with(scene.cx, |a, _| a.open_card().unwrap().id);
    scene.idle();
    assert_eq!(scene.cards(), [CardState::Closed]);
    assert!(!scene.has("card-allow"));
    scene.cx.simulate_click(allow, Modifiers::default());
    scene
        .assistant
        .update(scene.cx, |a, cx| a.change(|assist| assist.allow(id), cx));
    draw(scene.cx);
    assert_eq!(scene.cards(), [CardState::Closed]);
    let heard = scene.heard().join(" ");
    assert!(heard.contains("cancelled"), "{heard}");
}

#[gpui::test]
fn each_of_the_wider_ways_is_passed_on_as_the_one_it_is(cx: &mut TestAppContext) {
    let mut scene = Scene::command(COMMAND, cx);
    assert!(names(&met(scene.cx), Role::Button).contains(&"Always".to_owned()));
    scene.press("card-always");
    scene.idle();
    assert_eq!(scene.cards(), [CardState::AllowedAlways]);
    let heard = scene.heard().join(" ");
    assert!(heard.contains("\"always\""), "{heard}");
}

#[gpui::test]
fn several_wider_ways_wait_in_a_menu(cx: &mut TestAppContext) {
    let mut scene = Scene::asks("has wider ways", |to| runs(COMMAND, to), cx);
    scene.until(|a| a.open_card().is_some());
    assert!(names(&met(scene.cx), Role::Button).contains(&"Always allow…".to_owned()));
    scene.press("card-always");
    assert!(scene.waits(), "to open the menu is no answer");
    let all = met(scene.cx);
    let way = all
        .iter()
        .find(|e| e.label() == Some("All like it"))
        .expect("the second way");
    scene.cx.simulate_click(way.bounds().center(), Modifiers::default());
    scene.until(|a| a.open_card().is_none());
    assert_eq!(scene.cards(), [CardState::AllowedAlways]);
    let heard = |scene: &mut Scene| scene.heard().join(" ");
    let start = Instant::now();
    while !heard(&mut scene).contains("similar") {
        assert!(start.elapsed() < LONGEST, "{}", heard(&mut scene));
        scene.pass(POLL);
        sleep(Duration::from_millis(5));
    }
}

#[gpui::test]
fn without_a_yes_for_this_once_none_is_offered(cx: &mut TestAppContext) {
    let mut scene = Scene::asks("only always", |to| runs(COMMAND, to), cx);
    scene.until(|a| a.open_card().is_some());
    assert!(!scene.has("card-allow"));
    assert!(scene.has("card-always") && scene.has("card-no"));
}

// The fake assistant offers “Always” for each step.
#[gpui::test]
fn a_critical_card_has_no_lasting_yes(cx: &mut TestAppContext) {
    let mut scene = Scene::command("rm -r RAN", cx);
    assert!(!scene.has("card-always"));
    let id = scene.assistant.read_with(scene.cx, |a, _| a.open_card().unwrap().id);
    scene
        .assistant
        .update(scene.cx, |a, cx| a.change(|assist| assist.allow_always(id, 0), cx));
    assert!(scene.waits());
    scene.press("card-allow");
    scene.idle();
    assert!(scene.did(), "it can be allowed once");
}

#[gpui::test]
fn each_card_says_what_it_is_about_also_to_a_screen_reader(cx: &mut TestAppContext) {
    let scene = Scene::picture("before", cx);
    let first = asked(&scene.shell, scene.cx)[0].clone();
    for (picture, says) in [
        ("talk", "Marlo asks to run a command"),
        ("file", "Marlo asks to change a file"),
        ("told", "Marlo asks to use a tool"),
        (
            "secret",
            "Marlo asks to read a file with keys or passwords. This reads ~/.config/marlo/.env, which can hold \
             passwords or keys.",
        ),
        (
            "critical",
            "Marlo asks to run a command. This restarts or turns off the computer. What is not saved is lost.",
        ),
    ] {
        scene.assistant.update(scene.cx, |a, cx| {
            a.clear(cx);
            a.made_up(picture, &first, cx);
        });
        draw(scene.cx);
        let all = met(scene.cx);
        assert!(names(&all, Role::Group).iter().any(|n| n == says), "{picture}");
        let status = announced(&all).join(" ");
        assert!(
            status.contains(says.trim_end_matches('.')),
            "{picture} is not read out: {status}"
        );
    }
}

#[gpui::test]
fn the_talk_goes_on_while_another_screen_is_looked_at(cx: &mut TestAppContext) {
    let mut scene = Scene::command(COMMAND, cx);
    scene
        .cx
        .update(|_, cx| navigate(Tab::Logs, View::Main, Link::default(), cx));
    wait(scene.cx);
    scene
        .cx
        .update(|_, cx| navigate(Tab::Ask, View::Main, Link::default(), cx));
    draw(scene.cx);
    assert!(scene.waits());
    assert_eq!(asked(&scene.shell, scene.cx).len(), 1, "the question it is about");
    scene.press("card-allow");
    scene.idle();
    assert!(scene.did());
}

#[gpui::test]
fn stop_gives_back_what_was_not_sent(cx: &mut TestAppContext) {
    let mut scene = Scene::command(COMMAND, cx);
    scene.write("Look at the cable too");
    click("ask-say", scene.cx);
    assert_eq!(scene.written(), "", "it waits to be sent");
    click("ask-stop", scene.cx);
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
        hosting: Err(crate::data::agent::Missing::Newer("2")),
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
    click("ask-report", scene.cx);
    assert!(copied(scene.cx).contains("no sound"));

    scene.assistant.update(scene.cx, |a, cx| {
        a.find = || made_up::choices().into_iter().chain([only_in_a_terminal()]).collect();
        a.look(cx);
    });
    settle(scene.cx);
    click("ask-continue", scene.cx);
    scene.assistant.update(scene.cx, |a, cx| a.choose("Goose", cx));
    settle(scene.cx);
    assert!(scene.cx.debug_bounds("ask-send-first").is_none());
    click("ask-copy-first", scene.cx);
    let whole = scene
        .assistant
        .read_with(scene.cx, |a, _| a.offer.as_ref().unwrap().whole());
    assert_eq!(copied(scene.cx), whole);
}

#[gpui::test]
fn an_answer_is_copied_as_it_was_written_and_only_once_it_is_all_there(cx: &mut TestAppContext) {
    let mut scene = Scene::picture("writing", cx);
    assert!(!scene.has("ask-copy-answer"), "more of it comes");
    let first = asked(&scene.shell, scene.cx)[0].clone();
    scene.assistant.update(scene.cx, |a, cx| {
        a.clear(cx);
        a.made_up("formatted", &first, cx);
    });
    settle(scene.cx);
    scene.press("ask-copy-answer");
    let copied = scene.cx.read_from_clipboard().and_then(|c| c.text()).unwrap();
    assert!(copied.ends_with(made_up::ANSWER.trim()), "{copied}");
}

#[gpui::test]
fn who_reads_above_is_not_taken_to_the_end_but_finds_the_way_there(cx: &mut TestAppContext) {
    let mut scene = Scene::picture("book", cx);
    assert!(!scene.has("ask-newest"), "it is at the end");
    let over = gpui::point(px(640.), px(400.));
    scene.cx.simulate_mouse_move(over, None, Default::default());
    scene.cx.simulate_event(gpui::ScrollWheelEvent {
        position: over,
        delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(3000.))),
        ..Default::default()
    });
    settle(scene.cx);
    assert!(scene.has("ask-newest"));
    scene.press("ask-newest");
    settle(scene.cx);
    assert!(!scene.has("ask-newest"));
}

#[gpui::test]
fn what_sysman_says_is_selected_as_one_and_what_can_be_clicked_still_opens(cx: &mut TestAppContext) {
    let scene = Scene::new(TELLS, cx);
    let cx = scene.cx;
    cx.simulate_resize(size(px(1280.), px(1600.)));
    draw(cx);
    let all = crate::ui::widgets::met(cx);
    let of = |text: &str| {
        all.iter()
            .find(|e| e.value().is_some_and(|v| v.contains(text)))
            .map(|e| e.bounds())
    };
    let question = of("there is no sound").unwrap();
    let tries = of("Restart").unwrap();
    let drag = |from: gpui::Bounds<gpui::Pixels>, to: gpui::Bounds<gpui::Pixels>, cx: &mut VisualTestContext| {
        let (left, none) = (gpui::MouseButton::Left, Modifiers::default());
        let end = to.bottom_right() - gpui::point(px(2.), px(4.));
        cx.simulate_mouse_down(from.origin + gpui::point(px(1.), px(6.)), left, none);
        draw(cx);
        cx.simulate_mouse_move(end, left, none);
        draw(cx);
        cx.simulate_mouse_up(end, left, none);
        draw(cx);
        cx.update(gpui_base::TextSelection::selected_text)
    };
    let selected = drag(question, tries, cx);
    let places = [
        "no sound",
        "failed: it ended",
        "It has been so",
        "could not load",
        "Restart pipewire",
    ];
    let places = places.map(|part| {
        let at = selected.find(part);
        at.unwrap_or_else(|| panic!("{part} is not in {selected:?}"))
    });
    assert!(places.is_sorted(), "as it is read: {selected:?}");

    let log = of("could not load").unwrap();
    assert_eq!(drag(log, log, cx).trim(), "could not load the settings file");
    let in_ask = |cx: &mut VisualTestContext| {
        draw(cx);
        cx.debug_bounds("ask-pop-out").is_some()
    };
    assert!(in_ask(cx), "it was not a click");
    cx.simulate_click(log.center(), Modifiers::default());
    assert!(!in_ask(cx), "the log opens");
}
