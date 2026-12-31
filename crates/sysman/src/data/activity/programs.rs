use std::collections::HashMap;

use rusqlite::params;
use schema::activity::{Activity as Recording, ActivityState, Lost};

use super::subject::Who;
use super::{Ask, Ended, Gather, Lane, LaneKind, Leads, Mark, Problem, US, Why, called, has, number};
use crate::data::history::History;

const HOUR: i64 = 3600;
/// Beyond this many starts the hourly counts are read, as walking them would take too long.
const WALK_MOST: u64 = 200_000;
const CHECK_EVERY: u64 = 4096;

pub(super) fn lane(history: &History, who: &Who, ask: &Ask, recording: Option<&Recording>) -> Result<Lane, Problem> {
    if !has(history, "execs")? || !has(history, "exec_hourly")? {
        let mut lane = Gather::new(ask.from, ask.to, &ask.limits, 1).lane(LaneKind::Programs);
        lane.limit = Some(Why::TooOld);
        return Ok(lane);
    }
    let since = since(history)?;
    let hourly = who.hourly();
    let estimate = match &hourly {
        Some(filter) => {
            let sql = format!("SELECT coalesce(sum(count), 0) FROM exec_hourly WHERE t >= ?1 AND t < ?2 AND {filter}");
            let from = ask.from.div_euclid(HOUR) * HOUR;
            history.conn().query_row(&sql, [from, ask.to], |r| number(r, 0))?
        }
        None => 0,
    };
    let mut lane = match &hourly {
        Some(filter) if estimate > WALK_MOST.max(ask.limits.marks as u64) => from_hours(history, filter, ask)?,
        _ => from_starts(history, who, ask)?,
    };
    lane.since = since;
    say(&mut lane, ask, recording);
    if matches!(who.subject, super::Subject::Unit(_) | super::Subject::Session(_)) && lane.hourly_only {
        // the lighter recording does not look up units
        lane.limit.get_or_insert(Why::SubjectPartly);
    }
    Ok(lane)
}

fn since(history: &History) -> Result<Option<i64>, Problem> {
    let conn = history.conn();
    let program: Option<i64> = conn.query_row("SELECT min(t_us) FROM execs", [], |r| r.get(0))?;
    let hour: Option<i64> = conn.query_row(
        "SELECT min(first_us) FROM exec_hourly WHERE t = (SELECT min(t) FROM exec_hourly)",
        [],
        |r| r.get(0),
    )?;
    Ok(program.into_iter().chain(hour).min().map(|us| us.div_euclid(US)))
}

fn say(lane: &mut Lane, ask: &Ask, recording: Option<&Recording>) {
    let reason = |r: &Recording| r.reason.clone().unwrap_or_default();
    lane.limit = match recording {
        Some(r) => match r.state {
            ActivityState::On => None,
            ActivityState::Off => Some(Why::Off),
            ActivityState::Starting => Some(Why::Starting),
            ActivityState::Paused => Some(Why::Paused),
            ActivityState::Unsupported => Some(Why::Unsupported(reason(r))),
            ActivityState::Failed => Some(Why::Failed(reason(r))),
        },
        None => lane.since.is_none().then_some(Why::CollectorSilent),
    };
    match lane.since {
        Some(since) if ask.to <= since => lane.limit = Some(Why::NotKept(since)),
        None => {
            lane.limit.get_or_insert(Why::NeverRecorded);
        }
        Some(_) => {}
    }
    let Some(r) = recording else {
        return;
    };
    lane.hourly_only |= r.counts_only.iter().any(|&(from, to)| from < ask.to && to > ask.from);
    let running = r.since.is_some_and(|since| since < ask.to);
    lane.missed = Some(r.lost).filter(|lost| running && *lost != Lost::default());
}

fn from_hours(history: &History, filter: &str, ask: &Ask) -> Result<Lane, Problem> {
    let mut gather = Gather::new(ask.from, ask.to, &ask.limits, HOUR);
    let sql = format!(
        "SELECT t, sum(count), sum(failed) FROM exec_hourly
         WHERE t >= ?1 AND t < ?2 AND last_us >= ?3 AND first_us < ?4 AND {filter} GROUP BY t"
    );
    let mut stmt = history.conn().prepare(&sql)?;
    let hour = ask.from.div_euclid(HOUR) * HOUR;
    let mut rows = stmt.query(params![hour, ask.to, ask.from * US, ask.to * US])?;
    while let Some(r) = rows.next()? {
        ask.check()?;
        gather.counted(r.get::<_, i64>(0)? * US, number(r, 1)?, number(r, 2)?);
    }
    Ok(gather.lane(LaneKind::Programs))
}

