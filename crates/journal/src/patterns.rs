//! Groups log lines that say the same thing about different numbers, addresses, paths and names.
//!
//! A line is masked in one pass, then compared with the templates that share its source, `MESSAGE_ID`, word count and
//! first word. Ordinary words must agree, so "connection refused" and "connection reset" stay two templates, and so do
//! "Failed to start" lines of two units: each is acted on separately. A `MESSAGE_ID` keeps lines apart from other ids
//! but does not join its own, as one id covers every unit's failure. Only when [`POOL_MIN`] templates differ in the
//! same single word is that word taken as variable, for the lines that come after.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::hash::{DefaultHasher, Hash, Hasher};

pub const MAX_TEMPLATES: usize = 5_000;
/// How many templates may differ in one word before further values of that word share a template.
pub const POOL_MIN: usize = 32;
const MAX_LEAF: usize = 256;
// Routine lines stop here, so that a chatty week leaves room for the warnings after it.
const MAX_ROUTINE_TEMPLATES: usize = 4_000;
const MAX_ROUTINE_LEAF: usize = 192;
const MAX_SEEN: usize = 4 * MAX_TEMPLATES;
const MAX_LINE: usize = 768;
const MAX_TOKENS: usize = 64;
const MAX_EXAMPLE: usize = 256;
const MAX_SOURCE: usize = 128;
const PATH_PARTS: usize = 3;
const MODULE_LIST_MIN: usize = 16;
const WARNING: usize = 4;
const RISE_FACTOR: u128 = 3;
const RISE_MIN: u64 = 10;

// Marks inside a masked line. Control characters of the message never reach it, so a log cannot forge one.
const NUMBER: char = '\u{1}';
const ADDRESS: char = '\u{2}';
const PATH: char = '\u{3}';
const QUOTED: char = '\u{4}';
const NAME: char = '\u{5}';
const FRAME: char = '\u{6}';
const MORE: char = '\u{7}';

const QUOTES: &[u8; 3] = b"\"'`";
/// Below these every name is a user's or a program's own.
const PRIVATE_ROOTS: &[&str] = &["/home/", "/tmp/"];
const DATE_WORDS: &[&str] = &[
    "Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun", "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep",
    "Oct", "Nov", "Dec",
];
const SIGN_IN_METHODS: &[&str] = &["password", "publickey", "none", "keyboard-interactive/pam"];

/// Stable for the life of its [`Patterns`]; not comparable between two of them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TemplateId(u32);

impl TemplateId {
    /// Lines that arrived after the limits were reached and fit no template.
    pub const EVERYTHING_ELSE: TemplateId = TemplateId(u32::MAX);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Part<'a> {
    Text(&'a str),
    /// Stands for something that varies between the lines.
    Mark(&'static str),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Fixed,
    /// Varies in its numbers or ids; its words still have to agree.
    Varies,
    Anything,
}

#[derive(Debug, Clone, Copy)]
struct Token {
    end: u16,
    kind: Kind,
}

#[derive(Debug)]
pub struct Template {
    /// Without the numbers of its instance: every `systemd-coredump@…` is one source.
    pub source: Box<str>,
    pub message_id: Option<Box<str>>,
    pub count: u64,
    pub first_us: u64,
    pub last_us: u64,
    /// Entries per syslog priority, 0 to 7.
    pub by_priority: [u32; 8],
    /// The start of the first line added, as it was logged: control characters included.
    pub example: Box<str>,
    text: Box<str>,
    tokens: Box<[Token]>,
    leaf: u64,
}

impl Template {
    fn new(source: &str, message_id: Option<&str>, message: &str, line: &Line, leaf: u64) -> Template {
        Template {
            source: source.into(),
            message_id: message_id.map(Into::into),
            count: 0,
            first_us: u64::MAX,
            last_us: 0,
            by_priority: [0; 8],
            example: clip(message.trim_start(), MAX_EXAMPLE).into(),
            text: line.text.as_str().into(),
            tokens: line.tokens.as_slice().into(),
            leaf,
        }
    }

    fn count_in(&mut self, priority: u8, t_us: u64) {
        self.count += 1;
        self.first_us = self.first_us.min(t_us);
        self.last_us = self.last_us.max(t_us);
        self.by_priority[usize::from(priority.min(7))] += 1;
    }

    /// Entries of priority warning or worse.
    pub fn warnings(&self) -> u64 {
        self.by_priority[..=WARNING].iter().map(|n| u64::from(*n)).sum()
    }

    pub fn parts(&self) -> Vec<Part<'_>> {
        let mut parts = Vec::new();
        for (i, (kind, token)) in tokens(&self.text, &self.tokens).enumerate() {
            if i > 0 {
                parts.push(Part::Text(" "));
            }
            if kind != Kind::Fixed {
                parts.push(Part::Mark("‹…›"));
                continue;
            }
            let mut rest = token;
            while let Some(at) = rest.find(is_mark) {
                if at > 0 {
                    parts.push(Part::Text(&rest[..at]));
                }
                parts.push(Part::Mark(match rest[at..].chars().next() {
                    Some(NUMBER) => "‹#›",
                    Some(ADDRESS) => "‹address›",
                    Some(PATH) => "‹path›",
                    Some(QUOTED) => "‹text›",
                    Some(NAME) => "‹name›",
                    Some(FRAME) => "‹stack frame›",
                    _ => "‹…›",
                }));
                rest = &rest[at + 1..];
            }
            if !rest.is_empty() {
                parts.push(Part::Text(rest));
            }
        }
        parts
    }

    pub fn text(&self) -> String {
        self.parts()
            .into_iter()
            .map(|p| match p {
                Part::Text(t) => t,
                Part::Mark(m) => m,
            })
            .collect()
    }

    fn is_from(&self, source: &str, message_id: Option<&str>) -> bool {
        *self.source == *source && self.message_id.as_deref() == message_id
    }

    /// Whether a line of one could have been a line of the other.
    fn overlaps(&self, other: &Template) -> bool {
        self.is_from(&other.source, other.message_id.as_deref())
            && self.tokens.len() == other.tokens.len()
            && tokens(&self.text, &self.tokens)
                .zip(tokens(&other.text, &other.tokens))
                .all(|((ka, a), (kb, b))| ka == Kind::Anything || kb == Kind::Anything || a == b || same_but_ids(a, b))
    }
}

/// How a line compares with a template of as many tokens.
struct Fit {
    equal: usize,
    /// Whether the template must be generalised to take the line.
    widens: bool,
    /// The only token whose words differ.
    odd: Option<usize>,
}

/// `None` when the words of two or more tokens differ.
fn fit(template: &Template, line: &Line) -> Option<Fit> {
    let mut fit = Fit {
        equal: 0,
        widens: false,
        odd: None,
    };
    let pairs = tokens(&template.text, &template.tokens).zip(tokens(&line.text, &line.tokens));
    for (i, ((kind, a), (_, b))) in pairs.enumerate() {
        if a == b {
            fit.equal += 1;
        } else if kind == Kind::Anything {
        } else if same_but_ids(a, b) {
            fit.widens |= kind == Kind::Fixed;
        } else if fit.odd.replace(i).is_some() {
            return None;
        }
    }
    Some(fit)
}

fn tokens<'a>(text: &'a str, tokens: &'a [Token]) -> impl Iterator<Item = (Kind, &'a str)> {
    let mut start = 0;
    tokens.iter().map(move |t| {
        let token = &text[start..usize::from(t.end)];
        start = usize::from(t.end) + 1;
        (t.kind, token)
    })
}

