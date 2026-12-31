use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::Ordering;

use gpui::{Entity, Modifiers, TestAppContext, VisualTestContext, px, size};
use gpui_base::test_support::ElementSnapshot;
use gpui_component::WindowExt;

use super::store::{Look, Source, Store, store};
use super::work::told;
use crate::data::free_space::clear::made_up::{Teller, by_hand, done, summary};
use crate::data::free_space::clear::{Done, Progress};
use crate::data::free_space::{Item, made_up};
use crate::ui::context::{Link, free_space};
use crate::ui::shell::{Tab, navigate, settle, test_window};
use crate::ui::views::View;
use crate::ui::widgets::{met, nameless, press};

struct Scene<'a> {
    cx: &'a mut VisualTestContext,
    store: Entity<Store>,
    begun: Rc<RefCell<Vec<Teller>>>,
}

/// The page as it is once everything was looked at, in a computer that is made up.
fn page(cx: &mut TestAppContext) -> Scene<'_> {
    page_of(made_up::items(), cx)
}

fn page_of(items: Vec<Item>, cx: &mut TestAppContext) -> Scene<'_> {
    let (_, cx) = test_window(cx);
    let begun = Rc::<RefCell<Vec<Teller>>>::default();
    let store = cx.update(|_, cx| store(cx));
    let tellers = begun.clone();
    store.update(cx, |s, _| {
        s.source = Source {
            look: Box::new(move || made_up::run(made_up::disk(18.4), items.clone(), true)),
            begin: Box::new(move |plan, yes| {
                let (clearing, teller) = by_hand(plan, yes)?;
                tellers.borrow_mut().push(teller);
                Ok(clearing)
            }),
        }
    });
    cx.simulate_resize(size(px(1280.), px(720.)));
    let mut scene = Scene { cx, store, begun };
    scene.go(free_space(None));
    scene
}

impl Scene<'_> {
    fn go(&mut self, (tab, view, link): (Tab, View, Link)) {
        self.cx.update(|_, cx| navigate(tab, view, link, cx));
        settle(self.cx);
    }

    fn find(&mut self, id: &str) -> Option<ElementSnapshot> {
        let named = |e: &ElementSnapshot| e.path().last().is_some_and(|last| last.to_string() == id);
        met(self.cx).into_iter().find(named)
    }

    fn click(&mut self, id: &str) {
        let at = self.find(id).unwrap_or_else(|| panic!("{id} is drawn"));
        self.cx.simulate_click(at.bounds().center(), Modifiers::default());
        settle(self.cx);
    }

    fn keys(&mut self, keys: &str) {
        for key in keys.split(' ') {
            press(key, self.cx);
        }
        settle(self.cx);
    }

    fn tick(&mut self, ids: &[&str]) {
        self.store.update(self.cx, |s, cx| {
            for id in ids {
                s.tick(id, true, cx);
            }
        });
        settle(self.cx);
    }

    fn ticked(&mut self) -> Vec<String> {
        self.store
            .read_with(self.cx, |s, _| s.ticked().map(|i| i.id.clone()).collect())
    }

    fn texts(&mut self) -> String {
        let all = met(self.cx);
        all.iter().filter_map(|e| e.label()).collect::<Vec<_>>().join("\n")
    }

    fn begun(&self) -> usize {
        self.begun.borrow().len()
    }

    /// Reads each list to its end and answers with its button, until something begins.
    fn agree_to_all(&mut self) {
        for id in ["free-space-clear", "free-space-yes", "free-space-for-good"] {
            if self.find(id).is_some() {
                self.keys("pagedown pagedown pagedown pagedown pagedown pagedown");
                self.click(id);
            }
        }
    }

    fn done(&mut self) -> Vec<Done> {
        self.store.read_with(self.cx, |s, _| {
            s.work
                .as_ref()
                .map_or(vec![], |w| w.plan().steps().iter().map(done).collect())
        })
    }

    fn tell(&mut self, progress: Progress) {
        self.begun
            .borrow()
            .last()
            .expect("something began")
            .events
            .send(progress)
            .unwrap();
        settle(self.cx);
    }

    fn finish(&mut self) {
        let done = self.done();
        for (i, done) in done.iter().enumerate() {
            self.tell(Progress::Done(i, done.clone()));
        }
        self.tell(Progress::Finished(summary(&done)));
    }
}

