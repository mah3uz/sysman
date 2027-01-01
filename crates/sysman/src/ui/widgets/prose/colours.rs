use std::cell::RefCell;
use std::collections::HashMap;
use std::ops::Range;

use gpui::{App, FontWeight, HighlightStyle, Hsla};
use gpui_base::input::HighlightStyleResolver;
use gpui_base::text::CodeBlock;
use gpui_component::Rope;
use gpui_component::highlighter::SyntaxHighlighter;

use crate::ui::theme::theme;

type Marks = Vec<(Range<usize>, HighlightStyle)>;

/// The grammar for a language, where there is one, and what people call it.
fn known(lang: &str) -> Option<(&'static str, &'static str)> {
    Some(match &*lang.to_ascii_lowercase() {
        "sh" | "bash" | "zsh" | "shell" | "console" | "shell-session" | "shellsession" | "terminal" => {
            ("bash", "Shell")
        }
        "ini" | "conf" | "cfg" | "systemd" | "service" | "unit" | "desktop" | "properties" => ("ini", "INI"),
        "toml" => ("toml", "TOML"),
        "json" | "jsonc" | "json5" => ("json", "JSON"),
        "yaml" | "yml" => ("yaml", "YAML"),
        "python" | "py" | "python3" => ("python", "Python"),
        "diff" | "patch" => ("diff", "Diff"),
        _ => return None,
    })
}

pub fn called(lang: &str) -> String {
    match (known(lang), &*lang.to_ascii_lowercase()) {
        (Some((_, name)), _) => name.to_owned(),
        (_, "" | "text" | "txt" | "plain" | "plaintext" | "output" | "log") => "Text".to_owned(),
        _ => lang.to_owned(),
    }
}

struct Inks {
    quiet: Hsla,
    word: Hsla,
    name: Hsla,
    text: Hsla,
    number: Hsla,
    added: Hsla,
    removed: Hsla,
}

impl HighlightStyleResolver for Inks {
    fn style(&self, name: &str) -> Option<HighlightStyle> {
        let colour = match name.split('.').next()? {
            "comment" => self.quiet,
            "keyword" | "operator" | "preproc" | "tag" => self.word,
            "function" | "constructor" | "title" | "property" | "attribute" | "type" | "label" => self.name,
            "string" | "text" => self.text,
            "number" | "boolean" | "constant" | "variant" => self.number,
            _ => return None,
        };
        Some(colour.into())
    }
}

/// The colours of code in the palette that is shown; the marks of a block are kept as long as this is the same.
pub fn highlighter(cx: &App) -> impl Fn(&CodeBlock) -> Marks + Send + Sync + 'static {
    let t = theme(cx);
    let inks = Inks {
        // marks are laid over the text, where one that shines through would not be seen
        quiet: t.window.blend(t.card).blend(t.text_tertiary),
        word: t.purple_text,
        name: t.blue_text,
        text: t.green_text,
        number: t.orange_text,
        added: t.green_text,
        removed: t.red_text,
    };
    move |block| {
        let lang = block.lang().unwrap_or_default();
        let code = block.code();
        match known(&lang) {
            Some(("ini", _)) => ini(&code, &inks),
            Some(("diff", _)) => diff(&code, &inks),
            Some((lang, _)) => grammar(lang, &code, &inks),
            None => vec![],
        }
    }
}

fn grammar(lang: &'static str, code: &str, inks: &Inks) -> Marks {
    thread_local! {
        static ALL: RefCell<HashMap<&'static str, SyntaxHighlighter>> = RefCell::new(HashMap::new());
    }
    ALL.with_borrow_mut(|all| {
        let highlighter = all.entry(lang).or_insert_with(|| SyntaxHighlighter::new(lang));
        highlighter.update(None, &Rope::from(code), None);
        highlighter.styles(&(0..code.len()), inks)
    })
}

fn lines(code: &str) -> impl Iterator<Item = (usize, &str)> {
    let mut at = 0;
    code.split_inclusive('\n').map(move |line| {
        let from = at;
        at += line.len();
        (from, line.trim_end_matches('\n'))
    })
}

fn diff(code: &str, inks: &Inks) -> Marks {
    let marks = lines(code).filter_map(|(at, line)| {
        let colour = match line {
            _ if line.starts_with("+++") || line.starts_with("---") || line.starts_with("diff ") => inks.quiet,
            _ if line.starts_with('+') => inks.added,
            _ if line.starts_with('-') => inks.removed,
            _ if line.starts_with("@@") => inks.word,
            _ => return None,
        };
        Some((at..at + line.len(), colour.into()))
    });
    marks.collect()
}

fn ini(code: &str, inks: &Inks) -> Marks {
    let mut marks: Marks = vec![];
    for (at, line) in lines(code) {
        let inner = line.trim_start();
        if inner.starts_with(['#', ';']) {
            marks.push((at..at + line.len(), inks.quiet.into()));
        } else if inner.starts_with('[') {
            let bold = HighlightStyle {
                color: Some(inks.word),
                font_weight: Some(FontWeight::SEMIBOLD),
                ..Default::default()
            };
            marks.push((at..at + line.len(), bold));
        } else if let Some((name, value)) = line.split_once('=') {
            marks.push((at..at + name.len(), inks.name.into()));
            marks.push((at + line.len() - value.len()..at + line.len(), inks.text.into()));
        }
    }
    marks
}
