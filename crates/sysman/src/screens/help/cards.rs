use std::rc::Rc;
use std::sync::Arc;

use gpui::{
    AnyElement, App, AppContext, ClickEvent, Context, Div, InteractiveElement, IntoElement, KeyDownEvent,
    ListAlignment, ListState, ParentElement, Pixels, Role, ScrollHandle, SharedString, StatefulInteractiveElement,
    Styled, Task, Window, div, list, prelude::FluentBuilder, px,
};
use gpui_base::TestSupportExt as _;
use gpui_component::Sizable;
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::menu::{DropdownMenu, PopupMenuItem};
use gpui_component::scroll::ScrollableElement;
use gpui_kit_assets::IconName;

use super::{Help, Open};
use crate::data::assist::{self, Assist, Card, CardState, What};
use crate::ui::theme::{rem_px, theme};
use crate::ui::widgets::button::{button, labelled};
use crate::ui::widgets::fold::fold;
use crate::ui::widgets::layout::stacked_in;
use crate::ui::widgets::lines::{Line, change, line, lines, numbered, plain};
use crate::ui::widgets::permission::{answers, exact, exact_head, permission, stressed, words};
use crate::ui::widgets::state::reading;
use crate::ui::widgets::text::{body, body_said, footnote_said};
use crate::ui::widgets::text_sheet;

/// Of a card, beside what it holds: its title, its buttons and what is around them.
const AROUND: f32 = 190.;
/// Of the sentence that some cards have below their title.
const SENTENCE: f32 = 50.;
const LEAST: f32 = 90.;
/// With more lines than this only those in sight are laid out.
const AT_ONCE: usize = 200;
/// What is compared at once; a larger text is compared beside the drawing.
const SOON: usize = 64 * 1024;
const DETAIL_LINES: usize = 40;
/// A longer answer of the assistant's own would push the others out of their row.
const WAY_CHARS: usize = 36;
/// In their menu.
const WAY: f32 = 340.;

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
            copy: Some(plain(&change.lines)),
            lines: change.lines,
            says: Some(change.says),
        }
    }
}

