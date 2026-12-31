use std::path::PathBuf;
use std::time::Duration;

use gpui::{App, Context, Div, Entity, ParentElement, SharedString, Styled, WeakEntity, div};
use gpui_kit_assets::IconName;
use schema::history::{Delete, Deletion, DeletionState};

use crate::charts::format::bytes;
use crate::charts::trend::clock;
use crate::data::deletion::{self, CONVERTING, Problem, all_kinds};
use crate::data::live::{Conn, Live};
use crate::ui::shell::Shell;
use crate::ui::theme::{rem_px, theme};
use crate::ui::widgets::callout::callout;
use crate::ui::widgets::mark::Tone;
use crate::ui::widgets::state::{self, RESTART, needs_newer};
use crate::ui::widgets::text::footnote_said;

const POLL: Duration = Duration::from_millis(500);

/// The delete the collector does, or did last. It outlives Settings, so that the charts lose what is gone.
pub struct Eraser {
    socket: Option<PathBuf>,
    pub live: Entity<Live>,
    shell: WeakEntity<Shell>,
    conn: Conn,
    pub last: Option<Deletion>,
    pub problem: Option<Problem>,
    /// The one whose readings are still going.
    going: Option<u64>,
    watching: bool,
}

impl Eraser {
    pub fn new(socket: Option<PathBuf>, live: Entity<Live>, shell: WeakEntity<Shell>, cx: &mut Context<Self>) -> Self {
        cx.observe(&live, |this, live, cx| {
            let conn = live.read(cx).conn;
            if std::mem::replace(&mut this.conn, conn) != conn && conn == Conn::Connected {
                this.check(cx);
            }
            cx.notify();
        })
        .detach();
        Self {
            socket,
            live,
            shell,
            conn: Conn::Waiting,
            last: None,
            problem: None,
            going: None,
            watching: false,
        }
    }

    pub fn running(&self) -> bool {
        self.last.as_ref().is_some_and(|job| job.state != DeletionState::Done)
    }

    pub fn done(&self) -> Option<u64> {
        self.last.as_ref().filter(|_| !self.running()).map(|job| job.id)
    }

    /// Asks how the last delete is going, and goes on asking until it is done.
    pub fn check(&mut self, cx: &mut Context<Self>) {
        if std::mem::replace(&mut self.watching, true) {
            return;
        }
        cx.spawn(async move |this, cx| {
            loop {
                let Ok(socket) = this.update(cx, |this, _| this.socket.clone()) else {
                    return;
                };
                let asked = cx
                    .background_executor()
                    .spawn(async move { deletion::status(socket.as_deref()) });
                let answer = asked.await;
                let going = this.update(cx, |this, cx| {
                    this.take(answer, cx);
                    this.watching = this.problem.is_none() && this.running();
                    this.watching
                });
                if !going.unwrap_or(false) {
                    return;
                }
                cx.background_executor().timer(POLL).await;
            }
        })
        .detach();
    }

    fn take(&mut self, answer: Result<Option<Deletion>, Problem>, cx: &mut Context<Self>) {
        match answer {
            Ok(job) => {
                self.problem = None;
                if let Some(job) = &job {
                    self.follow(job, cx);
                }
                self.last = job;
            }
            Err(problem) => self.problem = Some(problem),
        }
        cx.notify();
    }

    fn follow(&mut self, job: &Deletion, cx: &mut Context<Self>) {
        if job.state == DeletionState::Deleting {
            self.going = Some(job.id);
        } else if self.going.take_if(|id| *id == job.id).is_some() {
            if let Some((from, to)) = job.applied.get("points") {
                self.live.update(cx, |live, _| live.forget(*from, *to));
            }
            self.shell.update(cx, |shell, cx| shell.reread(cx)).ok();
        }
    }

    /// Sends the request; `done` hears whether it was taken on.
    pub fn ask(
        &mut self,
        delete: Delete,
        done: impl FnOnce(Result<(), Problem>, &mut App) + 'static,
        cx: &mut Context<Self>,
    ) {
        let socket = self.socket.clone();
        let asked = cx
            .background_executor()
            .spawn(async move { deletion::ask(socket.as_deref(), &delete) });
        cx.spawn(async move |this, cx| {
            let answer = asked.await;
            this.update(cx, |this, cx| {
                let taken = answer.map(|job| this.take(Ok(Some(job)), cx));
                this.check(cx);
                done(taken, cx);
            })
            .ok();
        })
        .detach();
    }

