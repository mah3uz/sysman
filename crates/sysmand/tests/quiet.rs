mod common;

use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

use common::{connect, start};
use serde_json::{Value, json};

fn ask(home: &Path, request: Value) -> Value {
    let mut s = connect(&home.join("sysman.sock"));
    writeln!(s, "{request}").unwrap();
    let mut line = String::new();
    BufReader::new(s).read_line(&mut line).unwrap();
    serde_json::from_str(&line).unwrap()
}

#[test]
fn what_is_quiet_outlives_a_kill_right_after_the_answer_and_a_delete_of_the_history() {
    let home = tempfile::tempdir().unwrap();
    let list = || ask(home.path(), json!({"cmd": "quiet_list"}))["quiet"].clone();
    let first = start(home.path());
    let made = ask(
        home.path(),
        json!({"cmd": "quiet", "rule": "drive_health", "entity": "WD-A", "for": "good"}),
    );
    // dropping it is a SIGKILL
    drop(first);
    assert_eq!(made["type"], "quiet", "{made}");

    let second = start(home.path());
    assert_eq!(list()[0]["entity"], "WD-A");
    assert_eq!(ask(home.path(), json!({"cmd": "delete"}))["state"], "deleting");
    let deadline = Instant::now() + Duration::from_secs(40);
    while ask(home.path(), json!({"cmd": "delete_status"}))["state"] != "done" {
        assert!(Instant::now() < deadline, "the delete does not end");
        thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(list()[0]["entity"], "WD-A");
    drop(second);
    let _third = start(home.path());
    assert_eq!(
        list(),
        json!([{"id": 1, "source": "user", "rule": "drive_health", "entity": "WD-A",
        "title": "Drive WD-A is failing", "since": made["since"], "until": null, "until_restart": false,
        "critical": true}])
    );
}
