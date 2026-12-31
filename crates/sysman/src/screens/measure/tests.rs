use std::path::Path;
use std::time::Duration;

use gpui::{Modifiers, TestAppContext, VisualTestContext};
use gpui_component::WindowExt;
use jiff::Zoned;

use super::desk::{Desk, desk};
use super::model::{Form, NOT_MEASURED, as_text, axis, facts, short, uneven_words, verdict};
use super::*;
use crate::data::measure::fake::{self, Started, measured, numbers, started};
use crate::data::measure::history::{History, Kept};
use crate::data::measure::{Ended, Event, Measured, Missing, Numbers, Process, Report};
use crate::ui::context::Link;
use crate::ui::shell::{navigate, settle, test_window};
use crate::ui::views::View;
use crate::ui::widgets::{met, nameless, press};
use crate::ui::windows::{self, Which};

const DAY: u64 = 86_400_000_000;

fn now_us() -> u64 {
    Zoned::now().timestamp().as_microsecond() as u64
}

fn report(runs: Vec<Measured>) -> Report {
    Report {
        runs,
        ..Report::default()
    }
}

fn kept(command: &str, at_us: u64, times: &[u64]) -> Kept {
    let runs = times.iter().map(|&ms| measured(at_us, ms)).collect();
    Kept::of(command, Path::new("/tmp"), &report(runs)).unwrap()
}

struct Scene<'a> {
    cx: &'a mut VisualTestContext,
    _folder: tempfile::TempDir,
}

impl<'a> Scene<'a> {
    fn open(earlier: Vec<Kept>, cx: &'a mut TestAppContext) -> Self {
        started();
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("measured.jsonl");
        let history = History::at(path);
        for kept in earlier {
            history.add(kept).unwrap();
        }
        let (_, cx) = test_window(cx);
        cx.update(|_, cx| desk(cx).update(cx, |desk, cx| desk.keep_in(history, cx)));
        let mut scene = Self { cx, _folder: folder };
        scene.go(View::Measure);
        scene.desk(|desk, _| {
            desk.form = Form::of("/tmp".into());
            desk.filled += 1;
        });
        scene
    }

    fn go(&mut self, view: View) {
        self.cx
            .update(|_, cx| navigate(Tab::Processes, view, Link::default(), cx));
        self.wait();
    }

