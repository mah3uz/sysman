mod accounts;
mod activity;
mod alerts;
mod collector;
mod collectors;
mod config;
mod conn_history;
mod connections;
mod crashes;
mod crashlog;
mod daemon;
mod danger;
mod db;
mod deltas;
mod events;
mod execs;
mod helper;
mod listeners;
mod notify;
mod pace;
mod pool;
mod ports;
mod quiet;
mod reporters;
mod socket;
mod sys;
#[cfg(test)]
mod testutil;

use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::os::fd::IntoRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};

use crate::collector::{MODULES, loggable};
use crate::config::Config;
use crate::crashlog::CrashLog;
use crate::daemon::{Daemon, local_date, unix_now};
use crate::danger::Danger;
use crate::sys::Sys;

const USAGE: &str = "usage: sysmand [--config PATH] [--once | --log]

  --config PATH  config file (default: $XDG_CONFIG_HOME/sysman/config.toml)
  --once         print one meta and one sample record, write nothing
  --log          print the crash log as JSON lines, oldest first";

/// By default glibc has a new connection fill one of 32 or more pools, each keeping what its largest reply took.
fn bound_heap() {
    #[cfg(target_env = "gnu")]
    // SAFETY: both calls only set the allocator's limits, and no other thread runs yet.
    unsafe {
        libc::mallopt(libc::M_ARENA_MAX, 2);
        libc::mallopt(libc::M_MMAP_THRESHOLD, 128 * 1024);
    }
}

/// Gives back what a burst left free, such as the records that waited for a slow disk.
fn trim_heap() {
    #[cfg(target_env = "gnu")]
    // SAFETY: malloc_trim only returns free heap pages to the kernel.
    unsafe {
        libc::malloc_trim(0);
    }
}

fn main() {
    bound_heap();
    if let Err(e) = run() {
        eprintln!("sysmand: {e:#}");
        let _stopped = finish();
        std::process::exit(1);
    }
}

static HISTORY: OnceLock<db::Shared> = OnceLock::new();

static STOP_FD: AtomicI32 = AtomicI32::new(-1);

extern "C" fn on_stop(signal: libc::c_int) {
    let byte = signal as u8;
    // SAFETY: write is async-signal-safe, and the byte outlives the call.
    unsafe { libc::write(STOP_FD.load(Ordering::Relaxed), (&raw const byte).cast(), 1) };
}

/// Tells the kernel that nobody listens any more, then writes what is held.
fn finish() -> impl Sized {
    let (stopped, last) = activity::stop();
    if let Some(history) = HISTORY.get() {
        history.finish(last);
    }
    stopped
}

/// Writes the history still in memory before a stop ends the process as it otherwise would.
fn flush_on_stop() -> Result<()> {
    let (mut stopped, fd) = UnixStream::pair()?;
    STOP_FD.store(fd.into_raw_fd(), Ordering::Relaxed);
    for signal in [libc::SIGTERM, libc::SIGINT] {
        // SAFETY: the handler only calls write; a signal the parent had ignored stays ignored.
        unsafe {
            if libc::signal(signal, on_stop as *const () as libc::sighandler_t) == libc::SIG_IGN {
                libc::signal(signal, libc::SIG_IGN);
            }
        }
    }
    thread::Builder::new().name("stop".into()).spawn(move || {
        let mut signal = [0];
        if stopped.read_exact(&mut signal).is_err() {
            return;
        }
        let _stopped = finish();
        // SAFETY: both calls take plain numbers.
        unsafe {
            libc::signal(signal[0].into(), libc::SIG_DFL);
            libc::raise(signal[0].into());
        }
    })?;
    Ok(())
}

/// Two collectors would give new processes the same ids in one database; the lock lasts as long as the file is open.
fn only_one(data: &Path) -> Result<File> {
    let path = data.join("sysmand.lock");
    let file = OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(&path)
        .with_context(|| format!("opening {}", path.display()))?;
    crashlog::lock(&file, &path)?;
    Ok(file)
}

