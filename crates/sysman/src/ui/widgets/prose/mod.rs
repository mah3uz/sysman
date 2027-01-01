//! Text that can be selected and copied: what an assistant writes with its Markdown, all else exactly as it is.

mod blocks;
mod colours;
mod growing;
mod safe;

use std::sync::{Arc, LazyLock};

use gpui::{
    AnyElement, App, AppContext, ClipboardItem, Context, Div, ElementId, Entity, HighlightStyle, InteractiveElement,
    IntoElement, MouseButton, ParentElement, RenderOnce, Role, ScrollHandle, SharedString, Stateful,
    StatefulInteractiveElement, StyleRefinement, Styled, Subscription, Window, div, px,
};
use gpui_base::TestSupportExt as _;
use gpui_base::text::{MarkdownExtensions, TextView, TextViewDefaults, TextViewState, TextViewStyle};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::scroll::ScrollableElement as _;
use gpui_component::{Icon, Sizable};
use gpui_kit_assets::IconName;

use crate::ui::theme::{Theme, rem_px, theme};
use crate::ui::widgets::button::named;
use crate::ui::widgets::callout::tinted;
use crate::ui::widgets::hairline_bottom;
use crate::ui::widgets::inspector::facts_card;
use crate::ui::widgets::text::{caption_said, said};
pub use blocks::{Alert, Block, Kind, blocks, grown, pieces};

/// Between two parts of one text.
pub const GAP: f32 = 10.;
/// Before a heading.
pub const ABOVE_HEADING: f32 = 20.;

static SAFE: LazyLock<MarkdownExtensions> = LazyLock::new(safe::extensions);

/// Brings the look of all such text in line with the palette.
pub fn install(cx: &mut App) {
    let style = style(theme(cx));
    let highlighter = colours::highlighter(cx);
    TextViewDefaults::new()
        .with_style(style)
        .with_code_block_highlighter(highlighter)
        .install(cx);
}

fn style(t: &Theme) -> TextViewStyle {
    let heading = StyleRefinement::default().font_weight(t.weight_semibold);
    let headings = [
        heading.clone().text_size(t.card_value),
        heading.clone().text_size(t.panel_title),
        heading.clone().text_size(t.reading),
        heading.text_size(t.reading),
    ];
    let mut table = StyleRefinement::default()
        .rounded(t.sub_radius)
        .bg(gpui::transparent_black());
    table.overflow.x = Some(gpui::Overflow::Scroll);
    let code = StyleRefinement::default()
        .my(rem_px(5.))
        .rounded(t.sub_radius)
        .text_size(t.body)
        .font_family(t.mono.clone());
    TextViewStyle::default()
        .with_foreground(t.text)
        .with_muted_foreground(t.text_secondary)
        .with_link(t.blue_text)
        .with_selection(t.selection)
        .with_code_background(t.card)
        .with_border(t.control_border)
        .with_paragraph_gap(rem_px(GAP))
        .with_heading(move |level| headings[usize::from(level).clamp(1, headings.len()) - 1].clone())
        .with_code_block(code)
        .with_inline_code(HighlightStyle {
            background_color: Some(t.wash.opacity(0.1)),
            ..Default::default()
        })
        .with_table(table)
        .with_table_head(StyleRefinement::default().bg(t.card).text_color(t.text_secondary))
        .with_dark(t.mode.is_dark())
}

type Draw = Box<dyn FnOnce(&mut Window, &mut App) -> AnyElement>;

/// Drawn only once the ids around it are known, by which its text is found again with the next frame.
#[derive(IntoElement)]
struct Within(Draw);

impl RenderOnce for Within {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        (self.0)(window, cx)
    }
}

fn within(id: impl Into<ElementId>, draw: impl FnOnce(&mut Window, &mut App) -> AnyElement + 'static) -> Stateful<Div> {
    div().id(id).min_w_0().child(Within(Box::new(draw)))
}

/// Kept as long as it is in sight, so that only a text that changed is read again and a selection stays.
struct Held {
    /// As it was given, without the ends that are drawn for what is open.
    given: String,
    text: String,
    view: Entity<TextViewState>,
    pressed: bool,
    /// More was given, which would take a selection away.
    waits: bool,
    _selection: Subscription,
}

impl Held {
    fn new(cx: &mut Context<Self>) -> Self {
        let view = cx.new(|cx| TextViewState::markdown("", cx));
        let _selection = cx.observe(&view, |this, _, cx| this.go_on(cx));
        Self {
            given: String::new(),
            text: String::new(),
            view,
            pressed: false,
            waits: false,
            _selection,
        }
    }

    fn is_selected(&self, cx: &App) -> bool {
        self.pressed || !self.view.read(cx).selected_text().is_empty()
    }

    fn go_on(&mut self, cx: &mut Context<Self>) {
        if self.waits && !self.is_selected(cx) {
            self.waits = false;
            cx.notify();
        }
    }

