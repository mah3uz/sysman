use std::collections::{BTreeSet, HashSet};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;

use gpui::{Context, SharedString, Task};

use super::assistant::{Assistant, Talking};
#[cfg(debug_assertions)]
use super::picture;
use super::{Asked, CHECK_AGAIN, Fold, Keeping, Next, POLL, Question, Reply, Tried, moment, written};
use crate::data::asks::{About, Ask, Talk};
use crate::data::cases::{self, Case};
use crate::data::cause;
use crate::data::logs::now_us;

struct Search {
    cancel: Arc<AtomicBool>,
    _listen: Task<()>,
}

impl Drop for Search {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

#[derive(Default)]
pub struct Asking {
    pub asked: Vec<Asked>,
    pub question: SharedString,
    pub words: SharedString,
    pub round: u64,
    search: Option<Search>,
    /// All of it as text, from the first question on.
    pub kept: Option<Talk>,
    /// Its text on the disk, as it was written or read last.
    pub saved: Option<Vec<Ask>>,
    /// Questions of which nothing more is written: said while no history was wanted, or deleted since.
    left_out: HashSet<u64>,
    pub saving: bool,
    /// Something is new since what is being saved.
    pub again: bool,
    /// The last save failed, which was said. It stays in memory until one goes well.
    pub failed: bool,
}

impl Asked {
    fn new(said: SharedString, at_us: u64, question: Question) -> Self {
        Self {
            said,
            at_us,
            question,
            reply: None,
            done: false,
            before: None,
            tried: None,
            like: vec![],
            keeping: None,
            open: BTreeSet::new(),
        }
    }

    /// One of which only the text is left.
    fn of(ask: &Ask, before: Option<&Self>) -> Self {
        let words = matches!(ask.about, None | Some(About::Words));
        let question = match before.filter(|_| words && ask.said == CHECK_AGAIN) {
            Some(before) => before.question.clone(),
            None => written::question(ask),
        };
        Self {
            reply: Some(Rc::new(Reply::Kept)),
            done: true,
            ..Self::new(ask.said.clone().into(), ask.at_us, question)
        }
    }

    pub fn is_text(&self) -> bool {
        matches!(self.reply.as_deref(), Some(Reply::Kept))
    }
}

fn at(asks: &[Ask], at_us: u64) -> Option<&Ask> {
    asks.iter().find(|a| a.at_us == at_us)
}

impl Asking {
    pub fn of(talk: Talk) -> Self {
        let mut asked: Vec<Asked> = vec![];
        for ask in &talk.asks {
            asked.push(Asked::of(ask, asked.last()));
        }
        Self {
            asked,
            saved: Some(talk.asks.clone()),
            kept: Some(talk),
            ..Self::default()
        }
    }

    pub fn id(&self) -> Option<&str> {
        self.kept.as_ref().filter(|_| !self.asked.is_empty()).map(Talk::id)
    }

    pub fn text(&self, i: usize) -> Option<&Ask> {
        at(&self.kept.as_ref()?.asks, self.asked.get(i)?.at_us)
    }

    pub fn is_on_disk(&self) -> bool {
        self.saved.is_some() || self.saving
    }

    pub fn live(&self) -> usize {
        self.asked.iter().filter(|a| !a.is_text()).count()
    }

    pub fn only_text_of_the_oldest(&mut self) -> bool {
        let oldest = self.asked.iter_mut().find(|a| a.done && !a.is_text());
        let any = oldest.is_some();
        if let Some(asked) = oldest {
            (asked.reply, asked.before, asked.like) = (Some(Rc::new(Reply::Kept)), None, vec![]);
        }
        any
    }

    /// Brings the text in line with what is in memory.
    pub fn write_down(&mut self, talking: Option<&mut Talking>) {
        let Some(kept) = &mut self.kept else { return };
        let mut before = std::mem::take(&mut kept.asks);
        let asks = self.asked.iter().map(|asked| {
            let at = before.iter().position(|a| a.at_us == asked.at_us);
            let old = at.map(|at| before.remove(at)).unwrap_or_default();
            if asked.is_text() { old } else { written::ask(asked, old) }
        });
        kept.asks = asks.collect();
        if let Some(talking) = talking
            && let Some(ask) = kept.asks.iter_mut().find(|a| a.at_us == talking.of)
        {
            kept.cut |= !talking.write_down(ask);
        }
    }

    pub fn unsaved(&mut self) -> Option<Talk> {
        let kept = self.kept.as_mut()?;
        let saved = self.saved.as_deref();
        let asks = kept.asks.iter().filter_map(|ask| {
            if self.left_out.contains(&ask.at_us) {
                return at(saved?, ask.at_us).cloned();
            }
            Some(ask.clone())
        });
        let asks: Vec<Ask> = asks.collect();
        if asks.is_empty() || saved == Some(&asks) {
            return None;
        }
        let all = std::mem::take(&mut kept.asks);
        let mut copy = kept.clone();
        (kept.asks, copy.asks) = (all, asks);
        Some(copy)
    }

