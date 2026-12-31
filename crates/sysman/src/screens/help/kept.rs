use std::time::Duration;

use async_channel::{Receiver, Sender};
use gpui::{AppContext, Context, Task};

use super::asking::Asking;
use super::assistant::{Assistant, Offer, Talking};
use super::tray::Tray;
use crate::data::asks::{self, Saved, Talk};
use crate::data::logs::now_us;

/// Between two saves of what an assistant is still writing.
pub const EVERY: Duration = Duration::from_secs(2);
/// Of answers with all that sysman knows of them, in all conversations together.
const LIVE_ANSWERS: usize = 20;

/// A conversation that is not on the page.
#[derive(Default)]
pub struct Aside {
    pub talk: Asking,
    pub talking: Option<Talking>,
    pub offer: Option<Offer>,
    pub tray: Tray,
}

impl Aside {
    pub fn of(talk: Talk) -> Self {
        Self {
            talk: Asking::of(talk),
            ..Self::default()
        }
    }

    fn is_busy(&self) -> bool {
        let runs = self.talking.as_ref().is_some_and(|t| t.ending().is_none());
        let waits = !self.tray.entries.is_empty();
        runs || waits || self.talk.saving || self.talk.asked.iter().any(|a| !a.done)
    }
}

enum Job {
    Save(Talk),
    Read(String),
    Remove(String),
    Rename(String, String),
    Over(Sender<()>),
}

enum Came {
    Kept,
    Off,
    Gone,
    /// Another program saved it since: as it is now.
    Changed(Talk),
}

enum Done {
    Saved(Talk, Result<Came, String>),
    Read(String, Result<Talk, String>),
    Changed(Result<(), String>),
}

impl Job {
    fn run(self) -> Option<Done> {
        Some(match self {
            Self::Save(talk) => {
                let came = save(&talk);
                Done::Saved(talk, came)
            }
            Self::Read(id) => {
                let read = asks::read(&id);
                Done::Read(id, read)
            }
            Self::Remove(id) => Done::Changed(asks::remove(&id)),
            Self::Rename(id, title) => Done::Changed(asks::rename(&id, &title)),
            Self::Over(tell) => {
                tell.try_send(()).ok();
                return None;
            }
        })
    }
}

fn save(talk: &Talk) -> Result<Came, String> {
    Ok(match asks::save(talk)? {
        Saved::Kept => Came::Kept,
        Saved::Off => Came::Off,
        Saved::Gone => Came::Gone,
        Saved::Changed => Came::Changed(asks::read(talk.id())?),
    })
}

/// All that touches the disk goes through here, one after the other: a deleted conversation is not saved again.
pub struct Desk {
    jobs: Sender<Job>,
    _listen: Task<()>,
}

impl Desk {
    pub fn new(cx: &mut Context<Assistant>) -> Self {
        let (jobs, next) = async_channel::unbounded::<Job>();
        let (tell, told): (_, Receiver<Done>) = async_channel::unbounded();
        cx.background_spawn(async move {
            while let Ok(job) = next.recv().await {
                if let Some(done) = job.run() {
                    tell.try_send(done).ok();
                }
            }
        })
        .detach();
        let listen = cx.spawn(async move |this, cx| {
            while let Ok(done) = told.recv().await {
                if this.update(cx, |this, cx| this.done(done, cx)).is_err() {
                    return;
                }
            }
        });
        Self { jobs, _listen: listen }
    }

    fn put(&self, job: Job) {
        self.jobs.try_send(job).ok();
    }

    pub fn read(&self, id: &str) {
        self.put(Job::Read(id.to_owned()));
    }

    pub fn remove(&self, id: &str) {
        self.put(Job::Remove(id.to_owned()));
    }

    pub fn rename(&self, id: &str, title: &str) {
        self.put(Job::Rename(id.to_owned(), title.to_owned()));
    }
}

impl Assistant {
    pub(super) fn conversation(&mut self, id: &str) -> Option<(&mut Asking, Option<&mut Talking>)> {
        if self.talk.id() == Some(id) {
            return Some((&mut self.talk, self.talking.as_mut()));
        }
        let aside = self.aside.iter_mut().find(|a| a.talk.id() == Some(id))?;
        Some((&mut aside.talk, aside.talking.as_mut()))
    }

