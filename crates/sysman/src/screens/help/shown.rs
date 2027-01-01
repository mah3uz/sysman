use std::mem::{replace, take};

use async_channel::Receiver;
use gpui::{Context, SharedString};

use super::asking::Asking;
use super::assistant::Assistant;
use super::kept::Aside;
#[cfg(debug_assertions)]
use super::picture;
use crate::data::asks::{Stand, Talk};
use crate::data::assist::State;

impl Assistant {
    /// The conversation on the page; None before its first question.
    pub fn shown(&self) -> Option<&str> {
        self.talk.id()
    }

    /// The one that has an assistant now, and how it stands.
    pub fn at_work(&self) -> Option<(&str, Stand)> {
        let page = (&self.talk, self.talking.as_ref());
        let aside = self.aside.iter().map(|a| (&a.talk, a.talking.as_ref()));
        std::iter::once(page).chain(aside).find_map(|(talk, talking)| {
            let talking = talking.filter(|t| t.ending().is_none())?;
            let stand = match talking.assist.state() {
                _ if talking.has_open_card() => Stand::Waiting,
                State::Idle => Stand::Answered,
                _ => Stand::Working,
            };
            Some((talk.id()?, stand))
        })
    }

    /// Grows with each save, removal and rename, so that a list knows when to read again.
    pub fn kept(&self) -> u64 {
        self.changes
    }

    /// Puts an earlier conversation on the page.
    pub fn show(&mut self, id: &str, cx: &mut Context<Self>) {
        self.opening = None;
        if self.shown() == Some(id) {
            return;
        }
        // one of this session has more to it than its text
        match self.aside.iter().position(|a| a.talk.id() == Some(id)) {
            Some(at) => {
                let next = self.aside.remove(at);
                self.turn_to(next, cx);
            }
            None => {
                self.opening = Some(id.to_owned());
                self.desk.read(id);
            }
        }
    }

    pub(super) fn opened(&mut self, talk: Talk, cx: &mut Context<Self>) {
        self.turn_to(Aside::of(talk), cx);
        #[cfg(debug_assertions)]
        if let (Some(scene), Some(last)) = (picture::earlier(), self.talk.asked.last().cloned()) {
            self.made_up(scene, &last, cx);
            return;
        }
        self.look(cx);
    }

    /// An empty page; the conversation before stays in the history.
    pub fn show_new(&mut self, cx: &mut Context<Self>) {
        self.opening = None;
        self.turn_to(Aside::default(), cx);
        self.talk.question = SharedString::default();
    }

    fn turn_to(&mut self, next: Aside, cx: &mut Context<Self>) {
        let round = self.talk.round + 1;
        let mut before = Aside {
            talk: replace(&mut self.talk, next.talk),
            talking: replace(&mut self.talking, next.talking),
            offer: replace(&mut self.offer, next.offer),
            tray: replace(&mut self.tray, next.tray),
        };
        self.talk.round = round;
        if self.talk.question.is_empty() {
            self.talk.question = take(&mut before.talk.question);
        }
        self.tray.go_on_after(&before.tray);
        (self.shot, self.trouble) = (None, None);
        self.turn += 1;
        if let Some(id) = before.talk.id().map(str::to_owned) {
            self.aside.push(before);
            self.save(&id);
            self.let_go();
        } else {
            // files were added before there was a question
            self.tray.entries.append(&mut before.tray.entries);
        }
        self.take_back(cx);
        cx.notify();
    }

    /// After the user agreed. The one on the page leaves it, and what works in it is ended.
    pub fn remove(&mut self, id: &str, cx: &mut Context<Self>) {
        self.opening.take_if(|wanted| wanted == id);
        let was_saved = self.conversation(id).is_none_or(|(talk, _)| talk.is_on_disk());
        let ends = self.at_work().is_some_and(|(at, _)| at == id);
        if ends {
            (self._poll, self._meter) = (None, None);
        }
        self.aside.retain(|a| a.talk.id() != Some(id));
        if self.shown() == Some(id) {
            (self.offer, self.talking, self.shot) = (None, None, None);
            let gone = take(&mut self.talk);
            (self.talk.round, self.talk.question) = (gone.round + 1, gone.question);
            self.tray.clear();
            self.small.clear();
            self.turn += 1;
        }
        if was_saved {
            self.desk.remove(id);
        }
        cx.notify();
    }

    /// After the user agreed. Nothing that was asked until now is kept later, also what has no answer yet.
    pub fn remove_all(&mut self, cx: &mut Context<Self>) -> Receiver<Result<usize, String>> {
        self.opening = None;
        let aside = self.aside.iter_mut().map(|a| &mut a.talk);
        std::iter::once(&mut self.talk).chain(aside).for_each(Asking::forget);
        self.let_go();
        cx.notify();
        self.desk.remove_all()
    }

    pub fn rename(&mut self, id: &str, title: &str, cx: &mut Context<Self>) {
        if self.conversation(id).is_some_and(|(talk, _)| !talk.is_on_disk()) {
            self.save(id);
        }
        self.desk.rename(id, title);
        cx.notify();
    }

    pub fn pin(&mut self, id: &str, pinned: bool, cx: &mut Context<Self>) {
        if self.conversation(id).is_some_and(|(talk, _)| !talk.is_on_disk()) {
            self.save(id);
        }
        self.desk.pin(id, pinned);
        cx.notify();
    }
}
