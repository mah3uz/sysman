use std::sync::mpsc::SyncSender;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;

use schema::activity::ActivityState;

use crate::daemon::unix_now;
use crate::db::ProgramStatus;
use crate::execs::{Batch, Capture};

/// Of one core. Beyond this the capture reads less of each program, and only counts them.
const BUDGET_PCT: f64 = 1.0;

static CAPTURE: Mutex<Option<Capture>> = Mutex::new(None);

fn capture() -> MutexGuard<'static, Option<Capture>> {
    CAPTURE.lock().unwrap_or_else(PoisonError::into_inner)
}

/// On a thread of its own, as a kernel that does not answer is waited for.
pub fn start(command_lines: bool, batches: SyncSender<Batch>, status: Arc<ProgramStatus>) {
    let started = thread::Builder::new().name("execs-start".into()).spawn(move || {
        let mut capture = capture();
        match Capture::start(BUDGET_PCT, command_lines.then_some(journal::redact::args), batches) {
            Ok(running) => {
                *capture = Some(running);
                status.set(|now| (now.state, now.since) = (ActivityState::On, Some(unix_now() as i64)));
            }
            Err(why) => {
                eprintln!("programs that start are not recorded: {why}");
                status.set(|now| (now.state, now.reason) = (ActivityState::Unsupported, Some(why.to_string())));
            }
        }
    });
    if let Err(e) = started {
        eprintln!("programs that start are not recorded: {e}");
    }
}

/// Stops the capture, and gives what the queue had no room for. While the guard is held none can start.
pub fn stop() -> (MutexGuard<'static, Option<Capture>>, Option<Batch>) {
    let mut capture = capture();
    let last = capture.take().and_then(Capture::stop);
    (capture, last)
}
