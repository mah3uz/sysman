mod fields;
mod one;

use std::collections::HashMap;

use gpui::{
    AnyElement, App, AppContext, ClipboardItem, Context, Entity, FocusHandle, InteractiveElement, IntoElement,
    KeyDownEvent, MouseButton, ParentElement, Pixels, Render, ScrollHandle, ScrollStrategy, SharedString,
    StatefulInteractiveElement, Styled, Subscription, UniformListScrollHandle, Window, div, prelude::FluentBuilder,
};
use gpui_base::TestSupportExt as _;
use gpui_component::button::Button;
use gpui_component::{Icon, Sizable};
use gpui_kit_assets::IconName;
use jiff::tz::TimeZone;

use self::fields::{Draft, Fields};
use super::question;
use crate::charts::format::sentence_case;
use crate::data::cases::{self, Broken, Case, State as Ended, writer};
use crate::data::logs::names::Names;
use crate::data::logs::now_us;
use crate::ui::context::{Link, Subject};
use crate::ui::now::{cases_changed, follow_cases};
use crate::ui::places::Keep;
use crate::ui::shell::Tab;
use crate::ui::theme::sizes::BODY;
use crate::ui::theme::{rem_px, theme};
use crate::ui::views;
use crate::ui::widgets::layout;
use crate::ui::widgets::mark::ToneColour as _;
use crate::ui::widgets::mark::{Tone, row_mark, status};
use crate::ui::widgets::rows::{self, LIST_CONTEXT, ListKey, cell, list_key, row, rows as list};
use crate::ui::widgets::sidebar::{self, Side, Sidebar, Widths};
use crate::ui::widgets::state::{State, reading, state};
use crate::ui::widgets::text::announced;
use crate::ui::widgets::toolbar::{inspector_button, toolbar};

const INSPECTOR: Widths = Widths::new(352., 280., 600.);
/// Below this the list keeps the name and how it ended, and gives up what helped.
const WIDE: f32 = 640.;
const NO_CASES: &str =
    "When a problem is solved in Ask, you can keep it here. If it comes back, sysman shows what helped.";

pub fn ended(state: Ended) -> (Tone, &'static str) {
    match state {
        Ended::Open => (Tone::Notice, "Open"),
        Ended::Helped => (Tone::Good, "Helped"),
        Ended::DidNotHelp => (Tone::Warning, "Did not help"),
        Ended::Unknown => (Tone::Quiet, "Unknown"),
    }
}

fn stands(case: &Case) -> (Tone, &'static str) {
    match case.came_back() {
        Some(_) => (Tone::Warning, "Came back"),
        None => ended(case.state),
    }
}

/// What an assistant wrote is shown as its words, not as sysman's.
fn quoted(text: &str, by: Option<&str>) -> String {
    match by {
        Some(_) => format!("“{text}”"),
        None => text.to_owned(),
    }
}

fn helped(case: &Case) -> String {
    match (case.helped(), case.state) {
        (Some((text, None)), _) => text.to_owned(),
        (Some((text, by)), _) => format!("{} says: {}", sentence_case(&writer(by)), quoted(text, by)),
        (None, Ended::Open) => "Nothing yet".into(),
        (None, _) => "Not noted".into(),
    }
}

#[derive(Debug, Clone, PartialEq)]
enum Row {
    Case(Box<Case>),
    Broken(Broken),
}

impl Row {
    fn id(&self) -> &str {
        match self {
            Self::Case(case) => &case.id,
            Self::Broken(broken) => &broken.id,
        }
    }

    fn number(&self) -> u32 {
        self.id()[1..].parse().unwrap_or_default()
    }
}

fn read() -> Result<Vec<Row>, String> {
    let all = cases::list()?;
    let good = all.cases.into_iter().map(|c| Row::Case(Box::new(c)));
    let mut rows: Vec<Row> = good.chain(all.broken.into_iter().map(Row::Broken)).collect();
    rows.sort_by_key(|r| std::cmp::Reverse(r.number()));
    Ok(rows)
}

struct Notice {
    title: SharedString,
    detail: SharedString,
}

#[derive(Debug, Clone, Default)]
pub struct Kept {
    pub(super) open: Option<String>,
    drafts: HashMap<String, Draft>,
}