fn is_mark(c: char) -> bool {
    c < ' '
}

fn same_but_ids(a: &str, b: &str) -> bool {
    (a.contains(is_mark) || b.contains(is_mark)) && words(a).eq(words(b))
}

/// The words of a token that say what it is about: whole words, and the "eth" of `eth0` or "nvme" of `nvme0n1p2`, but
/// nothing of an id such as `x7kq2p`.
fn words(token: &str) -> impl Iterator<Item = &str> {
    token
        .split(|c: char| !(c.is_alphanumeric() || c == NUMBER))
        .filter_map(|run| {
            let mut groups = run.split(NUMBER);
            let first = groups.next().filter(|g| !g.is_empty())?;
            let whole = first.len() == run.len();
            (whole || (first.len() >= 2 && groups.all(|g| g.len() <= 1))).then_some(first)
        })
}

#[derive(Debug)]
pub struct Patterns {
    templates: Vec<Template>,
    everything_else: Template,
    leaves: HashMap<u64, Vec<u32>>,
    /// Masked lines met before, so that a repeated one is not compared with its whole leaf again.
    seen: HashMap<u64, u32>,
    /// Leaves with warnings in "everything else": nothing may be called new against them.
    lost: HashSet<u64>,
    line: Line,
}

impl Default for Patterns {
    fn default() -> Patterns {
        let line = Line::default();
        Patterns {
            templates: Vec::new(),
            everything_else: Template::new("", None, "", &line, 0),
            leaves: HashMap::new(),
            seen: HashMap::new(),
            lost: HashSet::new(),
            line,
        }
    }
}

impl Patterns {
    /// Counts one entry and says which template it belongs to. The same entries in the same order give the same ids.
    pub fn add(
        &mut self,
        source: &str,
        message_id: Option<&str>,
        message: &str,
        priority: u8,
        t_us: u64,
    ) -> TemplateId {
        let source = &*source_family(clip(source, MAX_SOURCE));
        let message_id = message_id.map(|id| clip(id, MAX_SOURCE));
        self.line.mask(message, source == "kernel");
        let id = self.find_or_create(source, message_id, message, usize::from(priority) <= WARNING);
        match self.templates.get_mut(id.0 as usize) {
            Some(t) => t.count_in(priority, t_us),
            None => self.everything_else.count_in(priority, t_us),
        }
        id
    }

    pub fn get(&self, id: TemplateId) -> &Template {
        self.templates.get(id.0 as usize).unwrap_or(&self.everything_else)
    }

    /// In the order they were first added, "everything else" last and only when it holds something.
    pub fn iter(&self) -> impl Iterator<Item = (TemplateId, &Template)> {
        let rest = (self.everything_else.count > 0).then_some((TemplateId::EVERYTHING_ELSE, &self.everything_else));
        self.known().chain(rest)
    }

    fn known(&self) -> impl Iterator<Item = (TemplateId, &Template)> {
        self.templates
            .iter()
            .enumerate()
            .map(|(i, t)| (TemplateId(i as u32), t))
    }

    fn find_or_create(&mut self, source: &str, message_id: Option<&str>, message: &str, warning: bool) -> TemplateId {
        let (max_templates, max_leaf) = if warning {
            (MAX_TEMPLATES, MAX_LEAF)
        } else {
            (MAX_ROUTINE_TEMPLATES, MAX_ROUTINE_LEAF)
        };
        let line = &self.line;
        let whole = hash(&(source, message_id, &line.text));
        if let Some(&i) = self.seen.get(&whole) {
            let t = &self.templates[i as usize];
            let same = *t.text == *line.text
                || (t.tokens.len() == line.tokens.len() && fit(t, line).is_some_and(|f| f.odd.is_none() && !f.widens));
            if same && t.is_from(source, message_id) {
                return TemplateId(i);
            }
        }

        let count = line.tokens.len();
        let first = tokens(&line.text, &line.tokens)
            .next()
            .map(|(_, t)| t)
            .filter(|t| !t.contains(is_mark));
        let key = hash(&(source, message_id, count, first));
        let leaf = self.leaves.entry(key).or_default();

        let mut best: Option<(usize, u32)> = None;
        let mut odd = [0usize; MAX_TOKENS + 1];
        for &i in leaf.iter() {
            let t = &self.templates[i as usize];
            if !t.is_from(source, message_id) || t.tokens.len() != count {
                continue;
            }
            let Some(f) = fit(t, line) else { continue };
            let alike = f.equal * 2 >= count;
            match f.odd {
                Some(at) if alike => odd[at] += 1,
                None if (alike || !f.widens) && best.is_none_or(|(equal, _)| f.equal > equal) => {
                    best = Some((f.equal, i));
                }
                _ => {}
            }
        }

        let i = if let Some((_, i)) = best {
            let t = &mut self.templates[i as usize];
            let pairs = tokens(&line.text, &line.tokens).map(|(_, b)| b);
            let mut start = 0;
            for (token, b) in t.tokens.iter_mut().zip(pairs) {
                if token.kind == Kind::Fixed && t.text[start..usize::from(token.end)] != *b {
                    token.kind = Kind::Varies;
                }
                start = usize::from(token.end) + 1;
            }
            i
        } else if self.templates.len() < max_templates && leaf.len() < max_leaf {
            let i = self.templates.len() as u32;
            let mut t = Template::new(source, message_id, message, line, key);
            if let Some(at) = odd.iter().position(|n| *n >= POOL_MIN) {
                t.tokens[at].kind = Kind::Anything;
            }
            self.templates.push(t);
            leaf.push(i);
            i
        } else {
            if leaf.is_empty() {
                self.leaves.remove(&key);
            }
            if warning && self.lost.len() < MAX_TEMPLATES {
                self.lost.insert(key);
            }
            return TemplateId::EVERYTHING_ELSE;
        };
        if self.seen.len() < MAX_SEEN {
            self.seen.insert(whole, i);
        }
        TemplateId(i)
    }

