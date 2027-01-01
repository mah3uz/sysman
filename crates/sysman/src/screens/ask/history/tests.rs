use std::fs;

use gpui::{Modifiers, MouseButton, TestAppContext, VisualTestContext};
use gpui_component::WindowExt;
use jiff::civil::date;

use super::*;
use crate::data::asks::{Ask, INSTEAD, Part, Talk};
use crate::request::{About, Request};
use crate::running::Message;
use crate::screens::ask::AskScreen;
use crate::ui::context::Link;
use crate::ui::requests::carry_out;
use crate::ui::shell::{Tab, navigate, settle, test_window};
use crate::ui::views::View;
use crate::ui::widgets::{met, nameless, press};
use crate::ui::windows::{self, Which};

const FAN: &str = "Why is the fan so loud?";
const SOUND: &str = "There is no sound";
const DISK: &str = "My external disk does not show up";
const MINUTE: u64 = 60_000_000;

fn folder() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    INSTEAD.set(dir.path().join("asks"));
    dir
}

fn kept(said: &str, answer: &str, at_us: u64) -> String {
    let mut talk = Talk::new(at_us);
    talk.asks.push(Ask {
        said: said.into(),
        at_us,
        parts: vec![Part {
            title: "Why".into(),
            lines: vec![answer.into()],
        }],
        ..Ask::default()
    });
    assert_eq!(asks::save(&talk), Ok(asks::Saved::Kept));
    talk.id().to_owned()
}

/// The newest first.
fn three() -> [String; 3] {
    let now = now_us();
    [
        kept(FAN, "A program keeps the processor busy", now - MINUTE),
        kept(SOUND, "pipewire.service ended", now - 2 * MINUTE),
        kept(DISK, "Old packages take 12 GB", now - 3 * MINUTE),
    ]
}

fn titles() -> Vec<String> {
    asks::list().unwrap().talks.into_iter().map(|t| t.title).collect()
}

fn ask(cx: &mut TestAppContext) -> (Entity<AskScreen>, &mut VisualTestContext) {
    let (shell, cx) = test_window(cx);
    cx.update(|_, cx| navigate(Tab::Ask, View::Main, Link::default(), cx));
    settle(cx);
    let screen = shell.read_with(cx, |shell, _| shell.screen::<AskScreen>()).unwrap();
    (screen, cx)
}

/// The titles, without how they stand and when.
fn listed_now(cx: &mut VisualTestContext) -> Vec<String> {
    let all = met(cx);
    let mut lines: Vec<_> = all.iter().filter(|e| e.role() == Some(Role::ListBoxOption)).collect();
    lines.sort_by_key(|e| u32::from(e.bounds().top()));
    let title = |label: &str| label.rsplitn(3, ", ").last().unwrap_or_default().to_owned();
    lines.into_iter().filter_map(|e| e.label().map(title)).collect()
}

fn is_of(label: Option<&str>, name: &str) -> bool {
    let rest = label.and_then(|label| label.strip_prefix(name));
    rest.is_some_and(|rest| rest.is_empty() || rest.starts_with(", "))
}

#[track_caller]
fn at(name: &str, cx: &mut VisualTestContext) -> gpui::Point<gpui::Pixels> {
    let all = met(cx);
    let found = all.iter().find(|e| is_of(e.label(), name));
    let names: Vec<_> = all.iter().filter_map(|e| e.label()).collect();
    found
        .unwrap_or_else(|| panic!("no {name:?} in {names:?}"))
        .bounds()
        .center()
}

fn click(name: &str, cx: &mut VisualTestContext) {
    let at = at(name, cx);
    cx.simulate_click(at, Modifiers::default());
    settle(cx);
}

fn has(name: &str, cx: &mut VisualTestContext) -> bool {
    met(cx).iter().any(|e| is_of(e.label(), name))
}

fn right_click(name: &str, cx: &mut VisualTestContext) {
    let at = at(name, cx);
    cx.simulate_mouse_down(at, MouseButton::Right, Modifiers::default());
    cx.simulate_mouse_up(at, MouseButton::Right, Modifiers::default());
    settle(cx);
}