pub struct Cases {
    /// `None` until they were read.
    rows: Option<Result<Vec<Row>, String>>,
    open: Option<String>,
    /// What is being written, by the case it is for.
    drafts: HashMap<String, Draft>,
    fields: Option<Fields>,
    all_evidence: bool,
    writing: bool,
    notice: Option<Notice>,
    /// Another one after each read and write, so that an older read never takes the place of a newer one.
    round: u64,
    right: Entity<Sidebar>,
    scroll: UniformListScrollHandle,
    details: ScrollHandle,
    keys: FocusHandle,
    active: Option<Subscription>,
}

impl Keep for Cases {
    type State = Kept;

    fn keep(&self, _: &App) -> Kept {
        Kept {
            open: self.open.clone(),
            drafts: self.drafts.clone(),
        }
    }

    fn keys(&self) -> Option<FocusHandle> {
        Some(self.keys.clone())
    }
}

impl Cases {
    pub fn new(kept: Option<Kept>, link: &Link, cx: &mut Context<Self>) -> Self {
        let mut kept = kept.unwrap_or_default();
        if let Some(Subject::Case(id)) = &link.subject {
            kept.open = Some(id.clone());
        }
        let right = cx.new(|_| Sidebar::on_demand("cases.right", Side::Right, INSPECTOR));
        cx.observe(&right, |_, _, cx| cx.notify()).detach();
        follow_cases(cx, |this: &mut Self, cx| {
            if !this.writing {
                this.reload(cx);
            }
        });
        let mut this = Self {
            rows: None,
            open: kept.open,
            drafts: kept.drafts,
            fields: None,
            all_evidence: false,
            writing: false,
            notice: None,
            round: 0,
            right,
            scroll: UniformListScrollHandle::new(),
            details: ScrollHandle::new(),
            keys: cx.focus_handle(),
            active: None,
        };
        this.reload(cx);
        this
    }

