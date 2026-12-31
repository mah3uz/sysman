use std::collections::VecDeque;

use crate::data::agent::message::masked;

const OPEN_BYTES: usize = 16 * 1024;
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

/// The end of a long text, in whole lines.
#[derive(Debug, Default)]
pub(super) struct Tail {
    lines: VecDeque<String>,
    bytes: usize,
    pub cut: bool,
}

impl Tail {
    pub fn push(&mut self, text: &str, most: usize) {
        for line in text.split_inclusive('\n') {
            self.bytes += line.len();
            self.lines.push_back(line.to_owned());
        }
        while self.bytes > most
            && let Some(line) = self.lines.pop_front()
        {
            self.bytes -= line.len();
            self.cut = true;
        }
    }

    pub fn text(&self) -> String {
        self.lines.iter().map(String::as_str).collect()
    }
}

/// For text whose front was cut off by somebody else: half a line or half a key would pass unmasked.
pub(super) fn masked_end(text: &str, cut: bool) -> String {
    if !cut {
        return masked(text);
    }
    let whole = text.split_once('\n').map_or("", |(_, rest)| rest);
    let key_end = whole
        .find("-----END ")
        .filter(|&end| whole.find("-----BEGIN ").is_none_or(|begin| begin > end));
    let from = key_end.map_or(0, |end| whole[end..].find('\n').map_or(whole.len(), |n| end + n + 1));
    masked(&whole[from..])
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
    fn the_end_of_a_long_output_is_what_stays() {
        let mut tail = Tail::default();
        for n in 0..1000 {
            tail.push(&format!("line {n}\n"), 100);
        }
        assert!(tail.cut && tail.text().len() <= 100 && tail.text().ends_with("line 999\n"));
    }
}
