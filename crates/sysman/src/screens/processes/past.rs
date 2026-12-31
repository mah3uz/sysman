use std::path::PathBuf;
use std::rc::Rc;

use gpui::{
    Anchor, App, Context, Div, InteractiveElement, ParentElement, SharedString, StatefulInteractiveElement, Styled,
    Window, div, prelude::FluentBuilder,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::menu::{DropdownMenu, PopupMenuItem};
use gpui_component::notification::Notification;
use gpui_component::tooltip::Tooltip;
use gpui_component::{Disableable, Icon, Sizable, WindowExt};
use gpui_kit_assets::IconName;

use super::{Col, Processes, key, load_sort, port_query};
use crate::charts::trend::clock;
use crate::data::history::db_path;
use crate::data::prefs::prefs;
use crate::data::processes_at::{self, At, Gap, Grain, Since, changes};
use crate::ui::theme::{rem_px, theme};
use crate::ui::widgets::button;
use crate::ui::widgets::range::{Period, Scope, go_live, now_s, process_days};
use crate::ui::widgets::state::{State, reading, state};
use crate::ui::widgets::text::{caption_said, said};

pub const OFF: &str = "This is the past: that PID may belong to another program now. Go back to live to act.";
pub const NOT_RECORDED: &str = "not recorded in the history";
pub const UNREAD: &str = "not recorded: the collector could not read it";
pub const NO_PORTS: &str = "Listening ports are not recorded; go back to live to search by port.";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Compare {
    /// `Col::Cpu` or `Col::Memory`.
    pub by: Col,
    pub since: Since,
}

impl Compare {
    const ALL: [(Compare, &'static str); 4] = [
        (Self::new(Col::Cpu, Since::Before), "CPU, since the moment before"),
        (Self::new(Col::Memory, Since::Before), "Memory, since the moment before"),
        (Self::new(Col::Cpu, Since::Hour), "CPU, since an hour before"),
        (Self::new(Col::Memory, Since::Hour), "Memory, since an hour before"),
    ];

    const fn new(by: Col, since: Since) -> Self {
        Self { by, since }
    }

    /// Development aid: `cpu` or `memory`, since an hour before.
    #[cfg(debug_assertions)]
    pub fn from_env(asked: &str) -> Option<Self> {
        match asked {
            "cpu" => Some(Self::new(Col::Cpu, Since::Hour)),
            "memory" => Some(Self::new(Col::Memory, Since::Hour)),
            _ => None,
        }
    }
}

pub struct Past {
    /// A moment stepped or linked to; without one it is the end of an exact range.
    pub chosen: Option<i64>,
    /// The moment asked for while the past is shown, `None` while live.
    pub at: Option<i64>,
    pub compare: Option<Compare>,
    /// Only the answer to the newest question is taken.
    pub seq: u64,
    asked: Option<(i64, Option<Since>)>,
    pub loading: bool,
    pub answer: Option<Result<Rc<At>, SharedString>>,
    pub db: PathBuf,
}

impl Past {
    pub fn new(chosen: Option<i64>) -> Self {
        Self {
            chosen,
            at: None,
            compare: None,
            seq: 0,
            asked: None,
            loading: false,
            answer: None,
            db: db_path(),
        }
    }

    pub fn shown(&self) -> Option<&At> {
        self.answer.as_ref()?.as_deref().ok()
    }
}

fn when(t: i64, grain: Option<Grain>) -> String {
    let time = if grain == Some(Grain::Minute) {
        "%H:%M"
    } else {
        "%H:%M:%S"
    };
    let day = |t: i64| clock(t as f64, "%F");
    match day(t) == day(now_s()) {
        true => clock(t as f64, time),
        false => clock(t as f64, &format!("%-d %b {time}")),
    }
}

fn reason(gap: Gap) -> String {
    let date = |t: i64| clock(t as f64, "%-d %b %H:%M");
    match gap {
        Gap::BeforeRecording(began) => format!("sysman began recording on {}.", date(began)),
        Gap::Deleted => "You deleted this time from the history.".into(),
        Gap::TooOld(days) => format!(
            "Processes are kept for {days} {}; this time is older.",
            if days == 1 { "day" } else { "days" }
        ),
        Gap::KeptFrom(first) => format!("Processes are kept from {} on; this time is older.", date(first)),
        Gap::Asleep => "The computer was asleep.".into(),
        Gap::Off => "The computer was off.".into(),
        Gap::NoCollector => "The collector was not running.".into(),
        Gap::Unknown => "The processes were not recorded then; nothing tells why.".into(),
    }
}

impl Processes {
    /// Enters, moves within or leaves the past, as the chosen moment and the range now say.
    pub(super) fn sync_past(&mut self, cx: &mut Context<Self>) {
        let ends = match self.period {
            Period::Exact(_, to) => Some(to),
            Period::Last(_) => None,
        };
        let want = self.past.chosen.or(ends);
        let Some(t) = want else {
            if self.past.at.is_some() {
                self.leave_past(cx);
            }
            return;
        };
        let asked = (t, self.past.compare.map(|c| c.since));
        if self.past.at.replace(t).is_none() {
            self.enter_past(cx);
        }
        if self.past.asked != Some(asked) {
            self.past.asked = Some(asked);
            self.load_past(asked, cx);
        }
    }

    /// Everything that reads or acts on a live process by its pid is let go.
    fn enter_past(&mut self, cx: &mut Context<Self>) {
        self.why = None;
        self.listening = None;
        self.what = None;
        self.unit_action = None;
        self.rerun = None;
        self.port_search = None;
        self.trail.clear();
        self.calm.update(cx, |calm, cx| calm.aim(None, cx));
        self.files.update(cx, |files, cx| files.aim(None, cx));
        self.with_rows(cx, |rows| {
            rows.past = true;
            rows.comes_back = None;
            rows.model.set_table(Vec::new());
        });
        let filter = self.rows(cx).model.filter.clone();
        if port_query(&filter).is_some() {
            self.set_query(filter, cx);
        }
    }

    fn leave_past(&mut self, cx: &mut Context<Self>) {
        self.past.at = None;
        self.past.asked = None;
        self.past.answer = None;
        self.past.loading = false;
        self.past.seq += 1;
        self.unsort(cx);
        let live = self.feed.read(cx).latest.as_ref().map(|(_, t)| t.rows.clone());
        self.with_rows(cx, |rows| {
            rows.past = false;
            rows.model.changes.clear();
            rows.model.set_table(live.unwrap_or_default());
        });
        self.inspected = None;
        self.sync_selection(cx);
        let filter = self.rows(cx).model.filter.clone();
        if port_query(&filter).is_some() {
            self.set_query(filter, cx);
        }
        self.sync_inspector(cx);
    }

    fn load_past(&mut self, (t, since): (i64, Option<Since>), cx: &mut Context<Self>) {
        self.past.seq += 1;
        self.past.loading = true;
        let (seq, db, keep, now) = (self.past.seq, self.past.db.clone(), process_days(cx), now_s());
        let task = cx
            .background_executor()
            .spawn(async move { processes_at::read(&db, t, since, keep, now) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.past_answered(seq, result.map_err(|e| format!("History unavailable: {e}").into()), cx)
            })
            .ok();
        })
        .detach();
    }

    pub(super) fn past_answered(&mut self, seq: u64, answer: Result<At, SharedString>, cx: &mut Context<Self>) {
        if seq != self.past.seq || self.past.at.is_none() {
            return;
        }
        self.past.loading = false;
        self.past.answer = Some(answer.map(Rc::new));
        let (rows, moved) = match self.past.shown() {
            Some(At {
                found: Ok(found),
                compared,
                ..
            }) => {
                let moved = self.past.compare.zip(compared.as_ref()).map(|(c, then)| {
                    changes(&found.rows, then, |p| match c.by {
                        Col::Cpu => p.cpu_pct,
                        _ => p.rss_bytes as f64,
                    })
                });
                (found.rows.clone(), moved.unwrap_or_default())
            }
            _ => Default::default(),
        };
        self.with_rows(cx, |table| {
            table.model.changes = moved;
            table.model.set_table(rows);
        });
        if !self.rows(cx).model.table.is_empty() {
            self.select_wanted(cx);
            #[cfg(debug_assertions)]
            self.dev_pick(cx);
        }
        self.follow_past(cx);
        self.refresh(cx);
    }

    /// The inspected process is the selected one as recorded, and stays by its last values where it is not.
    pub(super) fn follow_past(&mut self, cx: &mut Context<Self>) {
        let model = &self.rows(cx).model;
        let selected = model.selected;
        let now = model.selected_process().cloned();
        let kept = self.inspected.take().filter(|p| Some(key(p)) == selected);
        self.inspected = now.or(kept);
        self.trail.clear();
        self.sync_inspector(cx);
    }

    pub(super) fn move_in_time(&mut self, forward: bool, cx: &mut Context<Self>) {
        // the neighbours of the answer on show are only those of its own moment
        if self.past.loading {
            return;
        }
        let Some(to) = self
            .past
            .shown()
            .and_then(|at| if forward { at.after } else { at.before })
        else {
            return;
        };
        self.past.chosen = Some(to);
        self.refresh(cx);
    }

    pub(super) fn back_to_live(&mut self, cx: &mut Context<Self>) {
        self.past.chosen = None;
        go_live(Scope::Processes, cx);
        self.refresh(cx);
        cx.notify();
    }

    fn unsort(&mut self, cx: &mut Context<Self>) {
        self.past.compare = None;
        let stored = load_sort(&prefs().lock().unwrap_or_else(std::sync::PoisonError::into_inner));
        self.with_rows(cx, |table| {
            if table.model.sort == Col::Change {
                (table.model.sort, table.model.descending) = stored.unwrap_or((Col::Memory, true));
                table.model.rebuild();
            }
        });
    }

    pub(super) fn set_compare(&mut self, compare: Option<Compare>, cx: &mut Context<Self>) {
        match compare {
            None => self.unsort(cx),
            Some(compare) => {
                self.past.compare = Some(compare);
                self.with_rows(cx, |table| {
                    table.by = compare.by;
                    table.model.changes.clear();
                    (table.model.sort, table.model.descending) = (Col::Change, true);
                    table.model.rebuild();
                });
                self.past.asked = None;
            }
        }
        self.refresh(cx);
        cx.notify();
    }

    pub(super) fn refuse(window: &mut Window, cx: &mut App) {
        window.push_notification(Notification::warning(OFF), cx);
    }

    pub(super) fn past_bar(&self, cx: &mut Context<Self>) -> Option<Div> {
        let asked = self.past.at?;
        let this = cx.weak_entity();
        let t = theme(cx);
        let at = self.past.shown();
        let found = at.and_then(|a| a.found.as_ref().ok());
        let (title, note, more) = match found {
            Some(s) => {
                let (how, note, more) = match s.grain {
                    Grain::Scan { every } => (
                        format!("every {every} s"),
                        "Every process running then was recorded.",
                        format!("One that started and ended between two readings, {every} s apart, is missing."),
                    ),
                    Grain::Minute => (
                        "1-minute averages".into(),
                        "Every process seen in that minute, with its average.",
                        "One that started and ended between two readings is missing. Threads and open files are the \
                         most seen in the minute."
                            .into(),
                    ),
                };
                let title = format!("As recorded at {} · {how}", when(s.t, Some(s.grain)));
                (title, Some(note), more)
            }
            None => (format!("The past, at {}", when(asked, None)), None, String::new()),
        };
        let nothing = match (self.past.compare, found, at) {
            (Some(_), Some(_), Some(a)) if a.compared.is_none() && !self.past.loading => {
                Some("Nothing was recorded then to compare with.")
            }
            _ => None,
        };
        let step = |id: &'static str, icon: IconName, name: &'static str, forward: bool| {
            let to = at.and_then(|a| if forward { a.after } else { a.before });
            button::named(Button::new(id), name)
                .ghost()
                .small()
                .icon(Icon::new(icon))
                .disabled(to.is_none())
                .on_click(cx.listener(move |this, _, _, cx| this.move_in_time(forward, cx)))
        };
        let compare = self.past.compare;
        let sorted = compare.and_then(|c| Compare::ALL.iter().find(|(of, _)| *of == c));
        let sort = button::button(
            "past-sort",
            sorted.map_or("Sort by change".into(), |(_, label)| format!("Change: {label}")),
            cx,
        )
        .dropdown_caret(true)
        .dropdown_menu_with_anchor(Anchor::TopRight, move |mut menu, _, _| {
            let choices = std::iter::once((None, "Off"));
            for (choice, label) in choices.chain(Compare::ALL.iter().map(|&(c, l)| (Some(c), l))) {
                let this = this.clone();
                menu = menu.item(
                    PopupMenuItem::new(label)
                        .checked(choice == compare)
                        .on_click(move |_, _, cx| {
                            this.update(cx, |this, cx| this.set_compare(choice, cx)).ok();
                        }),
                );
            }
            menu
        });
        Some(
            div()
                .flex()
                .flex_row()
                .flex_wrap()
                .items_center()
                .gap_x(rem_px(10.))
                .gap_y(rem_px(4.))
                .px(rem_px(12.))
                .py(rem_px(5.))
                .border_b_1()
                .border_color(t.hairline)
                .bg(t.orange.opacity(0.08))
                .child(Icon::new(IconName::Clock).small().text_color(t.ink(t.orange)))
                .child(
                    div()
                        .text_size(t.caption)
                        .font_weight(t.weight_semibold)
                        .font_features(t.numbers.clone())
                        .child(said(title)),
                )
                .children(note.map(|note| {
                    div()
                        .id("past-note")
                        .child(caption_said(note, cx))
                        .tooltip(move |window, cx| Tooltip::new(more.clone()).build(window, cx))
                }))
                .children(nothing.map(|n| caption_said(n, cx)))
                .child(div().flex_1())
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(rem_px(6.))
                        .child(step(
                            "past-back",
                            IconName::ChevronLeft,
                            "Previous recorded moment (,)",
                            false,
                        ))
                        .child(step(
                            "past-forward",
                            IconName::ChevronRight,
                            "Next recorded moment (.)",
                            true,
                        ))
                        .child(sort)
                        .child(
                            button::button("past-live", "Back to live", cx)
                                .on_click(cx.listener(|this, _, _, cx| this.back_to_live(cx))),
                        ),
                ),
        )
    }

    /// What stands in the table's place where there are no rows of the past to show.
    pub(super) fn past_instead(&self, cx: &App) -> Option<Div> {
        self.past.at?;
        match &self.past.answer {
            Some(Ok(at)) => at
                .found
                .as_ref()
                .err()
                .map(|&gap| state(State::Nothing, "Not recorded", reason(gap), cx)),
            Some(Err(e)) => Some(state(State::Failed, "Not read", e.clone(), cx)),
            None => Some(reading("Reading what was recorded…", cx)),
        }
        .map(|d| d.when(self.past.loading, |d| d.opacity(0.6)))
    }
}

