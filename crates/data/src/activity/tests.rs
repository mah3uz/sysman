use std::collections::HashSet;
use std::path::{Path, PathBuf};

use jiff::tz::TimeZone;
use journal::Entry;
use rusqlite::{Connection, params};
use schema::activity::{Activity as Recording, ActivityState, Lost};
use store::{Kind, Readings};

use super::*;

/// In the past, so that no read asks a running collector to write; on an hour.
const T: i64 = 1_700_000_000 / 3600 * 3600;
const S: i64 = 1_000_000;

struct History {
    _dir: tempfile::TempDir,
    path: PathBuf,
    conn: Connection,
}

fn history() -> History {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("history.db");
    let conn = Connection::open(&path).unwrap();
    conn.execute_batch(schema::db::SCHEMA).unwrap();
    let tx = conn.unchecked_transaction().unwrap();
    store::set_aside(&tx).unwrap();
    tx.commit().unwrap();
    conn.execute_batch(
        "INSERT INTO programs VALUES (1, '/usr/bin/make', 'make'), (2, '/usr/bin/cc', 'cc'),
         (3, '/usr/bin/bash', 'bash'), (4, '/usr/bin/curl', 'curl');
         INSERT INTO units VALUES (1, 'session-3.scope'), (2, 'web.service');",
    )
    .unwrap();
    History { _dir: dir, path, conn }
}

/// (second, pid, ppid, uid, program, unit, end second, wait status)
type Run = (i64, u32, u32, u32, i64, i64, Option<i64>, Option<i64>);

impl History {
    /// The single program, and its count in its hour.
    fn ran(&self, run: Run) {
        let (t, pid, ppid, uid, program, unit, end, status) = run;
        self.conn
            .execute(
                "INSERT INTO execs VALUES (?1, ?2, ?3, ?4, ?5, 0, ?6, 'run ' || ?2, ?7, ?8)",
                params![t * S, pid, ppid, uid, program, unit, end.map(|e| e * S), status],
            )
            .unwrap();
        self.counted(t, uid, program, unit, 1, u64::from(status.is_some_and(|s| s != 0)));
    }

    fn counted(&self, t: i64, uid: u32, program: i64, unit: i64, count: u64, failed: u64) {
        self.conn
            .execute(
                "INSERT INTO exec_hourly VALUES (?1, ?2, ?3, 0, ?4, ?5, ?6, ?7, ?7)
                 ON CONFLICT DO UPDATE SET count = count + ?5, failed = failed + ?6,
                   first_us = min(first_us, ?7), last_us = max(last_us, ?7)",
                params![t / 3600 * 3600, uid, program, unit, count as i64, failed as i64, t * S],
            )
            .unwrap();
    }

    fn sql(&self, sql: &str) {
        self.conn.execute_batch(sql).unwrap();
    }

    fn event(&self, t: i64, kind: &str, key: &str, data: &str) {
        self.conn
            .execute(
                "INSERT INTO events VALUES (?1, ?2, ?3, NULL, ?2 || ' ' || ?3, ?4)",
                params![t, kind, key, data],
            )
            .unwrap();
    }

    /// Samples of the collector for every minute of these.
    fn sampled(&mut self, spans: &[(i64, i64)]) {
        self.sql("INSERT OR IGNORE INTO series VALUES (1, '/cpu/total_pct')");
        let tx = self.conn.transaction().unwrap();
        let mut minutes = Readings::new(Kind::Minute);
        for &(from, to) in spans {
            for t in (from..to).step_by(60) {
                minutes.push(1, t, &[1.0.into(), 1.0.into(), 1.0.into(), 1i64.into()]);
            }
        }
        store::append(&tx, minutes).unwrap();
        tx.commit().unwrap();
    }
}

fn entry(t: i64, writer: &[(&str, &str)], message: &str) -> Entry {
    let mut e = Entry {
        t_us: (t * S) as u64,
        fields: writer.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(),
    };
    e.fields.insert("MESSAGE".into(), message.into());
    e.fields.insert("__CURSOR".into(), format!("s={t}"));
    e
}

