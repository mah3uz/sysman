use std::fs;

use gpui::{Modifiers, px, size};
use gpui_component::WindowExt;

use super::super::guard::REST;
use super::with_assistant::{COMMAND, LONGEST, Scene, draw, tap};
use super::*;
use crate::screens::help;
use crate::ui::ask_window::LEAST;

fn small(cx: &mut VisualTestContext) -> VisualTestContext {
    let mut small = arrives(Request::Ask(About::Nothing), cx);
    draw(&mut small);
    small
}

fn press(selector: &'static str, cx: &mut VisualTestContext) {
    let at = cx.debug_bounds(selector).expect(selector).center();
    cx.simulate_click(at, Modifiers::default());
    draw(cx);
}

fn leave(small: &mut VisualTestContext) {
    let at = small.debug_bounds("ask-close").unwrap().center();
    small.simulate_click(at, Modifiers::default());
}

fn typed(which: Which, cx: &VisualTestContext) -> String {
    cx.read(|cx| {
        let help = windows::help(which, cx).expect("it shows the talk");
        let help = help.read(cx);
        let writing = help.writing.as_ref().map(|w| w.read(cx).value());
        let input = help.input.as_ref().map(|i| i.read(cx).value());
        writing.or(input).unwrap_or_default().to_string()
    })
}

fn wheel(selector: &'static str, cx: &mut VisualTestContext) {
    let position = cx.debug_bounds(selector).expect(selector).center();
    cx.simulate_event(gpui::ScrollWheelEvent {
        position,
        delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(-9000.))),
        ..Default::default()
    });
    draw(cx);
}

/// As the desktop does it: whether the window went.
fn close(cx: &mut VisualTestContext) -> bool {
    let closes = cx.simulate_close();
    if closes {
        cx.update(|window, _| window.remove_window());
        cx.run_until_parked();
    }
    closes
}

/// Unlike `tap`, for a key that may close the window.
fn hit(key: &str, cx: &mut VisualTestContext) {
    let keystroke = gpui::Keystroke::parse(key).unwrap();
    let handle = cx.update(|window, _| window.window_handle());
    let down = keystroke.clone();
    handle
        .update(&mut cx.cx, |_, window, cx| window.dispatch_keystroke(down, cx))
        .ok();
    cx.run_until_parked();
    let up = gpui::PlatformInput::KeyUp(gpui::KeyUpEvent { keystroke });
    handle
        .update(&mut cx.cx, |_, window, cx| window.dispatch_event(up, cx))
        .ok();
    cx.run_until_parked();
}

fn has_dialog(cx: &mut VisualTestContext) -> bool {
    cx.update(WindowExt::has_active_dialog)
}

// Whoever asks in one window and looks at the other must not find an older question there, or an empty field.
#[gpui::test]
fn both_windows_show_the_same_question_answer_and_draft(cx: &mut TestAppContext) {
    ask_about(&[SOUND]);
    let (_, cx) = test_window(cx);
    open(Link::default(), cx);
    let mut small = small(cx);
    small.simulate_input("there is no sound");
    draw(cx);
    assert_eq!(typed(Which::Main, cx), "there is no sound");
    cx.simulate_keystrokes("ctrl-f end");
    cx.simulate_input(" at all");
    draw(&mut small);
    assert_eq!(typed(Which::Ask, cx), "there is no sound at all");
    tap("enter", &mut small);
    wait(cx);
    draw(cx);
    draw(&mut small);
    for (which, cx) in [(Which::Main, &mut *cx), (Which::Ask, &mut small)] {
        assert_eq!(
            typed(which, cx),
            "",
            "{which:?}: what was asked still stands in the field"
        );
        let answered = met(cx).iter().any(|e| e.label() == Some("Check again"));
        assert!(answered, "{which:?} shows no answer");
        let help = cx.read(|cx| windows::help(which, cx).unwrap());
        let told = help.read_with(cx, |help, cx| help.spoken(cx));
        assert!(
            told.as_ref().is_some_and(|t| t.contains("PipeWire")),
            "{which:?} tells {told:?}"
        );
    }
}