    /// Whether warnings like this template's may be among "everything else".
    fn may_have_lost(&self, t: &Template) -> bool {
        self.lost.len() >= MAX_TEMPLATES || self.lost.contains(&t.leaf)
    }

    fn overlapping<'a>(&'a self, t: &'a Template) -> impl Iterator<Item = &'a Template> {
        self.leaves
            .get(&t.leaf)
            .into_iter()
            .flatten()
            .map(|i| &self.templates[*i as usize])
            .filter(|b| b.overlaps(t))
    }
}

/// The templates with a warning or worse in `now` that `before` does not have at any priority, in the order they were
/// added. One whose warnings `before` may have counted under "everything else" is left out.
pub fn new_since(now: &Patterns, before: &Patterns) -> Vec<TemplateId> {
    now.known()
        .filter(|(_, t)| t.warnings() > 0 && !before.may_have_lost(t) && before.overlapping(t).next().is_none())
        .map(|(id, _)| id)
        .collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rise {
    pub id: TemplateId,
    /// Warnings and worse in each period.
    pub now: u64,
    pub before: u64,
}

/// The templates known to both whose warnings and worse, at least [`RISE_MIN`], come at least [`RISE_FACTOR`] times as
/// often in `now`. The spans are the lengths of the two periods read, not of the entries found in them.
pub fn more_than_before(now: &Patterns, now_span_us: u64, before: &Patterns, before_span_us: u64) -> Vec<Rise> {
    if now_span_us == 0 || before_span_us == 0 {
        return Vec::new();
    }
    now.known()
        .filter(|(_, t)| t.warnings() >= RISE_MIN && !before.may_have_lost(t))
        .filter_map(|(id, t)| {
            let mut earlier = before.overlapping(t).peekable();
            earlier.peek()?;
            let rise = Rise {
                id,
                now: t.warnings(),
                before: earlier.map(Template::warnings).sum(),
            };
            let now_rate = u128::from(rise.now) * u128::from(before_span_us);
            let before_rate = u128::from(rise.before) * u128::from(now_span_us);
            (now_rate >= RISE_FACTOR * before_rate).then_some(rise)
        })
        .collect()
}

fn hash(value: &impl Hash) -> u64 {
    // Fixed keys: leaves are looked up across two `Patterns`.
    let mut h = DefaultHasher::new();
    value.hash(&mut h);
    h.finish()
}

/// The source with the numbers of its instance masked: "systemd-coredump@18-53273-0", "dbus-:1.3-org.example@0".
fn source_family(source: &str) -> Cow<'_, str> {
    let Some(at) = source
        .find(['@', ':'])
        .filter(|at| source[*at..].contains(|c: char| c.is_ascii_digit()))
    else {
        return source.into();
    };
    let mut family = source[..at].to_owned();
    let mut rest = &source[at..];
    while let Some(digit) = rest.find(|c: char| c.is_ascii_digit()) {
        family.push_str(&rest[..digit]);
        family.push_str("‹#›");
        rest = &rest[number_end(rest, digit)..];
    }
    family.push_str(rest);
    family.into()
}

