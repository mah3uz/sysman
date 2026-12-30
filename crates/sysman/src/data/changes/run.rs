use std::io::{self, Read};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use super::Stop;
use crate::data::systemd::{Ran, Runner};

pub(super) const OUTPUT_LIMIT: u64 = 64 * 1024 * 1024;
const POLL: Duration = Duration::from_millis(5);
const GRACE: Duration = Duration::from_millis(500);

pub(super) struct Limited<'a>(pub Stop<'a>);

impl Runner for Limited<'_> {
    fn run(&self, program: &str, args: &[&str]) -> io::Result<Ran> {
        let mut child = Command::new(program)
            .args(args)
            .env("LC_ALL", "C")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let stdout = child.stdout.take().expect("stdout is piped");
        let (tx, rx) = mpsc::channel();
        // drained apart: a full pipe would otherwise block the program until the deadline
        thread::spawn(move || {
            let mut bytes = Vec::new();
            let read = stdout.take(OUTPUT_LIMIT + 1).read_to_end(&mut bytes);
            let _ = tx.send(read.map(|_| bytes));
        });
        let read = loop {
            match rx.recv_timeout(POLL) {
                Ok(read) => break read,
                Err(_) if self.0.now() => {
                    end(&mut child);
                    return Err(io::Error::new(io::ErrorKind::TimedOut, "it took too long"));
                }
                Err(_) => {}
            }
        };
        let bytes = match read {
            Ok(bytes) if bytes.len() as u64 <= OUTPUT_LIMIT => bytes,
            other => {
                end(&mut child);
                return Err(other.err().unwrap_or_else(|| io::Error::other("it wrote too much")));
            }
        };
        let ok = loop {
            match child.try_wait()? {
                Some(status) => break status.success(),
                None if self.0.now() => {
                    end(&mut child);
                    return Err(io::Error::new(io::ErrorKind::TimedOut, "it took too long"));
                }
                None => thread::sleep(POLL),
            }
        };
        Ok(Ran {
            ok,
            stdout: String::from_utf8_lossy(&bytes).into_owned(),
            stderr: String::new(),
        })
    }
}

fn end(child: &mut Child) {
    let _ = child.kill();
    let killed = Instant::now();
    // a program stuck in the kernel cannot be waited for
    while matches!(child.try_wait(), Ok(None)) && killed.elapsed() < GRACE {
        thread::sleep(POLL);
    }
}
