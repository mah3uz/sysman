use gpui::{
    AnyElement, AppContext, ClickEvent, Context, Div, ElementId, Entity, ExternalPaths, InteractiveElement,
    IntoElement, KeyDownEvent, ParentElement, Render, Role, SharedString, StatefulInteractiveElement, Styled, Task,
    Window, div, prelude::FluentBuilder,
};
use gpui_base::TestSupportExt as _;
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::{Disableable, Icon, Sizable, WindowExt};
use gpui_kit_assets::IconName;

use super::Help;
use super::assistant::Assistant;
use super::tray::{Source, goes, pasted};
use crate::data::assist::{Attached, Attachment, Notice};
use crate::ui::assistants::{Line, line};
use crate::ui::theme::{rem_px, theme};
use crate::ui::widgets::button::{button, named};
use crate::ui::widgets::callout::tile as icon_tile;
use crate::ui::widgets::inspector::action;
use crate::ui::widgets::permission::{note, warning};
use crate::ui::widgets::picture::Picture;
use crate::ui::widgets::ring::stop;
use crate::ui::widgets::sheet::{room, titled};
use crate::ui::widgets::state::spinner;
use crate::ui::widgets::text::{body, body_said, footnote};
use crate::ui::widgets::text_sheet;

const ONE_COLUMN: f32 = 520.;
/// Two rows of tiles and a half, so that it is seen that there are more.
const TILES: f32 = 158.;
const PREVIEW: (f32, f32) = (64., 44.);
const REFUSED: usize = 3;
const LINES: usize = 6;
const LINE_CHARS: f32 = 70.;
const LARGE: (f32, f32) = (900., 560.);
const UNDER: f32 = 76.;

const ONLY_ASSISTANTS: &str = "Only an assistant can look at files.";
const HIDES_NOTHING: &str = "sysman can't hide anything in a picture.";

/// What a tile says, however it was filled.
struct Tile {
    id: ElementId,
    name: String,
    size: SharedString,
    /// The whole of it as one sentence.
    said: String,
    preview: AnyElement,
    held_back: bool,
}

fn kind(is_picture: bool) -> &'static str {
    if is_picture { "Picture" } else { "Text file" }
}

fn sized(is_picture: bool, size: &str) -> SharedString {
    match (is_picture, size.contains(" of ")) {
        (true, _) => format!("Picture, {size}").into(),
        (false, true) => size.to_owned().into(),
        (false, false) => format!("Text, {size}").into(),
    }
}

impl Help {
    fn preview(&self, file: Option<&Attachment>, cx: &Context<Self>) -> AnyElement {
        let t = theme(cx);
        let Some(file) = file else {
            return Icon::new(IconName::FileText)
                .small()
                .text_color(t.text_tertiary)
                .into_any_element();
        };
        if let Some(text) = file.as_text() {
            let lines = text.lines().filter(|l| !l.trim().is_empty()).take(LINES);
            let bars = lines.map(|line| {
                let share = (line.chars().count() as f32 / LINE_CHARS).clamp(0.15, 1.);
                div()
                    .h(rem_px(2.))
                    .w(gpui::relative(share))
                    .rounded_full()
                    .bg(t.text_secondary)
            });
            let page = div().size_full().px(rem_px(6.)).py(rem_px(5.)).flex().flex_col();
            return page.gap(rem_px(4.)).children(bars).into_any_element();
        }
        self.assistant
            .read(cx)
            .small(file)
            .map_or_else(|| spinner(cx), |small| small.clone().into_any_element())
    }

