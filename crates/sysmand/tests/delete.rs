mod common;

use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use common::{Collector, connect, start};
use serde_json::{Value, json};

fn ask(home: &Path, request: &Value) -> Value {
    let mut s = connect(&home.join("sysman.sock"));
    writeln!(s, "{request}").unwrap();
    let mut line = String::new();
    BufReader::new(s).read_line(&mut line).unwrap();
    serde_json::from_str(&line).unwrap()
}

/// Every history the collector has open is the test's own, so a delete can reach no other.
fn only_its_own(collector: &Collector, home: &Path) {
    let open = std::fs::read_dir(format!("/proc/{}/fd", collector.0.id())).unwrap();
    let open = open.filter_map(|fd| std::fs::read_link(fd.ok()?.path()).ok());
    let files: Vec<_> = open.filter(|f| f.to_string_lossy().contains("history.db")).collect();
    let home = home.canonicalize().unwrap();
    assert!(
        !files.is_empty() && files.iter().all(|f| f.starts_with(&home)),
        "{files:?}"
    );
}

fn until(what: &str, mut is: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(40);
    while !is() {
        assert!(Instant::now() < deadline, "{what}");
        thread::sleep(Duration::from_millis(50));
    }
}

fn holds(dir: &Path, mark: &str) -> bool {
    let files = std::fs::read_dir(dir).unwrap().map(|f| f.unwrap().path());
    files.filter(|f| f.is_file()).any(|f| {
        let bytes = std::fs::read(f).unwrap();
        bytes.windows(mark.len()).any(|w| w == mark.as_bytes())
    })
}

#[test]
fn the_client_and_the_collector_may_both_go_away_and_the_collector_records_on_into_an_empty_history() {
    let home = tempfile::tempdir().unwrap();
    let data = home.path().join("sysman");
    let first = start(home.path());
    until("a sample", || {
        ask(home.path(), &json!({"cmd": "latest"}))["cpu"].is_object()
    });
    assert_eq!(ask(home.path(), &json!({"cmd": "flush"}))["type"], "flush");
    drop(first);
    let db = rusqlite::Connection::open(data.join("history.db")).unwrap();
    for kind in ["boot", "account", "port"] {
        let sql = "INSERT INTO events (t, kind, key, summary, data) VALUES (5, ?1, 'k', 'markedevent', '{}')";
        db.execute(sql, [kind]).unwrap();
    }
    let day = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs() / 86_400 - 5;
    let known = json!({"udp": false, "port": 7, "program": "/opt/markedport", "day": day});
    let ports = json!({"tcp": true, "udp": true, "known": [known]}).to_string();
    db.execute(
        "INSERT OR REPLACE INTO events_state (name, value) VALUES ('ports', ?1)",
        [ports],
    )
    .unwrap();
    drop(db);
    let second = start(home.path());
    until("a sample", || {
        ask(home.path(), &json!({"cmd": "latest"}))["cpu"].is_object()
    });
    assert!(holds(&data, "markedport"));
    assert!(holds(&data, "markedevent"));
    only_its_own(&second, home.path());
    std::fs::write(data.join("log/2026-01-01.jsonl"), "{\"t\":5,\"x\":\"markedline\"}\n").unwrap();

    for (request, says) in [
        (json!({"cmd": "delete", "kinds": ["pionts"]}), "unknown kind"),
        (json!({"cmd": "delete", "form": 5}), "unknown field"),
        (json!({"cmd": "delete", "from": 6, "to": 5}), "not before"),
        (json!({"cmd": "delete_status"}), "no such delete"),
    ] {
        let answer = ask(home.path(), &request);
        assert!(
            answer["error"].as_str().is_some_and(|e| e.contains(says)),
            "{request}: {answer}"
        );
    }

    let begun = ask(home.path(), &json!({"cmd": "delete"}));
    assert_eq!(
        (begun["type"].as_str(), begun["state"].as_str()),
        (Some("delete"), Some("deleting")),
        "{begun}"
    );
    let another = ask(home.path(), &json!({"cmd": "delete"}));
    assert!(
        another["error"].as_str().is_some_and(|e| e.contains("still running")),
        "{another}"
    );
    drop(second);
    let next = start(home.path());
    connect(&home.path().join("sysman.sock"));
    only_its_own(&next, home.path());
    let status = || ask(home.path(), &json!({"cmd": "delete_status", "id": begun["id"]}));
    until("the delete goes on after a kill", || status()["state"] == "done");
    let done = status();
    assert!(
        done["rows"].as_u64() > Some(0) && done["log_lines"].as_u64() > Some(0),
        "{done}"
    );
    assert!(!holds(&data, "markedport"), "a port that was open days ago");
    assert!(!holds(&data, "markedevent") && !data.join("log/2026-01-01.jsonl").exists());

    let to = begun["to"].as_i64().unwrap();
    let db = rusqlite::Connection::open(data.join("history.db")).unwrap();
    let mut meta = db.prepare("SELECT count(*), min(t) FROM meta").unwrap();
    until("what the hardware is, is recorded again", || {
        let (n, t): (i64, Option<i64>) = meta.query_row([], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
        n > 0 && t >= Some(to)
    });
    until("new samples are recorded", || {
        ask(home.path(), &json!({"cmd": "flush"}))["type"] == "flush"
            && db
                .query_row("SELECT count(*) FROM recent", [], |r| r.get::<_, i64>(0))
                .unwrap()
                > 0
    });
}
