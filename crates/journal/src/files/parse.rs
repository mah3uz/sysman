use jiff::tz::TimeZone;
use serde_json::{Map, Value};

use super::Format;
use super::level;
use super::stamp::{Cursor, Stamp, epoch};
use super::text::clean_str;

const FIELDS_CAP: usize = 64;
const PID_MAX: u32 = 1 << 22;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Joins {
    #[default]
    No,
    /// The next line goes on where this one stops.
    Next,
    /// Belongs to the entry before, as PostgreSQL's `DETAIL:`.
    Before,
    /// Belongs to the entry before if that has only its first line.
    BeforeIfNew,
    /// With every other line of this audit event.
    Serial(u64),
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Parsed {
    pub stamp: Option<Stamp>,
    pub level: Option<u8>,
    pub program: Option<String>,
    pub pid: Option<u32>,
    pub message: String,
    pub fields: Vec<(String, String)>,
    pub joins: Joins,
}

impl Parsed {
    pub fn plain(text: &str) -> Parsed {
        let npm = text
            .split_once(' ')
            .filter(|(n, _)| n.bytes().all(|b| b.is_ascii_digit()));
        let npm = npm.and_then(|(_, rest)| level::of_word(rest.split(' ').next()?));
        Parsed {
            level: npm.or_else(|| level::in_text(text)),
            message: text.to_string(),
            ..Parsed::default()
        }
    }

    fn field(&mut self, name: &str, value: impl Into<String>) {
        let value = value.into();
        if !value.is_empty() && value != "-" && self.fields.len() < FIELDS_CAP {
            self.fields.push((name.to_string(), value));
        }
    }
}

const EVERY: [Format; 7] = [
    Format::Json,
    Format::Audit,
    Format::Access,
    Format::Stamped,
    Format::Syslog,
    Format::Dated,
    Format::Block,
];

pub fn read(format: Format, text: &str, tz: &TimeZone) -> Option<Parsed> {
    match format {
        Format::Stamped => stamped(text, tz),
        Format::Syslog => syslog(text, tz),
        Format::Json => json(text, tz),
        Format::Access => access(text, tz),
        Format::Dated => dated(text, tz),
        Format::Block => block(text, tz),
        Format::Audit => audit(text),
        Format::Plain => None,
    }
}

/// With the file's own reader, else with any that knows the line.
pub fn read_any(chosen: Format, text: &str, tz: &TimeZone) -> Option<Parsed> {
    if text.starts_with([' ', '\t']) || text.is_empty() {
        return None;
    }
    read(chosen, text, tz).or_else(|| {
        let mut others = EVERY.into_iter().filter(|f| *f != chosen);
        others.find_map(|f| read(f, text, tz))
    })
}

/// The reader most of the first lines fit. `hint` is what the known program writes.
pub fn detect<'a>(lines: impl Iterator<Item = &'a str>, hint: Option<Format>, tz: &TimeZone) -> Format {
    if hint == Some(Format::Plain) {
        return Format::Plain;
    }
    let mut hits = [0usize; EVERY.len()];
    let mut starts = 0;
    let mut first = None;
    for line in lines.filter(|l| !l.is_empty() && !l.starts_with([' ', '\t'])) {
        starts += 1;
        let ordered = EVERY.iter().enumerate();
        let fits = ordered
            .into_iter()
            .find(|(_, f)| read(**f, line, tz).is_some())
            .map(|(i, _)| i);
        if let Some(i) = fits {
            hits[i] += 1;
        }
        if starts == 1 {
            first = fits;
        }
    }
    let (best, count) = (0..EVERY.len())
        .map(|i| (i, hits[i]))
        .max_by_key(|(i, n)| (*n, first == Some(*i)))
        .unwrap();
    if starts == 0 {
        return hint.unwrap_or(Format::Plain);
    }
    // a trace of fifty lines has one time, so a file that starts with one is trusted sooner
    if count * 4 >= starts || (count > 0 && (first == Some(best) || hint.is_some())) {
        EVERY[best]
    } else {
        Format::Plain
    }
}

fn number_in_brackets(text: &str) -> Option<(u32, &str)> {
    let (inside, rest) = text.strip_prefix('[')?.split_once(']')?;
    let n = inside.trim_start().parse().ok()?;
    Some((n, rest.strip_prefix(':').unwrap_or(rest)))
}