    fn drawn(tile: Tile, remove: bool, cx: &Context<Self>) -> gpui::Stateful<Div> {
        let t = theme(cx);
        // screenshots differ only in the end of their names, which gpui's own shortening cuts too
        let end = tile.name.char_indices().rev().nth(8).map_or(0, |(at, _)| at);
        let (front, end) = tile.name.split_at(end);
        let part = |text: &str| body(text.to_owned(), cx).font_weight(t.weight_medium);
        let name = div()
            .flex()
            .flex_row()
            .child(part(front).min_w_0().truncate())
            .child(part(end).flex_shrink_0().whitespace_nowrap());
        let size = footnote(tile.size, cx)
            .truncate()
            .font_features(t.numbers.clone())
            .when(tile.held_back, |d| d.text_color(t.text));
        let preview = div()
            .w(rem_px(PREVIEW.0))
            .h(rem_px(PREVIEW.1))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .overflow_hidden()
            .rounded(rem_px(5.))
            .bg(t.card)
            .border_1()
            .border_color(t.control_border)
            .child(
                div()
                    .size_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .when(tile.held_back, |d| d.opacity(0.4))
                    .child(tile.preview),
            );
        div()
            .id(tile.id)
            .w_full()
            .flex()
            .flex_row()
            .items_center()
            .gap(rem_px(10.))
            .p(rem_px(6.))
            .pr(rem_px(if remove { 30. } else { 10. }))
            .rounded(t.sub_radius)
            .bg(t.card)
            .border_1()
            .border_color(if tile.held_back {
                t.orange.opacity(0.5)
            } else {
                t.hairline
            })
            .role(Role::Group)
            .aria_label(tile.said)
            .child(preview)
            .child(div().flex_1().min_w_0().child(name).child(size))
    }

    fn waiting(&self, key: u64, who: Option<&str>, cx: &Context<Self>) -> Option<Div> {
        let assistant = self.assistant.read(cx);
        let entry = assistant.tray.entries.iter().find(|e| e.key == key)?;
        let t = theme(cx);
        let name = entry.name.clone();
        let file = entry.file.as_ref();
        let held_back = file.is_some_and(|file| !goes(file, assistant.sees()));
        let (size, said) = match file {
            None => ("Reading…".into(), format!("{name} is still being read")),
            Some(_) if held_back => (
                "Is not sent".into(),
                format!(
                    "Picture {name} is not sent, because {} can't look at pictures",
                    who.unwrap_or("it")
                ),
            ),
            Some(file) => {
                let is = kind(file.is_picture());
                let goes = match who {
                    _ if !assistant.only_waits() => "goes along with your message".to_owned(),
                    Some(who) => format!("waits until you continue with {who}"),
                    None => "waits for an assistant".to_owned(),
                };
                let said = format!("{is} {name}, {}, {goes}", file.size());
                (sized(file.is_picture(), file.size()), said)
            }
        };
        let preview = match file {
            None => spinner(cx),
            some => self.preview(some, cx),
        };
        let tile = Tile {
            id: ("help-file", key).into(),
            name: name.clone(),
            size,
            said: said.clone(),
            preview,
            held_back,
        };
        let opens = file.is_some();
        let tile = Self::drawn(tile, true, cx)
            .debug_selector(move || format!("help-file-{key}"))
            .map(|d| if opens { stop(d, said, t.blue) } else { d.tab_index(0) })
            .focus_visible(|d| d.border_color(t.blue))
            .track_focus(&entry.focus.clone().tab_index(0).tab_stop(true))
            .on_key_down(cx.listener(move |this, key_down: &KeyDownEvent, window, cx| {
                let stroke = &key_down.keystroke;
                if stroke.key == "delete" && !stroke.modifiers.modified() {
                    this.take_out(key, window, cx);
                    cx.stop_propagation();
                }
            }))
            .when(opens, |d| {
                d.cursor_pointer().hover(|d| d.bg(t.card_hover)).on_click(cx.listener(
                    move |this, _: &ClickEvent, window, cx| {
                        let assistant = this.assistant.read(cx);
                        let entry = assistant.tray.entries.iter().find(|e| e.key == key);
                        let Some((file, left)) = entry.and_then(|e| Some((e.file.clone()?, e.left_at.clone()))) else {
                            return;
                        };
                        let left =
                            left.map(|at| format!("Your desktop keeps this screenshot too, in {}.", at.display()));
                        look(&file, "What is sent", left, window, cx);
                    },
                ))
            })
            .test_support();
        let remove = named(Button::new(("help-file-remove", key)), format!("Take out {name}"))
            .ghost()
            .xsmall()
            .icon(Icon::new(IconName::X))
            .debug_selector(move || format!("help-file-remove-{key}"))
            .on_click(cx.listener(move |this, _, window, cx| this.take_out(key, window, cx)));
        Some(
            div().relative().min_w_0().child(tile).child(
                div()
                    .absolute()
                    .top(rem_px(4.))
                    .right(rem_px(4.))
                    .occlude()
                    .child(remove),
            ),
        )
    }

