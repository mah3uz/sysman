use std::collections::HashMap;
use std::net::IpAddr;

use rusqlite::types::ValueRef;

use super::subject::Who;
use super::{
    Ask, Connection, Gather, Lane, LaneKind, Leads, Mark, Problem, Subject, UNNAMED, US, Why, called, has, number,
};
use crate::charts::format::{bytes, plural};
use crate::data::conn_history::{HOUR, MINUTES_S};
use crate::data::desktop::Behind;
use crate::data::history::History;

const CHECK_EVERY: u64 = 4096;

struct Owner {
    uid: Option<u32>,
    program: Option<String>,
    unit: Option<String>,
    behind: Option<Behind>,
}

pub(super) fn lane(history: &History, who: &Who, ask: &Ask) -> Result<Lane, Problem> {
    let mut gather = Gather::new(ask.from, ask.to, &ask.limits, 1);
    let none = |gather: Gather, why| {
        let mut lane = gather.lane(LaneKind::Connections);
        lane.limit = Some(why);
        Ok(lane)
    };
    if !has(history, "conn_owners")? {
        return none(gather, Why::TooOld);
    }
    if matches!(who.subject, Subject::Process { .. }) {
        return none(gather, Why::NotForSubject);
    }
    let conn = history.conn();
    let oldest = |table: &str| -> Result<Option<i64>, Problem> {
        Ok(conn.query_row(&format!("SELECT min(t) FROM {table}"), [], |r| r.get(0))?)
    };
    let (minutes, hours) = (oldest("conn_1m")?, oldest("conn_hourly")?);
    let since = minutes.into_iter().chain(hours).min();
    let fine = ask.to - ask.from <= MINUTES_S && minutes.is_some_and(|m| m <= ask.from.max(since.unwrap_or(m) + HOUR));
    let (table, step) = if fine { ("conn_1m", 60) } else { ("conn_hourly", HOUR) };
    let owners = owners(history, who)?;
    let sql = format!(
        "SELECT t, owner_id, dir, remote, port, count, failed, rx, tx FROM {table}
         WHERE t >= ?1 AND t < ?2 ORDER BY t"
    );
    let mut stmt = conn.prepare(&sql)?;
    let mut rows = stmt.query([ask.from.div_euclid(step) * step, ask.to])?;
    let mut n = 0;
    while let Some(r) = rows.next()? {
        n += 1;
        if n % CHECK_EVERY == 0 {
            ask.check()?;
        }
        let Some(owner) = owners.get(&r.get(1)?) else {
            continue;
        };
        let (t, count, failed): (i64, u64, u64) = (r.get(0)?, number(r, 5)?, number(r, 6)?);
        let remote = address(r.get_ref(3)?);
        let port: u16 = r.get(4)?;
        let (dir, rx, tx): (String, u64, u64) = (r.get(2)?, number(r, 7)?, number(r, 8)?);
        gather.add(t * US, count, failed, || {
            let name = owner.program.as_deref().or(owner.unit.as_deref());
            let other = remote.map_or_else(|| "several addresses".into(), |a| a.to_string());
            let way = if dir == "in" { "from" } else { "to" };
            Mark {
                end_us: Some((t + step) * US),
                count,
                leads: Leads {
                    connection: Some(Connection {
                        t,
                        remote,
                        port,
                        uid: owner.uid,
                        program: owner.program.clone(),
                    }),
                    behind: owner.behind.clone(),
                    unit: owner.unit.clone(),
                    ..Leads::default()
                },
                ..Mark::new(
                    t * US,
                    format!("{} {way} {other} port {port}", name.unwrap_or("Unknown program")),
                    detail(count, failed, rx, tx),
                )
            }
        });
    }
    let mut lane = gather.lane(LaneKind::Connections);
    lane.since = since;
    lane.limit = match since {
        None => Some(Why::NeverRecorded),
        Some(since) if ask.to <= since => Some(Why::NotKept(since)),
        Some(_) => None,
    };
    Ok(lane)
}

fn detail(count: u64, failed: u64, rx: u64, tx: u64) -> String {
    let mut parts = vec![plural(count as usize, "connection", "connections")];
    if failed > 0 {
        parts.push(format!("{failed} failed"));
    }
    parts.push(format!("{} received", bytes(rx as f64)));
    parts.push(format!("{} sent", bytes(tx as f64)));
    parts.join(", ")
}

fn owners(history: &History, who: &Who) -> Result<HashMap<i64, Owner>, Problem> {
    let mut stmt = history.conn().prepare(
        "SELECT o.id, o.uid, o.program_id, u.name, p.exe, p.comm FROM conn_owners o
         LEFT JOIN units u ON u.id = o.unit_id LEFT JOIN programs p ON p.id = o.program_id",
    )?;
    let mut rows = stmt.query([])?;
    let mut owners = HashMap::new();
    while let Some(r) = rows.next()? {
        let uid = u32::try_from(r.get::<_, i64>(1)?).ok();
        let unit: Option<String> = r.get(3)?;
        let program = r.get::<_, Option<String>>(4)?.zip(r.get::<_, Option<String>>(5)?);
        let is = match &who.subject {
            Subject::Everything => true,
            Subject::User(wanted) => uid == Some(*wanted),
            Subject::Program(_) => who.programs.contains(&r.get(2)?),
            Subject::Unit(_) | Subject::Session(_) => unit == who.unit,
            Subject::Process { .. } => false,
        };
        if is {
            let behind = match &program {
                Some((exe, comm)) => (called(comm, exe) != UNNAMED).then(|| Behind::Program {
                    name: called(comm, exe).to_owned(),
                    exe: exe.clone(),
                }),
                None => unit.clone().map(Behind::Unit),
            };
            let program = program.map(|(exe, comm)| called(&comm, &exe).to_owned());
            owners.insert(
                r.get(0)?,
                Owner {
                    uid,
                    program,
                    unit,
                    behind,
                },
            );
        }
    }
    Ok(owners)
}

fn address(value: ValueRef) -> Option<IpAddr> {
    let bytes = value.as_blob().ok()?;
    if let Ok(v4) = <[u8; 4]>::try_from(bytes) {
        return Some(v4.into());
    }
    <[u8; 16]>::try_from(bytes)
        .ok()
        .map(|v6| IpAddr::from(v6).to_canonical())
}
