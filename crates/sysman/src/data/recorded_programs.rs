use std::path::Path;

use schema::activity::Activity;
use serde::Deserialize;
use serde_json::json;

use super::deletion::{Problem, exchange};

#[derive(Deserialize)]
#[serde(untagged)]
enum Reply {
    Activity(Activity),
    Error { error: String },
}

/// How the collector's recording of the programs that start is going.
pub fn ask(socket: Option<&Path>) -> Result<Activity, Problem> {
    match exchange(socket, &json!({"cmd": "activity"}))? {
        Reply::Activity(activity) => Ok(activity),
        Reply::Error { error } if error.starts_with("unknown command") || error == "not collected yet" => {
            Err(Problem::TooOld)
        }
        Reply::Error { error } => Err(Problem::Refused(error)),
    }
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::net::UnixListener;
    use std::thread;

    use schema::activity::ActivityState;

    use super::*;

    fn told(answer: &'static str) -> Result<Activity, Problem> {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("s.sock");
        let listener = UnixListener::bind(&path).unwrap();
        let collector = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut line = String::new();
            BufReader::new(stream.try_clone().unwrap())
                .read_line(&mut line)
                .unwrap();
            assert_eq!(line, "{\"cmd\":\"activity\"}\n");
            writeln!(stream, "{answer}").unwrap();
        });
        let told = ask(Some(&path));
        collector.join().unwrap();
        told
    }

    #[test]
    fn a_collector_from_before_it_recorded_programs_is_too_old_and_not_broken() {
        assert_eq!(told(r#"{"error":"not collected yet"}"#), Err(Problem::TooOld));
        assert_eq!(
            told(r#"{"error":"unknown command \"activity\""}"#),
            Err(Problem::TooOld)
        );
        assert_eq!(
            told(r#"{"error":"no history yet"}"#),
            Err(Problem::Refused("no history yet".into()))
        );
        assert_eq!(ask(None), Err(Problem::NotRunning));
    }

    #[test]
    fn the_answer_of_the_collector_is_read() {
        let answer = r#"{"type":"activity","state":"unsupported","reason":"needs Linux 6.6","command_lines":true,
            "lost":{"events":0,"records":0,"nameless":0,"hidden":0},"programs":{"rows":0,"bytes":4096},
            "hours":{"rows":2,"bytes":4096,"oldest":7200},"max_bytes":1,"counts_only":[]}"#;
        let answer: &'static str = answer.replace('\n', "").leak();
        let told = told(answer).unwrap();
        assert_eq!(
            (told.state, told.mode, told.hours.oldest),
            (ActivityState::Unsupported, None, Some(7200))
        );
    }
}