fn keys_on_the_list(screen: &Entity<AskScreen>, cx: &mut VisualTestContext) {
    screen.update_in(cx, |screen, window, cx| {
        let keys = screen.history.read(cx).keys.clone();
        keys.focus(window, cx);
    });
    settle(cx);
}

fn hit(key: &str, cx: &mut VisualTestContext) {
    press(key, cx);
    settle(cx);
}

fn shown(screen: &Entity<AskScreen>, cx: &mut VisualTestContext) -> Option<String> {
    screen.read_with(cx, |screen, cx| screen.assistant.read(cx).shown().map(str::to_owned))
}

fn search(screen: &Entity<AskScreen>, words: &str, cx: &mut VisualTestContext) {
    screen.update_in(cx, |screen, window, cx| {
        let input = screen.history.read(cx).input.clone().unwrap();
        input.update(cx, |s, cx| s.focus(window, cx));
    });
    cx.simulate_input(words);
}

fn head(us: i64) -> Head {
    Head {
        id: us.to_string(),
        title: String::new(),
        started_us: us as u64,
        last_us: us as u64,
        asks: 1,
        pinned: false,
        assistant: None,
        stand: Stand::Answered,
    }
}

fn under(last_us: &[i64], today: Date, tz: &TimeZone) -> Vec<&'static str> {
    let heads: Vec<Head> = last_us.iter().map(|us| head(*us)).collect();
    let days = lines(&heads, None, today, tz).into_iter();
    days.filter_map(|l| match l {
        Line::Group(day) => Some(day),
        Line::Talk(_) => None,
    })
    .collect()
}

// "Yesterday" is a day of the calendar: two minutes ago can be one, and 25 hours ago too where the clock was changed.
#[test]
fn a_conversation_is_under_the_day_it_was_on_here() {
    let tz = TimeZone::posix("CET-1CEST,M3.5.0,M10.5.0/3").unwrap();
    let us = |day: Date, hour, minute| {
        let at = day.at(hour, minute, 0, 0).to_zoned(tz.clone()).unwrap();
        at.timestamp().as_microsecond()
    };
    let changed = date(2026, 10, 25);
    let next = date(2026, 10, 26);
    assert_eq!(under(&[us(changed, 23, 59)], next, &tz), ["Yesterday"]);
    let first = us(changed, 0, 1);
    assert!(us(next, 0, 30) - first > 25 * 3_600_000_000);
    assert_eq!(under(&[us(next, 0, 0), first], next, &tz), ["Today", "Yesterday"]);
    let week = [us(date(2026, 10, 24), 23, 59), us(date(2026, 10, 19), 0, 0)];
    assert_eq!(under(&week, next, &tz), ["Previous 7 days"]);
    assert_eq!(under(&[us(date(2026, 10, 18), 23, 59)], next, &tz), ["Older"]);
    let spring = date(2026, 3, 29);
    assert_eq!(under(&[us(spring, 0, 0)], date(2026, 3, 30), &tz), ["Yesterday"]);
    assert_eq!(
        under(&[us(date(2027, 1, 1), 9, 0)], next, &tz),
        ["Today"],
        "a clock that was wrong"
    );
}

// Under "Yesterday" the hour is enough, but a pinned one has no group that says its day.
#[test]
fn a_time_says_the_day_that_its_group_does_not_say() {
    let tz = TimeZone::UTC;
    let today = date(2027, 1, 1);
    let when = |ago: i64, pinned| {
        let at = today
            .at(9, 5, 0, 0)
            .to_zoned(tz.clone())
            .unwrap()
            .timestamp()
            .as_microsecond();
        let last = at - ago * 86_400_000_000;
        when(&Head { pinned, ..head(last) }, today, &tz)
    };
    assert_eq!([when(0, false), when(0, true)], ["09:05", "09:05"]);
    assert_eq!([when(1, false), when(1, true)], ["09:05", "Thu 09:05"]);
    assert_eq!([when(7, false), when(8, false)], ["Fri 09:05", "Dec 24"]);
}

