use std::collections::BTreeSet;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;

use gpui::{Context, SharedString, Task};

use super::assistant::Assistant;
#[cfg(debug_assertions)]
use super::picture;
use super::{Asked, Fold, Keeping, Next, POLL, Question, Reply, Tried, moment};
use crate::data::cases::{self, Case};
use crate::data::cause::{self, Start};
use crate::data::logs::now_us;

const KEPT_QUESTIONS: usize = 20;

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
    /// While its words stand in the field unchanged, asking again is still about the same thing.
    pub about: Option<(String, Start)>,
    pub question: SharedString,
    pub words: SharedString,
    pub round: u64,
    search: Option<Search>,
}

impl Asking {
    pub fn give_back(&mut self, texts: Vec<String>) {
        if texts.is_empty() {
            return;
        }
        let typed = Some(self.words.to_string()).filter(|t| !t.trim().is_empty());
        self.words = texts.into_iter().chain(typed).collect::<Vec<_>>().join("\n\n").into();
    }
}

impl Assistant {
    pub fn ask_now(&mut self, next: Next, cx: &mut Context<Self>) {
        let talk = &mut self.talk;
        talk.asked.pop_if(|a| !a.done);
        if talk.asked.len() == KEPT_QUESTIONS {
            talk.asked.remove(0);
        }
        talk.asked.push(Asked {
            said: next.said,
            at_us: now_us(),
            question: next.question,
            reply: None,
            done: false,
            before: next.before,
            tried: None,
            like: vec![],
            keeping: None,
            open: BTreeSet::new(),
        });
        talk.question = next
            .about
            .as_ref()
            .map_or_else(SharedString::default, |a| a.0.clone().into());
        talk.about = next.about;
        talk.round += 1;
        self.search(cx);
        cx.notify();
    }

    pub fn start_over(&mut self, cx: &mut Context<Self>) {
        self.talk = Asking {
            round: self.talk.round + 1,
            ..Asking::default()
        };
        cx.notify();
    }

    pub fn type_question(&mut self, text: SharedString, cx: &mut Context<Self>) {
        // an emptied field starts afresh
        self.talk.about.take_if(|_| text.is_empty());
        self.talk.question = text;
        cx.notify();
    }

    fn search(&mut self, cx: &mut Context<Self>) {
        let Some(question) = self.talk.asked.last().map(|a| a.question.clone()) else {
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
                    Reply::Changes(_) => vec![],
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
                    if let Some(asked) = this.talk.asked.last_mut() {
                        asked.reply = Some(Rc::new(reply));
                        asked.done = done;
                        asked.like = like.unwrap_or_default();
                        asked.like.retain(|m| !kept.contains(&m.id));
                    }
                    if done {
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
        let (verb, id) = (tried.verb, tried.id.clone());
        asked.tried = Some(tried.clone());
        cx.notify();
        let task = cx.background_executor().spawn(async move { cause::act(verb, &id) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                let running = (this.talk.asked.iter_mut()).filter_map(|a| a.tried.as_mut());
                if let Some(t) = running.rev().find(|t| **t == tried) {
                    t.result = Some(result);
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
                if let Some(asked) = this.talk.asked.iter_mut().find(|a| a.at_us == at_us) {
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
