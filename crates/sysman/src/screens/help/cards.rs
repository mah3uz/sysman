use std::hash::{DefaultHasher, Hash, Hasher};
use std::rc::Rc;
use std::sync::Arc;

use gpui::{
    AnyElement, App, AppContext, Bounds, Context, Div, InteractiveElement, IntoElement, KeyDownEvent, ListAlignment,
    ListState, ParentElement, Pixels, Role, ScrollHandle, SharedString, StatefulInteractiveElement, Styled, Task,
    Window, canvas, div, list, prelude::FluentBuilder, px,
};
use gpui_base::TestSupportExt as _;
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::scroll::ScrollableElement;
use gpui_component::{Disableable, Icon, Sizable};
use gpui_kit_assets::IconName;

use super::guard::{Mark, REST};
use super::{Help, Open};
use crate::data::assist::{self, About, Card, CardState, End, Outcome, Way, What};
use crate::ui::theme::{rem_px, theme};
use crate::ui::widgets::button::{button, labelled};
use crate::ui::widgets::fold::fold;
use crate::ui::widgets::lines::{Line, change, line, lines, numbered};
use crate::ui::widgets::mark::Tone;
use crate::ui::widgets::mark::ToneColour as _;
use crate::ui::widgets::panel::frame;
use crate::ui::widgets::permission::{answers, exact, note, permission, warning, words};
use crate::ui::widgets::state::{reading, spinner};
use crate::ui::widgets::text::{body_said, footnote_said, said};
use crate::ui::widgets::text_sheet;

/// Of a card, beside what it holds: its title, its buttons and what is around them.
const AROUND: f32 = 190.;
const LEAST: f32 = 90.;
/// With more lines than this only those in sight are laid out.
const AT_ONCE: usize = 200;
/// What is compared at once; a larger text is compared beside the drawing.
const SOON: usize = 64 * 1024;
const DETAIL_LINES: usize = 40;

/// A box of the card, ready to be drawn.
#[derive(Clone)]
pub struct Part {
    pub title: SharedString,
    pub copy: Option<String>,
    pub lines: Vec<Line>,
    /// How much of a file changes.
    pub says: Option<String>,
}

impl Part {
    pub fn text(title: impl Into<SharedString>, text: &str) -> Self {
        Self {
            title: title.into(),
            copy: Some(text.to_owned()),
            lines: numbered(text),
            says: None,
        }
    }

