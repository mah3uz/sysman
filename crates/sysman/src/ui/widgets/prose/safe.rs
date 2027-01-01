use gpui::{
    AnyElement, App, InteractiveElement, IntoElement, ParentElement, Role, SharedString, StatefulInteractiveElement,
    Styled, Window, div, prelude::FluentBuilder,
};
use gpui_base::TestSupportExt as _;
use gpui_base::text::markdown_ast::Node;
use gpui_base::text::{
    InlineElement, InlineRenderContext, MarkdownExtensions, MarkdownNode, MarkdownParseContext, MarkdownPlugin,
};
use gpui_component::tooltip::Tooltip;

use super::blocks::{Fence, fence};
use crate::ui::theme::theme;

/// A longer one would not fit in a narrow window, as it is never wrapped.
const LABEL: usize = 44;

/// Whether an address is one that a click may open.
pub fn opens(address: &str) -> bool {
    let scheme = address.split_once("://").map(|(scheme, _)| scheme);
    scheme.is_some_and(|s| s.eq_ignore_ascii_case("http") || s.eq_ignore_ascii_case("https"))
        && !address.chars().any(|c| c.is_control() || c.is_whitespace())
}

/// The same Markdown with every tag as the text that it is. Nothing inside code is touched.
pub fn without_tags(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let (mut code, mut span): (Option<Fence>, usize) = (None, 0);
    let mut at = 0;
    for line in text.split_inclusive('\n') {
        let from = at;
        at += line.len();
        let inner = line.trim_start_matches([' ', '>']).trim_end();
        if let Some(fence) = &code {
            code = if fence.ends_with(inner) { None } else { code };
            out.push_str(line);
            continue;
        }
        code = fence(inner);
        if code.is_some() {
            out.push_str(line);
            continue;
        }
        let mut i = from;
        while i < at {
            let rest = &text[i..];
            if i < span {
                let to = span.min(at);
                out.push_str(&text[i..to]);
                i = to;
            } else if rest.starts_with('`') {
                let marks = rest.len() - rest.trim_start_matches('`').len();
                span = i + code_span(rest, marks).unwrap_or(marks);
            } else if let Some(after) = rest.strip_prefix('<') {
                let is_tag = after.starts_with(|c: char| c.is_ascii_alphabetic() || matches!(c, '/' | '!' | '?'));
                let is_address = after.split('>').next().is_some_and(opens);
                let to = (i + rest.find('>').unwrap_or(rest.len())).min(at);
                if is_tag && !is_address {
                    // or the address in it would be a link of its own, with all that follows
                    out.push_str(&text[i..to].replacen('<', "&lt;", 1).replace("://", ":&#47;/"));
                } else {
                    out.push('<');
                }
                i = if is_tag && !is_address { to } else { i + 1 };
            } else {
                let to = rest.find(['`', '<']).map_or(at, |n| (i + n).min(at));
                out.push_str(&text[i..to]);
                i = to;
            }
        }
    }
    out
}

/// How long the code is that begins with so many marks.
fn code_span(rest: &str, marks: usize) -> Option<usize> {
    let end = rest.find("\n\n").unwrap_or(rest.len());
    let mut at = marks;
    while at < end {
        at += rest[at..end].find('`')?;
        let run = rest[at..end].bytes().take_while(|b| *b == b'`').count();
        at += run;
        if run == marks {
            return Some(at);
        }
    }
    None
}

/// What makes of everything that would load or run something the text that it is.
pub fn extensions() -> MarkdownExtensions {
    MarkdownExtensions::default().plugin(Link).plugin(Written).plugin(Block)
}

fn words(nodes: &[Node]) -> String {
    nodes.iter().map(|node| node.to_string()).collect()
}

struct Address {
    to: SharedString,
    label: SharedString,
    is_code: bool,
}

struct Link;

impl MarkdownPlugin for Link {
    fn name(&self) -> &str {
        "link"
    }