const SSHD: &[(&str, &str)] = &[("_UID", "0"), ("_EXE", "/usr/lib/ssh/sshd-session"), ("_PID", "900")];
const SUDO: &[(&str, &str)] = &[("_UID", "1000"), ("_EXE", "/usr/bin/sudo"), ("_PID", "901")];
const USERADD: &[(&str, &str)] = &[("_UID", "0"), ("_EXE", "/usr/bin/useradd"), ("_PID", "902")];

fn journal() -> Vec<Entry> {
    vec![
        entry(
            T + 40,
            USERADD,
            "new user: name=eve, UID=1002, GID=1002, home=/home/eve, shell=/bin/bash, from=none",
        ),
        entry(
            T + 20,
            SUDO,
            "alex : TTY=pts/0 ; PWD=/ ; USER=root ; COMMAND=/usr/bin/curl --password=hunter2secret http://a",
        ),
        entry(
            T + 10,
            SSHD,
            "Accepted publickey for sam from 192.0.2.7 port 5000 ssh2: ED25519 SHA256:x",
        ),
    ]
}

fn read_with(
    path: &Path,
    subject: Subject,
    (from, to): (i64, i64),
    recording: Option<&Recording>,
    marks: usize,
    lines: Vec<Entry>,
) -> Result<Activity, Problem> {
    let machine = Machine {
        person: &|uid| Some(if uid == 1000 { "alex" } else { "sam" }.to_string()),
        is_user: &|name| matches!(name, "alex" | "sam" | "root"),
        journal: &|_, _, _| signins::Read {
            entries: lines.clone(),
            since: Some(T - 1000),
            limit: None,
        },
    };
    let stop = Stop::default();
    let ask = Ask {
        from,
        to,
        limits: Limits {
            marks,
            ..Limits::default()
        },
        stop: &stop,
    };
    read_from(&machine, path, &subject, &ask, recording)
}

fn on() -> Recording {
    Recording {
        state: ActivityState::On,
        since: Some(T - 1000),
        ..Recording::default()
    }
}

fn everything(h: &History, subject: Subject) -> Activity {
    read_with(&h.path, subject, (T, T + 3600), Some(&on()), 500, journal()).unwrap()
}

fn titles(a: &Activity, kind: LaneKind) -> Vec<&str> {
    a.lane(kind).marks.iter().map(|m| m.title.as_str()).collect()
}

