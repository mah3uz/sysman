use std::collections::{BTreeMap, HashMap};
use std::path::Path;

use schema::startup::clean;

use super::subject::Who;
use super::{Ask, Limits, Problem, Subject, US, called, has, number, open};
use crate::data::history::History;
use crate::data::logs::{self, Stop};

const HOUR: i64 = 3600;
const TOP: usize = 10;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hour {
    /// The second it begins.
    pub t: i64,
    /// One for each of `PerHour::programs`, and last all the others.
    pub counts: Vec<u64>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PerHour {
    /// The ten that started most, the most first.
    pub programs: Vec<String>,
    /// Only those with a start; an hour the range cuts is counted whole.
    pub hours: Vec<Hour>,
}

pub fn per_hour(path: &Path, subject: &Subject, from: i64, to: i64, stop: &Stop) -> Result<PerHour, Problem> {
    let ask = Ask {
        from,
        to,
        limits: Limits::default(),
        stop,
    };
    let history = open(path, to)?;
    if !has(&history, "exec_hourly")? {
        return Ok(PerHour::default());
    }
    let who = Who::find(&history, subject, None)?;
    let names = names(&history)?;
    let (sql, range) = match who.hourly() {
        Some(filter) => (
            format!(
                "SELECT t, program_id, sum(count) FROM exec_hourly
                 WHERE t >= ?1 AND t < ?2 AND {filter} GROUP BY t, program_id"
            ),
            [from.div_euclid(HOUR) * HOUR, to],
        ),
        None => (
            format!(
                "SELECT t_us / 3600000000 * 3600, program_id, count(*) FROM execs
                 WHERE t_us >= ?1 AND t_us < ?2 AND {} GROUP BY 1, 2",
                who.execs()
            ),
            [from * US, to * US],
        ),
    };
    let mut hours: BTreeMap<i64, HashMap<&str, u64>> = BTreeMap::new();
    let mut totals: HashMap<&str, u64> = HashMap::new();
    let mut stmt = history.conn().prepare(&sql)?;
    let mut rows = stmt.query(range)?;
    while let Some(r) = rows.next()? {
        ask.check()?;
        let name = names.get(&r.get(1)?).map_or("Unnamed program", String::as_str);
        let count = number(r, 2)?;
        *hours.entry(r.get(0)?).or_default().entry(name).or_default() += count;
        *totals.entry(name).or_default() += count;
    }
    let mut top: Vec<(&str, u64)> = totals.into_iter().collect();
    top.sort_unstable_by_key(|&(name, n)| (std::cmp::Reverse(n), name));
    top.truncate(TOP);
    let hours = hours
        .into_iter()
        .map(|(t, by)| {
            let mut counts = vec![0; top.len() + 1];
            for (name, n) in by {
                counts[top.iter().position(|p| p.0 == name).unwrap_or(top.len())] += n;
            }
            Hour { t, counts }
        })
        .collect();
    Ok(PerHour {
        programs: top.into_iter().map(|p| p.0.to_owned()).collect(),
        hours,
    })
}

fn names(history: &History) -> Result<HashMap<i64, String>, Problem> {
    let mut stmt = history.conn().prepare("SELECT id, comm, exe FROM programs")?;
    let rows = stmt.query_map([], |r| {
        let (comm, exe): (String, String) = (r.get(1)?, r.get(2)?);
        Ok((r.get(0)?, clean(called(&comm, &exe))))
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Suggestion {
    pub subject: Subject,
    pub label: String,
    /// Programs started in the range, by which they are ordered.
    pub starts: u64,
}

/// Users, programs, units and sessions of the range whose name has `text` in it, each kind's busiest first.
pub fn subjects(
    path: &Path,
    text: &str,
    from: i64,
    to: i64,
    limits: Limits,
    stop: &Stop,
) -> Result<Vec<Suggestion>, Problem> {
    let people = logs::People::default();
    let person = |uid| people.of([uid]).remove(&uid);
    suggest(path, text, &Ask { from, to, limits, stop }, &person)
}

pub(super) fn suggest(
    path: &Path,
    text: &str,
    ask: &Ask,
    person: &dyn Fn(u32) -> Option<String>,
) -> Result<Vec<Suggestion>, Problem> {
    let history = open(path, ask.to)?;
    if !has(&history, "exec_hourly")? {
        return Ok(Vec::new());
    }
    let mut stmt = history.conn().prepare(
        "SELECT uid, program_id, u.name, sum(count) FROM exec_hourly LEFT JOIN units u ON u.id = unit_id
         WHERE t >= ?1 AND t < ?2 GROUP BY uid, program_id, unit_id",
    )?;
    let mut rows = stmt.query([ask.from.div_euclid(HOUR) * HOUR, ask.to])?;
    let mut users: HashMap<u32, u64> = HashMap::new();
    let mut programs: HashMap<i64, u64> = HashMap::new();
    let mut units: HashMap<String, u64> = HashMap::new();
    while let Some(r) = rows.next()? {
        ask.check()?;
        let n = number(r, 3)?;
        if let Ok(uid) = u32::try_from(r.get::<_, i64>(0)?) {
            *users.entry(uid).or_default() += n;
        }
        *programs.entry(r.get(1)?).or_default() += n;
        if let Some(unit) = r.get::<_, Option<String>>(2)? {
            *units.entry(unit).or_default() += n;
        }
    }
    let names = names(&history)?;
    let mut by_name: HashMap<&str, u64> = HashMap::new();
    for (id, n) in programs {
        if let Some(name) = names.get(&id) {
            *by_name.entry(name).or_default() += n;
        }
    }
    let wanted = text.trim().to_lowercase();
    let users = users.into_iter().map(|(uid, starts)| Suggestion {
        subject: Subject::User(uid),
        label: person(uid).unwrap_or_else(|| uid.to_string()),
        starts,
    });
    let programs = by_name.into_iter().map(|(name, starts)| Suggestion {
        subject: Subject::Program(name.to_owned()),
        label: name.to_owned(),
        starts,
    });
    let (mut sessions, mut others) = (Vec::new(), Vec::new());
    for (unit, starts) in units {
        match unit.strip_prefix("session-").and_then(|u| u.strip_suffix(".scope")) {
            Some(id) => sessions.push(Suggestion {
                subject: Subject::Session(id.to_owned()),
                label: format!("Session {id}"),
                starts,
            }),
            None => others.push(Suggestion {
                label: clean(&unit),
                subject: Subject::Unit(unit),
                starts,
            }),
        }
    }
    let mut out = Vec::new();
    for mut kind in [users.collect(), programs.collect(), others, sessions] {
        kind.retain(|s: &Suggestion| s.label.to_lowercase().contains(&wanted));
        kind.sort_by(|a, b| b.starts.cmp(&a.starts).then_with(|| a.label.cmp(&b.label)));
        kind.truncate(ask.limits.suggestions);
        out.extend(kind);
    }
    Ok(out)
}