    pub fn change(file: &assist::FileChange, before: &str) -> Self {
        let change = change(file.before.as_deref(), &file.after);
        Self {
            title: format!("{before} {}", file.file).into(),
            copy: None,
            lines: change.lines,
            says: Some(change.says),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum When {
    /// After a yes.
    Will,
    Did,
    /// It was asked for, and that is all.
    Asked,
}

fn parts(what: &What, way: &Way, when: When) -> Vec<Part> {
    let changes = match when {
        When::Will => "What changes in",
        When::Did => "What changed in",
        When::Asked => "What was to change in",
    };
    match what {
        What::Command { text, folder, .. } => {
            let place = folder.as_deref().map_or("an empty folder".into(), str::to_owned);
            let title = match (way, when) {
                (Way::You { .. }, When::Will) => "What you would run".to_owned(),
                (_, When::Asked) | (Way::Nobody(_) | Way::You { .. }, _) => "What was asked for".to_owned(),
                (_, When::Will) => format!("What will run, once, in {place}"),
                (_, When::Did) => format!("What ran, once, in {place}"),
            };
            let mut part = Part::text(title, text);
            // what sysman does not run is copied only by the button that says so
            part.copy.take_if(|_| matches!(way, Way::You { .. } | Way::Nobody(_)));
            vec![part]
        }
        What::Files(all) => all.iter().map(|file| Part::change(file, changes)).collect(),
        What::Told {
            title,
            input,
            files,
            changes: all,
        } => {
            let input = input.as_ref().map(|text| Part::text("With", text));
            let files = (!files.is_empty()).then(|| Part::text("Files", &files.join("\n")));
            let all = all.iter().map(|file| Part::change(file, changes));
            [Part::text("What is asked for", title)]
                .into_iter()
                .chain(input)
                .chain(files)
                .chain(all)
                .collect()
        }
    }
}

fn bytes(what: &What) -> usize {
    match what {
        What::Files(all) => all
            .iter()
            .map(|c| c.after.len() + c.before.as_ref().map_or(0, String::len))
            .sum(),
        _ => 0,
    }
}

/// The open card, made ready once.
pub struct Ready {
    what: Arc<What>,
    pub id: u64,
    parts: Option<Rc<Vec<Part>>>,
    scroll: ScrollHandle,
    long: Option<ListState>,
    _task: Option<Task<()>>,
}

impl Ready {
    fn set(&mut self, parts: Vec<Part>) {
        let rows = parts.iter().map(|p| p.lines.len()).sum::<usize>();
        // the words before all of it, a title for each box, and what follows
        let all = rows + parts.len() + 2;
        self.long = (rows > AT_ONCE).then(|| ListState::new(all, ListAlignment::Top, px(200.)));
        self.parts = Some(Rc::new(parts));
    }
}

pub fn mark(card: &Card) -> Mark {
    let mut hasher = DefaultHasher::new();
    (Arc::as_ptr(&card.what), &card.note, &card.warnings).hash(&mut hasher);
    card.facts.iter().for_each(|f| f.text.hash(&mut hasher));
    match &card.way {
        Way::Sysman => 0.hash(&mut hasher),
        Way::Agent => 1.hash(&mut hasher),
        Way::You { why, copy } => (why, copy).hash(&mut hasher),
        Way::Nobody(why) => why.hash(&mut hasher),
    }
    (card.id, hasher.finish())
}

fn fact_icon(about: About) -> IconName {
    match about {
        About::Sent => IconName::Share,
        About::Programs => IconName::SquareTerminal,
        About::Time => IconName::Clock,
        About::Open => IconName::AppWindow,
        About::Undo => IconName::Undo2,
        About::NotSeen => IconName::Info,
    }
}

pub fn title(card: &Card, name: &str) -> (IconName, String) {
    match (&card.way, &*card.what) {
        (Way::You { .. }, _) => (IconName::SquareTerminal, "sysman does not run this. You can.".into()),
        (Way::Nobody(_), _) => (IconName::CircleSlash, format!("sysman can't do this for {name}")),
        (Way::Agent, _) => (IconName::Eye, format!("{name} asks to look at something")),
        (_, What::Files(all)) if all.len() > 1 => {
            (IconName::FileText, format!("{name} asks to change {} files", all.len()))
        }
        (_, What::Files(_)) => (IconName::FileText, format!("{name} asks to change a file")),
        _ => (IconName::Hand, format!("{name} asks to run a command")),
    }
}

pub fn more_after(open: usize) -> Option<String> {
    match open.saturating_sub(1) {
        0 => None,
        1 => Some("1 more question comes after this one.".into()),
        n => Some(format!("{n} more questions come after this one.")),
    }
}

impl Help {
    /// Before the drawing, since a large change takes a while to be compared.
    pub(super) fn prepare(&mut self, cx: &mut Context<Self>) {
        let card = self.assistant.read(cx).open_card();
        let Some(card) = card else {
            self.ready = None;
            return;
        };
        if self
            .ready
            .as_ref()
            .is_some_and(|r| r.id == card.id && Arc::ptr_eq(&r.what, &card.what))
        {
            return;
        }
        let (id, what, way) = (card.id, card.what.clone(), card.way.clone());
        let mut ready = Ready {
            what: what.clone(),
            id,
            parts: None,
            scroll: ScrollHandle::new(),
            long: None,
            _task: None,
        };
        if bytes(&what) <= SOON {
            ready.set(parts(&what, &way, When::Will));
        } else {
            let made = cx.background_spawn(async move { parts(&what, &way, When::Will) });
            ready._task = Some(cx.spawn(async move |this, cx| {
                let made = made.await;
                this.update(cx, |this, cx| {
                    if let Some(ready) = this.ready.as_mut().filter(|r| r.id == id) {
                        ready.set(made);
                        cx.notify();
                    }
                })
                .ok();
            }));
        }
        self.ready = Some(ready);
    }

    pub(super) fn card(&mut self, card: &Card, name: &str, window: &mut Window, cx: &Context<Self>) -> AnyElement {
        match card.state {
            CardState::Open => self.asking(card, name, window, cx),
            _ => self.answered(card, cx),
        }
    }

    fn asking(&mut self, card: &Card, name: &str, window: &mut Window, cx: &Context<Self>) -> AnyElement {
        let t = theme(cx);
        let (mark, id) = (mark(card), card.id);
        let (icon, title) = title(card, name);
        let said = [title.clone()].into_iter().chain(card.warnings.iter().cloned());
        let said = said.collect::<Vec<_>>().join(". ");
        let room = if self.room > px(0.) {
            self.room
        } else {
            window.viewport_size().height / 2.
        };
        let rem = window.rem_size();
        let room = (room - rem_px(AROUND).to_pixels(rem)).max(rem_px(LEAST).to_pixels(rem));
        let ready = self.ready.as_ref().filter(|r| r.id == id);
        let inner = match ready.and_then(|r| Some((r, r.parts.clone()?))) {
            None => reading("Comparing the old text with the new one…", cx).into_any_element(),
            Some((ready, parts)) => self.held(card, name, ready, &parts, room, cx),
        };
        let (guard, now) = (self.guard.borrow(), cx.background_executor().now());
        let (read, allows) = (guard.is_read(mark), guard.allows(mark, now));
        drop(guard);
        let more = more_after(self.assistant.read(cx).open_cards());
        let hint = if !read {
            Some(note(
                IconName::ArrowDown,
                Some(t.blue),
                "There is more below. Read it to its end first.",
                cx,
            ))
        } else {
            more.map(|text| footnote_said(text, cx))
        };
        let no = button(("card-no", id), "No", cx)
            .debug_selector(|| "card-no".into())
            .on_click(cx.listener(move |this, _, _, cx| {
                this.assistant
                    .update(cx, |a, cx| a.change(|assist| assist.refuse(id), cx));
            }));
        let mut buttons = vec![no.into_any_element()];
        match &card.way {
            Way::Sysman | Way::Agent => {
                let allow = labelled(Button::new(("card-allow", id)).small().primary(), "Allow once", cx)
                    .debug_selector(|| "card-allow".into())
                    .disabled(!allows)
                    .on_click(cx.listener(move |this, _, _, cx| this.allow(id, cx)));
                let place = self.watch_button(mark, cx);
                buttons.push(
                    div()
                        .relative()
                        .flex_shrink_0()
                        .child(allow)
                        .child(place)
                        .into_any_element(),
                );
            }
            Way::You { copy, .. } => {
                let did = button(("card-did", id), "I did it", cx)
                    .debug_selector(|| "card-did".into())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.assistant.update(cx, |a, cx| a.change(|assist| assist.did(id), cx));
                    }));
                buttons.push(did.into_any_element());
                buttons.extend(copy.clone().map(|text| {
                    labelled(Button::new(("card-copy", id)).small().primary(), "Copy command", cx)
                        .icon(Icon::new(IconName::Copy))
                        .debug_selector(|| "card-copy".into())
                        .on_click(move |_, _, cx| {
                            cx.write_to_clipboard(gpui::ClipboardItem::new_string(text.clone()));
                        })
                        .into_any_element()
                }));
            }
            Way::Nobody(_) => {}
        }
        permission(("card", id), icon, t.blue, title, cx)
            .aria_label(said)
            .debug_selector(|| "card".into())
            .child(inner)
            .child(answers(hint, buttons))
            .test_support()
            .into_any_element()
    }

