use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::sync::mpsc::{self, Receiver, SyncSender, TrySendError};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use rustix::net::sockopt::socket_peercred;
use rustix::process::geteuid;
use schema::quiet::Unquiet;
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value, json};

use crate::collectors::processes::ProcessScanner;
use crate::connections::Connections;
use crate::daemon::unix_now;
use crate::db::{Eraser, ProgramStatus, Shared};
use crate::notify::Handle;
use crate::sys::Sys;

/// Lines a subscriber may fall behind before it is disconnected.
const SUBSCRIBER_QUEUE: usize = 32;

#[derive(Default)]
struct State {
    meta: Option<Arc<String>>,
    /// The latest sample's envelope plus each module's most recent value.
    latest: Map<String, Value>,
    subscribers: Vec<SyncSender<Arc<String>>>,
}

/// What the daemon has most recently produced, shared with socket clients.
#[derive(Default)]
pub struct Hub {
    state: Mutex<State>,
    pub history: OnceLock<Shared>,
    pub eraser: OnceLock<Arc<Eraser>>,
    pub programs: OnceLock<Arc<ProgramStatus>>,
}

impl Hub {
    pub fn publish(&self, record: &Value) {
        let line = Arc::new(record.to_string());
        let mut state = self.state.lock().expect("hub lock");
        match record["type"].as_str() {
            Some("meta") => state.meta = Some(line.clone()),
            Some("sample") => {
                for (k, v) in record.as_object().into_iter().flatten() {
                    if k != "errors" {
                        state.latest.insert(k.clone(), v.clone());
                    }
                }
            }
            _ => {}
        }
        // a client that cannot keep up is dropped rather than allowed to hold up the daemon
        state.subscribers.retain(|tx| match tx.try_send(line.clone()) {
            Ok(()) => true,
            Err(TrySendError::Full(_) | TrySendError::Disconnected(_)) => false,
        });
    }

    pub fn subscribe(&self) -> (Option<Arc<String>>, Receiver<Arc<String>>) {
        let (tx, rx) = mpsc::sync_channel(SUBSCRIBER_QUEUE);
        let mut state = self.state.lock().expect("hub lock");
        state.subscribers.push(tx);
        crate::pace::wake();
        (state.meta.clone(), rx)
    }

    /// Whether a client follows the samples.
    pub fn watched(&self) -> bool {
        !self.state.lock().expect("hub lock").subscribers.is_empty()
    }
}

/// True when a running daemon answers on `path`.
pub fn in_use(path: &Path) -> bool {
    UnixStream::connect(path).is_ok()
}

/// Binds the socket and serves clients on background threads.
pub fn serve(path: &Path, hub: Arc<Hub>, sys: Sys, alerts: Handle) -> Result<()> {
    if in_use(path) {
        bail!("{} is in use; is another sysmand running?", path.display());
    }
    // nothing answered, so any file there is left over from a daemon that died
    let _ = std::fs::remove_file(path);
    let listener = UnixListener::bind(path).with_context(|| format!("binding {}", path.display()))?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    thread::Builder::new().name("socket".into()).spawn(move || {
        for stream in listener.incoming().flatten() {
            let (hub, sys, alerts) = (hub.clone(), sys.clone(), alerts.clone());
            let _ = thread::Builder::new().name("client".into()).spawn(move || {
                let _ = client(stream, &hub, sys, &alerts);
            });
        }
    })?;
    Ok(())
}