    fn parse(&self, node: &Node, cx: &MarkdownParseContext<'_>) -> Option<MarkdownNode> {
        let Node::Link(link) = node else { return None };
        let label = words(&link.children);
        // the address itself is the label: it needs no other way to be seen
        let bare = |text: &str| text.split_once("://").map_or(text, |(_, rest)| rest).to_owned();
        if !opens(&link.url) || bare(&label) == bare(&link.url) {
            return None;
        }
        let label = match label.trim() {
            "" => link.url.clone(),
            text => text.to_owned(),
        };
        let address = Address {
            to: link.url.clone().into(),
            is_code: matches!(&link.children[..], [Node::InlineCode(_)]),
            label: label.clone().into(),
        };
        let source = cx.node_source(node).unwrap_or_default().to_owned();
        Some(MarkdownNode::new("link", address).text(label).markdown(source))
    }

    fn render_inline(
        &self,
        node: &MarkdownNode,
        _: &InlineRenderContext,
        _: &mut Window,
        cx: &mut App,
    ) -> Option<InlineElement> {
        let t = theme(cx);
        let address = node.data::<Address>()?;
        let (to, tip) = (address.to.clone(), address.to.clone());
        let at = node.source_range().unwrap_or_default().start;
        let shown = match address.label.char_indices().nth(LABEL) {
            Some((end, _)) => format!("{}…", &address.label[..end]).into(),
            None => address.label.clone(),
        };
        let element = div()
            .id(("link", at))
            .role(Role::Link)
            .aria_label(format!("{}, {to}", address.label))
            .text_color(t.blue_text)
            .underline()
            .cursor_pointer()
            .when(address.is_code, |d| d.font_family(t.mono.clone()))
            .child(shown)
            .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
            .on_click(move |_, _, cx| cx.open_url(&to))
            .test_support();
        Some(InlineElement::new(element))
    }
}

/// What is shown as it was written.
struct Written;

impl MarkdownPlugin for Written {
    fn name(&self) -> &str {
        "written"
    }

    fn parse(&self, node: &Node, cx: &MarkdownParseContext<'_>) -> Option<MarkdownNode> {
        let source = || cx.node_source(node).unwrap_or_default().to_owned();
        let text = match node {
            Node::Image(image) => match image.alt.trim() {
                "" => image.url.clone(),
                alt => format!("{alt} ({})", image.url),
            },
            Node::Link(link) if !opens(&link.url) => match words(&link.children).trim() {
                label if label == link.url || link.url.strip_prefix("mailto:") == Some(label) => label.to_owned(),
                label => format!("{label} ({})", link.url),
            },
            Node::Html(html) => html.value.clone(),
            Node::ImageReference(_) | Node::LinkReference(_) => source(),
            _ => return None,
        };
        Some(MarkdownNode::new("written", ()).text(text).markdown(source()))
    }

    fn render_inline(
        &self,
        _: &MarkdownNode,
        _: &InlineRenderContext,
        _: &mut Window,
        _: &mut App,
    ) -> Option<InlineElement> {
        None
    }
}

/// [`Written`], where it stands on its own.
struct Block;

impl MarkdownPlugin for Block {
    fn is_block(&self) -> bool {
        true
    }

    fn name(&self) -> &str {
        "written-block"
    }

    fn parse(&self, node: &Node, cx: &MarkdownParseContext<'_>) -> Option<MarkdownNode> {
        let is_text = matches!(node, Node::Html(_) | Node::Definition(_));
        let source = cx.node_source(node).filter(|_| is_text)?.to_owned();
        Some(
            MarkdownNode::new("written-block", ())
                .text(source.clone())
                .markdown(source),
        )
    }

    fn render(&self, node: &MarkdownNode, _: &mut Window, _: &mut App) -> impl IntoElement {
        div().child(node.as_text().to_owned()).into_any_element() as AnyElement
    }
}
