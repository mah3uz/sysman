use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, TryLockError};
use std::thread;
use std::time::{Duration, Instant};

use schema::helper::{self, Reading, Request, Sockets, Status};
use schema::open_files::{self, Answer, Deleted, Query};
use serde::Serialize;
use serde_json::{Value, json};

use crate::flows::Flows;
use crate::net::Net;
use crate::on_demand::OnDemand;
use crate::{procs, rapl, smart, startup, zypper};

const MIN_GAP: Duration = Duration::from_secs(1);
const MAX_CLIENTS: usize = 8;
// the longest path as JSON, every byte of it escaped
const MAX_LINE: u64 = 32 << 10;
const MAX_NUMBERS: usize = 256;
const WALK_LIMIT: Duration = Duration::from_secs(5);
const IDLE: Duration = Duration::from_secs(60);
pub const FLOWS_IDLE: Duration = Duration::from_secs(120);

/// Every data source; each one that fails is reported in `status` and leaves the others working.
pub struct Sources {
    pub root: PathBuf,
    pub net: Result<Net, String>,
    pub flows: OnDemand<Result<Flows, String>>,
    pub smart: Arc<Mutex<smart::Latest>>,
    /// Held while walking every process, so that a walk stuck in the kernel stops only later ones of its kind.
    pub open_files: Mutex<()>,
    /// As `open_files`, for walking every home folder.
    pub startup: Mutex<()>,
    /// As `open_files`, for unpacking zypper's history.
    pub zypper: Mutex<()>,
}

impl Sources {
    pub fn status(&self) -> Status {
        let mut features = BTreeMap::new();
        let mut errors = BTreeMap::new();
        let mut set = |name: &str, result: Result<(), String>| {
            features.insert(name.to_string(), result.is_ok());
            if let Err(e) = result {
                errors.insert(name.to_string(), e);
            }
        };
        set("rapl", rapl::read(&self.root).map(drop).map_err(|e| format!("{e:#}")));
        // pid 1 belongs to root, so reading its counters shows whether other users' processes are readable
        let init = self.root.join("proc/1/io");
        set(
            "proc_io",
            std::fs::read(&init)
                .map(drop)
                .map_err(|e| format!("{}: {e}", init.display())),
        );
        let (smart_ok, smart_error) = {
            let smart = self.smart.lock().expect("smart lock");
            (!smart.drives.is_empty(), smart.error.clone())
        };
        let smart_error = smart_error.or_else(|| (!smart_ok).then(|| "first pass not finished".into()));
        set(
            "smart",
            if smart_ok {
                Ok(())
            } else {
                Err(smart_error.clone().unwrap_or_default())
            },
        );
        if let Some(works) = zypper::works(&self.root) {
            set("zypper", works);
        }
        set("net", self.net.as_ref().map(drop).map_err(Clone::clone));
        let flows = self.flows.running();
        let flows = flows.as_ref().and_then(|f| f.get());
        if let Some(flows) = flows {
            set("flows", flows.as_ref().map(drop).map_err(Clone::clone));
        }
        // some drives read and others not: the feature works, and the reason for the rest is kept
        if let (true, Some(e)) = (smart_ok, smart_error) {
            errors.insert("smart".into(), e);
        }
        if let Ok(Net { missing: Some(e), .. }) = &self.net {
            errors.insert("net".into(), e.clone());
        }
        if let Some(Ok(Flows { missing: Some(e), .. })) = flows {
            errors.insert("flows".into(), e.clone());
        }
        Status {
            version: env!("CARGO_PKG_VERSION").to_string(),
            features,
            errors,
        }
    }

    pub fn read(&self) -> Reading {
        let net = self.net.as_ref().ok().map(Net::counts);
        Reading {
            rapl: rapl::read(&self.root).unwrap_or_default(),
            processes: procs::read(&self.root, net.as_ref()),
            smart: self.smart.lock().expect("smart lock").drives.clone(),
        }
    }