    fn take_out(&mut self, key: u64, window: &mut Window, cx: &mut Context<Self>) {
        match self.assistant.update(cx, |a, cx| a.take_out(key, cx)) {
            Some(neighbour) => neighbour.focus(window, cx),
            None => self.focus_field(window, cx),
        }
    }

    fn tiles(window: &Window) -> Div {
        let narrow = window.viewport_size().width < rem_px(ONE_COLUMN).to_pixels(window.rem_size());
        let columns = if narrow { 1 } else { 2 };
        div().grid().grid_cols(columns).gap(rem_px(8.))
    }

    /// The files of the next message, and what has to be known about them before it is sent.
    pub(super) fn tray(&self, window: &Window, cx: &Context<Self>) -> Option<Div> {
        let assistant = self.assistant.read(cx);
        let tray = &assistant.tray;
        if tray.is_empty() {
            return None;
        }
        let (name, reader) = assistant.receiver().unzip();
        let t = theme(cx);
        let sees = assistant.sees();
        let tiles = tray
            .entries
            .iter()
            .filter_map(|entry| self.waiting(entry.key, name.as_deref(), cx));
        let tiles = (!tray.entries.is_empty()).then(|| {
            div()
                .id("help-files")
                .max_h(rem_px(TILES))
                .overflow_y_scroll()
                .child(Self::tiles(window).children(tiles))
        });
        let held = div()
            .flex()
            .flex_col()
            .gap(rem_px(8.))
            .text_color(t.text)
            .children(tiles)
            .children(self.refused(&tray.refused, cx))
            .children(self.named(cx));
        let sight = self.about_sight(cx);
        if assistant.only_waits() {
            let goes = name.filter(|_| !tray.entries.is_empty()).map(|name| {
                let text = format!("Goes to {name} when you continue with it. sysman itself answers only your words.");
                note(IconName::Paperclip, None, text, cx).px(rem_px(2.))
            });
            return Some(held.children(sight.map(|text| warning(text, cx))).children(goes));
        }
        let pictures = tray.files().filter(|f| f.is_picture()).count();
        let blind = sight.clone().filter(|_| sees.is_some()).map(|text| warning(text, cx));
        let over = match tray.to_send(sees) {
            Some(Err(why)) => Some(warning(format!("{} Take out what can wait.", why.text), cx)),
            _ => None,
        };
        let unknown = sight.filter(|_| sees.is_none());
        let unknown = unknown.map(|text| note(IconName::Info, None, text, cx));
        let picture = (pictures > 0 && sees != Some(false)).then(|| {
            let text = format!(
                "{HIDES_NOTHING} Check that no password or private message is visible. It is sent to {}.",
                reader.as_deref().unwrap_or("it")
            );
            note(IconName::Image, None, text, cx)
        });
        let text = tray.files().any(|f| !f.is_picture()).then(|| {
            let text = "sysman took the passwords it could recognise out of the text. Click the file to read what is \
                        sent.";
            note(IconName::FileText, None, text, cx)
        });
        let notes = [unknown, picture, text].into_iter().flatten();
        let notes: Vec<Div> = notes.map(|note| note.px(rem_px(2.))).collect();
        Some(held.children(blind).children(over).when(!notes.is_empty(), |d| {
            d.child(div().flex().flex_col().gap(rem_px(4.)).children(notes))
        }))
    }

    /// What the pictures in the tray run into, if anything.
    fn about_sight(&self, cx: &gpui::App) -> Option<String> {
        let assistant = self.assistant.read(cx);
        let (name, _) = assistant.receiver()?;
        let pictures = assistant.tray.files().filter(|f| f.is_picture()).count();
        match (pictures, assistant.sees()) {
            (0, _) | (_, Some(true)) => None,
            (_, None) if assistant.only_waits() => None,
            (_, None) => Some(format!(
                "sysman knows only once {name} runs whether it looks at pictures. If it doesn't, nothing is sent and \
                 your message comes back."
            )),
            (n, Some(false)) => {
                let (stays, it) = if n == 1 {
                    ("this one stays", "it")
                } else {
                    ("these stay", "them")
                };
                Some(format!(
                    "{name} can't look at pictures, so {stays} here. Write what is on {it} instead."
                ))
            }
        }
    }