    fn wait(&mut self) {
        for _ in 0..5 {
            settle(self.cx);
            met(self.cx);
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn desk<T>(&mut self, f: impl FnOnce(&mut Desk, &mut Context<Desk>) -> T) -> T {
        let out = self.cx.update(|_, cx| {
            desk(cx).update(cx, |desk, cx| {
                let out = f(desk, cx);
                cx.notify();
                out
            })
        });
        self.wait();
        out
    }

    fn write(&mut self, command: &str) {
        self.desk(|desk, _| {
            desk.form.command = command.into();
            desk.filled += 1;
        });
    }

    fn labels(&mut self) -> Vec<String> {
        let all = met(self.cx);
        all.iter().filter_map(|e| e.label().map(str::to_owned)).collect()
    }

    fn says(&mut self, words: &str) -> bool {
        self.labels().iter().any(|label| label.contains(words))
    }

    fn click(&mut self, label: &str) {
        let all = met(self.cx);
        let found = all.iter().find(|e| e.label().is_some_and(|l| l.contains(label)));
        let at = found.unwrap_or_else(|| panic!("no {label:?}")).bounds().center();
        self.cx.simulate_click(at, Modifiers::default());
        self.wait();
    }

    fn run(&mut self, command: &str) -> Started {
        self.write(command);
        press("ctrl-enter", self.cx);
        self.wait();
        let mut all = started();
        assert_eq!(all.len(), 1, "one press starts one command");
        all.remove(0)
    }

    fn end(&mut self, started: &Started, report: Report) {
        started.tell(Event::Finished(report));
        self.wait();
    }

    fn asks(&mut self) -> bool {
        self.cx.update(|window, cx| window.has_active_dialog(cx))
    }

    fn all_named(&mut self, state: &str) {
        let nameless = nameless(&met(self.cx));
        assert!(nameless.is_empty(), "{state}: {nameless:?}");
    }
}

// a command that runs by itself can delete what a person never meant to touch
#[gpui::test]
fn nothing_starts_without_the_button_or_its_key(cx: &mut TestAppContext) {
    let mut scene = Scene::open(vec![kept("make clean", now_us() - DAY, &[100])], cx);
    scene.cx.simulate_input("rm -r build");
    scene.wait();
    assert_eq!(scene.desk(|desk, _| desk.form.command.clone()), "rm -r build");
    scene.click("Wait two seconds");
    assert_eq!(scene.desk(|desk, _| desk.form.command.clone()), "sleep 2");
    scene.click("Fill in again");
    assert_eq!(scene.desk(|desk, _| desk.form.command.clone()), "make clean");
    scene.go(View::Main);
    scene.go(View::Measure);
    assert!(started().is_empty(), "something else than the button started it");

    let all = met(scene.cx);
    // the view's own tab has the same name, further up
    let named = all.iter().filter(|e| e.label() == Some("Run and Measure"));
    let button = named.max_by_key(|e| e.bounds().top()).unwrap();
    scene.cx.simulate_click(button.bounds().center(), Modifiers::default());
    scene.wait();
    let all = started();
    assert_eq!(all.len(), 1);
    assert_eq!(
        (all[0].command.as_str(), all[0].folder.as_path()),
        ("make clean", Path::new("/tmp"))
    );
}

// Enter is how a line is written, so it must not start a half-written script
#[gpui::test]
fn enter_writes_a_line_once_there_are_several(cx: &mut TestAppContext) {
    let mut scene = Scene::open(Vec::new(), cx);
    scene.cx.simulate_input("cd src");
    scene.cx.simulate_keystrokes("shift-enter");
    scene.cx.simulate_input("make");
    scene.wait();
    scene.cx.simulate_keystrokes("enter");
    scene.wait();
    assert!(started().is_empty(), "Enter started a script that was still written");
    scene.cx.simulate_input("make install");
    scene.cx.simulate_keystrokes("up ctrl-enter");
    scene.wait();
    let all = started();
    assert_eq!(all.len(), 1);
    assert_eq!(
        all[0].command, "cd src\nmake\nmake install",
        "the key that starts it changed the command"
    );
}

#[gpui::test]
fn enter_starts_one_line_once(cx: &mut TestAppContext) {
    let mut scene = Scene::open(Vec::new(), cx);
    scene.cx.simulate_input("make");
    scene.wait();
    press("enter", scene.cx);
    scene.wait();
    press("enter", scene.cx);
    press("space", scene.cx);
    press("ctrl-enter", scene.cx);
    scene.wait();
    let all = started();
    assert_eq!(all.len(), 1, "a second Enter started it again");
    assert!(all[0].asked().is_empty(), "a second Enter stopped it");
}

#[gpui::test]
fn how_often_stays_within_what_can_be_measured(cx: &mut TestAppContext) {
    let mut scene = Scene::open(Vec::new(), cx);
    scene.write("make");
    for wrong in ["0", "21", "two", ""] {
        scene.desk(|desk, cx| {
            (desk.form.runs, desk.form.typed) = (None, wrong.into());
            desk.start(cx);
        });
        assert!(started().is_empty(), "{wrong:?} was taken");
        assert!(
            scene.desk(|desk, _| desk.problem.is_some()),
            "{wrong:?} was refused in silence"
        );
    }
    scene.desk(|desk, cx| {
        (desk.form.typed, desk.form.warm_up) = ("20".into(), true);
        desk.start(cx);
    });
    let options = started().remove(0).options;
    assert_eq!((options.runs, options.warm_up), (20, true));
}

// "Stop Now" can lose what the command writes, so it is offered only when "Stop" did not do
#[gpui::test]
fn stop_asks_first_and_stop_now_comes_later(cx: &mut TestAppContext) {
    let mut scene = Scene::open(Vec::new(), cx);
    let run = scene.run("./backup.sh");
    scene.all_named("running");
    assert!(!scene.says("Stop Now"));
    let at = met(scene.cx);
    let stop = at.iter().find(|e| e.label() == Some("Stop")).expect("a way to stop");
    scene.cx.simulate_click(stop.bounds().center(), Modifiers::default());
    scene.cx.run_until_parked();
    assert_eq!(run.asked(), ["stop"]);
    assert!(!scene.says("Stop Now"), "it had no time to end by itself");
    scene.cx.executor().advance_clock(Duration::from_secs(3));
    scene.wait();
    scene.all_named("late");
    scene.click("Stop Now");
    assert_eq!(run.asked(), ["stop now"]);
}

#[gpui::test]
fn leaving_the_page_does_not_stop_it(cx: &mut TestAppContext) {
    let mut scene = Scene::open(Vec::new(), cx);
    let run = scene.run("make");
    scene.go(View::Main);
    scene
        .cx
        .update(|_, cx| navigate(Tab::Logs, View::Main, Link::default(), cx));
    scene.wait();
    run.print("still at work\n");
    scene.wait();
    assert!(run.asked().is_empty(), "it was stopped by looking at something else");
    scene.go(View::Measure);
    assert!(scene.says("Stop"));
    assert_eq!(scene.desk(|desk, _| desk.printed.lines.len()), 1);
}

#[gpui::test]
fn closing_sysman_asks_once_and_then_ends_it(cx: &mut TestAppContext) {
    let mut scene = Scene::open(Vec::new(), cx);
    assert!(scene.cx.simulate_close(), "nothing would be lost");
    let run = scene.run("make");
    assert!(!scene.cx.simulate_close(), "the window closed over a command that runs");
    scene.wait();
    assert!(scene.asks() && run.asked().is_empty());
    assert!(!scene.cx.simulate_close());
    scene.wait();
    scene.cx.simulate_keystrokes("escape");
    scene.wait();
    assert!(!scene.asks(), "it asked twice");
    assert!(run.asked().is_empty(), "it ended though the user said no");
    scene.end(&run, report(vec![measured(now_us(), 900)]));
    assert!(scene.cx.simulate_close(), "nothing would be lost any more");
}

// the small window keeps sysman running, but it doesn't show that a command runs
#[gpui::test]
fn only_the_last_window_asks_about_a_running_command(cx: &mut TestAppContext) {
    let mut scene = Scene::open(Vec::new(), cx);
    scene.cx.update(|_, cx| windows::show_ask(&Link::default(), None, cx));
    scene.wait();
    let run = scene.run("make");
    assert!(scene.cx.simulate_close(), "it runs on, so nothing would be lost");
    scene.cx.update(|window, _| window.remove_window());
    scene.cx.run_until_parked();
    let ask = scene.cx.read(|cx| windows::handle(Which::Ask, cx)).unwrap();
    let mut small = VisualTestContext::from_window(ask, scene.cx);
    assert!(run.asked().is_empty(), "it ended with the first window");
    assert!(
        !small.simulate_close(),
        "the last window closed over a command that runs"
    );
    assert!(small.update(|window, cx| window.has_active_dialog(cx)));
    assert!(run.asked().is_empty());
}

#[gpui::test]
fn agreeing_to_close_ends_the_command(cx: &mut TestAppContext) {
    let mut scene = Scene::open(Vec::new(), cx);
    let run = scene.run("make");
    let end = scene.cx.update(|_, cx| desk::loss(cx).expect("a command runs").end);
    scene.cx.update(|_, cx| end(cx));
    assert_eq!(run.asked(), ["dropped"]);
    assert!(scene.cx.update(|_, cx| desk::loss(cx).is_none()));
}

// a 0 in the place of an unknown number reads as "it used nothing"
#[gpui::test]
fn what_is_not_known_says_why(cx: &mut TestAppContext) {
    let unknown = Measured {
        numbers: fake::unknown(Missing::NoSession),
        ..measured(now_us(), 900)
    };
    let one = Kept::of("make", Path::new("/tmp"), &report(vec![unknown.clone()])).unwrap();
    for fact in facts(&one) {
        assert_eq!(fact.value, NOT_MEASURED, "{}", fact.label);
        assert!(fact.means.contains("systemd could not"), "{}", fact.means);
    }
    assert!(as_text(&one, &Zoned::now()).contains("Not measured. systemd could not"));

    let mut scene = Scene::open(Vec::new(), cx);
    let run = scene.run("make");
    run.tell(Event::Live {
        time: Duration::from_secs(1),
        numbers: fake::unknown(Missing::NoSession),
    });
    scene.wait();
    assert!(scene.says("Not measured. systemd could not"));
    scene.end(&run, report(vec![unknown]));
    assert!(scene.says("Not measured. systemd could not"));
    scene.all_named("not measured");
}

#[test]
fn an_earlier_run_is_compared_in_plain_words() {
    let now = Zoned::now();
    let today = now_us();
    let says = |run: &Kept, before: &Kept| verdict(run, before, &now);
    let before = kept("make", today - DAY, &[990, 1000, 1010]);
    let run = |times: &[u64]| kept("make", today, times);
    assert_eq!(
        says(&run(&[870, 880, 890]), &before).unwrap(),
        "12% faster than yesterday"
    );
    assert_eq!(
        says(&run(&[1490, 1500, 1510]), &before).unwrap(),
        "50% slower than yesterday"
    );
    assert_eq!(says(&run(&[3000]), &before).unwrap(), "3.0 times as long as yesterday");
    assert_eq!(
        says(&run(&[995, 1005, 1020]), &before).unwrap(),
        "About the same as yesterday",
        "a difference that chance makes is no result"
    );
    let failed = Measured {
        ended: Ended::Code(2),
        ..measured(today, 100)
    };
    let failed = Kept::of("make", Path::new("/tmp"), &report(vec![failed])).unwrap();
    assert_eq!(
        says(&failed, &before),
        None,
        "a build that failed at once is not a faster one"
    );
}

#[test]
fn runs_that_hardly_differ_do_not_look_far_apart() {
    let (places, _) = axis(&[1000, 1004, 1002], 1002);
    assert!(places.iter().all(|at| (0.4..0.6).contains(at)), "{places:?}");
    let (places, ends) = axis(&[1000, 3000, 2000], 2000);
    assert_eq!((places, ends), (vec![0., 1., 0.5], [1000, 3000]));
}

#[test]
fn very_short_runs_are_not_blamed_on_a_busy_computer() {
    assert!(uneven_words(&kept("true", 1, &[2, 3, 6])).contains("so short"));
    assert!(uneven_words(&kept("make", 1, &[2000, 3000, 6000])).contains("busy"));
}

#[test]
fn a_long_command_is_cut_where_a_letter_ends() {
    let long = short(&"ü".repeat(200));
    assert!(long.ends_with('…') && long.chars().count() < 70);
    assert_eq!(
        short("make\nmake install"),
        "make …",
        "the rest is not hidden in silence"
    );
}

// it would run with dots in the place of the password
#[gpui::test]
fn a_command_without_its_password_cannot_be_run_again(cx: &mut TestAppContext) {
    let secret = "mysqldump --password=correct-horse-battery shop";
    let one = kept(secret, now_us() - DAY, &[100]);
    assert!(!one.whole && !one.command.contains("correct-horse"));
    let id = one.id;
    let mut scene = Scene::open(vec![one], cx);
    assert!(scene.says("Can't be run again from here"));
    scene.desk(|desk, cx| desk.again(id, cx));
    assert_eq!(scene.desk(|desk, _| desk.form.command.clone()), "");
    scene.all_named("a password taken out");
}

#[gpui::test]
fn the_end_is_said_and_kept_beside_the_earlier_runs(cx: &mut TestAppContext) {
    let before = kept("make", now_us() - DAY, &[1000]);
    let mut scene = Scene::open(vec![before], cx);
    let run = scene.run("make");
    run.tell(Event::Started {
        run: 2,
        of: 3,
        warm_up: false,
    });
    scene.wait();
    let at = scene.desk(|desk, _| desk.going.as_ref().map(|going| (going.run, going.of)));
    assert_eq!(at, Some((2, 3)));
    scene.end(&run, report(vec![measured(now_us(), 500)]));
    assert!(
        scene.says("Finished after 500 ms"),
        "a screen reader is told nothing of the end"
    );
    assert_eq!(scene.desk(|desk, _| desk.earlier.len()), 2);
    scene.all_named("result");
    scene.click("Side by side");
    assert!(scene.desk(|desk, _| desk.compared().is_some()));
    scene.all_named("compared");
}

#[gpui::test]
fn what_is_still_running_can_be_ended(cx: &mut TestAppContext) {
    let mut scene = Scene::open(Vec::new(), cx);
    let run = scene.run("./server.sh &");
    let left = Process {
        pid: 4711,
        name: "server".into(),
    };
    let report = Report {
        left: vec![left],
        ..report(vec![measured(now_us(), 5)])
    };
    scene.end(&run, report);
    assert!(run.asked().is_empty(), "a server that was started on purpose was ended");
    scene.all_named("still running");
    scene.click("End It");
    assert_eq!(run.asked(), ["stop"]);
    run.tell(Event::LeftEnded(Vec::new()));
    scene.wait();
    assert!(!scene.says("End It"), "it offers to end what has ended");
}

#[gpui::test]
fn a_deleted_run_comes_back_and_all_go_only_after_a_question(cx: &mut TestAppContext) {
    let all = [3, 2, 1].map(|days| kept("make", now_us() - days * DAY, &[100 * days]));
    let mut scene = Scene::open(all.to_vec(), cx);
    let ids = |scene: &mut Scene| scene.desk(|desk, _| desk.earlier.iter().map(|k| k.id).collect::<Vec<_>>());
    let before = ids(&mut scene);
    assert_eq!(before.len(), 3);
    scene.desk(|desk, cx| desk.delete(before[1], cx));
    assert_eq!(ids(&mut scene), [before[0], before[2]]);
    scene.click("Undo");
    assert_eq!(ids(&mut scene), before);
    scene.click("Delete all");
    assert!(scene.asks());
    assert_eq!(ids(&mut scene).len(), 3, "they went before the user agreed");
    press("enter", scene.cx);
    scene.wait();
    assert!(ids(&mut scene).is_empty());
}

#[gpui::test]
fn all_that_can_be_pressed_has_a_name(cx: &mut TestAppContext) {
    let mut scene = Scene::open(Vec::new(), cx);
    scene.all_named("empty");
    scene.write("sudo make install");
    scene.desk(|desk, _| desk.form.runs = None);
    scene.all_named("ready");
    let run = scene.run("make");
    run.print("one\ntwo\n");
    run.tell(Event::Live {
        time: Duration::from_secs(2),
        numbers: Numbers { ..numbers() },
    });
    scene.wait();
    scene.all_named("output");
    scene.click("Stop following");
    assert!(!scene.desk(|desk, _| desk.printed.follows));
    let runs = [900, 1800, 1000].map(|ms| measured(now_us(), ms));
    scene.end(&run, report(runs.to_vec()));
    assert!(scene.says("One dot for each run: 900 ms, 1.8 s, 1.0 s"));
    scene.all_named("several runs");
}