fn printed(result: std::io::Result<()>) -> Result<()> {
    match result {
        // `sysmand --log | head` closes the pipe early; that is not an error
        Err(e) if e.kind() == std::io::ErrorKind::BrokenPipe => Ok(()),
        r => Ok(r?),
    }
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
            "--log" => {
                let mut out = std::io::BufWriter::new(std::io::stdout().lock());
                let log = config::data_dir().join("log");
                return printed(crashlog::print(&log, &mut out).and_then(|()| out.flush()));
            }
            "-h" | "--help" => {
                println!("{USAGE}");
                return Ok(());
            }
            _ => bail!("unknown argument {arg:?}\n\n{USAGE}"),
        }
    }

    let data = config::data_dir();
    let _lock = if once {
        None
    } else {
        crashlog::private_dir(&data)?;
        // SAFETY: no other thread runs yet. SQLite would use /var/tmp, on a disk whose free space nothing checks.
        unsafe { std::env::set_var("SQLITE_TMPDIR", &data) };
        Some(only_one(&data)?)
    };

    flush_on_stop()?;
    let config = Config::load(&config_path)?;
    let (general, retention) = (config.general.clone(), config.retention.clone());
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
        return printed(std::io::stdout().write_all(text.as_bytes()));
    }

    let log_days = retention.log_days;
    let snapshots = MODULES
        .iter()
        .filter(|s| s.snapshot)
        .map(|s| s.name.to_string())
        .collect();
    let events_days = retention.events_days;
    let mut db = db::Db::open(&data.join("history.db"), retention, snapshots)?;
    db.keep_connections(daemon.config().connections.clone());
    let activity = daemon.config().activity.clone();
    let command_lines = activity.command_lines;
    let (batches, waiting) = activity.enabled.then(|| mpsc::sync_channel(execs::QUEUE)).unzip();
    let programs = db.keep_programs(activity, waiting)?;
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
    let newest = db.newest();
    let open_alerts = open.iter().filter_map(notify::open_alert).collect();
    let rules = &daemon.config().alerts;
    let announce_kills = rules.enabled && rules.oom;
    let announce_ports = rules.enabled && rules.new_port;
    let announce_crashes = rules.enabled && rules.app_crash != config::AppCrash::Off;
    let announce_power = rules.enabled && rules.power_loss;
    let sys = Sys::host();
    let boot = sys
        .read_opt("/proc/sys/kernel/random/boot_id")
        .unwrap_or_default()
        .replace('-', "");
    let before = notify::Before {
        open,
        kills,
        crashes: if announce_crashes {
            db.events("crash", 0)?
        } else {
            Vec::new()
        },
        told: notify::Before::told(&saved),
        went_off: match saved
            .get(notify::POWER_LOSS)
            .and_then(|s| serde_json::from_str::<[String; 2]>(s).ok())
        {
            Some([ended, found_by]) if announce_power && found_by == boot => {
                db.events("boot_end", 0)?.into_iter().find(|e| e.key == ended)
            }
            _ => None,
        },
    };
    let options = notify::Options::new(reporters::Reporters::new(sys, rules));
    let mut history = db::Writer::spawn(db);
    let quiet = Arc::new(quiet::Quiet::open(
        saved.get(db::QUIET).map(String::as_str),
        rules,
        unix_now(),
        history.shared(),
    ));
    let mut alerts = alerts::Alerts::new(daemon.config(), open_alerts, counters, quiet.clone());
    let notifier = notify::spawn(history.sender(), before, quiet, options);
    let mut feed = notifier.feed();
    let hub = Arc::new(socket::Hub::default());
    let _ = hub.history.set(history.shared());
    let _ = hub.programs.set(programs.clone());
    let _ = HISTORY.set(history.shared());
    let log = Arc::new(Mutex::new(CrashLog::open(data.join("log"), log_days)?));
    let _ = hub.eraser.set(db::Eraser::start(history.shared(), log.clone()));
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
    let kernel_error = Arc::new(AtomicBool::new(false));
    events::spawn(
        history.sender(),
        events_state,
        events_days,
        events::Tell {
            kills: announce_kills.then(|| notifier.clone()),
            opened: announce_ports.then(|| notifier.clone()),
            crashes: announce_crashes.then(|| notifier.clone()),
            went_off: announce_power.then_some(events::WentOff {
                handle: notifier,
                boot,
                newest,
            }),
        },
        kernel_error.clone(),
        history.shared().forget_events(),
    );
    if daemon.config().connections.enabled {
        conn_history::spawn(history.sender(), Sys::host());
    }
    if let Some(batches) = batches {
        activity::start(command_lines, batches, programs);
    }
    // every module on the first tick, so slow ones are not missing for up to a minute after a start
    let mut first = true;
    let mut trimmed = 0;
    let mut danger = Danger::default();
    let mut meta = serde_json::Value::Null;
    let log = || log.lock().unwrap_or_else(PoisonError::into_inner);
    loop {
        daemon
            .pace
            .sleep(|| hub.watched() || kernel_error.load(Ordering::Relaxed));
        let now = unix_now();
        danger.expect(daemon.pace.every());
        alerts.expect(daemon.pace.every());
        let today = local_date(now);
        if log().day() != Some(today) {
            log().start_day(today);
            meta = daemon.meta_record();
            meta["history"] = serde_json::json!(history.status().latest());
            log().write(&meta, general.fsync)?;
            danger.set_meta(&meta);
            hub.publish(&meta);
            alerts.set_meta(&meta);
            history.send(meta.clone());
        } else if let Some(changed) = history.status().changed() {
            meta["history"] = serde_json::json!(changed);
            hub.publish(&meta);
        }
        let due = if first { None } else { Some(now.round() as u64) };
        first = false;
        if let Some(record) = daemon.sample_record(due) {
            let sync = danger.must_sync(&record, kernel_error.swap(false, Ordering::Relaxed));
            log().write(
                &loggable(&record, MODULES),
                general.fsync && (sync || general.fsync_every_sample),
            )?;
            hub.publish(&record);
            feed.send(alerts.observe(&record));
            for (rule, series) in alerts.never_seen(&record) {
                eprintln!("alerts: custom rule {rule}: no readings of {series}; the rule cannot fire until it appears");
            }
            history.send(record);
        }
        daemon
            .pace
            .decide(Instant::now(), || hub.watched() || danger.near() || alerts.waiting());
        let minute = now as u64 / 60;
        if std::mem::replace(&mut trimmed, minute) != minute {
            trim_heap();
        }
    }
}
