use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{SystemTime, UNIX_EPOCH};

use gpui::Context;

use crate::data::open_files::Cancel;

/// One question that is asked once and may take seconds. Dropping it stops the work.
pub struct Lookup<T> {
    cancel: Cancel,
    pub answer: Option<Answer<T>>,
}

pub struct Answer<T> {
    /// Unix seconds.
    pub at: f64,
    pub result: Result<T, String>,
}

impl<T: Send + 'static> Lookup<T> {
    /// `slot` is where the caller keeps it, so that a late answer finds nothing once another question took its place.
    pub fn start<V: 'static>(
        work: impl FnOnce(&Cancel) -> Result<T, String> + Send + 'static,
        slot: fn(&mut V) -> &mut Option<Self>,
        cx: &mut Context<V>,
    ) -> Self {
        let cancel = Cancel::default();
        let (theirs, mine) = (cancel.clone(), cancel.clone());
        let task = cx.background_executor().spawn(async move { work(&theirs) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                if let Some(asked) = slot(this).as_mut().filter(|l| Arc::ptr_eq(&l.cancel, &mine)) {
                    let now = SystemTime::now().duration_since(UNIX_EPOCH);
                    asked.answer = Some(Answer {
                        at: now.map_or(0., |d| d.as_secs_f64()),
                        result,
                    });
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
        Self { cancel, answer: None }
    }
}

impl<T> Lookup<T> {
    pub fn found(&self) -> Option<&T> {
        self.answer.as_ref()?.result.as_ref().ok()
    }
}

impl<T> Drop for Lookup<T> {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;

    use gpui::{AppContext, TestAppContext};

    use super::*;

    struct Page(Option<Lookup<u32>>);

    #[gpui::test]
    fn an_answer_to_an_earlier_question_never_shows_under_a_later_one(cx: &mut TestAppContext) {
        let page = cx.new(|_| Page(None));
        let ask = |n: u32, cx: &mut TestAppContext| {
            page.update(cx, |page, cx| {
                page.0 = Some(Lookup::start(move |_| Ok(n), |p: &mut Page| &mut p.0, cx));
            });
        };
        ask(1, cx);
        ask(2, cx);
        cx.run_until_parked();
        assert_eq!(page.read_with(cx, |p, _| p.0.as_ref()?.found().copied()), Some(2));
    }

    #[gpui::test]
    fn moving_on_stops_the_search_that_is_no_longer_wanted(cx: &mut TestAppContext) {
        let page = cx.new(|_| Page(None));
        let (tx, rx) = mpsc::channel();
        page.update(cx, |page, cx| {
            let work = move |cancel: &Cancel| {
                tx.send(cancel.load(Ordering::Relaxed)).unwrap();
                Ok(1)
            };
            page.0 = Some(Lookup::start(work, |p: &mut Page| &mut p.0, cx));
            page.0 = None;
        });
        cx.run_until_parked();
        assert!(rx.recv().unwrap(), "the walk over every process must be told to stop");
    }
}