    /// No history is wanted now: what is new since the last save is not written later either.
    pub fn leave_out(&mut self) {
        let saved = self.saved.as_deref().unwrap_or_default();
        let asks = self.kept.iter().flat_map(|kept| &kept.asks);
        let new = asks.filter(|ask| !saved.contains(ask)).map(|ask| ask.at_us);
        self.left_out.extend(new);
        self.failed = false;
    }

    /// What was on the disk is gone and stays gone. Only what is asked from here on is kept, in another file.
    pub fn begin_anew(&mut self, now_us: u64) {
        let gone = self.saved.take().unwrap_or_default();
        self.left_out.extend(gone.iter().map(|ask| ask.at_us));
        if let Some(kept) = &mut self.kept {
            let asks = std::mem::take(&mut kept.asks);
            *kept = Talk::new(now_us);
            kept.asks = asks;
        }
    }

    /// It was deleted with all others, and what is on its way to the disk is no longer waited for.
    pub fn forget(&mut self) {
        self.left_out.extend(self.asked.iter().map(|asked| asked.at_us));
        self.begin_anew(now_us());
        (self.saving, self.again, self.failed) = (false, false, false);
    }

    /// Adds what another program saved of it meanwhile.
    pub fn join(&mut self, mut theirs: Talk) {
        let base = self.saved.replace(theirs.asks.clone()).unwrap_or_default();
        let ours = self.kept.take().map(|kept| kept.asks).unwrap_or_default();
        theirs
            .asks
            .retain(|ask| at(&ours, ask.at_us).is_some() || at(&base, ask.at_us).is_none());
        for ask in ours {
            match theirs.asks.iter_mut().find(|t| t.at_us == ask.at_us) {
                Some(t) => *t = joined(at(&base, ask.at_us), ask, std::mem::take(t)),
                None => theirs.asks.push(ask),
            }
        }
        theirs.asks.sort_by_key(|ask| ask.at_us);
        for ask in &theirs.asks {
            if !self.asked.iter().any(|a| a.at_us == ask.at_us) {
                self.asked.push(Asked::of(ask, None));
            }
        }
        self.asked.sort_by_key(|a| a.at_us);
        self.kept = Some(theirs);
    }

    pub fn give_back(&mut self, texts: Vec<String>) {
        if texts.is_empty() {
            return;
        }
        let typed = Some(self.words.to_string()).filter(|t| !t.trim().is_empty());
        self.words = texts.into_iter().chain(typed).collect::<Vec<_>>().join("\n\n").into();
    }
}

/// What was new here is added to what they made of it. `base` is what both began with.
fn joined(base: Option<&Ask>, ours: Ask, theirs: Ask) -> Ask {
    if base == Some(&ours) {
        return theirs;
    }
    let before = base.map_or(&[][..], |base| &base.talk);
    let mut talk = ours.talk;
    for ((ours, before), theirs) in talk.iter_mut().zip(before).zip(&theirs.talk) {
        if ours == before {
            ours.clone_from(theirs);
        }
    }
    talk.extend(theirs.talk.into_iter().skip(before.len()));
    let (title, parts) = match ours.title {
        Some(_) => (ours.title, ours.parts),
        None => (theirs.title, theirs.parts),
    };
    Ask {
        talk,
        title,
        parts,
        assistant: ours.assistant.or(theirs.assistant),
        unfinished: ours.unfinished.or(theirs.unfinished),
        ..theirs
    }
}

impl Assistant {
    pub fn ask_now(&mut self, next: Next, cx: &mut Context<Self>) {
        (self.opening, self.trouble) = (None, None);
        if next.anew && !self.talk.asked.is_empty() {
            self.show_new(cx);
        }
        let on = (self.keeps)();
        let talk = &mut self.talk;
        talk.asked.pop_if(|a| !a.done);
        let at_us = now_us();
        talk.asked.push(Asked {
            before: next.before,
            ..Asked::new(next.said, at_us, next.question)
        });
        if !on {
            talk.left_out.insert(at_us);
        }
        talk.kept.get_or_insert_with(|| Talk::new(at_us));
        talk.question = SharedString::default();
        talk.round += 1;
        self.let_go();
        self.search(cx);
        cx.notify();
    }

    /// Wherever it is by now: another conversation may have come on the page.
    fn asked_at(&mut self, at_us: u64) -> Option<&mut Asked> {
        let aside = self.aside.iter_mut().map(|a| &mut a.talk);
        let mut all = std::iter::once(&mut self.talk).chain(aside);
        all.find_map(|talk| talk.asked.iter_mut().find(|a| a.at_us == at_us))
    }

    pub fn save_with(&mut self, at_us: u64) {
        let aside = self.aside.iter().map(|a| &a.talk);
        let mut all = std::iter::once(&self.talk).chain(aside);
        let talk = all.find(|talk| talk.asked.iter().any(|a| a.at_us == at_us));
        if let Some(id) = talk.and_then(|talk| talk.id()).map(str::to_owned) {
            self.save(&id);
        }
    }

