use gpui::{
    AppContext, Entity, Modifiers, Role, ScrollDelta, ScrollWheelEvent, TestAppContext, VisualTestContext, point, px,
};
use gpui_component::WindowExt;
use jiff::tz::TimeZone;
use schema::history::{DeletionState, History, Kept};
use schema::{Meta, Record};
use serde_json::{Value, json};
use sysman_config::{Connections, Retention};

use super::asks::{about as about_asks, ask as ask_to_remove, question as remove_question};
use super::before::ask as ask_to_forget;
use super::cases::{Use, ask as cases_dialog};
use super::eraser::words;
use super::question::Question;
use super::{DAY, Eraser, HOUR, Storage, ask, cut_short, since};
use crate::data::deletion::days_ago;
use crate::data::deletion::tests::{Fake, history, job};
use crate::data::live::{Conn, Event, Live};
use crate::ui::settings::{Host, Tab, Target, open_at};
use crate::ui::shell::{Shell, settle, test_window};
use crate::ui::widgets::range::now_s;
use crate::ui::widgets::{met, nameless};

fn none() -> Value {
    json!({"error": "no such delete"})
}

fn meta(history: Option<History>) -> Event {
    let meta = Meta {
        schema: 3,
        t: 0.,
        time: String::new(),
        config: json!({}),
        modules: Default::default(),
        failed_modules: Default::default(),
        history: history.map(Box::new),
    };
    Event::Record {
        record: Record::Meta(meta),
        points: Vec::new(),
    }
}

fn sample(t: f64) -> Event {
    let sample = json!({"type": "sample", "schema": 3, "t": t, "time": ""});
    Event::Record {
        record: serde_json::from_value(sample).unwrap(),
        points: vec![("/load/avg1".into(), 1.)],
    }
}

fn some_history() -> History {
    let now = now_s();
    let kinds = ["points", "minutes", "quarters", "processes", "connections", "events"];
    history(&kinds.map(|kind| (kind, 5 << 20, Some(now - 90 * DAY))))
}

/// The app with a collector that gives `answer`, connected and with `history`.
fn app<'a>(
    fake: &Fake,
    history: Option<History>,
    cx: &'a mut TestAppContext,
) -> (Entity<Shell>, Entity<Eraser>, &'a mut VisualTestContext) {
    let (shell, cx) = test_window(cx);
    let socket = Some(fake.socket());
    let eraser = cx.update(|_, cx| {
        let live = cx.global::<Host>().live.clone();
        let eraser = cx.new(|cx| Eraser::new(socket, live.clone(), shell.downgrade(), cx));
        cx.global_mut::<Host>().eraser = eraser.clone();
        eraser
    });
    tell(&eraser, vec![meta(history), Event::Conn(Conn::Connected)], cx);
    (shell, eraser, cx)
}

fn live(eraser: &Entity<Eraser>, cx: &VisualTestContext) -> Entity<Live> {
    cx.read(|cx| eraser.read(cx).live.clone())
}

fn tell(eraser: &Entity<Eraser>, events: Vec<Event>, cx: &mut VisualTestContext) {
    live(eraser, cx).update(cx, |live, cx| {
        events.into_iter().for_each(|event| live.apply(event));
        cx.notify();
    });
    settle(cx);
}

fn open(eraser: &Entity<Eraser>, span: Option<(i64, i64)>, cx: &mut VisualTestContext) -> Entity<Question> {
    let eraser = eraser.clone();
    let question = cx.update(|window, cx| ask(eraser, span, window, cx));
    settle(cx);
    question
}

fn labels(cx: &mut VisualTestContext) -> Vec<String> {
    met(cx).iter().filter_map(|e| e.label().map(str::to_owned)).collect()
}

fn click(label: &str, cx: &mut VisualTestContext) {
    let all = met(cx);
    let mut found: Vec<_> = all.iter().filter(|e| e.label() == Some(label)).collect();
    // a screen behind the dialog can have the name of a kind
    found.sort_by_key(|e| e.role() == Some(Role::CheckBox));
    let found = found.pop();
    let at = found.unwrap_or_else(|| panic!("no {label}: {:?}", labels(cx))).bounds();
    cx.simulate_click(at.center(), Modifiers::default());
    settle(cx);
}

fn delete_button(cx: &mut VisualTestContext) -> Option<String> {
    labels(cx)
        .into_iter()
        .find(|l| l.starts_with("Delete ") && l != "Delete recorded history" && !l.ends_with('…'))
}

