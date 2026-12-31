use std::collections::HashSet;

use super::text::difference;
use crate::data::agent::message::{revealed, unseen};

const TAB: usize = 8;
const GAP: usize = 20;
const INDENT: usize = 60;
const EMPTY_LINES: usize = 3;
const MANY_LINES: usize = 20;
const LONG_LINE: usize = 300;

const HAS_UNSEEN: &str = "There are characters in it that can't be seen. They are written out here as \\u{…}.";
const HAS_GAP: &str = "There is a long gap in it, and more comes after that.";
const NOT_A_QUOTE: &str =
    "It has a character that only looks like a quote mark. What follows it is still read as a command.";
const NOT_A_COMMENT: &str = "It has a character that only looks like a #. What follows it is not a comment.";

/// What the eye would miss in a command.
pub(super) fn of_command(text: &str) -> Vec<String> {
    let mut all = vec![];
    if text.chars().any(unseen) {
        all.push(HAS_UNSEEN.to_owned());
    }
    let lines = text.lines().count();
    if lines > MANY_LINES {
        all.push(format!("It has {lines} lines. Read it to the end before you allow it."));
    }
    all.extend(long_line(text));
    if text.lines().any(|line| has_gap(line, GAP)) || has_empty_lines(text) {
        all.push(HAS_GAP.to_owned());
    }
    all.extend(mixed(text).map(|word| two_alphabets(&word)));
    all.extend(false_marks(text).map(str::to_owned));
    all
}

/// What the eye would miss in the part of a file that changes.
pub(super) fn of_change(file: &str, before: Option<&str>, after: &str) -> Vec<String> {
    let (before, after) = difference(before.unwrap_or_default(), after);
    let mut all = vec![];
    let hidden = |text: &str| text.chars().filter(|&c| unseen(c)).count();
    if hidden(&after) > hidden(&before) {
        all.push(HAS_UNSEEN.to_owned());
    }
    let old: HashSet<_> = before.lines().collect();
    let new = || after.lines().filter(|line| !old.contains(line));
    all.extend(new().find_map(long_line));
    if new().any(|line| has_gap(line, INDENT)) {
        all.push(HAS_GAP.to_owned());
    }
    let word = mixed(file).or_else(|| mixed(&after).filter(|word| !before.contains(word.as_str())));
    all.extend(word.map(|word| two_alphabets(&word)));
    all
}

pub(super) fn of_host(host: &str) -> Option<String> {
    mixed(host).as_deref().map(two_alphabets)
}

fn long_line(text: &str) -> Option<String> {
    let longest = text.lines().map(|line| line.chars().count()).max()?;
    (longest > LONG_LINE)
        .then(|| format!("A line in it is {longest} characters long. Read it to its end before you allow it."))
}

fn has_gap(line: &str, most: usize) -> bool {
    let line = line.trim_end();
    let mut blank = 0;
    let mut begun = false;
    line.chars().any(|c| match c {
        ' ' | '\t' => {
            blank += if c == '\t' { TAB } else { 1 };
            false
        }
        _ => {
            let wide = blank >= if begun { most } else { INDENT };
            (blank, begun) = (0, true);
            wide
        }
    })
}

fn has_empty_lines(text: &str) -> bool {
    let mut empty = 0;
    text.trim_end().lines().any(|line| {
        if line.trim().is_empty() {
            empty += 1;
            return false;
        }
        std::mem::take(&mut empty) >= EMPTY_LINES
    })
}

fn two_alphabets(word: &str) -> String {
    let other = word.chars().find(|&c| looks_latin(c)).unwrap_or_default();
    format!(
        "“{}” is not what it looks like: its “{other}” (U+{:04X}) is not the letter that it looks like.",
        revealed(word),
        u32::from(other)
    )
}

/// The first word with a letter among Latin ones that only looks like one. Words of any one alphabet are ordinary ones.
fn mixed(text: &str) -> Option<String> {
    let words = text.split(|c: char| !c.is_alphabetic());
    let both = |word: &&str| word.chars().any(is_latin) && word.chars().any(looks_latin);
    words.into_iter().find(both).map(str::to_owned)
}

fn is_latin(c: char) -> bool {
    matches!(c, 'a'..='z' | 'A'..='Z' | '\u{c0}'..='\u{24f}' | '\u{1e00}'..='\u{1eff}')
}

/// Not those that stand beside Latin letters in ordinary words, as `μ` in μm and the Turkish `ı`.
fn looks_latin(c: char) -> bool {
    const GREEK: &str = "ΑΒΕΖΗΙΚΜΝΟΡΤΥΧανορικυ";
    const LATIN: &str = "ɑɡɢɪɴʀʏʙʜʟſƅƒƨƽǀℊℎℓℯℴꜰꜱ";
    matches!(c, '\u{400}'..='\u{52f}' | '\u{531}'..='\u{587}' | '\u{13a0}'..='\u{13fd}' | '\u{1c80}'..='\u{1c8f}'
        | '\u{2c80}'..='\u{2cff}' | '\u{a4d0}'..='\u{a4ff}' | '\u{a640}'..='\u{a69f}' | '\u{ab70}'..='\u{abbf}'
        | '\u{1d400}'..='\u{1d7ff}' | '\u{1d00}'..='\u{1d2b}' | '\u{2160}'..='\u{217f}' | '\u{ff21}'..='\u{ff5a}')
        || GREEK.contains(c)
        || LATIN.contains(c)
}

