use std::sync::LazyLock;

use jiff::tz::TimeZone;
use jiff::{Timestamp, Zoned};
use regex::{Captures, Regex};

use super::Case;
use crate::logs::names::Names;

// Device paths spell an address with underscores, which the names of a report do not look for.
static HARDWARE: LazyLock<Regex> = LazyLock::new(|| pattern(r"(?i)([0-9a-f]{2}[_:-]){5,}[0-9a-f]{2}"));
// A quote ends the name only before a gap or punctuation, so that `Joe's` stays whole.
static QUOTED_NETWORK: LazyLock<Regex> = LazyLock::new(|| {
    pattern(concat!(
        r#"(?i)(?P<key>(?:(?:\b|_)e?ssid['"]?(?:\s*[=:]|\s+value\b)?|\(wifi\) connection|\baccess point|\bwi-?fi network)\s*)"#,
        r#"(?:"(?P<double>.*?)"|'(?P<single>.*?)')(?P<after>$|[\s,;:.)\]])"#,
    ))
});
static BARE_NETWORK: LazyLock<Regex> = LazyLock::new(|| {
    pattern(concat!(
        r#"(?i)(?P<key>(?:\b|_)e?ssid(?:\s*[=:]|\s+value\b)\s*)"#,
        r#"[^\s"',;)\]][^,;)\]]*?(?P<after>$|[,;)\]]|\s+[\w-]+=)"#,
    ))
});
static HEX: LazyLock<Regex> = LazyLock::new(|| pattern(r"(?i)[0-9a-f]{32,}"));
// As below /dev/disk/by-id, also as a unit name spells it; drivers and packages have no `_`.
static BY_ID: LazyLock<Regex> = LazyLock::new(|| {
    pattern(concat!(
        r"(?P<before>^|[^A-Za-z]|x2d)(?P<kind>usb|ata|nvme|scsi|mmc|wwn)(?P<dash>-|\\x2d)",
        r"(?P<name>(?:0x[0-9a-fA-F]{8,}|(?:eui|uuid|nvme|naa)\.[\w.:-]+|(?:[\w.:+=-]|\\x[0-9a-f]{2})*_(?:[\w.:+=-]|\\x[0-9a-f]{2})*)\b)",
    ))
});
static PART: LazyLock<Regex> = LazyLock::new(|| pattern(r"(?:(?:-|\\x2d)part\d+.*|\.(?:device|swap))$"));
static SERIAL: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"(?i)\b(?P<key>(?:serial ?number|ID_SERIAL(?:_SHORT)?)\s*[:=]\s*)[\w-]{6,}"));

fn pattern(p: &str) -> Regex {
    Regex::new(p).expect("a fixed pattern")
}

/// What tells which network, computer or part it is, in shapes the names of a report do not look for.
fn private(text: &str) -> String {
    let text = QUOTED_NETWORK.replace_all(text, |c: &Captures| {
        let quote = if c.name("double").is_some() { '"' } else { '\'' };
        format!("{}{quote}network{quote}{}", &c["key"], &c["after"])
    });
    let text = BARE_NETWORK.replace_all(&text, "${key}network${after}");
    let text = BY_ID.replace_all(&text, |c: &Captures| {
        let rest = PART.find(&c["name"]).map_or("", |m| m.as_str());
        format!("{}{}{}hidden{rest}", &c["before"], &c["kind"], &c["dash"])
    });
    let text = SERIAL.replace_all(&text, "${key}hidden");
    HEX.replace_all(&text, |c: &Captures| match c[0].len() {
        32 => "id".to_owned(),
        _ => c[0].to_owned(),
    })
    .into_owned()
}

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
    let mut hide = |text: &str| {
        let text = private(text);
        HARDWARE.replace_all(&names.hide(&text), "address").into_owned()
    };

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
    out.push(
        "Names of users and computers, network and hardware addresses, ids and serial numbers are replaced where \
         recognised. Not replaced: web addresses, file names, names of devices. Read it before you share it."
            .into(),
    );
    out.join("\n") + "\n"
}

#[cfg(test)]
mod tests;