#[cfg(test)]
mod tests {
    use gpui::{Entity, TestAppContext, VisualTestContext};
    use schema::processes::Process;

    use super::*;
    use crate::data::processes_at::tests::{T, history, scans};
    use crate::ui::actions::{
        ContinueProcess, EndProcess, KillProcess, NextMoment, PauseProcess, PreviousMoment, RestoreProcess, SlowProcess,
    };
    use crate::ui::context::{Link, Subject};
    use crate::ui::shell::{Shell, Tab, navigate, settle, test_window};
    use crate::ui::views::View;
    use crate::ui::widgets::range::{period, pick};
    use crate::ui::widgets::table::Rows;

    fn live(pid: u32, start: i64, comm: &str) -> Process {
        Process {
            pid,
            start_time: start as u64,
            comm: comm.into(),
            user: super::super::current_user(),
            ..Process::default()
        }
    }

    /// pid 40 was `backup` until T+30, an hour of nothing, then `editor`; live it is `editor`.
    fn made_up() -> (tempfile::TempDir, PathBuf) {
        // recorded as our own, so that only the past keeps them from being ended
        let ours = super::super::current_user().unwrap();
        history(
            &[
                (
                    (1, 1, T - 500, "init"),
                    [scans(T, T + 30), scans(T + 900, T + 930)].concat(),
                    vec![],
                ),
                ((2, 40, T - 100, "backup"), scans(T, T + 30), vec![]),
                ((3, 40, T + 800, "editor"), scans(T + 900, T + 930), vec![]),
            ],
            &format!("UPDATE procs SET user = '{ours}'"),
        )
    }

