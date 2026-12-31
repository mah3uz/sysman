use std::sync::{Arc, Mutex};

use gpui::TestAppContext;

use super::scene::{claude, others, ready};
use super::*;
use crate::data::agent::setup::Phase;

/// No test ever looks for a real assistant, and one that starts something brings its own.
pub fn nothing() -> Ways {
    Ways {
        offers: Arc::new(Vec::new),
        start: Arc::new(|_| unreachable!("a test starts only its own")),
        check: Arc::new(|_| unreachable!("a test checks only its own")),
        remove: Arc::new(|_| unreachable!("a test removes only its own")),
    }
}

/// Made-up assistants, with a note of all that was asked for.
#[derive(Clone)]
pub struct Fake {
    pub offers: Arc<Mutex<Vec<Offer>>>,
    pub asked: Arc<Mutex<Vec<String>>>,
    /// Of what is started next; without one it goes on.
    pub outcome: Arc<Mutex<Option<Outcome>>>,
}

impl Fake {
    /// Claude to be connected and others to be installed.
    pub fn new(cx: &mut App) -> Self {
        let offers = [claude()].into_iter().chain(others()).collect();
        let fake = Self {
            offers: Arc::new(Mutex::new(offers)),
            asked: Arc::default(),
            outcome: Arc::default(),
        };
        let ways = fake.ways();
        assistants(cx).update(cx, |all, cx| {
            all.ways = ways;
            all.look(cx);
        });
        fake
    }

    fn ways(&self) -> Ways {
        let note = |what: &'static str| {
            let asked = self.asked.clone();
            move |name: &str| asked.lock().unwrap().push(format!("{what} {name}"))
        };
        let (offers, outcome) = (self.offers.clone(), self.outcome.clone());
        let (start, check, remove) = (note("start"), note("check"), note("remove"));
        Ways {
            offers: Arc::new(move || offers.lock().unwrap().clone()),
            start: Arc::new(move |name| {
                start(name);
                Ok(work(outcome.lock().unwrap().clone()))
            }),
            check: Arc::new(move |name| {
                check(name);
                Err(Problem::DoesNotStart("code 127".into()))
            }),
            remove: Arc::new(move |name| {
                remove(name);
                Ok(())
            }),
        }
    }

    pub fn asked(&self) -> Vec<String> {
        self.asked.lock().unwrap().clone()
    }

    /// Ends what is being set up; with `Done` it is ready from then on.
    pub fn ends(&self, outcome: Outcome, cx: &mut App) {
        if outcome == Outcome::Done {
            self.offers.lock().unwrap()[0] = ready(claude());
        }
        assistants(cx).update(cx, |all, cx| all.follow(work(Some(outcome)), cx));
    }
}

fn work(outcome: Option<Outcome>) -> Work {
    let progress = Progress {
        phase: Phase::Fetching("the connector"),
        done: 5 << 20,
        of: 31 << 20,
    };
    Work::made_up("Claude", progress, outcome)
}

#[gpui::test]
fn only_one_is_set_up_at_a_time_and_a_failure_can_be_tried_again(cx: &mut TestAppContext) {
    let fake = cx.update(Fake::new);
    cx.run_until_parked();
    let all = cx.update(assistants);
    all.update(cx, |all, cx| {
        all.start("Claude", cx);
        all.start("Claude", cx);
        all.start("Codex", cx);
        all.remove("Claude", cx);
    });
    cx.run_until_parked();
    assert_eq!(fake.asked(), ["start Claude"], "each one more is another download");

    cx.update(|cx| fake.ends(Outcome::Failed(Problem::NoNetwork), cx));
    cx.run_until_parked();
    all.read_with(cx, |all, _| {
        assert_eq!(all.came("Claude"), Some(&Came::Failed(Problem::NoNetwork)));
        assert!(!all.busy(), "nothing could be tried again");
    });
    all.update(cx, |all, cx| all.start("Claude", cx));
    cx.run_until_parked();
    assert_eq!(fake.asked().len(), 2);
    assert_eq!(
        all.read_with(cx, |all, _| all.came("Claude").cloned()),
        None,
        "the old reason stays"
    );
}

#[gpui::test]
fn one_that_gives_no_answer_is_said_to_be_so_and_the_next_check_forgets_it(cx: &mut TestAppContext) {
    let fake = cx.update(Fake::new);
    fake.offers.lock().unwrap()[0] = ready(claude());
    let all = cx.update(assistants);
    all.update(cx, |all, cx| all.check(cx));
    cx.run_until_parked();
    assert_eq!(fake.asked(), ["check Claude"], "what is not there is not started");
    assert!(all.read_with(cx, |all, _| matches!(all.came("Claude"), Some(Came::Silent(_)))));
    all.update(cx, |all, cx| {
        all.ways.check = Arc::new(|_| Ok(()));
        all.check(cx);
    });
    cx.run_until_parked();
    assert_eq!(all.read_with(cx, |all, _| all.came("Claude").cloned()), None);
}

// closing sysman must not leave an install behind that nobody sees, nor stop one without a word
#[gpui::test]
fn closing_sysman_asks_while_one_is_set_up_and_then_stops_it(cx: &mut TestAppContext) {
    cx.update(Fake::new);
    cx.run_until_parked();
    assert!(cx.update(loss).is_none());
    cx.update(|cx| assistants(cx).update(cx, |all, cx| all.start("Claude", cx)));
    let loss = cx.update(loss).expect("a question");
    assert!(loss.question.explain.contains("Claude"));
    cx.update(|cx| (loss.end)(cx));
    assert!(cx.update(|cx| assistants(cx).read(cx).stopping()));
    assert!(!cx.update(|cx| (loss.over)(cx)), "it is only over once it has stopped");
}

#[test]
fn what_is_fetched_is_said_with_its_maker_size_and_room() {
    let all = scene::offers("all");
    let of = |n: usize| fetches(all[n].download.as_ref().unwrap());
    assert_eq!(
        of(1),
        "Fetches the connector from npm and Node.js from nodejs.org: 51.0 MB. Takes 214.0 MB on the disk."
    );
}