/// Marks that a shell takes for letters, where a reader would take what follows for a quoted text or a comment.
fn false_marks(text: &str) -> Option<&'static str> {
    const QUOTES: &str = "‘’‚‛“”„‟′″‵‶＇＂｀«»";
    let mut quote = None;
    let mut starts = true;
    let mut chars = text.char_indices();
    while let Some((at, c)) = chars.next() {
        let rest = &text[at + c.len_utf8()..];
        match (quote, c) {
            (Some('"') | None, '\\') => _ = chars.next(),
            (Some(open), _) if open == c => quote = None,
            (Some(_), _) => {}
            (None, '\'' | '"') => quote = Some(c),
            (None, _) if starts && QUOTES.contains(c) => {
                let inside = rest
                    .split(|c| QUOTES.contains(c) || c == '\n')
                    .next()
                    .unwrap_or_default();
                if inside.contains(['$', '`', ';', '|', '&', '<', '>', '(', '*']) {
                    return Some(NOT_A_QUOTE);
                }
            }
            (None, '＃' | '﹟' | '♯') if starts && rest.starts_with([' ', '\t']) => return Some(NOT_A_COMMENT),
            _ => {}
        }
        starts = quote.is_none() && (c.is_whitespace() || matches!(c, '=' | '(' | ';' | '|' | '&'));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_out_of_sight_or_not_what_it_looks_like_is_said() {
        for (text, says) in [
            (format!("ls {}; rm x", " ".repeat(100)), "long gap"),
            (format!("ls{}rm x", "\n".repeat(50)), "long gap"),
            (format!("echo ok{}rm -r x", "\n ".repeat(18)), "long gap"),
            (format!("echo ok;{}rm -r x", "\t".repeat(19)), "long gap"),
            (format!("echo ok\n{}rm -r x", " ".repeat(400)), "long gap"),
            (format!("echo {}; rm -r x", "a".repeat(60_000)), "60014 characters"),
            ("ls\n".repeat(21), "21 lines"),
            ("echo a\u{1bca0}b".into(), "can't be seen"),
            ("echo a\u{13437}b".into(), "can't be seen"),
            ("echo a\u{fff0}b".into(), "can't be seen"),
            ("rm -r ~/D\u{43e}cuments".into(), "U+043E"),
            ("\u{441}at x".into(), "U+0441"),
            ("echo x > ~/.ssh/confi\u{261}".into(), "U+0261"),
            ("cat ~/.\u{217c}ocal/x".into(), "U+217C"),
            ("rm ~/con\u{17f}ig".into(), "U+017F"),
            ("su\u{1d05}o ls".into(), "U+1D05"),
            ("\u{ff43}url x".into(), "U+FF43"),
            ("rm ~/\u{251}b".into(), "U+0251"),
            ("echo \u{2018}$(rm x)\u{2019} fine".into(), "quote mark"),
            ("rm a \u{ff03} b".into(), "looks like a #"),
        ] {
            let said = of_command(&text);
            assert!(said.iter().any(|w| w.contains(says)), "{says}: {said:?}");
        }
    }

    #[test]
    fn ordinary_text_in_any_language_is_not_warned_of() {
        for text in [
            "if x; then\n                              y\nfi",
            "ls   \n\n\n\n",
            "awk '{print $1}' x\n\n\necho done",
            "rm ~/Belgeler/şığ-İstanbul_ıspanak.txt",
            "rm ~/Документы/отчёт-2026.txt ~/фото/IMG-лето.jpg",
            "mv ~/ドキュメント/報告書（１）.txt ~/Tシャツ/LINEアプリ＃1.png",
            "cp ~/المستندات/تقرير.pdf ~/مشروع2/file.pdf",
            "ls ~/Έγγραφα/αναφορά.txt ~/lens-10μm.txt",
            "rm ~/문서/보고서.txt ~/Größe/naïve.txt",
            "rm ~/\u{441}\u{43e}\u{441}\u{43e}/\u{440}\u{430}\u{441}\u{440}",
            "ls ~/ＡＢＣ ~/Ⅷ ~/ʻōlelo ~/ɔkasɛ",
            "rm 'Don’t panic.txt' ~/Mahfuz’s.txt \"“Title”.txt\"",
            "echo “hello” && notify-send “fertig”",
            "echo '‘$(x)’'",
        ] {
            assert_eq!(of_command(text), [""; 0], "{text}");
            assert_eq!(
                of_change(text, Some("a = 1\n"), &format!("a = 1\nb = {text}\n")),
                [""; 0],
                "{text}"
            );
        }
    }

    #[test]
    fn only_what_a_change_adds_to_a_file_is_warned_of() {
        let odd = format!("a\u{200b} = 1\n{}\np\u{430}th = x\n", "x".repeat(400));
        assert_eq!(of_change("/a", Some(&odd), &format!("{odd}b = 2\n")), [""; 0]);
        let said = of_change("/a", Some("b = 2\n"), &format!("b = 2\n{odd}"));
        assert_eq!(said.len(), 3, "{said:?}");
        let far = format!("b = 2{}; c", " ".repeat(200));
        assert_eq!(of_change("/a", None, &far), [HAS_GAP]);
        assert!(
            of_change("/h/D\u{43e}cs", None, "x")[0].contains("U+043E"),
            "the name of the file too"
        );
    }
}
