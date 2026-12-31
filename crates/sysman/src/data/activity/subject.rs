use std::collections::HashSet;

use rusqlite::{OptionalExtension, params};

use super::{Problem, Subject, US, base, has};
use crate::data::history::History;

/// A process's start is read from the clock ticks and an exec's time from the clock, which differ a little.
const START_SLACK_S: i64 = 2;

/// The subject as the history's tables name it.
pub(super) struct Who {
    pub subject: Subject,
    /// The name of a user.
    pub user: Option<String>,
    /// Rows of `programs` that are the program.
    pub programs: HashSet<i64>,
    pub unit: Option<String>,
    pub unit_id: Option<i64>,
    /// From and until, in microseconds, of a process.
    pub window: (i64, i64),
}

impl Who {
    pub fn find(history: &History, subject: &Subject, user: Option<String>) -> Result<Self, Problem> {
        let mut who = Self {
            subject: subject.clone(),
            user: None,
            programs: HashSet::new(),
            unit: None,
            unit_id: None,
            window: (i64::MIN, i64::MAX),
        };
        match subject {
            Subject::User(uid) => who.user = Some(user.unwrap_or_else(|| uid.to_string())),
            Subject::Program(program) => who.programs = programs(history, program)?,
            Subject::Unit(name) => who.unit = Some(name.clone()),
            Subject::Session(id) => who.unit = Some(format!("session-{id}.scope")),
            Subject::Process { pid, start } => who.window = window(history, *pid, *start)?,
            Subject::Everything => {}
        }
        if let Some(name) = &who.unit
            && has(history, "units")?
        {
            let sql = "SELECT id FROM units WHERE name = ?1";
            who.unit_id = history.conn().query_row(sql, [name], |r| r.get(0)).optional()?;
        }
        Ok(who)
    }

    /// What picks the subject's rows of `exec_hourly`, which know no processes.
    pub fn hourly(&self) -> Option<String> {
        Some(match &self.subject {
            Subject::User(uid) => format!("uid = {uid}"),
            Subject::Program(_) => {
                let ids: Vec<String> = self.programs.iter().map(i64::to_string).collect();
                format!("program_id IN ({})", ids.join(","))
            }
            Subject::Unit(_) | Subject::Session(_) => match self.unit_id {
                Some(id) => format!("unit_id = {id}"),
                None => "0".into(),
            },
            Subject::Everything => "1".into(),
            Subject::Process { .. } => return None,
        })
    }

    /// What picks the subject's rows of `execs`.
    pub fn execs(&self) -> String {
        match (&self.subject, self.hourly()) {
            (Subject::Process { pid, start }, _) => format!(
                // one that had ended by then had the PID before
                "pid = {pid} AND t_us >= {} AND t_us < {} AND (t_end_us IS NULL OR t_end_us >= {})",
                self.window.0,
                self.window.1,
                start * US
            ),
            (_, Some(sql)) => sql,
            (_, None) => "0".into(),
        }
    }
}

fn programs(history: &History, wanted: &str) -> Result<HashSet<i64>, Problem> {
    if !has(history, "programs")? {
        return Ok(HashSet::new());
    }
    let mut stmt = history.conn().prepare("SELECT id, exe, comm FROM programs")?;
    let rows = stmt.query_map([], |r| {
        Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?))
    })?;
    let mut ids = HashSet::new();
    for row in rows {
        let (id, exe, comm) = row?;
        let is = match wanted.starts_with('/') {
            true => exe == wanted,
            false => comm == wanted || base(&exe) == wanted,
        };
        if is {
            ids.insert(id);
        }
    }
    Ok(ids)
}

/// From its start until it exited, or the PID went to another.
fn window(history: &History, pid: u32, start: i64) -> Result<(i64, i64), Problem> {
    let from = (start - START_SLACK_S) * US;
    let mut until = i64::MAX;
    if has(history, "procs")? {
        let sql = "SELECT min(start_time) FROM procs WHERE pid = ?1 AND start_time > ?2";
        let next: Option<i64> = history.conn().query_row(sql, params![pid, start], |r| r.get(0))?;
        until = next.map_or(until, |next| next * US);
    }
    if has(history, "execs")? {
        // by time, as that is the table's key; the first exit is its end
        let sql = "SELECT t_end_us FROM execs WHERE t_us >= ?1 AND t_us < ?2 AND pid = ?3
                   AND status IS NOT NULL AND t_end_us >= ?4 ORDER BY t_us LIMIT 1";
        let exit: Option<i64> = history
            .conn()
            .query_row(sql, params![from, until, pid, start * US], |r| r.get(0))
            .optional()?;
        until = exit.map_or(until, |end| until.min(end + 1));
    }
    Ok((from, until))
}