#[gpui::test]
fn nothing_goes_before_the_button_and_enter_is_not_a_yes(cx: &mut TestAppContext) {
    // Enter is what a hand does to a dialog in its way, and this one cannot be undone
    let fake = Fake::new(none());
    let (_, eraser, cx) = app(&fake, Some(some_history()), cx);
    open(&eraser, None, cx);
    cx.simulate_keystrokes("enter");
    settle(cx);
    click("Everything", cx);
    cx.simulate_keystrokes("enter enter");
    settle(cx);
    assert_eq!(fake.deletes(), [json!(null); 0]);
    assert_eq!(nameless(&met(cx)), [""; 0]);

    fake.answers(json!(job(4, DeletionState::Deleting)));
    let delete = delete_button(cx).expect("a button that says what it does");
    click(&delete, cx);
    assert_eq!(fake.deletes(), [json!({"cmd": "delete"})]);
    assert_eq!(delete_button(cx), None, "a second press must not send a second delete");
    assert!(eraser.read_with(cx, |eraser, _| eraser.running()));
}

#[gpui::test]
fn escape_and_cancel_leave_everything(cx: &mut TestAppContext) {
    let fake = Fake::new(none());
    let (_, eraser, cx) = app(&fake, Some(some_history()), cx);
    for leave in ["escape", "cancel"] {
        open(&eraser, None, cx);
        assert!(delete_button(cx).is_some());
        match leave {
            "escape" => cx.simulate_keystrokes("escape"),
            _ => click("Cancel", cx),
        }
        settle(cx);
        assert_eq!(delete_button(cx), None, "{leave} closes it");
    }
    assert_eq!(fake.deletes(), [json!(null); 0]);
}

#[gpui::test]
fn older_than_sends_the_midnight_that_was_shown(cx: &mut TestAppContext) {
    let fake = Fake::new(none());
    let (_, eraser, cx) = app(&fake, Some(some_history()), cx);
    open(&eraser, None, cx);
    let to = days_ago(30, now_s(), &TimeZone::system()).unwrap();
    fake.answers(json!({"error": "delete 2 is still running"}));
    let delete = delete_button(cx).unwrap();
    click(&delete, cx);
    assert_eq!(fake.deletes(), [json!({"cmd": "delete", "to": to})]);
}

#[gpui::test]
fn a_range_is_sent_as_it_came_and_without_the_kinds_not_ticked(cx: &mut TestAppContext) {
    let fake = Fake::new(none());
    let (_, eraser, cx) = app(&fake, Some(some_history()), cx);
    let from = days_ago(3, now_s(), &TimeZone::system()).unwrap() - 1000;
    open(&eraser, Some((from, from + 5000)), cx);
    click("Crash log", cx);
    click("Connections", cx);
    let delete = delete_button(cx).unwrap();
    click(&delete, cx);
    let kinds = ["points", "minutes", "quarters", "processes", "events"];
    assert_eq!(
        fake.deletes(),
        [json!({"cmd": "delete", "kinds": kinds, "from": from, "to": from + 5000})],
        "over a midnight and to the second"
    );
}

#[gpui::test]
fn without_a_kind_or_a_time_there_is_nothing_to_press(cx: &mut TestAppContext) {
    let fake = Fake::new(none());
    let (_, eraser, cx) = app(&fake, Some(some_history()), cx);
    open(&eraser, None, cx);
    click("From … to …", cx);
    click("Delete", cx);
    click("Everything", cx);
    for kind in crate::data::deletion::all_kinds() {
        click(super::name(kind), cx);
    }
    click("Delete", cx);
    assert_eq!(fake.deletes(), [json!(null); 0], "no kind is not every kind");
}

#[gpui::test]
fn a_refusal_is_a_sentence_and_the_choice_stays(cx: &mut TestAppContext) {
    let fake = Fake::new(none());
    let (_, eraser, cx) = app(&fake, Some(some_history()), cx);
    let question = open(&eraser, None, cx);
    fake.answers(json!({"error": "the history is busy just now; nothing was deleted, try again in a minute"}));
    let delete = delete_button(cx).unwrap();
    click(&delete, cx);
    let refused = question.read_with(cx, |q, _| words(q.refused.as_ref().unwrap()).0);
    assert!(refused.contains("Nothing was deleted; try again"), "{refused}");
    assert_eq!(delete_button(cx), Some(delete), "it can be tried again as it was");
}

