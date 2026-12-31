use std::collections::{BTreeSet, HashSet};
use std::mem;
use std::path::PathBuf;
use std::sync::mpsc::TryRecvError;
use std::time::{Duration, Instant, SystemTime};

use gpui::{AnyWindowHandle, App, AppContext, Context, Entity, Global, Task, Window};
use gpui_component::WindowExt;

use crate::data::free_space::clear::{Clearing, Done, NotAgreed, Outcome, Plan, Progress, Summary, Yes};
use crate::data::free_space::{self, Disk, Event, Item, Removal, Run, Thrown};
use crate::screens::help;
use crate::ui::shell;
use crate::ui::widgets::confirm::Confirm;

const TICK: Duration = Duration::from_millis(100);
/// The collector writes down the free space every 30 seconds.
const RECORDED: Duration = Duration::from_secs(35);

type Began = Result<Clearing, Box<NotAgreed>>;

pub(super) struct Source {
    pub look: Box<dyn Fn() -> Run>,
    pub begin: Box<dyn Fn(Plan, Vec<Yes>) -> Began>,
}

impl Source {
    #[cfg(test)]
    fn here() -> Self {
        // a test must never look at or clear what is really here
        Self {
            look: Box::new(|| free_space::made_up::run(free_space::made_up::disk(9.), vec![], true)),
            begin: Box::new(|_, _| unreachable!("a test begins only its own")),
        }
    }

