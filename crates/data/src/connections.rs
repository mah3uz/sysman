use std::collections::HashMap;
use std::ffi::CStr;
use std::io::{BufRead, BufReader, Write};
use std::mem;
use std::net::{IpAddr, SocketAddr};
use std::path::Path;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use schema::connections::{Proto, Table};
use schema::listeners::Listeners;
use serde::Deserialize;
use serde::de::DeserializeOwned;

use crate::logs::user_name;
use crate::socket::Until;

/// The daemon itself waits up to 3 s on the helper.
const REPLY_TIMEOUT: Duration = Duration::from_secs(10);
const LISTENERS_EVERY: u64 = 5;
/// Fedora and openSUSE may ship the file only below `/usr`.
const SERVICES: [&str; 2] = ["/etc/services", "/usr/etc/services"];

#[derive(Debug, Clone, PartialEq)]
pub enum Problem {
    NoDaemon,
    TooOld,
    Failed(String),
}

#[derive(Debug, Clone, Default)]
pub struct Reading {
    pub table: Table,
    /// What was open at this time may have been open for longer: the daemon counts from the first request.
    pub began: u64,
    /// Asked for less often than the connections, as programs seldom start or stop listening.
    pub listeners: Option<Result<Listeners, String>>,
    pub commands: HashMap<u32, String>,
    pub users: HashMap<u32, String>,
}

#[derive(Default)]
pub struct Client {
    stream: Option<BufReader<Until>>,
    asked: u64,
    began: u64,
    commands: HashMap<(u32, u64), String>,
    users: HashMap<u32, String>,
}

impl Client {
    pub fn ask(&mut self, path: Option<&Path>) -> Result<Reading, Problem> {
        let path = path.ok_or(Problem::NoDaemon)?;
        services();
        let mut table: Table = self.request(path, "connections")?;
        if self.began == 0 {
            self.began = table.t as u64;
        }
        for c in &mut table.connections {
            for text in [&mut c.comm, &mut c.unit, &mut c.user].into_iter().flatten() {
                clean(text);
            }
        }
        let listeners = self.asked.is_multiple_of(LISTENERS_EVERY).then(|| {
            let mut found: Listeners = self.request(path, "listeners").map_err(|p| match p {
                Problem::Failed(e) => e,
                Problem::NoDaemon | Problem::TooOld => "the collector did not answer".to_owned(),
            })?;
            found
                .listeners
                .iter_mut()
                .flat_map(|l| &mut l.holders)
                .for_each(|h| clean(&mut h.comm));
            Ok(found)
        });
        self.asked += 1;
        if let Some(Ok(found)) = &listeners {
            for l in &found.listeners {
                self.users
                    .entry(l.uid)
                    .or_insert_with(|| user_name(l.uid).unwrap_or_else(|| l.uid.to_string()));
            }
        }
        let instances: Vec<(u32, u64)> = table
            .connections
            .iter()
            .filter_map(|c| c.pid.zip(c.start_ticks))
            .collect();
        let mut known = mem::take(&mut self.commands);
        for instance in instances {
            let command = known.remove(&instance);
            self.commands
                .entry(instance)
                .or_insert_with(|| command.unwrap_or_else(|| command_line(instance.0)));
        }
        Ok(Reading {
            table,
            began: self.began,
            listeners,
            commands: self
                .commands
                .iter()
                .map(|(&(pid, _), text)| (pid, text.clone()))
                .collect(),
            users: self.users.clone(),
        })
    }

    pub fn table(&mut self, path: Option<&Path>) -> Result<Table, Problem> {
        self.request(path.ok_or(Problem::NoDaemon)?, "connections")
    }

    pub fn listeners(&mut self, path: Option<&Path>) -> Result<Listeners, Problem> {
        self.request(path.ok_or(Problem::NoDaemon)?, "listeners")
    }

    fn request<T: DeserializeOwned>(&mut self, path: &Path, cmd: &str) -> Result<T, Problem> {
        let deadline = Instant::now() + REPLY_TIMEOUT;
        let line = match self.exchange(cmd, deadline) {
            Some(line) => line,
            None => {
                let stream = Until::connect(path, deadline).map_err(|_| Problem::NoDaemon)?;
                self.stream = Some(BufReader::new(stream));
                (self.asked, self.began) = (0, 0);
                self.exchange(cmd, deadline)
                    .ok_or_else(|| Problem::Failed("The collector did not answer.".into()))?
            }
        };
        parse(&line)
    }