    /// Why nothing can be deleted just now.
    pub fn blocked(&self, cx: &App) -> Option<Problem> {
        let live = self.live.read(cx);
        let history = live.meta.as_ref().map(|m| m.history.as_ref());
        if live.conn != Conn::Connected {
            Some(Problem::NotRunning)
        } else if self.problem == Some(Problem::TooOld) || history == Some(None) {
            Some(Problem::TooOld)
        } else if history.flatten().is_some_and(|h| h.converting) {
            Some(Problem::Refused(CONVERTING.into()))
        } else if self.running() {
            Some(Problem::Refused(
                "The next delete can begin once the one that is running is done.".into(),
            ))
        } else {
            None
        }
    }
}

/// A problem in a sentence, with the command that ends it where there is one.
pub fn problem(problem: &Problem, cx: &App) -> Div {
    let (text, command) = match problem {
        Problem::NotRunning => (
            "The collector is not running, so nothing can be deleted. This starts it:".to_owned(),
            true,
        ),
        Problem::TooOld => (needs_newer("The sizes and deleting"), true),
        Problem::Silent => (
            "The collector gave no answer. If it did take the request, that shows here as soon as it answers."
                .to_owned(),
            false,
        ),
        Problem::Refused(text) => (text.clone(), false),
    };
    let t = theme(cx);
    let line = div().flex().flex_row().flex_wrap().items_center().gap(rem_px(4.));
    div()
        .min_w_0()
        .flex()
        .flex_col()
        .gap(rem_px(6.))
        .child(footnote_said(text, cx).text_color(t.text))
        .children(command.then(|| line.children(state::command(RESTART, cx))))
}

/// How a delete is going, or how it ended.
pub fn progress(job: &Deletion, now: i64, cx: &App) -> Div {
    let t = theme(cx);
    let (tone, icon, title, detail) = told(job, now);
    let busy = matches!(job.state, DeletionState::Deleting | DeletionState::Rewriting);
    callout(icon, tone.colour(t), title, detail, cx).children(busy.then(|| state::spinner(cx)))
}

fn told(job: &Deletion, now: i64) -> (Tone, IconName, SharedString, SharedString) {
    let waits = job.error.as_deref().filter(|e| e.starts_with("waiting for "));
    let failed = job.error.as_deref().filter(|_| waits.is_none());
    let (tone, icon, title, detail) = match (job.state, failed) {
        (DeletionState::Done, _) => {
            let freed = match job.freed_bytes {
                0 => "The files did not get smaller.".to_owned(),
                n => format!("{} came back.", bytes(n as f64)),
            };
            let when = moment(job.asked, now);
            let detail = format!("{}. Asked for on {when}. {freed}", what(job, now));
            (Tone::Good, IconName::CircleCheck, "Deleted", detail)
        }
        (DeletionState::WaitingForRoom, Some(why)) => (
            Tone::Warning,
            IconName::HardDrive,
            "Waiting for room on the disk",
            sentence(why),
        ),
        (_, Some(why)) => (
            Tone::Warning,
            IconName::TriangleAlert,
            "Deleting has stopped for now",
            format!("{} It is tried again by itself.", sentence(why)),
        ),
        (DeletionState::Deleting, None) => (
            Tone::Notice,
            IconName::Trash,
            "Deleting…",
            format!("{}. It goes on when sysman is closed.", what(job, now)),
        ),
        (_, None) => (
            Tone::Notice,
            IconName::Trash,
            "Rewriting the file…",
            "What you chose is deleted. The file is written anew, so that no trace of it stays inside.".to_owned(),
        ),
    };
    let detail = match waits {
        Some(why) => format!("{detail} {}", sentence(why)),
        None => detail,
    };
    (tone, icon, title.into(), detail.into())
}

fn sentence(text: &str) -> String {
    let mut chars = text.chars();
    let first = chars.next().map(|c| c.to_uppercase().to_string()).unwrap_or_default();
    format!("{first}{}.", chars.as_str().trim_end_matches('.'))
}