    fn open(cx: &mut TestAppContext) -> (Entity<Shell>, Entity<Processes>, &mut VisualTestContext) {
        let (shell, cx) = test_window(cx);
        shell.update(cx, |s, cx| {
            s.feed_table(vec![live(1, T - 500, "init"), live(40, T + 800, "editor")], cx)
        });
        cx.update(|_, cx| navigate(Tab::Processes, View::Main, Link::default(), cx));
        settle(cx);
        let screen = shell.read_with(cx, |s, _| s.screen::<Processes>().unwrap());
        (shell, screen, cx)
    }

    fn go_back(screen: &Entity<Processes>, path: &std::path::Path, t: i64, cx: &mut VisualTestContext) {
        screen.update(cx, |this, cx| {
            this.past.db = path.to_owned();
            this.past.chosen = Some(t);
            this.refresh(cx);
        });
        settle(cx);
    }

    fn shown(screen: &Entity<Processes>, cx: &mut VisualTestContext) -> Vec<String> {
        screen.read_with(cx, |this, cx| {
            let mut names: Vec<String> = this.rows(cx).model.table.iter().map(|p| p.comm.clone()).collect();
            names.sort();
            names
        })
    }

    fn select(screen: &Entity<Processes>, instance: (u32, u64), cx: &mut VisualTestContext) {
        screen.update(cx, |this, cx| {
            this.with_rows(cx, |rows| rows.model.selected = Some(instance));
            this.sync_selection(cx);
        });
        settle(cx);
    }