/// The single programs, and of the hours beyond them what only the counts still have.
fn from_starts(history: &History, who: &Who, ask: &Ask) -> Result<Lane, Problem> {
    let mut gather = Gather::new(ask.from, ask.to, &ask.limits, 1);
    let filter = who.execs();
    let mut seen: HashMap<i64, (u64, u64)> = HashMap::new();
    let sql = format!(
        "SELECT t_us, pid, e.t_end_us, status, cmdline, exe, comm, u.name FROM execs e
         LEFT JOIN programs p ON p.id = program_id LEFT JOIN units u ON u.id = unit_id
         WHERE t_us >= ?1 AND t_us < ?2 AND {filter} ORDER BY t_us"
    );
    let mut stmt = history.conn().prepare(&sql)?;
    let mut rows = stmt.query([ask.from * US, ask.to * US])?;
    let mut n = 0;
    while let Some(r) = rows.next()? {
        n += 1;
        if n % CHECK_EVERY == 0 {
            ask.check()?;
        }
        let t_us: i64 = r.get(0)?;
        let status: Option<i64> = r.get(3)?;
        let ended = status.map(Ended::of_wait);
        let failed = u64::from(ended.is_some_and(Ended::failed));
        let hour = seen.entry(t_us.div_euclid(HOUR * US) * HOUR).or_default();
        hour.0 += 1;
        hour.1 += failed;
        let mut broken = None;
        gather.add(t_us, 1, failed, || {
            mark(r, t_us, ended).unwrap_or_else(|e| {
                broken = Some(e);
                Mark::new(t_us, "", "")
            })
        });
        if let Some(e) = broken {
            return Err(e.into());
        }
    }
    let mut only_counted = false;
    if let Some(filter) = who.hourly() {
        // an hour the range cuts has starts outside it, which are not missing ones
        for hour in [ask.from.div_euclid(HOUR) * HOUR, (ask.to - 1).div_euclid(HOUR) * HOUR] {
            if hour >= ask.from && hour + HOUR <= ask.to {
                continue;
            }
            let sql = format!(
                "SELECT count(*), coalesce(sum(coalesce(status, 0) <> 0), 0) FROM execs
                 WHERE t_us >= ?1 AND t_us < ?2 AND {filter}"
            );
            let whole = history.conn().query_row(&sql, [hour * US, (hour + HOUR) * US], |r| {
                Ok((number(r, 0)?, number(r, 1)?))
            })?;
            seen.insert(hour, whole);
        }
        let sql = format!(
            "SELECT t, sum(count), sum(failed) FROM exec_hourly
             WHERE t >= ?1 AND t < ?2 AND last_us >= ?3 AND first_us < ?4 AND {filter} GROUP BY t"
        );
        let mut stmt = history.conn().prepare(&sql)?;
        let hour = ask.from.div_euclid(HOUR) * HOUR;
        let mut rows = stmt.query(params![hour, ask.to, ask.from * US, ask.to * US])?;
        while let Some(r) = rows.next()? {
            let (t, count, failed) = (r.get::<_, i64>(0)?, number(r, 1)?, number(r, 2)?);
            let have = seen.get(&t).copied().unwrap_or_default();
            if count > have.0 {
                gather.counted(t * US, count - have.0, failed.saturating_sub(have.1));
                only_counted = true;
            }
        }
    }
    let mut lane = gather.lane(LaneKind::Programs);
    lane.hourly_only = only_counted;
    Ok(lane)
}

fn mark(r: &rusqlite::Row, t_us: i64, ended: Option<Ended>) -> rusqlite::Result<Mark> {
    let pid: u32 = r.get(1)?;
    let text = |i| r.get::<_, Option<String>>(i).map(Option::unwrap_or_default);
    let (cmdline, exe, comm, unit) = (text(4)?, text(5)?, text(6)?, r.get::<_, Option<String>>(7)?);
    let detail = if cmdline.is_empty() { &exe } else { &cmdline };
    Ok(Mark {
        end_us: r.get(2)?,
        ended,
        leads: Leads {
            process: Some((pid, t_us.div_euclid(US))),
            unit,
            ..Leads::default()
        },
        ..Mark::new(t_us, called(&comm, &exe), detail)
    })
}
