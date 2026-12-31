use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use gpui::{App, AppContext, Context, Entity, EventEmitter, Global, Task};

use crate::data::agent::setup::{self, Offer, Outcome, Problem, Progress, Step, Work};
use crate::data::logs::now_us;
use crate::data::prefs::Prefs;
use crate::ui::closing::{self, Loss};
use crate::ui::widgets::confirm::Confirm;

mod drawn;
mod line;
#[cfg(debug_assertions)]
pub mod scene;
#[cfg(test)]
pub mod tests;
mod words;

pub use drawn::{next_step, progress};
pub use line::{Line, line};
pub use words::{came_of_it, fetches, removing, state, told};

const POLL: Duration = Duration::from_millis(150);
pub const FIRST: &str = "ask.assistant";
pub const CLOSED: &str = "ask.assistant_line_closed";

/// What came of the last thing that was done with one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Came {
    Ready,
    Stopped,
    Failed(Problem),
    /// It gave no answer when it was started for a moment.
    Silent(Problem),
    Removed {
        connector_only: bool,
    },
    NotRemoved(Problem),
}

/// Whether the assistant knows who uses it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Account {
    #[default]
    NotAsked,
    Missing,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Next {
    Connect,
    Install,
    Update,
    SignIn,
}

type Offers = Arc<dyn Fn() -> Vec<Offer> + Send + Sync>;
type Do<T> = Arc<dyn Fn(&str) -> Result<T, Problem> + Send + Sync>;

#[derive(Clone)]
pub struct Ways {
    pub offers: Offers,
    pub start: Do<Work>,
    pub check: Do<()>,
    pub remove: Do<()>,
}

#[cfg(not(test))]
impl Ways {
    fn real() -> Self {
        Self {
            offers: Arc::new(setup::offers),
            start: Arc::new(setup::start),
            check: Arc::new(setup::check),
            remove: Arc::new(setup::remove),
        }
    }
}

/// Another one is there, or one is gone.
pub struct Changed;

/// What can be done with each assistant, and what is done now. It belongs to the program, so no window that closes
/// stops an install.
pub struct Assistants {
    pub ways: Ways,
    offers: Option<Vec<Offer>>,
    reading: bool,
    again: bool,
    work: Option<Work>,
    stopping: bool,
    removing: Option<&'static str>,
    checking: bool,
    /// In seconds.
    pub checked: Option<i64>,
    came: BTreeMap<&'static str, Came>,
    accounts: BTreeMap<&'static str, Account>,
    prefs: &'static Mutex<Prefs>,
    _poll: Option<Task<()>>,
}

impl EventEmitter<Changed> for Assistants {}

struct Shared(Entity<Assistants>);

impl Global for Shared {}

pub fn assistants(cx: &mut App) -> Entity<Assistants> {
    if let Some(shared) = cx.try_global::<Shared>() {
        return shared.0.clone();
    }
    let new = cx.new(Assistants::new);
    cx.set_global(Shared(new.clone()));
    closing::look_before_closing("assistants", loss, cx);
    new
}

fn loss(cx: &mut App) -> Option<Loss> {
    let all = assistants(cx);
    let name = all.read(cx).at_work()?;
    Some(Loss {
        question: Confirm {
            title: "Stop and close?".into(),
            explain: format!("{name} is still being set up. Closing sysman stops that, and nothing is left half done.")
                .into(),
            action: "Stop and close",
            danger: false,
        },
        end: |cx| assistants(cx).update(cx, |all, cx| all.stop(cx)),
        over: |cx| {
            cx.try_global::<Shared>()
                .is_none_or(|all| all.0.read(cx).at_work().is_none())
        },
        in_dialog: true,
    })
}

#[cfg(not(test))]
fn preferences() -> &'static Mutex<Prefs> {
    crate::data::prefs::prefs()
}

/// Tests that run beside each other must not choose for one another.
#[cfg(test)]
fn preferences() -> &'static Mutex<Prefs> {
    let none = crate::data::prefs::default_path();
    Box::leak(Box::new(Mutex::new(Prefs::load(none))))
}

fn at_start() -> Ways {
    #[cfg(test)]
    return tests::nothing();
    #[cfg(not(test))]
    {
        #[cfg(debug_assertions)]
        if let Some(ways) = scene::ways() {
            return ways;
        }
        Ways::real()
    }
}

pub fn is_ready(offer: &Offer) -> bool {
    matches!(offer.step, Step::Ready | Step::Update)
}

