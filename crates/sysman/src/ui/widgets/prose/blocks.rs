use std::ops::Range;

/// What is longer is cut, so that only what is in sight is laid out and nothing of it is read in the background.
const MOST: usize = 3000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Alert {
    Note,
    Tip,
    Important,
    Warning,
    Caution,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// No Markdown: exactly the text.
    Plain,
    Text,
    Heading,
    Rule,
    List,
    Table,
    Quote,
    Code,
    Alert(Alert),
}

/// A part of a Markdown text that can be drawn on its own.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Block {
    pub range: Range<usize>,
    pub kind: Kind,
    /// Goes on where the one before was cut.
    pub goes_on: bool,
}

pub struct Fence {
    mark: char,
    len: usize,
    pub lang: String,
}

/// A line that begins a block of code, and what it says of the language.
pub fn fence(line: &str) -> Option<Fence> {
    let inner = line.trim_start_matches(' ');
    let mark = inner.chars().next().filter(|c| matches!(c, '`' | '~'))?;
    let len = inner.chars().take_while(|c| *c == mark).count();
    let info = inner[len..].trim();
    let fits = line.len() - inner.len() < 4 && len >= 3 && !(mark == '`' && info.contains('`'));
    fits.then(|| Fence {
        mark,
        len,
        lang: info.split([' ', ',', '{']).next().unwrap_or_default().to_owned(),
    })
}

impl Fence {
    pub fn ends_with(&self, line: &str) -> bool {
        let inner = line.trim();
        inner.len() >= self.len && inner.chars().all(|c| c == self.mark)
    }
}

fn alert(line: &str) -> Option<Alert> {
    let name = line
        .trim_start_matches('>')
        .trim()
        .strip_prefix("[!")?
        .strip_suffix(']')?;
    Some(match &*name.to_ascii_uppercase() {
        "NOTE" => Alert::Note,
        "TIP" => Alert::Tip,
        "IMPORTANT" => Alert::Important,
        "WARNING" => Alert::Warning,
        "CAUTION" => Alert::Caution,
        _ => return None,
    })
}

fn is_item(line: &str) -> bool {
    let line = line.trim_start();
    let after = line.strip_prefix(['-', '*', '+']).or_else(|| {
        let digits = line.bytes().take_while(u8::is_ascii_digit).count();
        (1..10)
            .contains(&digits)
            .then(|| line[digits..].strip_prefix(['.', ')']))?
    });
    after.is_some_and(|rest| rest.starts_with([' ', '\t']) || rest.is_empty())
}

fn is_rule(line: &str) -> bool {
    let marks: String = line.split([' ', '\t']).collect();
    marks.len() >= 3 && ['-', '*', '_'].iter().any(|mark| marks.chars().all(|c| c == *mark))
}

fn is_heading(line: &str) -> bool {
    let level = line.bytes().take_while(|b| *b == b'#').count();
    (1..=6).contains(&level) && line[level..].starts_with(' ')
}

fn kind(line: &str) -> Kind {
    match line {
        _ if fence(line).is_some() => Kind::Code,
        _ if is_heading(line) => Kind::Heading,
        _ if line.starts_with('>') => alert(line).map_or(Kind::Quote, Kind::Alert),
        _ if is_rule(line) => Kind::Rule,
        _ if line.starts_with('|') => Kind::Table,
        _ if is_item(line) && !line.starts_with("    ") => Kind::List,
        _ => Kind::Text,
    }
}

pub fn blocks(text: &str) -> Vec<Block> {
    let mut all: Vec<Block> = vec![];
    let mut code: Option<Fence> = None;
    let (mut at, mut blank) = (0, true);
    for line in text.split_inclusive('\n') {
        let from = at;
        at += line.len();
        let line = line.trim_end_matches(['\n', '\r']);
        if let Some(fence) = &code {
            all.last_mut().unwrap().range.end = from + line.len();
            if fence.ends_with(line) {
                (code, blank) = (None, true);
            }
            continue;
        }
        if line.trim().is_empty() {
            blank = true;
            continue;
        }
        let is = kind(line);
        let inside = line.starts_with([' ', '\t']);
        let goes_on = all.last().is_some_and(|last| match last.kind {
            Kind::List => inside || is == Kind::List || (!blank && is == Kind::Text),
            Kind::Quote | Kind::Alert(_) => !blank && (line.starts_with('>') || is == Kind::Text),
            Kind::Table => !blank && is == Kind::Table,
            Kind::Text => !blank && matches!(is, Kind::Text | Kind::List | Kind::Rule),
            Kind::Code | Kind::Heading | Kind::Rule | Kind::Plain => false,
        });
        let long = |last: &Block| last.range.len() + line.len() > MOST && !matches!(last.kind, Kind::Alert(_));
        let cut = goes_on && all.last().is_some_and(long) && !(inside && is != Kind::List);
        if goes_on && !cut {
            all.last_mut().unwrap().range.end = from + line.len();
        } else {
            let kind = if cut { all.last().unwrap().kind } else { is };
            all.push(Block {
                range: from..from + line.len(),
                kind,
                goes_on: cut,
            });
            if kind == Kind::Code {
                code = fence(line);
            }
        }
        blank = false;
    }
    all.into_iter().flat_map(|block| halved(text, block)).collect()
}