    fn give(&mut self, given: &str, open: Option<Kind>, markdown: bool, cx: &mut Context<Self>) {
        let drawn = |text: &str| {
            if markdown {
                safe::without_tags(text)
            } else {
                text.to_owned()
            }
        };
        let settled = open.map_or_else(|| given.to_owned(), |kind| growing::settled(kind, given));
        let text = drawn(&settled);
        if self.text == text {
            self.given = given.to_owned();
            return;
        }
        if self.is_selected(cx) && given.starts_with(&self.given) {
            match text.strip_prefix(&*self.text) {
                Some(more) if settled.trim_end() == given.trim_end() => {
                    self.view.update(cx, |view, cx| view.push_str(more, cx));
                }
                _ => {
                    self.waits = true;
                    return;
                }
            }
        } else {
            self.view.update(cx, |view, cx| view.set_text(&text, cx));
        }
        (self.given, self.text, self.waits) = (given.to_owned(), text, false);
    }
}

fn held(id: impl Into<ElementId>, window: &mut Window, cx: &mut App) -> Entity<Held> {
    window.use_keyed_state(id, cx, |_, cx| Held::new(cx))
}

fn read(view: &Entity<TextViewState>, cx: &App) -> String {
    view.read(cx).rendered_text().as_str().trim().to_owned()
}

fn drawn(view: &Entity<TextViewState>) -> TextView {
    TextView::new(view)
        .selectable(true)
        .markdown_extensions(SAFE.clone())
        .image_source(|_| gpui::ImageSource::Custom(Arc::new(|_, _| None)))
        .on_link_click(|to, click, _, cx| {
            if click.standard_click() && safe::opens(to) {
                cx.open_url(to);
            }
        })
        .code_block_actions(|block, _, _| copies("copy-inner", block.code().to_string()))
}

fn copies(id: &'static str, text: String) -> Button {
    named(Button::new(id), "Copy")
        .ghost()
        .xsmall()
        .icon(Icon::new(IconName::Copy))
        .on_click(move |_, _, cx| cx.write_to_clipboard(ClipboardItem::new_string(text.clone())))
}

fn sentence(cx: &App) -> Div {
    div()
        .w_full()
        .min_w_0()
        .text_size(theme(cx).reading)
        .line_height(gpui::relative(1.55))
}

fn markdown(open: Option<Kind>, text: &str, window: &mut Window, cx: &mut App) -> AnyElement {
    let held = held("prose", window, cx);
    held.update(cx, |held, cx| held.give(text, open, true, cx));
    let view = held.read(cx).view.clone();
    let press = |pressed| {
        let held = held.clone();
        move |_: &mut Window, cx: &mut App| {
            held.update(cx, |held, cx| {
                held.pressed = pressed;
                held.go_on(cx);
            })
        }
    };
    let (down, up, out) = (press(true), press(false), press(false));
    sentence(cx)
        .id("said")
        .role(Role::Label)
        .aria_value(read(&view, cx))
        .child(drawn(&view))
        .test_support()
        .capture_any_mouse_down(move |_, window, cx| down(window, cx))
        .capture_any_mouse_up(move |_, window, cx| up(window, cx))
        .on_mouse_up_out(MouseButton::Left, move |_, window, cx| out(window, cx))
        .into_any_element()
}

/// One block of a Markdown text.
pub fn block(id: impl Into<ElementId>, kind: Kind, text: String) -> Stateful<Div> {
    part(id, kind, None, text)
}

/// The last block of a text that is still being written.
pub fn open_block(id: impl Into<ElementId>, kind: Kind, text: String) -> Stateful<Div> {
    match kind {
        Kind::Code => part(id, kind, None, growing::settled(kind, &text)),
        _ => part(id, kind, Some(kind), text),
    }
}

fn part(id: impl Into<ElementId>, kind: Kind, open: Option<Kind>, text: String) -> Stateful<Div> {
    within(id, move |window, cx| match kind {
        Kind::Code => {
            let (lang, code) = blocks::code(&text);
            let title = colours::called(&lang);
            code_card(title, &lang, code, window, cx).into_any_element()
        }
        Kind::Plain => exact(&text, window, cx),
        Kind::Alert(alert) => alerted(alert, open.is_some(), &text, window, cx).into_any_element(),
        // the library leaves this room below a table, also where it is the last
        Kind::Table => div()
            .mb(gpui::rems(-1.))
            .child(markdown(open, &text, window, cx))
            .into_any_element(),
        Kind::Rule => {
            let t = theme(cx);
            let line = div().my(rem_px(8.)).h(px(1.)).bg(t.control_border);
            line.into_any_element()
        }
        _ => markdown(open, &text, window, cx),
    })
}