#[gpui::test]
fn nothing_is_ticked_before_a_person_ticks_it(cx: &mut TestAppContext) {
    let mut scene = page(cx);
    assert!(
        scene.store.read_with(scene.cx, |s, _| s.items.len() > 10),
        "there is much to tick"
    );
    assert_eq!(scene.ticked(), Vec::<String>::new());
    assert!(
        scene.find("free-space-review").is_none(),
        "and nothing to press that clears"
    );
}

#[gpui::test]
fn what_would_break_the_system_can_be_ticked_by_no_way(cx: &mut TestAppContext) {
    let mut scene = page(cx);
    let never = scene.store.read_with(scene.cx, |s, _| {
        let never = s.items.iter().filter(|i| !i.can_tick());
        never.map(|i| i.id.clone()).collect::<Vec<_>>()
    });
    assert!(never.iter().any(|id| id == "cache:mirror") && never.iter().any(|id| id == "docker"));
    for id in &never {
        assert!(scene.find(&format!("tick-{id}")).is_none(), "{id} has no box");
    }
    let ids: Vec<&str> = never.iter().map(String::as_str).collect();
    scene.tick(&ids);
    assert_eq!(scene.ticked(), Vec::<String>::new(), "not even asked for by its name");

    let rows = scene.store.read_with(scene.cx, |s, _| s.items.len()) + 6;
    for _ in 0..rows {
        scene.keys("space down");
    }
    let ticked = scene.ticked();
    assert!(!ticked.is_empty(), "the keys do tick");
    assert!(never.iter().all(|id| !ticked.contains(id)), "{ticked:?}");
}

#[gpui::test]
fn the_sums_never_call_a_decision_something_that_comes_back(cx: &mut TestAppContext) {
    let mut scene = page(cx);
    scene.tick(&["maps", "cache:notes", "trash"]);
    let texts = scene.texts();
    let line = "Comes back by itself: 1.9 GB. To look at first: 4.6 GB. Your decision: 1.4 GB. \
                In the Trash until you empty it: 3.3 GB.";
    assert!(texts.contains(line), "{texts}");
    assert!(texts.contains("3 ticked, up to 7.9 GB"), "{texts}");
}

#[gpui::test]
fn a_yes_counts_only_once_all_of_its_list_was_on_the_screen(cx: &mut TestAppContext) {
    let mut scene = page(cx);
    scene.cx.simulate_resize(size(px(1000.), px(480.)));
    scene.tick(&["maps", "previews", "trash", "build:weather-station", "build:photo-wall"]);
    scene.click("free-space-review");
    scene.click("free-space-clear");
    assert_eq!(scene.begun(), 0, "most of it was not seen");
    scene.keys("end");
    scene.click("free-space-clear");
    assert_eq!(scene.begun(), 0, "the end was seen, and not what is before it");
    scene.keys("home pagedown pagedown pagedown pagedown pagedown");
    scene.click("free-space-clear");
    assert_eq!(scene.begun(), 1);
}

#[gpui::test]
fn each_question_needs_its_own_yes(cx: &mut TestAppContext) {
    let mut scene = page(cx);
    scene.tick(&["cache:notes", "models"]);
    scene.click("free-space-review");
    scene.click("free-space-clear");
    let texts = scene.texts();
    assert!(texts.contains("Your decision: may this one go?"));
    assert!(texts.contains("/home/sam/.cache/harbour-notes") && texts.contains("sysman does not know this program"));
    scene.click("free-space-yes");
    let texts = scene.texts();
    assert!(texts.contains("Delete this one for good?") && texts.contains("/home/sam/.cache/whisper"));
    assert_eq!(scene.begun(), 0, "one of two was answered");

    scene.click("free-space-back");
    assert!(
        scene.find("free-space-yes").is_some(),
        "going back takes the first answer back too"
    );
    scene.click("free-space-yes");
    scene.click("free-space-for-good");
    assert_eq!(scene.begun(), 1);
}

#[gpui::test]
fn enter_never_means_yes(cx: &mut TestAppContext) {
    let mut scene = page(cx);
    scene.tick(&["cache:notes"]);
    scene.click("free-space-review");
    let focused = |scene: &mut Scene| {
        let go = scene.find("free-space-clear");
        go.is_some_and(|go| go.focused() == Some(true))
    };
    assert!(!focused(&mut scene), "no button has the keys by itself");
    scene.keys("enter");
    for _ in 0..6 {
        scene.keys("tab");
        if focused(&mut scene) {
            break;
        }
    }
    assert!(focused(&mut scene), "it can be reached");
    scene.keys("enter enter");
    assert!(
        scene.find("free-space-clear").is_some(),
        "the review stays where it was"
    );
    scene.keys("space");
    assert!(scene.find("free-space-yes").is_some(), "Space presses it");
    assert_eq!(scene.begun(), 0);
}