fn client(stream: UnixStream, hub: &Hub, sys: Sys, alerts: &Handle) -> Result<()> {
    let mut out = stream.try_clone()?;
    let peer = socket_peercred(&stream).ok().map(|peer| peer.uid);
    let mut scanner: Option<ProcessScanner> = None;
    let mut table = Connections::default();
    for line in BufReader::new(stream).lines() {
        let line = line?;
        let request = serde_json::from_str::<Value>(&line).unwrap_or_default();
        let reply = match request["cmd"].as_str() {
            Some("meta") => hub
                .state
                .lock()
                .expect("hub lock")
                .meta
                .as_deref()
                .cloned()
                .unwrap_or_else(|| error("no meta record yet")),
            Some("latest") => {
                let state = hub.state.lock().expect("hub lock");
                if state.latest.is_empty() {
                    error("no sample yet")
                } else {
                    Value::Object(state.latest.clone()).to_string()
                }
            }
            Some("processes") => processes(&mut scanner, &sys).unwrap_or_else(|e| error(&format!("{e:#}"))),
            Some("listeners") => listeners(&sys).unwrap_or_else(|e| error(&format!("{e:#}"))),
            Some("connections") => connections(&mut table, &sys).unwrap_or_else(|e| error(&format!("{e:#}"))),
            Some("activity") => match hub.programs.get() {
                Some(status) => answer("activity", &status.get()),
                None => error("no history yet"),
            },
            Some("test_alert") => match alerts.test() {
                Ok(()) => json!({"type": "test_alert", "sent": true}).to_string(),
                Err(e) => error(&e),
            },
            Some("flush") => match hub.history.get().map(Shared::flush) {
                Some(Ok(())) => json!({"type": "flush"}).to_string(),
                Some(Err(e)) => error(&format!("{e:#}")),
                None => error("no history yet"),
            },
            Some("delete") if peer != Some(geteuid()) => error("only the user whose history it is can delete from it"),
            Some("delete") => match hub.eraser.get().map(|eraser| eraser.ask(request.clone())) {
                Some(Ok(job)) => answer("delete", &job),
                Some(Err(e)) => error(&format!("{e:#}")),
                None => error("no history yet"),
            },
            Some("delete_status") => match hub.eraser.get().and_then(|e| e.status(request["id"].as_u64())) {
                Some(job) => answer("delete_status", &job),
                None => error("no such delete"),
            },
            Some("quiet" | "unquiet") if peer != Some(geteuid()) => {
                error("only the user who gets the notifications can change which are quiet")
            }
            Some("quiet") => match fields(&request).and_then(|ask| alerts.quiet(ask)) {
                Ok(entry) => answer("quiet", &entry),
                Err(e) => error(&format!("{e:#}")),
            },
            Some("unquiet") => {
                let undone = fields(&request).and_then(|u: Unquiet| alerts.unquiet(u.id).map(|()| u));
                match undone {
                    Ok(undone) => answer("unquiet", &undone),
                    Err(e) => error(&format!("{e:#}")),
                }
            }
            Some("quiet_list") => json!({
                "type": "quiet_list",
                "quiet": alerts.quiet_list(),
                "app_crash": alerts.crash_notices(),
            })
            .to_string(),
            Some("subscribe") => return stream_records(hub, &mut out),
            Some(other) => error(&format!(
                "unknown command {other:?}; known: meta, latest, subscribe, processes, listeners, connections, activity, test_alert, quiet, unquiet, quiet_list, flush, delete, delete_status"
            )),
            None => error(r#"expected a JSON object like {"cmd":"latest"}"#),
        };
        writeln!(out, "{reply}")?;
    }
    Ok(())
}

fn stream_records(hub: &Hub, out: &mut UnixStream) -> Result<()> {
    let (meta, rx) = hub.subscribe();
    if let Some(meta) = meta {
        writeln!(out, "{meta}")?;
    }
    for line in rx {
        writeln!(out, "{line}")?;
    }
    Ok(())
}

/// The full process table, with CPU rates relative to this client's previous request.
fn processes(scanner: &mut Option<ProcessScanner>, sys: &Sys) -> Result<String> {
    if scanner.is_none() {
        let mut fresh = ProcessScanner::new(sys.clone(), true, 4096)?;
        fresh.scan()?;
        fresh.fill_helper(&mut []);
        // a rate needs two readings; half a second keeps the first answer quick
        thread::sleep(Duration::from_millis(500));
        *scanner = Some(fresh);
    }
    let scanner = scanner.as_mut().expect("set above");
    let mut table = scanner.scan()?.context("no rates yet")?;
    scanner.fill_table(&mut table.rows);
    scanner.fill_helper(&mut table.rows);
    let mut reply = serde_json::to_value(table)?;
    reply["type"] = "processes".into();
    reply["t"] = json!((unix_now() * 1000.0).round() / 1000.0);
    Ok(reply.to_string())
}

fn listeners(sys: &Sys) -> Result<String> {
    let found = crate::listeners::scan(sys)?;
    let mut reply = json!({
        "type": "listeners",
        "t": (unix_now() * 1000.0).round() / 1000.0,
        "listeners": found.listeners,
    });
    if let Some(e) = found.holders_error {
        reply["holders_error"] = json!(e);
    }
    Ok(reply.to_string())
}

fn connections(table: &mut Connections, sys: &Sys) -> Result<String> {
    let mut reply = serde_json::to_value(table.scan(sys)?)?;
    reply["type"] = "connections".into();
    Ok(reply.to_string())
}

fn fields<T: DeserializeOwned>(request: &Value) -> Result<T> {
    let mut fields = request.clone();
    if let Some(fields) = fields.as_object_mut() {
        fields.remove("cmd");
    }
    Ok(serde_json::from_value(fields)?)
}

fn answer(kind: &str, what: &impl Serialize) -> String {
    let mut reply = json!({ "type": kind });
    if let (Some(reply), Value::Object(what)) = (reply.as_object_mut(), json!(what)) {
        reply.extend(what);
    }
    reply.to_string()
}

fn error(msg: &str) -> String {
    json!({ "error": msg }).to_string()
}

#[cfg(test)]
mod tests {
    use std::io::Read;

    use super::*;
    use crate::notify::{self, Options};
    use crate::testutil::Fixture;

    fn no_alerts() -> Handle {
        notify::spawn(
            mpsc::sync_channel(1).0,
            notify::Before::default(),
            Arc::default(),
            Options::no_bus(),
        )
    }

    fn start(hub: &Arc<Hub>) -> (tempfile::TempDir, std::path::PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("s.sock");
        serve(&path, hub.clone(), Sys::host(), no_alerts()).unwrap();
        (dir, path)
    }

    fn ask(path: &Path, cmd: &str) -> Value {
        let mut s = UnixStream::connect(path).unwrap();
        writeln!(s, r#"{{"cmd":"{cmd}"}}"#).unwrap();
        let mut line = String::new();
        BufReader::new(s).read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap()
    }

    #[test]
    fn latest_then_subscribe_on_one_connection_answers_both() {
        let hub = Arc::new(Hub::default());
        let (_dir, path) = start(&hub);
        let mut s = UnixStream::connect(&path).unwrap();
        writeln!(s, "{{\"cmd\":\"latest\"}}\n{{\"cmd\":\"subscribe\"}}").unwrap();
        let mut lines = BufReader::new(s).lines();
        assert_eq!(lines.next().unwrap().unwrap(), r#"{"error":"no sample yet"}"#);
        while hub.state.lock().unwrap().subscribers.is_empty() {
            thread::sleep(Duration::from_millis(5));
        }
        hub.publish(&sample(1.0, "cpu", 5));
        let next: Value = serde_json::from_str(&lines.next().unwrap().unwrap()).unwrap();
        assert_eq!(next["cpu"], 5);
    }

    fn sample(t: f64, module: &str, v: i64) -> Value {
        json!({"type": "sample", "schema": 3, "t": t, "time": "x", module: v})
    }

    #[test]
    fn latest_keeps_each_modules_most_recent_value() {
        // slow modules appear on few ticks; a client asking between them still needs their last value
        let hub = Arc::new(Hub::default());
        let (_dir, path) = start(&hub);
        hub.publish(&sample(1.0, "fs", 10));
        hub.publish(&sample(2.0, "cpu", 5));
        hub.publish(&sample(3.0, "cpu", 6));
        let latest = ask(&path, "latest");
        assert_eq!(
            (latest["fs"].as_i64(), latest["cpu"].as_i64(), latest["t"].as_f64()),
            (Some(10), Some(6), Some(3.0))
        );
    }

    #[test]
    fn subscriber_gets_meta_then_new_samples() {
        let hub = Arc::new(Hub::default());
        let (_dir, path) = start(&hub);
        hub.publish(&json!({"type": "meta", "t": 0.0}));
        let mut s = UnixStream::connect(&path).unwrap();
        writeln!(s, r#"{{"cmd":"subscribe"}}"#).unwrap();
        let mut lines = BufReader::new(s).lines();
        assert_eq!(
            serde_json::from_str::<Value>(&lines.next().unwrap().unwrap()).unwrap()["type"],
            "meta"
        );
        // the subscription is registered once meta is written; publish after that
        hub.publish(&sample(1.0, "cpu", 1));
        assert_eq!(
            serde_json::from_str::<Value>(&lines.next().unwrap().unwrap()).unwrap()["cpu"],
            1
        );
    }

    #[test]
    fn flush_answers_once_the_app_can_read_every_sample_so_far() {
        let hub = Arc::new(Hub::default());
        let (dir, path) = start(&hub);
        assert_eq!(ask(&path, "flush")["error"], "no history yet");
        let file = dir.path().join("h.db");
        let mut db = crate::db::Db::open(&file, Default::default(), Default::default()).unwrap();
        for t in [120., 122., 124.] {
            db.write(&sample(t, "cpu", 5)).unwrap();
        }
        let writer = crate::db::Writer::spawn(db);
        let _ = hub.history.set(writer.shared());
        let stored = || {
            let db = rusqlite::Connection::open(&file).unwrap();
            let tx = db.unchecked_transaction().unwrap();
            let reader = store::Reader::default();
            let all = reader.read(&tx, store::Kind::Points, store::Ids::All, 0, i64::MAX);
            all.unwrap().len()
        };
        assert_eq!(stored(), 1, "the rest of the minute is held");
        assert_eq!(ask(&path, "flush"), json!({"type": "flush"}));
        assert_eq!(stored(), 3);
    }

    #[test]
    fn a_subscriber_that_stops_reading_is_dropped() {
        let hub = Arc::new(Hub::default());
        let (_dir, path) = start(&hub);
        let mut s = UnixStream::connect(&path).unwrap();
        writeln!(s, r#"{{"cmd":"subscribe"}}"#).unwrap();
        while hub.state.lock().unwrap().subscribers.is_empty() {
            thread::sleep(Duration::from_millis(5));
        }
        let big = json!({"type": "sample", "t": 1.0, "blob": "x".repeat(64 * 1024)});
        for _ in 0..200 {
            hub.publish(&big);
        }
        assert!(
            hub.state.lock().unwrap().subscribers.is_empty(),
            "a stalled client must not keep a queue"
        );
        // the client sees the stream end rather than hang forever
        s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let mut sink = Vec::new();
        assert!(s.read_to_end(&mut sink).is_ok());
    }

    #[test]
    fn full_process_table_on_demand() {
        let hub = Arc::new(Hub::default());
        let (_dir, path) = start(&hub);
        let reply = ask(&path, "processes");
        let me = std::process::id() as u64;
        let rows = reply["rows"].as_array().unwrap();
        assert!(
            rows.iter().any(|r| r["pid"].as_u64() == Some(me)),
            "the full table, not a top N, includes this test process"
        );
    }

    #[test]
    fn listeners_name_this_process_as_holder_of_the_ports_it_bound() {
        // read from the real kernel tables, so their byte order and layout are checked too
        let tcp = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let udp = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        let hub = Arc::new(Hub::default());
        let (_dir, path) = start(&hub);
        let reply = ask(&path, "listeners");
        let listeners: Vec<schema::listeners::Listener> =
            serde_json::from_value(reply["listeners"].clone()).expect("listeners fit the schema");
        let me = std::process::id();
        for (protocol, port) in [
            (schema::listeners::Protocol::Tcp, tcp.local_addr().unwrap().port()),
            (schema::listeners::Protocol::Udp, udp.local_addr().unwrap().port()),
        ] {
            let l = listeners
                .iter()
                .find(|l| l.protocol == protocol && l.port == port)
                .unwrap_or_else(|| panic!("{protocol:?} {port} not listed"));
            assert_eq!(l.address, std::net::IpAddr::from([127, 0, 0, 1]));
            assert!(l.holders.iter().any(|h| h.pid == me), "{l:?}");
        }
    }

    #[test]
    fn connections_find_both_ends_of_a_loopback_pair_with_its_process_and_bytes() {
        use schema::connections::{Connection, Direction, Proto, Table};
        for bind in ["127.0.0.1:0", "[::1]:0"] {
            let Ok(server) = std::net::TcpListener::bind(bind) else {
                eprintln!("skipped {bind}: no such address here");
                continue;
            };
            let mut near = std::net::TcpStream::connect(server.local_addr().unwrap()).unwrap();
            let (mut far, _) = server.accept().unwrap();
            near.write_all(&[1; 3000]).unwrap();
            far.read_exact(&mut [0; 3000]).unwrap();
            far.write_all(&[2; 200]).unwrap();
            near.read_exact(&mut [0; 200]).unwrap();
            let udp_far = std::net::UdpSocket::bind(bind).unwrap();
            let udp = std::net::UdpSocket::bind(bind).unwrap();
            udp.connect(udp_far.local_addr().unwrap()).unwrap();

            let hub = Arc::new(Hub::default());
            let (_dir, path) = start(&hub);
            let s = UnixStream::connect(&path).unwrap();
            let mut lines = BufReader::new(s.try_clone().unwrap()).lines();
            let mut ask = || {
                writeln!(&s, r#"{{"cmd":"connections"}}"#).unwrap();
                let reply: Value = serde_json::from_str(&lines.next().unwrap().unwrap()).unwrap();
                assert_eq!(reply["type"], "connections", "{reply}");
                serde_json::from_value::<Table>(reply).unwrap()
            };
            let find = |t: &Table, proto, local: std::net::SocketAddr| -> Connection {
                let mut rows = t
                    .connections
                    .iter()
                    .filter(|c| c.proto == proto && c.local.port == local.port() && c.local.addr == local.ip());
                let row = rows.next().unwrap_or_else(|| panic!("{proto:?} {local} not listed"));
                assert!(rows.next().is_none(), "{local} listed once");
                row.clone()
            };
            let first = ask();
            let (out, inn) = (
                find(&first, Proto::Tcp, near.local_addr().unwrap()),
                find(&first, Proto::Tcp, far.local_addr().unwrap()),
            );
            assert_eq!((out.direction, inn.direction), (Direction::Out, Direction::In));
            assert_eq!((out.remote, inn.remote), (inn.local, out.local));
            for c in [&out, &inn, &find(&first, Proto::Udp, udp.local_addr().unwrap())] {
                assert_eq!((c.pid, c.state.as_str()), (Some(std::process::id()), "established"));
                // SAFETY: geteuid has no preconditions.
                assert_eq!(c.uid, unsafe { libc::geteuid() });
            }
            assert_eq!((inn.rx_bytes, out.rx_bytes), (Some(3000), Some(200)));
            assert!(out.rtt_us.is_some() && out.retransmits.is_some());

            // what was sent counts once acknowledged, which may take a moment; opening counts as one byte
            let sent = (0..200).any(|_| {
                thread::sleep(Duration::from_millis(5));
                let t = ask();
                let c = find(&t, Proto::Tcp, near.local_addr().unwrap());
                assert_eq!((c.cookie, c.since), (out.cookie, out.since));
                matches!(c.tx_bytes, Some(3000 | 3001))
            });
            assert!(sent, "3000 bytes sent, {:?} counted", out.tx_bytes);
        }
    }

    #[test]
    fn process_identities_are_cached_per_client_and_dropped_with_the_process() {
        // the Processes tab asks every second; re-reading every cmdline and exe each time is the cost this avoids
        let f = Fixture::new()
            .file(
                "proc/5/stat",
                "5 (a) S 1 1 1 0 -1 0 0 0 0 0 10 0 0 0 20 0 1 0 7 100000 10 0 0\n",
            )
            .file("proc/5/cmdline", "first\0");
        let mut scanner = None;
        let cmdline = |reply: String| {
            let v: Value = serde_json::from_str(&reply).unwrap();
            v["rows"][0]["cmdline"].as_str().map(str::to_owned)
        };
        assert_eq!(
            cmdline(processes(&mut scanner, &f.sys()).unwrap()).as_deref(),
            Some("first")
        );
        std::fs::write(f.path().join("proc/5/cmdline"), "second\0").unwrap();
        assert_eq!(
            cmdline(processes(&mut scanner, &f.sys()).unwrap()).as_deref(),
            Some("first"),
            "a running instance keeps its cached command line"
        );
        assert_eq!(scanner.as_ref().unwrap().cached_identities(), 1);
        std::fs::remove_dir_all(f.path().join("proc/5")).unwrap();
        processes(&mut scanner, &f.sys()).unwrap();
        assert_eq!(
            scanner.as_ref().unwrap().cached_identities(),
            0,
            "an exited process leaves no entry"
        );
    }

    #[test]
    fn bad_requests_get_an_error_line_not_a_hangup() {
        let hub = Arc::new(Hub::default());
        let (_dir, path) = start(&hub);
        let unknown = ask(&path, "frobnicate")["error"].as_str().unwrap().to_owned();
        assert!(unknown.contains("unknown command"));
        assert!(
            unknown.contains("connections") && unknown.contains("activity"),
            "{unknown}"
        );
        assert_eq!(ask(&path, "activity")["error"], "no history yet");
        assert!(ask(&path, "meta")["error"].is_string());
    }

    #[test]
    fn refuses_to_steal_a_live_socket_but_replaces_a_stale_one() {
        let hub = Arc::new(Hub::default());
        let (_dir, path) = start(&hub);
        assert!(serve(&path, hub.clone(), Sys::host(), no_alerts()).is_err());

        let dir = tempfile::tempdir().unwrap();
        let stale = dir.path().join("s.sock");
        drop(UnixListener::bind(&stale).unwrap());
        assert!(serve(&stale, hub, Sys::host(), no_alerts()).is_ok());
    }

    #[test]
    fn a_change_of_what_is_quiet_is_answered_with_the_entry_or_the_reason() {
        let hub = Arc::new(Hub::default());
        let (_dir, path) = start(&hub);
        let ask = |request: Value| {
            let mut s = UnixStream::connect(&path).unwrap();
            writeln!(s, "{request}").unwrap();
            let mut line = String::new();
            BufReader::new(s).read_line(&mut line).unwrap();
            serde_json::from_str::<Value>(&line).unwrap()
        };
        let made = ask(json!({"cmd": "quiet", "rule": "drive_health", "entity": "WD-A", "for": "good"}));
        let since = made["since"].as_i64().unwrap();
        let entry = json!({"id": 1, "source": "user", "rule": "drive_health", "entity": "WD-A",
            "title": "Drive WD-A is failing", "since": since, "until": null, "until_restart": false, "critical": true});
        let mut want = entry.clone();
        want["type"] = "quiet".into();
        assert_eq!(made, want);
        assert_eq!(
            ask(json!({"cmd": "quiet_list"})),
            json!({"type": "quiet_list", "quiet": [entry], "app_crash": {"state": "told", "by": null, "why": null}})
        );
        for (request, says) in [
            (json!({"cmd": "quiet", "rule": "disk", "for": "good"}), "unknown rule"),
            // a misspelt entity must not silence the whole rule
            (
                json!({"cmd": "quiet", "rule": "disk_space", "entty": "/", "for": "good"}),
                "unknown field `entty`",
            ),
            (
                json!({"cmd": "quiet", "rule": "disk_space", "for": "ever"}),
                "expected `today` or `good`",
            ),
            (json!({"cmd": "quiet", "rule": "disk_space"}), "missing field `for`"),
            (json!({"cmd": "unquiet"}), "missing field `id`"),
            (json!({"cmd": "unquiet", "id": 7}), "nothing with the id 7 is quiet"),
        ] {
            let e = ask(request.clone());
            assert!(e["error"].as_str().is_some_and(|e| e.contains(says)), "{request}: {e}");
        }
        assert_eq!(
            ask(json!({"cmd": "unquiet", "id": 1})),
            json!({"type": "unquiet", "id": 1})
        );
        assert_eq!(ask(json!({"cmd": "quiet_list"}))["quiet"], json!([]));
    }
}
