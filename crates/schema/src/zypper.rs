//! What zypper's history (`/var/log/zypp/history`) says of packages, read for the helper and for the app alike.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::startup::clean;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    /// As it is written, `2027-01-01 08:50:27`: the computer's local time, without its zone.
    pub at: String,
    #[serde(flatten)]
    pub what: What,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "what", rename_all = "lowercase")]
pub enum What {
    /// The command that the changes after it belong to, with passwords removed.
    Command {
        line: String,
    },
    Install {
        name: String,
        version: String,
        /// The version installed by an earlier entry; zypper itself does not write it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        old: Option<String>,
    },
    Remove {
        name: String,
        version: String,
    },
}

/// The helper's answer to `zypper`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Answer {
    pub entries: Vec<Entry>,
    /// The time from which on the history was read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first: Option<String>,
    /// Parts of the history that were left out, and why.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unread: Vec<String>,
}

impl Answer {
    pub fn of<'a>(lines: impl Iterator<Item = &'a str>) -> Self {
        let mut answer = Self::default();
        let read = lines.filter_map(Line::parse).inspect(|l| {
            if answer.first.as_ref().is_none_or(|first| l.at < *first) {
                answer.first = Some(l.at.clone());
            }
        });
        let entries = entries(read);
        answer.entries = entries;
        answer
    }
}

pub struct Line {
    pub at: String,
    pub told: Option<Told>,
}

pub enum Told {
    Command(String),
    Install {
        name: String,
        version: String,
        arch: String,
    },
    Remove {
        name: String,
        version: String,
        arch: String,
    },
}

impl Line {
    /// `None` for what is no entry: what scripts and rpm printed stands in the history too, after a `#`.
    pub fn parse(text: &str) -> Option<Self> {
        let (at, rest) = text.split_once('|').filter(|(at, _)| is_time(at))?;
        let (action, rest) = rest.split_once('|').unwrap_or((rest, ""));
        let told = match action.trim() {
            "command" => rest.split_once('|').map(|(_, line)| Told::Command(command(line))),
            kind @ ("install" | "remove") => package(rest).map(|(name, version, arch)| match kind {
                "install" => Told::Install { name, version, arch },
                _ => Told::Remove { name, version, arch },
            }),
            _ => None,
        };
        Some(Self { at: at.into(), told })
    }
}

/// Entries from lines, oldest first.
pub fn entries(lines: impl Iterator<Item = Line>) -> Vec<Entry> {
    let mut have: HashMap<(String, String), String> = HashMap::new();
    let mut entry = |line: Line| {
        let what = match line.told? {
            Told::Command(line) => What::Command { line },
            Told::Install { name, version, arch } => What::Install {
                old: have.insert((name.clone(), arch), version.clone()),
                name,
                version,
            },
            Told::Remove { name, version, arch } => {
                have.remove(&(name.clone(), arch));
                What::Remove { name, version }
            }
        };
        Some(Entry { at: line.at, what })
    };
    lines.filter_map(&mut entry).collect()
}

/// Of this form two times compare as their texts do.
pub fn is_time(text: &str) -> bool {
    let form = b"0000-00-00 00:00:00";
    let fits = |(c, f): (u8, &u8)| if *f == b'0' { c.is_ascii_digit() } else { c == *f };
    text.len() == form.len() && text.bytes().zip(form).all(fits)
}

fn package(rest: &str) -> Option<(String, String, String)> {
    let mut fields = rest.split('|').map(clean);
    Some((fields.next()?, fields.next()?, fields.next()?))
}

/// Libzypp puts every argument in `'` without marking those inside it, and a `\` before `|` and `\`.
fn command(rest: &str) -> String {
    let mut line = String::new();
    let mut chars = rest.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => line.extend(chars.next()),
            '|' => break,
            c => line.push(c),
        }
    }
    let line = line.trim();
    let args: Vec<&str> = match line.strip_prefix('\'') {
        Some(quoted) => quoted.strip_suffix('\'').unwrap_or(quoted).split("' '").collect(),
        None => line.split(' ').collect(),
    };
    clean(&redact::args(&args))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn command_of(written: &str) -> String {
        let line = format!("2027-01-01 08:50:27|command|root@host|{written}|");
        match Line::parse(&line).unwrap().told {
            Some(Told::Command(line)) => line,
            _ => panic!("{line}"),
        }
    }

    #[test]
    fn a_password_in_a_command_is_removed_whole_whatever_stands_in_it() {
        assert_eq!(command_of("'zypper' '-n' 'install' 'cron'"), "zypper -n install cron");
        for written in [
            "'zypper' 'ar' 'https://ana:hun\\|ter2@host/repo' 'x'",
            "'zypper' 'ar' 'https://ana:hun\\\\ter2@host/repo' 'x'",
            "'zypper' 'ar' 'https://ana:hunter2@host/repo' 'x'",
            "'zypper' 'ar' 'https://ana:hunter2@host/repo",
            "zypper ar https://ana:hunter2@host/repo x",
            "'zypper' '--password' 'hun ter2'",
        ] {
            let shown = command_of(written);
            assert!(shown.starts_with("zypper "), "{shown}");
            assert!(!shown.contains("hun") && !shown.contains("ter2"), "{shown}");
        }
    }

    #[test]
    fn only_entries_are_read_and_not_what_scripts_printed() {
        let text = "\
# 2027-01-01 08:50:27 at-3.2.5.x86_64.rpm installed ok
# Additional rpm output:
# 2027-01-01 08:50:27|command|root|'secret'|
a token: abc
01.01.2027 08:50:27|install|localized|1-1|x86_64|
2026-12-29 19:09:43|radd   |repo|http://ana:hunter2@host/|
2027-01-01 08:50:27|install|half|1-1";
        let answer = Answer::of(text.lines());
        assert_eq!(answer.entries, []);
        assert_eq!(answer.first.as_deref(), Some("2026-12-29 19:09:43"));
    }

    #[test]
    fn an_earlier_version_is_that_of_the_same_architecture() {
        let text = "\
2027-01-01 08:00:00|install|Mesa|1-1|x86_64|
2027-01-01 08:00:01|install|Mesa|1-2|i586|
2027-01-01 08:00:02|install|Mesa|2-1|x86_64|
2027-01-01 08:00:03|remove |Mesa|2-1|x86_64|
2027-01-01 08:00:04|install|Mesa|3-1|x86_64|";
        let old: Vec<_> = Answer::of(text.lines())
            .entries
            .into_iter()
            .filter_map(|e| match e.what {
                What::Install { old, .. } => Some(old),
                _ => None,
            })
            .collect();
        assert_eq!(old, [None, None, Some("1-1".into()), None]);
    }
}
