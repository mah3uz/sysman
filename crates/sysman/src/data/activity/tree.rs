use std::collections::{HashMap, HashSet};
use std::path::Path;

use rusqlite::{OptionalExtension, params};
use schema::startup::clean;

use super::subject::Who;
use super::{Ask, Ended, Limits, Problem, Subject, US, Why, base, called, has, open};
use crate::data::history::History;
use crate::data::logs::Stop;

const CHECK_EVERY: u64 = 4096;
/// The clocks of the kernel's two reports of one moment.
const SLACK_US: i64 = 10_000;
/// What a shell starts in this long after itself, and that is soon over, is its starting up.
const STARTUP_US: i64 = US;
const FOLD_FROM: usize = 5;
/// Looked at beyond the number shown, so that folding does not leave a short tree.
const COLLECT_TIMES: usize = 10;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Node {
    pub depth: usize,
    pub pid: u32,
    pub ppid: u32,
    pub t_us: i64,
    pub end_us: Option<i64>,
    /// Empty for a folded line.
    pub name: String,
    pub command: String,
    pub ended: Option<Ended>,
    /// The line stands for this many short programs, and of them this many that failed.
    pub folded: Option<(u64, u64)>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Tree {
    /// Each followed by what it started, oldest first.
    pub nodes: Vec<Node>,
    /// Too deep or too many to be among them.
    pub hidden: u64,
    pub limit: Option<Why>,
}

/// Who started what, for a process or a session. A program that only forked, and never started another, is not
/// recorded, so what it started has no parent.
pub fn tree(path: &Path, subject: &Subject, from: i64, to: i64, limits: Limits, stop: &Stop) -> Result<Tree, Problem> {
    let shells = std::fs::read_to_string("/etc/shells").unwrap_or_default();
    let shells = shells
        .lines()
        .map(str::trim)
        .filter(|l| l.starts_with('/'))
        .map(|l| base(l).to_owned())
        .collect();
    build(path, subject, &Ask { from, to, limits, stop }, &shells)
}

struct Found {
    parent: Option<usize>,
    node: Node,
    exe: String,
}

/// The last program seen under a PID that belongs to the tree.
#[derive(Clone, Copy)]
struct Slot {
    /// None for one beyond what is collected, whose descendants are counted only.
    at: Option<usize>,
    depth: usize,
    end: Option<i64>,
    /// It gave way to another program, and did not exit.
    replaced: bool,
}

pub(super) fn build(path: &Path, subject: &Subject, ask: &Ask, shells: &HashSet<String>) -> Result<Tree, Problem> {
    let mut tree = Tree::default();
    let root = match subject {
        Subject::Process { pid, .. } => Some(*pid),
        Subject::Session(_) => None,
        _ => {
            tree.limit = Some(Why::NotForSubject);
            return Ok(tree);
        }
    };
    let history = open(path, ask.to)?;
    if !has(&history, "execs")? {
        tree.limit = Some(Why::TooOld);
        return Ok(tree);
    }
    let who = Who::find(&history, subject, None)?;
    let (window_from, window_to) = who.window;
    let from = match root {
        Some(_) => window_from.min(ask.from * US),
        None => ask.from * US,
    };
    let most = ask.limits.tree_nodes.saturating_mul(COLLECT_TIMES);
    let mut found: Vec<Found> = Vec::new();
    let mut alive: HashMap<u32, Slot> = HashMap::new();
    if let Subject::Process { pid, start } = subject
        && let Some(node) = never_started_anything(&history, &who, *pid, *start)?
    {
        alive.insert(
            *pid,
            Slot {
                at: Some(0),
                depth: 0,
                end: Some(window_to),
                replaced: false,
            },
        );
        found.push(node);
    }

    let mut stmt = history.conn().prepare(
        "SELECT t_us, pid, ppid, t_end_us, status, unit_id FROM execs WHERE t_us >= ?1 AND t_us < ?2 ORDER BY t_us, pid",
    )?;
    let mut rows = stmt.query([from, ask.to * US])?;
    let mut n = 0;
    while let Some(r) = rows.next()? {
        n += 1;
        if n % CHECK_EVERY == 0 {
            ask.check()?;
        }
        let (t, pid, ppid): (i64, u32, u32) = (r.get(0)?, r.get(1)?, r.get(2)?);
        let (end, status): (Option<i64>, Option<i64>) = (r.get(3)?, r.get(4)?);
        let lives_at = |slot: &&Slot| slot.end.is_none_or(|end| end.saturating_add(SLACK_US) >= t);
        // the same process going on as another program
        let before = alive
            .get(&pid)
            .filter(|s| s.replaced && s.end.is_some_and(|end| (end - t).abs() <= SLACK_US));
        let parent = before.or_else(|| alive.get(&ppid).filter(lives_at)).copied();
        let is_root = parent.is_none()
            && match root {
                Some(root) => {
                    pid == root && t >= window_from && t < window_to && end.is_none_or(|end| end >= window_from)
                }
                None => who.unit_id == Some(r.get(5)?),
            };
        let depth = match parent {
            Some(parent) => parent.depth + 1,
            None if is_root => 0,
            None => {
                alive.remove(&pid);
                continue;
            }
        };
        let parent = parent.and_then(|p| p.at);
        let at = (found.len() < most && depth <= ask.limits.tree_depth && (depth == 0 || parent.is_some()))
            .then_some(found.len());
        alive.insert(
            pid,
            Slot {
                at,
                depth,
                end,
                replaced: status.is_none() && end.is_some(),
            },
        );
        if at.is_none() {
            tree.hidden += 1;
            continue;
        }
        found.push(Found {
            parent,
            exe: String::new(),
            node: Node {
                depth,
                pid,
                ppid,
                t_us: t,
                end_us: end,
                name: String::new(),
                command: String::new(),
                ended: status.map(Ended::of_wait),
                folded: None,
            },
        });
    }
    name(&history, &mut found)?;
    ask.check()?;
    order(found, shells, ask.limits.tree_nodes, &mut tree);
    Ok(tree)
}

/// A process that was running already has no row in `execs`, and the process history knows it.
fn never_started_anything(history: &History, who: &Who, pid: u32, start: i64) -> Result<Option<Found>, Problem> {
    let conn = history.conn();
    let sql = format!(
        "SELECT EXISTS (SELECT 1 FROM execs WHERE t_us >= ?1 AND t_us < ?2 AND {})",
        who.execs()
    );
    // only near its start, as a later one is a program it went on as
    let near = [who.window.0, (start * US).saturating_add(US * 2)];
    if conn.query_row(&sql, near, |r| r.get::<_, bool>(0))? || !has(history, "procs")? {
        return Ok(None);
    }
    let sql = "SELECT comm, cmdline FROM procs WHERE pid = ?1 AND start_time = ?2";
    let found: Option<(String, Option<String>)> = conn
        .query_row(sql, params![pid, start], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()?;
    Ok(found.map(|(comm, command)| Found {
        parent: None,
        exe: String::new(),
        node: Node {
            depth: 0,
            pid,
            ppid: 0,
            t_us: start * US,
            end_us: None,
            name: clean(&comm),
            command: clean(&command.unwrap_or_default()),
            ended: None,
            folded: None,
        },
    }))
}

fn name(history: &History, found: &mut [Found]) -> Result<(), Problem> {
    let mut stmt = history.conn().prepare(
        "SELECT cmdline, exe, comm FROM execs LEFT JOIN programs ON id = program_id WHERE t_us = ?1 AND pid = ?2",
    )?;
    for f in found {
        let mut rows = stmt.query(params![f.node.t_us, f.node.pid])?;
        let Some(r) = rows.next()? else {
            continue;
        };
        let text = |i| r.get::<_, Option<String>>(i).map(Option::unwrap_or_default);
        let (command, exe, comm) = (text(0)?, text(1)?, text(2)?);
        f.node.name = clean(called(&comm, &exe));
        f.node.command = clean(if command.is_empty() { &exe } else { &command });
        f.exe = exe;
    }
    Ok(())
}

/// Puts them in the order of a tree, folding what shells ran to start up.
fn order(found: Vec<Found>, shells: &HashSet<String>, most: usize, tree: &mut Tree) {
    let mut children: Vec<Vec<usize>> = vec![Vec::new(); found.len()];
    let mut roots = Vec::new();
    for (i, f) in found.iter().enumerate() {
        match f.parent {
            Some(p) => children[p].push(i),
            None => roots.push(i),
        }
    }
    let mut todo: Vec<Result<usize, Node>> = roots.into_iter().rev().map(Ok).collect();
    while let Some(next) = todo.pop() {
        let (node, after) = match next {
            Ok(i) => {
                let f = &found[i];
                let mut kids: Vec<Result<usize, Node>> = Vec::new();
                let shell = shells.contains(&f.node.name) || shells.contains(base(&f.exe));
                let until = f.node.t_us + STARTUP_US;
                let soon: Vec<Option<(u64, u64, i64)>> = children[i]
                    .iter()
                    .map(|&c| shell.then(|| over_by(&found, &children, c, until)).flatten())
                    .collect();
                let count: u64 = soon.iter().flatten().map(|s| s.0).sum();
                let mut folded: Option<Node> = None;
                for (&c, soon) in children[i].iter().zip(soon) {
                    match soon.filter(|_| count >= FOLD_FROM as u64) {
                        Some((n, failed, end)) => {
                            let line = folded.get_or_insert_with(|| {
                                kids.push(Err(found[c].node.clone()));
                                Node {
                                    name: String::new(),
                                    command: String::new(),
                                    ended: None,
                                    folded: Some((0, 0)),
                                    end_us: Some(0),
                                    ..found[c].node.clone()
                                }
                            });
                            let sum = line.folded.get_or_insert_default();
                            (sum.0, sum.1) = (sum.0 + n, sum.1 + failed);
                            line.end_us = line.end_us.max(Some(end));
                        }
                        None => kids.push(Ok(c)),
                    }
                }
                // the place was held by the first of the folded ones
                if let Some(line) = folded
                    && let Some(place) = kids.iter_mut().find(|k| k.is_err())
                {
                    *place = Err(line);
                }
                (f.node.clone(), kids)
            }
            Err(node) => (node, Vec::new()),
        };
        if tree.nodes.len() < most {
            tree.nodes.push(node);
        } else {
            tree.hidden += node.folded.map_or(1, |f| f.0);
        }
        todo.extend(after.into_iter().rev());
    }
}

/// How many, how many of them failed and when the last ended, if `i` and all it started were over by `until`.
fn over_by(found: &[Found], children: &[Vec<usize>], i: usize, until: i64) -> Option<(u64, u64, i64)> {
    let node = &found[i].node;
    let end = node.end_us.filter(|&end| end <= until)?;
    let mut sum = (1, u64::from(node.ended.is_some_and(Ended::failed)), end);
    for &c in &children[i] {
        let (n, failed, end) = over_by(found, children, c, until)?;
        sum = (sum.0 + n, sum.1 + failed, sum.2.max(end));
    }
    Some(sum)
}
