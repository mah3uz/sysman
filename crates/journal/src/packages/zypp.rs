use std::cmp::Ordering;
use std::collections::HashMap;

use jiff::civil::DateTime;
use jiff::tz::TimeZone;

use super::{Action, Change, Manager, Transaction, order};

const GAP_US: u64 = 600_000_000;

pub enum Zypp {
    Command(String),
    Change(Change),
}

/// The history's commands and changes with their times, and the time of its first line.
pub fn zypp_lines(texts: &[String], tz: &TimeZone) -> (Vec<(u64, Zypp)>, Option<u64>) {
    let mut have: HashMap<String, String> = HashMap::new();
    let mut out = Vec::new();
    let mut first = None;
    for line in texts.iter().flat_map(|t| t.lines()) {
        let fields: Vec<&str> = line.split('|').collect();
        let [date, action, rest @ ..] = &fields[..] else {
            continue;
        };
        let when = date.parse::<DateTime>().ok().and_then(|d| tz.to_timestamp(d).ok());
        let Some(us) = when.and_then(|t| u64::try_from(t.as_microsecond()).ok()) else {
            continue;
        };
        first = Some(first.map_or(us, |f: u64| f.min(us)));
        let action = action.trim();
        if action == "command" {
            if let Some(command) = rest.get(1) {
                out.push((us, Zypp::Command(command.replace('\'', "").trim().to_owned())));
            }
            continue;
        }
        let [name, version, arch, ..] = rest else {
            continue;
        };
        let key = format!("{name}.{arch}");
        let change = |action, old: Option<String>, new: Option<&str>| {
            Zypp::Change(Change {
                action,
                name: (*name).to_owned(),
                old,
                new: new.map(str::to_owned),
            })
        };
        match action {
            "install" => {
                let old = have.insert(key, (*version).to_owned());
                let what = match old.as_deref().map(|old| order(version, old)) {
                    Some(Ordering::Less) => Action::Downgraded,
                    Some(Ordering::Equal) => Action::Reinstalled,
                    Some(Ordering::Greater) => Action::Upgraded,
                    None => Action::Installed,
                };
                out.push((us, change(what, old, Some(version))));
            }
            "remove" => {
                have.remove(&key);
                out.push((us, change(Action::Removed, Some((*version).to_owned()), None)));
            }
            _ => {}
        }
    }
    (out, first)
}

pub(super) fn parse_zypp(texts: &[String], tz: &TimeZone) -> Vec<Transaction> {
    let mut out = Vec::new();
    let mut current: Option<Transaction> = None;
    for (us, line) in zypp_lines(texts, tz).0 {
        match line {
            Zypp::Command(command) => {
                out.extend(current.take());
                let mut tx = Transaction::new(Manager::Zypp, us);
                tx.command = Some(command);
                current = Some(tx);
            }
            Zypp::Change(change) => {
                // installs by other programs write no command line, so a long pause starts a new one
                if current
                    .as_ref()
                    .is_some_and(|c| !c.changes.is_empty() && us.saturating_sub(c.end_us) > GAP_US)
                {
                    out.extend(current.take());
                }
                let tx = current.get_or_insert_with(|| Transaction::new(Manager::Zypp, us));
                tx.end_us = tx.end_us.max(us);
                tx.changes.push(change);
            }
        }
    }
    out.extend(current);
    out.retain(|t| !t.changes.is_empty());
    out
}