#[gpui::test]
fn what_changed_since_the_review_is_said_to_be_left(cx: &mut TestAppContext) {
    let mut scene = page(cx);
    scene.tick(&["maps", "kestrel"]);
    scene.click("free-space-review");
    scene.agree_to_all();
    let left = scene.done().into_iter().find(|d| d.freed.is_none() && d.in_trash == 0);
    let why = left.expect("one was left").text;
    scene.finish();
    let texts = scene.texts();
    assert!(!why.is_empty() && texts.contains(&why), "{why}: {texts}");
    assert_eq!(scene.ticked(), Vec::<String>::new(), "nothing goes again by itself");
}

#[gpui::test]
fn both_ways_to_stop_reach_what_is_at_work(cx: &mut TestAppContext) {
    let mut scene = page(cx);
    scene.tick(&["previews", "trash"]);
    scene.click("free-space-review");
    scene.agree_to_all();
    scene.tell(Progress::Started(0));
    let told = |scene: &Scene| {
        let begun = scene.begun.borrow();
        let teller = begun.last().expect("something began");
        (teller.after.load(Ordering::Relaxed), teller.now.load(Ordering::Relaxed))
    };
    assert_eq!(told(&scene), (false, false));
    scene.click("free-space-stop-after");
    assert_eq!(told(&scene), (true, false), "the one at work is finished");
    scene.click("free-space-stop-now");
    assert_eq!(told(&scene), (true, true));
}

#[gpui::test]
fn what_the_trash_refused_is_offered_and_never_deleted_by_itself(cx: &mut TestAppContext) {
    let mut scene = page(cx);
    scene.tick(&["previews"]);
    scene.click("free-space-review");
    scene.agree_to_all();
    scene.finish();
    for _ in 0..5 {
        settle(scene.cx);
    }
    assert_eq!(scene.begun(), 1, "nothing followed by itself");

    scene.click("free-space-offer");
    assert_eq!(scene.begun(), 1, "the offer is a new plan and no yes");
    assert!(scene.find("free-space-clear").is_some());
    scene.click("free-space-clear");
    assert_eq!(scene.begun(), 1, "its question comes first");
    assert!(scene.texts().contains("Delete this one for good?"));
    scene.click("free-space-for-good");
    assert_eq!(scene.begun(), 2);
}

#[gpui::test]
fn leaving_the_page_stops_nothing_and_coming_back_shows_it(cx: &mut TestAppContext) {
    let mut scene = page(cx);
    scene.tick(&["trash"]);
    scene.click("free-space-review");
    scene.agree_to_all();
    scene.tell(Progress::Started(0));
    scene.cx.update(|window, cx| window.close_all_dialogs(cx));
    scene.go((Tab::Processes, View::Main, Link::default()));
    assert!(scene.find("free-space-show").is_none(), "another page is there");
    let stopped = {
        let begun = scene.begun.borrow();
        let teller = begun.last().expect("something began");
        teller.after.load(Ordering::Relaxed) || teller.now.load(Ordering::Relaxed)
    };
    assert!(!stopped);
    scene.go(free_space(None));
    assert!(scene.find("free-space-show").is_some(), "the page says that it goes on");
    scene.tick(&["maps"]);
    assert_eq!(scene.ticked(), Vec::<String>::new(), "one clearing after the other");
    scene.finish();
    assert!(scene.store.read_with(scene.cx, |s, _| !s.clearing()));
    let (title, _) = scene
        .store
        .read_with(scene.cx, |s, _| s.work.as_ref().map(told))
        .expect("its result waits");
    assert!(scene.texts().contains(&title), "{title}");
}

#[gpui::test]
fn closing_the_window_asks_only_while_something_is_cleared(cx: &mut TestAppContext) {
    let mut scene = page(cx);
    scene.tick(&["trash"]);
    scene.click("free-space-review");
    scene.agree_to_all();
    scene.tell(Progress::Started(0));
    assert!(!scene.cx.simulate_close(), "a half-done step is not cut off");
    settle(scene.cx);
    assert!(scene.cx.update(|window, cx| window.has_active_dialog(cx)), "it asks");
    scene.cx.update(|window, cx| window.close_all_dialogs(cx));
    scene.finish();
    assert!(scene.cx.simulate_close());
}