    /// The only way to a yes, for the pointer and for the keyboard.
    pub(super) fn allow(&mut self, id: u64, cx: &mut Context<Self>) {
        let now = cx.background_executor().now();
        let meant = self.assistant.read(cx).open_card();
        let meant = meant.is_some_and(|card| card.id == id && self.guard.borrow().allows(mark(card), now));
        if meant {
            self.assistant
                .update(cx, |a, cx| a.change(|assist| assist.allow(id), cx));
        }
    }

    fn watch_button(&self, mark: Mark, cx: &Context<Self>) -> impl IntoElement + use<> {
        let (guard, this) = (self.guard.clone(), cx.entity().downgrade());
        canvas(
            move |bounds, window, cx: &mut App| {
                let now = cx.background_executor().now();
                if guard.borrow_mut().drawn(mark, bounds, in_sight(bounds, window), now) {
                    let this = this.clone();
                    cx.spawn(async move |cx| {
                        cx.background_executor().timer(REST).await;
                        this.update(cx, |_, cx| cx.notify()).ok();
                    })
                    .detach();
                }
            },
            |_, (), _, _| {},
        )
        .absolute()
        .inset_0()
    }

    fn watch_end(&self, mark: Mark, cx: &Context<Self>) -> impl IntoElement + use<> {
        let (guard, this) = (self.guard.clone(), cx.entity().downgrade());
        canvas(
            move |bounds, window, cx: &mut App| {
                if guard
                    .borrow_mut()
                    .end(mark, in_sight(bounds, window), cx.background_executor().now())
                {
                    let this = this.clone();
                    cx.defer(move |cx| {
                        this.update(cx, |_, cx| cx.notify()).ok();
                    });
                }
            },
            |_, (), _, _| {},
        )
        .w_full()
        .h(px(1.))
        .flex_shrink_0()
    }