    fn offered(cx: &mut VisualTestContext) -> Vec<bool> {
        cx.update(|window, cx| {
            [
                &EndProcess as &dyn gpui::Action,
                &KillProcess,
                &PauseProcess,
                &SlowProcess,
                &ContinueProcess,
                &RestoreProcess,
            ]
            .iter()
            .map(|a| window.is_action_available(*a, cx))
            .collect()
        })
    }

    #[gpui::test]
    fn nothing_reaches_a_live_process_from_the_past(cx: &mut TestAppContext) {
        // its pid may be another program's now, and ending that one cannot be undone
        let (_dir, path) = made_up();
        let (_shell, screen, cx) = open(cx);
        select(&screen, (40, (T + 800) as u64), cx);
        cx.simulate_keystrokes("home");
        settle(cx);
        go_back(&screen, &path, T + 930, cx);
        assert_eq!(shown(&screen, cx), ["editor", "init"]);
        cx.update(|window, cx| screen.read(cx).keys.clone().focus(window, cx));
        settle(cx);
        screen.read_with(cx, |this, cx| {
            assert!(this.why.is_none() && this.listening.is_none() && this.what.is_none());
            assert!(!this.calm.read(cx).aimed(), "nothing to pause or slow");
            assert!(this.trail.is_empty(), "no live reading is shown as recorded");
            assert!(this.inspected.is_some(), "the selection is kept");
        });
        assert_eq!(offered(cx), [true; 6], "each is there to say why it is off");
        for action in [
            &EndProcess as &dyn gpui::Action,
            &KillProcess,
            &PauseProcess,
            &SlowProcess,
            &ContinueProcess,
            &RestoreProcess,
        ] {
            let asked = action.boxed_clone();
            cx.update(|window, cx| window.dispatch_action(asked, cx));
            settle(cx);
            cx.update(|window, cx| {
                assert!(!window.has_active_dialog(cx), "{} asks to act", action.name());
            });
        }
        screen.update_in(cx, |this, window, cx| {
            this.ask_to_end(super::super::Signal::Term, window, cx)
        });
        settle(cx);
        cx.update(|window, cx| assert!(!window.has_active_dialog(cx)));
        screen.read_with(cx, |this, cx| {
            let rows = this.rows(cx);
            assert!(rows.past, "so its menu has no live entries");
            assert!(rows.selected().is_some());
        });
    }

