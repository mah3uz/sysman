use std::time::{Duration, SystemTime};

use gpui::{App, AppContext, Context, Entity, Global};

use crate::data::dismissed::Dismissed;
use crate::data::events::Event;
use crate::data::logs::now_us;
use crate::data::now::{Item, Now, Target};
use crate::ui::shell::resting;
use crate::ui::widgets::dismiss::Dismiss;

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
    /// Something was dismissed or brought back after the reading under way may have looked at that.
    outdated: bool,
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

/// Takes it out of every place that shows the reading, or back in.
pub fn dismiss(item: &Item, how: Dismiss, cx: &mut App) {
    if let Some(watch) = cx.try_global::<Shared>().map(|s| s.0.clone()) {
        watch.update(cx, |watch, cx| watch.dismiss(item, how, cx));
    }
}

fn shared(cx: &mut App) -> Entity<Watch> {
    if let Some(shared) = cx.try_global::<Shared>() {
        return shared.0.clone();
    }
    let watch = cx.new(|_| Watch {
        now: None,
        loading: false,
        outdated: false,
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
            let known = now.items.iter().chain(&now.dismissed).filter_map(|i| match &i.target {
                Target::Alert(event) => Some(event),
                _ => None,
            });
            known.clone().count() != active.len() || !known.into_iter().all(|e| active.contains(e))
        });
        if differs {
            self.ask(SOON, cx);
        }
    }

    fn dismiss(&mut self, item: &Item, how: Dismiss, cx: &mut Context<Self>) {
        let Some(now) = &mut self.now else { return };
        Dismissed::change(now_us(), |all| match how {
            Dismiss::TakeBack => item.restore(all),
            _ => item.dismiss(now.read_us, how == Dismiss::Never, all),
        });
        let (from, to) = match how {
            Dismiss::TakeBack => (&mut now.dismissed, &mut now.items),
            _ => (&mut now.items, &mut now.dismissed),
        };
        let meant = |i: &mut Item| !i.keys.is_empty() && i.keys.iter().all(|key| item.keys.contains(key));
        to.extend(from.extract_if(.., meant));
        to.sort_by_key(|i| i.severity);
        self.outdated = self.loading;
        cx.notify();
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
                this.took = took;
                this.loading = false;
                if std::mem::take(&mut this.outdated) {
                    this.began = None;
                    return this.ask(SOON, cx);
                }
                this.now = Some(now);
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
        static ANSWER: Cell<Read> = const { Cell::new(Now::default) };
    }

    pub fn reads() -> u32 {
        READS.get()
    }

    /// What a reading that begins from now on finds.
    pub fn answer(read: fn() -> Now) {
        ANSWER.set(read);
    }

    pub fn show(now: Option<Now>, cx: &mut App) {
        shared(cx).update(cx, |watch, cx| {
            watch.now = now;
            cx.notify();
        });
    }

    pub(super) fn source() -> Option<Read> {
        READS.set(READS.get() + 1);
        Some(ANSWER.get())
    }
}

#[cfg(test)]
mod tests {
    use gpui::TestAppContext;

    use super::*;
    use crate::data::dismissed::failed_unit_key;
    use crate::data::insights::Severity;
    use crate::data::now::Kind;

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

    fn failed(name: &str, user: bool) -> Item {
        let name = name.to_owned();
        Item {
            kind: Kind::FailedUnit,
            severity: Severity::Warning,
            text: format!("{name} has failed"),
            keys: vec![failed_unit_key(&name)],
            target: Target::Unit { name, user },
            state: None,
        }
    }

    fn two() -> Now {
        Now {
            items: vec![failed("a", false), failed("b", false), failed("a", true)],
            read_us: now_us(),
            ..Now::default()
        }
    }

    fn one_dismissed() -> Now {
        Now {
            items: vec![failed("b", false)],
            dismissed: vec![failed("a", false), failed("a", true)],
            ..Now::default()
        }
    }

    fn shown(watch: &Entity<Watch>, cx: &TestAppContext) -> (Vec<String>, Vec<String>) {
        let texts = |items: &[Item]| items.iter().map(|i| i.text.clone()).collect();
        watch.read_with(cx, |watch, _| {
            let now = watch.now().expect("a reading");
            (texts(&now.items), texts(&now.dismissed))
        })
    }

    #[gpui::test]
    fn what_is_dismissed_moves_at_once_without_a_new_reading_and_is_remembered(cx: &mut TestAppContext) {
        let watch = cx.update(shared);
        let now = two();
        let read_us = now.read_us;
        cx.update(|cx| fake::show(Some(now), cx));
        cx.update(|cx| dismiss(&failed("a", false), Dismiss::UntilNext, cx));
        let (items, dismissed) = shown(&watch, cx);
        assert_eq!(items, ["b has failed"]);
        assert_eq!(dismissed.len(), 2, "the user's service of this name has the same key");
        let key = failed_unit_key("a");
        let all = Dismissed::load();
        assert!(all.hides_event(&key, read_us));
        assert!(!all.hides_event(&key, read_us + 1), "the next failure is news");

        cx.update(|cx| dismiss(&failed("a", false), Dismiss::TakeBack, cx));
        assert_eq!(shown(&watch, cx).1, [] as [String; 0]);
        assert_eq!(Dismissed::load(), Dismissed::default());
        cx.update(|cx| dismiss(&failed("a", false), Dismiss::Never, cx));
        assert!(Dismissed::load().hides_event(&key, u64::MAX));
        assert_eq!(fake::reads(), 0);
    }

    #[gpui::test]
    fn an_answer_already_under_way_does_not_bring_it_back(cx: &mut TestAppContext) {
        let watch = cx.update(shared);
        cx.update(|cx| fake::show(Some(two()), cx));
        let seen = std::rc::Rc::new(std::cell::Cell::new(0));
        let most = seen.clone();
        cx.update(|cx| {
            let most = move |watch: Entity<Watch>, cx: &mut App| {
                let count = watch.read(cx).now().map_or(0, |now| now.items.len());
                most.set(most.get().max(count));
            };
            fake::answer(two);
            watch.update(cx, |watch, cx| watch.ask(EVERY, cx));
            fake::answer(one_dismissed);
            dismiss(&failed("a", false), Dismiss::UntilNext, cx);
            cx.observe(&watch, most).detach();
        });
        cx.run_until_parked();
        assert_eq!((fake::reads(), seen.get()), (2, 1), "not even for a moment");
        assert_eq!(shown(&watch, cx).0, ["b has failed"]);
    }

    #[gpui::test]
    fn a_dismissed_alert_is_known_and_does_not_ask_for_reading_after_reading(cx: &mut TestAppContext) {
        let alert = Event {
            t: 1,
            kind: crate::data::events::Kind::Alert,
            summary: "/ is almost full".into(),
            alert: None,
            port: None,
            behind: None,
        };
        let item = Item {
            kind: Kind::Alert,
            target: Target::Alert(alert.clone()),
            keys: vec!["alert/disk_space//".into()],
            ..failed("a", false)
        };
        let now = Now {
            items: vec![item.clone()],
            ..Now::default()
        };
        let watch = cx.update(shared);
        cx.update(|cx| {
            fake::show(Some(now), cx);
            dismiss(&item, Dismiss::UntilNext, cx);
            watch.update(cx, |watch, cx| watch.alerts_are(&[alert], cx));
        });
        assert_eq!(fake::reads(), 0);
    }
}