    fn held(
        &self,
        card: &Card,
        name: &str,
        ready: &Ready,
        parts: &Rc<Vec<Part>>,
        room: Pixels,
        cx: &Context<Self>,
    ) -> AnyElement {
        let mark = mark(card);
        let why = match &card.way {
            Way::You { why, .. } | Way::Nobody(why) => Some(*why),
            _ => None,
        };
        let who = format!("{name}'s words");
        let head = card.note.clone().map(|text| (who, text));
        let head = move |cx: &App| {
            let said = head.clone().map(|(who, text)| words(who, text, cx));
            stack().children(said).children(why.map(|why| body_said(why, cx)))
        };
        let changes: Vec<String> = parts.iter().filter_map(|p| p.says.clone()).collect();
        let facts: Vec<(IconName, String)> = changes
            .into_iter()
            .map(|says| (IconName::Info, says))
            .chain(card.facts.iter().map(|f| (fact_icon(f.about), f.text.clone())))
            .collect();
        let warnings = card.warnings.clone();
        let tail = move |cx: &App| {
            let facts = facts.iter().map(|(icon, text)| note(*icon, None, text.clone(), cx));
            let facts: Vec<Div> = facts.collect();
            stack()
                .when(!facts.is_empty(), |d| {
                    d.child(div().flex().flex_col().gap(rem_px(4.)).children(facts))
                })
                .children(warnings.iter().map(|text| warning(text.clone(), cx)))
        };
        let (scroll, long) = (ready.scroll.clone(), ready.long.clone());
        let keys = move |e: &KeyDownEvent, window: &mut Window, cx: &mut App| {
            let page = room * 0.8;
            let by = match e.keystroke.key.as_str() {
                "down" => px(40.),
                "up" => px(-40.),
                "pagedown" | "space" => page,
                "pageup" => -page,
                _ => return,
            };
            match &long {
                Some(list) => list.scroll_by(by),
                None => {
                    let mut at = scroll.offset();
                    at.y = (at.y - by).clamp(-scroll.max_offset().y, px(0.));
                    scroll.set_offset(at);
                }
            }
            window.refresh();
            cx.stop_propagation();
        };
        let read = self.guard.borrow().is_read(mark);
        let ring = theme(cx).blue;
        let holds = div()
            .id(("card-holds", card.id))
            .debug_selector(|| "card-holds".into())
            .role(Role::Group)
            .aria_label("What is asked. The arrow keys scroll it.")
            // only where there is something to scroll is it a stop of Tab
            .when(
                !read || ready.scroll.max_offset().y > px(1.) || ready.long.is_some(),
                |d| d.tab_index(0).focus_visible(move |d| d.border_color(ring)),
            )
            .border_1()
            .border_color(gpui::transparent_black())
            .rounded(theme(cx).card_radius)
            .on_key_down(keys);
        let Some(state) = ready.long.clone() else {
            let boxes = parts.iter().map(|p| boxed(p, p.lines.len(), cx));
            let boxes: Vec<Div> = boxes.collect();
            return div()
                .relative()
                .child(
                    holds
                        .max_h(room)
                        .overflow_y_scroll()
                        .track_scroll(&ready.scroll)
                        .child(head(cx).children(boxes).child(tail(cx)))
                        .child(self.watch_end(mark, cx)),
                )
                .vertical_scrollbar(&ready.scroll)
                .into_any_element();
        };
        let (parts, help) = (parts.clone(), cx.entity().downgrade());
        let last = state.item_count() - 1;
        let rows = list(state.clone(), move |i, _, cx: &mut App| {
            if i == 0 {
                return head(cx).pb(rem_px(12.)).into_any_element();
            }
            if i == last {
                let end = help.update(cx, |this, cx| this.watch_end(mark, cx)).ok();
                return tail(cx).pt(rem_px(12.)).children(end).into_any_element();
            }
            let mut at = i - 1;
            for part in parts.iter() {
                if at == 0 {
                    let title = body_said(part.title.clone(), cx).text_size(theme(cx).caption);
                    return title.py(rem_px(6.)).into_any_element();
                }
                at -= 1;
                if let Some(row) = part.lines.get(at) {
                    return line(at, row, cx);
                }
                at -= part.lines.len();
            }
            div().into_any_element()
        })
        .size_full();
        div()
            .relative()
            .child(holds.h(room).child(rows))
            .vertical_scrollbar(&state)
            .into_any_element()
    }