/// Takes level, process and thread off the start of a message, wherever they are the first thing said.
fn take_leading(p: &mut Parsed, text: &str) {
    let mut rest = text.trim_start();
    for _ in 0..4 {
        if let Some((n, after)) = number_in_brackets(rest) {
            // a number padded for columns is a time since the start or a thread
            let is_pid = !rest.starts_with("[ ") && !after.starts_with("  ") && n <= PID_MAX;
            if p.pid.is_none() && p.level.is_none() && is_pid {
                p.pid = Some(n);
            } else {
                p.field("THREAD", n.to_string());
            }
            rest = after.trim_start();
            continue;
        }
        let token = rest.split_ascii_whitespace().next().unwrap_or("");
        let after = rest[token.len()..].trim_start();
        if let Some((level, true)) = level::of_token(token).filter(|_| p.level.is_none()) {
            p.level = Some(level);
            rest = after.strip_prefix("- ").unwrap_or(after);
            rest = rest.strip_prefix("]: ").unwrap_or(rest);
        } else if let Some((pid, tid)) = token.strip_suffix(':').and_then(|t| t.split_once('#'))
            && let (Ok(pid), Ok(_)) = (pid.parse(), tid.parse::<u32>())
            && p.pid.is_none()
        {
            p.pid = Some(pid);
            rest = after;
        } else if after.starts_with('[') && !token.is_empty() && token.bytes().all(|b| b.is_ascii_digit()) {
            p.field("THREAD", token);
            rest = after;
        } else {
            break;
        }
    }
    p.level = p.level.or_else(|| level::in_text(rest));
    p.message = rest.to_string();
}

fn stamped(text: &str, tz: &TimeZone) -> Option<Parsed> {
    let bracket = text.starts_with('[');
    let mut c = Cursor::new(text);
    c.at = usize::from(bracket);
    let year = text.as_bytes().get(c.at + 4)?;
    if !b"-/".contains(year) {
        return None;
    }
    let stamp = c.stamp(tz)?;
    let mut p = Parsed {
        stamp: Some(stamp),
        ..Parsed::default()
    };
    let mut rest = c.rest();
    if bracket {
        let (inside, after) = rest.split_once(']')?;
        rest = after;
        if let Some(debug) = inside.strip_prefix(',') {
            samba(&mut p, debug, rest);
            return Some(p);
        }
        if !inside.trim().is_empty() {
            let (level, name) = inside.trim().split_once(' ').unwrap_or((inside.trim(), ""));
            p.level = level::of_word(level);
            p.field("TARGET", name.trim());
        }
    }
    if let Some(log) = rest.strip_prefix(" stdout ").or_else(|| rest.strip_prefix(" stderr "))
        && let Some((part @ ("F" | "P"), log)) = log.split_once(' ').or(Some((log, "")))
    {
        p.field("STREAM", &rest[1..7]);
        p.level = level::in_text(log);
        p.message = log.to_string();
        p.joins = if part == "P" { Joins::Next } else { Joins::No };
        return Some(p);
    }
    if let Some(columns) = rest.strip_prefix('|') {
        p.message = columns.replace('|', " ").trim_end().to_string();
        return Some(p);
    }
    let zoned = matches!(stamp, Stamp::At { zoned: true, .. });
    if zoned
        && !bracket
        && text.as_bytes().get(10) == Some(&b'T')
        && let Some(rest) = rest.strip_prefix(' ')
        && host_and_tag(&mut p, rest)
    {
        return Some(p);
    }
    take_leading(&mut p, rest);
    const MORE: [&str; 6] = ["DETAIL:", "HINT:", "STATEMENT:", "CONTEXT:", "QUERY:", "LOCATION:"];
    if p.pid.is_some() && p.level.is_none() && MORE.iter().any(|m| p.message.starts_with(m)) {
        p.joins = Joins::Before;
    }
    Some(p)
}

fn samba(p: &mut Parsed, debug: &str, rest: &str) {
    let level = debug.split(',').next().and_then(|n| n.trim().parse::<u32>().ok());
    p.level = level.map(|n| match n {
        0 => 3,
        1 => 5,
        2 => 6,
        _ => 7,
    });
    if let Some(pid) = debug.split("pid=").nth(1) {
        p.pid = pid
            .split(|c: char| !c.is_ascii_digit())
            .next()
            .and_then(|n| n.parse().ok());
    }
    p.message = rest.trim_start().to_string();
}