#[gpui::test]
fn where_nothing_can_be_deleted_a_sentence_stands_in_place_of_the_button(cx: &mut TestAppContext) {
    let fake = Fake::new(none());
    let (_, eraser, cx) = app(&fake, None, cx);
    cx.update(|_, cx| open_at(Some(Target::Page(Tab::Storage)), cx));
    settle(cx);
    let blocked = |sentence: &str, cx: &mut VisualTestContext| {
        let says = cx.read(|cx| words(&eraser.read(cx).blocked(cx).unwrap()).0);
        assert!(says.contains(sentence), "{sentence} is missing in {says}");
        assert!(!labels(cx).iter().any(|l| l == "Delete…"), "a dead button is no answer");
    };
    blocked("The sizes and deleting", cx);
    let mut converting = some_history();
    converting.converting = true;
    tell(&eraser, vec![meta(Some(converting))], cx);
    blocked("converted", cx);
    tell(
        &eraser,
        vec![meta(Some(some_history())), Event::Conn(Conn::Waiting)],
        cx,
    );
    blocked("The collector is not running", cx);
    tell(&eraser, vec![Event::Conn(Conn::Connected)], cx);
    assert!(labels(cx).iter().any(|l| l == "Delete…"));
}

#[gpui::test]
fn a_running_delete_is_found_again_and_its_readings_leave_the_charts(cx: &mut TestAppContext) {
    let mut going = job(9, DeletionState::Deleting);
    going.applied.insert("points".into(), (None, 1000));
    let fake = Fake::new(json!(going));
    let (_, eraser, cx) = app(&fake, Some(some_history()), cx);
    live(&eraser, cx).update(cx, |live, _| {
        for t in [900., 1100.] {
            live.apply(sample(t));
        }
    });
    open(&eraser, None, cx);
    let state = |cx: &VisualTestContext| cx.read(|cx| eraser.read(cx).last.as_ref().map(|job| job.state));
    assert_eq!(
        state(cx),
        Some(DeletionState::Deleting),
        "asked for before the app was opened"
    );
    assert_eq!(delete_button(cx), None);
    assert_eq!(
        live(&eraser, cx).read_with(cx, |live, _| live.series("/load/avg1").unwrap().len()),
        2
    );

    going.state = DeletionState::Rewriting;
    fake.answers(json!(going));
    settle(cx);
    assert_eq!(
        live(&eraser, cx).read_with(cx, |live, _| live.series("/load/avg1").unwrap().clone()),
        [(1100., 1.)],
        "what is deleted is not drawn from memory, even before the file is rewritten"
    );
    going.state = DeletionState::WaitingForRoom;
    going.error = Some("deleted, but it needs 412 MB of free disk space; there are 130 MB".into());
    fake.answers(json!(going));
    settle(cx);
    assert_eq!(state(cx), Some(DeletionState::WaitingForRoom));

    going.state = DeletionState::Done;
    (going.error, going.freed_bytes) = (None, 7 << 20);
    fake.answers(json!(going));
    settle(cx);
    assert_eq!(state(cx), Some(DeletionState::Done), "it is asked until it is done");
    assert!(delete_button(cx).is_some(), "the next one can begin");
    assert_eq!(fake.deletes(), [json!(null); 0]);
}

#[gpui::test]
fn explorer_asks_about_the_time_it_shows(cx: &mut TestAppContext) {
    use crate::ui::context::Link;
    use crate::ui::shell::navigate;
    use crate::ui::views::View;
    use crate::ui::widgets::range::{Period, Scope, pick};

    let fake = Fake::new(none());
    let (_, _, cx) = app(&fake, Some(some_history()), cx);
    let go = |cx: &mut VisualTestContext, tab| {
        cx.update(|_, cx| navigate(tab, View::Main, Link::default(), cx));
        settle(cx);
    };
    let to = now_s() - 5400;
    go(cx, crate::ui::shell::Tab::Explorer);
    assert!(
        !labels(cx).iter().any(|l| l == "Delete this range…"),
        "a window that moves is no choice"
    );
    go(cx, crate::ui::shell::Tab::Logs);
    cx.update(|_, cx| pick(Scope::Logs, Period::Exact(to - 3600, to), cx));
    settle(cx);
    go(cx, crate::ui::shell::Tab::Explorer);
    click("Delete this range…", cx);
    let delete = delete_button(cx).expect("the times are filled in");
    click(&delete, cx);
    assert_eq!(fake.deletes(), [json!({"cmd": "delete", "from": to - 3600, "to": to})]);
}