#[gpui::test]
fn a_pinned_conversation_stays_above_newer_ones_also_after_a_new_start(cx: &mut TestAppContext) {
    let _folder = folder();
    let [_, _, disk] = three();
    let (screen, cx) = ask(cx);
    keys_on_the_list(&screen, cx);
    let pin = ["shift-f10", "down", "down", "enter"];
    hit("end", cx);
    pin.into_iter().for_each(|key| hit(key, cx));
    assert_eq!(listed_now(cx), [DISK, FAN, SOUND]);
    let pinned = |id: &str| asks::list().unwrap().talks.iter().any(|t| t.id == id && t.pinned);
    assert!(pinned(&disk));
    assert!(screen.read_with(cx, |screen, cx| screen.history.read(cx).lines[0] == Line::Group(PINNED)));

    let again = cx.update(|_, cx| cx.new(|cx| History::new(false, cx)));
    settle(cx);
    let first = again.read_with(cx, |history, _| history.talk(1).map(|t| t.title.clone()));
    assert_eq!(first.as_deref(), Some(DISK));

    search(&screen, "disk", cx);
    settle(cx);
    assert_eq!(listed_now(cx), [DISK]);
    hit("escape", cx);

    keys_on_the_list(&screen, cx);
    hit("home", cx);
    pin.into_iter().for_each(|key| hit(key, cx));
    assert!(!pinned(&disk));
    assert_eq!(listed_now(cx), [FAN, SOUND, DISK]);
}

#[gpui::test]
fn a_long_title_has_room_for_two_lines_and_a_short_one_takes_one(cx: &mut TestAppContext) {
    let _folder = folder();
    let long = "There is no sound from my headset since the update, only from the speakers";
    let now = now_us();
    kept(&long.repeat(2), "", now);
    kept(long, "", now - MINUTE);
    kept(FAN, "", now - 2 * MINUTE);
    let (_, cx) = ask(cx);
    let all = met(cx);
    let mut lines: Vec<_> = all.iter().filter(|e| e.role() == Some(Role::ListBoxOption)).collect();
    lines.sort_by_key(|e| u32::from(e.bounds().top()));
    let heights: Vec<_> = lines.iter().map(|e| e.bounds().size.height).collect();
    assert_eq!(heights[0], heights[1]);
    assert!(heights[1] > heights[2], "{heights:?}");
}

#[gpui::test]
fn an_empty_list_says_what_to_ask(cx: &mut TestAppContext) {
    let _folder = folder();
    let (screen, cx) = ask(cx);
    let told = screen.read_with(cx, |screen, cx| screen.history.read(cx).instead());
    assert!(told.unwrap().contains("why is it slow"));
}

#[gpui::test]
fn a_title_opens_its_conversation_and_the_next_words_go_to_the_question(cx: &mut TestAppContext) {
    let _folder = folder();
    let [_, sound, _] = three();
    let (screen, cx) = ask(cx);
    assert_eq!(listed_now(cx), [FAN, SOUND, DISK]);
    click(SOUND, cx);
    assert_eq!(shown(&screen, cx), Some(sound));
    cx.simulate_input("still");
    settle(cx);
    let typed = screen.read_with(cx, |screen, cx| screen.assistant.read(cx).talk.question.clone());
    assert_eq!(typed, "still");
    click("New question", cx);
    assert_eq!(shown(&screen, cx), None);
    let lines = met(cx);
    assert_eq!(nameless(&lines), Vec::<String>::new());
}