/// The blocks of a text that went on, of which `known` were found before. Only the last one can have changed.
pub fn grown(known: &[Block], text: &str) -> Vec<Block> {
    let whole = known.iter().rposition(|block| !block.goes_on).unwrap_or(0);
    let from = known.get(whole).map_or(0, |block| block.range.start);
    let more = blocks(&text[from..]).into_iter().map(|block| Block {
        range: block.range.start + from..block.range.end + from,
        ..block
    });
    known[..whole].iter().cloned().chain(more).collect()
}

/// A paragraph of one endless line is cut at spaces.
fn halved(text: &str, block: Block) -> Vec<Block> {
    if block.range.len() <= 2 * MOST || block.kind != Kind::Text {
        return vec![block];
    }
    let (from, goes_on) = (block.range.start, block.goes_on);
    let pieces = pieces(&text[block.range], Kind::Text).into_iter();
    pieces
        .map(|b| Block {
            range: b.range.start + from..b.range.end + from,
            goes_on: b.goes_on || goes_on,
            ..b
        })
        .collect()
}

/// A text without parts of its own, cut at the ends of lines or else at spaces.
pub fn pieces(text: &str, kind: Kind) -> Vec<Block> {
    let (mut all, mut from) = (vec![], 0);
    while from < text.len() {
        let rest = &text[from..];
        let to = match rest.len() > MOST {
            false => text.len(),
            true => {
                let piece = &rest[..rest.floor_char_boundary(MOST)];
                let at = piece.rfind('\n').or_else(|| piece.rfind(' '));
                from + at.map_or(piece.len(), |at| at + 1)
            }
        };
        all.push(Block {
            range: from..to,
            kind,
            goes_on: from > 0,
        });
        from = to;
    }
    all
}

/// What an alert or a quote says, without its marks.
pub fn unquoted(text: &str) -> String {
    let lines = text.lines().map(|line| {
        let line = line.trim_start().strip_prefix('>').unwrap_or(line);
        line.strip_prefix(' ').unwrap_or(line)
    });
    lines.collect::<Vec<_>>().join("\n")
}

/// The code between two fences, and its language.
pub fn code(text: &str) -> (String, &str) {
    let (first, rest) = text.split_once('\n').unwrap_or((text, ""));
    let Some(fence) = fence(first) else {
        return (String::new(), text);
    };
    let last = rest.rfind('\n').map_or(0, |at| at + 1);
    let inner = if fence.ends_with(&rest[last..]) {
        &rest[..last]
    } else {
        rest
    };
    (fence.lang, inner.strip_suffix('\n').unwrap_or(inner))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_text_that_grows_is_cut_like_a_whole_one() {
        let text = crate::data::assist::made_up::ANSWER;
        let mut known = vec![];
        for (at, _) in text.char_indices().step_by(7) {
            known = grown(&known, &text[..at]);
            assert_eq!(known, blocks(&text[..at]), "at {at}");
        }
    }

    fn cut(text: &str) -> Vec<(Kind, &str)> {
        blocks(text).into_iter().map(|b| (b.kind, &text[b.range])).collect()
    }

    #[test]
    fn what_belongs_together_stays_in_one_block() {
        let list = "1. First\n\n   ```sh\n   ls\n   ```\n\n2. Second\n   - deeper";
        let text =
            format!("# Title\nOne\ntwo\n\n{list}\n\n> [!warning]\n> Take care\n\n> said\n\n| a |\n|---|\n| b |\n");
        assert_eq!(
            cut(&text),
            [
                (Kind::Heading, "# Title"),
                (Kind::Text, "One\ntwo"),
                (Kind::List, list),
                (Kind::Alert(Alert::Warning), "> [!warning]\n> Take care"),
                (Kind::Quote, "> said"),
                (Kind::Table, "| a |\n|---|\n| b |"),
            ]
        );
    }

    #[test]
    fn nothing_inside_code_begins_something_else() {
        let code = "````md\n# no title\n\n```\n- no item\n````";
        assert_eq!(
            cut(&format!("Look:\n{code}\nAfter")),
            [(Kind::Text, "Look:"), (Kind::Code, code), (Kind::Text, "After")]
        );
        assert_eq!(super::code(code), ("md".into(), "# no title\n\n```\n- no item"));
        assert_eq!(super::code("```sh\nls\n"), ("sh".into(), "ls"), "still being written");
        assert_eq!(super::code("```"), (String::new(), ""));
    }

    #[test]
    fn a_long_text_is_cut_and_all_of_it_is_there() {
        let texts = [
            "ü ".repeat(9000),
            "ü".repeat(9000),
            "a line of a text\n".repeat(900),
            "- an item\n".repeat(2000),
        ];
        for text in texts {
            for all in [blocks(&text), pieces(&text, Kind::Plain)] {
                assert!(all.len() > 3, "{}", all.len());
                assert!(all.iter().all(|b| b.range.len() <= 2 * MOST), "{all:?}");
                let shown: String = all.iter().map(|b| &text[b.range.clone()]).collect();
                let inked = |text: &str| text.chars().filter(|c| !c.is_whitespace()).count();
                assert_eq!(inked(&shown), inked(&text));
            }
        }
    }
}