pub fn is_here(offer: &Offer) -> bool {
    offer.program.is_some() || offer.installed.is_some()
}

impl Assistants {
    fn new(cx: &mut Context<Self>) -> Self {
        cx.on_app_quit(Self::quit).detach();
        let mut new = Self {
            ways: at_start(),
            offers: None,
            reading: false,
            again: false,
            work: None,
            stopping: false,
            removing: None,
            checking: false,
            checked: None,
            came: BTreeMap::new(),
            accounts: BTreeMap::new(),
            prefs: preferences(),
            _poll: None,
        };
        #[cfg(debug_assertions)]
        scene::set(&mut new, cx);
        if new.work.is_none()
            && let Some(work) = setup::running()
        {
            new.follow(work, cx);
        }
        new
    }

    fn quit(&mut self, cx: &mut Context<Self>) -> impl Future<Output = ()> + use<> {
        let work = self.work.clone();
        let over = work.map(|work| {
            work.stop();
            cx.background_executor().spawn(async move { work.wait() })
        });
        async move {
            if let Some(over) = over {
                over.await;
            }
        }
    }

    /// `None` until they were looked for.
    pub fn offers(&self) -> Option<&[Offer]> {
        self.offers.as_deref()
    }

    pub fn offer(&self, name: &str) -> Option<&Offer> {
        self.offers()?.iter().find(|o| o.name == name)
    }