#[gpui::test]
fn a_look_can_be_stopped_and_keeps_what_it_found(cx: &mut TestAppContext) {
    let mut scene = page(cx);
    scene.store.update(scene.cx, |s, cx| {
        s.source.look = Box::new(|| made_up::run(made_up::disk(18.4), made_up::items(), false));
        s.look(cx);
    });
    settle(scene.cx);
    scene.tick(&["maps"]);
    assert_eq!(scene.ticked(), Vec::<String>::new(), "the lines still move");
    scene.click("free-space-stop");
    let look = scene.store.read_with(scene.cx, |s, _| s.look);
    assert!(matches!(look, Look::Done { stopped: true, .. }), "{look:?}");
    scene.tick(&["maps"]);
    assert_eq!(scene.ticked(), ["maps"]);
}

#[gpui::test]
fn only_the_page_itself_starts_a_look(cx: &mut TestAppContext) {
    let (_, cx) = test_window(cx);
    for view in [View::Main, View::DiskMap] {
        cx.update(|_, cx| navigate(Tab::Disk, view, Link::default(), cx));
        settle(cx);
    }
    let store = cx.update(|_, cx| store(cx));
    assert_eq!(
        store.read_with(cx, |s, _| s.look),
        Look::Never,
        "a look reads the whole home"
    );
}

#[gpui::test]
fn another_screen_knows_a_folder_and_ticks_the_same_item(cx: &mut TestAppContext) {
    let mut scene = page(cx);
    let at = |path: &str, scene: &mut Scene| scene.cx.update(|_, cx| super::known::at(&PathBuf::from(path), cx));
    let maps = at("/home/sam/.cache/harbour-maps", &mut scene).expect("known");
    assert!(maps.comes_back() && maps.ticks());
    scene.cx.update(|_, cx| maps.toggle(cx));
    assert_eq!(scene.ticked(), ["maps"]);

    let inside = at("/home/sam/.cache/harbour-maps/tiles", &mut scene).expect("known");
    assert!(!inside.ticks(), "a part of it is not what was looked at");
    let notes = at("/home/sam/.cache/harbour-notes", &mut scene).expect("known");
    assert!(!notes.comes_back());
    let shown = scene.cx.update(|_, cx| {
        (
            notes.tick_in_list(false, cx).is_some(),
            notes.tick_in_list(true, cx).is_some(),
        )
    });
    assert_eq!(shown, (false, true), "its box stands only where its warning is read");
    assert!(at("/home/sam/Pictures", &mut scene).is_none());
}

#[gpui::test]
fn a_link_to_a_folder_opens_what_is_known_of_it(cx: &mut TestAppContext) {
    let mut scene = page(cx);
    scene.go((Tab::Dashboard, View::Main, Link::default()));
    scene.go(free_space(Some(PathBuf::from(
        "/home/sam/Projects/weather-station/target",
    ))));
    assert!(
        scene.find("free-space-command").is_some(),
        "also below a line that was closed"
    );
}

#[gpui::test]
fn all_there_is_to_press_has_a_name(cx: &mut TestAppContext) {
    let mut scene = page(cx);
    let none = Vec::<String>::new();
    scene.keys("down down enter");
    assert_eq!(nameless(&met(scene.cx)), none, "the list and the details");
    scene.tick(&["maps", "previews", "cache:notes", "models"]);
    scene.click("free-space-review");
    assert_eq!(nameless(&met(scene.cx)), none, "the review");
    scene.click("free-space-clear");
    assert_eq!(nameless(&met(scene.cx)), none, "a question");
    scene.click("free-space-yes");
    scene.click("free-space-for-good");
    scene.tell(Progress::Started(0));
    assert_eq!(nameless(&met(scene.cx)), none, "at work");
    scene.finish();
    assert_eq!(nameless(&met(scene.cx)), none, "the result");
}

#[gpui::test]
fn the_review_opens_and_runs_by_keys_alone(cx: &mut TestAppContext) {
    let mut scene = page(cx);
    scene.keys("down down down down space down space down down down right down space");
    scene.keys("down down down down down space");
    assert_eq!(scene.ticked(), ["build:weather-station", "trash", "maps", "previews"]);
    scene.keys("tab tab space");
    assert!(
        scene.find("free-space-clear").is_some(),
        "no stop of Tab is in details that are closed"
    );
    scene.keys("pagedown pagedown tab tab space");
    assert_eq!(scene.begun(), 1);
}
