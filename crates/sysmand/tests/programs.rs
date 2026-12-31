mod common;

use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Command, ExitStatus, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use common::{Collector, connect, start, with_activity};
use rusqlite::Connection;
use serde_json::{Value, json};

fn ask(home: &Path, request: &Value) -> Value {
    let mut s = connect(&home.join("sysman.sock"));
    writeln!(s, "{request}").unwrap();
    let mut line = String::new();
    BufReader::new(s).read_line(&mut line).unwrap();
    serde_json::from_str(&line).unwrap()
}

fn until(what: &str, mut is: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(40);
    while !is() {
        assert!(Instant::now() < deadline, "{what}");
        thread::sleep(Duration::from_millis(50));
    }
}

/// None where this system does not report programs starting, which is then what it says.
fn recording(home: &Path, activity: &str) -> Option<Collector> {
    let collector = Collector(with_activity(home, activity).stderr(Stdio::null()).spawn().unwrap());
    let state = || ask(home, &json!({"cmd": "activity"}));
    until("it says whether it records", || {
        !matches!(state()["state"].as_str(), None | Some("starting"))
    });
    let said = state();
    if said["state"] == "unsupported" {
        assert!(said["reason"].as_str().is_some_and(|r| !r.is_empty()), "{said}");
        eprintln!("skipped: {}", said["reason"]);
        return None;
    }
    assert_eq!(said["state"], "on", "{said}");
    assert!(said["since"].as_i64() > Some(0), "{said}");
    Some(collector)
}

fn stop(mut collector: Collector) -> ExitStatus {
    // SAFETY: the process is a child not waited for yet, so its PID is its own.
    unsafe { libc::kill(collector.0.id() as libc::pid_t, libc::SIGTERM) };
    collector.0.wait().unwrap()
}

/// A program with a name and arguments of its own, gone at once.
fn run(dir: &Path, name: &str, args: &[&str]) {
    let program = dir.join(name);
    if !program.exists() {
        std::fs::copy("/usr/bin/true", &program).unwrap();
    }
    assert!(Command::new(program).args(args).status().unwrap().success());
}

fn command_lines(home: &Path, name: &str) -> Vec<Option<String>> {
    let db = Connection::open(home.join("sysman/history.db")).unwrap();
    let sql = "SELECT cmdline FROM execs JOIN programs ON id = program_id WHERE comm = ?1 ORDER BY t_us";
    let mut read = db.prepare(sql).unwrap();
    let rows = read.query_map([name], |r| r.get(0)).unwrap();
    rows.map(Result::unwrap).collect()
}

fn holds(dir: &Path, mark: &str) -> bool {
    std::fs::read_dir(dir).unwrap().any(|f| {
        let path = f.unwrap().path();
        if path.is_dir() {
            return holds(&path, mark);
        }
        let bytes = std::fs::read(path).unwrap_or_default();
        bytes.windows(mark.len()).any(|w| w == mark.as_bytes())
    })
}

#[test]
fn a_stop_writes_what_is_held_and_no_password_is_ever_in_a_file() {
    let (home, bin) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let Some(collector) = recording(home.path(), "enabled = true") else {
        return;
    };
    run(
        bin.path(),
        "stopone",
        &["--password=hunter2secret", "--token", "abcsecret", "plainword"],
    );
    assert!(command_lines(home.path(), "stopone").is_empty(), "it is still held");
    let begun = Instant::now();
    let ended = stop(collector);
    assert!(begun.elapsed() < Duration::from_secs(5), "a stop waits for no batch");
    assert_eq!(
        std::os::unix::process::ExitStatusExt::signal(&ended),
        Some(libc::SIGTERM)
    );
    let lines = command_lines(home.path(), "stopone");
    let line = lines
        .first()
        .and_then(Option::as_deref)
        .expect("it is written by the stop");
    assert!(line.ends_with("--password=*** --token *** plainword"), "{line}");
    assert!(!holds(home.path(), "hunter2secret") && !holds(home.path(), "abcsecret"));

    let again = recording(home.path(), "enabled = true").unwrap();
    run(bin.path(), "stopone", &["second"]);
    until("a batch is written without a stop", || {
        command_lines(home.path(), "stopone").len() == 2
    });
    let said = ask(home.path(), &json!({"cmd": "activity"}));
    assert_eq!(
        (said["type"].as_str(), said["mode"].as_str()),
        (Some("activity"), Some("full")),
        "{said}"
    );
    assert!(
        said["programs"]["rows"].as_u64() >= Some(2) && said["programs"]["oldest"].is_i64(),
        "{said}"
    );
    drop(again);

    let off = start(home.path());
    let said = ask(home.path(), &json!({"cmd": "activity"}));
    assert_eq!(
        (said["state"].as_str(), &said["mode"]),
        (Some("off"), &Value::Null),
        "{said}"
    );
    assert!(
        said["programs"]["rows"].as_u64() >= Some(2),
        "what is stored is still told: {said}"
    );
    run(bin.path(), "stopone", &["third"]);
    until("the rest goes on", || {
        ask(home.path(), &json!({"cmd": "latest"}))["cpu"].is_object()
    });
    stop(off);
    assert_eq!(command_lines(home.path(), "stopone").len(), 2);
}

#[test]
fn told_so_it_stores_no_argument() {
    let (home, bin) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let Some(collector) = recording(home.path(), "enabled = true\ncommand_lines = false") else {
        return;
    };
    run(bin.path(), "quietone", &["plainargument"]);
    stop(collector);
    assert_eq!(command_lines(home.path(), "quietone"), [None]);
    assert!(!holds(home.path(), "plainargument"));
}

#[test]
fn a_program_held_when_its_time_is_deleted_is_in_no_file_afterwards() {
    let (home, bin) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let Some(collector) = recording(home.path(), "enabled = true") else {
        return;
    };
    until("a sample", || {
        ask(home.path(), &json!({"cmd": "latest"}))["cpu"].is_object()
    });
    let program = bin.path().join("shortgone");
    std::fs::copy("/usr/bin/sleep", &program).unwrap();
    let mut long = Command::new(&program).arg("60").spawn().unwrap();
    run(bin.path(), "goneone", &["markedargument"]);
    let asked = ask(home.path(), &json!({"cmd": "delete", "kinds": ["processes"]}));
    assert_eq!(asked["state"], "deleting", "{asked}");
    until("the delete is done", || {
        ask(home.path(), &json!({"cmd": "delete_status"}))["state"] == "done"
    });
    long.kill().unwrap();
    long.wait().unwrap();
    run(bin.path(), "shortlater", &[]);
    until("it records on", || command_lines(home.path(), "shortlater").len() == 1);
    stop(collector);
    assert!(command_lines(home.path(), "goneone").is_empty() && command_lines(home.path(), "shortgone").is_empty());
    assert!(!holds(home.path(), "markedargument") && !holds(home.path(), "goneone"));
}