    fn refused(&self, all: &[Notice], cx: &Context<Self>) -> Option<Div> {
        let more = all.len().saturating_sub(REFUSED);
        let shown = all
            .iter()
            .take(REFUSED)
            .map(|why| format!("{}. {}", why.title, why.text));
        let more = (more > 0).then(|| format!("{more} more could not be added either."));
        let orange = theme(cx).orange;
        let notes = shown
            .chain(more)
            .map(|text| note(IconName::Info, Some(orange), text, cx));
        let notes = div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(rem_px(4.))
            .children(notes);
        let row = div().flex().flex_row().items_start().gap(rem_px(6.)).px(rem_px(2.));
        (!all.is_empty()).then(|| row.child(notes).child(Self::hide("help-refused-clear", cx)))
    }

    fn hide(id: &'static str, cx: &Context<Self>) -> Button {
        Self::closes(id, cx, |this, cx| this.assistant.update(cx, |a, cx| a.quiet(cx)))
    }

    fn named(&self, cx: &Context<Self>) -> Option<Div> {
        let (text, add) = match self.assistant.read(cx).tray.named.len() {
            0 => return None,
            1 => ("You pasted where a file is, not what is in it.", "Add the file"),
            _ => ("You pasted where files are, not what is in them.", "Add the files"),
        };
        let add = button("help-add-named", add, cx)
            .debug_selector(|| "help-add-named".into())
            .on_click(cx.listener(|this, _, window, cx| {
                this.assistant.update(cx, |a, cx| {
                    let files = std::mem::take(&mut a.tray.named);
                    a.add(files.into_iter().map(Source::File).collect(), cx);
                });
                this.focus_field(window, cx);
            }));
        let row = div().flex().flex_row().items_center().gap(rem_px(6.)).px(rem_px(2.));
        let note = note(IconName::Info, None, text, cx).flex_1().min_w_0();
        Some(row.child(note).child(add).child(Self::hide("help-named-hide", cx)))
    }

    /// The ways to add something: with words, or as icons where there is nothing yet.
    pub(super) fn adding(&self, words: bool, cx: &Context<Self>) -> Vec<AnyElement> {
        let assistant = self.assistant.read(cx);
        let way = |id: &'static str, icon: IconName, label: &'static str| {
            if words {
                action(id, icon, label)
            } else {
                named(Button::new(id), label).ghost().small().icon(Icon::new(icon))
            }
        };
        let clip = way("help-add-file", IconName::Paperclip, "Add a file")
            .debug_selector(|| "help-add-file".into())
            .on_click(cx.listener(|this, _, _, cx| this.get(Assistant::pick, cx)));
        let mut all = vec![clip.into_any_element()];
        if assistant.camera == Some(true) {
            let blind = assistant.sees() == Some(false);
            let name = assistant.receiver().map_or_else(String::new, |(name, _)| name);
            let camera = way("help-screenshot", IconName::Camera, "Take a screenshot")
                .debug_selector(|| "help-screenshot".into())
                .loading(assistant.shooting())
                .disabled(blind || assistant.shooting())
                .when(blind, |b| b.tooltip(format!("{name} can't look at pictures")))
                .on_click(cx.listener(|this, _, _, cx| this.get(Assistant::shoot, cx)));
            all.push(camera.into_any_element());
        }
        all
    }

    /// The files that went along with a message.
    pub(super) fn sent_files(&self, item: u64, all: &[Attached], window: &Window, cx: &Context<Self>) -> Option<Div> {
        let t = theme(cx);
        let tiles = all.iter().enumerate().map(|(n, file)| {
            let is = kind(file.is_picture);
            let gone = if file.kept.is_none() {
                " and is no longer kept here"
            } else {
                ""
            };
            let said = format!("{is} {}, {}, was sent{gone}", file.name, file.size);
            let tile = Tile {
                id: SharedString::from(format!("help-sent-{item}-{n}")).into(),
                name: file.name.clone(),
                size: sized(file.is_picture, &file.size),
                said: said.clone(),
                preview: self.preview(file.kept.as_ref(), cx),
                held_back: false,
            };
            let tile = Self::drawn(tile, false, cx).debug_selector(move || format!("help-sent-{item}-{n}"));
            let tile = match file.kept.clone() {
                None => tile,
                Some(file) => stop(tile, said, t.blue)
                    .cursor_pointer()
                    .hover(|d| d.bg(t.card_hover))
                    .on_click(move |_, window, cx| look(&file, "What was sent", None, window, cx)),
            };
            div().min_w_0().child(tile.test_support())
        });
        (!all.is_empty()).then(|| Self::tiles(window).py(rem_px(4.)).children(tiles))
    }

