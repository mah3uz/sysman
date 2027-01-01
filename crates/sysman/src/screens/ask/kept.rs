use std::collections::VecDeque;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError, mpsc};
use std::thread;
use std::time::Duration;

use async_channel::{Receiver, Sender};
use gpui::{App, AppContext, ClipboardItem, Context, Task};

use super::asking::Asking;
use super::assistant::{Assistant, Offer, Talking};
use super::so_far;
use super::tray::Tray;
use crate::data::asks::{self, Head, Saved, Talk};
use crate::data::logs::now_us;

/// Between two saves of what an assistant is still writing.
pub const EVERY: Duration = Duration::from_secs(2);
/// Of answers with all that sysman knows of them, in all conversations together.
const LIVE_ANSWERS: usize = 20;
const DAY: Duration = Duration::from_secs(24 * 60 * 60);
/// How long the end of the program may take.
const PATIENCE: Duration = Duration::from_secs(5);
/// What waits for the disk, for the end of the program.
static QUEUE: OnceLock<Arc<Queue>> = OnceLock::new();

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
    RemoveAll(Sender<Result<usize, String>>),
    Rename(String, String),
    Pin(String, bool),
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
    AllRemoved,
}

impl Job {
    fn of(&self) -> Option<&str> {
        match self {
            Self::Save(talk) => Some(talk.id()),
            Self::Read(id) | Self::Remove(id) | Self::Rename(id, _) | Self::Pin(id, _) => Some(id),
            Self::RemoveAll(_) | Self::Over(_) => None,
        }
    }

