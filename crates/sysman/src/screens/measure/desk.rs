use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{
    App, AppContext, Context, Entity, EventEmitter, FollowMode, Global, ListAlignment, ListState, SharedString, Task,
    px,
};

use super::model::{Example, Form, Line, printed, short};
use crate::charts::format::span;
use crate::data::measure::history::{History, Kept};
use crate::data::measure::{self, Event, Measured, Numbers, Report, Run, Shown};
use crate::ui::closing::Loss;
use crate::ui::widgets::confirm::Confirm;

/// The engine ends all by itself a few seconds after it asked; before that there is time for this one.
const PATIENCE: Duration = Duration::from_secs(2);
const TICK: Duration = Duration::from_millis(250);
const OVERDRAW: f32 = 200.;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stopping {
    No,
    Asked,
    /// It was asked a while ago and is still there.
    Late,
}

pub struct Going {
    pub command: String,
    pub folder: PathBuf,
    pub run: u32,
    pub of: u32,
    pub warm_up: bool,
    pub done: Vec<Duration>,
    pub time: Duration,
    pub told: Instant,
    pub now: Option<Numbers>,
    pub stopping: Stopping,
}

impl Going {
    /// The engine tells the time once a second only.
    pub fn took(&self) -> Duration {
        self.time + self.told.elapsed()
    }
}

pub struct Outcome {
    pub command: String,
    pub folder: PathBuf,
    pub report: Report,
    /// `None` when not one run was counted.
    pub kept: Option<Kept>,
    /// Whether what is left was asked to end.
    pub ending: bool,
}

pub struct Printed {
    pub list: ListState,
    pub lines: Rc<Vec<Line>>,
    pub shown: Shown,
    pub follows: bool,
}

impl Printed {
    fn new() -> Self {
        let this = Self {
            list: ListState::new(0, ListAlignment::Top, px(OVERDRAW)),
            lines: Rc::default(),
            shown: Shown::default(),
            follows: true,
        };
        this.list.set_follow_mode(FollowMode::Tail);
        this
    }

    fn show(&mut self, shown: Shown) {
        if shown == self.shown {
            return;
        }
        let lines = printed(&shown);
        let same = self.lines.iter().zip(&lines).take_while(|(a, b)| a == b).count();
        self.list.splice(same..self.lines.len(), lines.len() - same);
        (self.lines, self.shown) = (lines.into(), shown);
    }

    pub fn follow(&mut self, follow: bool) {
        self.follows = follow;
        self.list
            .set_follow_mode(if follow { FollowMode::Tail } else { FollowMode::Normal });
        if follow {
            self.list.scroll_to_end();
        }
    }
}

/// What a screen reader is told.
pub struct Said(pub String);

/// The command that runs and what is known of others. It belongs to the program, so leaving the page stops nothing.
pub struct Desk {
    pub form: Form,
    /// Changes when the fields have to take the form anew.
    pub filled: u64,
    pub problem: Option<SharedString>,
    pub going: Option<Going>,
    pub outcome: Option<Outcome>,
    pub printed: Printed,
    run: Option<Run>,
    history: Arc<History>,
    /// The newest first.
    pub earlier: Rc<Vec<Kept>>,
    pub trouble: Option<SharedString>,
    /// The two to compare, by their ids.
    pub chosen: Vec<u64>,
    pub deleted: Option<(usize, Kept)>,
    _pump: Option<Task<()>>,
    _clock: Option<Task<()>>,
    _patience: Option<Task<()>>,
    _saving: Option<Task<()>>,
}

impl EventEmitter<Said> for Desk {}

struct Shared(Entity<Desk>);

impl Global for Shared {}

pub fn desk(cx: &mut App) -> Entity<Desk> {
    if let Some(shared) = cx.try_global::<Shared>() {
        return shared.0.clone();
    }
    let home = std::env::var_os("HOME").map_or_else(|| "/".into(), PathBuf::from);
    let new = cx.new(|_| Desk::new(home));
    cx.set_global(Shared(new.clone()));
    new
}

/// What closing the window would end.
pub fn loss(cx: &mut App) -> Option<Loss> {
    let desk = desk(cx);
    let going = desk.read(cx).going.as_ref()?;
    Some(Loss {
        question: Confirm {
            title: "Stop the command and close?".into(),
            explain: format!(
                "“{}” is still running. Closing sysman ends it and all it started at once, which can lose what it \
                 was writing.",
                short(&going.command)
            )
            .into(),
            action: "Stop and close",
            danger: false,
        },
        end: |cx| self::desk(cx).update(cx, |desk, cx| desk.give_up(cx)),
    })
}

impl Desk {
    fn new(folder: PathBuf) -> Self {
        Self {
            form: Form::of(folder),
            filled: 0,
            problem: None,
            going: None,
            outcome: None,
            printed: Printed::new(),
            run: None,
            history: Arc::new(History::own()),
            earlier: Rc::default(),
            trouble: None,
            chosen: Vec::new(),
            deleted: None,
            _pump: None,
            _clock: None,
            _patience: None,
            _saving: None,
        }
    }

