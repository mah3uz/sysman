mod common;

use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};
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

/// By a child: a write fd open in this process leaks into other tests' forks, and starting the copy fails with ETXTBSY.
fn copy(from: &str, to: &Path) {
    assert!(Command::new("cp").arg(from).arg(to).status().unwrap().success());
}

/// A program with a name and arguments of its own that runs until `end`; the kernel has told of its start.
fn begin(dir: &Path, name: &str, args: &[&str]) -> Child {
    let program = dir.join(name);
    if !program.exists() {
        copy("/bin/sh", &program);
    }
    let mut child = Command::new(program)
        .args(["-c", "echo; read _; :"])
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut line = String::new();
    BufReader::new(child.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    assert_eq!(line, "\n");
    child
}

fn end(mut child: Child) -> u32 {
    drop(child.stdin.take());
    assert!(child.wait().unwrap().success());
    child.id()
}

fn run(dir: &Path, name: &str, args: &[&str]) -> u32 {
    end(begin(dir, name, args))
}

/// By PID, as every collector on this machine is told of the programs of all the others.
fn command_lines(home: &Path, pid: u32) -> Vec<Option<String>> {
    let db = Connection::open(home.join("sysman/history.db")).unwrap();
    let mut read = db.prepare("SELECT cmdline FROM execs WHERE pid = ?1").unwrap();
    let rows = read.query_map([pid], |r| r.get(0)).unwrap();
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
    let secrets = ["--password=hunter2secret", "--token", "abcsecret", "plainword"];
    let running = begin(bin.path(), "stopone", &secrets);
    let gone = run(bin.path(), "stopone", &secrets);
    assert!(command_lines(home.path(), running.id()).is_empty(), "it is still held");
    let begun = Instant::now();
    let ended = stop(collector);
    assert!(begun.elapsed() < Duration::from_secs(5), "a stop waits for no batch");
    assert_eq!(
        std::os::unix::process::ExitStatusExt::signal(&ended),
        Some(libc::SIGTERM)
    );
    assert_eq!(
        command_lines(home.path(), gone).len(),
        1,
        "one that ended is written by the stop"
    );
    let lines = command_lines(home.path(), end(running));
    let line = lines
        .first()
        .and_then(Option::as_deref)
        .expect("it is written by the stop");
    assert!(line.ends_with("--password=*** --token *** plainword"), "{line}");
    assert!(!holds(home.path(), "hunter2secret") && !holds(home.path(), "abcsecret"));

    let again = recording(home.path(), "enabled = true").unwrap();
    let second = run(bin.path(), "stopone", &["second"]);
    until("a batch is written without a stop", || {
        command_lines(home.path(), second).len() == 1
    });
    let mut said = Value::Null;
    until("it says what the batch changed", || {
        said = ask(home.path(), &json!({"cmd": "activity"}));
        said["programs"]["rows"].as_u64() >= Some(3) && said["mode"].is_string()
    });
    assert_eq!(
        (said["type"].as_str(), said["mode"].as_str()),
        (Some("activity"), Some("full")),
        "{said}"
    );
    assert!(said["programs"]["oldest"].is_i64(), "{said}");
    stop(again);

    let off = start(home.path());
    let said = ask(home.path(), &json!({"cmd": "activity"}));
    assert_eq!(
        (said["state"].as_str(), &said["mode"]),
        (Some("off"), &Value::Null),
        "{said}"
    );
    assert!(
        said["programs"]["rows"].as_u64() >= Some(3),
        "what is stored is still told: {said}"
    );
    let third = run(bin.path(), "stopone", &["third"]);
    until("the rest goes on", || {
        ask(home.path(), &json!({"cmd": "latest"}))["cpu"].is_object()
    });
    stop(off);
    assert!(command_lines(home.path(), third).is_empty());
}

#[test]
fn told_so_it_stores_no_argument() {
    let (home, bin) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let Some(collector) = recording(home.path(), "enabled = true\ncommand_lines = false") else {
        return;
    };
    let quiet = run(bin.path(), "quietone", &["plainargument"]);
    stop(collector);
    assert_eq!(command_lines(home.path(), quiet), [None]);
    assert!(!holds(home.path(), "plainargument"));
}

#[test]
fn a_program_held_when_its_time_is_deleted_is_in_no_file_afterwards() {
    let (home, bin) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (name, argument) = (
        format!("gone{}", std::process::id()),
        format!("marked{}", std::process::id()),
    );
    let Some(collector) = recording(home.path(), "enabled = true") else {
        return;
    };
    until("a sample", || {
        ask(home.path(), &json!({"cmd": "latest"}))["cpu"].is_object()
    });
    let program = bin.path().join("shortgone");
    copy("/usr/bin/sleep", &program);
    let mut long = Command::new(&program).arg("60").spawn().unwrap();
    let gone = run(bin.path(), &name, &[&argument]);
    let asked = ask(home.path(), &json!({"cmd": "delete", "kinds": ["processes"]}));
    assert_eq!(asked["state"], "deleting", "{asked}");
    until("the delete is done", || {
        ask(home.path(), &json!({"cmd": "delete_status"}))["state"] == "done"
    });
    long.kill().unwrap();
    long.wait().unwrap();
    let later = run(bin.path(), "shortlater", &[]);
    until("it records on", || command_lines(home.path(), later).len() == 1);
    stop(collector);
    assert!(command_lines(home.path(), gone).is_empty() && command_lines(home.path(), long.id()).is_empty());
    assert!(!holds(home.path(), &argument) && !holds(home.path(), &name));
}