    /// Where nobody could look at a file, the first click only says so.
    fn get(&mut self, way: fn(&mut Assistant, &mut Context<Assistant>), cx: &mut Context<Self>) {
        if self.lacks_reader(cx) || !self.assistant.read(cx).nobody() {
            self.assistant.update(cx, way);
        } else {
            self.explains = true;
            cx.notify();
        }
    }

    /// Files from another program.
    pub(super) fn take_in(&mut self, sources: Vec<Source>, cx: &mut Context<Self>) {
        self.assistant.update(cx, |a, cx| a.add(sources, cx));
    }

    /// True when something else than text was in the clipboard.
    pub(super) fn paste(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(item) = cx.read_from_clipboard() else {
            return false;
        };
        let text = item.text();
        let sources = pasted(item);
        let any = !sources.is_empty();
        if any {
            self.take_in(sources, cx);
        } else if let Some(text) = text {
            self.assistant.update(cx, |a, cx| a.pasted_text(text, cx));
        }
        any
    }

    /// Files wait, or are about to be picked, and nobody here can look at them.
    pub(super) fn lacks_reader(&self, cx: &gpui::App) -> bool {
        let assistant = self.assistant.read(cx);
        assistant.nobody() && (self.explains || !assistant.tray.entries.is_empty())
    }

    fn why_assistant(&self, cx: &gpui::App) -> String {
        let then = match self.assistant.read(cx).tray.entries.len() {
            0 => "Click again to add one anyway: it waits here until an assistant is connected.",
            1 => "This one waits here until one is connected.",
            _ => "These wait here until one is connected.",
        };
        format!("{ONLY_ASSISTANTS} {then}")
    }

    /// Under the field: for files that nobody here can look at, or once on the first page.
    pub(super) fn way_to_assistant(&self, cx: &Context<Self>) -> Option<Div> {
        let assistant = self.assistant.read(cx);
        if self.lacks_reader(cx) {
            let hide = assistant
                .tray
                .entries
                .is_empty()
                .then(|| Self::closes("help-explained", cx, |this, _| this.explains = false).into_any_element());
            let why = note(IconName::Info, None, self.why_assistant(cx), cx)
                .flex_1()
                .min_w_0();
            let why = div()
                .flex()
                .flex_row()
                .items_start()
                .gap(rem_px(6.))
                .child(why)
                .children(hide);
            let way = line(
                Line {
                    place: "help-files-assistant",
                    all: &self.assistants,
                    ready: None,
                    close: None,
                    as_step: false,
                },
                cx,
            );
            let all = div().flex().flex_col().gap(rem_px(8.)).px(rem_px(2.));
            return Some(all.child(why).children(way));
        }
        let all = self.assistants.read(cx);
        let first = assistant.talk.asked.is_empty() && assistant.choices().is_some() && !all.closed();
        let wanted = first && (self.set_up_here || assistant.usable().is_none());
        let close = Self::closes("help-assistant-close", cx, |this, cx| {
            this.set_up_here = false;
            this.assistants.update(cx, |all, cx| {
                if all.none_ready() {
                    all.close(cx);
                }
            });
        });
        let shown = Line {
            place: "help-assistant",
            all: &self.assistants,
            ready: self.set_up_here.then_some("Ask a question, then continue with it."),
            close: Some(close.into_any_element()),
            as_step: false,
        };
        let shown = wanted.then(|| line(shown, cx)).flatten();
        shown.map(|line| line.px(rem_px(2.)))
    }

    fn closes(id: &'static str, cx: &Context<Self>, close: fn(&mut Self, &mut Context<Self>)) -> Button {
        named(Button::new(id), "Hide this")
            .ghost()
            .xsmall()
            .icon(Icon::new(IconName::X))
            .debug_selector(move || id.into())
            .on_click(cx.listener(move |this, _, window, cx| {
                close(this, cx);
                this.focus_field(window, cx);
                cx.notify();
            }))
    }