    fn removes(&self) -> bool {
        matches!(self, Self::Remove(_) | Self::RemoveAll(_))
    }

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
            Self::RemoveAll(tell) => {
                tell.try_send(asks::remove_all()).ok();
                Done::AllRemoved
            }
            Self::Rename(id, title) => Done::Changed(asks::rename(&id, &title)),
            Self::Pin(id, pinned) => Done::Changed(asks::pin(&id, pinned)),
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

#[derive(Default)]
struct Queue {
    waiting: Mutex<VecDeque<Job>>,
    at_work: Mutex<()>,
}

fn held<T>(lock: &Mutex<T>) -> MutexGuard<'_, T> {
    lock.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Queue {
    /// A removal goes first, and nothing that waited brings back what it removes.
    fn put(&self, job: Job) {
        let mut waiting = held(&self.waiting);
        let at = if job.removes() {
            waiting.retain(|other| match &job {
                Job::RemoveAll(_) => other.removes() || other.of().is_none(),
                _ => other.of() != job.of(),
            });
            waiting.iter().take_while(|other| other.removes()).count()
        } else {
            waiting.len()
        };
        waiting.insert(at, job);
    }

    /// False when nothing waits and nothing is at work any more.
    fn work(&self, tell: impl FnOnce(Done)) -> bool {
        let _turn = held(&self.at_work);
        let next = held(&self.waiting).pop_front();
        next.map(|job| job.run().map(tell)).is_some()
    }

    fn finish(self: Arc<Self>, most: Duration) -> bool {
        let (tell, told) = mpsc::channel();
        #[cfg(test)]
        let folder = asks::path();
        thread::spawn(move || {
            #[cfg(test)]
            asks::INSTEAD.set(folder);
            while self.work(drop) {}
            tell.send(()).ok();
        });
        told.recv_timeout(most).is_ok()
    }
}

/// For after the last window: gpui itself waits less than a slow disk takes.
pub fn write_the_rest() {
    if let Some(queue) = QUEUE.get()
        && !queue.clone().finish(PATIENCE)
    {
        eprintln!("sysman: the disk took too long, so the last changes to the conversations may be missing");
    }
}

/// At the start, and once a day while the app is open.
pub fn tidy_every_day(cx: &App) {
    let executor = cx.background_executor().clone();
    let every_day = async move {
        loop {
            asks::tidy(now_us()).ok();
            executor.timer(DAY).await;
        }
    };
    cx.background_executor().spawn(every_day).detach();
}

/// All that touches the disk goes through here, one after the other: a deleted conversation is not saved again.
pub struct Desk {
    queue: Arc<Queue>,
    wake: Sender<()>,
    _listen: Task<()>,
}

impl Desk {
    pub fn new(cx: &mut Context<Assistant>) -> Self {
        let queue = Arc::<Queue>::default();
        if !cfg!(test) {
            QUEUE.set(queue.clone()).ok();
        }
        let (wake, woken) = async_channel::unbounded();
        let theirs = queue.clone();
        let (tell, told): (_, Receiver<Done>) = async_channel::unbounded();
        cx.background_spawn(async move {
            while woken.recv().await.is_ok() {
                theirs.work(|done| drop(tell.try_send(done)));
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
        Self {
            queue,
            wake,
            _listen: listen,
        }
    }

    fn put(&self, job: Job) {
        self.queue.put(job);
        self.wake.try_send(()).ok();
    }

    pub fn read(&self, id: &str) {
        self.put(Job::Read(id.to_owned()));
    }

    pub fn remove(&self, id: &str) {
        self.put(Job::Remove(id.to_owned()));
    }

    pub fn remove_all(&self) -> Receiver<Result<usize, String>> {
        let (tell, told) = async_channel::bounded(1);
        self.put(Job::RemoveAll(tell));
        told
    }

    pub fn rename(&self, id: &str, title: &str) {
        self.put(Job::Rename(id.to_owned(), title.to_owned()));
    }

    pub fn pin(&self, id: &str, pinned: bool) {
        self.put(Job::Pin(id.to_owned(), pinned));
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

    /// The whole conversation as Markdown, from what is kept of it and not from what is drawn.
    pub fn copy(&mut self, id: &str, cx: &mut Context<Self>) {
        if let Some((talk, talking)) = self.conversation(id) {
            talk.write_down(talking);
            if let Some(kept) = &talk.kept {
                let text = so_far::markdown(&kept.title(), &kept.asks);
                return cx.write_to_clipboard(ClipboardItem::new_string(text));
            }
        }
        let id = id.to_owned();
        let read = cx.background_spawn(async move { asks::read(&id) });
        cx.spawn(async move |this, cx| {
            let read = read.await;
            this.update(cx, |this, cx| match read {
                Ok(talk) => {
                    let text = so_far::markdown(&talk.title(), &talk.asks);
                    cx.write_to_clipboard(ClipboardItem::new_string(text));
                }
                Err(why) => {
                    this.trouble = Some(why);
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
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
            Done::AllRemoved => self.changes += 1,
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
        let told = std::mem::take(&mut talk.failed);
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
            Err(e) => {
                talk.failed = true;
                why = Some(e);
            }
        }
        let kept = talk.saved.is_some() && why.is_none();
        let now = talk.id().map(str::to_owned);
        if kept {
            self.changes += 1;
            self.trouble = None;
            let failed: Vec<String> = self.failed().filter_map(|t| t.id().map(str::to_owned)).collect();
            failed.iter().for_each(|id| self.save(id));
        }
        if why.is_some() && !told {
            self.changes += 1;
            self.trouble = why;
        }
        if let Some(id) = now.filter(|_| again) {
            self.save(&id);
        }
        self.let_go();
    }

    /// Those of which the last save failed.
    fn failed(&self) -> impl Iterator<Item = &Asking> {
        let aside = self.aside.iter().map(|a| &a.talk);
        std::iter::once(&self.talk).chain(aside).filter(|talk| talk.failed)
    }

    /// Conversations that are nowhere on the disk since they could not be saved.
    pub fn only_here(&self) -> Vec<Head> {
        let never = self.failed().filter(|talk| talk.saved.is_none());
        never.filter_map(|talk| Some(talk.kept.as_ref()?.head())).collect()
    }

    /// What is on the disk is read again from there; the newest answers stay as they are.
    pub(super) fn let_go(&mut self) {
        self.aside
            .retain(|a| a.is_busy() || a.talk.failed || a.talk.saved.is_some() && a.talk.live() > 0);
        let all = |this: &Self| this.talk.live() + this.aside.iter().map(|a| a.talk.live()).sum::<usize>();
        while all(self) > LIVE_ANSWERS {
            if let Some(at) = self.aside.iter().position(|a| !a.is_busy() && !a.talk.failed) {
                self.aside.remove(at);
                continue;
            }
            if let Some(a) = self.aside.iter_mut().find(|a| !a.is_busy() && a.talk.live() > 0) {
                a.talk.write_down(a.talking.as_mut());
                a.talk.only_text_of_the_oldest();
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

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use super::*;
    use crate::data::asks::Ask;

    fn talk(said: &str) -> Talk {
        let mut talk = Talk::new(now_us());
        talk.asks.push(Ask {
            said: said.into(),
            at_us: now_us(),
            ..Ask::default()
        });
        talk
    }

    fn folder() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        asks::INSTEAD.set(dir.path().join("asks"));
        dir
    }

    fn said() -> Vec<String> {
        let mut all: Vec<String> = asks::list().unwrap().talks.into_iter().map(|t| t.title).collect();
        all.sort();
        all
    }

    // A save waits for the disk, and the app may be closed right after a yes to the removal.
    #[test]
    fn a_removal_goes_first_and_no_save_that_waited_undoes_it() {
        let _dir = folder();
        let (kept, gone, never) = (talk("kept"), talk("gone"), talk("never saved"));
        assert_eq!(asks::save(&gone), Ok(Saved::Kept));
        let queue = Queue::default();
        queue.put(Job::Save(kept.clone()));
        queue.put(Job::Rename(gone.id().into(), "Mine".into()));
        queue.put(Job::Save(never.clone()));
        queue.put(Job::Remove(gone.id().into()));
        queue.put(Job::Remove(never.id().into()));
        assert!(queue.work(drop));
        assert_eq!(said(), [""; 0], "the first thing done is the removal");
        while queue.work(|done| assert!(!matches!(done, Done::Changed(Err(_))), "a removal is no failure")) {}
        assert_eq!(said(), ["kept"]);
    }

    #[test]
    fn a_removal_of_all_takes_what_waited_and_leaves_what_comes_after() {
        let _dir = folder();
        assert_eq!(asks::save(&talk("old")), Ok(Saved::Kept));
        let queue = Queue::default();
        let (tell, told) = async_channel::bounded(1);
        queue.put(Job::Save(talk("waited")));
        queue.put(Job::RemoveAll(tell));
        queue.put(Job::Save(talk("after")));
        while queue.work(drop) {}
        assert_eq!(told.try_recv(), Ok(Ok(1)));
        assert_eq!(said(), ["after"]);
    }

    #[test]
    fn the_end_of_the_program_waits_for_the_queue_but_not_for_ever() {
        let _dir = folder();
        let gone = talk("gone");
        assert_eq!(asks::save(&gone), Ok(Saved::Kept));
        let queue = Arc::<Queue>::default();
        queue.put(Job::Save(talk("kept")));
        queue.put(Job::Remove(gone.id().into()));
        let slow = held(&queue.at_work);
        let began = Instant::now();
        assert!(!queue.clone().finish(Duration::from_millis(50)));
        assert!(began.elapsed() < PATIENCE);
        drop(slow);
        assert!(queue.finish(PATIENCE));
        assert_eq!(said(), ["kept"]);
    }
}