    #[gpui::test]
    fn moving_in_time_keeps_the_selection_only_for_the_same_instance(cx: &mut TestAppContext) {
        let (_dir, path) = made_up();
        let (_shell, screen, cx) = open(cx);
        go_back(&screen, &path, T + 30, cx);
        assert_eq!(
            shown(&screen, cx),
            ["backup", "init"],
            "ended since, and there at its time"
        );
        select(&screen, (40, (T - 100) as u64), cx);
        screen.read_with(cx, |this, _| {
            assert_eq!(this.inspected.as_ref().unwrap().comm, "backup")
        });
        cx.update(|window, cx| {
            screen.read(cx).keys.clone().focus(window, cx);
            assert!(window.is_action_available(&NextMoment, cx));
        });
        cx.simulate_keystrokes(".");
        settle(cx);
        assert_eq!(shown(&screen, cx), ["editor", "init"], "over the gap in one step");
        screen.read_with(cx, |this, cx| {
            assert!(
                this.rows(cx).model.selected_process().is_none(),
                "editor has its pid, not its place"
            );
        });
        cx.simulate_keystrokes(",");
        settle(cx);
        screen.read_with(cx, |this, cx| {
            assert_eq!(this.rows(cx).model.selected_process().unwrap().comm, "backup");
        });
    }

