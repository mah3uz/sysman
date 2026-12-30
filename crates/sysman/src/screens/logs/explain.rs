use gpui::{AnyElement, Context, IntoElement, ParentElement, Styled, div};
use gpui_kit_assets::IconName;

use super::{Logs, model};
use crate::ui::theme::{rem_px, theme};
use crate::ui::widgets::inspector::section;
use crate::ui::widgets::text::{caption, footnote, mono};

/// A text of systemd's message catalog.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Explanation {
    subject: String,
    by: String,
    documentation: String,
    paragraphs: Vec<String>,
}

pub(super) fn parse(text: &str) -> Option<Explanation> {
    let text = model::plain(text);
    let (head, body) = text.trim_start().split_once("\n\n").unwrap_or((&text, ""));
    let field = |name: &str| {
        let line = head.lines().find_map(|l| l.strip_prefix(name)?.strip_prefix(": "));
        line.unwrap_or_default().trim().to_string()
    };
    let out = Explanation {
        subject: field("Subject"),
        by: field("Defined-By"),
        documentation: field("Documentation"),
        // each paragraph is broken into lines for a terminal
        paragraphs: body
            .split("\n\n")
            .map(|p| p.split_whitespace().collect::<Vec<_>>().join(" "))
            .filter(|p| !p.is_empty())
            .collect(),
    };
    (!out.subject.is_empty() || !out.paragraphs.is_empty()).then_some(out)
}

impl Logs {
    pub(super) fn explanation(&self, x: &Explanation, cx: &Context<Self>) -> AnyElement {
        let t = theme(cx);
        let subject = div()
            .text_size(t.caption)
            .font_weight(t.weight_medium)
            .child(x.subject.clone());
        let by = (!x.by.is_empty()).then(|| caption(format!("Written by {} for messages of this kind.", x.by), cx));
        let more = (!x.documentation.is_empty()).then(|| {
            mono(x.documentation.clone(), cx)
                .text_size(t.small_caption)
                .text_color(t.text_secondary)
        });
        section(IconName::Info, "Explanation", cx)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(rem_px(4.))
                    .child(subject)
                    .children(x.paragraphs.iter().map(|p| footnote(p.clone(), cx))),
            )
            .children(more)
            .children(by)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_catalog_text_reads_as_sentences_and_a_text_of_nothing_is_no_explanation() {
        let text = "Subject: Unit failed\nDefined-By: systemd\nSupport: https://lists.example\n\n\
                    The unit a.service has entered\nthe 'failed' state.\n\nA second one.\n";
        let x = parse(text).unwrap();
        assert_eq!((x.subject.as_str(), x.by.as_str()), ("Unit failed", "systemd"));
        assert_eq!(
            x.paragraphs,
            ["The unit a.service has entered the 'failed' state.", "A second one."]
        );
        assert_eq!(parse("\n\n"), None, "the block is then absent, not empty");
    }
}