    fn answered(&mut self, card: &Card, cx: &Context<Self>) -> AnyElement {
        let t = theme(cx);
        let id = card.id;
        let (icon, tone) = match &card.state {
            CardState::Done(Outcome { end: End::Code(0), .. }) | CardState::Changed(_, None) => {
                (Some(IconName::Check), Tone::Good)
            }
            CardState::Done(Outcome { end: End::Code(_), .. }) | CardState::Allowed | CardState::YouDid => {
                (Some(IconName::Check), Tone::Quiet)
            }
            CardState::Changed(files, Some(_)) if !files.is_empty() => (Some(IconName::TriangleAlert), Tone::Warning),
            CardState::TakenBack(_, Some(_)) => (Some(IconName::TriangleAlert), Tone::Warning),
            CardState::TakenBack(_, None) => (Some(IconName::Undo2), Tone::Quiet),
            CardState::Taking | CardState::Running(_) | CardState::TakingBack => (None, Tone::Quiet),
            _ => (Some(IconName::X), Tone::Quiet),
        };
        let what = match &*card.what {
            What::Command { text, .. } => text.clone(),
            What::Files(all) if all.len() == 1 => all[0].file.clone(),
            What::Files(all) => format!("{} files", all.len()),
            What::Told { title, .. } => title.clone(),
        };
        let mut rows = what.lines();
        let first = rows.next().unwrap_or_default().to_owned();
        let what = if rows.next().is_some() {
            format!("{first} …")
        } else {
            first
        };
        let text = match &card.state {
            CardState::Running(since) => format!("Running for {}", seconds(since.elapsed().as_secs())),
            _ => assist::answered(card).unwrap_or_default(),
        };
        let runs = matches!(card.state, CardState::Taking | CardState::Running(_));
        let back = card.can_take_back.then(|| {
            button(("card-back", id), "Take back", cx)
                .icon(Icon::new(IconName::Undo2))
                .debug_selector(|| "card-back".into())
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.assistant.update(cx, |a, cx| a.put_back(id, cx));
                }))
        });
        let open = !runs && self.is_opened(Open::Card(id));
        let end = if runs {
            button(("card-stop", id), "Stop", cx)
                .icon(Icon::new(IconName::CircleStop))
                .debug_selector(|| "card-stop".into())
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.assistant
                        .update(cx, |a, cx| a.change(|assist| assist.stop_command(id), cx));
                }))
                .into_any_element()
        } else {
            self.opener(Open::Card(id), "Details", cx).into_any_element()
        };
        let mut details = vec![];
        if open {
            let when = match &card.state {
                CardState::Done(done) if !matches!(done.end, End::NotStarted(_)) => When::Did,
                CardState::Changed(_, None) | CardState::TakingBack | CardState::TakenBack(..) => When::Did,
                _ => When::Asked,
            };
            details = parts(&card.what, &card.way, when);
            if let CardState::Done(done) = &card.state
                && !matches!(done.end, End::NotStarted(_))
            {
                let reader = self.assistant.read(cx).reader();
                let cut = if done.cut { ", only its end" } else { "" };
                let printed = if done.output.trim().is_empty() {
                    "Nothing."
                } else {
                    &done.output
                };
                details.push(Part::text(
                    format!("What it printed, as sent to {reader}{cut}"),
                    printed,
                ));
            }
        }
        frame(cx)
            .px(rem_px(16.))
            .py(rem_px(10.))
            .gap(rem_px(10.))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(rem_px(10.))
                    .child(match icon {
                        Some(icon) => Icon::new(icon)
                            .small()
                            .flex_shrink_0()
                            .text_color(if tone == Tone::Quiet {
                                t.text_secondary
                            } else {
                                t.ink(tone.colour(t))
                            })
                            .into_any_element(),
                        None => spinner(cx),
                    })
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .font_family(t.mono.clone())
                                    .text_size(t.caption)
                                    .truncate()
                                    .child(said(what)),
                            )
                            .child(footnote_said(text, cx)),
                    )
                    .children(back.filter(|_| !runs))
                    .child(end),
            )
            .children(details.into_iter().map(|p| detail(p, cx)))
            .id(("card", id))
            .debug_selector(|| "card-answered".into())
            .into_any_element()
    }

    pub(super) fn opener(&self, open: Open, label: impl Into<SharedString>, cx: &Context<Self>) -> Div {
        let this = cx.entity().downgrade();
        let id = SharedString::from(format!("help-open-{open:?}"));
        fold(id, label, self.is_opened(open), move |_, cx| {
            this.update(cx, |this, cx| this.turn(open, cx)).ok();
        })
    }
}