    #[cfg(not(test))]
    fn here() -> Self {
        #[cfg(debug_assertions)]
        if let Some(scene) = free_space::made_up::scene() {
            return Self {
                look: Box::new(move || free_space::made_up::look(&scene)),
                begin: Box::new(free_space::clear::made_up::begin),
            };
        }
        Self {
            look: Box::new(free_space::start),
            begin: Box::new(free_space::clear::start),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Look {
    Never,
    Going(Instant),
    Done {
        at: SystemTime,
        took: Duration,
        stopped: bool,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub(super) enum Turn {
    Waits,
    Now(Instant),
    Done(Done),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Stopping {
    AfterThis,
    Now,
}

/// A plan being carried out, or its result until the person puts it away.
pub(super) struct Work {
    clearing: Clearing,
    pub turns: Vec<Turn>,
    pub stopping: Option<Stopping>,
    pub summary: Option<Summary>,
    /// It ended without saying how, so nothing more is known.
    pub lost: bool,
}

impl Work {
    pub fn plan(&self) -> &Plan {
        self.clearing.plan()
    }

    pub fn going(&self) -> bool {
        self.summary.is_none() && !self.lost
    }

    /// The number of the step at work, from 1.
    pub fn at(&self) -> usize {
        let done = self.turns.iter().filter(|t| matches!(t, Turn::Done(_))).count();
        (done + 1).min(self.turns.len())
    }

    /// What the Trash could not take, to be asked about anew.
    pub fn for_good(&self) -> Vec<Item> {
        let done = self.turns.iter().filter_map(|t| match t {
            Turn::Done(done) => done.for_good.as_deref().cloned(),
            _ => None,
        });
        done.collect()
    }

    pub fn too_full(&self) -> bool {
        let full = |t: &Turn| matches!(t, Turn::Done(done) if done.too_full());
        self.turns.iter().any(full)
    }

    /// The folders that are in the Trash now.
    fn in_trash(&self) -> impl Iterator<Item = &PathBuf> {
        let turns = self.plan().steps().iter().zip(&self.turns);
        turns.flat_map(|(step, turn)| {
            let went = match turn {
                Turn::Done(done) if step.undo() && matches!(done.outcome, Outcome::InTrash | Outcome::Partly) => {
                    Some(done)
                }
                _ => None,
            };
            let stayed = move |p: &&PathBuf| went.is_some_and(|d| !d.left.iter().any(|l| l.0 == **p));
            step.paths.iter().filter(stayed)
        })
    }

    fn take(&mut self, event: Progress) {
        match event {
            Progress::Started(i) => self.turns[i] = Turn::Now(Instant::now()),
            Progress::Done(i, done) => self.turns[i] = Turn::Done(done),
            Progress::Finished(summary) => self.summary = Some(summary),
        }
    }
}

/// What was found and what is ticked. It outlives the page, so that leaving it stops nothing.
pub(super) struct Store {
    pub source: Source,
    pub home: Option<Disk>,
    pub items: Vec<Item>,
    pub look: Look,
    run: Option<Run>,
    ticked: BTreeSet<String>,
    /// What was moved to the Trash with the word that it can be put back.
    promised: HashSet<PathBuf>,
    pub work: Option<Work>,
    window: Option<AnyWindowHandle>,
    closing: bool,
    _poll: Option<Task<()>>,
}

struct Shared(Entity<Store>);

impl Global for Shared {}

pub(super) fn store(cx: &mut App) -> Entity<Store> {
    if let Some(shared) = cx.try_global::<Shared>() {
        return shared.0.clone();
    }
    let new = cx.new(|_| Store {
        source: Source::here(),
        home: None,
        items: vec![],
        look: Look::Never,
        run: None,
        ticked: BTreeSet::new(),
        promised: HashSet::new(),
        work: None,
        window: None,
        closing: false,
        _poll: None,
    });
    cx.set_global(Shared(new.clone()));
    new
}

/// What is there without asking for it, so that another screen starts no look.
pub(super) fn known(cx: &App) -> Option<&Entity<Store>> {
    cx.try_global::<Shared>().map(|s| &s.0)
}

impl Store {
    pub fn looking(&self) -> bool {
        matches!(self.look, Look::Going(_))
    }

    pub fn clearing(&self) -> bool {
        self.work.as_ref().is_some_and(Work::going)
    }

    pub fn look(&mut self, cx: &mut Context<Self>) {
        if self.looking() || self.clearing() {
            return;
        }
        self.items.clear();
        self.ticked.clear();
        self.run = Some((self.source.look)());
        self.look = Look::Going(Instant::now());
        self.poll(cx);
        cx.notify();
    }

    pub fn stop_looking(&mut self, cx: &mut Context<Self>) {
        if let Look::Going(since) = self.look {
            self.looked(since, true, cx);
        }
    }

    fn looked(&mut self, since: Instant, stopped: bool, cx: &mut Context<Self>) {
        self.run = None;
        self.look = Look::Done {
            at: SystemTime::now(),
            took: since.elapsed(),
            stopped,
        };
        cx.notify();
    }

    /// Nothing can be ticked while lines still move, or while something is being cleared.
    pub fn may_tick(&self) -> bool {
        matches!(self.look, Look::Done { .. }) && !self.clearing()
    }

    pub fn is_ticked(&self, id: &str) -> bool {
        self.ticked.contains(id)
    }

    pub fn tick(&mut self, id: &str, on: bool, cx: &mut Context<Self>) {
        let can = |i: &Item| i.id == id && i.can_tick();
        if !on {
            self.ticked.remove(id);
        } else if self.may_tick() && self.items.iter().any(can) {
            self.ticked.insert(id.into());
        }
        cx.notify();
    }

    pub fn untick_all(&mut self, cx: &mut Context<Self>) {
        self.ticked.clear();
        cx.notify();
    }

    pub fn promised(&self, thrown: &Thrown) -> bool {
        thrown.from.as_ref().is_some_and(|from| self.promised.contains(from))
    }

    /// The Trash whose emptying makes room for what it refused.
    pub fn trash_in_the_way(&self) -> Vec<Item> {
        let Some(work) = self.work.as_ref().filter(|w| w.too_full()) else {
            return vec![];
        };
        let refused = work.for_good();
        let on = |a: &Item, b: &Item| a.disk.as_ref().zip(b.disk.as_ref()).is_some_and(|(a, b)| a.same(b));
        let helps = |i: &&Item| i.removal == Removal::Empty && i.can_tick() && refused.iter().any(|r| on(i, r));
        self.items.iter().filter(helps).cloned().collect()
    }

    pub fn ticked(&self) -> impl Iterator<Item = &Item> {
        self.items.iter().filter(|i| self.ticked.contains(&i.id))
    }

    /// `Err` gives the plan back with why nothing was begun.
    pub fn begin(
        &mut self,
        plan: Plan,
        yes: Vec<Yes>,
        window: AnyWindowHandle,
        cx: &mut Context<Self>,
    ) -> Result<(), Box<NotAgreed>> {
        let clearing = (self.source.begin)(plan, yes)?;
        self.work = Some(Work {
            turns: clearing.plan().steps().iter().map(|_| Turn::Waits).collect(),
            clearing,
            stopping: None,
            summary: None,
            lost: false,
        });
        self.ticked.clear();
        self.window = Some(window);
        self.poll(cx);
        cx.notify();
        Ok(())
    }

    pub fn stop(&mut self, how: Stopping, cx: &mut Context<Self>) {
        if let Some(work) = self.work.as_mut().filter(|w| w.going()) {
            match how {
                Stopping::AfterThis => work.clearing.stop_after_this(),
                Stopping::Now => work.clearing.stop_now(),
            }
            work.stopping = Some(how);
            cx.notify();
        }
    }

    /// Puts a result away; what is still being done stays.
    pub fn put_away(&mut self, cx: &mut Context<Self>) {
        self.work.take_if(|w| !w.going());
        cx.notify();
    }

    fn poll(&mut self, cx: &mut Context<Self>) {
        self._poll = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(TICK).await;
                let Ok((more, window)) = this.update(cx, |this, cx| (this.read(cx), this.window)) else {
                    return;
                };
                if let Some(window) = window {
                    window.update(cx, |_, window, cx| guard(&this, window, cx)).ok();
                }
                if !more {
                    return;
                }
            }
        }));
    }

    /// Whether there is more to come.
    fn read(&mut self, cx: &mut Context<Self>) -> bool {
        let mut changed = false;
        if let (Look::Going(since), Some(run)) = (self.look, &self.run) {
            let mut over = false;
            loop {
                match run.events.try_recv() {
                    Ok(Event::Home(disk)) => self.home = Some(disk),
                    Ok(Event::Item(item)) => self.items.push(*item),
                    Ok(Event::Done) | Err(TryRecvError::Disconnected) => over = true,
                    Err(TryRecvError::Empty) => break,
                }
                changed = true;
                if over {
                    break;
                }
            }
            if changed {
                self.items.sort_by_key(|i| std::cmp::Reverse(i.bytes.map(|b| b.max(1))));
            }
            if over {
                self.looked(since, false, cx);
            }
            changed |= second(since);
        }
        let mut ended = false;
        if let Some(work) = self.work.as_mut().filter(|w| w.going()) {
            loop {
                match work.clearing.events.try_recv() {
                    Ok(event) => work.take(event),
                    Err(TryRecvError::Disconnected) => work.lost = work.summary.is_none(),
                    Err(TryRecvError::Empty) => break,
                }
                changed = true;
                if !work.going() {
                    ended = true;
                    break;
                }
            }
            let turn = work.turns.iter().find_map(|t| match t {
                Turn::Now(since) => Some(*since),
                _ => None,
            });
            changed |= turn.is_some_and(second);
        }
        if ended {
            self.promised.extend(self.work.iter().flat_map(Work::in_trash).cloned());
            self.ended(cx);
        }
        if changed {
            cx.notify();
        }
        self.looking() || self.clearing()
    }

    /// What was found before is no longer so, here and wherever the space of the disk is shown.
    fn ended(&mut self, cx: &mut Context<Self>) {
        if self.closing {
            return;
        }
        self.look(cx);
        cx.spawn(async move |_, cx| {
            for after in [Duration::ZERO, RECORDED] {
                cx.background_executor().timer(after).await;
                cx.update(shell::space_changed);
            }
        })
        .detach();
    }
}

/// Whether another whole second has passed, for a text that counts them.
fn second(since: Instant) -> bool {
    since.elapsed().subsec_millis() < TICK.as_millis() as u32
}

/// The window has one place for this question, so it is Ask's again once nothing is being cleared.
fn guard(store: &gpui::WeakEntity<Store>, window: &mut Window, cx: &mut App) {
    let Some(store) = store.upgrade() else { return };
    if !store.read(cx).clearing() {
        let closing = store.update(cx, |s, _| {
            s.window = None;
            mem::take(&mut s.closing)
        });
        if closing {
            window.remove_window();
        } else {
            help::ask_before_closing(window, cx);
        }
        return;
    }
    window.on_window_should_close(cx, move |window, cx| {
        if store.read(cx).clearing() {
            ask_to_close(&store, window, cx);
        }
        !store.read(cx).clearing()
    });
}

fn ask_to_close(store: &Entity<Store>, window: &mut Window, cx: &mut App) {
    let store = store.clone();
    window.close_all_dialogs(cx);
    Confirm {
        title: "Close sysman while it clears?".into(),
        explain: "What is done stays done. The one at work is stopped part of the way, and nothing after it is \
                  begun. sysman closes as soon as that is over."
            .into(),
        action: "Stop and close",
        danger: false,
    }
    .ask(
        move |window, cx| {
            store.update(cx, |s, cx| {
                s.closing = s.clearing();
                s.stop(Stopping::Now, cx);
            });
            if !store.read(cx).closing {
                window.remove_window();
            }
        },
        window,
        cx,
    );
}
