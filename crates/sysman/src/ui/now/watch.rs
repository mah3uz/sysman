use std::time::{Duration, SystemTime};

use gpui::{App, AppContext, Context, Entity, Global};

use crate::data::events::Event;
use crate::data::now::{Now, Target};
use crate::ui::shell::resting;

const EVERY: Duration = Duration::from_secs(300);
/// For a screen just opened: what it listed may have been put right meanwhile.
const SOON: Duration = Duration::from_secs(60);
const LOOK_EVERY: Duration = Duration::from_secs(5);
/// A reading that took long rests this many times as long, so a slow machine spends at most 1% of its time on it.
const REST: u32 = 100;

type Read = fn() -> Now;

pub struct Watch {
    now: Option<Now>,
    loading: bool,
    began: Option<SystemTime>,
    took: Duration,
}

struct Shared(Entity<Watch>);

impl Global for Shared {}

fn due(age: Duration, took: Duration, every: Duration) -> bool {
    age >= every.max(took * REST)
}

pub fn follow<S: 'static>(cx: &mut Context<S>) -> Entity<Watch> {
    let watch = shared(cx);
    cx.observe(&watch, |_, _, cx| cx.notify()).detach();
    watch.update(cx, |watch, cx| watch.ask(SOON, cx));
    let followed = watch.clone();
    cx.spawn(async move |screen, cx| {
        loop {
            cx.background_executor().timer(LOOK_EVERY).await;
            let open = screen.update(cx, |_, cx| {
                if !resting(cx) {
                    followed.update(cx, |watch, cx| watch.ask(EVERY, cx));
                }
            });
            if open.is_err() {
                break;
            }
        }
    })
    .detach();
    watch
}

/// Reads anew now, where anything shows it, as something was just put right.
pub fn again(cx: &mut App) {
    if let Some(watch) = cx.try_global::<Shared>().map(|s| s.0.clone()) {
        watch.update(cx, |watch, cx| {
            watch.began = None;
            watch.ask(SOON, cx);
        });
    }
}

fn shared(cx: &mut App) -> Entity<Watch> {
    if let Some(shared) = cx.try_global::<Shared>() {
        return shared.0.clone();
    }
    let watch = cx.new(|_| Watch {
        now: None,
        loading: false,
        began: None,
        took: Duration::ZERO,
    });
    cx.set_global(Shared(watch.clone()));
    watch
}

/// `None` never answers.
fn source() -> Option<Read> {
    #[cfg(test)]
    return fake::source();
    #[cfg(all(debug_assertions, not(test)))]
    if let Some(scene) = crate::data::now::dev::scene() {
        return scene;
    }
    #[cfg(not(test))]
    Some(crate::data::now::load_and_forget)
}

impl Watch {
    pub fn now(&self) -> Option<&Now> {
        self.now.as_ref()
    }

    /// Recent events reads the alerts more often; a change there is worth a fresh reading here.
    pub fn alerts_are(&mut self, active: &[Event], cx: &mut Context<Self>) {
        let differs = self.now.as_ref().is_some_and(|now| {
            let known = now.items.iter().filter_map(|i| match &i.target {
                Target::Alert(event) => Some(event),
                _ => None,
            });
            known.clone().count() != active.len() || !known.into_iter().all(|e| active.contains(e))
        });
        if differs {
            self.ask(SOON, cx);
        }
    }

    fn ask(&mut self, every: Duration, cx: &mut Context<Self>) {
        // a clock set back gives no age, and an answer of unknown age is asked for again
        let age = self.began.map(|at| at.elapsed().unwrap_or(Duration::MAX));
        if self.loading || age.is_some_and(|age| !due(age, self.took, every)) {
            return;
        }
        self.loading = true;
        self.began = Some(SystemTime::now());
        let Some(read) = source() else { return };
        let task = cx.background_executor().spawn(async move {
            let started = std::time::Instant::now();
            (read(), started.elapsed())
        });
        cx.spawn(async move |this, cx| {
            let (now, took) = task.await;
            this.update(cx, |this, cx| {
                this.now = Some(now);
                this.took = took;
                this.loading = false;
                cx.notify();
            })
            .ok();
        })
        .detach();
    }
}

#[cfg(test)]
pub mod fake {
    use std::cell::Cell;

    use super::*;

    thread_local! {
        static READS: Cell<u32> = const { Cell::new(0) };
    }

    pub fn reads() -> u32 {
        READS.get()
    }

    pub fn show(now: Option<Now>, cx: &mut App) {
        shared(cx).update(cx, |watch, cx| {
            watch.now = now;
            cx.notify();
        });
    }

    pub(super) fn source() -> Option<Read> {
        READS.set(READS.get() + 1);
        Some(Now::default)
    }
}

#[cfg(test)]
mod tests {
    use gpui::TestAppContext;

    use super::*;

    const SECOND: Duration = Duration::from_secs(1);

    struct Screen;

    #[test]
    fn a_slow_machine_reads_less_often() {
        assert!(!due(299 * SECOND, SECOND / 20, EVERY));
        assert!(due(300 * SECOND, SECOND / 20, EVERY));
        assert!(
            !due(900 * SECOND, 10 * SECOND, EVERY),
            "a reading of 10 s would cost over 1%"
        );
        assert!(due(1000 * SECOND, 10 * SECOND, EVERY));
    }

    #[gpui::test]
    fn two_screens_share_one_reading(cx: &mut TestAppContext) {
        let screens = [0; 2].map(|_| {
            cx.new(|cx| {
                follow(cx);
                Screen
            })
        });
        cx.run_until_parked();
        assert_eq!(fake::reads(), 1, "so the Dashboard and Insights cannot disagree");
        cx.update(|cx| assert!(shared(cx).read(cx).now().is_some()));
        drop(screens);
    }

    #[gpui::test]
    fn an_alert_the_reading_missed_asks_for_a_new_one(cx: &mut TestAppContext) {
        let alert = Event {
            t: 1,
            kind: crate::data::events::Kind::Alert,
            summary: "/ is almost full".into(),
            alert: None,
            port: None,
            behind: None,
        };
        let watch = cx.update(shared);
        watch.update(cx, |watch, cx| watch.ask(EVERY, cx));
        cx.run_until_parked();
        let age = |watch: &mut Watch| watch.began = Some(SystemTime::now() - 90 * SECOND);
        watch.update(cx, |watch, cx| {
            age(watch);
            watch.alerts_are(&[], cx);
        });
        assert_eq!(fake::reads(), 1, "nothing changed");
        watch.update(cx, |watch, cx| watch.alerts_are(&[alert], cx));
        assert_eq!(
            fake::reads(),
            2,
            "or the strip says nothing needs attention beside an active alert"
        );
    }
}
