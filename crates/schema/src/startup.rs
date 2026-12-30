use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::open_files::raw_path;

pub const TEXT_LIMIT: usize = 2000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Unit,
    Timer,
    DropIn,
    Cron,
    Autostart,
    SshKey,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Item {
    pub kind: Kind,
    /// Of an SSH key its comment, or its fingerprint when it has none.
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schedule: Option<String>,
    /// The command with passwords removed, empty when it could not be read. Of an SSH key its type and fingerprint.
    pub runs: String,
    pub user: String,
    pub uid: u32,
    #[serde(with = "raw_path")]
    pub path: PathBuf,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub changed: Option<u64>,
    pub enabled: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Unreadable {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uid: Option<u32>,
    pub what: String,
    pub why: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Answer {
    pub items: Vec<Item>,
    /// How many there were, when `items` was cut.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total: Option<u64>,
    /// Why home folders were not looked into. Without them only crontabs are known, never "nothing found".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub homes_error: Option<String>,
    pub unreadable: Vec<Unreadable>,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub more_unreadable: u64,
}

fn is_zero(n: &u64) -> bool {
    *n == 0
}

pub fn clean(text: &str) -> String {
    text.chars()
        .take(TEXT_LIMIT)
        .map(|c| match c {
            '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' => ' ',
            c if c.is_control() => ' ',
            c => c,
        })
        .collect()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Key {
    pub kind: String,
    pub fingerprint: String,
    pub comment: String,
    pub options: String,
}

impl Key {
    /// Reads one line of `authorized_keys`.
    pub fn parse(line: &str) -> Option<Self> {
        let mut quoted = false;
        let mut escaped = false;
        let mut words = Vec::new();
        let mut start = 0;
        for (i, c) in line.char_indices().chain([(line.len(), ' ')]) {
            if c == '"' && !escaped {
                quoted = !quoted;
            }
            escaped = c == '\\' && !escaped;
            if (c == ' ' || c == '\t') && !quoted {
                if i > start {
                    words.push((start, &line[start..i]));
                }
                start = i + 1;
            }
        }
        let at = words.iter().take(2).position(|(_, w)| key_type(w))?;
        let (offset, kind) = words[at];
        let blob = decode(words.get(at + 1)?.1)?;
        if !whole(&blob, kind) {
            return None;
        }
        let comment = words.get(at + 2).map_or("", |(i, _)| &line[*i..]);
        Some(Self {
            kind: clean(kind),
            fingerprint: format!("SHA256:{}", encode(&Sha256::digest(&blob))),
            comment: clean(comment),
            options: clean(line[..offset].trim()),
        })
    }
}

fn key_type(word: &str) -> bool {
    ["ssh-", "ecdsa-sha2-", "sk-ssh-", "sk-ecdsa-", "rsa-sha2-"]
        .iter()
        .any(|p| word.starts_with(p))
}

/// A key broken by a space would otherwise pass, and the rest of it be taken for the comment.
fn whole(blob: &[u8], kind: &str) -> bool {
    let mut rest = blob;
    let mut fields = 0;
    while let Some((length, tail)) = rest.split_first_chunk::<4>() {
        let Some((field, tail)) = tail.split_at_checked(u32::from_be_bytes(*length) as usize) else {
            return false;
        };
        if fields == 0 && field != kind.as_bytes() {
            return false;
        }
        fields += 1;
        rest = tail;
    }
    fields > 1 && rest.is_empty()
}

const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

fn decode(text: &str) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let (mut bits, mut n) = (0u32, 0);
    for c in text.trim_end_matches('=').bytes() {
        bits = bits << 6 | ALPHABET.iter().position(|a| *a == c)? as u32;
        n += 6;
        if n >= 8 {
            n -= 8;
            out.push((bits >> n) as u8);
        }
    }
    Some(out)
}

fn encode(bytes: &[u8]) -> String {
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let bits = chunk
            .iter()
            .enumerate()
            .fold(0u32, |all, (i, b)| all | u32::from(*b) << (16 - 8 * i));
        for i in 0..=chunk.len() {
            out.push(ALPHABET[(bits >> (18 - 6 * i)) as usize & 63] as char);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(fields: &[&[u8]]) -> String {
        let blob: Vec<u8> = fields
            .iter()
            .flat_map(|f| [&(f.len() as u32).to_be_bytes(), *f].concat())
            .collect();
        format!("ssh-ed25519 {}", encode(&blob))
    }

    #[test]
    fn a_key_broken_in_the_middle_is_no_key_so_its_rest_is_not_shown_as_a_comment() {
        let good = line(&[b"ssh-ed25519", &[7; 32]]);
        let key = Key::parse(&format!("{good} ana@desk")).unwrap();
        assert_eq!((key.kind.as_str(), key.comment.as_str()), ("ssh-ed25519", "ana@desk"));
        for at in 13..good.len() {
            let (head, tail) = good.split_at(at);
            assert_eq!(Key::parse(&format!("{head} {tail}")), None, "broken at {at}");
        }
        assert_eq!(
            Key::parse(&line(&[b"ssh-ed25519"])),
            None,
            "a type alone holds no key"
        );
        assert_eq!(Key::parse(&line(&[b"ssh-rsa", &[7; 32]])), None, "the wrong type");
    }
}
