use std::borrow::Cow;

use crate::data::agent::message::{masked, masked_settings, plain};

const OPEN_BYTES: usize = 16 * 1024;
const TAIL_BYTES: usize = 128 * 1024;
const AROUND: usize = 3;
const KEY: &str = "-----BEGIN PRIVATE KEY-----\n";

/// Masks text that comes in pieces: of a secret that is cut in two, neither half would look like one.
#[derive(Debug, Default)]
pub(super) struct Masker {
    open: String,
    /// The rest of a line that was too long to be kept.
    skips: bool,
}

impl Masker {
    /// What can be masked for good by now. The rest waits.
    pub fn push(&mut self, mut text: &str) -> String {
        if self.skips {
            let Some(end) = text.find('\n') else {
                return String::new();
            };
            text = &text[end..];
            self.skips = false;
        }
        self.open.push_str(text);
        let key = open_key(&self.open);
        let end = key.unwrap_or_else(|| self.open.rfind('\n').map_or(0, |at| at + 1));
        let whole: String = self.open.drain(..end).collect();
        let mut sure = masked(&whole);
        if self.open.len() > OPEN_BYTES {
            if key.is_some() {
                self.open = KEY.to_owned();
            } else {
                sure.push_str(&self.rest());
                sure.push('…');
                self.open.clear();
                self.skips = true;
            }
        }
        sure
    }

    /// The unfinished end as it may be shown now.
    pub fn rest(&self) -> String {
        masked(&self.open)
    }
}

fn open_key(text: &str) -> Option<usize> {
    let mut key = None;
    let mut at = 0;
    for line in text.split_inclusive('\n') {
        if line.contains("-----END ") && line.ends_with('\n') {
            key = None;
        } else if key.is_none() && line.contains("-----BEGIN ") && line.contains("PRIVATE KEY") {
            key = Some(at);
        }
        at += line.len();
    }
    key
}

/// The end of what comes in, as it came. It is masked only when it is read, so that a flood costs little.
#[derive(Debug, Default)]
pub(super) struct Tail {
    bytes: Vec<u8>,
    /// What is left begins inside of a private key.
    in_key: bool,
    cut: bool,
}

impl Tail {
    pub fn push(&mut self, lines: &[u8]) {
        self.bytes.extend_from_slice(lines);
        if self.bytes.len() > 2 * TAIL_BYTES {
            let from = self.bytes.len() - TAIL_BYTES;
            let line = self.bytes[from..].iter().position(|&b| b == b'\n');
            let from = line.map_or(self.bytes.len(), |at| from + at + 1);
            self.in_key = ends_in_key(&self.bytes[..from], self.in_key);
            self.bytes.drain(..from);
            self.cut = true;
        }
    }

    /// Whole lines without secrets, and whether some before them were left out.
    pub fn text(&self, most: usize) -> (String, bool) {
        let raw = String::from_utf8_lossy(&self.bytes);
        let raw = if self.in_key {
            format!("{KEY}{raw}")
        } else {
            raw.into_owned()
        };
        let mut text = masked_settings(&plain(&raw));
        let Some(from) = text.len().checked_sub(most).filter(|&over| over > 0) else {
            return (text, self.cut);
        };
        let line = text.as_bytes()[from - 1..].iter().position(|&b| b == b'\n');
        text.drain(..line.map_or(text.len(), |at| from + at));
        (text, true)
    }
}

fn ends_in_key(bytes: &[u8], before: bool) -> bool {
    let text = String::from_utf8_lossy(bytes);
    let end = text.rfind("-----END ");
    let rest = &text[end.unwrap_or(0)..];
    let title = |(at, _)| {
        rest[at..]
            .lines()
            .next()
            .is_some_and(|line: &str| line.contains("PRIVATE KEY"))
    };
    rest.match_indices("-----BEGIN ").any(title) || before && end.is_none()
}

/// The start of a text up to the end of a line or a word, since half a secret may not look like one.
pub(super) fn short(text: &str, most: usize) -> Cow<'_, str> {
    if text.len() <= most {
        return Cow::Borrowed(text);
    }
    let start = &text[..text.floor_char_boundary(most)];
    let start = &start[..start.rfind(char::is_whitespace).map_or(0, |at| at + 1)];
    Cow::Owned(format!("{start}…"))
}

/// The part of both that differs, with a few lines around it. What is left out is marked in both in the same way.
pub(super) fn difference(before: &str, after: &str) -> (String, String) {
    let same = before.bytes().zip(after.bytes()).take_while(|(a, b)| a == b).count();
    let mut start = before[..before.floor_char_boundary(same)]
        .rfind('\n')
        .map_or(0, |at| at + 1);
    for _ in 0..AROUND {
        start = before[..start.saturating_sub(1)].rfind('\n').map_or(0, |at| at + 1);
    }
    start = open_key(&before[..start]).unwrap_or(start);
    let ends = before[start..].bytes().rev().zip(after[start..].bytes().rev());
    let same = ends.take_while(|(a, b)| a == b).count();
    let mut end = before.ceil_char_boundary(before.len() - same);
    for _ in 0..=AROUND {
        end = before[end..].find('\n').map_or(before.len(), |at| end + at + 1);
    }
    let left = before.len() - end;
    let part = |text: &str| {
        let first = if start > 0 { "…\n" } else { "" };
        let last = if left > 0 { "…" } else { "" };
        format!("{first}{}{last}", &text[start..text.len() - left])
    };
    (part(before), part(after))
}