fn stack() -> Div {
    div().flex().flex_col().gap(rem_px(12.))
}

fn in_sight(bounds: Bounds<Pixels>, window: &Window) -> bool {
    let mask = window.content_mask().bounds;
    // half a pixel is lost to rounding
    bounds.top() >= mask.top() - px(1.) && bounds.bottom() <= mask.bottom() + px(1.)
}

pub fn seconds(n: u64) -> String {
    match n {
        1 => "1 second".into(),
        0..=119 => format!("{n} seconds"),
        _ => format!("{} minutes", n / 60),
    }
}

fn boxed(part: &Part, most: usize, cx: &App) -> Div {
    exact(part.title.clone(), part.copy.clone(), cx).child(lines(&part.lines[..most.min(part.lines.len())], cx))
}

/// Of what is over: its first lines, and all of it in a sheet.
pub fn detail(part: Part, cx: &App) -> Div {
    let all = part.lines.len();
    let boxed = boxed(&part, DETAIL_LINES, cx);
    if all <= DETAIL_LINES {
        return boxed;
    }
    let id = SharedString::from(format!("all of {}", part.title));
    let button = button(id, format!("Show all {all} lines"), cx).on_click(move |_, window, cx| {
        let rows = part.lines.iter();
        let text = rows.fold(String::new(), |mut all, l| {
            if !all.is_empty() && !l.goes_on {
                all.push('\n');
            }
            all + &l.text
        });
        let head = text_sheet::Head {
            title: "Details",
            subtitle: part.title.clone(),
            waiting: "Reading…",
        };
        text_sheet::open(head, Task::ready(Ok(text)), window, cx);
    });
    boxed.child(div().flex().child(button))
}
