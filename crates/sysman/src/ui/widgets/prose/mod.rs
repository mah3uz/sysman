//! Text that can be selected and copied: what an assistant writes with its Markdown, all else exactly as it is.

mod blocks;
mod colours;
mod growing;
mod safe;

use std::sync::{Arc, LazyLock};

use gpui::{
    AnyElement, App, AppContext, ClipboardItem, Div, ElementId, Entity, HighlightStyle, Hsla, InteractiveElement,
    IntoElement, ParentElement, RenderOnce, Role, ScrollHandle, SharedString, Stateful, StatefulInteractiveElement,
    StyleRefinement, Styled, Window, div, px,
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
        heading.clone().text_size(t.table),
        heading.text_size(t.body),
    ];
    let mut table = StyleRefinement::default()
        .rounded(t.sub_radius)
        .bg(gpui::transparent_black());
    table.overflow.x = Some(gpui::Overflow::Scroll);
    let code = StyleRefinement::default()
        .my(rem_px(5.))
        .rounded(t.sub_radius)
        .text_size(t.caption)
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
    text: String,
    view: Entity<TextViewState>,
}

fn held(
    id: impl Into<ElementId>,
    open: Option<Kind>,
    text: &str,
    window: &mut Window,
    cx: &mut App,
) -> Entity<TextViewState> {
    let held = window.use_keyed_state(id, cx, |_, cx| Held {
        text: String::new(),
        view: cx.new(|cx| TextViewState::markdown("", cx)),
    });
    let view = held.read(cx).view.clone();
    let selected = !view.read(cx).selected_text().is_empty();
    let text = match open {
        // the ends that are added for now would take the selection with them as more comes
        Some(kind) if !selected => safe::without_tags(&growing::settled(kind, text)),
        Some(_) => safe::without_tags(text),
        None => text.to_owned(),
    };
    if held.read(cx).text != text {
        held.update(cx, |held, cx| {
            view.update(cx, |view, cx| match text.strip_prefix(&*held.text) {
                // only this way a selection outlives it
                Some(more) if selected => view.push_str(more, cx),
                _ => view.set_text(&text, cx),
            });
            held.text = text;
        });
    }
    view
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
        .text_size(theme(cx).body)
        .line_height(gpui::relative(1.55))
}

fn markdown(open: Option<Kind>, text: &str, window: &mut Window, cx: &mut App) -> AnyElement {
    let view = match open {
        Some(_) => held("prose", open, text, window, cx),
        None => held("prose", None, &safe::without_tags(text), window, cx),
    };
    sentence(cx)
        .id("said")
        .role(Role::Label)
        .aria_value(read(&view, cx))
        .child(drawn(&view))
        .test_support()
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
        .text_size(t.body)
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

fn fenced(lang: &str, text: &str) -> String {
    let longest = text.split(|c| c != '`').map(str::len).max().unwrap_or(0);
    let fence = "`".repeat(longest.max(2) + 1);
    // without an end, so that more of it can follow
    format!("{fence}{lang}\n{text}")
}

const WORDS: &str = "words";

/// Exactly the text: nothing in it is a mark, a link or a picture.
fn bare(lang: &str, text: &str, window: &mut Window, cx: &mut App) -> TextView {
    let view = held("bare", None, &fenced(lang, text), window, cx);
    TextView::new(&view)
        .selectable(true)
        .style(drawn_style(theme(cx), lang))
}

fn drawn_style(t: &Theme, lang: &str) -> TextViewStyle {
    let block = match lang {
        WORDS => StyleRefinement::default().text_size(t.body).font_family(t.font.clone()),
        _ => StyleRefinement::default()
            .text_size(t.caption)
            .font_family(t.mono.clone()),
    };
    let block = block.p(px(0.)).rounded(px(0.)).bg(gpui::transparent_black());
    style(t).with_code_block(block)
}

/// A line of a file or a command, which wraps.
pub fn line(text: SharedString, ink: Hsla) -> impl IntoElement {
    Within(Box::new(move |window, cx| {
        let drawn = bare("", &text, window, cx);
        let style = drawn_style(theme(cx), "").with_foreground(ink);
        drawn.style(style).into_any_element()
    }))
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
