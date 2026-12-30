mod alerts;
mod collector;
mod collectors;
mod config;
mod connections;
mod daemon;
mod db;
mod deltas;
mod events;
mod helper;
mod jsonl;
mod listeners;
mod notify;
mod pool;
mod socket;
mod sys;
#[cfg(test)]
mod testutil;

use std::io::Write;
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};
use std::thread;
use std::time::Duration;

use anyhow::{Result, bail};

use crate::collector::{MODULES, loggable};
use crate::config::Config;
use crate::daemon::{Daemon, local_date, unix_now};
use crate::jsonl::Jsonl;
use crate::sys::Sys;

const USAGE: &str = "usage: sysmand [--config PATH] [--once]

  --config PATH  config file (default: $XDG_CONFIG_HOME/sysman/config.toml)
  --once         print one meta and one sample record, write nothing";

fn main() {
    if let Err(e) = run() {
        eprintln!("sysmand: {e:#}");
        std::process::exit(1);
    }
}

static HISTORY: OnceLock<db::Shared> = OnceLock::new();

/// Writes the history still in memory when the service is stopped. Called before any other thread starts, as each
/// inherits the mask that leaves the signal to this one.
fn flush_on_stop() -> Result<()> {
    // SAFETY: the set is initialised by sigemptyset before use, and all pointers are to locals that outlive the calls.
    let stop = unsafe {
        let mut set = std::mem::zeroed();
        libc::sigemptyset(&mut set);
        libc::sigaddset(&mut set, libc::SIGTERM);
        libc::sigaddset(&mut set, libc::SIGINT);
        libc::pthread_sigmask(libc::SIG_BLOCK, &set, std::ptr::null_mut());
        set
    };
    thread::Builder::new().name("stop".into()).spawn(move || {
        let mut signal = 0;
        // SAFETY: both pointers are to initialised locals.
        while unsafe { libc::sigwait(&stop, &mut signal) } != 0 {}
        if let Some(Err(e)) = HISTORY.get().map(db::Shared::flush) {
            eprintln!("db: {e:#}");
        }
        // SAFETY: neither signal has a handler, so raising it unblocked ends the process as it would have at first.
        unsafe {
            libc::pthread_sigmask(libc::SIG_UNBLOCK, &stop, std::ptr::null_mut());
            libc::raise(signal);
        }
    })?;
    Ok(())
}

fn run() -> Result<()> {
    let mut config_path = config::config_path();
    let mut once = false;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--config" => match args.next() {
                Some(p) => config_path = PathBuf::from(p),
                None => bail!("--config needs a path\n\n{USAGE}"),
            },
            "--once" => once = true,
            "-h" | "--help" => {
                println!("{USAGE}");
                return Ok(());
            }
            _ => bail!("unknown argument {arg:?}\n\n{USAGE}"),
        }
    }

    flush_on_stop()?;
    let config = Config::load(&config_path)?;
    let (fsync, retention) = (config.general.fsync, config.retention.clone());
    let mut daemon = Daemon::new(config, Sys::host(), MODULES)?;
    let base = daemon.base();

    // the first reading only primes the rate counters
    daemon.sample_record(None);

    if once {
        thread::sleep(Duration::from_secs(base));
        let sample = daemon.sample_record(None).unwrap_or_default();
        let text = format!(
            "{}\n{}\n",
            serde_json::to_string_pretty(&daemon.meta_record())?,
            serde_json::to_string_pretty(&sample)?
        );
        // `sysmand --once | head` closes the pipe early; that is not an error
        return match std::io::stdout().write_all(text.as_bytes()) {
            Err(e) if e.kind() == std::io::ErrorKind::BrokenPipe => Ok(()),
            r => Ok(r?),
        };
    }

    let data = config::data_dir();
    let mut log = Jsonl::new(data.join("log"), fsync, retention.log_days)?;
    let snapshots = MODULES
        .iter()
        .filter(|s| s.snapshot)
        .map(|s| s.name.to_string())
        .collect();
    let events_days = retention.events_days;
    let mut db = db::Db::open(&data.join("history.db"), retention, snapshots)?;
    if let Err(e) = db.refill(&data.join("log")) {
        eprintln!("db: reading the last samples back from the log: {e:#}");
    }
    let saved = db.events_state()?;
    let events_state = events::State::from_rows(&saved);
    let counters = saved
        .iter()
        .filter(|(name, _)| name.starts_with("alerts/"))
        .filter_map(|(name, v)| Some((name.clone(), v.parse().ok()?)))
        .collect();
    let mut open = db.events("alert", 0)?;
    open.retain(|e| notify::open_alert(e).is_some());
    let kills = db.events("oom", unix_now() as i64 - notify::KILL_FRESH_S)?;
    let open_alerts = open.iter().filter_map(notify::open_alert).collect();
    let mut alerts = alerts::Alerts::new(daemon.config(), open_alerts, counters);
    let rules = &daemon.config().alerts;
    let announce_kills = rules.enabled && rules.oom;
    let mut history = db::Writer::spawn(db);
    let notifier = notify::spawn(history.sender(), open, kills, notify::Options::default());
    let mut feed = notifier.feed();
    let hub = Arc::new(socket::Hub::default());
    let _ = hub.history.set(history.shared());
    let _ = HISTORY.set(history.shared());
    match config::socket_path() {
        // two daemons would interleave writes to the same log and database
        Some(path) if socket::in_use(&path) => bail!("{} is in use; is another sysmand running?", path.display()),
        Some(path) => {
            if let Err(e) = socket::serve(&path, hub.clone(), Sys::host(), notifier.clone()) {
                eprintln!("socket: {e:#}; running without it");
            }
        }
        None => eprintln!("XDG_RUNTIME_DIR is not set; running without the socket"),
    }
    events::spawn(
        history.sender(),
        events_state,
        events_days,
        announce_kills.then_some(notifier),
    );
    // every module on the first tick, so slow ones are not missing for up to a minute after a start
    let mut first = true;
    loop {
        let now = unix_now();
        thread::sleep(Duration::from_secs_f64(base as f64 - now % base as f64));
        let now = unix_now();
        let today = local_date(now);
        if log.day() != Some(today) {
            log.open(today)?;
            let meta = daemon.meta_record();
            log.write(&meta)?;
            hub.publish(&meta);
            alerts.set_meta(&meta);
            history.send(meta);
        }
        let tick = (now / base as f64).round() as u64;
        let due = if first { None } else { Some(tick) };
        first = false;
        if let Some(record) = daemon.sample_record(due) {
            log.write(&loggable(&record, MODULES))?;
            hub.publish(&record);
            feed.send(alerts.observe(&record));
            for (rule, series) in alerts.never_seen(&record) {
                eprintln!("alerts: custom rule {rule}: no readings of {series}; the rule cannot fire until it appears");
            }
            history.send(record);
        }
    }
}
