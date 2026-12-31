use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, PoisonError};

use super::super::agent::message::plain;

const FIRST: usize = 64 << 10;
const LAST: usize = 64 << 10;

/// What the command wrote, both of its outputs in one, safe to draw.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Shown {
    pub first: String,
    /// Left out between the two parts; none of both when `first` is all there is.
    pub skipped_lines: u64,
    pub skipped_bytes: u64,
    pub last: String,
}

#[derive(Default)]
struct Kept {
    first: Vec<u8>,
    last: VecDeque<u8>,
    bytes: u64,
    lines: u64,
}

#[derive(Default)]
pub(super) struct Output {
    kept: Mutex<Kept>,
    pub closed: AtomicBool,
}

fn lines(bytes: &[u8]) -> u64 {
    bytes.iter().filter(|&&b| b == b'\n').count() as u64
}

fn text(bytes: &[u8]) -> String {
    plain(&String::from_utf8_lossy(bytes))
}

impl Output {
    pub fn clear(&self) {
        *self.kept.lock().unwrap_or_else(PoisonError::into_inner) = Kept::default();
        self.closed.store(false, Ordering::Relaxed);
    }

    pub fn push(&self, bytes: &[u8]) {
        let mut kept = self.kept.lock().unwrap_or_else(PoisonError::into_inner);
        kept.bytes += bytes.len() as u64;
        kept.lines += lines(bytes);
        let (first, rest) = bytes.split_at(bytes.len().min(FIRST - kept.first.len()));
        kept.first.extend(first);
        let rest = &rest[rest.len().saturating_sub(LAST)..];
        let over = (kept.last.len() + rest.len()).saturating_sub(LAST);
        kept.last.drain(..over);
        kept.last.extend(rest);
    }

    pub fn shown(&self) -> Shown {
        let kept = self.kept.lock().unwrap_or_else(PoisonError::into_inner);
        let last: Vec<u8> = kept.last.iter().copied().collect();
        if kept.bytes == (kept.first.len() + last.len()) as u64 {
            return Shown {
                first: text(&[&kept.first[..], &last].concat()),
                ..Shown::default()
            };
        }
        // whole lines only, so that neither a letter nor a colour code is cut in two
        let end = kept.first.iter().rposition(|&b| b == b'\n').map_or(FIRST, |at| at + 1);
        let from = last.iter().position(|&b| b == b'\n').map_or(0, |at| at + 1);
        let (first, last) = (&kept.first[..end], &last[from..]);
        Shown {
            first: text(first),
            skipped_lines: kept.lines - lines(first) - lines(last),
            skipped_bytes: kept.bytes - (first.len() + last.len()) as u64,
            last: text(last),
        }
    }
}