fn alerted(alert: Alert, open: bool, text: &str, window: &mut Window, cx: &mut App) -> Div {
    let t = theme(cx);
    let (icon, tint, title) = match alert {
        Alert::Note => (IconName::Info, t.blue, "Note"),
        Alert::Tip => (IconName::Lightbulb, t.green, "Tip"),
        Alert::Important => (IconName::MessageSquareWarning, t.purple, "Important"),
        Alert::Warning => (IconName::TriangleAlert, t.orange, "Warning"),
        Alert::Caution => (IconName::OctagonAlert, t.red, "Caution"),
    };
    let ink = t.ink(tint);
    let title = div()
        .text_size(t.reading)
        .font_weight(t.weight_semibold)
        .text_color(ink)
        .child(said(title));
    let inner = blocks::unquoted(text);
    let inner = inner.split_once('\n').map_or("", |(_, rest)| rest);
    let inner = (!inner.trim().is_empty()).then(|| markdown(open.then_some(Kind::Text), inner, window, cx));
    tinted(tint, cx)
        .gap(rem_px(10.))
        .child(Icon::new(icon).small().flex_shrink_0().mt(px(2.)).text_color(ink))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(rem_px(3.))
                .child(title)
                .children(inner),
        )
}

/// Longer than any in `text`, so that nothing in it ends the block.
pub fn fence_of(text: &str) -> String {
    let longest = text.split(|c| c != '`').map(str::len).max().unwrap_or(0);
    "`".repeat(longest.max(2) + 1)
}

fn fenced(lang: &str, text: &str) -> String {
    let fence = fence_of(text);
    // without an end, so that more of it can follow
    format!("{fence}{lang}\n{text}")
}

const WORDS: &str = "words";

/// Exactly the text: nothing in it is a mark, a link or a picture.
fn bare(lang: &str, text: &str, window: &mut Window, cx: &mut App) -> TextView {
    let held = held("bare", window, cx);
    held.update(cx, |held, cx| held.give(&fenced(lang, text), None, false, cx));
    let view = held.read(cx).view.clone();
    let t = theme(cx);
    let block = match lang {
        WORDS => StyleRefinement::default()
            .text_size(t.reading)
            .font_family(t.font.clone()),
        _ => StyleRefinement::default().text_size(t.body).font_family(t.mono.clone()),
    };
    TextView::new(&view)
        .selectable(true)
        .style(style(t).with_code_block(without_frame(block)))
}

/// Exactly the text in the font, size and colour that are in force around it.
pub fn as_is(text: SharedString) -> impl IntoElement {
    Within(Box::new(move |window, cx| {
        let around = window.text_style();
        let mut block = StyleRefinement::default()
            .font_family(around.font_family)
            .font_weight(around.font_weight)
            .font_features(around.font_features);
        block.text.font_size = Some(around.font_size);
        let style = style(theme(cx)).with_foreground(around.color);
        let style = style.with_code_block(without_frame(block));
        bare("", &text, window, cx).style(style).into_any_element()
    }))
}

fn without_frame(block: StyleRefinement) -> StyleRefinement {
    block.p(px(0.)).m(px(0.)).rounded(px(0.)).bg(gpui::transparent_black())
}

fn exact(text: &str, window: &mut Window, cx: &mut App) -> AnyElement {
    let drawn = bare(WORDS, text, window, cx);
    sentence(cx)
        .id("said")
        .role(Role::Label)
        .aria_value(text.to_owned())
        .child(drawn)
        .test_support()
        .into_any_element()
}

/// What a person or a program wrote, as a sentence to be read.
pub fn words(id: impl Into<ElementId>, text: impl Into<String>) -> Stateful<Div> {
    block(id, Kind::Plain, text.into())
}

/// A command, a file or what came of one under its title, with Copy and long lines that scroll sideways.
pub fn code(
    id: impl Into<ElementId>,
    title: impl Into<SharedString>,
    lang: &'static str,
    text: impl Into<String>,
) -> Stateful<Div> {
    let (title, text) = (title.into(), text.into());
    within(id, move |window, cx| {
        code_card(title, lang, &text, window, cx).into_any_element()
    })
}

fn code_card(title: impl Into<SharedString>, lang: &str, text: &str, window: &mut Window, cx: &mut App) -> Div {
    let scroll = window.use_keyed_state("code-scroll", cx, |_, _| ScrollHandle::new());
    let scroll = scroll.read(cx).clone();
    let drawn = bare(lang, text, window, cx);
    let head = caption_said(title, cx).flex_1().min_w_0().truncate();
    let t = theme(cx);
    let head = hairline_bottom(
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap(rem_px(8.))
            .pl(rem_px(12.))
            .pr(rem_px(6.))
            .py(rem_px(3.)),
        t,
    )
    .child(head)
    .child(copies("copy-code", text.to_owned()));
    let inner = div()
        .id("code-inner")
        .track_scroll(&scroll)
        .overflow_x_scroll()
        .restrict_scroll_to_axis()
        .flex()
        .flex_row()
        .px(rem_px(12.))
        .py(rem_px(9.))
        .child(
            div()
                .id("code-text")
                .role(Role::Label)
                .aria_value(text.to_owned())
                .flex_none()
                .min_w_full()
                .whitespace_nowrap()
                .line_height(gpui::relative(1.5))
                .child(drawn)
                .test_support(),
        );
    facts_card(cx)
        .gap(px(0.))
        .p(px(0.))
        .overflow_hidden()
        .child(head)
        .child(div().relative().child(inner).horizontal_scrollbar(&scroll))
}

#[cfg(test)]
mod tests;