    fn exchange(&mut self, cmd: &str, deadline: Instant) -> Option<String> {
        let mut stream = self.stream.take()?;
        stream.get_mut().deadline = deadline;
        let mut line = String::new();
        writeln!(stream.get_mut(), r#"{{"cmd":"{cmd}"}}"#).ok()?;
        (stream.read_line(&mut line).ok()? > 0).then(|| {
            self.stream = Some(stream);
            line
        })
    }
}

fn parse<T: DeserializeOwned>(line: &str) -> Result<T, Problem> {
    #[derive(Deserialize)]
    struct Refusal {
        error: String,
    }
    serde_json::from_str(line).map_err(|e| match serde_json::from_str::<Refusal>(line) {
        Ok(Refusal { error }) if error.starts_with("unknown command") => Problem::TooOld,
        Ok(Refusal { error }) => Problem::Failed(error),
        Err(_) => Problem::Failed(format!("The collector's answer could not be read: {e}")),
    })
}

fn clean(text: &mut String) {
    text.retain(|c| !c.is_control());
}

pub fn command_line(pid: u32) -> String {
    let raw = std::fs::read(format!("/proc/{pid}/cmdline")).unwrap_or_default();
    let mut text = String::from_utf8_lossy(&raw).replace('\0', " ");
    clean(&mut text);
    text.trim().to_owned()
}

fn services() -> &'static HashMap<(Proto, u16), String> {
    static NAMES: OnceLock<HashMap<(Proto, u16), String>> = OnceLock::new();
    NAMES.get_or_init(|| {
        let text = SERVICES.iter().find_map(|path| std::fs::read_to_string(path).ok());
        parse_services(&text.unwrap_or_default())
    })
}

/// The registered name of a port, which says what usually uses it and not what does.
pub fn service(proto: Proto, port: u16) -> Option<&'static str> {
    services().get(&(proto, port)).map(String::as_str)
}

fn parse_services(text: &str) -> HashMap<(Proto, u16), String> {
    let mut names = HashMap::new();
    for line in text.lines() {
        let mut words = line.split('#').next().unwrap_or_default().split_whitespace();
        let (Some(name), Some((port, proto))) = (words.next(), words.next().and_then(|w| w.split_once('/'))) else {
            continue;
        };
        let proto = match proto {
            "tcp" => Proto::Tcp,
            "udp" => Proto::Udp,
            _ => continue,
        };
        if let Ok(port) = port.parse() {
            names.entry((proto, port)).or_insert_with(|| name.to_owned());
        }
    }
    names
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Network {
    Machine,
    Local,
    Provider,
    Internet,
}

impl Network {
    pub fn label(self) -> &'static str {
        match self {
            Self::Machine => "This machine",
            Self::Local => "Local network",
            Self::Provider => "VPN or provider's network",
            Self::Internet => "Internet",
        }
    }
}

pub fn network(address: IpAddr) -> Network {
    match address {
        a if a.is_loopback() => Network::Machine,
        IpAddr::V4(a) if a.is_private() || a.is_link_local() || a.is_multicast() || a.is_broadcast() => Network::Local,
        // 100.64.0.0/10, which a provider or a VPN such as Tailscale hands out
        IpAddr::V4(a) if a.octets()[0] == 100 && a.octets()[1] & 0xc0 == 64 => Network::Provider,
        IpAddr::V6(a) if a.is_unique_local() || a.is_unicast_link_local() || a.is_multicast() => Network::Local,
        _ => Network::Internet,
    }
}

