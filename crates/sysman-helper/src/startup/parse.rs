const UNIT_TYPES: [&str; 9] = [
    "service",
    "timer",
    "socket",
    "path",
    "target",
    "mount",
    "automount",
    "slice",
    "scope",
];
const NICKNAMES: [&str; 8] = [
    "@reboot",
    "@yearly",
    "@annually",
    "@monthly",
    "@weekly",
    "@daily",
    "@midnight",
    "@hourly",
];
const MONTHS: &[&str] = &[
    "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
];
const DAYS: &[&str] = &["sun", "mon", "tue", "wed", "thu", "fri", "sat"];
const FIELDS: [(u32, &[&str]); 5] = [(59, &[]), (23, &[]), (31, &[]), (12, MONTHS), (7, DAYS)];
const BLANK: [char; 2] = [' ', '\t'];

/// Lines that say something, with their numbers.
pub fn lines(text: &str) -> impl Iterator<Item = (usize, &str)> {
    let said = |(_, l): &(usize, &str)| !l.is_empty() && !l.starts_with('#');
    text.lines().enumerate().map(|(n, l)| (n + 1, l.trim())).filter(said)
}

#[derive(Debug, PartialEq)]
pub enum Cron {
    Job { schedule: String, command: String },
    Setting,
    Bad,
}

pub fn cron(line: &str) -> Cron {
    if is_setting(line) {
        return Cron::Setting;
    }
    let mut rest = line.strip_prefix('-').unwrap_or(line);
    let mut word = || {
        let (word, after) = rest.split_at(rest.find(BLANK).unwrap_or(rest.len()));
        rest = after.trim_start_matches(BLANK);
        word
    };
    let first = word();
    let schedule = if NICKNAMES.iter().any(|n| n.eq_ignore_ascii_case(first)) {
        first.to_owned()
    } else {
        let words = [first, word(), word(), word(), word()];
        if !words
            .iter()
            .zip(FIELDS)
            .all(|(w, (max, names))| is_field(w, max, names))
        {
            return Cron::Bad;
        }
        words.join(" ")
    };
    match command(rest) {
        command if command.is_empty() => Cron::Bad,
        command => Cron::Job { schedule, command },
    }
}

fn is_setting(line: &str) -> bool {
    line.split_once('=').is_some_and(|(name, _)| {
        let name = name.trim().trim_matches(['"', '\'']);
        name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
            && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
    })
}

fn is_field(field: &str, max: u32, names: &[&str]) -> bool {
    let value = |v: &str| v.parse().is_ok_and(|n: u32| n <= max) || names.iter().any(|n| n.eq_ignore_ascii_case(v));
    field.split(',').all(|part| {
        let (range, step) = part.split_once('/').unwrap_or((part, "1"));
        let known = match range.split_once(['-', '~']) {
            Some((from, to)) if range.contains('~') => [from, to].iter().all(|v| v.is_empty() || value(v)),
            Some((from, to)) => value(from) && value(to),
            None => range == "*" || value(range),
        };
        known && step.parse().is_ok_and(|n: u32| n > 0)
    })
}

/// What follows the first `%` is given to the command as its input, and is not told.
fn command(text: &str) -> String {
    let mut end = text.len();
    for (at, _) in text.match_indices('%') {
        if !text[..at].ends_with('\\') {
            end = at;
            break;
        }
    }
    without_passwords(&text[..end].replace("\\%", "%"))
}

pub fn without_passwords(command: &str) -> String {
    let command = command.replace(char::is_control, " ");
    let command = command.trim();
    // systemd's marks before the program would hide its name
    let program = command.trim_start_matches(['@', '-', ':', '+', '!', '|']);
    let marks = &command[..command.len() - program.len()];
    format!("{marks}{}", redact::line(program))
}

/// Two keys on one line would put the second into the first one's comment.
pub fn comment(text: &str) -> String {
    let is_key = |w: &str| w.len() >= 40 && w.bytes().all(|b| b.is_ascii_alphanumeric() || b"+/=".contains(&b));
    let words: Vec<&str> = text
        .split_whitespace()
        .map(|w| if is_key(w) { "***" } else { w })
        .collect();
    words.join(" ")
}

#[derive(Debug, Default, PartialEq)]
pub struct Desktop {
    pub name: Option<String>,
    pub exec: String,
    pub hidden: bool,
}

pub fn desktop(text: &str) -> Desktop {
    let mut entry = Desktop::default();
    let mut inside = false;
    for (_, line) in lines(text) {
        if line.starts_with('[') {
            inside = line == "[Desktop Entry]";
            continue;
        }
        let Some((key, value)) = line.split_once('=').filter(|_| inside) else {
            continue;
        };
        match key.trim() {
            "Name" => entry.name = Some(value.trim().to_owned()),
            "Exec" => entry.exec = without_passwords(value),
            "Hidden" => entry.hidden = value.trim() == "true",
            _ => {}
        }
    }
    entry
}

/// A unit's name and nothing that leads elsewhere.
pub fn is_unit(name: &str) -> bool {
    name.rsplit_once('.')
        .is_some_and(|(stem, kind)| !stem.is_empty() && UNIT_TYPES.contains(&kind))
        && name.len() < 256
        && name.chars().all(|c| c.is_ascii_alphanumeric() || ":-_.\\@".contains(c))
}

/// `sync@home.service` is made from `sync@.service`.
pub fn template(unit: &str) -> Option<String> {
    let (stem, kind) = unit.rsplit_once('.')?;
    let (prefix, instance) = stem.split_once('@')?;
    (!instance.is_empty()).then(|| format!("{prefix}@.{kind}"))
}

pub fn activates(unit: &str, texts: &[String]) -> Option<String> {
    let (stem, kind) = unit.rsplit_once('.')?;
    let key = match kind {
        "timer" | "path" => "Unit",
        "socket" => "Service",
        _ => return None,
    };
    let named = values(texts, |k| k == key).pop().map(|(_, v)| v);
    Some(
        named
            .filter(|n| is_unit(n))
            .unwrap_or_else(|| format!("{stem}.service")),
    )
}

pub fn schedule(texts: &[String]) -> String {
    let times = values(texts, |k| {
        k == "OnCalendar" || k.starts_with("On") && k.ends_with("Sec")
    });
    let times: Vec<String> = times.iter().map(|(k, v)| format!("{k}={v}")).collect();
    times.join("; ")
}

pub fn commands(texts: &[String]) -> String {
    let all = values(texts, |k| k.starts_with("Exec"));
    let starts = all.iter().any(|(k, _)| k == "ExecStart");
    let kept: Vec<String> = all
        .iter()
        .filter(|(k, _)| !starts || k == "ExecStart")
        .map(|(_, v)| without_passwords(v))
        .collect();
    kept.join("; ")
}

/// An empty assignment clears those before it, as systemd does.
fn values(texts: &[String], wanted: impl Fn(&str) -> bool) -> Vec<(String, String)> {
    let mut all: Vec<(String, String)> = Vec::new();
    for text in texts {
        // a comment between two halves of a line would otherwise become part of it
        let said: Vec<&str> = text
            .lines()
            .filter(|l| !l.trim_start().starts_with(['#', ';']))
            .collect();
        for line in said.join("\n").replace("\\\n", " ").lines() {
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            let (key, value) = (key.trim(), value.trim());
            if !wanted(key) {
                continue;
            }
            if value.is_empty() {
                all.retain(|(k, _)| k != key);
            } else {
                all.push((key.to_owned(), value.to_owned()));
            }
        }
    }
    all
}