/// `host program[pid]: message`, as syslog writes after the time.
fn host_and_tag(p: &mut Parsed, text: &str) -> bool {
    let Some((host, rest)) = text.split_once(' ') else {
        return false;
    };
    let Some((tag, message)) = rest.split_once(':') else {
        return false;
    };
    let is_name = |s: &str| {
        s.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_' || c == '/')
            && !s.contains(['"', '=', '|'])
            && level::of_word(s).is_none()
    };
    let (name, pid) = match tag.strip_suffix(']').and_then(|t| t.rsplit_once('[')) {
        Some((name, pid)) => (name, pid.parse::<u32>().ok()),
        None => (tag, None),
    };
    if !is_name(host) || host.contains(['[', ':']) || !is_name(name) || name.contains([' ', '[']) {
        return false;
    }
    p.field("HOST", host);
    p.program = Some(name.to_string());
    p.pid = pid;
    p.message = message.trim_start().to_string();
    p.level = p.level.or_else(|| level::in_text(&p.message));
    true
}

fn syslog(text: &str, tz: &TimeZone) -> Option<Parsed> {
    if !text.starts_with(|c: char| c.is_ascii_uppercase()) {
        return None;
    }
    let mut c = Cursor::new(text);
    let stamp @ Stamp::NoYear { .. } = c.stamp(tz)? else {
        return None;
    };
    let mut p = Parsed {
        stamp: Some(stamp),
        ..Parsed::default()
    };
    let rest = c.rest().trim_start();
    if !host_and_tag(&mut p, rest) {
        take_leading(&mut p, rest);
    }
    Some(p)
}

fn dated(text: &str, tz: &TimeZone) -> Option<Parsed> {
    let mut p = Parsed::default();
    let first = *text.as_bytes().first()?;
    if first == b'[' {
        return in_brackets(p, text, tz);
    }
    if first == b'(' {
        return glib(p, text, tz);
    }
    // CUPS: `E [30/Dec/2026:10:11:12 +0000] message`
    if text.get(1..3) == Some(" [") {
        let mut c = Cursor::new(&text[3..]);
        let stamp @ Stamp::At { .. } = c.stamp(tz)? else {
            return None;
        };
        p.stamp = Some(stamp);
        p.level = Some(match first {
            b'X' => 0,
            b'A' => 1,
            b'C' => 2,
            b'E' => 3,
            b'W' => 4,
            b'N' => 5,
            b'I' => 6,
            b'D' | b'd' => 7,
            _ => return None,
        });
        p.message = c.rest().strip_prefix(']')?.trim_start().to_string();
        return Some(p);
    }
    if !first.is_ascii_digit() {
        let (word, rest) = text.split_once(" @ ").or_else(|| text.split_once(" [@ "))?;
        p.level = Some(level::of_word(word)?);
        let mut c = Cursor::new(rest);
        p.stamp = Some(c.stamp(tz)?);
        let rest = c.rest().trim_start_matches([' ', ']', ':']);
        p.message = rest.to_string();
        return Some(p);
    }
    // Redis: `812:M 30 Dec 2026 10:11:12.345 # message`
    if let Some((id, rest)) = text.split_once(' ')
        && let Some((pid, role)) = id.split_once(':')
        && let (Ok(pid), true) = (pid.parse(), matches!(role, "M" | "S" | "C" | "X"))
    {
        let mut c = Cursor::new(rest);
        p.stamp = Some(c.stamp(tz)?);
        let rest = c.rest().trim_start();
        p.pid = Some(pid);
        p.level = match rest.as_bytes().first()? {
            b'#' => Some(4),
            b'*' => Some(5),
            b'-' => Some(6),
            b'.' => Some(7),
            _ => None,
        };
        p.message = rest[usize::from(p.level.is_some())..].trim_start().to_string();
        return Some(p);
    }
    let mut c = Cursor::new(text);
    let mut stamp = c.stamp(tz)?;
    let rest = c.rest();
    if !rest.starts_with(' ') {
        return None;
    }
    if let Stamp::NoDate(time) = stamp {
        // wlroots counts from its start and writes the level in brackets right after
        if [" [ERROR]", " [INFO]", " [DEBUG]"].iter().any(|l| rest.starts_with(l)) {
            stamp = since_start(time);
        }
        take_leading(&mut p, rest);
        p.level?;
    } else {
        take_leading(&mut p, rest);
    }
    p.stamp = Some(stamp);
    Some(p)
}