/// Asks the system's resolver, which may send the address to a DNS server; `None` when it has no name.
pub fn look_up(address: IpAddr) -> Result<Option<String>, String> {
    // SAFETY: an all-zero sockaddr_storage is valid, and it is large enough for either family written into it.
    let mut storage: libc::sockaddr_storage = unsafe { mem::zeroed() };
    let len = match SocketAddr::new(address, 0) {
        SocketAddr::V4(a) => {
            let sin = libc::sockaddr_in {
                sin_family: libc::AF_INET as libc::sa_family_t,
                sin_port: 0,
                sin_addr: libc::in_addr {
                    s_addr: u32::from_ne_bytes(a.ip().octets()),
                },
                sin_zero: [0; 8],
            };
            // SAFETY: sockaddr_storage is aligned for and at least as large as sockaddr_in.
            unsafe { (&raw mut storage).cast::<libc::sockaddr_in>().write(sin) };
            size_of::<libc::sockaddr_in>()
        }
        SocketAddr::V6(a) => {
            let sin6 = libc::sockaddr_in6 {
                sin6_family: libc::AF_INET6 as libc::sa_family_t,
                sin6_port: 0,
                sin6_flowinfo: 0,
                sin6_addr: libc::in6_addr {
                    s6_addr: a.ip().octets(),
                },
                sin6_scope_id: 0,
            };
            // SAFETY: sockaddr_storage is aligned for and at least as large as sockaddr_in6.
            unsafe { (&raw mut storage).cast::<libc::sockaddr_in6>().write(sin6) };
            size_of::<libc::sockaddr_in6>()
        }
    };
    let mut host = [0 as libc::c_char; libc::NI_MAXHOST as usize];
    // SAFETY: the address and buffer are live for the call and their lengths are given.
    let code = unsafe {
        libc::getnameinfo(
            (&raw const storage).cast(),
            len as libc::socklen_t,
            host.as_mut_ptr(),
            host.len() as libc::socklen_t,
            std::ptr::null_mut(),
            0,
            libc::NI_NAMEREQD,
        )
    };
    match code {
        0 => {
            // SAFETY: getnameinfo ends the name with a nul when it succeeds.
            let mut name = unsafe { CStr::from_ptr(host.as_ptr()) }.to_string_lossy().into_owned();
            clean(&mut name);
            Ok(Some(name))
        }
        libc::EAI_NONAME => Ok(None),
        // SAFETY: gai_strerror returns a static string for every code.
        code => Err(unsafe { CStr::from_ptr(libc::gai_strerror(code)) }
            .to_string_lossy()
            .into_owned()),
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::net::UnixListener;
    use std::path::PathBuf;
    use std::sync::mpsc::{self, Receiver};
    use std::thread;

    use serde_json::{Value, json};

    use super::*;

    fn table(t: f64, comm: &str) -> Value {
        json!({"type": "connections", "t": t, "total": 1, "connections": [{
            "proto": "tcp", "state": "established", "direction": "out",
            "local": {"addr": "10.0.0.2", "port": 40000}, "remote": {"addr": "192.0.2.1", "port": 443},
            "uid": 1000, "comm": comm, "cookie": 1, "since": 5}]})
    }

    fn serve(answers: Vec<Vec<Value>>) -> (tempfile::TempDir, PathBuf, Receiver<String>) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sysman.sock");
        let listener = UnixListener::bind(&path).unwrap();
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            for answers in answers {
                let (mut stream, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                for answer in answers {
                    let mut line = String::new();
                    reader.read_line(&mut line).unwrap();
                    let cmd: Value = serde_json::from_str(&line).unwrap();
                    tx.send(cmd["cmd"].as_str().unwrap().to_owned()).unwrap();
                    writeln!(stream, "{answer}").unwrap();
                }
            }
        });
        (dir, path, rx)
    }

    #[test]
    fn listeners_are_asked_for_once_in_five_readings() {
        let none = || json!({"type": "listeners", "t": 1.0, "listeners": []});
        let mut answers = vec![table(1., "a"), none()];
        answers.extend((2..=5).map(|t| table(t.into(), "a")));
        answers.extend([table(6., "a"), none()]);
        let (_dir, path, asked) = serve(vec![answers]);
        let mut client = Client::default();
        let with: Vec<bool> = (0..6)
            .map(|_| client.ask(Some(&path)).unwrap().listeners.is_some())
            .collect();
        assert_eq!(with, [true, false, false, false, false, true]);
        let asked: Vec<String> = asked.try_iter().collect();
        assert_eq!(asked.iter().filter(|c| *c == "connections").count(), 6);
    }

    #[test]
    fn an_older_daemon_is_told_from_one_that_failed() {
        // the released daemon's own words
        let old = json!({"error": "unknown command \"connections\"; known: meta, latest, subscribe, processes, listeners, test_alert"});
        let failed = json!({"error": "the kernel refused the socket tables"});
        let (_dir, path, _asked) = serve(vec![vec![old, failed]]);
        let mut client = Client::default();
        assert_eq!(client.ask(Some(&path)).unwrap_err(), Problem::TooOld);
        assert_eq!(
            client.ask(Some(&path)).unwrap_err(),
            Problem::Failed("the kernel refused the socket tables".into())
        );
        assert_eq!(
            Client::default()
                .ask(Some(Path::new("/nonexistent/s.sock")))
                .unwrap_err(),
            Problem::NoDaemon
        );
    }

    #[test]
    fn a_restarted_daemon_is_asked_again_and_counts_from_then() {
        let none = || json!({"type": "listeners", "t": 1.0, "listeners": []});
        let (_dir, path, _asked) = serve(vec![vec![table(10., "a"), none()], vec![table(90., "a"), none()]]);
        let mut client = Client::default();
        assert_eq!(client.ask(Some(&path)).unwrap().began, 10);
        let again = client.ask(Some(&path)).unwrap();
        assert_eq!(again.began, 90, "the new daemon remembers nothing from before");
        assert!(again.listeners.is_some(), "and is asked for everything at once");
    }

    #[test]
    fn a_name_another_program_chose_cannot_carry_control_characters() {
        let (_dir, path, _asked) = serve(vec![vec![table(1., "ev\u{1b}[31mil\n"), json!({"listeners": []})]]);
        let reading = Client::default().ask(Some(&path)).unwrap();
        assert_eq!(reading.table.connections[0].comm.as_deref(), Some("ev[31mil"));
    }

    #[test]
    fn port_names_come_from_the_systems_list_for_each_protocol() {
        let names =
            parse_services("# c\nhttps 443/tcp # web\nhttps\t443/udp\nssh 22/tcp\nalias 22/tcp\nx 1/sctp\nbad\n");
        assert_eq!(names[&(Proto::Tcp, 443)], "https");
        assert_eq!(names[&(Proto::Udp, 443)], "https");
        assert_eq!(names[&(Proto::Tcp, 22)], "ssh", "the first name is the registered one");
        assert_eq!(names.len(), 3);
    }

    #[test]
    fn this_machine_has_a_name_without_asking_a_server() {
        assert!(look_up("127.0.0.1".parse().unwrap()).is_ok());
    }
}