    /// Covers the page while files are dragged over it.
    pub(super) fn drop_area(&self, cx: &Context<Self>) -> Div {
        let t = theme(cx);
        let assistant = self.assistant.read(cx);
        let (title, detail) = match assistant.receiver() {
            Some((name, _)) if assistant.only_waits() => (
                "Drop it to add it to your question".to_owned(),
                format!("It goes to {name} only when you continue with it."),
            ),
            Some((name, _)) => (
                format!("Drop it to add it to your message to {name}"),
                "Nothing is sent by that. You see it first.".to_owned(),
            ),
            None => (
                "Drop it to add it to your question".to_owned(),
                format!("{ONLY_ASSISTANTS} It waits here until one is connected."),
            ),
        };
        let area = div()
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(rem_px(10.))
            .p(rem_px(20.))
            .rounded(t.panel_radius)
            .border_2()
            .border_dashed()
            .border_color(t.blue)
            .bg(t.blue.opacity(0.10))
            .child(icon_tile(IconName::Paperclip, t.blue))
            .child(body(title, cx).font_weight(t.weight_semibold).text_center())
            .child(footnote(detail, cx).max_w(rem_px(420.)).text_center());
        div()
            .absolute()
            .inset_0()
            .p(rem_px(10.))
            .bg(t.window)
            .invisible()
            .drag_over::<ExternalPaths>(|style, _, _, _| style.visible())
            .debug_selector(|| "help-drop".into())
            .child(area)
    }

    /// What a screen reader is told after something was added.
    pub(super) fn spoken_files(&self, cx: &gpui::App) -> Option<String> {
        let assistant = self.assistant.read(cx);
        let tray = &assistant.tray;
        let why = self.lacks_reader(cx).then(|| self.why_assistant(cx));
        if tray.is_empty() {
            return why;
        }
        let to = if assistant.only_waits() { "question" } else { "message" };
        let refused = tray
            .refused
            .iter()
            .take(REFUSED)
            .map(|why| format!("{}. {}", why.title, why.text));
        let state = match tray.entries.len() {
            _ if tray.reading() => Some("Reading the file…".to_owned()),
            0 => None,
            1 => Some(format!("1 file is added to your {to}.")),
            n => Some(format!("{n} files are added to your {to}.")),
        };
        Some(
            refused
                .chain(state)
                .chain(self.about_sight(cx))
                .chain(why)
                .collect::<Vec<_>>()
                .join(" "),
        )
    }
}

/// Shows it as it is sent: what is seen here is read from the same bytes.
fn look(file: &Attachment, title: &'static str, left: Option<String>, window: &mut Window, cx: &mut gpui::App) {
    let subtitle = format!("{} · {}", file.name(), sized(file.is_picture(), file.size()));
    if let Some(text) = file.as_text() {
        let head = text_sheet::Head {
            title,
            subtitle: subtitle.into(),
            waiting: "Reading…",
        };
        text_sheet::open(head, Task::ready(Ok(text.to_owned())), window, cx);
        return;
    }
    let Some((mime, bytes)) = file.as_picture() else { return };
    let picture = cx.new(|cx| Picture::new(mime, bytes.clone(), false, cx));
    let large = cx.new(|_| Large {
        picture,
        subtitle: subtitle.into(),
        left,
    });
    window.open_dialog(cx, move |dialog, window, cx| {
        titled(dialog, title, large.clone(), LARGE.0, window, cx)
    });
}

struct Large {
    picture: Entity<Picture>,
    subtitle: SharedString,
    left: Option<String>,
}

impl Render for Large {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx);
        let hides = format!("{HIDES_NOTHING} All that is seen here is in it.");
        div()
            .flex()
            .flex_col()
            .gap(rem_px(10.))
            .child(body_said(self.subtitle.clone(), cx).text_color(t.text_secondary))
            .child(
                div()
                    .h(room(LARGE.1, UNDER, window))
                    .rounded(t.card_radius)
                    .overflow_hidden()
                    .bg(t.card)
                    .child(self.picture.clone()),
            )
            .child(note(IconName::Image, None, hides, cx))
            .children(self.left.clone().map(|left| note(IconName::Folder, None, left, cx)))
    }
}