fn since_start(t: jiff::civil::Time) -> Stamp {
    let seconds = t.hour() as u64 * 3600 + t.minute() as u64 * 60 + t.second() as u64;
    Stamp::Uptime(seconds * 1_000_000 + t.subsec_nanosecond() as u64 / 1000)
}

fn in_brackets(mut p: Parsed, text: &str, tz: &TimeZone) -> Option<Parsed> {
    let (inside, rest) = text[1..].split_once(']')?;
    let rest = rest.strip_prefix(':').unwrap_or(rest).trim_start();
    if let Some((s, fraction)) = inside.trim_start().split_once('.')
        && !fraction.is_empty()
        && fraction.bytes().all(|b| b.is_ascii_digit())
        && let Ok(s) = s.parse::<u64>()
    {
        let us = format!("{fraction:0<6}")[..6].parse::<u64>().ok()?;
        p.stamp = Some(Stamp::Uptime(s.checked_mul(1_000_000)? + us));
        take_leading(&mut p, rest);
        return Some(p);
    }
    let mut c = Cursor::new(inside);
    if let Some(stamp) = c.stamp(tz) {
        if !c.rest().is_empty() {
            return None;
        }
        p.stamp = Some(stamp);
        match inside.starts_with(|c: char| c.is_ascii_alphabetic()) {
            true => apache(&mut p, rest),
            false => take_leading(&mut p, rest),
        }
        return Some(p);
    }
    // Lutris: `[LEVEL:2026-12-30 10:11:12,345:module]: message`
    if let Some((word, after)) = inside.split_once(':')
        && let Some(level) = level::of_word(word)
    {
        let mut c = Cursor::new(after);
        p.stamp = Some(c.stamp(tz)?);
        p.level = Some(level);
        p.field("TARGET", c.rest().trim_start_matches(':'));
        p.message = rest.to_string();
        return Some(p);
    }
    chromium(p, inside, rest)
}

/// `[pid:thread:1230/101112.345678:ERROR:file.cc(12)] message`
fn chromium(mut p: Parsed, inside: &str, rest: &str) -> Option<Parsed> {
    let parts: Vec<&str> = inside.splitn(5, ':').collect();
    let at = parts.iter().position(|s| s.len() >= 11 && s.as_bytes()[4] == b'/')?;
    let mut c = Cursor::new(parts[at]);
    let (month, day) = (c.digits(2, 2)? as i8, c.digits(2, 2)? as i8);
    c.eat(b"/")?;
    let (h, m, s) = (c.digits(2, 2)?, c.digits(2, 2)?, c.digits(2, 2)?);
    c.eat(b".");
    let micros = c.digits(1, 6).unwrap_or(0) as i32;
    p.stamp = Some(Stamp::NoYear {
        month,
        day,
        time: jiff::civil::Time::new(h as i8, m as i8, s as i8, micros * 1000).ok()?,
    });
    p.pid = parts[0].parse().ok().filter(|_| at > 0);
    p.level = level::of_word(parts.get(at + 1)?);
    p.field("CODE", parts[at + 2..].join(":"));
    p.message = rest.to_string();
    Some(p)
}

fn apache(p: &mut Parsed, text: &str) {
    let mut rest = text;
    while let Some((inside, after)) = rest.strip_prefix('[').and_then(|r| r.split_once(']')) {
        if let Some(ids) = inside.strip_prefix("pid ") {
            p.pid = ids.split(':').next().and_then(|n| n.parse().ok());
        } else if let Some(client) = inside.strip_prefix("client ") {
            p.field("CLIENT", client);
        } else if let Some((module, l)) = inside.rsplit_once(':').or(Some(("", inside)))
            && let Some(l) = level::of_word(l)
        {
            p.level = Some(l);
            p.field("MODULE", module);
        } else {
            break;
        }
        rest = after.trim_start();
    }
    p.message = rest.to_string();
}