#[gpui::test]
fn the_keys_alone_reach_open_rename_and_menu(cx: &mut TestAppContext) {
    let _folder = folder();
    let [_, sound, _] = three();
    let (screen, cx) = ask(cx);
    keys_on_the_list(&screen, cx);
    hit("down", cx);
    hit("enter", cx);
    assert_eq!(shown(&screen, cx), Some(sound));

    keys_on_the_list(&screen, cx);
    hit("f2", cx);
    cx.simulate_input("The headset");
    hit("enter", cx);
    assert_eq!(titles(), [FAN, "The headset", DISK]);
    assert_eq!(listed_now(cx), [FAN, "The headset", DISK]);

    hit("shift-f10", cx);
    assert!(["Rename", "Pin to top", "Delete"].into_iter().all(|name| has(name, cx)));
    hit("down", cx);
    hit("enter", cx);
    cx.simulate_input("The speakers");
    hit("enter", cx);
    assert_eq!(titles(), [FAN, "The speakers", DISK]);

    hit("f2", cx);
    cx.simulate_input("Something else");
    hit("escape", cx);
    assert_eq!(titles(), [FAN, "The speakers", DISK], "Escape keeps what was there");

    hit("f2", cx);
    hit("backspace", cx);
    hit("enter", cx);
    assert_eq!(
        titles(),
        [FAN, SOUND, DISK],
        "without a title it is the first question again"
    );
}

#[gpui::test]
fn the_button_under_the_pointer_opens_the_same_menu_as_a_right_click(cx: &mut TestAppContext) {
    let _folder = folder();
    three();
    let (_, cx) = ask(cx);
    assert!(!has(MENU, cx), "at rest a line has no button");
    let line = at(SOUND, cx);
    cx.simulate_mouse_move(line, None, Modifiers::default());
    settle(cx);
    click(MENU, cx);
    assert!(has("Rename", cx) && has("Delete", cx));
    hit("escape", cx);
    assert!(!has("Rename", cx));
    right_click(DISK, cx);
    assert!(has("Rename", cx) && has("Delete", cx));
}

#[gpui::test]
fn a_conversation_is_copied_whole_from_what_is_kept_also_one_that_is_not_shown(cx: &mut TestAppContext) {
    let _folder = folder();
    three();
    let (screen, cx) = ask(cx);
    assert_eq!(shown(&screen, cx), None);
    right_click(DISK, cx);
    click("Copy conversation", cx);
    let copied = cx.read_from_clipboard().and_then(|c| c.text()).unwrap();
    assert!(copied.starts_with("# ") && copied.contains("\n**You**, "), "{copied}");
    assert!(copied.contains(DISK), "{copied}");
    assert_eq!(shown(&screen, cx), None, "it need not be opened for it");
}

#[gpui::test]
fn nothing_is_deleted_before_the_user_agrees(cx: &mut TestAppContext) {
    let _folder = folder();
    let [fan, ..] = three();
    let (screen, cx) = ask(cx);
    click(FAN, cx);
    keys_on_the_list(&screen, cx);
    hit("delete", cx);
    assert!(cx.update(WindowExt::has_active_dialog));
    assert_eq!(titles().len(), 3);
    hit("escape", cx);
    assert!(!cx.update(WindowExt::has_active_dialog));
    assert_eq!((titles().len(), shown(&screen, cx)), (3, Some(fan)));

    keys_on_the_list(&screen, cx);
    hit("delete", cx);
    click("Delete", cx);
    assert_eq!(titles(), [SOUND, DISK]);
    assert_eq!(listed_now(cx), [SOUND, DISK]);
    assert_eq!(shown(&screen, cx), None);
}

#[gpui::test]
fn a_search_looks_in_the_answers_too_and_escape_brings_all_back(cx: &mut TestAppContext) {
    let _folder = folder();
    three();
    let (screen, cx) = ask(cx);
    search(&screen, "PIPEWIRE", cx);
    assert_eq!(listed_now(cx).len(), 3, "not with every letter");
    settle(cx);
    assert_eq!(listed_now(cx), [SOUND]);
    cx.simulate_input(" zebra");
    settle(cx);
    assert!(has(NOT_FOUND, cx));
    hit("escape", cx);
    assert_eq!(listed_now(cx), [FAN, SOUND, DISK]);
}

