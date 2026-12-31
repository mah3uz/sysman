use std::borrow::Cow;

use jiff::tz::TimeZone;

use super::Format;
use super::parse::{Joins, Parsed, detect, finish_block, read_any};
use super::read::{LINE_CAP, Line};
use super::stamp::{Stamp, complete};
use crate::redact;

const HELD_LINES: usize = 2_000;
const HELD_BYTES: usize = 1 << 20;
const KEY_LINES: usize = 500;
const KEY_END: &str = "-----END ";
const HIDDEN: &str = "***";

/// How an entry's time is known. All but the first two are estimates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Clock {
    Stated,
    Local,
    Completed,
    Uptime,
    Nearest,
    LastWrite,
}

impl Clock {
    pub fn is_estimate(self) -> bool {
        !matches!(self, Clock::Stated | Clock::Local)
    }

    pub fn key(self) -> &'static str {
        match self {
            Clock::Stated => "stated",
            Clock::Local => "local",
            Clock::Completed => "completed",
            Clock::Uptime => "uptime",
            Clock::Nearest => "nearest",
            Clock::LastWrite => "last-write",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Record {
    pub at: u64,
    pub t_us: u64,
    pub clock: Clock,
    pub level: Option<u8>,
    pub program: Option<String>,
    pub pid: Option<u32>,
    pub message: String,
    pub fields: Vec<(String, String)>,
    pub cut: bool,
}

struct Group {
    parsed: Parsed,
    at: u64,
    first: usize,
    cut: bool,
}

pub struct Records {
    format: Option<Format>,
    hint: Option<Format>,
    tz: TimeZone,
    /// The file has times, so a line without one is held until the line before it is known.
    timed: bool,
    modified_us: u64,
    older_us: u64,
    newer_us: Option<u64>,
    anchor: Option<(u64, u64)>,
    newest_anchor: Option<(u64, u64)>,
    held: Vec<Line>,
    open: Vec<Line>,
    in_key: bool,
}

impl Records {
    pub fn new(hint: Option<Format>, modified_us: u64, tz: TimeZone) -> Records {
        Records {
            format: None,
            hint,
            tz,
            timed: false,
            modified_us,
            older_us: modified_us,
            newer_us: None,
            anchor: None,
            newest_anchor: None,
            held: Vec::new(),
            open: Vec::new(),
            in_key: false,
        }
    }

    pub fn format(&self) -> Option<Format> {
        self.format
    }

    pub fn learn(&mut self, sample: &[Line]) {
        if sample.is_empty() {
            return;
        }
        let texts = || sample.iter().map(|l| l.text.as_str());
        let format = detect(texts(), self.hint, &self.tz);
        self.timed = texts().any(|t| read_any(format, t, &self.tz).is_some_and(|p| p.stamp.is_some()));
        self.format = Some(format);
    }

    /// The first record is held back until the lines before it show where it starts.
    pub fn back(&mut self, mut lines: Vec<Line>, start: bool) -> Vec<Record> {
        lines.append(&mut self.held);
        if self.format.is_none() {
            self.learn(&lines);
        }
        let mut groups = self.group(&lines);
        let in_key = maybe_in_key(&groups);
        hide_keys(&mut groups, false);
        self.timed |= groups.iter().any(|g| g.parsed.stamp.is_some());
        let mut held = 0;
        if !start && !groups.is_empty() {
            let known = groups.iter().position(|g| g.parsed.stamp.is_some());
            let hold = match known {
                Some(n) => n + 1,
                None if self.timed => groups.len(),
                None => 1,
            };
            let hold = hold.max(in_key);
            let from = groups.get(hold).map_or(lines.len(), |g| g.first);
            let bytes: usize = lines[..from].iter().map(|l| l.text.len()).sum();
            if from <= HELD_LINES && bytes <= HELD_BYTES {
                held = hold;
                self.held = lines.drain(..from).collect();
            }
        }
        // the last time held is that of the lines after it that have none; those before it are placed when they are given
        let timed = groups[..held].iter().rposition(|g| g.parsed.stamp.is_some());
        let from = timed.unwrap_or(held.saturating_sub(1));
        self.place_back(groups.split_off(from)).split_off(held - from)
    }

    /// The last record is kept back until the next one, or a call without lines, shows that it is whole.
    pub fn forward(&mut self, lines: Vec<Line>, now_us: u64) -> Vec<Record> {
        let quiet = lines.is_empty();
        let mut all = std::mem::take(&mut self.open);
        all.extend(lines);
        if self.format.is_none() {
            self.learn(&all);
        }
        let mut groups = self.group(&all);
        if !quiet
            && let Some(last) = groups.last()
            && all.len() - last.first <= HELD_LINES
        {
            let first = last.first;
            groups.pop();
            self.open = all.drain(first..).collect();
        }
        self.place_forward(groups, now_us)
    }

    pub fn restart(&mut self) -> Vec<Record> {
        let now = self.newer_us.unwrap_or(self.modified_us);
        let rest = self.forward(Vec::new(), now);
        self.format = None;
        self.anchor = None;
        self.newest_anchor = None;
        rest
    }

    fn group(&self, lines: &[Line]) -> Vec<Group> {
        let format = self.format.unwrap_or(Format::Plain);
        let mut out: Vec<Group> = Vec::new();
        for (i, line) in lines.iter().enumerate() {
            let text = line.text.as_str();
            if text.trim().is_empty() {
                continue;
            }
            let parsed = read_any(format, text, &self.tz).or_else(|| {
                // cut in the middle, JSON is not JSON any more, but it is still an entry
                let is_own = format == Format::Plain && !text.starts_with([' ', '\t']);
                let is_cut_json = format == Format::Json && line.cut && text.starts_with('{');
                (is_own || is_cut_json).then(|| Parsed::plain(text))
            });
            let Some(last) = out.last_mut() else {
                out.push(Group {
                    parsed: parsed.unwrap_or_else(|| Parsed::plain(text)),
                    at: line.at,
                    first: i,
                    cut: line.cut,
                });
                continue;
            };
            let joins = match &parsed {
                None => true,
                Some(p) => match p.joins {
                    Joins::Before => true,
                    Joins::BeforeIfNew => {
                        last.parsed.message.starts_with("# Time: ") && !last.parsed.message.contains('\n')
                    }
                    Joins::Serial(_) => p.joins == last.parsed.joins,
                    Joins::No | Joins::Next => last.parsed.joins == Joins::Next,
                },
            };
            match parsed {
                Some(p) if !joins => out.push(Group {
                    parsed: p,
                    at: line.at,
                    first: i,
                    cut: line.cut,
                }),
                parsed => last.add(parsed, line),
            }
        }
        out
    }

    fn finish(&self, mut g: Group, t_us: u64, clock: Clock) -> Record {
        let p = &mut g.parsed;
        let show = |text: &str| hide_query_secrets(&redact::line(text)).into_owned();
        Record {
            at: g.at,
            t_us,
            clock,
            level: p.level,
            program: p.program.take(),
            pid: p.pid,
            message: show(&p.message),
            fields: std::mem::take(&mut p.fields)
                .into_iter()
                .map(|(k, v)| (k.clone(), show_field(&k, &v)))
                .collect(),
            cut: g.cut,
        }
    }

    fn place_back(&mut self, mut groups: Vec<Group>) -> Vec<Record> {
        let mut times: Vec<Option<(u64, Clock)>> = Vec::with_capacity(groups.len());
        for g in groups.iter_mut().rev() {
            finish_if_block(g);
            let time = g.parsed.stamp.and_then(|s| match s {
                Stamp::Uptime(up) => {
                    let t = match self.anchor {
                        Some((at, us)) if up <= at => us.saturating_sub(at - up),
                        _ => {
                            self.anchor = Some((up, self.older_us));
                            self.newest_anchor = self.newest_anchor.or(self.anchor);
                            self.older_us
                        }
                    };
                    Some((t, Clock::Uptime))
                }
                s => self.known(s, self.older_us),
            });
            if let Some((us, _)) = time {
                self.older_us = us;
                self.newer_us = self.newer_us.or(time.map(|t| t.0));
            }
            times.push(time);
        }
        times.reverse();
        let next = times.iter().flatten().next().map(|t| t.0);
        let first = match (next, self.timed) {
            (Some(us), _) => (us, Clock::Nearest),
            (None, true) => (self.older_us, Clock::Nearest),
            (None, false) => (self.modified_us, Clock::LastWrite),
        };
        self.fill(groups, times, first)
    }

    fn place_forward(&mut self, mut groups: Vec<Group>, now_us: u64) -> Vec<Record> {
        self.in_key = hide_keys(&mut groups, self.in_key);
        let last = groups.iter().rev().find_map(|g| match g.parsed.stamp {
            Some(Stamp::Uptime(up)) => Some(up),
            _ => None,
        });
        let mut times = Vec::with_capacity(groups.len());
        let first = match self.newer_us {
            Some(us) => (us, Clock::Nearest),
            None => (now_us, Clock::LastWrite),
        };
        for g in &mut groups {
            finish_if_block(g);
            let time = g.parsed.stamp.and_then(|s| match s {
                Stamp::Uptime(up) => {
                    let (at, us) = match self.newest_anchor {
                        Some((at, us)) if up >= at => (at, us),
                        _ => {
                            let last = last.filter(|l| *l >= up).unwrap_or(up);
                            *self.newest_anchor.insert((up, now_us.saturating_sub(last - up)))
                        }
                    };
                    Some((us + (up - at), Clock::Uptime))
                }
                s => self.known(s, now_us),
            });
            self.newer_us = time.map(|t| t.0).or(self.newer_us);
            times.push(time);
        }
        self.fill(groups, times, first)
    }

    fn known(&self, stamp: Stamp, reference: u64) -> Option<(u64, Clock)> {
        let clock = match stamp {
            Stamp::At { zoned: true, .. } => Clock::Stated,
            Stamp::At { .. } => Clock::Local,
            _ => Clock::Completed,
        };
        Some((complete(stamp, reference, &self.tz)?, clock))
    }

    fn fill(&self, groups: Vec<Group>, times: Vec<Option<(u64, Clock)>>, first: (u64, Clock)) -> Vec<Record> {
        let mut before = first;
        let mut out = Vec::with_capacity(groups.len());
        for (g, time) in groups.into_iter().zip(times) {
            let (us, clock) = time.unwrap_or(before);
            if time.is_some() {
                before = (us, Clock::Nearest);
            }
            out.push(self.finish(g, us, clock));
        }
        out
    }
}

impl Group {
    fn add(&mut self, parsed: Option<Parsed>, line: &Line) {
        let p = &mut self.parsed;
        let whole = parsed
            .as_ref()
            .is_some_and(|n| p.joins == Joins::Next && n.joins != Joins::Before);
        let text = match &parsed {
            Some(n) if n.joins != Joins::BeforeIfNew => n.message.as_str(),
            _ => line.text.as_str(),
        };
        if p.message.len() + text.len() < LINE_CAP {
            if !whole {
                p.message.push('\n');
            }
            p.message.push_str(text);
        } else {
            self.cut = true;
        }
        self.cut |= line.cut;
        let Some(next) = parsed else { return };
        if whole {
            p.joins = next.joins;
        }
        p.level = p.level.or(next.level);
        p.pid = p.pid.or(next.pid);
        p.program = p.program.take().or(next.program);
        for (k, v) in next.fields {
            if !p.fields.iter().any(|(have, _)| *have == k) {
                p.fields.push((k, v));
            }
        }
    }
}

/// Whether a private key that began in an earlier entry ends in this one, and whether one begins that does not end.
fn key_marks(text: &str) -> (bool, bool) {
    let Some(first) = text.find(KEY_END) else {
        return (false, redact::begins_key(text));
    };
    let is_key = redact::begins_key(&text[first..].replacen(KEY_END, "-----BEGIN ", 1));
    let last = text.rfind(KEY_END).unwrap_or(first);
    (
        is_key && !redact::begins_key(&text[..first]),
        redact::begins_key(&text[last..]),
    )
}

fn is_key_text(text: &str) -> bool {
    const HEADS: &[&str] = &[
        "Proc-Type: ",
        "DEK-Info: ",
        "Version: ",
        "Comment: ",
        "Hash: ",
        "Charset: ",
    ];
    let encoded = |b: u8| b.is_ascii_alphanumeric() || b"+/=".contains(&b);
    text.lines()
        .map(str::trim)
        .all(|l| l.bytes().all(encoded) || HEADS.iter().any(|h| l.starts_with(h)))
}

fn key_run<'a>(groups: impl Iterator<Item = &'a Group>) -> usize {
    groups
        .take(KEY_LINES)
        .take_while(|g| is_key_text(&g.parsed.message))
        .count()
}

/// How many of the first entries are lines of a private key if one begins before them.
fn maybe_in_key(groups: &[Group]) -> usize {
    let marks = groups.iter().take(KEY_LINES).map(|g| key_marks(&g.parsed.message));
    match marks.enumerate().find(|(_, (ends, begins))| *ends || *begins) {
        Some((at, (true, _))) => at + 1,
        _ => key_run(groups.iter()),
    }
}

/// Where one end of a key is missing only what looks like one is hidden, or a message about a key would hide the log.
fn hide_keys(groups: &mut [Group], mut inside: bool) -> bool {
    let hide = |groups: &mut [Group]| groups.iter_mut().for_each(|g| g.parsed.message = HIDDEN.into());
    let mut from = 0;
    for at in 0..groups.len() {
        let (ends, begins) = key_marks(&groups[at].parsed.message);
        if !ends && !begins {
            continue;
        }
        let (before, rest) = groups.split_at_mut(at);
        let lines = &mut before[from..];
        let whole = inside && ends && lines.len() < KEY_LINES;
        if whole {
            hide(lines);
        } else {
            let first = if inside { key_run(lines.iter()) } else { 0 };
            let last = if ends { key_run(lines.iter().rev()) } else { 0 };
            hide(&mut lines[..first]);
            let last = lines.len() - last;
            hide(&mut lines[last..]);
        }
        let message = &mut rest[0].parsed.message;
        let end = message.find(KEY_END).filter(|_| ends).unwrap_or(0);
        if end > 0 && (whole || is_key_text(&message[..end])) {
            message.replace_range(..end, HIDDEN);
        }
        (inside, from) = (begins, at + 1);
    }
    let rest = &mut groups[from..];
    if inside {
        let run = key_run(rest.iter());
        hide(&mut rest[..run]);
        inside = run == rest.len();
    }
    inside
}

fn finish_if_block(g: &mut Group) {
    let m = &g.parsed.message;
    if ["Start-Date: ", "Log started: ", "# Time: ", "# User@Host:"]
        .iter()
        .any(|s| m.starts_with(s))
    {
        finish_block(&mut g.parsed);
    }
}

fn show_field(name: &str, value: &str) -> String {
    const NO_SECRETS: &[&str] = &[
        "CLIENT", "METHOD", "STATUS", "BYTES", "THREAD", "HOST", "STREAM", "MODULE", "TYPE",
    ];
    if NO_SECRETS.contains(&name) {
        return value.to_string();
    }
    // a field such as `{"password": "x"}` has its name apart from its value
    let named = format!("{name}={value}");
    let shown = redact::line(&named);
    let shown = shown
        .strip_prefix(name)
        .and_then(|s| s.strip_prefix('='))
        .unwrap_or(&shown);
    hide_query_secrets(shown).into_owned()
}

/// Values in a URL's query that let whoever reads them in, but have names too common to hide elsewhere.
fn hide_query_secrets(text: &str) -> Cow<'_, str> {
    const NAMES: &[&str] = &[
        "code",
        "session",
        "sessionid",
        "session_id",
        "sid",
        "auth",
        "ticket",
        "jwt",
        "otp",
        "state",
        "hash",
        "invite",
        "phpsessid",
        "jsessionid",
    ];
    let Some(from) = text.find('?') else {
        return Cow::Borrowed(text);
    };
    let mut out = String::with_capacity(text.len());
    out.push_str(&text[..from]);
    let mut rest = &text[from..];
    let mut in_query = false;
    while let Some(c) = rest.chars().next() {
        in_query = c == '?' || (in_query && !c.is_whitespace() && c != '"');
        let len = c.len_utf8();
        out.push(c);
        rest = &rest[len..];
        if in_query
            && matches!(c, '?' | '&')
            && let Some(eq) = rest.find(|c: char| !c.is_ascii_alphanumeric() && c != '_')
            && rest[eq..].starts_with('=')
            && NAMES.iter().any(|n| n.eq_ignore_ascii_case(&rest[..eq]))
        {
            let end = rest
                .find(|c: char| c.is_whitespace() || matches!(c, '&' | '"' | '#'))
                .unwrap_or(rest.len());
            if end > eq + 1 {
                out.push_str(&rest[..=eq]);
                out.push_str("***");
                rest = &rest[end..];
            }
        }
    }
    Cow::Owned(out)
}

#[cfg(test)]
mod tests;