#[test]
fn only_a_limit_that_was_reached_is_named_as_the_reason() {
    let (r, c, now) = (Retention::default(), Connections::default(), 1_798_632_000);
    let kept = |age: i64| Kept {
        bytes: 1,
        oldest: Some(now - age),
    };
    let mut h = history(&[("quarters", 1, Some(now - 200 * DAY))]);
    h.used_bytes = h.limit_bytes;
    let says = |kept, h: &History| cut_short("minutes", kept, h, &r, &c, now);
    assert!(says(kept(40 * DAY), &h).unwrap().contains("90 days"));
    assert_eq!(
        says(kept(89 * DAY), &h),
        None,
        "some hours less is how it is cleaned up"
    );
    h.used_bytes = h.limit_bytes / 2;
    assert_eq!(says(kept(40 * DAY), &h), None, "deleted by hand, not by the limit");
    h.used_bytes = h.limit_bytes;
    h.kinds.insert("quarters".into(), kept(41 * DAY));
    assert_eq!(says(kept(40 * DAY), &h), None, "recording began then");
}

#[test]
fn a_kind_that_begins_long_ago_needs_no_minute() {
    let now = now_s();
    assert!(since(now - HOUR, now).contains(':'));
    assert!(!since(now - 5 * DAY, now).contains(':'));
}

// Cases are the user's own and no part of the history, so they can go without the collector, and an open one never does.
#[gpui::test]
fn closed_cases_can_be_deleted_and_open_ones_stay(cx: &mut TestAppContext) {
    use crate::data::cases::{self, Case};

    let dir = tempfile::tempdir().unwrap();
    cases::INSTEAD.set(dir.path().join("cases"));
    let case = |title: &str, closed: Option<i64>| {
        let closed_us = closed.map(|t| t as u64 * 1_000_000);
        let title = title.into();
        cases::add(Case {
            title,
            closed_us,
            ..Case::default()
        })
        .unwrap();
    };
    let left = || -> Vec<String> { cases::list().unwrap().cases.into_iter().map(|c| c.title).collect() };
    let now = now_s();
    case("long ago", Some(now - 40 * DAY));
    case("just now", Some(now - HOUR));
    case("open", None);

    let offered = |cx: &mut VisualTestContext| {
        cx.update(|_, cx| open_at(Some(Target::Page(Tab::Storage)), cx));
        settle(cx);
        let offered = labels(cx).iter().any(|l| l == "Delete…");
        cx.update(|window, cx| window.close_all_dialogs(cx));
        settle(cx);
        offered
    };
    let fake = Fake::new(none());
    let (_, eraser, cx) = app(&fake, None, cx);
    assert!(offered(cx), "also while the history cannot be deleted");
    let storage = cx.update(|_, cx| cx.new(|cx| Storage::new(eraser, cx)));
    let open = |cx: &mut VisualTestContext| {
        let closed = Use::read().closed_us;
        cx.update(|window, cx| storage.update(cx, |_, cx| cases_dialog(cx.weak_entity(), closed, window, cx)));
        settle(cx);
    };
    open(cx);
    cx.simulate_keystrokes("enter");
    settle(cx);
    assert_eq!(left().len(), 3, "Enter is not a yes");
    assert_eq!(nameless(&met(cx)), [""; 0]);
    click("Delete 1 case", cx);
    assert_eq!(left(), ["open", "just now"], "older than 30 days, as beside it");

    open(cx);
    click("All that are closed", cx);
    click("Delete 1 case", cx);
    assert_eq!(left(), ["open"]);
    assert!(!offered(cx), "nothing is left to delete here");
}

// They may hold what the user took out of a file on purpose; the changed files themselves are not touched.
#[gpui::test]
fn the_old_texts_of_changed_files_go_only_after_a_yes(cx: &mut TestAppContext) {
    use crate::data::assist::{KEPT_INSTEAD, kept_texts};

    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().join("before-changes");
    KEPT_INSTEAD.set(folder.clone());
    for time in ["1", "2"] {
        std::fs::create_dir_all(folder.join(time)).unwrap();
        std::fs::write(folder.join(time).join("1-a"), "old text").unwrap();
    }
    std::fs::write(folder.join("mine"), "not of sysman").unwrap();
    let outside = dir.path().join("outside");
    std::fs::create_dir(&outside).unwrap();
    std::fs::write(outside.join("a"), "new").unwrap();
    std::os::unix::fs::symlink(&outside, folder.join("3")).unwrap();
    assert_eq!(kept_texts(), (2, 16));

    let offered = |cx: &mut VisualTestContext| {
        cx.update(|_, cx| open_at(Some(Target::Page(Tab::Storage)), cx));
        settle(cx);
        let offered = labels(cx).iter().any(|l| l == "Delete…");
        cx.update(|window, cx| window.close_all_dialogs(cx));
        settle(cx);
        offered
    };
    let fake = Fake::new(none());
    let (_, eraser, cx) = app(&fake, None, cx);
    assert!(offered(cx));
    let storage = cx.update(|_, cx| cx.new(|cx| Storage::new(eraser, cx)));
    let open = |cx: &mut VisualTestContext| {
        cx.update(|window, cx| storage.update(cx, |_, cx| ask_to_forget(cx.weak_entity(), window, cx)));
        settle(cx);
    };
    open(cx);
    click("Cancel", cx);
    assert_eq!(kept_texts().0, 2);
    open(cx);
    click("Delete old texts", cx);
    assert_eq!(kept_texts(), (0, 0));
    assert!(folder.join("mine").exists() && outside.join("a").exists());
    assert!(!offered(cx), "nothing is left to delete here");
}

