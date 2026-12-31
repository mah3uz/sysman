use std::sync::LazyLock;

use jiff::tz::TimeZone;
use jiff::{Timestamp, Zoned};
use regex::Regex;

use super::Case;
use crate::logs::names::Names;

// Device paths spell an address with underscores, which the names of a report do not look for.
static HARDWARE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)([0-9a-f]{2}[_:-]){5,}[0-9a-f]{2}").expect("a fixed pattern"));

fn at(us: u64, tz: &TimeZone) -> String {
    let time: Zoned = i64::try_from(us)
        .ok()
        .and_then(|us| Timestamp::from_microsecond(us).ok())
        .unwrap_or_default()
        .to_zoned(tz.clone());
    time.strftime("%Y-%m-%d %H:%M").to_string()
}

fn markdown(text: &str) -> String {
    let mut out = String::new();
    for c in text.chars() {
        if "\\`*_[]<>#~|!".contains(c) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

fn fence(lines: &[String], out: &mut Vec<String>) {
    let ticks = lines.iter().flat_map(|l| l.split(|c| c != '`')).map(str::len).max();
    let fence = "`".repeat(ticks.unwrap_or(0).max(2) + 1);
    out.push(fence.clone());
    out.extend_from_slice(lines);
    out.push(fence);
}

/// Markdown to paste into a bug report, without the names of this computer, its people and addresses.
pub fn report(case: &Case, names: &mut Names, tz: &TimeZone) -> String {
    let mut all: Vec<&str> = vec![&case.title];
    all.extend(case.signs.iter().map(|s| s.label.as_str()));
    all.extend(case.evidence.iter().map(|l| l.text.as_str()));
    all.extend(case.notes.iter().map(|n| n.text.as_str()));
    for t in &case.tried {
        all.push(&t.what);
        all.extend(t.command.as_deref());
    }
    all.extend(case.cause.as_deref().into_iter().chain(case.fix.as_deref()));
    all.into_iter().for_each(|text| names.learn(text));
    let mut hide = |text: &str| HARDWARE.replace_all(&names.hide(text), "address").into_owned();

    let mut out = vec![format!("# {}", markdown(&hide(&case.title))), String::new()];
    out.push(format!("- **State:** {}", case.state.words()));
    out.push(format!("- **When:** {}", at(case.from_us, tz)));
    if let Some(cause) = &case.cause {
        out.push(format!("- **Cause:** {}", markdown(&hide(cause))));
    }
    if let Some(fix) = &case.fix {
        out.push(format!("- **Fix:** {}", markdown(&hide(fix))));
    }
    let section = |out: &mut Vec<String>, title: &str| {
        out.extend([String::new(), format!("## {title}"), String::new()]);
    };
    if !case.signs.is_empty() {
        section(&mut out, "Signs");
        for s in &case.signs {
            out.push(format!("- {}: {}", markdown(&s.kind), markdown(&hide(&s.label))));
        }
    }
    if !case.evidence.is_empty() {
        section(&mut out, "Evidence");
        let lines: Vec<String> = case
            .evidence
            .iter()
            .map(|l| {
                let time = l.at_us.map(|t| format!("{} ", at(t, tz))).unwrap_or_default();
                format!("{time}{}: {}", l.source, hide(&l.text))
            })
            .collect();
        fence(&lines, &mut out);
    }
    if !case.tried.is_empty() {
        section(&mut out, "Tried");
        for t in &case.tried {
            let result = match t.helped {
                Some(true) => " (helped)",
                Some(false) => " (did not help)",
                None => "",
            };
            out.push(format!("- {}{result}", markdown(&hide(&t.what))));
            if let Some(command) = &t.command {
                out.push(String::new());
                fence(&[hide(command)], &mut out);
            }
        }
    }
    if !case.notes.is_empty() {
        section(&mut out, "Notes");
        for n in &case.notes {
            out.push(format!("- {}", markdown(&hide(&n.text))));
        }
    }
    out.push(String::new());
    out.push("Names and addresses that are recognised are replaced. Read it before you share it.".into());
    out.join("\n") + "\n"
}