    pub fn type_question(&mut self, text: SharedString, cx: &mut Context<Self>) {
        self.talk.question = text;
        cx.notify();
    }

    fn search(&mut self, cx: &mut Context<Self>) {
        let Some((question, at_us)) = self.talk.asked.last().map(|a| (a.question.clone(), a.at_us)) else {
            return;
        };
        let cancel = Arc::new(AtomicBool::new(false));
        let (theirs, (tell, told)) = (cancel.clone(), mpsc::channel());
        cx.background_executor()
            .spawn(async move {
                let last = match question {
                    Question::Changes => Reply::Changes(cause::since_yesterday(&theirs)),
                    Question::Cause(start) => Reply::Cause(cause::find(&start, &theirs, &mut |answer| {
                        // nobody listens any more once another question was asked
                        let _ = tell.send((Reply::Cause(answer.clone()), None));
                    })),
                };
                let like = match &last {
                    Reply::Cause(answer) => cases::like(answer),
                    _ => vec![],
                };
                let _ = tell.send((last, Some(like)));
            })
            .detach();
        let listen = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(POLL).await;
                let Some((reply, like)) = told.try_iter().last() else {
                    continue;
                };
                let done = like.is_some();
                let shown = this.update(cx, |this, cx| {
                    // what was kept a moment ago is not news
                    let kept: Vec<String> = this.talk.asked.iter().filter_map(Asked::case).collect();
                    if let Some(asked) = this.asked_at(at_us) {
                        asked.reply = Some(Rc::new(reply));
                        asked.done = done;
                        asked.like = like.unwrap_or_default();
                        asked.like.retain(|m| !kept.contains(&m.id));
                    }
                    if done {
                        this.save_with(at_us);
                        this.answered_now(cx);
                    }
                    cx.notify();
                });
                if done || shown.is_err() {
                    return;
                }
            }
        });
        self.talk.search = Some(Search {
            cancel,
            _listen: listen,
        });
    }

    /// Only looks which assistants there are; none is started.
    fn answered_now(&mut self, cx: &mut Context<Self>) {
        #[cfg(debug_assertions)]
        if let (Some(scene), Some(asked)) = (picture::scene(), self.talk.asked.last().cloned()) {
            self.made_up(scene, &asked, cx);
            return;
        }
        self.look(cx);
    }

    pub fn act(&mut self, i: usize, tried: Tried, cx: &mut Context<Self>) {
        let asked = self.talk.asked.get_mut(i);
        // another window may have begun it since the question
        let Some(asked) = asked.filter(|a| a.tried.as_ref().is_none_or(|t| t.result.is_some())) else {
            return;
        };
        let (verb, id, at_us) = (tried.verb, tried.id.clone(), asked.at_us);
        asked.tried = Some(tried.clone());
        cx.notify();
        let task = cx.background_executor().spawn(async move { cause::act(verb, &id) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                let running = this.asked_at(at_us).and_then(|a| a.tried.as_mut());
                if let Some(t) = running.filter(|t| **t == tried) {
                    t.result = Some(result);
                    this.save_with(at_us);
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// Keeps an answer as a case. One that found nothing any more keeps what was wrong when the same was asked before.
    pub fn keep(&mut self, i: usize, cx: &mut Context<Self>) {
        let Some(shown) = self.talk.asked.get(i) else { return };
        if matches!(shown.keeping, Some(Keeping::Saving | Keeping::As(_))) {
            return;
        }
        let same = || self.talk.asked[..=i].iter().filter(|a| a.question == shown.question);
        let found = same().rev().find(|a| !a.causes().is_empty()).unwrap_or(shown);
        let (Some(Reply::Cause(answer)), Question::Cause(start)) = (found.reply.as_deref(), &found.question) else {
            return;
        };
        let title = cases::title_of(&same().next().unwrap_or(shown).said);
        let (answer, about) = (answer.clone(), moment(start).unwrap_or(found.at_us));
        let at_us = shown.at_us;
        self.talk.asked[i].keeping = Some(Keeping::Saving);
        cx.notify();
        let task = cx.background_executor().spawn(async move {
            let signs = cases::signs_of(&answer);
            let mut things = vec![];
            for s in &signs {
                if !things.contains(&s.thing) {
                    things.push(s.thing.clone());
                }
            }
            cases::add(Case {
                title,
                opened_us: now_us(),
                from_us: about,
                to_us: about,
                things,
                signs,
                evidence: cases::evidence_of(&answer),
                ..Case::default()
            })
        });
        cx.spawn(async move |this, cx| {
            let kept = task.await;
            this.update(cx, |this, cx| {
                if let Some(asked) = this.asked_at(at_us) {
                    asked.keeping = Some(match kept {
                        Ok(case) => Keeping::As(case.id),
                        Err(why) => Keeping::Failed(why),
                    });
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    pub fn toggle(&mut self, i: usize, fold: Fold, cx: &mut Context<Self>) {
        if let Some(asked) = self.talk.asked.get_mut(i) {
            if !asked.open.remove(&fold) {
                asked.open.insert(fold);
            }
            cx.notify();
        }
    }
}