    /// Soon, with all that is in it by then. Does nothing when there is nothing new.
    pub fn save(&mut self, id: &str) {
        let on = (self.keeps)();
        let Some((talk, talking)) = self.conversation(id) else {
            return;
        };
        talk.write_down(talking);
        if !on {
            return talk.leave_out();
        }
        if talk.saving {
            talk.again = true;
        } else if let Some(copy) = talk.unsaved() {
            talk.saving = true;
            self.desk.put(Job::Save(copy));
        }
    }

    pub fn save_shown(&mut self) {
        if let Some(id) = self.talk.id().map(str::to_owned) {
            self.save(&id);
        }
    }

    fn done(&mut self, done: Done, cx: &mut Context<Self>) {
        match done {
            Done::Saved(copy, came) => self.saved(&copy, came),
            Done::Read(id, read) => {
                if self.opening.take_if(|wanted| *wanted == id).is_some() {
                    match read {
                        Ok(talk) => self.opened(talk, cx),
                        Err(why) => self.trouble = Some(why),
                    }
                }
            }
            Done::Changed(went) => {
                self.changes += 1;
                self.trouble = went.err().or(self.trouble.take());
            }
        }
        cx.notify();
    }

    fn saved(&mut self, copy: &Talk, came: Result<Came, String>) {
        let id = copy.id().to_owned();
        let Some((talk, talking)) = self.conversation(&id) else {
            return;
        };
        talk.saving = false;
        let mut again = std::mem::take(&mut talk.again);
        let mut why = None;
        match came {
            Ok(Came::Kept) => talk.saved = Some(copy.asks.clone()),
            Ok(Came::Off) => talk.leave_out(),
            Ok(Came::Gone) => {
                talk.begin_anew(now_us());
                again = true;
            }
            Ok(Came::Changed(theirs)) => {
                talk.write_down(talking);
                talk.join(theirs);
                again = true;
            }
            Err(e) => why = Some(e),
        }
        let kept = talk.saved.is_some() && why.is_none();
        let now = talk.id().map(str::to_owned);
        if kept {
            self.changes += 1;
            (self.trouble, self.told) = (None, None);
        }
        if why.is_some() && why != self.told {
            (self.trouble, self.told) = (why.clone(), why);
        }
        if let Some(id) = now.filter(|_| again) {
            self.save(&id);
        }
        self.let_go();
    }

    /// What is on the disk is read again from there; the newest answers stay as they are.
    pub(super) fn let_go(&mut self) {
        self.aside
            .retain(|a| a.is_busy() || a.talk.saved.is_some() && a.talk.live() > 0);
        let all = |this: &Self| this.talk.live() + this.aside.iter().map(|a| a.talk.live()).sum::<usize>();
        while all(self) > LIVE_ANSWERS {
            if let Some(at) = self.aside.iter().position(|a| !a.is_busy()) {
                self.aside.remove(at);
                continue;
            }
            self.talk.write_down(self.talking.as_mut());
            if !self.talk.only_text_of_the_oldest() {
                return;
            }
        }
    }

    /// Ends the assistant of whatever conversation, and keeps what was said.
    pub(super) fn end_talking(&mut self) {
        (self._poll, self._meter) = (None, None);
        let page = (&mut self.talk, &mut self.talking);
        let aside = self.aside.iter_mut().map(|a| (&mut a.talk, &mut a.talking));
        let mut ended = vec![];
        for (talk, talking) in std::iter::once(page).chain(aside) {
            if let Some(mut talking) = talking.take() {
                talking.is_over = true;
                talk.write_down(Some(&mut talking));
                ended.extend(talk.id().map(str::to_owned));
            }
        }
        for id in ended {
            if let Some(aside) = self.aside.iter_mut().find(|a| a.talk.id() == Some(&id)) {
                aside.talk.words = Default::default();
                aside.tray.clear();
            }
            self.save(&id);
        }
    }

    /// The app ends. What is on its way to the disk comes first, then what is new since.
    pub(super) fn quit(&mut self, _: &mut Context<Self>) -> impl Future<Output = ()> + use<> {
        self.end_talking();
        let on = (self.keeps)();
        let aside = self.aside.iter_mut().map(|a| &mut a.talk);
        for talk in std::iter::once(&mut self.talk).chain(aside).filter(|_| on) {
            talk.write_down(None);
            if let Some(copy) = talk.unsaved() {
                self.desk.put(Job::Save(copy));
            }
        }
        let (tell, told) = async_channel::bounded(1);
        self.desk.put(Job::Over(tell));
        async move { _ = told.recv().await }
    }
}