#[gpui::test]
fn conversations_go_only_after_a_yes_and_turning_them_off_keeps_them(cx: &mut TestAppContext) {
    use crate::data::asks::{self, Saved, Talk};

    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().join("asks");
    asks::INSTEAD.set(folder.clone());
    for n in 0..2 {
        let talk = Talk::new(now_s() as u64 * 1_000_000 + n);
        assert_eq!(asks::save(&talk).unwrap(), Saved::Kept);
    }
    let kept = || asks::count_and_size().0;
    let fake = Fake::new(none());
    let (_, eraser, cx) = app(&fake, None, cx);
    cx.update(|_, cx| open_at(Some(Target::Page(Tab::Storage)), cx));
    settle(cx);

    // the group is below the fold of the dialog
    let close = met(cx)
        .into_iter()
        .find(|e| e.label() == Some("Close"))
        .unwrap()
        .bounds();
    cx.simulate_event(ScrollWheelEvent {
        position: close.center() + point(px(-300.), px(300.)),
        delta: ScrollDelta::Pixels(point(px(0.), px(-4000.))),
        ..Default::default()
    });
    settle(cx);
    click("Keep conversations", cx);
    assert!(!asks::on());
    assert_eq!(kept(), 2, "turning it off removes nothing");
    click("Keep conversations", cx);
    assert!(asks::on());

    click("Delete…", cx);
    assert_eq!(kept(), 2, "it asks first");
    click("Cancel", cx);
    assert_eq!(kept(), 2);
    cx.update(|window, cx| window.close_all_dialogs(cx));

    let storage = cx.update(|_, cx| cx.new(|cx| Storage::new(eraser, cx)));
    storage.update(cx, |storage, cx| storage.keep_asks(true, cx));
    let why = storage.read_with(cx, |storage, _| storage.not_chosen.clone());
    assert!(
        why.unwrap().contains("only until sysman is closed"),
        "the settings of a test cannot be written, and that is told"
    );
    let remove = |cx: &mut VisualTestContext| {
        cx.update(|window, cx| storage.update(cx, |_, cx| ask_to_remove(cx.weak_entity(), window, cx)));
        settle(cx);
    };
    // a folder where the lock belongs, so that nothing can be removed
    std::fs::remove_file(folder.join(".lock")).unwrap();
    std::fs::create_dir(folder.join(".lock")).unwrap();
    remove(cx);
    click("Delete conversations", cx);
    assert_eq!(kept(), 2);
    let why = storage.read_with(cx, |storage, _| storage.not_removed.clone());
    assert!(why.unwrap().contains("cannot be used"), "a failure is said");

    std::fs::remove_dir(folder.join(".lock")).unwrap();
    remove(cx);
    click("Delete conversations", cx);
    assert_eq!(kept(), 0);
    assert_eq!(storage.read_with(cx, |storage, _| storage.not_removed.clone()), None);
    cx.update(|_, cx| open_at(Some(Target::Page(Tab::Storage)), cx));
    settle(cx);
    assert!(
        !labels(cx).iter().any(|l| l == "Delete…"),
        "nothing is left to delete here"
    );
}

// Who turns it off to be rid of them must not think that they stay for ever, nor that all is gone after a deletion.
#[test]
fn what_is_kept_of_conversations_and_for_how_long_is_told_as_it_is() {
    let about = about_asks();
    for told in [
        "What is there goes after its 30 days, or when you delete it.",
        "lines of the log that an answer shows are kept",
        "as far as sysman recognises them",
    ] {
        assert!(about.contains(told), "{about}");
    }
    let explain = remove_question().explain;
    assert!(explain.contains("cases and the old texts of files"), "{explain}");
}