    #[cfg(test)]
    pub fn keep_in(&mut self, history: History, cx: &mut Context<Self>) {
        self.history = Arc::new(history);
        self.read_again(cx);
    }

    /// Only a press of the user on the button or its key may lead here.
    pub fn start(&mut self, cx: &mut Context<Self>) {
        if self.going.is_some() || self.form.empty() {
            return;
        }
        let command = self.form.command.clone();
        let started = self
            .form
            .asked()
            .and_then(|(folder, options)| Ok((measure::start(&command, &folder, options)?, folder, options)));
        cx.notify();
        let (run, folder, options) = match started {
            Ok(started) => started,
            Err(why) => {
                self.problem = Some(why.into());
                return;
            }
        };
        self.problem = None;
        self.outcome = None;
        self.chosen.clear();
        self.printed = Printed::new();
        self.going = Some(Going {
            command,
            folder,
            run: 1,
            of: options.runs,
            warm_up: options.warm_up,
            done: Vec::new(),
            time: Duration::ZERO,
            told: Instant::now(),
            now: None,
            stopping: Stopping::No,
        });
        self._clock = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(TICK).await;
                let going = this.update(cx, |this, cx| {
                    cx.notify();
                    this.going.is_some()
                });
                if !going.unwrap_or(false) {
                    return;
                }
            }
        }));
        let events = run.events.clone();
        self.run = Some(run);
        cx.emit(Said("The command is running".into()));
        self._pump = Some(cx.spawn(async move |this, cx| {
            while let Ok(first) = events.recv().await {
                let taken = this.update(cx, |this, cx| {
                    let mut all = vec![first];
                    all.extend(std::iter::from_fn(|| events.try_recv().ok()));
                    if let Some(run) = &this.run {
                        this.printed.show(run.output());
                    }
                    all.into_iter().for_each(|event| this.take(event, cx));
                    cx.notify();
                });
                if taken.is_err() {
                    return;
                }
            }
        }));
    }

    fn take(&mut self, event: Event, cx: &mut Context<Self>) {
        match (event, &mut self.going) {
            (Event::Started { run, of, warm_up }, Some(going)) => {
                (going.run, going.of, going.warm_up) = (run, of, warm_up);
                (going.time, going.told, going.now) = (Duration::ZERO, Instant::now(), None);
            }
            (Event::Live { time, numbers }, Some(going)) => {
                (going.time, going.told, going.now) = (time, Instant::now(), Some(numbers));
            }
            (Event::Measured(Measured { time, .. }), Some(going)) if !going.warm_up => going.done.push(time),
            (Event::Finished(report), _) => self.finish(report, cx),
            (Event::LeftEnded(still), _) => {
                if let Some(outcome) = &mut self.outcome {
                    outcome.ending = false;
                    outcome.report.left = still;
                    if outcome.report.left.is_empty() {
                        self.run = None;
                        cx.emit(Said("What it started has ended".into()));
                    }
                }
            }
            _ => {}
        }
    }

    fn finish(&mut self, report: Report, cx: &mut Context<Self>) {
        let Some(going) = self.going.take() else { return };
        self._patience = None;
        if report.left.is_empty() {
            self.run = None;
        }
        let kept = Kept::of(&going.command, &going.folder, &report);
        cx.emit(Said(match &kept {
            Some(kept) => format!(
                "Finished after {}. {}",
                span(kept.time.middle as f64 / 1e6),
                kept.ended.words()
            ),
            None => format!("Nothing was measured. {}", report.cut.as_deref().unwrap_or_default()),
        }));
        if let Some(kept) = kept.clone() {
            self.change(move |history| history.add(kept), cx);
        }
        self.outcome = Some(Outcome {
            command: going.command,
            folder: going.folder,
            report,
            kept,
            ending: false,
        });
    }

    pub fn stop(&mut self, cx: &mut Context<Self>) {
        let (Some(run), Some(going)) = (&self.run, &mut self.going) else {
            return;
        };
        if going.stopping != Stopping::No {
            return;
        }
        run.stop();
        going.stopping = Stopping::Asked;
        self._patience = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(PATIENCE).await;
            this.update(cx, |this, cx| {
                if let Some(going) = &mut this.going {
                    going.stopping = Stopping::Late;
                    cx.notify();
                }
            })
            .ok();
        }));
        cx.notify();
    }

    pub fn stop_now(&mut self) {
        if let Some(run) = &self.run {
            run.stop_now();
        }
    }

    pub fn end_left(&mut self, cx: &mut Context<Self>) {
        if let (Some(run), Some(outcome)) = (&self.run, &mut self.outcome) {
            run.stop();
            outcome.ending = true;
            cx.notify();
        }
    }

    /// Development aid: `SYSMAN_DEV_MEASURE` holds runs, folder and command with `|` between. It starts nothing.
    #[cfg(debug_assertions)]
    pub fn fill_for_a_picture(&mut self) {
        let Ok(text) = std::env::var("SYSMAN_DEV_MEASURE") else {
            return;
        };
        let mut parts = text.splitn(3, '|');
        let (Some(runs), Some(folder), Some(command)) = (parts.next(), parts.next(), parts.next()) else {
            return;
        };
        self.form.runs = runs.parse().ok();
        self.form.folder = folder.into();
        self.form.command = command.into();
    }

    fn give_up(&mut self, cx: &mut Context<Self>) {
        (self.run, self._pump, self.going) = (None, None, None);
        cx.notify();
    }

    pub fn begin(&mut self, example: &Example, cx: &mut Context<Self>) {
        self.form.command = example.command.into();
        self.form.runs = Some(example.runs);
        self.form.warm_up = false;
        self.fill(cx);
    }

    /// Fills in the fields and starts nothing. A command that lost its password is not the same any more.
    pub fn again(&mut self, id: u64, cx: &mut Context<Self>) {
        let kept = self.earlier.iter().find(|kept| kept.id == id && kept.whole);
        if let Some(kept) = kept.cloned() {
            self.form.fill(&kept);
            self.fill(cx);
        }
    }

    fn fill(&mut self, cx: &mut Context<Self>) {
        self.problem = None;
        self.filled += 1;
        cx.notify();
    }

    pub fn choose(&mut self, id: u64, on: bool, cx: &mut Context<Self>) {
        self.chosen.retain(|chosen| *chosen != id);
        if on {
            self.chosen.push(id);
            if self.chosen.len() > 2 {
                self.chosen.remove(0);
            }
        }
        cx.notify();
    }

    /// The result that is shown and an earlier run.
    pub fn beside_result(&mut self, id: u64, cx: &mut Context<Self>) {
        let result = self
            .earlier
            .iter()
            .find(|kept| self.is_result(kept))
            .map(|kept| kept.id);
        self.chosen = result.into_iter().chain([id]).collect();
        cx.notify();
    }

    /// The older of the two first.
    pub fn compared(&self) -> Option<[&Kept; 2]> {
        let at = |id: &u64| self.earlier.iter().position(|kept| kept.id == *id);
        let [a, b] = self.chosen[..] else { return None };
        let (a, b) = (at(&a)?, at(&b)?);
        Some([a.max(b), a.min(b)].map(|at| &self.earlier[at]))
    }

    /// Whether it is the result that is shown. Its id grows when another run has the same.
    pub fn is_result(&self, kept: &Kept) -> bool {
        let now = self.outcome.as_ref().and_then(|outcome| outcome.kept.as_ref());
        now.is_some_and(|now| kept.same_command(now) && kept.time == now.time && kept.id >= now.id)
    }

    /// The last earlier run of the command that was just measured.
    pub fn before(&self) -> Option<&Kept> {
        let now = self.outcome.as_ref()?.kept.as_ref()?;
        let mut all = self.earlier.iter();
        all.find(|kept| kept.same_command(now) && !self.is_result(kept))
    }

    /// Whether it is an earlier run of what is in the fields or was just measured.
    pub fn is_same(&self, kept: &Kept) -> bool {
        let folder = self.form.place().ok();
        let now = self.outcome.as_ref();
        let now = now.filter(|o| o.command == self.form.command && Some(&o.folder) == folder.as_ref());
        match now.and_then(|o| o.kept.as_ref()) {
            Some(now) => now.same_command(kept),
            None => kept.command == self.form.command && folder.as_ref() == Some(&kept.folder),
        }
    }

    pub fn read_again(&mut self, cx: &mut Context<Self>) {
        self.change(History::read, cx);
    }

    pub fn delete(&mut self, id: u64, cx: &mut Context<Self>) {
        let Some(at) = self.earlier.iter().position(|kept| kept.id == id) else {
            return;
        };
        self.deleted = Some((at, self.earlier[at].clone()));
        self.chosen.retain(|chosen| *chosen != id);
        self.change(move |history| history.remove(id), cx);
    }

    pub fn undo(&mut self, cx: &mut Context<Self>) {
        if let Some((at, kept)) = self.deleted.take() {
            self.change(move |history| history.put_back(kept, at), cx);
        }
    }

    pub fn delete_all(&mut self, cx: &mut Context<Self>) {
        self.deleted = None;
        self.chosen.clear();
        self.change(History::remove_all, cx);
    }

    fn change(
        &mut self,
        what: impl FnOnce(&History) -> Result<Vec<Kept>, String> + Send + 'static,
        cx: &mut Context<Self>,
    ) {
        let (before, history) = (self._saving.take(), self.history.clone());
        self._saving = Some(cx.spawn(async move |this, cx| {
            // one after the other, so that the list that comes last is the newest
            if let Some(before) = before {
                before.await;
            }
            let all = cx.background_spawn(async move { what(&history) }).await;
            this.update(cx, |this, cx| {
                match all {
                    Ok(all) => (this.earlier, this.trouble) = (all.into(), None),
                    Err(why) => this.trouble = Some(why.into()),
                }
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }
}