#[gpui::test]
fn what_is_written_to_the_assistant_is_one_text_and_is_sent_once(cx: &mut TestAppContext) {
    let mut scene = Scene::command(COMMAND, cx);
    let mut small = small(scene.cx);
    scene.write("Look at the cable");
    draw(&mut small);
    assert_eq!(typed(Which::Ask, &small), "Look at the cable");
    small.simulate_input(" too");
    draw(scene.cx);
    assert_eq!(
        scene.written(),
        "Look at the cable too",
        "the cursor was not at its end"
    );
    press("help-say", &mut small);
    draw(scene.cx);
    assert_eq!(scene.written(), "", "it could be sent a second time");
}

// A yes means what the user read. What was read in one window was not read by whoever looks at the other.
#[gpui::test]
fn only_the_window_that_showed_the_whole_card_can_allow_it(cx: &mut TestAppContext) {
    let long = format!("{}{COMMAND}", ": a line that does nothing\n".repeat(80));
    let mut scene = Scene::command(&long, cx);
    let mut small = small(scene.cx);
    wheel("card-holds", scene.cx);
    scene.pass(REST * 2);
    draw(&mut small);
    press("card-allow", &mut small);
    assert!(scene.waits(), "the small window never showed its end");
    wheel("card-holds", &mut small);
    press("card-allow", &mut small);
    scene.pass(REST * 2);
    draw(&mut small);
    press("card-allow", &mut small);
    scene.until(|a| a.unfinished().is_none());
    assert_eq!(scene.ran(), "it ran\n");
}

#[gpui::test]
fn a_card_that_is_cut_off_by_a_smaller_window_is_read_again_before_a_yes(cx: &mut TestAppContext) {
    let long = format!("{}{COMMAND}", ": a line that does nothing\n".repeat(8));
    let mut scene = Scene::command(&long, cx);
    let mut small = small(scene.cx);
    small.simulate_resize(size(px(460.), px(900.)));
    draw(&mut small);
    scene.pass(REST * 2);
    small.simulate_resize(LEAST);
    draw(&mut small);
    draw(&mut small);
    scene.pass(REST * 2);
    draw(&mut small);
    press("card-allow", &mut small);
    assert!(
        scene.waits(),
        "its last line was not on the screen when the user said yes"
    );
}

#[gpui::test]
fn a_card_that_was_answered_in_one_window_takes_no_answer_in_the_other(cx: &mut TestAppContext) {
    let mut scene = Scene::command(COMMAND, cx);
    let mut small = small(scene.cx);
    scene.pass(REST * 2);
    draw(&mut small);
    let there = small.debug_bounds("card-allow").expect("it can be allowed").center();
    scene.press("card-allow");
    small.simulate_click(there, Modifiers::default());
    scene.until(|a| a.unfinished().is_none());
    draw(&mut small);
    assert!(small.debug_bounds("card-allow").is_none(), "it still asks");
    assert_eq!(scene.ran(), "it ran\n");
}

#[gpui::test]
fn a_window_that_comes_up_by_itself_takes_no_yes_at_once(cx: &mut TestAppContext) {
    let mut scene = Scene::command(COMMAND, cx);
    let mut small = small(scene.cx);
    scene.pass(REST * 2);
    draw(&mut small);
    arrives_now(Request::Ask(About::Nothing), scene.cx);
    draw(&mut small);
    press("card-allow", &mut small);
    assert!(scene.waits(), "the click was on its way to another window");
    scene.pass(REST * 2);
    draw(&mut small);
    press("card-allow", &mut small);
    assert!(!scene.waits());
}

fn arrives_now(request: Request, cx: &mut VisualTestContext) {
    let message = Message { request, token: None };
    cx.cx.update(|cx| carry_out(message, cx));
    cx.run_until_parked();
}

// A notification or a launcher that opens the wrong window hides what was asked for behind it.
#[gpui::test]
fn each_request_opens_its_window_and_never_a_second_one(cx: &mut TestAppContext) {
    ask_about(&[SOUND]);
    let (_, cx) = test_window(cx);
    let unit = || About::Unit {
        name: "bluetooth.service".to_owned().try_into().unwrap(),
        user: false,
    };
    let event = || About::Event {
        kind: crate::request::EventKind::Crash,
        key: "x".to_owned().try_into().unwrap(),
    };
    let process = || About::Process { pid: 1, start_time: 1 };
    let words = || About::Question(Text::of("no sound").unwrap());
    let asks = [About::Nothing, words(), unit(), process(), event()].map(Request::Ask);
    let opens = [Request::Raise, Request::Open(Screen::Disk), Request::Open(Screen::Logs)];
    for (which, requests) in [(Which::Ask, &asks[..]), (Which::Main, &opens[..])] {
        for request in requests {
            let message = Message {
                request: request.clone(),
                token: None,
            };
            assert_eq!(cx.cx.update(|cx| carry_out(message, cx)), which, "{request:?}");
            wait(cx);
            assert_eq!(cx.windows().len(), 2, "{request:?}");
        }
    }
    assert!(close(&mut small(cx)));
    window(Which::Main, cx)
        .unwrap()
        .update(|window, _| window.remove_window());
}

