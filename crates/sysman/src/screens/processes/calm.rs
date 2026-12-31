use std::rc::Rc;

use gpui::{
    App, Context, Div, Entity, IntoElement, ParentElement, Render, SharedString, Styled, Window, div,
    prelude::FluentBuilder,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::notification::Notification;
use gpui_component::{Disableable, Icon, Sizable, WindowExt};
use gpui_kit_assets::IconName;

use super::Key;
use crate::data::calm::{self, Group, Kind, Live, Mark};
use crate::ui::theme::{Theme, rem_px, theme};
use crate::ui::widgets::button;
use crate::ui::widgets::confirm::Confirm;
use crate::ui::widgets::inspector::{action, actions, section};
use crate::ui::widgets::mark::ToneColour as _;
use crate::ui::widgets::mark::{Tone, badge, status_said};
use crate::ui::widgets::text::{caption_said, footnote_said};

pub const PAUSE: &str = "Pause…";
pub const SLOW: &str = "Give it less of the processor";
const NOT_PAUSED: &str = "It can't be paused.";
const NOT_SLOWED: &str = "It can't be given less.";
const NEITHER: &str = "It can't be paused or slowed.";

pub trait MarkLook {
    fn word(self) -> &'static str;
    fn tone(self) -> Tone;
    fn colour(self, t: &Theme) -> gpui::Hsla;
    fn back(self) -> &'static str;
    fn back_icon(self) -> IconName;
    fn says(self, name: &str) -> String;
}

impl MarkLook for Kind {
    fn word(self) -> &'static str {
        match self {
            Self::Paused => "Paused",
            Self::Slowed => "Slowed",
        }
    }

    fn tone(self) -> Tone {
        match self {
            Self::Paused => Tone::Warning,
            Self::Slowed => Tone::Notice,
        }
    }

    fn colour(self, t: &Theme) -> gpui::Hsla {
        self.tone().colour(t)
    }

    fn back(self) -> &'static str {
        match self {
            Self::Paused => "Continue",
            Self::Slowed => "Back to normal",
        }
    }

    fn back_icon(self) -> IconName {
        match self {
            Self::Paused => IconName::Play,
            Self::Slowed => IconName::Undo2,
        }
    }

    fn says(self, name: &str) -> String {
        match self {
            Self::Paused => format!("{name} is paused"),
            Self::Slowed => format!("{name} gets less of the processor"),
        }
    }
}

/// The marks of one process; a paused one comes first, as being slow means nothing while it stands still.
pub fn marks_of(marks: &[Mark], pid: u32) -> Vec<&Mark> {
    let mut of: Vec<&Mark> = marks.iter().filter(|m| m.pids.contains(&pid)).collect();
    of.sort_by_key(|m| m.kind == Kind::Slowed);
    of
}

pub struct Calm {
    selected: Option<Key>,
    group: Option<Result<Group, String>>,
    marks: Rc<[Mark]>,
    reading: bool,
    busy: bool,
}

impl Calm {
    pub fn new() -> Self {
        Self {
            selected: None,
            group: None,
            marks: Rc::from([]),
            reading: false,
            busy: false,
        }
    }

    pub fn marks(&self) -> Rc<[Mark]> {
        self.marks.clone()
    }

    /// Whether the selected process has a button to pause or slow it.
    pub fn offers(&self, kind: Kind) -> Option<Key> {
        let key = self.selected.filter(|_| !self.busy)?;
        let Some(Ok(group)) = &self.group else { return None };
        let may = match kind {
            Kind::Paused => &group.pause,
            Kind::Slowed => &group.slow,
        };
        let on = marks_of(&self.marks, key.0).iter().any(|m| m.kind == kind);
        (may.is_ok() && !on).then_some(key)
    }

    /// What undoing it would act on.
    pub fn mark_of(&self, kind: Kind) -> Option<Mark> {
        let key = self.selected.filter(|_| !self.busy)?;
        let mark = marks_of(&self.marks, key.0).into_iter().find(|m| m.kind == kind);
        mark.cloned()
    }

    /// `None` for another user's process too, which this user's service manager does not have.
    pub fn aim(&mut self, selected: Option<Key>, cx: &mut Context<Self>) {
        if self.selected == selected {
            return;
        }
        self.selected = selected;
        self.group = None;
        self.look(cx);
        cx.notify();
    }

    pub fn aimed(&self) -> bool {
        self.selected.is_some()
    }