    fn reload(&mut self, cx: &mut Context<Self>) {
        self.round += 1;
        let round = self.round;
        let task = cx.background_executor().spawn(async { read() });
        cx.spawn(async move |this, cx| {
            let rows = task.await;
            this.update(cx, |this, cx| {
                if this.round == round {
                    this.take(rows, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    fn take(&mut self, mut rows: Result<Vec<Row>, String>, cx: &mut Context<Self>) {
        let first = self.rows.is_none();
        let before = self.at();
        if let (Ok(rows), Some(id)) = (&mut rows, self.open.clone())
            && !rows.iter().any(|r| r.id() == id)
        {
            // removed by someone else while something is being written for it, which can still be copied out
            match before.and_then(|at| self.rows().get(at)).cloned() {
                Some(old) if self.drafts.contains_key(&id) => {
                    let at = rows.partition_point(|r| r.number() > old.number());
                    rows.insert(at, old);
                }
                _ => self.open = None,
            }
        }
        self.rows = Some(rows);
        if first && let Some(at) = self.at() {
            self.scroll.scroll_to_item(at, ScrollStrategy::Nearest);
            self.right.update(cx, |s, cx| s.set_collapsed(false, cx));
        }
        if self.open.is_none() {
            self.right.update(cx, |s, cx| s.set_collapsed(true, cx));
        }
        cx.notify();
    }

    fn rows(&self) -> &[Row] {
        match &self.rows {
            Some(Ok(rows)) => rows,
            _ => &[],
        }
    }

    fn at(&self) -> Option<usize> {
        let id = self.open.as_deref()?;
        self.rows().iter().position(|r| r.id() == id)
    }

    fn select(&mut self, at: Option<usize>, cx: &mut Context<Self>) {
        let id = at.and_then(|at| self.rows().get(at)).map(|r| r.id().to_owned());
        if id != self.open {
            self.all_evidence = false;
            self.notice = None;
            self.details.set_offset(gpui::Point::default());
        }
        if let Some(at) = at {
            self.scroll.scroll_to_item(at, ScrollStrategy::Nearest);
        }
        self.right.update(cx, |s, cx| s.set_collapsed(id.is_none(), cx));
        self.open = id;
        cx.notify();
    }

    /// Writes the case that is shown, unless someone else wrote it since it was read.
    fn save(&mut self, draft: &Draft, cx: &mut Context<Self>) {
        let Some(Row::Case(mut case)) = self.at().map(|at| self.rows()[at].clone()) else {
            return;
        };
        if std::mem::replace(&mut self.writing, true) {
            return;
        }
        let shown = case.revision;
        draft.put(&mut case, now_us());
        self.notice = None;
        cx.notify();
        let id = case.id.clone();
        let task = cx.background_executor().spawn(async move {
            let saved = cases::save(&mut case).map(|()| case.clone());
            saved.map_err(|why| (why, cases::read(&case.id).ok().filter(|now| now.revision != shown)))
        });
        cx.spawn(async move |this, cx| {
            let saved = task.await;
            this.update(cx, |this, cx| {
                this.writing = false;
                this.round += 1;
                match saved {
                    Ok(case) => {
                        this.drafts.remove(&id);
                        this.put(case);
                        cases_changed(cx);
                    }
                    Err((_, Some(now))) => {
                        this.put(Box::new(now));
                        this.warn(
                            format!("Case {id} was changed by someone else"),
                            "It is shown as it is now. Nothing was written, and what you typed is still here.",
                        );
                    }
                    Err((why, None)) => this.warn("The case was not saved", why),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Works with the case as it is now, so nothing that someone else wrote is lost.
    fn watch(&mut self, id: String, on: bool, cx: &mut Context<Self>) {
        if std::mem::replace(&mut self.writing, true) {
            return;
        }
        self.notice = None;
        cx.notify();
        let task = cx.background_executor().spawn(async move {
            cases::change(&id, |case| match on {
                true => case.watch_for_a_week(now_us()),
                false => case.stop_watching(),
            })
        });
        cx.spawn(async move |this, cx| {
            let changed = task.await;
            this.update(cx, |this, cx| {
                this.writing = false;
                this.round += 1;
                match changed {
                    Ok(case) => {
                        this.put(Box::new(case));
                        cases_changed(cx);
                    }
                    Err(why) => this.warn("The case was not saved", why),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn put(&mut self, case: Box<Case>) {
        if let Some(Ok(rows)) = &mut self.rows
            && let Some(row) = rows.iter_mut().find(|r| r.id() == case.id)
        {
            *row = Row::Case(case);
        }
    }

    fn warn(&mut self, title: impl Into<SharedString>, detail: impl Into<SharedString>) {
        self.notice = Some(Notice {
            title: title.into(),
            detail: detail.into(),
        });
        self.details.scroll_to_bottom();
    }

    fn remove(&mut self, id: String, cx: &mut Context<Self>) {
        let of = id.clone();
        let task = cx.background_executor().spawn(async move { cases::remove(&of) });
        cx.spawn(async move |this, cx| {
            let removed = task.await;
            this.update(cx, |this, cx| {
                match removed {
                    Ok(()) => {
                        this.drafts.remove(&id);
                        this.reload(cx);
                        cases_changed(cx);
                    }
                    Err(why) => this.warn("The case was not deleted", why),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn copy_report(&self, case: &Case, cx: &mut Context<Self>) {
        let case = case.clone();
        let made = cx
            .background_spawn(async move { cases::report(&case, &mut Names::of_this_computer(), &TimeZone::system()) });
        cx.spawn(async move |_, cx| {
            let text = made.await;
            cx.update(|cx| cx.write_to_clipboard(ClipboardItem::new_string(text)));
        })
        .detach();
    }

    fn list(&self, wide: bool, cx: &mut Context<Self>) -> AnyElement {
        let rows = match &self.rows {
            None => return reading("Reading the cases…", cx).into_any_element(),
            Some(Err(why)) => {
                return state(State::Failed, "The cases cannot be read", why.clone(), cx).into_any_element();
            }
            Some(Ok(rows)) if rows.is_empty() => {
                return state(State::Nothing, "No cases yet", NO_CASES, cx).into_any_element();
            }
            Some(Ok(rows)) => rows,
        };
        let build = cx.processor(move |this: &mut Self, range: std::ops::Range<usize>, _, cx| {
            range.map(|i| this.line(i, wide, cx)).collect()
        });
        list("cases-list", rows.len(), &self.scroll, build, cx).into_any_element()
    }

    fn line(&self, i: usize, wide: bool, cx: &mut Context<Self>) -> AnyElement {
        let t = theme(cx);
        let of = &self.rows()[i];
        let (day, icon, name, what, (tone, word)) = match of {
            Row::Case(c) => (
                question::day_of(c.opened_us, now_us()),
                c.things.first().map_or(IconName::LifeBuoy, question::icon),
                match c.by.as_deref() {
                    None => c.title.clone(),
                    by => format!("{}, written by {}", quoted(&c.title, by), writer(by)),
                },
                helped(c),
                stands(c),
            ),
            Row::Broken(b) => (
                String::new(),
                IconName::FileText,
                format!("{}.json", b.id),
                String::new(),
                (Tone::Warning, "Cannot be read"),
            ),
        };
        let said = [name.as_str(), word, &day, &what].into_iter().filter(|s| !s.is_empty());
        let said = said.collect::<Vec<_>>().join(", ");
        let icon = Icon::new(icon).xsmall().text_color(t.text_secondary).flex_shrink_0();
        row(("case", i), self.open.as_deref() == Some(of.id()), cx)
            .aria_label(said)
            .on_click(cx.listener(move |this, _, _, cx| this.select(Some(i), cx)))
            .child(row_mark(tone, t))
            .child(cell(day, 5. * BODY, cx))
            .child(icon)
            .child(div().flex_1().min_w_0().truncate().child(name))
            .when(wide, |d| d.child(cell(what, 190., cx).truncate()))
            .child(status(tone.colour(t), word).w(rem_px(10.25 * BODY)).flex_shrink_0())
            .test_support()
            .into_any_element()
    }

    fn page(&self, room: Pixels, window: &mut Window, cx: &mut Context<Self>) -> [AnyElement; 2] {
        let wide = room >= rem_px(WIDE).to_pixels(window.rem_size());
        let list = self.list(wide, cx);
        let content = sidebar::showing(&self.right, cx)
            .then(|| self.details(window, cx))
            .flatten();
        [list, sidebar::sidebar(&self.right, content, window, cx)]
    }
}

impl Render for Cases {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // the terminal and assistants write cases too
        self.active.get_or_insert_with(|| {
            cx.observe_window_activation(window, |this, window, cx| {
                if window.is_window_active() && !this.writing {
                    this.reload(cx);
                }
            })
        });
        self.ensure_fields(window, cx);
        let room = layout::place(None, Some(&self.right), window, cx);
        let [list, right] = self.page(room, window, cx);
        let (selected, open) = (self.at().is_some(), self.right.read(cx).open());
        let (sidebar, keys) = (self.right.clone(), self.keys.clone());
        let toggle = inspector_button(Button::new("cases-inspector").small(), "case", selected, open)
            .on_click(move |_, _, cx| sidebar.update(cx, |s, cx| s.toggle(cx)));
        let spoken = self.notice.as_ref().map(|n| format!("{}. {}", n.title, n.detail));
        div()
            .size_full()
            .flex()
            .flex_col()
            .track_focus(&self.keys)
            .key_context(LIST_CONTEXT)
            .on_key_down(cx.listener(|this, e: &KeyDownEvent, window, cx| {
                if window.context_stack().iter().any(|c| c.contains("Input")) {
                    return;
                }
                match list_key(e) {
                    Some(ListKey::Close) if this.open.is_some() => this.select(None, cx),
                    Some(ListKey::Open) if this.keys.is_focused(window) && this.at().is_some() => {
                        this.right.update(cx, |s, cx| s.set_collapsed(false, cx))
                    }
                    Some(ListKey::Step(by)) => this.select(rows::step(this.at(), this.rows().len(), by, |_| true), cx),
                    _ => return,
                }
                cx.stop_propagation();
            }))
            .child(
                toolbar(cx)
                    .children(views::switch(Tab::Help, cx))
                    .child(div().flex_1())
                    .child(toggle),
            )
            .children(spoken.map(|said| announced("cases-announce", said)))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_1()
                    .min_h_0()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .pt(rem_px(6.))
                            .on_mouse_down(MouseButton::Left, move |_, window, cx| keys.focus(window, cx))
                            .child(list),
                    )
                    .child(right),
            )
    }
}