#[gpui::test]
fn the_main_window_opens_beside_the_small_one_when_it_was_closed(cx: &mut TestAppContext) {
    ask_about(&[SOUND]);
    let (shell, cx) = test_window(cx);
    let gone = shell.downgrade();
    drop(shell);
    let mut small = small(cx);
    small.simulate_input("half a que");
    assert!(close(cx), "nothing is lost");
    draw(&mut small);
    assert!(window(Which::Main, &small).is_none() && gone.upgrade().is_none());
    arrives(Request::Open(Screen::Disk), &mut small);
    let shell = small.read(|cx| crate::ui::shell::current(cx).unwrap());
    assert!(shell.read_with(&small, |s, _| s.screen::<crate::screens::disk::Disk>().is_some()));
    assert_eq!(typed(Which::Ask, &small), "half a que");
}

// The small window has no other screens: a link that does nothing there looks broken.
#[gpui::test]
fn a_link_in_an_answer_leads_to_the_main_window_open_or_not(cx: &mut TestAppContext) {
    ask_about(&[SOUND]);
    let (_, cx) = test_window(cx);
    let mut small = small(cx);
    for open in [true, false] {
        if !open {
            assert!(close(cx));
        }
        small.update(|window, cx| {
            window.activate_window();
            navigate(Tab::Logs, View::Main, Link::at(1_790_000_000_000_000), cx);
        });
        wait(&mut small);
        let logs = small.read(|cx| {
            let shell = crate::ui::shell::current(cx).expect("the main window is open");
            shell.read(cx).screen::<crate::screens::logs::Logs>().is_some()
        });
        assert!(logs && window(Which::Main, &small).is_some(), "it was open: {open}");
        assert_eq!(small.windows().len(), 2);
    }
}

#[gpui::test]
fn closing_the_small_window_keeps_the_talk_and_the_draft(cx: &mut TestAppContext) {
    let mut scene = Scene::command(COMMAND, cx);
    let mut small = small(scene.cx);
    scene.write("Look at the cable");
    draw(&mut small);
    leave(&mut small);
    assert!(window(Which::Ask, scene.cx).is_none(), "the tab still shows all of it");
    assert!(scene.waits());
    assert_eq!(scene.written(), "Look at the cable");
}

#[gpui::test]
fn a_card_that_would_wait_out_of_sight_is_told_of_before_the_window_closes(cx: &mut TestAppContext) {
    let mut scene = Scene::command(COMMAND, cx);
    let mut small = small(scene.cx);
    scene
        .cx
        .update(|_, cx| navigate(Tab::Logs, View::Main, Link::default(), cx));
    wait(scene.cx);
    for _ in 0..2 {
        press("ask-close", &mut small);
        assert!(has_dialog(&mut small) && window(Which::Ask, scene.cx).is_some());
    }
    hit("escape", &mut small);
    wait(&mut small);
    assert!(!has_dialog(&mut small), "it was asked twice");
    press("ask-close", &mut small);
    hit("enter", &mut small);
    assert!(window(Which::Ask, scene.cx).is_none());
    assert!(scene.waits(), "it ended, though the main window is still open");
}

#[gpui::test]
fn a_request_does_not_take_the_keys_from_an_open_question(cx: &mut TestAppContext) {
    let scene = Scene::command(COMMAND, cx);
    let mut small = small(scene.cx);
    small.update(|window, cx| help::ending("why").ask(|_, _| {}, window, cx));
    draw(&mut small);
    arrives(Request::Ask(About::Nothing), scene.cx);
    assert!(has_dialog(&mut small) && !typing(&mut small));
}

fn runs_in(folder: &std::path::Path) -> usize {
    let all = fs::read_dir("/proc").unwrap().flatten();
    all.filter(|p| fs::read_link(p.path().join("cwd")).is_ok_and(|at| at.starts_with(folder)))
        .count()
}