/// For text whose front was cut off by somebody else: half a line or half a key would pass unmasked.
pub(super) fn masked_end(text: &str, cut: bool) -> String {
    if !cut {
        return masked_settings(text);
    }
    let whole = text.split_once('\n').map_or("", |(_, rest)| rest);
    let key_end = whole
        .find("-----END ")
        .filter(|&end| whole.find("-----BEGIN ").is_none_or(|begin| begin > end));
    let from = key_end.map_or(0, |end| whole[end..].find('\n').map_or(whole.len(), |n| end + n + 1));
    masked_settings(&whole[from..])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn in_pieces(text: &str, size: usize) -> String {
        let mut masker = Masker::default();
        let bytes: Vec<char> = text.chars().collect();
        let sure: String = bytes
            .chunks(size)
            .map(|piece| masker.push(&piece.iter().collect::<String>()))
            .collect();
        sure + &masker.rest()
    }

    #[test]
    fn a_secret_that_comes_in_pieces_is_masked_like_a_whole_one() {
        let text =
            "a\napp --password hunter2 x\n-----BEGIN PRIVATE KEY-----\nAAAA\nBBBB\n-----END PRIVATE KEY-----\nlast";
        let whole = masked(text);
        assert!(!whole.contains("hunter2") && !whole.contains("AAAA") && whole.ends_with("last"));
        for size in 1..40 {
            assert_eq!(in_pieces(text, size), whole, "{size}");
        }
    }

    #[test]
    fn a_line_or_a_key_without_end_takes_no_memory_and_lets_nothing_out() {
        let mut masker = Masker::default();
        masker.push("-----BEGIN PRIVATE KEY-----\n");
        for _ in 0..100 {
            assert_eq!(masker.push(&"QUJD\n".repeat(1000)), "");
            assert!(masker.open.len() <= OPEN_BYTES);
        }
        assert!(!masker.rest().contains("QUJD"));

        let mut masker = Masker::default();
        let line = masker.push(&format!("{}password=hun", "x".repeat(OPEN_BYTES)));
        assert!(line.ends_with('…'));
        assert_eq!(masker.push("ter2"), "");
        assert_eq!(masker.push("ter2\nnext\n"), "\nnext\n");
    }

    #[test]
    fn a_text_without_its_front_does_not_begin_with_half_a_secret() {
        assert_eq!(masked_end("ter2\nnext", true), "next");
        assert_eq!(masked_end("AA\nBB\n-----END PRIVATE KEY-----\nnext", true), "next");
        assert_eq!(masked_end("one\nnext", false), "one\nnext");
    }

    #[test]
    fn the_end_of_a_long_output_is_what_stays_and_a_key_that_lost_its_front_is_still_one() {
        let mut tail = Tail::default();
        for n in 0..50_000 {
            tail.push(format!("line {n}\n").as_bytes());
        }
        assert!(tail.bytes.len() <= 2 * TAIL_BYTES);
        let (text, cut) = tail.text(100);
        assert!(cut && text.len() <= 100 && text.starts_with("line ") && text.ends_with("line 49999\n"));

        let body = "QUJDabc1\n".repeat(40_000);
        let mut tail = Tail::default();
        tail.push(b"before\n-----BEGIN OPENSSH PRIVATE KEY-----\n");
        for piece in body.as_bytes().chunks(9 * 1000) {
            tail.push(piece);
            assert!(!tail.text(1 << 20).0.contains("QUJD"));
        }
        tail.push(b"-----END OPENSSH PRIVATE KEY-----\nlast\n");
        let (text, _) = tail.text(1 << 20);
        assert!(!text.contains("QUJD") && text.ends_with("last\n"), "{text}");
        tail.push("more\n".repeat(60_000).as_bytes());
        assert!(!tail.in_key && tail.text(100).0.starts_with("more"));
    }

    #[test]
    fn a_text_is_cut_where_no_half_of_a_secret_is_left() {
        assert_eq!(short("one two", 7), "one two");
        assert_eq!(short("one ghp_0123456789", 12), "one …");
        assert_eq!(short("one\n\u{20ac}\u{20ac} x", 5), "one\n…");
    }

    #[test]
    fn only_what_differs_is_kept_with_a_little_around_it() {
        let lines = |n: std::ops::Range<usize>| n.map(|n| format!("line {n}\n")).collect::<String>();
        let before = lines(0..1000);
        let after = before.replace("line 500\n", "l\u{ed}ne 500\nand one\n");
        let (old, new) = difference(&before, &after);
        assert_eq!(old, format!("…\n{}…", lines(497..504)));
        assert_eq!(
            new,
            format!("…\n{}l\u{ed}ne 500\nand one\n{}…", lines(497..500), lines(501..504))
        );
        for (a, b) in [
            ("", "x"),
            ("a", "a\n"),
            ("aa", "aaa"),
            ("x\ny", "y"),
            ("\u{e9}", "\u{e8}"),
        ] {
            assert_eq!(difference(a, b), (a.to_owned(), b.to_owned()), "short ones stay whole");
        }
        let key = format!("a\n-----BEGIN PRIVATE KEY-----\n{}", "QUJDabc1\n".repeat(50));
        let (old, new) = difference(&format!("{key}x\n"), &format!("{key}y\n"));
        assert!(
            old.contains("BEGIN") && new.contains("BEGIN"),
            "or nobody could tell that it is a key: {old}"
        );
    }
}