    fn look(&mut self, cx: &mut Context<Self>) {
        let Some((pid, start)) = self.selected else { return };
        let task = cx
            .background_executor()
            .spawn(async move { with_desk(|desk| calm::look(desk, pid, start)) });
        cx.spawn(async move |this, cx| {
            let group = task.await;
            this.update(cx, |this, cx| {
                if this.selected == Some((pid, start)) {
                    this.group = Some(group);
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        if self.reading {
            return;
        }
        self.reading = true;
        let task = cx.background_executor().spawn(async { with_desk(calm::marks) });
        cx.spawn(async move |this, cx| {
            let marks = task.await;
            this.update(cx, |this, cx| {
                this.reading = false;
                this.found(marks, cx);
            })
            .ok();
        })
        .detach();
    }

    fn found(&mut self, marks: Vec<Mark>, cx: &mut Context<Self>) {
        if *self.marks == *marks {
            return;
        }
        self.marks = marks.into();
        self.look(cx);
        cx.notify();
    }

    /// Looks again at what a pause would reach, so that the question names what is there now.
    pub fn ask_to_pause(&mut self, (pid, start): Key, window: &mut Window, cx: &mut Context<Self>) {
        let task = cx
            .background_executor()
            .spawn(async move { with_desk(|desk| calm::look(desk, pid, start)) });
        cx.spawn_in(window, async move |this, cx| {
            let looked = task.await;
            this.update_in(cx, |_, window, cx| {
                let group = match looked.and_then(|g| g.pause.clone().map(|()| g)) {
                    Ok(group) => group,
                    Err(why) => return refused(NOT_PAUSED, why, window, cx),
                };
                let (title, explain) = group.question();
                let this = cx.weak_entity();
                Confirm {
                    title: title.into(),
                    explain: explain.into(),
                    action: "Pause",
                    danger: false,
                }
                .ask(
                    move |window, cx| {
                        let (name, unit) = (group.name.clone(), group.unit.clone());
                        this.update(cx, |this, cx| {
                            let failed = format!("Could not pause {name}");
                            let work = move || with_desk(|desk| calm::pause(desk, (pid, start), &unit));
                            this.run(work, Kind::Paused.says(&name), failed, window, cx);
                        })
                        .ok();
                    },
                    window,
                    cx,
                );
            })
            .ok();
        })
        .detach();
    }

    pub fn slow(&mut self, (pid, start): Key, window: &mut Window, cx: &mut Context<Self>) {
        let task = cx
            .background_executor()
            .spawn(async move { with_desk(|desk| calm::look(desk, pid, start)) });
        cx.spawn_in(window, async move |this, cx| {
            let looked = task.await;
            this.update_in(cx, |this, window, cx| {
                let group = match looked.and_then(|g| g.slow.clone().map(|()| g)) {
                    Ok(group) => group,
                    Err(why) => return refused(NOT_SLOWED, why, window, cx),
                };
                let failed = format!("Could not slow {}", group.name);
                let done = format!("Less of the processor for {}", group.reach());
                let work = move || with_desk(|desk| calm::slow(desk, (pid, start), &group.unit));
                this.run(work, done, failed, window, cx);
            })
            .ok();
        })
        .detach();
    }

    pub fn undo(&mut self, mark: &Mark, window: &mut Window, cx: &mut Context<Self>) {
        let (kind, unit, name) = (mark.kind, mark.unit.clone(), &mark.name);
        let (done, failed) = match kind {
            Kind::Paused => (format!("{name} runs on"), format!("Could not continue {name}")),
            Kind::Slowed => (
                format!("{name} gets its usual share again"),
                format!("Could not give {name} its usual share"),
            ),
        };
        let work = move || with_desk(|desk| calm::undo(desk, kind, &unit));
        self.run(work, done, failed, window, cx);
    }

    fn run(
        &mut self,
        work: impl FnOnce() -> Result<(), String> + Send + 'static,
        done: String,
        failed: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.busy = true;
        cx.notify();
        let task = cx.background_executor().spawn(async move {
            let result = work();
            (result, with_desk(calm::marks))
        });
        cx.spawn_in(window, async move |this, cx| {
            let (result, marks) = task.await;
            this.update_in(cx, |this, window, cx| {
                this.busy = false;
                let note = match result {
                    Ok(()) => Notification::success(done),
                    Err(e) => Notification::error(format!("{failed}: {e}")),
                };
                window.push_notification(note, cx);
                this.found(marks, cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn back(&self, id: SharedString, mark: &Mark, this: &Entity<Self>) -> Button {
        let (this, mark) = (this.clone(), mark.clone());
        action(id, mark.kind.back_icon(), mark.kind.back())
            .disabled(self.busy)
            .on_click(move |_, window, cx| this.update(cx, |c, cx| c.undo(&mark, window, cx)))
    }
}

fn with_desk<T>(f: impl FnOnce(&dyn calm::Desk) -> T) -> T {
    #[cfg(test)]
    if let Some(desk) = calm::tests::installed() {
        return f(&*desk);
    }
    f(&Live::default())
}

fn refused(what: &str, why: String, window: &mut Window, cx: &mut App) {
    window.push_notification(Notification::warning(format!("{what} {why}")), cx);
}

/// What is paused or slowed anywhere, so that it is found again whatever the list shows.
pub fn strip(calm: &Entity<Calm>, cx: &App) -> Option<Div> {
    let t = theme(cx);
    let this = calm.read(cx);
    let lines = this.marks.iter().enumerate().map(|(i, mark)| {
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap(rem_px(8.))
            .text_size(t.caption)
            .child(status_said(mark.kind.colour(t), mark.kind.says(&mark.name)))
            .child(this.back(format!("calm-strip-{i}").into(), mark, calm))
    });
    (!this.marks.is_empty()).then(|| div().flex().flex_row().flex_wrap().gap_x(rem_px(16.)).children(lines))
}

pub fn cell(row: usize, mark: &Mark, calm: &Entity<Calm>, cx: &App) -> Div {
    let (this, of) = (calm.clone(), mark.clone());
    div()
        .flex_shrink_0()
        .flex()
        .flex_row()
        .items_center()
        .gap(rem_px(2.))
        .child(badge(mark.kind.word(), mark.kind.colour(theme(cx)), cx))
        .child(
            button::named(Button::new(("calm-back", row)), mark.kind.back())
                .ghost()
                .xsmall()
                .icon(Icon::new(mark.kind.back_icon()))
                .on_click(move |_, window, cx| {
                    cx.stop_propagation();
                    this.update(cx, |c, cx| c.undo(&of, window, cx));
                }),
        )
}

impl Render for Calm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let this = cx.entity();
        let body = section(IconName::Hand, "Pause or slow down", cx);
        let Some(key) = self.selected else { return body };
        let marks = marks_of(&self.marks, key.0);
        let states = marks.iter().enumerate().map(|(i, mark)| {
            div()
                .flex()
                .flex_col()
                .gap(rem_px(2.))
                .text_size(theme(cx).caption)
                .child(status_said(
                    mark.kind.colour(theme(cx)),
                    format!("{}.", mark.kind.says(&mark.name)),
                ))
                .child(caption_said(mark.lasts(), cx))
                .child(actions().child(self.back(format!("calm-back-{i}").into(), mark, &this)))
        });
        let body = body.children(states);
        let group = match &self.group {
            None => return body,
            Some(Err(why)) => return body.child(footnote_said(format!("{NEITHER} {why}"), cx)),
            Some(Ok(group)) => group,
        };
        let on = |kind| marks.iter().any(|m| m.kind == kind);
        let why = match (&group.pause, &group.slow) {
            (Err(pause), Err(slow)) if pause == slow => vec![format!("{NEITHER} {pause}")],
            (pause, slow) => [(Kind::Paused, NOT_PAUSED, pause), (Kind::Slowed, NOT_SLOWED, slow)]
                .into_iter()
                .filter(|(kind, ..)| !on(*kind))
                .filter_map(|(_, what, may)| Some(format!("{what} {}", may.as_ref().err()?)))
                .collect(),
        };
        let pause = group.pause.is_ok().then(|| {
            action("calm-pause", IconName::Pause, PAUSE)
                .disabled(self.busy)
                .on_click(cx.listener(move |this, _, window, cx| this.ask_to_pause(key, window, cx)))
        });
        let slow = group.slow.is_ok().then(|| {
            action("calm-slow", IconName::Gauge, SLOW)
                .disabled(self.busy)
                .on_click(cx.listener(move |this, _, window, cx| this.slow(key, window, cx)))
        });
        let offers = pause.is_some() || slow.is_some();
        body.when(offers, |d| {
            d.child(caption_said(format!("For {}.", group.reach()), cx))
                .child(actions().children(pause).children(slow))
        })
        .children(why.into_iter().map(|w| footnote_said(w, cx)))
    }
}

#[cfg(test)]
mod tests {
    use gpui::{AppContext, TestAppContext};

    use super::*;

    fn mark(kind: Kind, pids: &[u32]) -> Mark {
        Mark {
            kind,
            unit: "a.scope".into(),
            name: "a".into(),
            pids: pids.into(),
            until_closed: true,
        }
    }

    #[test]
    fn a_process_that_is_both_is_shown_as_paused_first() {
        let marks = [
            mark(Kind::Slowed, &[1, 2]),
            mark(Kind::Paused, &[2]),
            mark(Kind::Paused, &[3]),
        ];
        let kinds = |pid| -> Vec<Kind> { marks_of(&marks, pid).iter().map(|m| m.kind).collect() };
        assert_eq!(kinds(2), [Kind::Paused, Kind::Slowed]);
        assert_eq!(kinds(1), [Kind::Slowed]);
        assert!(kinds(4).is_empty());
    }

    #[gpui::test]
    fn an_answer_about_one_process_never_stands_under_another(cx: &mut TestAppContext) {
        let calm = cx.new(|_| Calm::new());
        calm.update(cx, |c, cx| c.aim(Some((u32::MAX, 1)), cx));
        cx.run_until_parked();
        calm.update(cx, |c, cx| {
            assert!(c.group.as_ref().is_some_and(Result::is_err));
            c.aim(Some((u32::MAX - 1, 1)), cx);
            assert!(c.group.is_none());
            c.aim(None, cx);
        });
        cx.run_until_parked();
        calm.read_with(cx, |c, _| assert!(c.group.is_none()));
    }
}
