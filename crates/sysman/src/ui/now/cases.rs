use std::sync::atomic::AtomicBool;
use std::time::Duration;

use gpui::{App, AppContext, Context, Entity, Global};

use crate::data::cases::{self, Case};
use crate::data::logs::now_us;

const SOON: Duration = Duration::from_secs(60);
/// How often it is asked whose turn it is; each case has a turn once an hour.
const OFTEN: Duration = Duration::from_secs(600);
/// Where nothing can be written, looking again at once would find the same.
const LATER: Duration = Duration::from_secs(3600);

/// The cases that came back of late.
#[derive(Default)]
pub struct Returned {
    pub cases: Vec<Case>,
}

struct Shared(Entity<Returned>);

impl Global for Shared {}

fn returned(cx: &mut App) -> Entity<Returned> {
    if let Some(shared) = cx.try_global::<Shared>() {
        return shared.0.clone();
    }
    let returned = cx.new(|_| Returned::default());
    cx.set_global(Shared(returned.clone()));
    returned
}

/// `then` runs after each time that the cases may have changed.
pub fn follow_cases<S: 'static>(cx: &mut Context<S>, then: fn(&mut S, &mut Context<S>)) -> Entity<Returned> {
    let returned = returned(cx);
    cx.observe(&returned, move |this, _, cx| then(this, cx)).detach();
    returned
}

/// Reads anew which came back, as a case may have changed.
pub fn cases_changed(cx: &mut App) {
    let returned = returned(cx);
    let read = cx.background_executor().spawn(async {
        let all = cases::list().map(|all| all.cases).unwrap_or_default();
        all.into_iter().filter(|c| c.came_back_lately(now_us())).collect()
    });
    cx.spawn(async move |cx| {
        let cases = read.await;
        cx.update(|cx| {
            returned.update(cx, |returned, cx| {
                returned.cases = cases;
                cx.notify();
            })
        });
    })
    .detach();
}

/// Looks for what the watched cases wait for, for as long as the app runs.
pub fn watch_cases(cx: &mut App) {
    cx.spawn(async move |cx| {
        let mut wait = SOON;
        loop {
            cx.background_executor().timer(wait).await;
            let look = async { cases::look_due(&AtomicBool::new(false)) };
            let looked = cx.background_executor().spawn(look).await;
            wait = if looked.is_ok() { OFTEN } else { LATER };
            if looked != Ok(false) {
                cx.update(cases_changed);
            }
        }
    })
    .detach();
}