fn clip(s: &str, max: usize) -> &str {
    let mut end = s.len().min(max);
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

/// A masked line: its tokens with one space between them.
#[derive(Debug, Default)]
struct Line {
    text: String,
    tokens: Vec<Token>,
}

impl Line {
    fn mask(&mut self, message: &str, kernel: bool) {
        self.text.clear();
        self.tokens.clear();
        let message = message.trim_start();
        let first = message.split('\n').next().unwrap_or_default();
        if is_stack_frame(first) {
            self.text.push(FRAME);
            self.close();
            return;
        }
        if let Some(label) = kernel.then(|| oops_dump(first)).flatten() {
            self.text.push_str(label);
            self.close();
            self.text.push(MORE);
            self.close();
            return;
        }
        let head = clip(first, MAX_LINE);
        self.mask_line(head);
        let mut cut = head.len() < first.len();
        // "Traceback (most recent call last):" says nothing; the last line names the error.
        if !cut && first.trim_end().ends_with(':') {
            let last = message[first.len()..]
                .trim_end()
                .rsplit('\n')
                .next()
                .unwrap_or_default();
            let tail = clip(last, MAX_LINE - head.len());
            self.mask_line(tail);
            cut = tail.len() < last.len();
        }
        if cut && self.tokens.len() < MAX_TOKENS {
            self.text.push(MORE);
            self.close();
        }
    }

    fn mask_line(&mut self, s: &str) {
        let b = s.as_bytes();
        let mut i = 0;
        let mut in_url = false;
        let mut path_end = 0;
        let mut path_tail = usize::MAX;
        let mut closers = [0; QUOTES.len()];
        let mut unclosed = [false; QUOTES.len()];
        while i < b.len() {
            if self.tokens.len() == MAX_TOKENS {
                self.text.truncate(self.start());
                self.tokens.pop();
                self.text.truncate(self.start());
                self.text.push(MORE);
                self.close();
                return;
            }
            if i >= path_tail && i < path_end {
                self.text.push(PATH);
                i = path_end;
                continue;
            }
            let prev = if i == 0 { b' ' } else { b[i - 1] };
            let fresh = !is_wordy(prev);
            let next = b.get(i + 1).copied().unwrap_or(b' ');
            match b[i] {
                0x1b => i = skip_escape(b, i),
                c if c <= b' ' || c == 0x7f => {
                    self.close();
                    in_url = false;
                    i += 1;
                }
                c if c.is_ascii_alphanumeric() || (c == b':' && next == b':') => {
                    if let Some((end, mark)) = fresh.then(|| address(b, i)).flatten() {
                        self.text.push(mark);
                        i = end;
                    } else if c.is_ascii_digit() {
                        self.text.push(NUMBER);
                        i = number_end(s, i);
                    } else if c == b':' {
                        self.text.push_str("::");
                        i += 2;
                    } else {
                        i = self.word(s, i);
                    }
                }
                b':' if !fresh && b[i..].starts_with(b"://") => {
                    self.text.push_str("://");
                    in_url = true;
                    i += 3;
                }
                b'-' | b'+' if next.is_ascii_digit() && b" =([,:".contains(&prev) => i += 1,
                b'/' if in_url => {
                    self.text.push('/');
                    in_url = false;
                    path_tail = i + 1;
                    path_end = i + path_len(&b[i..]);
                    i += 1;
                }
                b'/' if fresh && i >= path_end && !b"/.".contains(&prev) && (is_wordy(next) || next == b'.') => {
                    path_end = i + path_len(&b[i..]);
                    let kept = if PRIVATE_ROOTS.iter().any(|r| s[i..].starts_with(r)) {
                        1
                    } else {
                        PATH_PARTS
                    };
                    path_tail = b[i..path_end]
                        .iter()
                        .enumerate()
                        .filter(|(_, c)| **c == b'/')
                        .nth(kept)
                        .map_or(usize::MAX, |(at, _)| i + at + 1);
                    self.text.push('/');
                    i += 1;
                }
                c if QUOTES.contains(&c) => {
                    let q = QUOTES.iter().position(|q| *q == c).unwrap_or_default();
                    self.text.push(c as char);
                    i += 1;
                    if i <= closers[q] || !fresh || unclosed[q] {
                        continue;
                    }
                    let Some(end) = (i..b.len()).find(|j| b[*j] == c && !b.get(j + 1).is_some_and(|n| is_wordy(*n)))
                    else {
                        unclosed[q] = true;
                        continue;
                    };
                    // One past the closing quote, so that zero means none.
                    closers[q] = end + 1;
                    // After "error:" or "msg=" the quotes hold the message itself.
                    let is_value = i < 3 || !b" (".contains(&prev) || b":=".contains(&b[i - 3]);
                    if !is_value && b[i..end].contains(&b' ') {
                        self.text.push(QUOTED);
                        self.text.push(c as char);
                        i = end + 1;
                    }
                }
                c if c.is_ascii() => {
                    self.text.push(c as char);
                    i += 1;
                }
                _ => {
                    let c = s[i..].chars().next().unwrap_or(' ');
                    if c.is_alphanumeric() {
                        i = self.word(s, i);
                    } else {
                        if c.is_whitespace() || c.is_control() {
                            self.close();
                        } else {
                            self.text.push(c);
                        }
                        i += c.len_utf8();
                    }
                }
            }
        }
        self.close();
    }

    /// Masks the word that starts at `from` and returns its end.
    fn word(&mut self, s: &str, from: usize) -> usize {
        let end = word_end(s, from);
        let word = &s[from..end];
        if word.len() >= 8 && word.bytes().all(|c| c.is_ascii_hexdigit()) {
            self.text.push(NUMBER);
            return end;
        }
        let mut in_number = false;
        for c in word.chars() {
            if !c.is_ascii_digit() {
                self.text.push(c);
            } else if !in_number {
                self.text.push(NUMBER);
            }
            in_number = c.is_ascii_digit();
        }
        if in_number { number_tail(s, end) } else { end }
    }

    fn start(&self) -> usize {
        self.tokens.last().map_or(0, |t| usize::from(t.end) + 1)
    }

    fn token(&self, i: usize) -> &str {
        let start = if i == 0 {
            0
        } else {
            usize::from(self.tokens[i - 1].end) + 1
        };
        &self.text[start..usize::from(self.tokens[i].end)]
    }

    /// Ends the token being written, if there is one.
    fn close(&mut self) {
        let start = self.start();
        if self.text.len() <= start {
            return;
        }
        if self.text[start..].chars().eq([NUMBER]) {
            self.join_numbers();
        } else if self.text[start..].starts_with(ADDRESS) {
            self.mask_remote_user();
        } else if self.text[start..].starts_with("user=")
            && self.tokens.last().is_some()
            && self.token(self.tokens.len() - 1).starts_with("rhost=")
        {
            self.text.truncate(start + "user=".len());
            self.text.push(NAME);
        }
        self.tokens.push(Token {
            end: self.text.len() as u16,
            kind: Kind::Fixed,
        });
        self.text.push(' ');
    }

    /// "1min 3.2s", "3.2s" and "Wed Dec 30 19:02:11 2026" are one number each.
    fn join_numbers(&mut self) {
        while let Some(last) = self.tokens.len().checked_sub(1) {
            let token = self.token(last);
            if !token.chars().eq([NUMBER]) && !DATE_WORDS.contains(&token.trim_end_matches(',')) {
                break;
            }
            self.tokens.pop();
            self.text.truncate(self.start());
            self.text.push(NUMBER);
        }
    }

    /// Whether token `i` ends what sshd says before "for <user> from" when it turns a sign-in away. An accepted one keeps
    /// its user, as who got in matters.
    fn is_refusal(&self, i: usize) -> bool {
        self.token(i) == "exceeded"
            || i > 0 && self.token(i - 1) == "Failed" && SIGN_IN_METHODS.contains(&self.token(i))
    }

    /// Called with an address as the open token: masks the user name a stranger tried, which can be anything.
    fn mask_remote_user(&mut self) {
        let mut n = self.tokens.len();
        let from = n > 0 && self.token(n - 1) == "from";
        n -= usize::from(from);
        let named = n >= 2 && self.token(n - 2).eq_ignore_ascii_case("user")
            || n >= 3 && self.token(n - 2) == "for" && self.is_refusal(n - 3);
        if !named {
            return;
        }
        let open = self.text.split_off(self.start());
        self.tokens.truncate(n - 1);
        self.text.truncate(self.start());
        self.text.push(NAME);
        self.close();
        if from {
            self.text.push_str("from");
            self.close();
        }
        self.text.push_str(&open);
    }
}

fn is_wordy(c: u8) -> bool {
    c.is_ascii_alphanumeric() || c == b'_' || c >= 0x80
}

fn word_end(s: &str, from: usize) -> usize {
    s[from..]
        .find(|c: char| !c.is_alphanumeric())
        .map_or(s.len(), |n| from + n)
}

/// The end of the number at `from` with its unit, and of what it is chained to: versions, dates, times, PCI addresses.
fn number_end(s: &str, from: usize) -> usize {
    number_tail(s, word_end(s, from))
}

fn number_tail(s: &str, mut end: usize) -> usize {
    let b = s.as_bytes();
    while let [sep, first, ..] = b[end..] {
        if !b".,:-/+_".contains(&sep) {
            break;
        }
        let part = end + 1;
        let chained = first.is_ascii_digit()
            || sep == b':' && {
                let len = b[part..].iter().take(5).take_while(|c| c.is_ascii_hexdigit()).count();
                let has_digit = b[part..part + len].iter().any(u8::is_ascii_digit);
                let after = &b[part + len..];
                (len == 2 || len == 4)
                    && (has_digit || matches!(after, [b':', d, ..] if d.is_ascii_digit()))
                    && !after.first().is_some_and(|c| is_wordy(*c))
            };
        if !chained {
            break;
        }
        end = word_end(s, part);
    }
    end
}

fn path_len(b: &[u8]) -> usize {
    b.iter()
        .position(|c| *c <= b' ' || *c == 0x7f || b"\"'`,;:()[]<>|".contains(c))
        .unwrap_or(b.len())
}

fn skip_escape(b: &[u8], i: usize) -> usize {
    if b.get(i + 1) != Some(&b'[') {
        return i + 1;
    }
    let params = b[i + 2..].iter().take_while(|c| (0x20..0x40).contains(*c)).count();
    let end = i + 2 + params;
    if b.get(end).is_some_and(|c| (0x40..0x7f).contains(c)) {
        end + 1
    } else {
        end
    }
}

/// An IP address, MAC address or UUID that starts at `i`, and the end of it.
fn address(b: &[u8], i: usize) -> Option<(usize, char)> {
    let ends = |end: usize| !b.get(end).is_some_and(|c| is_wordy(*c));
    let hex = |b: &[u8]| b.iter().all(u8::is_ascii_hexdigit);
    let dashed = |lens: &[usize]| {
        let mut at = i;
        for (n, len) in lens.iter().enumerate() {
            if n > 0 {
                (b.get(at) == Some(&b'-')).then_some(())?;
                at += 1;
            }
            b.get(at..at + len).filter(|g| hex(g))?;
            at += len;
        }
        ends(at).then_some((at, NUMBER))
    };
    if let Some(found) = dashed(&[8, 4, 4, 4, 12]).or_else(|| dashed(&[2; 6])) {
        return Some(found);
    }
    if let Some(end) = ipv4_end(b, i).filter(|e| ends(*e)) {
        return Some((end, ADDRESS));
    }

    let mut end = i + b[i..]
        .iter()
        .take(64)
        .take_while(|c| c.is_ascii_hexdigit() || **c == b':')
        .count();
    if b[i..end].ends_with(b":") && !b[i..end].ends_with(b"::") {
        end -= 1;
    }
    let text = &b[i..end];
    if !ends(end) || !text.contains(&b':') {
        return None;
    }
    let (mut groups, mut pairs, mut empty) = (0, true, 0);
    for g in text.split(|c| *c == b':') {
        if g.len() > 4 {
            return None;
        }
        groups += 1;
        pairs &= g.len() == 2;
        empty += usize::from(g.is_empty());
    }
    if groups >= 6 && pairs {
        return Some((end, NUMBER));
    }
    let shortened = text.windows(2).any(|w| w == b"::") && groups <= 9;
    let is_v6 = (groups == 8 && empty == 0 || shortened) && text.iter().any(u8::is_ascii_hexdigit);
    if !is_v6 || !(text.iter().any(u8::is_ascii_digit) || b.get(end) == Some(&b'.')) {
        return None;
    }
    let last = i + text.iter().rposition(|c| *c == b':').map_or(0, |n| n + 1);
    end = ipv4_end(b, last).unwrap_or(end);
    if b.get(end) == Some(&b'%') {
        end += 1 + b[end + 1..].iter().take_while(|c| is_wordy(**c)).count();
    }
    Some((end, ADDRESS))
}

fn ipv4_end(b: &[u8], i: usize) -> Option<usize> {
    let mut at = i;
    for n in 0..4 {
        if n > 0 {
            (b.get(at) == Some(&b'.')).then_some(())?;
            at += 1;
        }
        let len = b[at..].iter().take(4).take_while(|c| c.is_ascii_digit()).count();
        let value = b[at..at + len].iter().fold(0u32, |v, c| v * 10 + u32::from(c - b'0'));
        ((1..=3).contains(&len) && value <= 255).then_some(())?;
        at += len;
    }
    let more = matches!(b[at..], [b'.', d, ..] if d.is_ascii_digit());
    (!more).then_some(at)
}

/// A line of a kernel call trace, " ? worker_thread+0x1a2/0x3c0 [module]": one trace is dozens of them.
fn is_stack_frame(line: &str) -> bool {
    let line = clip(line, MAX_LINE);
    let line = line.strip_prefix("? ").unwrap_or(line);
    let (frame, rest) = line.split_once(' ').unwrap_or((line, ""));
    let hex = |s: &str| {
        s.strip_prefix("0x")
            .is_some_and(|d| !d.is_empty() && d.bytes().all(|c| c.is_ascii_hexdigit()))
    };
    (rest.trim().is_empty() || rest.starts_with('['))
        && frame
            .split_once('+')
            .and_then(|(name, at)| Some((name, at.split_once('/')?)))
            .is_some_and(|(name, (offset, size))| !name.is_empty() && hex(offset) && hex(size))
}

/// The label of a line of a kernel oops that differs each time: the module list, its unlabelled continuation, and the
/// bytes around the fault.
fn oops_dump(line: &str) -> Option<&'static str> {
    const MODULES: &str = "Modules linked in:";
    const CODE: &str = "Code:";
    let line = clip(line, MAX_LINE);
    let is_byte = |w: &str| w.len() == 2 && w.bytes().all(|c| c.is_ascii_hexdigit());
    if line.starts_with(MODULES) {
        return Some(MODULES);
    }
    if let Some(bytes) = line.strip_prefix(CODE) {
        return (bytes.split_whitespace().take(8).filter(|w| is_byte(w)).count() == 8).then_some(CODE);
    }
    let modules = line.split('[').next().unwrap_or_default();
    let is_module = |w: &str| {
        let name = w.split('(').next().unwrap_or_default();
        name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
    };
    let is_list = modules.split_whitespace().nth(MODULE_LIST_MIN - 1).is_some()
        && modules.matches('_').count() >= MODULE_LIST_MIN / 4
        && modules.split_whitespace().all(is_module);
    is_list.then_some(MODULES)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ERROR: u8 = 3;
    const INFO: u8 = 6;

    fn add(p: &mut Patterns, source: &str, message: &str) -> TemplateId {
        p.add(source, None, message, ERROR, 1)
    }

    /// Adds the lines and returns the text of each template they made.
    fn templates(source: &str, lines: &[&str]) -> Vec<String> {
        let mut p = Patterns::default();
        for l in lines {
            add(&mut p, source, l);
        }
        p.iter().map(|(_, t)| t.text()).collect()
    }

    fn masked(line: &str) -> String {
        templates("app", &[line]).remove(0)
    }

    /// Letters only, so that nothing masks it.
    fn word(mut n: usize) -> String {
        let mut w = String::new();
        for _ in 0..4 {
            w.push(char::from(b'g' + (n % 16) as u8));
            n /= 16;
        }
        w
    }

    #[test]
    fn one_error_with_varying_ids_is_one_template() {
        let cases: &[(&str, &[&str], &str)] = &[
            (
                "kernel",
                &[
                    "usb 1-2: device descriptor read/64, error -110",
                    "usb 3-1.4: device descriptor read/8, error -71",
                ],
                "usb ‹#›: device descriptor read/‹#›, error ‹#›",
            ),
            (
                "kernel",
                &[
                    "pcieport 0000:00:01.1: AER: Corrected error received: 0000:c1:00.0",
                    "pcieport 0000:ad:02.0: AER: Corrected error received: 0000:02:00.0",
                ],
                "pcieport ‹#›: AER: Corrected error received: ‹#›",
            ),
            (
                "sshd",
                &[
                    "Failed password for invalid user oracle from 203.0.113.7 port 50122 ssh2",
                    "Failed password for invalid user pi from 2001:db8::17 port 41 ssh2",
                ],
                "Failed password for invalid user ‹name› from ‹address› port ‹#› ssh‹#›",
            ),
            (
                "sshd",
                &[
                    "Connection closed by authenticating user root 203.0.113.7 port 50122 [preauth]",
                    "Connection closed by authenticating user backup 198.51.100.20 port 9 [preauth]",
                ],
                "Connection closed by authenticating user ‹name› ‹address› port ‹#› [preauth]",
            ),
            (
                "NetworkManager",
                &[
                    "<warn>  [1767100000.1234] dhcp4 (wlp3s0): request timed out",
                    "<warn>  [1767109999.9] dhcp6 (wlp4s0): request timed out",
                ],
                "<warn> [‹#›] dhcp‹#› (wlp‹#›s‹#›): request timed out",
            ),
            (
                "backupd",
                &[
                    "2026-12-29T03:00:01.120Z ERROR upload of /home/ana/Pictures/a.jpg failed after 1min 3.2s (request 7f3a9c0e41bb)",
                    "2026-12-30T03:00:02.4Z ERROR upload of /home/ana/notes.txt failed after 640ms (request deadbeefcafe)",
                ],
                "‹#› ERROR upload of /home/‹path› failed after ‹#› (request ‹#›)",
            ),
            (
                "worker",
                &[
                    "job k3x9q2z7p stuck in queue",
                    "job 8fj2kq0xw stuck in queue",
                    "job z9r8t7y6u stuck in queue",
                ],
                "job ‹…› stuck in queue",
            ),
        ];
        for (source, lines, expected) in cases {
            assert_eq!(templates(source, lines), [*expected], "{source}");
        }
    }

    #[test]
    fn errors_that_differ_in_one_word_stay_apart() {
        let cases: &[(&str, &[&str])] = &[
            (
                "kernel",
                &["nvme0n1: I/O timeout, aborting", "sda1: I/O timeout, aborting"],
            ),
            (
                "kernel",
                &[
                    "EXT4-fs (sda1): error count since last fsck: 4",
                    "EXT4-fs (sdb1): error count since last fsck: 4",
                ],
            ),
            (
                "sshd",
                &[
                    "error: connect_to 192.0.2.4 port 80: failed: Connection refused",
                    "error: connect_to 192.0.2.4 port 80: failed: Connection reset",
                ],
            ),
            (
                "NetworkManager",
                &[
                    "<warn> [1767100000.1] device (wlp3s0): Activation: failed for connection 'Home'",
                    "<warn> [1767100000.1] device (eth0): Activation: failed for connection 'Home'",
                ],
            ),
            (
                "systemd",
                &["Failed to start Printer Service.", "Failed to start Mail Service."],
            ),
            (
                "systemd",
                &[
                    "web.service: Main process exited, code=dumped, status=11/SEGV",
                    "web.service: Main process exited, code=dumped, status=6/ABRT",
                ],
            ),
            (
                "docker",
                &[
                    "time=\"2026-12-30T10:00:00Z\" level=error msg=\"no such image\"",
                    "time=\"2026-12-30T10:00:00Z\" level=error msg=\"disk is full\"",
                ],
            ),
            (
                "app",
                &[
                    "Traceback (most recent call last):\n  File \"/srv/a.py\", line 3\nKeyError: 'port'",
                    "Traceback (most recent call last):\n  File \"/srv/a.py\", line 9\nTimeoutError: no answer",
                ],
            ),
        ];
        for (source, lines) in cases {
            assert_eq!(templates(source, lines).len(), 2, "{lines:?}");
        }
    }

    #[test]
    fn a_varying_id_does_not_let_a_word_in() {
        let mut p = Patterns::default();
        let id = add(&mut p, "worker", "job k3x9q2z7p is stuck");
        assert_eq!(add(&mut p, "worker", "job 1a2b3c4d5e6f is stuck"), id);
        assert_ne!(add(&mut p, "worker", "job cleanup is stuck"), id);
    }

    #[test]
    fn a_message_id_covers_many_units_but_each_unit_is_its_own_template() {
        let mut p = Patterns::default();
        let failed = Some("d9b373ed55a64feb8242e02dbe79a49c");
        let web = p.add("systemd", failed, "web.service: Failed with result 'exit-code'.", 4, 1);
        let mail = p.add("systemd", failed, "mail.service: Failed with result 'exit-code'.", 4, 1);
        let plain = p.add("systemd", None, "web.service: Failed with result 'exit-code'.", 4, 1);
        assert_ne!(web, mail, "a second unit that fails must show as new");
        assert_ne!(web, plain);
        assert_eq!(p.get(web).message_id.as_deref(), failed);
    }

    #[test]
    fn the_same_words_from_two_sources_stay_apart_but_instances_of_one_do_not() {
        let mut p = Patterns::default();
        let a = add(&mut p, "nginx", "worker died");
        assert_ne!(add(&mut p, "postgres", "worker died"), a);
        let first = add(&mut p, "systemd-coredump@18-53273-2189551_6351558-0", "dumped core");
        assert_eq!(add(&mut p, "systemd-coredump@19-9-1-0", "dumped core"), first);
        assert_eq!(&*p.get(first).source, "systemd-coredump@‹#›");
        let office = add(&mut p, "openvpn-client@office", "worker died");
        assert_ne!(add(&mut p, "openvpn-client@home", "worker died"), office);
    }

    #[test]
    fn an_id_survives_its_template_being_generalised() {
        let mut p = Patterns::default();
        let id = add(&mut p, "worker", "job k3x9q2z7p stuck in queue");
        assert_eq!(p.get(id).text(), "job k‹#›x‹#›q‹#›z‹#›p stuck in queue");
        let other = add(&mut p, "worker", "job done");
        assert_eq!(add(&mut p, "worker", "job 77 stuck in queue"), id);
        assert_eq!(p.get(id).text(), "job ‹…› stuck in queue");
        assert_eq!(add(&mut p, "worker", "job k3x9q2z7p stuck in queue"), id);
        assert_eq!(add(&mut p, "worker", "job done"), other);
        assert_eq!(p.get(id).count, 3);
    }

    #[test]
    fn a_word_with_very_many_values_is_pooled_without_moving_the_first_ones() {
        let mut p = Patterns::default();
        let line = |n: usize| format!("Unknown command {} from client", word(n));
        let first: Vec<_> = (0..POOL_MIN).map(|n| add(&mut p, "ftpd", &line(n))).collect();
        assert_eq!(first.iter().collect::<HashSet<_>>().len(), POOL_MIN);
        let pool = add(&mut p, "ftpd", &line(POOL_MIN));
        assert_eq!(p.get(pool).text(), "Unknown command ‹…› from client");
        for n in POOL_MIN..500 {
            assert_eq!(add(&mut p, "ftpd", &line(n)), pool);
        }
        for (n, id) in first.iter().enumerate() {
            assert_eq!(add(&mut p, "ftpd", &line(n)), *id);
        }
    }

    #[test]
    fn counts_times_priorities_and_the_first_example_are_kept() {
        let mut p = Patterns::default();
        let id = p.add("app", None, "  took 12 ms\tto \u{1b}[31mfail\u{1b}[0m", 4, 50);
        p.add("app", None, "took 9 ms to fail", INFO, 20);
        p.add("app", None, "took 7 ms to fail", 200, 90);
        let t = p.get(id);
        assert_eq!((t.count, t.first_us, t.last_us, t.warnings()), (3, 20, 90, 1));
        assert_eq!(t.by_priority, [0, 0, 0, 0, 1, 0, 1, 1]);
        assert_eq!(&*t.example, "took 12 ms\tto \u{1b}[31mfail\u{1b}[0m");
        assert_eq!(t.text(), "took ‹#› ms to fail");
    }

    #[test]
    fn what_is_masked_and_what_is_not() {
        let cases = [
            ("id 3f2504e0-4f89-11d3-9a0c-0305e82c3301 gone", "id ‹#› gone"),
            ("peer aa:bb:cc:dd:ee:ff left", "peer ‹#› left"),
            ("peer aa-bb-cc-dd-ee-ff left", "peer ‹#› left"),
            (
                "to 10.0.0.1:443, [fe80::1%wlan0]:53, ::1",
                "to ‹address›:‹#›, [‹address›]:‹#›, ‹address›",
            ),
            ("mapped ::ffff:192.0.2.1 end", "mapped ‹address› end"),
            ("at 12:34:56.789 took 0x1f", "at ‹#› took ‹#›"),
            ("Wed Dec 30 19:02:11 2026 late", "‹#› late"),
            ("v1.2.3 is 45% of -3", "v‹#› is ‹#›% of ‹#›"),
            ("std::bad_alloc in core::fmt", "std::bad_alloc in core::fmt"),
            (
                "open '/etc/ssl/certs/site/a.pem': denied",
                "open '/etc/ssl/certs/‹path›': denied",
            ),
            ("exec /usr/bin/true, N/A or and/or", "exec /usr/bin/true, N/A or and/or"),
            (
                "GET https://example.org/v1/items?id=3 failed",
                "GET https://example.org/‹path› failed",
            ),
            ("cannot play \"My Song\" now", "cannot play \"‹text›\" now"),
            (
                "bad property \"cursor\", can't use users' own",
                "bad property \"cursor\", can't use users' own",
            ),
            (
                "Accepted publickey for ana from 192.0.2.1",
                "Accepted publickey for ana from ‹address›",
            ),
            ("rhost=192.0.2.1  user=root", "rhost=‹address› user=‹name›"),
        ];
        for (line, expected) in cases {
            assert_eq!(masked(line), expected, "{line}");
        }
    }

    #[test]
    fn one_kernel_oops_is_not_dozens_of_templates() {
        let trace = [
            " ? worker_thread+0x1a2/0x3c0",
            " kthread+0xfe/0x240",
            " usb_submit_urb+0x10/0x90 [usbcore 0123456789abcdef]",
        ];
        assert_eq!(templates("kernel", &trace), ["‹stack frame›"]);
        let modules = "snd_hda_intel snd_pcm nf_tables xt_mark i2c_smbus mc ".repeat(4);
        let dumps = [
            format!("Modules linked in: {modules}"),
            format!("{modules} [last unloaded: usb_storage]"),
        ];
        assert_eq!(
            templates(
                "kernel",
                &[&dumps[0], &dumps[1], "Code: 48 8b 05 ff ee 0f 0b 90 <0f> 0b"]
            ),
            ["Modules linked in: ‹…›", "Code: ‹…›"]
        );
        assert_eq!(masked("RIP: 0010:foo_probe+0x1/0x2"), "RIP: ‹#›:foo_probe+‹#›");
    }

    #[test]
    fn a_log_cannot_forge_a_mark() {
        let mut p = Patterns::default();
        let id = add(&mut p, "app", "disk\u{1}\u{85} ‹#› full 7");
        let marks = p.get(id).parts().iter().filter(|p| matches!(p, Part::Mark(_))).count();
        assert_eq!(marks, 1, "only the 7");
        assert_eq!(p.get(id).text(), "disk ‹#› full ‹#›");
        assert!(!p.get(id).text().contains(char::is_control));
    }

    #[test]
    fn hostile_lines_stay_bounded_and_never_panic() {
        let alphabet: Vec<char> = "ag0:9.-/'\"`= \n\t\u{1b}[;m_%x(µ›\u{fffd}\u{202e}é"
            .chars()
            .chain(['\u{0}', '\u{7f}'])
            .collect();
        let mut p = Patterns::default();
        let mut seed = 7u64;
        for n in 0..4_000 {
            let line: String = (0..n % 1_500)
                .map(|_| {
                    seed = seed
                        .wrapping_mul(6_364_136_223_846_793_005)
                        .wrapping_add(1_442_695_040_888_963_407);
                    alphabet[(seed >> 33) as usize % alphabet.len()]
                })
                .collect();
            let id = add(&mut p, &line, &line);
            let t = p.get(id);
            assert!(
                t.tokens.len() <= MAX_TOKENS && t.text.len() <= MAX_LINE + 2 * MAX_TOKENS && t.parts().len() < 4_000
            );
        }
        for unit in ["x", "1,a", " \"a 'b `c", " /a/-/b/-", " a:b:c:d", "\u{1b}[", "é", "'"] {
            add(&mut p, "app", &unit.repeat(300_000));
        }
        assert_eq!(p.iter().map(|(_, t)| t.count).sum::<u64>(), 4_008);
    }

    #[test]
    fn a_flood_ends_in_everything_else_and_leaves_room_for_warnings() {
        let mut p = Patterns::default();
        for n in 0..2 * MAX_TEMPLATES {
            p.add("app", None, &format!("{} happened", word(n)), INFO, 1);
        }
        assert_eq!(p.known().count(), MAX_ROUTINE_TEMPLATES);
        let warning = add(&mut p, "app", "disk is failing");
        assert_ne!(warning, TemplateId::EVERYTHING_ELSE);
        for n in 0..2 * MAX_TEMPLATES {
            add(&mut p, "db", &format!("{} happened", word(n)));
        }
        assert_eq!(p.known().count(), MAX_TEMPLATES);
        let (last, rest) = p.iter().last().unwrap();
        assert_eq!(last, TemplateId::EVERYTHING_ELSE);
        assert!(rest.count > 0);
        assert_eq!(
            p.iter().map(|(_, t)| t.count).sum::<u64>(),
            4 * MAX_TEMPLATES as u64 + 1
        );
    }

    #[test]
    fn the_same_input_gives_the_same_ids() {
        let run = || {
            let mut p = Patterns::default();
            (0..3_000)
                .map(|n| add(&mut p, "app", &format!("{} {} from {n}", word(n % 7), word(n % 90))))
                .collect::<Vec<_>>()
        };
        assert_eq!(run(), run());
    }

    #[test]
    fn new_since_reports_only_warnings_the_earlier_period_lacks() {
        let mut before = Patterns::default();
        add(&mut before, "systemd", "Failed to start Mail Service.");
        before.add("app", None, "cache 3 is cold", INFO, 1);
        let mut now = Patterns::default();
        now.add("systemd", None, "Started Mail Service.", INFO, 9);
        add(&mut now, "systemd", "Failed to start Mail Service.");
        add(&mut now, "app", "cache 9 is cold");
        let web = add(&mut now, "systemd", "Failed to start Web Service.");
        assert_eq!(new_since(&now, &before), [web]);
        assert_eq!(new_since(&before, &before), []);
    }

    #[test]
    fn new_since_sees_through_different_generalisation() {
        let mut before = Patterns::default();
        add(&mut before, "worker", "job k3x9q2z7p stuck in queue");
        let mut now = Patterns::default();
        add(&mut now, "worker", "job 5 stuck in queue");
        add(&mut now, "worker", "job a1b2c3d4 stuck in queue");
        assert_eq!(new_since(&now, &before), []);
        assert_eq!(new_since(&before, &now), []);
    }

    #[test]
    fn nothing_is_called_new_when_the_earlier_period_ran_out_of_room_for_it() {
        let mut before = Patterns::default();
        for n in 0..MAX_TEMPLATES {
            add(&mut before, "app", &format!("{} happened", word(n)));
        }
        assert_eq!(
            add(&mut before, "app", "meltdown happened"),
            TemplateId::EVERYTHING_ELSE
        );
        let mut now = Patterns::default();
        add(&mut now, "app", "meltdown happened");
        let other = add(&mut now, "app", "quake happened here");
        assert_eq!(new_since(&now, &before), [other]);
    }

    #[test]
    fn more_than_before_compares_rates_not_counts() {
        const DAY: u64 = 86_400_000_000;
        let fill = |lines: &[(&str, usize)]| {
            let mut p = Patterns::default();
            for (line, n) in lines {
                (0..*n).for_each(|_| {
                    add(&mut p, "app", line);
                });
            }
            p
        };
        let before = fill(&[
            ("disk slow", 24),
            ("disk full", 25),
            ("link down", 1),
            ("fan stopped", 0),
        ]);
        let now = fill(&[
            ("disk slow", 12),
            ("disk full", 12),
            ("link down", 9),
            ("fan stopped", 40),
        ]);
        let rises: Vec<_> = more_than_before(&now, DAY, &before, 6 * DAY)
            .into_iter()
            .map(|r| (now.get(r.id).text(), r.now, r.before))
            .collect();
        assert_eq!(
            rises,
            [("disk slow".to_owned(), 12, 24)],
            "exactly three times counts; fewer than ten and never seen do not"
        );
        assert_eq!(more_than_before(&now, 0, &before, DAY), []);
    }
}