// On a slow disk an old search would still read, and its answer could come after the one of the new words.
#[gpui::test]
fn more_letters_stop_the_search_before(cx: &mut TestAppContext) {
    let _folder = folder();
    three();
    let (screen, cx) = ask(cx);
    search(&screen, "disk", cx);
    cx.run_until_parked();
    let first = screen.read_with(cx, |screen, cx| {
        let search = screen.history.read(cx).search.as_ref().map(|s| s.cancel.clone());
        search.expect("it waits for more letters")
    });
    assert!(!first.load(Ordering::Relaxed));
    cx.simulate_input(" fan");
    cx.run_until_parked();
    assert!(first.load(Ordering::Relaxed));
}

#[gpui::test]
fn a_file_that_cannot_be_read_is_told_and_the_others_are_listed(cx: &mut TestAppContext) {
    let folder = folder();
    let [fan, ..] = three();
    fs::write(folder.path().join(format!("asks/{fan}.json")), "{").unwrap();
    let (screen, cx) = ask(cx);
    assert_eq!(listed_now(cx), [SOUND, DISK]);
    let told = screen.read_with(cx, |screen, cx| screen.history.read(cx).unread());
    assert_eq!(
        told.as_deref(),
        Some("One conversation can't be read. It is left as it is.")
    );
}

#[gpui::test]
fn of_hundreds_only_what_is_in_sight_is_laid_out(cx: &mut TestAppContext) {
    let _folder = folder();
    let now = now_us();
    for i in 0..300 {
        kept(&format!("Question {i}"), "", now - i * 1_000_000);
    }
    let (screen, cx) = ask(cx);
    let seen = listed_now(cx).len();
    assert!((5..60).contains(&seen), "{seen}");
    keys_on_the_list(&screen, cx);
    hit("end", cx);
    assert!(listed_now(cx).contains(&"Question 299".to_owned()));
}

#[gpui::test]
fn the_small_window_opens_its_own_over_the_talk_and_a_choice_takes_it_away(cx: &mut TestAppContext) {
    let _folder = folder();
    let [_, sound, _] = three();
    let (screen, cx) = ask(cx);
    let open = |screen: &Entity<AskScreen>, cx: &VisualTestContext| {
        screen.read_with(cx, |h, cx| h.sidebar(cx).read(cx).open())
    };
    let request = Request::Ask(About::Nothing);
    let which = cx.cx.update(|cx| carry_out(Message { request, token: None }, cx));
    assert_eq!(which, Which::Ask);
    settle(cx);
    let (of_small, handle) = cx.read(|cx| (windows::screen(which, cx).unwrap(), windows::handle(which, cx).unwrap()));
    let mut small = VisualTestContext::from_window(handle, cx);
    assert!(!open(&of_small, &small));
    click("Show sidebar", &mut small);
    assert!(open(&of_small, &small) && open(&screen, cx));
    std::thread::sleep(Duration::from_millis(160));
    click(SOUND, &mut small);
    assert!(!open(&of_small, &small), "it would hide what was opened");
    assert!(open(&screen, cx));
    assert_eq!(shown(&screen, cx), Some(sound.clone()), "both show the same");

    small.update(|_, cx| {
        of_small
            .read(cx)
            .assistant
            .clone()
            .update(cx, |a, cx| a.rename(&sound, "Headset", cx))
    });
    settle(cx);
    assert_eq!(listed_now(cx), [FAN, "Headset", DISK]);
}

#[gpui::test]
fn what_was_deleted_in_the_settings_leaves_the_open_list(cx: &mut TestAppContext) {
    let _dir = folder();
    three();
    let (_, cx) = ask(cx);
    assert_eq!(listed_now(cx).len(), 3);
    drop(cx.update(|_, cx| crate::screens::ask::remove_conversations(cx)));
    settle(cx);
    assert_eq!(listed_now(cx), [""; 0]);
}

#[test]
fn who_deletes_a_conversation_is_told_what_of_it_stays() {
    for works in [true, false] {
        let explain = delete_question("no sound", works).explain;
        assert!(explain.contains("Your cases stay"), "{explain}");
    }
}