fn parts(what: &What) -> Vec<Part> {
    let with = |input: &Option<String>| input.as_ref().map(|text| Part::text("With", text));
    let changed = |file| Part::change(file, "The change to");
    match what {
        What::Command { text, lines, input } => {
            let title = match lines {
                0 | 1 => "The command".to_owned(),
                n => format!("The command, {n} lines"),
            };
            [Part::text(title, text)].into_iter().chain(with(input)).collect()
        }
        What::Files(all) => all.iter().map(changed).collect(),
        What::Told {
            title,
            input,
            files,
            changes,
        } => {
            let files = (!files.is_empty()).then(|| Part::text("Files", &files.join("\n")));
            [Part::text("What is asked for", title)]
                .into_iter()
                .chain(with(input))
                .chain(files)
                .chain(changes.iter().map(changed))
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
        // the words before all of it, and a title for each box
        let all = rows + parts.len() + 1;
        self.long = (rows > AT_ONCE).then(|| ListState::new(all, ListAlignment::Top, px(200.)));
        self.parts = Some(Rc::new(parts));
    }
}

pub fn title(card: &Card, name: &str) -> (IconName, String) {
    let (icon, what) = match &*card.what {
        _ if card.why.is_some() => (IconName::KeyRound, "read a file with keys or passwords".to_owned()),
        What::Files(all) if all.len() > 1 => (IconName::FileText, format!("change {} files", all.len())),
        What::Files(_) => (IconName::FileText, "change a file".to_owned()),
        What::Command { .. } => (IconName::SquareTerminal, "run a command".to_owned()),
        What::Told { .. } => (IconName::Hand, "use a tool".to_owned()),
    };
    (icon, format!("{name} asks to {what}"))
}

/// All of a card that is to be known before the answer, for a screen reader.
pub fn told(card: &Card, name: &str) -> String {
    let more = card.critical.map(str::to_owned).into_iter().chain(card.why.clone());
    let all: Vec<_> = [title(card, name).1].into_iter().chain(more).collect();
    all.join(". ")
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
        let (id, what) = (card.id, card.what.clone());
        let mut ready = Ready {
            what: what.clone(),
            id,
            parts: None,
            scroll: ScrollHandle::new(),
            long: None,
            _task: None,
        };
        if bytes(&what) <= SOON {
            ready.set(parts(&what));
        } else {
            let made = cx.background_spawn(async move { parts(&what) });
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

    pub(super) fn asking(&self, card: &Card, name: &str, window: &mut Window, cx: &Context<Self>) -> AnyElement {
        let t = theme(cx);
        let id = card.id;
        let (icon, title) = title(card, name);
        let tint = match (card.critical, &card.why) {
            (Some(_), _) => t.red,
            (_, Some(_)) => t.orange,
            _ => t.blue,
        };
        let sentence = card.critical.is_some() || card.why.is_some();
        let around = AROUND + if sentence { SENTENCE } else { 0. };
        let room = if self.room > px(0.) {
            self.room
        } else {
            window.viewport_size().height / 2.
        };
        let rem = window.rem_size();
        let room = (room - rem_px(around).to_pixels(rem)).max(rem_px(LEAST).to_pixels(rem));
        let ready = self.ready.as_ref().filter(|r| r.id == id);
        let inner = match ready.and_then(|r| Some((r, r.parts.clone()?))) {
            None => reading("Comparing the old text with the new one…", cx).into_any_element(),
            Some((ready, parts)) => self.held(card, name, ready, &parts, room, cx),
        };
        let stuck = !card.once && card.always.is_empty();
        let stuck = stuck.then(|| format!("{name} does not offer to allow this just once."));
        let more = stuck.or_else(|| more_after(self.assistant.read(cx).open_cards()));
        let more = more.map(|text| footnote_said(text, cx));
        let no = button(("card-no", id), "No", cx)
            .debug_selector(|| "card-no".into())
            .on_click(Self::answer(cx, move |assist| assist.refuse(id)));
        let allow = card.once.then(|| {
            let allow = Button::new(("card-allow", id)).small();
            let allow = if card.critical.is_some() {
                allow.danger()
            } else {
                allow.primary()
            };
            labelled(allow, "Allow once", cx)
                .debug_selector(|| "card-allow".into())
                .on_click(Self::answer(cx, move |assist| assist.allow(id)))
                .into_any_element()
        });
        let buttons = [no.into_any_element()]
            .into_iter()
            .chain(Self::always(card, cx))
            .chain(allow);
        permission(("card", id), icon, tint, title, cx)
            .aria_label(told(card, name))
            .debug_selector(|| "card".into())
            .children(card.critical.map(|text| stressed(t.red, text, cx)))
            .children(card.why.clone().map(|text| body_said(text, cx)))
            .child(inner)
            .child(answers(more, buttons))
            .test_support()
            .into_any_element()
    }

    /// The wider ways, in the assistant's own words.
    fn always(card: &Card, cx: &Context<Self>) -> Option<AnyElement> {
        let id = card.id;
        let is_short = |way: &str| way.chars().count() <= WAY_CHARS;
        if let [way] = &card.always[..]
            && is_short(way)
        {
            let way = button(("card-always", id), way.clone(), cx)
                .debug_selector(|| "card-always".into())
                .on_click(Self::answer(cx, move |assist| assist.allow_always(id, 0)));
            return Some(way.into_any_element());
        }
        let ways = card.always.clone();
        let this = cx.entity().downgrade();
        let menu = button(("card-always", id), "Always allow…", cx)
            .debug_selector(|| "card-always".into())
            .dropdown_caret(true)
            .dropdown_menu_with_anchor(gpui::Anchor::BottomRight, move |menu, _, _| {
                ways.iter().enumerate().fold(menu, |menu, (n, way)| {
                    let (this, way) = (this.clone(), way.clone());
                    // one that is made of a text has a name, but its text is never wrapped
                    let item = if is_short(&way) {
                        PopupMenuItem::new(way)
                    } else {
                        PopupMenuItem::element(move |_, cx| {
                            body_said(way.clone(), cx).max_w(rem_px(WAY)).py(rem_px(4.))
                        })
                    };
                    menu.item(item.on_click(move |_, _, cx| {
                        this.update(cx, |this, cx| {
                            this.assistant
                                .update(cx, |a, cx| a.change(|assist| assist.allow_always(id, n), cx));
                        })
                        .ok();
                    }))
                })
            });
        (!card.always.is_empty()).then(|| menu.into_any_element())
    }

    fn answer(
        cx: &Context<Self>,
        say: impl Fn(&mut Assist) + 'static,
    ) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
        cx.listener(move |this, click: &ClickEvent, _, cx| {
            // the second half of a double click would answer the card that comes next
            if click.click_count() < 2 {
                this.assistant.update(cx, |a, cx| a.change(&say, cx));
            }
        })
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
        let who = format!("{name}'s words");
        let head = card.note.clone().map(|text| (who, text));
        let head = move |cx: &App| {
            let said = head.clone().map(|(who, text)| words(who, text, cx));
            stack().children(said)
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
        let ring = theme(cx).blue;
        let holds = div()
            .id(("card-holds", card.id))
            .debug_selector(|| "card-holds".into())
            .role(Role::Group)
            .aria_label("What is asked. The arrow keys scroll it.")
            // only where there is something to scroll is it a stop of Tab
            .when(ready.scroll.max_offset().y > px(1.) || ready.long.is_some(), |d| {
                d.tab_index(0).focus_visible(move |d| d.border_color(ring))
            })
            .border_1()
            .border_color(gpui::transparent_black())
            .rounded(theme(cx).card_radius)
            .on_key_down(keys);
        let Some(state) = ready.long.clone() else {
            let boxes = parts.iter().map(|p| {
                let says = p.says.clone().map(|says| footnote_said(says, cx));
                named(p, cx).children(says).child(lines(&p.lines, cx))
            });
            let boxes: Vec<Div> = boxes.collect();
            return div()
                .relative()
                .child(
                    holds
                        .max_h(room)
                        .overflow_y_scroll()
                        .track_scroll(&ready.scroll)
                        .child(head(cx).children(boxes)),
                )
                .vertical_scrollbar(&ready.scroll)
                .into_any_element();
        };
        let parts = parts.clone();
        let rows = list(state.clone(), move |i, _, cx: &mut App| {
            if i == 0 {
                return head(cx).pb(rem_px(12.)).into_any_element();
            }
            let mut at = i - 1;
            for part in parts.iter() {
                if at == 0 {
                    let title = exact_head(part.title.clone(), part.copy.clone(), cx);
                    let says = part.says.clone().map(|says| footnote_said(says, cx));
                    return div()
                        .id(i)
                        .py(rem_px(6.))
                        .pr(rem_px(12.))
                        .child(title)
                        .children(says)
                        .into_any_element();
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

    pub(super) fn answered(&self, key: u64, card: &Card, window: &Window, cx: &Context<Self>) -> AnyElement {
        let icon = match card.state {
            CardState::Allowed | CardState::AllowedAlways => IconName::Check,
            _ => IconName::X,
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
        let text = assist::answered(card).unwrap_or_default();
        let t = theme(cx);
        let spoken = format!("{text} {what}");
        let what = div().font_family(t.mono.clone()).text_size(t.caption).child(what);
        let label = div()
            .flex()
            .min_w_0()
            .map(|d| match stacked_in(self.across, window) {
                true => d.flex_col(),
                false => d.items_center().gap(rem_px(8.)),
            })
            .child(body(text, cx).flex_shrink_0())
            .child(what.min_w_0().truncate());
        let line = self.quiet(key, Some(icon), label, spoken, true, cx);
        let details = self.is_opened(Open::Item(key)).then(|| parts(&card.what));
        let details = details.into_iter().flatten().map(|part| detail(part, cx));
        div()
            .flex()
            .flex_col()
            .gap(rem_px(6.))
            .when(self.is_opened(Open::Item(key)), |d| d.pb(rem_px(6.)))
            .child(div().debug_selector(|| "card-answered".into()).child(line))
            .children(details.collect::<Vec<_>>())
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

fn named(part: &Part, cx: &App) -> Div {
    exact(part.title.clone(), part.copy.clone(), cx)
}

/// Of what is over: its first lines, and all of it in a sheet.
pub fn detail(part: Part, cx: &App) -> Div {
    let all = part.lines.len();
    let boxed = named(&part, cx).child(lines(&part.lines[..all.min(DETAIL_LINES)], cx));
    if all <= DETAIL_LINES {
        return boxed;
    }
    let id = SharedString::from(format!("all of {}", part.title));
    let button = button(id, format!("Show all {all} lines"), cx).on_click(move |_, window, cx| {
        let text = plain(&part.lines);
        let head = text_sheet::Head {
            title: "Details",
            subtitle: part.title.clone(),
            waiting: "Reading…",
        };
        text_sheet::open(head, Task::ready(Ok(text)), window, cx);
    });
    boxed.child(div().flex().child(button))
}