    #[gpui::test]
    fn back_to_live_shows_what_runs_and_takes_its_keys_away(cx: &mut TestAppContext) {
        let (_dir, path) = made_up();
        let (_shell, screen, cx) = open(cx);
        go_back(&screen, &path, T + 30, cx);
        screen.update(cx, |this, cx| this.back_to_live(cx));
        settle(cx);
        assert_eq!(shown(&screen, cx), ["editor", "init"]);
        cx.update(|window, cx| {
            screen.read(cx).keys.clone().focus(window, cx);
        });
        settle(cx);
        cx.update(|window, cx| {
            assert!(!window.is_action_available(&PreviousMoment, cx));
            assert!(!window.is_action_available(&NextMoment, cx));
        });
    }

    #[gpui::test]
    fn an_exact_range_shows_its_end_and_a_gap_no_table(cx: &mut TestAppContext) {
        let (_dir, path) = made_up();
        let (_shell, screen, cx) = open(cx);
        screen.update(cx, |this, _| this.past.db = path.clone());
        cx.update(|_, cx| {
            pick(Scope::Processes, Period::Exact(T, T + 500), cx);
            assert!(!period(Scope::Processes, cx).live());
        });
        screen.update(cx, |this, cx| this.refresh(cx));
        settle(cx);
        screen.read_with(cx, |this, cx| {
            let at = this.past.shown().unwrap();
            assert_eq!((at.asked, at.found.is_err()), (T + 500, true));
            assert!(this.past_instead(cx).is_some(), "said, not an empty table");
        });
        // a feed that comes in meanwhile must not put live rows under the past's bar
        screen.update(cx, |this, cx| this.on_feed(cx));
        assert!(shown(&screen, cx).is_empty());
    }

    #[gpui::test]
    fn a_late_answer_never_overwrites_a_newer_one(cx: &mut TestAppContext) {
        let (_dir, path) = made_up();
        let (_shell, screen, cx) = open(cx);
        let old = processes_at::read(&path, T + 930, None, 7, T + 3600).unwrap();
        go_back(&screen, &path, T + 30, cx);
        screen.update(cx, |this, cx| {
            let late = this.past.seq - 1;
            this.past_answered(late, Ok(old), cx);
        });
        assert_eq!(shown(&screen, cx), ["backup", "init"]);
    }

    #[gpui::test]
    fn a_link_with_a_time_opens_at_it_and_one_to_a_running_process_live(cx: &mut TestAppContext) {
        let (_shell, _screen, cx) = open(cx);
        let at = |cx: &mut VisualTestContext, shell: &Entity<Shell>| {
            let screen = shell.read_with(cx, |s, _| s.screen::<Processes>().unwrap());
            screen.read_with(cx, |this, _| this.past.at)
        };
        cx.update(|_, cx| navigate(Tab::Processes, View::Main, Link::at(T as u64 * 1_000_000), cx));
        settle(cx);
        assert_eq!(at(cx, &_shell), Some(T));
        let subject = Subject::Process {
            comm: "editor".into(),
            instance: Some((40, (T + 800) as u64)),
        };
        cx.update(|_, cx| navigate(Tab::Processes, View::Main, subject.into(), cx));
        settle(cx);
        assert_eq!(at(cx, &_shell), None);
    }

    #[gpui::test]
    fn each_row_is_one_sentence_and_its_menu_opens_by_key(cx: &mut TestAppContext) {
        use crate::ui::widgets::{met, nameless};

        let (_shell, screen, cx) = open(cx);
        cx.simulate_resize(gpui::size(gpui::px(1400.), gpui::px(900.)));
        select(&screen, (40, (T + 800) as u64), cx);
        cx.update(|_, cx| screen.update(cx, |this, cx| this.toggle_inspector(cx)));
        settle(cx);
        let all = met(cx);
        assert_eq!(nameless(&all), Vec::<String>::new());
        // read cell by cell, a row of twenty figures says nothing about which program they are
        let row = screen.read_with(cx, |this, cx| {
            let rows = this.rows(cx);
            let at = crate::ui::widgets::table::selected_row(rows).expect("selected");
            rows.name(at, cx)
        });
        assert!(row.starts_with("editor, "), "{row}");
        assert!(
            row.contains(" of memory, ") && row.ends_with(" percent of the processor"),
            "{row}"
        );

        let list = screen.read_with(cx, |this, _| this.keys.clone());
        cx.update(|window, cx| list.focus(window, cx));
        settle(cx);
        cx.simulate_keystrokes("shift-f10");
        settle(cx);
        let focused = cx.update(|window, cx| window.focused(cx));
        assert!(focused.is_some_and(|f| f != list), "the row's menu has the keys");
    }
}