    pub fn sockets(&self) -> Result<Sockets, String> {
        Ok(Sockets {
            processes: procs::sockets(&self.root)?,
            total: None,
        })
    }

    pub fn connections(&self) -> Result<Sockets, String> {
        procs::connections(&self.root)
    }

    pub fn open(&self, pid: u32, start_ticks: u64) -> Result<Answer, String> {
        one_at_a_time(&self.open_files, WALK_LIMIT, |stop| {
            open_files::open_of(&self.root, pid, start_ticks, stop).map_err(|e| e.to_string())
        })?
    }

    pub fn users(&self, of: &Query) -> Result<Answer, String> {
        check(of)?;
        one_at_a_time(&self.open_files, WALK_LIMIT, |stop| {
            open_files::users_of(&self.root, of, stop)
        })?
    }

    pub fn deleted(&self) -> Result<Deleted, String> {
        one_at_a_time(&self.open_files, WALK_LIMIT, |stop| {
            open_files::deleted_held(&self.root, stop)
        })
    }

    pub fn startup(&self) -> Result<schema::startup::Answer, String> {
        one_at_a_time(&self.startup, WALK_LIMIT, |stop| startup::read(&self.root, stop))?
    }

    pub fn zypper(&self, since: Option<&str>) -> Result<schema::zypper::Answer, String> {
        one_at_a_time(&self.zypper, WALK_LIMIT, |stop| zypper::read(&self.root, since, stop))?
    }

    pub fn flows(&self) -> Result<helper::Flows, String> {
        self.flows
            .ask()
            .map_err(|e| format!("starting the idle thread: {e}"))?
            .get_or_init(|| Flows::load().map_err(|e| format!("{e:#}")))
            .as_ref()?
            .read()
            .map_err(|e| format!("{e:#}"))
    }
}

fn one_at_a_time<T>(
    walking: &Mutex<()>,
    limit: Duration,
    walk: impl FnOnce(&dyn Fn() -> bool) -> T,
) -> Result<T, String> {
    let asked = Instant::now();
    let _walking = loop {
        match walking.try_lock() {
            Ok(guard) => break guard,
            Err(TryLockError::Poisoned(p)) => break p.into_inner(),
            Err(TryLockError::WouldBlock) if asked.elapsed() < limit => thread::sleep(Duration::from_millis(20)),
            Err(TryLockError::WouldBlock) => {
                return Err("an earlier request of this kind is still waiting for a process or a disk".into());
            }
        }
    };
    let deadline = Instant::now() + limit;
    Ok(walk(&|| Instant::now() >= deadline))
}

fn check(of: &Query) -> Result<(), String> {
    match of {
        Query::Below(place) if !place.path.is_absolute() => Err("the folder's path must be absolute".into()),
        Query::Device {
            numbers, filesystems, ..
        } if numbers.len() + filesystems.len() > MAX_NUMBERS => {
            Err(format!("at most {MAX_NUMBERS} device numbers at once"))
        }
        _ => Ok(()),
    }
}

/// Spaces a client's answers at least `MIN_GAP` apart.
#[derive(Default)]
struct RateLimit {
    last: Option<Instant>,
}

impl RateLimit {
    fn wait(&self, now: Instant) -> Duration {
        self.last
            .map_or(Duration::ZERO, |last| (last + MIN_GAP).saturating_duration_since(now))
    }

    fn answered(&mut self, now: Instant) {
        self.last = Some(now);
    }
}

pub fn serve(listener: UnixListener, sources: Arc<Sources>) {
    let active = Arc::new(AtomicUsize::new(0));
    for stream in listener.incoming().flatten() {
        if active.fetch_add(1, Ordering::SeqCst) >= MAX_CLIENTS {
            active.fetch_sub(1, Ordering::SeqCst);
            continue;
        }
        let (sources, counter) = (sources.clone(), active.clone());
        let spawned = thread::Builder::new().name("client".into()).spawn(move || {
            // a panic must not use up one of the few places for good
            let _ = catch_unwind(AssertUnwindSafe(|| client(stream, &sources)));
            counter.fetch_sub(1, Ordering::SeqCst);
        });
        if spawned.is_err() {
            active.fetch_sub(1, Ordering::SeqCst);
        }
    }
}