// Nobody would ever see or stop an assistant that lives on after the last window.
#[gpui::test]
fn the_last_window_asks_once_and_leaves_no_assistant_behind(cx: &mut TestAppContext) {
    let scene = Scene::command(COMMAND, cx);
    let mut small = small(scene.cx);
    assert!(runs_in(&scene.folder) > 0);
    assert!(close(scene.cx), "the small window shows the card");
    small.update(|_, cx| cx.refresh_windows());
    assert!(window(Which::Main, &small).is_none());
    assert!(!close(&mut small), "a card waits and nothing else shows it");
    draw(&mut small);
    assert!(has_dialog(&mut small));
    hit("enter", &mut small);
    assert!(small.windows().is_empty());
    assert!(scene.assistant.read_with(&small, |a, _| a.talking.is_none()));
    let start = std::time::Instant::now();
    while runs_in(&scene.folder) > 0 {
        assert!(start.elapsed() < LONGEST, "the assistant still runs");
        std::thread::sleep(POLL);
    }
    assert_eq!(scene.ran(), "");
}

#[gpui::test]
fn escape_takes_away_what_was_typed_and_only_then_the_window(cx: &mut TestAppContext) {
    ask_about(&[SOUND]);
    let (_, cx) = test_window(cx);
    let mut small = small(cx);
    small.simulate_input("no so");
    hit("escape", &mut small);
    assert_eq!(typed(Which::Ask, &small), "");
    hit("escape", &mut small);
    assert!(window(Which::Ask, cx).is_none());
}

#[gpui::test]
fn pop_out_and_open_in_sysman_lead_from_one_to_the_other(cx: &mut TestAppContext) {
    ask_about(&[SOUND]);
    let (_, cx) = test_window(cx);
    open(question("there is no sound"), cx);
    click("help-pop-out", cx);
    let mut small = window(Which::Ask, cx).expect("it popped out");
    assert!(close(cx));
    draw(&mut small);
    click("ask-open", &mut small);
    assert!(window(Which::Ask, cx).is_none(), "the talk is in sysman now");
    let help = cx.read(|cx| windows::help(Which::Main, cx)).expect("at the talk");
    help.read_with(cx, |help, cx| {
        assert_eq!(help.assistant.read(cx).talk.asked.len(), 1);
    });
}

#[gpui::test]
fn open_in_sysman_ends_no_talk_and_asks_nothing(cx: &mut TestAppContext) {
    let scene = Scene::command(COMMAND, cx);
    scene.cx.cx.update(windows::pop_out);
    let mut small = window(Which::Ask, scene.cx).unwrap();
    draw(&mut small);
    click("ask-open", &mut small);
    assert!(window(Which::Ask, scene.cx).is_none());
    assert!(scene.cx.cx.update(help::at_work).is_some(), "the assistant goes on");
}

#[gpui::test]
fn whoever_opens_it_can_type_at_once(cx: &mut TestAppContext) {
    let mut scene = Scene::command(COMMAND, cx);
    scene.cx.cx.update(windows::pop_out);
    draw(scene.cx);
    let mut small = window(Which::Ask, scene.cx).unwrap();
    small.simulate_input("Look");
    draw(scene.cx);
    assert_eq!(scene.written(), "Look");
}

#[gpui::test]
fn all_that_can_be_pressed_in_the_small_window_has_a_name(cx: &mut TestAppContext) {
    use crate::data::assist::made_up;
    let scene = Scene::picture("before", cx);
    let first = asked(&scene.shell, scene.cx)[0].clone();
    let mut small = small(scene.cx);
    for wanted in [LEAST, size(px(460.), px(640.))] {
        small.simulate_resize(wanted);
        for state in made_up::SCENES {
            scene.assistant.update(scene.cx, |a, cx| {
                a.clear(cx);
                a.made_up(state, &first, cx);
            });
            draw(&mut small);
            assert_eq!(
                nameless(&met(&mut small)),
                Vec::<String>::new(),
                "{state} at {wanted:?}"
            );
            for selector in ["ask-new", "ask-open", "ask-close"] {
                let at = small.debug_bounds(selector).expect(selector);
                assert!(at.right() <= wanted.width, "{selector} is out of the window");
            }
        }
    }
}