/// `(program:812): Gtk-WARNING **: 10:11:12.345: message`
fn glib(mut p: Parsed, text: &str, tz: &TimeZone) -> Option<Parsed> {
    let (who, rest) = text[1..].split_once("): ")?;
    let (program, pid) = who.rsplit_once(':')?;
    p.pid = Some(pid.parse().ok()?);
    p.program = Some(program.to_string());
    p.level = Some(level::in_text(rest)?);
    p.message = rest.to_string();
    if let Some((domain, after)) = rest.split_once("**: ") {
        let mut c = Cursor::new(after);
        if let Some(stamp @ Stamp::NoDate(_)) = c.stamp(tz) {
            p.stamp = Some(stamp);
            p.message = format!("{domain}**{}", c.rest());
        }
    }
    Some(p)
}

fn access(text: &str, tz: &TimeZone) -> Option<Parsed> {
    let open = text.find(" [")?;
    let mut c = Cursor::new(&text[open + 2..]);
    let stamp @ Stamp::At { .. } = c.stamp(tz)? else {
        return None;
    };
    let after = c.rest().strip_prefix(']')?.trim_start();
    let request = after.strip_prefix('"')?;
    let end = unescaped_quote(request)?;
    let (request, rest) = (&request[..end], request[end + 1..].trim_start());
    let mut words = rest.split(' ');
    let status = words.next()?;
    let code: u32 = status.parse().ok().filter(|s| (100..600).contains(s))?;
    let mut p = Parsed {
        stamp: Some(stamp),
        level: Some(level::of_http(code)),
        ..Parsed::default()
    };
    let who: Vec<&str> = text[..open].split_ascii_whitespace().collect();
    let [vhost @ .., client, _, user] = who.as_slice() else {
        return None;
    };
    p.field("CLIENT", *client);
    p.field("USER", user.trim_matches('"'));
    p.field("VHOST", vhost.join(" "));
    let mut parts = request.split(' ');
    p.field("METHOD", parts.next().unwrap_or_default());
    p.field("PATH", parts.next().unwrap_or_default());
    p.field("STATUS", status);
    p.field("BYTES", words.next().unwrap_or_default());
    let quoted: Vec<&str> = rest.split('"').skip(1).step_by(2).collect();
    if let [referer, agent, ..] = quoted[..] {
        p.field("REFERER", referer);
        p.field("AGENT", agent);
    }
    p.message = format!("{client} {after}");
    Some(p)
}

fn unescaped_quote(text: &str) -> Option<usize> {
    let mut escaped = false;
    text.bytes().position(|b| {
        let end = b == b'"' && !escaped;
        escaped = b == b'\\' && !escaped;
        end
    })
}

const TIME_KEYS: &[&str] = &["time", "ts", "t", "timestamp", "@timestamp", "datetime", "date"];
const LEVEL_KEYS: &[&str] = &["level", "severity", "s", "lvl", "levelname", "log.level"];
const TEXT_KEYS: &[&str] = &["msg", "message", "log", "event", "MESSAGE"];