fn busy() -> History {
    let h = history();
    h.ran((T + 5, 100, 1, 1000, 1, 1, Some(T + 9), Some(0)));
    h.ran((T + 6, 101, 100, 1000, 2, 1, Some(T + 7), Some(1 << 8)));
    h.ran((T + 30, 200, 1, 1001, 1, 2, Some(T + 31), Some(9)));
    h.sql(
        "INSERT INTO conn_owners VALUES (1, 1000, 1, 4), (2, 1001, 2, 4);
         INSERT INTO conn_hourly VALUES (0, 1, 'out', 'tcp', x'c0000201', 443, 1, 0, 1, 1, 0, NULL);
         DELETE FROM conn_hourly;",
    );
    for (table, t) in [("conn_1m", T + 60), ("conn_hourly", T)] {
        h.sql(&format!(
            "INSERT INTO {table} VALUES ({t}, 1, 'out', 'tcp', x'c0000201', 443, 2, 1, 10, 20, 0, NULL),
             ({t}, 2, 'out', 'tcp', x'c0000202', 80, 1, 0, 1, 1, 0, NULL)"
        ));
    }
    h.event(
        T + 50,
        "account",
        "key_added:alex:x",
        r#"{"change":"key_added","account":"alex"}"#,
    );
    h.event(
        T + 40,
        "account",
        "added:eve:",
        r#"{"change":"added","account":"eve","by":"root"}"#,
    );
    h.event(
        T + 60,
        "crash",
        "cc",
        r#"{"comm":"cc","pid":101,"unit":"session-3.scope","count":1}"#,
    );
    h.event(T + 61, "oom", "k", r#"{"comm":"make","pid":200,"unit":"web.service"}"#);
    h.event(
        T + 70,
        "packages",
        "p",
        r#"{"requested_by":"alex (1000)","command":"pacman -S cc","changes":[{"name":"cc"}]}"#,
    );
    h
}

#[test]
fn every_lane_has_what_happened() {
    // a lane left empty would read as "nothing happened"
    let h = busy();
    let a = everything(&h, Subject::Everything);
    assert_eq!(titles(&a, LaneKind::SignIns), ["Signed in"]);
    assert_eq!(titles(&a, LaneKind::Rights), ["sudo as root"]);
    assert_eq!(titles(&a, LaneKind::Programs), ["make", "cc", "make"]);
    assert_eq!(
        titles(&a, LaneKind::Connections),
        ["curl to 192.0.2.1 port 443", "curl to 192.0.2.2 port 80"]
    );
    // the collector's record of the new account and the journal's line are one change
    assert_eq!(
        titles(&a, LaneKind::Accounts),
        ["Account added", "account key_added:alex:x"]
    );
    assert_eq!(titles(&a, LaneKind::Crashes), ["crash cc", "oom k"]);
    assert_eq!(titles(&a, LaneKind::Packages), ["packages p"]);
    for lane in &a.lanes {
        let count: u64 = lane.marks.iter().map(|m| m.count).sum();
        assert!(lane.total == count && lane.since.is_some(), "{lane:?}");
    }

    let cc = &a.lane(LaneKind::Programs).marks[1];
    assert_eq!((cc.ended, cc.end_us), (Some(Ended::Code(1)), Some((T + 7) * S)));
    assert_eq!(cc.leads.process, Some((101, T + 6)));
    assert_eq!(cc.leads.unit.as_deref(), Some("session-3.scope"));
    assert_eq!(a.lane(LaneKind::Programs).marks[2].ended, Some(Ended::Signal(9)));
    assert_eq!(
        a.lane(LaneKind::SignIns).marks[0].leads.line,
        Some(format!("s={}", T + 10))
    );
    let link = a.lane(LaneKind::Connections).marks[0].leads.connection.clone().unwrap();
    assert_eq!((link.port, link.uid), (443, Some(1000)));
}

#[test]
fn a_mark_has_the_name_of_its_own_program_or_of_none() {
    // the card of another program beside a name tells a lie faster than its words can correct it
    let h = busy();
    h.sql(&format!(
        "INSERT INTO conn_owners VALUES (8, 1000, 2, 0), (9, 1000, 0, 0);
         INSERT INTO conn_1m VALUES ({0}, 8, 'out', 'tcp', x'c0000203', 443, 1, 0, 1, 1, 0, NULL),
           ({0}, 9, 'out', 'tcp', x'c0000204', 443, 1, 0, 1, 1, 0, NULL);",
        T + 180
    ));
    h.event(T + 62, "crash", "x", r#"{"pid":100}"#);
    let a = everything(&h, Subject::Everything);
    let whose = |kind| a.lane(kind).marks.iter().map(|m| who(kind, m)).collect::<Vec<_>>();
    let program = |name, exe| Some(Who::Program(Program::new(name, exe)));
    assert_eq!(whose(LaneKind::Programs)[0], program("make", "run 100"));
    let links = whose(LaneKind::Connections);
    assert_eq!(links[0], program("curl", "/usr/bin/curl"));
    assert!(links.contains(&Some(Who::Unit("web.service"))) && links.contains(&None));
    assert_eq!(whose(LaneKind::Crashes), [program("cc", ""), program("make", ""), None]);
    for of_people in [
        LaneKind::SignIns,
        LaneKind::Rights,
        LaneKind::Accounts,
        LaneKind::Packages,
    ] {
        assert!(whose(of_people).iter().all(Option::is_none), "{of_people:?}");
    }

    assert_eq!(ran(UNNAMED, ""), None);
    let spaced = ran("main", "/opt/git tools/main").unwrap();
    assert_eq!(spaced.cmdline, "", "its folder is not what runs");
}

#[test]
fn a_user_does_not_get_anothers_marks() {
    // the same program, run by two people: one must not answer for the other
    let h = busy();
    let alex = everything(&h, Subject::User(1000));
    assert_eq!(titles(&alex, LaneKind::Programs), ["make", "cc"]);
    assert!(titles(&alex, LaneKind::SignIns).is_empty(), "sam signed in");
    assert_eq!(titles(&alex, LaneKind::Rights), ["sudo as root"]);
    assert_eq!(titles(&alex, LaneKind::Connections), ["curl to 192.0.2.1 port 443"]);
    assert_eq!(titles(&alex, LaneKind::Accounts), ["account key_added:alex:x"]);
    assert_eq!(titles(&alex, LaneKind::Packages), ["packages p"]);
    let sam = everything(&h, Subject::User(1001));
    assert_eq!(titles(&sam, LaneKind::SignIns), ["Signed in"]);
    assert!(titles(&sam, LaneKind::Rights).is_empty() && titles(&sam, LaneKind::Packages).is_empty());
    assert_eq!(sam.lane(LaneKind::Programs).total, 1);
}

#[test]
fn a_program_a_unit_and_a_session_get_their_own() {
    let h = busy();
    let make = everything(&h, Subject::Program("/usr/bin/make".into()));
    assert_eq!(titles(&make, LaneKind::Programs), ["make", "make"]);
    assert_eq!(titles(&make, LaneKind::Crashes), ["oom k"]);
    assert_eq!(make.lane(LaneKind::Connections).total, 0);
    let curl = everything(&h, Subject::Program("curl".into()));
    assert_eq!(titles(&curl, LaneKind::Rights), ["sudo as root"], "sudo ran it");
    assert_eq!(curl.lane(LaneKind::Connections).total, 3);
    let web = everything(&h, Subject::Unit("web.service".into()));
    assert_eq!(titles(&web, LaneKind::Programs), ["make"]);
    assert_eq!(titles(&web, LaneKind::Connections), ["curl to 192.0.2.2 port 80"]);
    assert_eq!(web.lane(LaneKind::Packages).limit, Some(Why::NotForSubject));
    let session = everything(&h, Subject::Session("3".into()));
    assert_eq!(titles(&session, LaneKind::Programs), ["make", "cc"]);
    assert_eq!(titles(&session, LaneKind::Crashes), ["crash cc"]);
}

#[test]
fn a_used_again_pid_is_another_process() {
    // the second holder of a PID did nothing of what the first did
    let h = history();
    h.sql(&format!(
        "INSERT INTO procs (id, pid, start_time, comm, first_t, last_t) VALUES
         (1, 100, {0}, 'make', {0}, {0}), (2, 100, {1}, 'curl', {1}, {1})",
        T + 5,
        T + 100
    ));
    h.ran((T + 5, 100, 1, 1000, 1, 1, Some(T + 9), Some(0)));
    h.ran((T + 100, 100, 1, 1000, 4, 1, Some(T + 101), Some(0)));
    h.event(T + 101, "crash", "curl", r#"{"comm":"curl","pid":100}"#);
    let of = |start| everything(&h, Subject::Process { pid: 100, start });
    let first = of(T + 5);
    assert_eq!(titles(&first, LaneKind::Programs), ["make"]);
    assert!(titles(&first, LaneKind::Crashes).is_empty());
    let second = of(T + 100);
    assert_eq!(titles(&second, LaneKind::Programs), ["curl"]);
    assert_eq!(titles(&second, LaneKind::Crashes), ["crash curl"]);
    // nothing in the process history says so, but it exited
    h.sql("DELETE FROM procs");
    assert_eq!(titles(&of(T + 5), LaneKind::Programs), ["make"]);
}

#[test]
fn folding_keeps_the_sum() {
    // counts stand for marks, so a count lost or doubled would change what happened
    let h = history();
    for i in 0..100 {
        h.ran((
            T + i * 30,
            1000 + i as u32,
            1,
            1000,
            1,
            1,
            None,
            Some(i64::from(i % 10 == 0) << 8),
        ));
    }
    let a = read_with(&h.path, Subject::Everything, (T, T + 3600), Some(&on()), 10, vec![]).unwrap();
    let lane = a.lane(LaneKind::Programs);
    let folded = lane.folded.as_ref().unwrap();
    assert!(lane.marks.is_empty() && folded.slices.len() > 10 && folded.slices.len() <= 120);
    assert_eq!(folded.slices.iter().map(|s| s.count).sum::<u64>(), 100);
    assert_eq!(folded.slices.iter().map(|s| s.failed).sum::<u64>(), 10);
    assert_eq!((lane.total, lane.hourly_only), (100, false));
}

#[test]
fn older_hours_come_from_the_counts_and_none_twice() {
    // the counts hold the single programs too, so adding both would double the last day
    let h = history();
    h.counted(T + 10, 1000, 1, 1, 40, 4);
    h.ran((T + 3600, 100, 1, 1000, 1, 1, None, Some(0)));
    h.ran((T + 3601, 101, 1, 1000, 1, 1, None, Some(0)));
    // of this hour some are kept singly and some only counted
    h.counted(T + 3602, 1000, 1, 1, 5, 0);
    let read = |from, to| read_with(&h.path, Subject::Everything, (from, to), Some(&on()), 500, vec![]).unwrap();
    let a = read(T, T + 7200);
    let lane = a.lane(LaneKind::Programs);
    let counted: u64 = lane.folded.iter().flat_map(|f| &f.slices).map(|s| s.count).sum();
    assert_eq!(
        (lane.marks.len(), counted, lane.total, lane.hourly_only),
        (2, 45, 47, true)
    );
    // a range that cuts an hour must not take the starts outside it for lost ones
    let cut = read(T + 3601, T + 7200);
    let lane = cut.lane(LaneKind::Programs);
    assert_eq!((lane.marks.len(), lane.total), (1, 6));
}

#[test]
fn a_busy_range_is_read_from_the_hourly_counts() {
    let h = history();
    h.counted(T + 10, 1000, 1, 1, 300_000, 7);
    h.counted(T + 3600, 1000, 2, 1, 5, 0);
    let a = everything_in(&h, (T, T + 7200));
    let lane = a.lane(LaneKind::Programs);
    let folded = lane.folded.as_ref().unwrap();
    assert_eq!((lane.total, folded.slice_s, folded.slices.len()), (300_005, 3600, 2));
    assert!(!lane.hourly_only, "nothing is missing");
}

fn everything_in(h: &History, range: (i64, i64)) -> Activity {
    read_with(&h.path, Subject::Everything, range, Some(&on()), 500, vec![]).unwrap()
}

#[test]
fn a_lane_says_why_it_is_not_recorded() {
    // "nothing" and "not recorded" must never look the same
    let h = history();
    let programs = |recording: Option<&Recording>, from: i64| {
        let a = read_with(&h.path, Subject::Everything, (from, from + 60), recording, 500, vec![]).unwrap();
        a.lane(LaneKind::Programs).clone()
    };
    assert_eq!(programs(None, T).limit, Some(Why::CollectorSilent));
    assert_eq!(programs(Some(&on()), T).limit, Some(Why::NeverRecorded));
    let state = |state| Recording {
        state,
        reason: Some("old".into()),
        ..Recording::default()
    };
    for (s, why) in [
        (ActivityState::Off, Why::Off),
        (ActivityState::Starting, Why::Starting),
        (ActivityState::Paused, Why::Paused),
        (ActivityState::Unsupported, Why::Unsupported("old".into())),
        (ActivityState::Failed, Why::Failed("old".into())),
    ] {
        assert_eq!(programs(Some(&state(s)), T).limit, Some(why));
    }
    h.ran((T + 5, 100, 1, 1000, 1, 1, None, None));
    assert_eq!(programs(Some(&on()), T - 3600).limit, Some(Why::NotKept(T + 5)));
    let kept = programs(Some(&on()), T);
    assert_eq!(
        (kept.limit, kept.since, kept.missed, kept.hourly_only),
        (None, Some(T + 5), None, false)
    );
    let lost = Lost {
        events: 3,
        ..Lost::default()
    };
    let lossy = Recording {
        lost,
        counts_only: vec![(T + 10, T + 20)],
        ..on()
    };
    let said = programs(Some(&lossy), T);
    assert_eq!((said.missed, said.hourly_only), (Some(lost), true));
    let a = everything_in(&h, (T, T + 60));
    assert_eq!(a.lane(LaneKind::Connections).limit, Some(Why::NeverRecorded));
    assert_eq!(a.lane(LaneKind::Packages).limit, Some(Why::NeverRecorded));
    let process = read_with(
        &h.path,
        Subject::Process { pid: 100, start: T + 5 },
        (T, T + 60),
        None,
        500,
        vec![],
    );
    assert_eq!(
        process.unwrap().lane(LaneKind::Connections).limit,
        Some(Why::NotForSubject)
    );

    h.sql("DROP TABLE execs; DROP TABLE conn_owners");
    let old = everything_in(&h, (T, T + 60));
    assert_eq!(old.lane(LaneKind::Programs).limit, Some(Why::TooOld));
    assert_eq!(old.lane(LaneKind::Connections).limit, Some(Why::TooOld));
}

#[test]
fn a_journal_that_cannot_be_read_is_said() {
    let h = history();
    let machine = Machine {
        person: &|_| None,
        is_user: &|_| false,
        journal: &|_, _, _| signins::Read {
            limit: Some(Why::OwnJournalOnly),
            ..signins::Read::default()
        },
    };
    let stop = Stop::default();
    let ask = Ask {
        from: T,
        to: T + 60,
        limits: Limits::default(),
        stop: &stop,
    };
    let a = read_from(&machine, &h.path, &Subject::Everything, &ask, None).unwrap();
    for kind in [LaneKind::SignIns, LaneKind::Rights, LaneKind::Accounts] {
        assert_eq!(a.lane(kind).limit, Some(Why::OwnJournalOnly));
    }
}

#[test]
fn off_asleep_and_not_recorded_are_told_apart() {
    // a quiet stretch means something only if the computer and the collector were there
    let mut h = history();
    let at = |m: i64| T + m * 60;
    h.event(at(10), "suspend", "a", "{}");
    h.event(at(20), "resume", "a", "{}");
    h.event(at(30), "boot_end", "b", "{}");
    h.event(at(40), "boot", "c", "{}");
    h.sampled(&[(at(0), at(10)), (at(20), at(30)), (at(40), at(45)), (at(55), at(60))]);
    let a = everything_in(&h, (at(0), at(60)));
    let spans: Vec<(SpanKind, i64, i64)> = a
        .spans
        .iter()
        .map(|s| (s.kind, (s.from_us / S - T) / 60, (s.to_us / S - T) / 60))
        .collect();
    assert_eq!(
        spans,
        [
            (SpanKind::Asleep, 10, 20),
            (SpanKind::Off, 30, 40),
            // found to two minutes, and never wider than it was
            (SpanKind::NotRecorded, 46, 54),
        ]
    );
    // asleep since before the range
    let inside = everything_in(&h, (at(12), at(15)));
    assert_eq!(
        inside.spans,
        [Span {
            kind: SpanKind::Asleep,
            from_us: at(12) * S,
            to_us: at(15) * S
        }]
    );
}

#[test]
fn a_password_in_a_command_leaves_nowhere() {
    let h = busy();
    let a = everything(&h, Subject::Everything);
    let tz = TimeZone::UTC;
    let text = export(&a, Format::Text, &tz);
    let lines = export(&a, Format::JsonLines, &tz);
    for said in [format!("{a:?}"), text.clone(), lines.clone()] {
        assert!(!said.contains("hunter2secret"));
        assert!(said.contains("/usr/bin/curl --password=***"));
    }
    assert!(text.contains("programs  cc: run 101 [exited 1]"), "{text}");
    for line in lines.lines() {
        serde_json::from_str::<serde_json::Value>(line).unwrap();
    }
}

#[test]
fn a_name_nobody_here_has_is_not_shown() {
    // it may be the password, typed where the name goes
    let h = history();
    let line = entry(
        T + 1,
        SSHD,
        "Failed password for invalid user hunter2secret from 192.0.2.7 port 5000 ssh2",
    );
    let a = read_with(&h.path, Subject::Everything, (T, T + 60), None, 500, vec![line]).unwrap();
    assert_eq!(a.lane(LaneKind::SignIns).total, 1);
    assert!(!format!("{a:?}").contains("hunter2secret"));
}

fn tree_of(h: &History, subject: Subject, limits: Limits) -> Tree {
    let stop = Stop::default();
    let ask = Ask {
        from: T,
        to: T + 3600,
        limits,
        stop: &stop,
    };
    let shells = HashSet::from(["bash".to_string()]);
    tree::build(&h.path, &subject, &ask, &shells).unwrap()
}

/// (depth, pid, folded)
type Line = (usize, u32, Option<(u64, u64)>);

fn shape(tree: &Tree) -> Vec<Line> {
    tree.nodes.iter().map(|n| (n.depth, n.pid, n.folded)).collect()
}

/// A shell with six short programs at its start, then work; PID 20 is used again by a stranger.
fn shell() -> History {
    let h = history();
    h.ran((T + 10, 10, 1, 1000, 3, 1, Some(T + 500), Some(0)));
    for i in 0..6 {
        h.ran((
            T + 10,
            11 + i,
            10,
            1000,
            2,
            1,
            Some(T + 10),
            Some(i64::from(i == 0) << 8),
        ));
    }
    h.ran((T + 100, 20, 10, 1000, 1, 1, Some(T + 200), Some(0)));
    h.ran((T + 101, 21, 20, 1000, 2, 1, Some(T + 102), Some(0)));
    h.ran((T + 300, 20, 1, 1000, 4, 2, Some(T + 301), Some(0)));
    h.ran((T + 300, 30, 20, 1000, 2, 2, Some(T + 301), Some(0)));
    h
}

#[test]
fn a_tree_is_who_started_what_and_the_start_up_is_one_line() {
    let h = shell();
    let root = Subject::Process { pid: 10, start: T + 10 };
    let tree = tree_of(&h, root.clone(), Limits::default());
    assert_eq!(
        shape(&tree),
        [(0, 10, None), (1, 11, Some((6, 1))), (1, 20, None), (2, 21, None)],
        "PID 20 went to a stranger, and what that one started is not the shell's"
    );
    assert_eq!(tree.hidden, 0);
    assert_eq!(tree.nodes[3].name, "cc");
    let session = tree_of(&h, Subject::Session("3".into()), Limits::default());
    assert_eq!(shape(&session), shape(&tree));
    let shallow = tree_of(
        &h,
        root.clone(),
        Limits {
            tree_depth: 1,
            ..Limits::default()
        },
    );
    assert_eq!((shallow.nodes.len(), shallow.hidden), (3, 1));
    let short = tree_of(
        &h,
        root,
        Limits {
            tree_nodes: 1,
            ..Limits::default()
        },
    );
    assert_eq!((short.nodes.len(), short.hidden), (1, 8), "all of them are counted");
}

#[test]
fn a_process_that_was_already_running_has_its_tree_and_keeps_its_exec_chain() {
    let h = history();
    h.sql(&format!(
        "INSERT INTO procs (id, pid, start_time, comm, cmdline, first_t, last_t) VALUES
         (1, 10, {0}, 'bash', 'bash', {0}, {1})",
        T - 9000,
        T + 100
    ));
    // a program that replaced itself
    h.ran((T + 20, 11, 10, 1000, 3, 1, Some(T + 21), None));
    h.ran((T + 21, 11, 10, 1000, 2, 1, Some(T + 22), Some(0)));
    let tree = tree_of(
        &h,
        Subject::Process {
            pid: 10,
            start: T - 9000,
        },
        Limits::default(),
    );
    assert_eq!(shape(&tree), [(0, 10, None), (1, 11, None), (2, 11, None)]);
    assert_eq!(tree.nodes[0].command, "bash");
}

#[test]
fn what_nobody_waits_for_is_stopped() {
    let h = busy();
    let stop = Stop::default();
    stop.set();
    let read = read(
        &h.path,
        &Subject::Program("cc".into()),
        T,
        T + 60,
        None,
        Limits::default(),
        &stop,
    );
    assert_eq!(read, Err(Problem::Stopped));
    assert_eq!(
        per_hour(&h.path, &Subject::Everything, T, T + 60, &stop),
        Err(Problem::Stopped)
    );
    assert_eq!(
        subjects(&h.path, "", T, T + 60, Limits::default(), &stop),
        Err(Problem::Stopped)
    );
    let none = dir_without_history();
    let read = read_with(&none, Subject::Everything, (T, T + 60), None, 500, vec![]);
    assert_eq!(read, Err(Problem::NoHistory));
}

fn dir_without_history() -> PathBuf {
    PathBuf::from("/nonexistent/history.db")
}

#[test]
fn starts_per_hour_are_the_ten_busiest_and_the_rest() {
    let h = history();
    for i in 0..12 {
        h.sql(&format!("INSERT INTO programs VALUES ({0}, '/p/{0}', 'p{0}')", 100 + i));
        h.counted(T + 10, 1000, 100 + i, 0, 20 - i as u64, 0);
    }
    h.counted(T + 3600, 1001, 111, 0, 1, 0);
    let stop = Stop::default();
    let got = per_hour(&h.path, &Subject::Everything, T, T + 7200, &stop).unwrap();
    assert_eq!(got.programs.len(), 10);
    assert_eq!(got.programs[0], "p100");
    assert_eq!(got.hours[0].counts[10], 10 + 9);
    assert_eq!(got.hours[1].counts[10], 1);
    let sam = per_hour(&h.path, &Subject::User(1001), T, T + 7200, &stop).unwrap();
    assert_eq!((sam.programs, sam.hours.len()), (vec!["p111".to_string()], 1));
    h.ran((T + 20, 100, 1, 1000, 1, 1, None, None));
    let process = Subject::Process {
        pid: 100,
        start: T + 20,
    };
    let one = per_hour(&h.path, &process, T, T + 60, &stop).unwrap();
    assert_eq!(
        (one.programs, one.hours[0].counts.clone()),
        (vec!["make".to_string()], vec![1, 0])
    );
}

#[test]
fn what_is_suggested_is_in_the_range() {
    let h = busy();
    h.counted(T - 7200, 1002, 3, 0, 9, 0);
    let stop = Stop::default();
    let ask = Ask {
        from: T,
        to: T + 3600,
        limits: Limits::default(),
        stop: &stop,
    };
    let person = |uid| Some(format!("user{uid}"));
    let found = |text| {
        let found = hourly::suggest(&h.path, text, &ask, &person).unwrap();
        found.into_iter().map(|s| s.subject).collect::<Vec<_>>()
    };
    assert_eq!(
        found(""),
        [
            Subject::User(1000),
            Subject::User(1001),
            Subject::Program("make".into()),
            Subject::Program("cc".into()),
            Subject::Unit("web.service".into()),
            Subject::Session("3".into()),
        ]
    );
    assert_eq!(found("MAK"), [Subject::Program("make".into())]);
}