    /// The one that is installed, connected or updated now.
    pub fn at_work(&self) -> Option<&'static str> {
        self.work.as_ref().map(Work::name)
    }

    pub fn progress(&self) -> Option<Progress> {
        self.work.as_ref().map(Work::progress)
    }

    pub fn stopping(&self) -> bool {
        self.stopping
    }

    pub fn removes(&self, name: &str) -> bool {
        self.removing == Some(name)
    }

    pub fn checking(&self) -> bool {
        self.checking
    }

    /// One after the other.
    pub fn busy(&self) -> bool {
        self.work.is_some() || self.removing.is_some()
    }

    pub fn came(&self, name: &str) -> Option<&Came> {
        self.came.get(name)
    }

    /// One that was set up since sysman was opened.
    pub fn just_ready(&self) -> Option<&'static str> {
        self.came
            .iter()
            .find(|(_, came)| **came == Came::Ready)
            .map(|(name, _)| *name)
    }

    pub fn account(&self, name: &str) -> Account {
        self.accounts.get(name).copied().unwrap_or_default()
    }

    pub fn next(&self, offer: &Offer) -> Option<Next> {
        Some(match offer.step {
            Step::Connect => Next::Connect,
            Step::Install => Next::Install,
            Step::Ready | Step::Update if self.account(offer.name) == Account::Missing => Next::SignIn,
            Step::Update => Next::Update,
            Step::Ready | Step::Problem(_) => return None,
        })
    }

    /// False also while it is not known.
    pub fn none_ready(&self) -> bool {
        self.offers().is_some_and(|all| !all.iter().any(is_ready))
    }

    /// The one that takes a single click, where there is one on this computer.
    pub fn to_connect(&self) -> Option<&Offer> {
        let first = self.first();
        let mut all = self.offers()?.iter().filter(|o| o.step == Step::Connect);
        let any = all.clone().next();
        all.find(|o| Some(o.name) == first.as_deref()).or(any)
    }

    /// The name of the one that Ask uses where more than one is ready.
    pub fn first(&self) -> Option<String> {
        self.prefs.lock().ok()?.get(FIRST)
    }

    pub fn set_first(&mut self, name: &str, cx: &mut Context<Self>) {
        self.keep(FIRST, &name);
        cx.notify();
    }

    /// Whether the line about assistants on the first page of Ask was sent away.
    pub fn closed(&self) -> bool {
        let closed = self.prefs.lock().ok().and_then(|p| p.get(CLOSED));
        closed.unwrap_or(false)
    }

    pub fn close(&mut self, cx: &mut Context<Self>) {
        self.keep(CLOSED, &true);
        cx.notify();
    }

    fn keep(&self, key: &str, value: &impl serde::Serialize) {
        if let Ok(mut prefs) = self.prefs.lock() {
            prefs.set(key, value);
        }
    }

    pub fn look(&mut self, cx: &mut Context<Self>) {
        if std::mem::replace(&mut self.reading, true) {
            self.again = true;
            return;
        }
        let offers = self.ways.offers.clone();
        let task = cx.background_executor().spawn(async move { offers() });
        cx.spawn(async move |this, cx| {
            let found = task.await;
            this.update(cx, |this, cx| {
                this.reading = false;
                this.take(found, cx);
                if std::mem::take(&mut this.again) {
                    this.look(cx);
                }
            })
            .ok();
        })
        .detach();
    }

    fn take(&mut self, found: Vec<Offer>, cx: &mut Context<Self>) {
        let ready = |all: &[Offer]| -> Vec<_> { all.iter().filter(|o| is_ready(o)).map(|o| o.name).collect() };
        let now = ready(&found);
        let before = self.offers.replace(found);
        if before.is_some_and(|before| ready(&before) != now) {
            cx.emit(Changed);
        }
        cx.notify();
    }

    /// The only place where something is fetched: the user pressed the button that says so.
    pub fn start(&mut self, name: &'static str, cx: &mut Context<Self>) {
        if self.busy() {
            return;
        }
        self.came.remove(name);
        match (self.ways.start)(name) {
            Ok(work) => self.follow(work, cx),
            Err(problem) => _ = self.came.insert(name, Came::Failed(problem)),
        }
        cx.notify();
    }

    pub fn follow(&mut self, work: Work, cx: &mut Context<Self>) {
        (self.work, self.stopping) = (Some(work.clone()), false);
        self._poll = Some(cx.spawn(async move |this, cx| {
            let mut shown = None;
            loop {
                let (progress, outcome) = (work.progress(), work.outcome());
                let over = outcome.is_some();
                if over || shown != Some(progress) {
                    shown = Some(progress);
                    let told = this.update(cx, |this, cx| {
                        if let Some(outcome) = outcome {
                            this.over(work.name(), outcome, cx);
                        }
                        cx.notify();
                    });
                    if over || told.is_err() {
                        return;
                    }
                }
                cx.background_executor().timer(POLL).await;
            }
        }));
    }

    fn over(&mut self, name: &'static str, outcome: Outcome, cx: &mut Context<Self>) {
        (self.work, self.stopping) = (None, false);
        let came = match outcome {
            Outcome::Done => Came::Ready,
            Outcome::Stopped => Came::Stopped,
            Outcome::Failed(problem) => Came::Failed(problem),
        };
        if came == Came::Ready {
            cx.emit(Changed);
        }
        self.came.insert(name, came);
        self.look(cx);
    }

    pub fn stop(&mut self, cx: &mut Context<Self>) {
        if let Some(work) = &self.work {
            work.stop();
            self.stopping = true;
            cx.notify();
        }
    }

    /// Looks again which there are, and starts each that is ready for a moment to see whether it answers.
    pub fn check(&mut self, cx: &mut Context<Self>) {
        if self.busy() || std::mem::replace(&mut self.checking, true) {
            return;
        }
        let ways = self.ways.clone();
        let task = cx.background_executor().spawn(async move {
            let found = (ways.offers)();
            let ready = found.iter().filter(|o| is_ready(o));
            let answers: Vec<_> = ready.map(|o| (o.name, (ways.check)(o.name))).collect();
            (found, answers)
        });
        cx.spawn(async move |this, cx| {
            let (found, answers) = task.await;
            this.update(cx, |this, cx| {
                (this.checking, this.checked) = (false, Some(now_us() as i64 / 1_000_000));
                this.came.clear();
                for (name, answer) in answers {
                    match answer {
                        // neither says anything about the assistant itself
                        Ok(()) | Err(Problem::NotOffered | Problem::Busy) => {}
                        Err(problem) => _ = this.came.insert(name, Came::Silent(problem)),
                    }
                }
                this.take(found, cx);
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// After the user agreed.
    pub fn remove(&mut self, name: &'static str, cx: &mut Context<Self>) {
        if self.busy() {
            return;
        }
        let installed = self.offer(name).and_then(|o| o.installed.as_ref());
        let connector_only = installed.is_some_and(|i| i.connector_only);
        self.removing = Some(name);
        let remove = self.ways.remove.clone();
        let task = cx.background_executor().spawn(async move { remove(name) });
        cx.spawn(async move |this, cx| {
            let went = task.await;
            this.update(cx, |this, cx| {
                this.removing = None;
                let came = match went {
                    Ok(()) => Came::Removed { connector_only },
                    Err(problem) => Came::NotRemoved(problem),
                };
                this.came.insert(name, came);
                cx.emit(Changed);
                this.look(cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// Does nothing yet: opening the assistant's own way to sign in belongs here.
    pub fn sign_in(&mut self, _name: &'static str, _: &mut Context<Self>) {}
}