fn client(stream: UnixStream, sources: &Sources) -> std::io::Result<()> {
    stream.set_read_timeout(Some(IDLE))?;
    let mut out = stream.try_clone()?;
    let mut input = BufReader::new(stream);
    let mut limit = RateLimit::default();
    loop {
        let mut line = String::new();
        if (&mut input).take(MAX_LINE).read_line(&mut line)? == 0 {
            return Ok(());
        }
        if !line.ends_with('\n') {
            writeln!(out, "{}", json!({"error": "request line too long"}))?;
            return Ok(());
        }
        thread::sleep(limit.wait(Instant::now()));
        writeln!(out, "{}", answer(&line, sources))?;
        limit.answered(Instant::now());
    }
}

fn answer(line: &str, sources: &Sources) -> String {
    fn or_error<T: Serialize>(found: Result<T, String>) -> serde_json::Result<Value> {
        match found {
            Ok(answer) => serde_json::to_value(answer),
            Err(e) => Ok(json!({ "error": e })),
        }
    }
    let reply = match serde_json::from_str::<Request>(line) {
        Ok(Request::Status) => serde_json::to_value(sources.status()),
        Ok(Request::Read) => serde_json::to_value(sources.read()),
        Ok(Request::Sockets) => or_error(sources.sockets()),
        Ok(Request::Connections) => or_error(sources.connections()),
        Ok(Request::Flows) => or_error(sources.flows()),
        Ok(Request::Open { pid, start_ticks }) => or_error(sources.open(pid, start_ticks)),
        Ok(Request::Users { of }) => or_error(sources.users(&of)),
        Ok(Request::Deleted) => or_error(sources.deleted()),
        Ok(Request::Startup) => or_error(sources.startup()),
        Ok(Request::Zypper { since }) => or_error(sources.zypper(since.as_deref())),
        Err(_) => Ok(json!({
            "error": r#"expected {"cmd":"status"}, {"cmd":"read"}, {"cmd":"sockets"}, {"cmd":"connections"}, {"cmd":"flows"}, {"cmd":"open"}, {"cmd":"users"}, {"cmd":"deleted"}, {"cmd":"startup"} or {"cmd":"zypper"}"#
        })),
    };
    reply.unwrap_or_else(|e| json!({"error": e.to_string()})).to_string()
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::MetadataExt;

    use super::*;

    fn sources(root: &std::path::Path) -> Sources {
        Sources {
            root: root.to_path_buf(),
            net: Err("loading: Operation not permitted".into()),
            flows: OnDemand::new(FLOWS_IDLE),
            smart: Arc::default(),
            open_files: Mutex::default(),
            startup: Mutex::default(),
            zypper: Mutex::default(),
        }
    }

    #[test]
    fn answers_are_spaced_a_second_apart_per_client() {
        // a client polling in a loop must not turn every /proc scan into a busy loop as root
        let t0 = Instant::now();
        let mut l = RateLimit::default();
        assert_eq!(l.wait(t0), Duration::ZERO, "the first answer is immediate");
        l.answered(t0);
        assert_eq!(l.wait(t0 + Duration::from_millis(300)), Duration::from_millis(700));
        assert_eq!(l.wait(t0 + Duration::from_millis(1200)), Duration::ZERO);
    }

    #[test]
    fn failing_sources_are_off_with_a_reason_and_the_rest_still_answer() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(root.path().join("proc/1")).unwrap();
        std::fs::write(root.path().join("proc/1/io"), "read_bytes: 1\nwrite_bytes: 2\n").unwrap();
        let s = sources(root.path());
        let status = s.status();
        assert!(status.features["proc_io"]);
        for off in ["rapl", "smart", "net"] {
            assert!(!status.features[off], "{off}");
            assert!(!status.errors[off].is_empty(), "{off} needs a reason");
        }
        assert!(s.read().rapl.is_empty());
    }

    #[test]
    fn flows_start_on_request_and_say_why_they_are_off() {
        let root = tempfile::tempdir().unwrap();
        let s = sources(root.path());
        let status = s.status();
        assert!(!status.features.contains_key("flows") && !status.errors.contains_key("flows"));
        assert!(s.flows.running().is_none(), "status must not start them");

        let off = || Err("loading: Operation not permitted".to_string());
        s.flows.ask().unwrap().get_or_init(off);
        let status = s.status();
        assert!(!status.features["flows"]);
        assert_eq!(status.errors["flows"], "loading: Operation not permitted");
        assert_eq!(s.flows(), Err("loading: Operation not permitted".to_string()));
    }

    #[test]
    fn unknown_requests_get_an_error_not_a_disconnect() {
        let root = tempfile::tempdir().unwrap();
        let s = sources(root.path());
        let reply: Value = serde_json::from_str(&answer(r#"{"cmd":"exec","arg":"rm"}"#, &s)).unwrap();
        assert!(reply["error"].as_str().unwrap().contains("status"));
        let reply: Value = serde_json::from_str(&answer("{\"cmd\":\"status\"}\n", &s)).unwrap();
        assert_eq!(reply["version"], env!("CARGO_PKG_VERSION"));
    }

    #[test]
    fn socket_answers_carry_pid_start_and_inodes_and_nothing_else() {
        // the socket's group may read this; any extra field widens what the helper reveals as root
        let root = tempfile::tempdir().unwrap();
        let p = root.path().join("proc/9");
        std::fs::create_dir_all(p.join("fd")).unwrap();
        std::fs::write(
            p.join("stat"),
            "9 (x) S 1 9 9 0 -1 0 0 0 0 0 0 0 0 0 20 0 1 0 555 1 1 0\n",
        )
        .unwrap();
        std::os::unix::fs::symlink("socket:[31337]", p.join("fd/3")).unwrap();
        std::os::unix::fs::symlink("/etc/shadow", p.join("fd/4")).unwrap();
        std::os::unix::fs::symlink("socket:[4242]", p.join("fd/5")).unwrap();
        let ask = |cmd: &str| -> Value {
            serde_json::from_str(&answer(&format!("{{\"cmd\":\"{cmd}\"}}\n"), &sources(root.path()))).unwrap()
        };
        for cmd in ["sockets", "connections"] {
            assert!(
                ask(cmd)["error"].as_str().unwrap().contains("proc/1/net"),
                "without the host's tables to filter by {cmd} has no answer"
            );
        }
        let net = root.path().join("proc/1/net");
        std::fs::create_dir_all(&net).unwrap();
        std::fs::write(
            net.join("tcp"),
            "  sl  local_address rem_address   st\n   0: 00000000:0016 00000000:0000 0A 0:0 0:0 0 0 0 31337 1\n   1: 0F02000A:D2F0 2A01A8C0:01BB 01 0:0 0:0 0 0 0 4242 1\n",
        )
        .unwrap();
        for (cmd, inode) in [("sockets", 31337), ("connections", 4242)] {
            assert_eq!(
                ask(cmd),
                json!({"processes": [{"pid": 9, "start_ticks": 555, "inodes": [inode]}]}),
                "{cmd}"
            );
        }
    }

    fn open_file_tree(root: &std::path::Path) {
        let p = root.join("proc/9");
        for d in ["fd", "fdinfo", "ns"] {
            std::fs::create_dir_all(p.join(d)).unwrap();
        }
        let write = |name: &str, text: &str| std::fs::write(p.join(name), text).unwrap();
        write("stat", "9 (x) S 1 9 9 0 -1 0 0 0 0 0 0 0 0 0 20 0 1 0 555 1 1 0\n");
        write("status", "Name:\tx\nUid:\t1001\t1001\t1001\t1001\n");
        write("mountinfo", "20 1 8:1 / / rw - nfs4 server:/ rw\n");
        write("maps", "");
        let link = |to: &str, name: &str| std::os::unix::fs::symlink(to, p.join(name)).unwrap();
        link("mnt:[1]", "ns/mnt");
        link("/", "root");
        for (fd, target) in [("3", "/srv/a/x"), ("4", "/home/someone/private")] {
            link(target, &format!("fd/{fd}"));
            write(&format!("fdinfo/{fd}"), "pos:\t0\nflags:\t0100000\nmnt_id:\t20\n");
        }
    }

    #[test]
    fn users_of_a_folder_names_nothing_outside_it() {
        let root = tempfile::tempdir().unwrap();
        open_file_tree(root.path());
        let s = sources(root.path());
        let ask = |line: &str| -> Value { serde_json::from_str(&answer(line, &s)).unwrap() };
        let reply = ask(r#"{"cmd":"users","of":{"below":{"mount":20,"fs":[8,1],"path":"/srv/a"}}}"#);
        let missed = json!({"unread": 0, "unreached": 0, "unchecked": 0, "hidden": true});
        let mut want = json!({"processes": [{"pid": 9, "start_ticks": 555, "uid": 1001, "entries": [
            {"use": "read", "kind": "file", "fd": 3, "path": "/srv/a/x", "dev": [8, 1], "deleted": false, "mount": 20}
        ]}]});
        want.as_object_mut()
            .unwrap()
            .extend(missed.as_object().unwrap().clone());
        assert_eq!(reply, want);
        let reply = ask(r#"{"cmd":"open","pid":9,"start_ticks":554}"#);
        assert!(
            reply["error"].as_str().unwrap().contains("ended"),
            "a reused pid: {reply}"
        );
        let reply = ask(r#"{"cmd":"open","pid":9,"start_ticks":555}"#);
        assert_eq!(reply["processes"][0]["entries"].as_array().unwrap().len(), 3);
        assert_eq!(ask(r#"{"cmd":"deleted"}"#)["files"], json!([]));
    }

    #[test]
    fn a_target_is_checked_before_any_process_is_read() {
        let root = tempfile::tempdir().unwrap();
        let s = sources(root.path());
        let of = |of: Value| s.users(&serde_json::from_value(of).unwrap()).unwrap_err();
        assert!(of(json!({"below": {"mount": 1, "fs": [8, 1], "path": "srv"}})).contains("absolute"));
        let many = vec![[8, 1]; MAX_NUMBERS + 1];
        assert!(of(json!({"device": {"block": true, "numbers": many}})).contains("at most"));
        let not_a_query: Value = serde_json::from_str(&answer(r#"{"cmd":"users","of":{"path":"/x"}}"#, &s)).unwrap();
        assert!(not_a_query["error"].as_str().unwrap().starts_with("expected "));
    }

    #[test]
    fn the_longest_folder_fits_a_request() {
        let path = "\u{1}".repeat(4096);
        let place = open_files::Place {
            mount: u32::MAX,
            fs: open_files::Dev(u32::MAX, u32::MAX),
            path: path.into(),
        };
        let line = serde_json::to_string(&Request::Users {
            of: Query::Below(place),
        })
        .unwrap();
        assert!((line.len() as u64) < MAX_LINE, "{}", line.len());
    }

    #[test]
    fn a_walk_stuck_in_the_kernel_blocks_only_its_own_kind_and_not_for_ever() {
        let root = tempfile::tempdir().unwrap();
        let s = sources(root.path());
        let stuck = s.open_files.lock().unwrap();
        let limit = Duration::from_millis(100);
        thread::scope(|scope| {
            let late = scope.spawn(|| one_at_a_time(&s.open_files, limit, |_| ()));
            assert!(late.join().unwrap().unwrap_err().contains("still waiting"));
        });
        s.status();
        drop(stuck);
        let mut walks = 0;
        one_at_a_time(&s.open_files, limit, |stop| {
            while !stop() {
                walks += 1;
            }
        })
        .unwrap();
        assert!(walks > 0, "a walk that is not stuck ends by itself");
    }

    #[test]
    fn startup_takes_nothing_from_the_client_and_says_why_it_has_no_answer() {
        let root = tempfile::tempdir().unwrap();
        let s = sources(root.path());
        let ask = |line: &str| -> Value { serde_json::from_str(&answer(line, &s)).unwrap() };
        assert!(
            ask(r#"{"cmd":"startup"}"#)["error"]
                .as_str()
                .unwrap()
                .contains("etc/passwd")
        );
        std::fs::create_dir(root.path().join("etc")).unwrap();
        std::fs::write(root.path().join("etc/passwd"), "").unwrap();
        std::fs::write(root.path().join("secret"), "x").unwrap();
        let nothing = json!({"items": [], "unreadable": []});
        assert_eq!(ask(r#"{"cmd":"startup"}"#), nothing);
        assert_eq!(ask(r#"{"cmd":"startup","path":"/secret","home":"/","uid":0}"#), nothing);
    }

    #[test]
    fn zypper_takes_only_a_time_and_says_why_it_has_no_answer() {
        let root = tempfile::tempdir().unwrap();
        let s = sources(root.path());
        let ask = |line: &str| -> Value { serde_json::from_str(&answer(line, &s)).unwrap() };
        assert!(!s.status().features.contains_key("zypper"), "no zypper, nothing to say");
        let missing = ask(r#"{"cmd":"zypper"}"#);
        assert!(missing["error"].as_str().unwrap().contains("/var/log/zypp"));
        std::fs::create_dir_all(root.path().join("var/log/zypp")).unwrap();
        assert!(s.status().features["zypper"]);
        let bad = ask(r#"{"cmd":"zypper","since":"../../etc/shadow"}"#);
        assert!(bad["error"].as_str().unwrap().starts_with("since must be"));
        std::fs::write(root.path().join("history"), "2026-12-01 10:00:00|install|x|1|x86_64|\n").unwrap();
        if std::fs::metadata(root.path()).unwrap().uid() != 0 {
            let elsewhere = ask(r#"{"cmd":"zypper","path":"/","folder":"/"}"#);
            assert!(
                elsewhere["error"].as_str().unwrap().contains("another user"),
                "{elsewhere}"
            );
        }
    }

    #[test]
    fn a_panic_does_not_use_up_a_place_for_good() {
        let root = tempfile::tempdir().unwrap();
        let s = Arc::new(sources(root.path()));
        let smart = s.smart.clone();
        let _ = thread::spawn(move || {
            let _held = smart.lock().unwrap();
            panic!("poisons the lock, so that every status request panics");
        })
        .join();
        let socket = root.path().join("helper.sock");
        let listener = UnixListener::bind(&socket).unwrap();
        thread::spawn(move || serve(listener, s));
        let ask = |cmd: &str| {
            let mut stream = UnixStream::connect(&socket).unwrap();
            stream.write_all(format!("{{\"cmd\":\"{cmd}\"}}\n").as_bytes()).unwrap();
            let mut reply = String::new();
            let _ = BufReader::new(stream).read_line(&mut reply);
            reply
        };
        for _ in 0..MAX_CLIENTS {
            assert_eq!(ask("status"), "");
        }
        let answered = (0..50).any(|_| {
            thread::sleep(Duration::from_millis(20));
            !ask("startup").is_empty()
        });
        assert!(answered, "eight panics must not close the helper to everyone");
    }
}