/// `Everything before 1 Dec 00:00`, `Minutes and events from 30 Dec 22:00 to 31 Dec 06:00`.
fn what(job: &Deletion, now: i64) -> String {
    let all = all_kinds().all(|k| job.kinds.iter().any(|j| j == k));
    let names: Vec<String> = all_kinds()
        .filter(|k| job.kinds.iter().any(|j| j == k))
        .map(|k| super::name(k).to_lowercase())
        .collect();
    let kinds = match names.split_last() {
        _ if all => "Everything".to_owned(),
        Some((last, [])) => sentence(last).trim_end_matches('.').to_owned(),
        Some((last, rest)) => {
            let list = format!("{} and {last}", rest.join(", "));
            sentence(&list).trim_end_matches('.').to_owned()
        }
        None => String::new(),
    };
    let open_end = job.to >= job.asked;
    match (job.from, open_end) {
        (None, true) => format!("{kinds} there was"),
        (None, false) => format!("{kinds} before {}", moment(job.to, now)),
        (Some(from), true) => format!("{kinds} from {} on", moment(from, now)),
        (Some(from), false) => format!("{kinds} from {} to {}", moment(from, now), moment(job.to, now)),
    }
}

/// With the year where it is not this one's, and with seconds where there are any.
pub fn moment(t: i64, now: i64) -> String {
    let year = |t: i64| clock(t as f64, "%Y");
    let date = if year(t) == year(now) { "%-d %b" } else { "%-d %b %Y" };
    let time = if t % 60 == 0 { "%H:%M" } else { "%H:%M:%S" };
    clock(t as f64, &format!("{date} {time}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::deletion::tests::job;

    const NOW: i64 = 1_798_632_000;

    fn says(job: &Deletion) -> String {
        let (_, _, title, detail) = told(job, NOW);
        format!("{title}|{detail}")
    }

    #[test]
    fn only_a_finished_delete_says_deleted() {
        // until the file is rewritten the readings can still be found in it
        for state in [
            DeletionState::Deleting,
            DeletionState::Rewriting,
            DeletionState::WaitingForRoom,
        ] {
            let mut job = job(1, state);
            job.error = (state == DeletionState::WaitingForRoom).then(|| "deleted, but remains can be there".into());
            assert!(!says(&job).starts_with("Deleted"), "{state:?}");
        }
        let mut done = job(1, DeletionState::Done);
        done.freed_bytes = 3 << 20;
        assert!(
            says(&done).starts_with("Deleted|Everything there was."),
            "{}",
            says(&done)
        );
        assert!(says(&done).ends_with("3.0 MB came back."));
        done.freed_bytes = 0;
        assert!(says(&done).contains("did not get smaller"), "not `0 bytes came back`");
    }

    #[test]
    fn a_wait_is_no_failure_and_a_failure_gives_its_reason() {
        let mut job = job(1, DeletionState::Rewriting);
        job.error = Some("waiting for a program that is reading the history".into());
        assert!(says(&job).starts_with("Rewriting"));
        assert!(says(&job).ends_with("Waiting for a program that is reading the history."));
        job.error = Some("the crash log: disk I/O error".into());
        assert_eq!(
            says(&job),
            "Deleting has stopped for now|The crash log: disk I/O error. It is tried again by itself."
        );
        job.state = DeletionState::WaitingForRoom;
        job.error = Some("deleted, but it needs 412 MB of free disk space; there are 130 MB".into());
        assert!(
            says(&job).contains("needs 412 MB"),
            "what is needed is what can be acted on"
        );
    }

    #[test]
    fn what_was_deleted_is_named_by_kind_and_time() {
        let mut job = job(1, DeletionState::Done);
        job.to = NOW - 86400;
        assert!(what(&job, NOW).starts_with("Everything before "));
        job.from = Some(NOW - 90000);
        job.kinds = vec!["minutes".into(), "events".into()];
        assert!(
            what(&job, NOW).starts_with("Minutes and events from "),
            "{}",
            what(&job, NOW)
        );
        assert!(what(&job, NOW).contains(" to "));
    }
}
