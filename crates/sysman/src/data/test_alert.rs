use std::io::{BufRead, BufReader, ErrorKind, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::Duration;

use serde::Deserialize;

/// Longer than the 30 s the collector itself waits, so its reason is what is shown.
pub const TIMEOUT: Duration = Duration::from_secs(35);

/// Has the daemon send a test notification, blocking until it says whether that worked; the error is for the user.
pub fn test_alert(path: &Path, timeout: Duration) -> Result<(), String> {
    #[derive(Deserialize)]
    struct Reply {
        #[serde(default)]
        sent: bool,
        error: Option<String>,
    }
    let ask = || {
        let mut stream = UnixStream::connect(path)?;
        stream.set_read_timeout(Some(timeout))?;
        stream.write_all(b"{\"cmd\":\"test_alert\"}\n")?;
        let mut line = String::new();
        BufReader::new(stream).read_line(&mut line)?;
        Ok::<_, std::io::Error>(line)
    };
    let line = ask().map_err(|e| match e.kind() {
        ErrorKind::NotFound | ErrorKind::ConnectionRefused => "The collector is not running.".to_owned(),
        ErrorKind::WouldBlock | ErrorKind::TimedOut => {
            format!("The collector did not answer within {} s.", timeout.as_secs())
        }
        _ => format!("Could not ask the collector: {e}"),
    })?;
    match serde_json::from_str(&line) {
        Ok(Reply { error: Some(e), .. }) if e.starts_with("unknown command") => Err(
            "The running collector is too old to send alerts. Restart it, or update sysman if that does not help."
                .into(),
        ),
        Ok(Reply { error: Some(e), .. }) => Err(e),
        Ok(Reply { sent: true, .. }) => Ok(()),
        _ if line.is_empty() => Err("The collector closed the connection without answering.".into()),
        _ => Err("The collector sent an answer this version does not understand.".into()),
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::net::UnixListener;
    use std::thread;

    use super::*;

    /// Asks a fake daemon that answers `reply`, or keeps the connection open without answering.
    fn ask(reply: Option<&'static str>) -> Result<(), String> {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sysman.sock");
        let listener = UnixListener::bind(&path).unwrap();
        let daemon = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut lines = BufReader::new(stream.try_clone().unwrap()).lines();
            assert_eq!(lines.next().unwrap().unwrap(), r#"{"cmd":"test_alert"}"#);
            match reply {
                Some(reply) => stream.write_all(reply.as_bytes()).unwrap(),
                None => assert!(lines.next().is_none()),
            }
        });
        let got = test_alert(&path, Duration::from_millis(200));
        daemon.join().unwrap();
        got
    }

    #[test]
    fn only_a_sent_reply_counts_as_success() {
        assert_eq!(ask(Some("{\"type\":\"test_alert\",\"sent\":true}\n")), Ok(()));
        for reply in ["{\"type\":\"test_alert\",\"sent\":false}\n", "{}\n", "nonsense\n", ""] {
            assert!(ask(Some(reply)).is_err(), "{reply:?}");
        }
    }

    #[test]
    fn the_daemons_error_is_shown_as_it_is() {
        assert_eq!(
            ask(Some("{\"error\":\"no notification server\"}\n")),
            Err("no notification server".into())
        );
    }

    #[test]
    fn an_older_daemon_is_told_apart_from_a_failed_send() {
        let error = ask(Some(
            "{\"error\":\"unknown command \\\"test_alert\\\"; known: meta, latest\"}\n",
        ))
        .unwrap_err();
        assert!(error.contains("Restart it, or update"), "{error}");
    }

    #[test]
    fn silence_and_a_missing_daemon_are_failures() {
        assert!(ask(None).unwrap_err().contains("did not answer"));
        let dir = tempfile::tempdir().unwrap();
        let missing = test_alert(&dir.path().join("sysman.sock"), TIMEOUT);
        assert_eq!(missing, Err("The collector is not running.".into()));
    }
}