fn json(text: &str, tz: &TimeZone) -> Option<Parsed> {
    if !text.starts_with('{') {
        return None;
    }
    let Value::Object(o) = serde_json::from_str(text).ok()? else {
        return None;
    };
    let key = |keys: &[&'static str]| keys.iter().find_map(|k| Some((*k, o.get(*k)?)));
    let time = key(TIME_KEYS).and_then(|(k, v)| Some((k, json_time(v, tz)?)));
    let said = key(TEXT_KEYS).and_then(|(k, v)| Some((k, v.as_str()?)));
    if time.is_none() && said.is_none() {
        return None;
    }
    let level = key(LEVEL_KEYS).and_then(|(k, v)| Some((k, json_level(v)?)));
    let mut p = Parsed {
        stamp: time.map(|(_, t)| t),
        level: level.map(|(_, l)| l),
        pid: o.get("pid").and_then(Value::as_u64).and_then(|n| n.try_into().ok()),
        ..Parsed::default()
    };
    let used = [time.map(|t| t.0), said.map(|t| t.0), level.map(|l| l.0)];
    flatten(&mut p, "", &o, &used);
    let raw = said.map_or("", |(_, m)| m);
    if o.contains_key("stream") && o.contains_key("log") && !raw.ends_with('\n') {
        p.joins = Joins::Next;
    }
    p.message = raw.trim_end().split('\n').map(clean_str).collect::<Vec<_>>().join("\n");
    p.level = p.level.or_else(|| level::in_text(&p.message));
    let find = |names: &[&str]| {
        p.fields
            .iter()
            .find(|(k, _)| names.contains(&k.as_str()))
            .map(|(_, v)| v.clone())
    };
    let method = find(&["REQUEST_METHOD", "METHOD", "REQUESTMETHOD"]);
    let status = find(&["STATUS", "DOWNSTREAMSTATUS", "RES_STATUSCODE"]);
    if let (Some(method), Some(status)) = (method, status) {
        let path = find(&["REQUEST_URI", "URI", "PATH", "REQUESTPATH"]).unwrap_or_default();
        p.message = format!("{} {method} {path} {status}", p.message)
            .trim_start()
            .to_string();
        let http = status.parse().map_or(6, level::of_http);
        p.level = Some(p.level.unwrap_or(6).min(http));
    }
    Some(p)
}

fn json_time(v: &Value, tz: &TimeZone) -> Option<Stamp> {
    match v {
        Value::Number(n) => epoch(n.as_f64()?),
        Value::String(s) => match s.parse::<f64>() {
            Ok(n) => epoch(n),
            Err(_) => Cursor::new(s).stamp(tz),
        },
        Value::Object(o) => json_time(o.get("$date")?, tz),
        _ => None,
    }
}

fn json_level(v: &Value) -> Option<u8> {
    match v {
        // pino and bunyan count up to 60 for fatal
        Value::Number(n) => Some(match n.as_u64()? {
            60.. => 2,
            50.. => 3,
            40.. => 4,
            30.. => 6,
            _ => 7,
        }),
        Value::String(s) => match s.as_str() {
            "F" => Some(2),
            "E" => Some(3),
            "W" => Some(4),
            "I" => Some(6),
            "D" | "D1" | "D2" | "D3" | "D4" | "D5" => Some(7),
            s => level::of_word(s),
        },
        _ => None,
    }
}

fn flatten(p: &mut Parsed, prefix: &str, o: &Map<String, Value>, used: &[Option<&'static str>]) {
    for (k, v) in o {
        if prefix.is_empty() && used.iter().flatten().any(|u| u == k) {
            continue;
        }
        let name = field_name(&format!("{prefix}{k}"));
        match v {
            Value::Object(inner) if prefix.is_empty() => flatten(p, &format!("{k}_"), inner, used),
            Value::String(s) => p.field(&name, clean_str(s)),
            Value::Null => {}
            v => p.field(&name, v.to_string()),
        }
    }
}

pub fn field_name(name: &str) -> String {
    let c = |c: char| {
        if c.is_ascii_alphanumeric() {
            c.to_ascii_uppercase()
        } else {
            '_'
        }
    };
    name.chars()
        .take(64)
        .map(c)
        .collect::<String>()
        .trim_matches('_')
        .to_string()
}

fn block(text: &str, tz: &TimeZone) -> Option<Parsed> {
    let mut p = Parsed::default();
    if text.starts_with("# User@Host:") {
        p.joins = Joins::BeforeIfNew;
    } else {
        let starts = ["Start-Date: ", "Log started: ", "# Time: "];
        let rest = starts.iter().find_map(|s| text.strip_prefix(s))?.trim_start();
        p.stamp = Some(Cursor::new(rest).stamp(tz)?);
    }
    p.message = text.to_string();
    Some(p)
}

/// Fields of a whole record of several lines, and the message without what they already say.
pub fn finish_block(p: &mut Parsed) {
    let mut kept = Vec::new();
    let mut fields = Vec::new();
    for line in p.message.lines() {
        if let Some(said) = line.strip_prefix("# ") {
            if let Some(user) = said.strip_prefix("User@Host: ") {
                fields.push(("USER_HOST".to_string(), user.trim().to_string()));
                continue;
            }
            let mut words = said.split_ascii_whitespace().peekable();
            while let Some(w) = words.next() {
                if let (Some(name), Some(value)) = (w.strip_suffix(':'), words.next_if(|v| !v.ends_with(':'))) {
                    fields.push((field_name(name), value.to_string()));
                }
            }
        } else if let Some(t) = line.strip_prefix("SET timestamp=") {
            let seconds = t.trim_end_matches(';').parse().ok().and_then(epoch);
            p.stamp = p.stamp.or(seconds);
        } else if let Some((name, value)) = line.split_once(": ")
            && matches!(
                name,
                "Start-Date"
                    | "End-Date"
                    | "Commandline"
                    | "Requested-By"
                    | "Install"
                    | "Upgrade"
                    | "Remove"
                    | "Purge"
                    | "Reinstall"
                    | "Downgrade"
                    | "Error"
                    | "Log started"
            )
        {
            if name == "Error" {
                p.level = Some(3);
            }
            if !matches!(name, "Start-Date" | "End-Date" | "Log started") {
                fields.push((field_name(name), value.to_string()));
                kept.push(if name == "Commandline" { value } else { line });
            }
        } else {
            kept.push(line);
        }
    }
    p.message = match kept.is_empty() {
        true => p.message.lines().next().unwrap_or_default().to_string(),
        false => kept.join("\n"),
    };
    for (k, v) in fields {
        p.field(&k, v);
    }
}

fn audit(text: &str) -> Option<Parsed> {
    let from = text.find("type=").filter(|at| *at == 0 || text.starts_with("node="))?;
    let (kind, rest) = text[from + 5..].split_once(" msg=audit(")?;
    let (id, rest) = rest.split_once("):")?;
    let (time, serial) = id.split_once(':')?;
    let mut p = Parsed {
        stamp: epoch(time.parse().ok()?),
        joins: Joins::Serial(serial.parse().ok()?),
        ..Parsed::default()
    };
    p.field("TYPE", kind);
    let rest = rest.replace('\u{1d}', " ");
    let mut message = kind.to_string();
    let mut args: Vec<String> = Vec::new();
    for (name, value) in pairs(&rest) {
        let value = match decoded(kind, name, value) {
            Some(text) => text,
            None => value.trim_matches(['"', '\'']).to_string(),
        };
        if kind == "EXECVE" && name.starts_with('a') && name[1..].bytes().all(|b| b.is_ascii_digit()) {
            args.push(value);
            continue;
        }
        let value = match name {
            "proctitle" | "cmd" => crate::redact::line(&value),
            _ => value,
        };
        if name == "pid" {
            p.pid = value.parse().ok();
        }
        if name == "comm" {
            p.program = Some(value.clone());
        }
        message += &format!(" {name}={value}");
        p.field(&field_name(name), value);
    }
    if !args.is_empty() {
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        let line = crate::redact::args(&args);
        message += &format!(" {line}");
        p.field("COMMAND", line);
    }
    p.message = message;
    Some(p)
}

/// `name=value` words; what a program put between quotes after `msg=` is read as words of its own.
fn pairs(text: &str) -> Vec<(&str, &str)> {
    let mut out = Vec::new();
    let mut rest = text.trim_start();
    while let Some((name, after)) = rest.split_once('=') {
        let name = name.rsplit([' ', '\'']).next().unwrap_or(name);
        if let Some(inner) = after.strip_prefix('\'').filter(|_| name == "msg") {
            rest = inner;
            continue;
        }
        let end = match after.strip_prefix('"') {
            Some(q) => q.find('"').map_or(after.len(), |i| i + 2),
            None => after.find(' ').unwrap_or(after.len()),
        };
        out.push((name, &after[..end]));
        rest = after[end..].trim_start();
    }
    out
}

/// Values with odd characters are written in hexadecimal, where a password would pass unseen.
fn decoded(kind: &str, name: &str, value: &str) -> Option<String> {
    if name == "data" && kind.ends_with("TTY") {
        return Some("***".into());
    }
    let numbered = name.starts_with('a') && name.len() > 1 && name[1..].bytes().all(|b| b.is_ascii_digit());
    let text =
        ["proctitle", "comm", "exe", "cmd", "acct", "name", "cwd"].contains(&name) || (kind == "EXECVE" && numbered);
    let digits = value.bytes().all(|b| b.is_ascii_digit() || (b'A'..=b'F').contains(&b));
    if !text || value.len() < 2 || value.len() % 2 == 1 || !digits {
        return None;
    }
    let byte = |i| u8::from_str_radix(&value[i..i + 2], 16).unwrap_or(b'?');
    let bytes: Vec<u8> = (0..value.len()).step_by(2).map(byte).collect();
    let spaced: Vec<u8> = bytes
        .iter()
        .map(|b| if *b == 0 || *b == b'\n' { b' ' } else { *b })
        .collect();
    Some(clean_str(&String::from_utf8_lossy(&spaced)))
}

#[cfg(test)]
mod tests;
