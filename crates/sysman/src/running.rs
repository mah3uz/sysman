use std::ffi::OsString;
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{self, ErrorKind, Read, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use async_channel::TrySendError;
use rustix::net::{AddressFamily, SocketAddrUnix, SocketFlags, SocketType, connect, socket_with, sockopt};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::request::{Request, TEXT_MAX, Token};

const GREETING: &str = "sysman";
const TAKEN: &str = "taken";
const BUSY: &str = "busy";
/// JSON writes a line break or a quote of the text as two bytes.
const MESSAGE_MAX: usize = 2 * TEXT_MAX + 8 * 1024;
const VISITORS: usize = 16;

#[derive(Debug, Clone, Copy)]
struct Limits {
    greet: Duration,
    take: Duration,
    open: Duration,
}

const LIMITS: Limits = Limits {
    greet: Duration::from_secs(2),
    take: Duration::from_secs(3),
    open: Duration::from_secs(15),
};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Message {
    pub request: Request,
    pub token: Option<Token>,
}

pub enum Start {
    HandedOver,
    Open {
        inbox: Inbox,
        /// Why there is a second window, for the user.
        notice: Option<String>,
    },
}

pub struct Inbox {
    arrivals: async_channel::Receiver<Arrival>,
    opened: Arc<AtomicBool>,
}

impl Inbox {
    pub fn opened(&self) {
        self.opened.store(true, Ordering::Release);
    }

    pub async fn next(&self) -> Option<Arrival> {
        self.arrivals.recv().await.ok()
    }
}

/// A request that waits. Dropped untaken, the start that sent it looks for another program or opens by itself.
pub struct Arrival {
    message: Message,
    decided: Arc<AtomicBool>,
    taken: mpsc::Sender<()>,
}

impl Arrival {
    /// `None` when the start that sent it was already told that nobody answers, and has opened by itself.
    pub fn take(self) -> Option<Message> {
        if self.decided.swap(true, Ordering::AcqRel) {
            return None;
        }
        self.taken.send(()).ok();
        Some(self.message)
    }
}

pub fn start(message: &Message) -> Start {
    let variable = |name| std::env::var_os(name).filter(|v| !v.is_empty());
    let own = variable("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .and_then(|dir| Seat::of(&dir, variable("WAYLAND_DISPLAY"), variable("DISPLAY"), &build()));
    match own {
        Some(seat) => seat.start(message, LIMITS),
        None => alone(),
    }
}

fn alone() -> Start {
    let (_, arrivals) = async_channel::bounded(1);
    let opened = Arc::default();
    Start::Open {
        inbox: Inbox { arrivals, opened },
        notice: None,
    }
}

/// A rebuilt or updated program is another one, even under the same version number.
fn build() -> String {
    let made = fs::metadata("/proc/self/exe").map(|m| (m.mtime(), m.mtime_nsec(), m.size()));
    format!("{:?}", made.ok())
}

/// The place of one sysman: this user's, on this display, of this build.
#[derive(Debug, Clone)]
struct Seat {
    dir: PathBuf,
    /// Begins the names of the seats of all builds on this display; the version follows.
    display: String,
    name: String,
    user: u32,
}

impl Seat {
    fn of(dir: &Path, wayland: Option<OsString>, x: Option<OsString>, build: &str) -> Option<Self> {
        let user = rustix::process::geteuid().as_raw();
        let own = dir.is_absolute() && fs::metadata(dir).is_ok_and(|m| m.is_dir() && m.uid() == user);
        if !own {
            return None;
        }
        // a Wayland display is a socket, named by its path or by its name in this folder
        let display = wayland.map(|w| dir.join(w).into_os_string()).or(x)?;
        let short =
            |bytes: &[u8]| -> String { Sha256::digest(bytes)[..6].iter().map(|b| format!("{b:02x}")).collect() };
        let display = format!("sysman-{}-", short(display.as_bytes()));
        Some(Self {
            dir: dir.to_owned(),
            name: format!("{display}{}-{}", env!("CARGO_PKG_VERSION"), short(build.as_bytes())),
            display,
            user,
        })
    }

    fn socket(&self) -> PathBuf {
        self.dir.join(format!("{}.sock", self.name))
    }

    fn lock(&self) -> io::Result<File> {
        lock_file(&self.dir.join(format!("{}.lock", self.name)))
    }

    fn start(self, message: &Message, limits: Limits) -> Start {
        let lock = match self.lock() {
            Ok(lock) => lock,
            Err(e) => {
                eprintln!("sysman: a later start will not find this one: {e}");
                return alone();
            }
        };
        let until = Instant::now() + limits.greet;
        loop {
            match lock.try_lock() {
                Ok(()) => {
                    let notice = self.other_version().map(|version| {
                        format!(
                            "Another sysman (version {version}) is still open, probably from before an update. \
                             Close its window to use only this one."
                        )
                    });
                    return self.open(lock, notice, limits, false);
                }
                Err(TryLockError::WouldBlock) => {}
                Err(TryLockError::Error(e)) => {
                    eprintln!("sysman: a later start will not find this one: {e}");
                    return alone();
                }
            }
            match self.hand_over(message, until, limits) {
                Ok(true) => return Start::HandedOver,
                // it is just starting or ending, so it may take the request, or leave its place, in a moment
                Err(e) if gone(&e) && Instant::now() < until => thread::sleep(Duration::from_millis(30)),
                Ok(false) | Err(_) => {
                    let notice = "The sysman that is already open does not respond, so this is a second window.";
                    return self.open(lock, Some(notice.into()), limits, true);
                }
            }
        }
    }

    /// With `wait`, another program has the place, and this one takes it over once that has ended.
    fn open(self, lock: File, notice: Option<String>, limits: Limits, wait: bool) -> Start {
        let (send, arrivals) = async_channel::bounded(VISITORS);
        let opened = Arc::new(AtomicBool::new(false));
        let desk = Desk {
            send,
            opened: opened.clone(),
            begun: Instant::now(),
            limits,
            user: self.user,
            visitors: Arc::default(),
        };
        let socket = self.socket();
        let serve = move || {
            while let Err(e) = if wait { lock.lock() } else { Ok(()) } {
                if e.kind() != ErrorKind::Interrupted {
                    return eprintln!("sysman: a later start will not find this one: {e}");
                }
            }
            if let Err(e) = listen(&socket).map(|listener| desk.serve(&listener)) {
                eprintln!(
                    "sysman: a later start will not find this one: {}: {e}",
                    socket.display()
                );
            }
            drop(lock);
        };
        if let Err(e) = thread::Builder::new().name("requests".into()).spawn(serve) {
            eprintln!("sysman: a later start will not find this one: {e}");
        }
        Start::Open {
            inbox: Inbox { arrivals, opened },
            notice,
        }
    }

    /// `false` when the program that is running did not take it in time.
    fn hand_over(&self, message: &Message, until: Instant, limits: Limits) -> io::Result<bool> {
        let stream = visit(&self.socket())?;
        // whoever could put a socket here would be told the question
        if peer(&stream)? != self.user {
            return Ok(false);
        }
        if read_line(&stream, GREETING.len(), until)? != GREETING {
            return Ok(false);
        }
        let mut line = serde_json::to_vec(message)?;
        line.push(b'\n');
        stream.set_write_timeout(Some(limits.greet))?;
        (&stream).write_all(&line)?;
        let answer = read_line(&stream, TAKEN.len(), Instant::now() + limits.open + limits.greet)?;
        Ok(answer == TAKEN)
    }

    fn other_version(&self) -> Option<String> {
        let names = fs::read_dir(&self.dir).ok()?.flatten().map(|e| e.file_name());
        names.filter_map(|n| n.into_string().ok()).find_map(|name| {
            let other = name.strip_suffix(".lock").filter(|n| *n != self.name)?;
            let (version, _) = other.strip_prefix(&self.display)?.rsplit_once('-')?;
            let lock = lock_file(&self.dir.join(&name)).ok()?;
            let running = matches!(lock.try_lock_shared(), Err(TryLockError::WouldBlock));
            let plain = version.len() < 32 && version.chars().all(|c| c.is_ascii_alphanumeric() || ".-+".contains(c));
            (running && plain).then(|| version.to_owned())
        })
    }
}

fn lock_file(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)
}

/// Only for the holder of the lock: any socket that is there was left by a program that has ended.
fn listen(path: &Path) -> io::Result<UnixListener> {
    match fs::remove_file(path) {
        Err(e) if e.kind() != ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    let listener = UnixListener::bind(path)?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    Ok(listener)
}

/// Never waits: a program that has stopped can have a full queue, on which connecting would hang.
fn visit(path: &Path) -> io::Result<UnixStream> {
    let flags = SocketFlags::NONBLOCK | SocketFlags::CLOEXEC;
    let socket = socket_with(AddressFamily::UNIX, SocketType::STREAM, flags, None)?;
    connect(&socket, &SocketAddrUnix::new(path)?)?;
    let stream = UnixStream::from(socket);
    stream.set_nonblocking(false)?;
    Ok(stream)
}

fn peer(stream: &UnixStream) -> io::Result<u32> {
    Ok(sockopt::socket_peercred(stream)?.uid.as_raw())
}

fn gone(e: &io::Error) -> bool {
    use ErrorKind::{BrokenPipe, ConnectionRefused, ConnectionReset, NotFound, UnexpectedEof};
    matches!(
        e.kind(),
        NotFound | ConnectionRefused | ConnectionReset | BrokenPipe | UnexpectedEof
    )
}

fn read_line(mut stream: &UnixStream, most: usize, until: Instant) -> io::Result<String> {
    let mut line = Vec::new();
    let mut part = [0; 8192];
    loop {
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(ErrorKind::TimedOut.into());
        }
        stream.set_read_timeout(Some(left))?;
        let n = match stream.read(&mut part) {
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            n => n?,
        };
        if n == 0 {
            return Err(ErrorKind::UnexpectedEof.into());
        }
        let end = part[..n].iter().position(|b| *b == b'\n');
        line.extend_from_slice(&part[..end.unwrap_or(n)]);
        if line.len() > most {
            return Err(ErrorKind::InvalidData.into());
        }
        if end.is_some() {
            return String::from_utf8(line).map_err(|_| ErrorKind::InvalidData.into());
        }
    }
}

#[derive(Clone)]
struct Desk {
    send: async_channel::Sender<Arrival>,
    opened: Arc<AtomicBool>,
    begun: Instant,
    limits: Limits,
    user: u32,
    visitors: Arc<AtomicUsize>,
}

impl Desk {
    fn serve(self, listener: &UnixListener) {
        for stream in listener.incoming() {
            let Ok(stream) = stream else {
                // out of file descriptors, most likely, and that would fail again at once
                thread::sleep(Duration::from_millis(100));
                continue;
            };
            if self.visitors.fetch_add(1, Ordering::AcqRel) >= VISITORS {
                self.visitors.fetch_sub(1, Ordering::AcqRel);
                continue;
            }
            let desk = self.clone();
            let served = move || {
                let _ = desk.receive(&stream);
                desk.visitors.fetch_sub(1, Ordering::AcqRel);
            };
            if thread::Builder::new().name("request".into()).spawn(served).is_err() {
                self.visitors.fetch_sub(1, Ordering::AcqRel);
            }
        }
    }

    fn receive(&self, mut stream: &UnixStream) -> io::Result<()> {
        if peer(stream)? != self.user {
            return Ok(());
        }
        stream.set_write_timeout(Some(self.limits.greet))?;
        writeln!(stream, "{GREETING}")?;
        let line = read_line(stream, MESSAGE_MAX, Instant::now() + self.limits.greet)?;
        let message: Message = serde_json::from_str(&line)?;
        let decided = Arc::new(AtomicBool::new(false));
        let (taken, answer) = mpsc::channel();
        let arrival = Arrival {
            message,
            decided: decided.clone(),
            taken,
        };
        match self.send.try_send(arrival) {
            Err(TrySendError::Full(_)) => return writeln!(stream, "{BUSY}"),
            Err(TrySendError::Closed(_)) => return Ok(()),
            Ok(()) => {}
        }
        let opening = self.limits.open.saturating_sub(self.begun.elapsed());
        let limit = match self.opened.load(Ordering::Acquire) {
            true => self.limits.take,
            false => opening.max(self.limits.take),
        };
        match answer.recv_timeout(limit) {
            Ok(()) => writeln!(stream, "{TAKEN}"),
            Err(mpsc::RecvTimeoutError::Timeout) => {
                // whoever is first decides, so that a request is never carried out and also given up
                let late = !decided.swap(true, Ordering::AcqRel);
                writeln!(stream, "{}", if late { BUSY } else { TAKEN })
            }
            // the window has closed: without an answer the other start looks again
            Err(mpsc::RecvTimeoutError::Disconnected) => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Barrier;

    use super::*;
    use crate::request::{About, Screen, Text};

    const QUICK: Limits = Limits {
        greet: Duration::from_millis(400),
        take: Duration::from_millis(200),
        open: Duration::from_secs(10),
    };

    fn seat(dir: &Path, build: &str) -> Seat {
        Seat::of(dir, Some("wayland-1".into()), None, build).unwrap()
    }

    fn message(words: &str) -> Message {
        Message {
            request: Request::Ask(About::Question(Text::of(words).unwrap())),
            token: Some(Token::try_from("from-the-desktop_TIME5".to_owned()).unwrap()),
        }
    }

    fn open(start: Start) -> (Inbox, Option<String>) {
        match start {
            Start::Open { inbox, notice } => (inbox, notice),
            Start::HandedOver => panic!("handed over"),
        }
    }

    fn first(dir: &Path) -> Inbox {
        let (inbox, notice) = open(seat(dir, "a").start(&message("first"), QUICK));
        assert_eq!(notice, None);
        inbox.opened();
        inbox
    }

    fn window(inbox: Inbox) -> mpsc::Receiver<Message> {
        let (tell, told) = mpsc::channel();
        thread::spawn(move || {
            while let Ok(arrival) = inbox.arrivals.recv_blocking() {
                if let Some(message) = arrival.take() {
                    let _ = tell.send(message);
                }
            }
        });
        told
    }

    /// The first program listens a moment after it has the place.
    fn connected(seat: &Seat) -> UnixStream {
        let until = Instant::now() + QUICK.open;
        loop {
            match visit(&seat.socket()) {
                Ok(stream) => return stream,
                Err(e) => assert!(gone(&e) && Instant::now() < until, "{e}"),
            }
            thread::sleep(Duration::from_millis(5));
        }
    }

    fn handed_over(start: &Start) -> bool {
        matches!(start, Start::HandedOver)
    }

    #[test]
    fn many_starts_at_once_give_one_program_and_lose_no_request() {
        const STARTS: usize = 8;
        let dir = tempfile::tempdir().unwrap();
        let together = Barrier::new(STARTS);
        let (tell, told) = mpsc::channel();
        thread::scope(|s| {
            for i in 0..STARTS {
                let (dir, together, tell) = (dir.path(), &together, tell.clone());
                s.spawn(move || {
                    let message = message(&format!("question {i}"));
                    together.wait();
                    let limits = Limits {
                        greet: QUICK.open,
                        ..QUICK
                    };
                    if let Start::Open { inbox, .. } = seat(dir, "a").start(&message, limits) {
                        inbox.opened();
                        tell.send((message, window(inbox))).unwrap();
                    }
                });
            }
        });
        drop(tell);
        let programs: Vec<_> = told.iter().collect();
        assert_eq!(programs.len(), 1);
        let (own, arrived) = &programs[0];
        let mut asked: Vec<_> = arrived
            .try_iter()
            .chain([own.clone()])
            .map(|m| format!("{m:?}"))
            .collect();
        asked.sort();
        asked.dedup();
        assert_eq!(asked.len(), STARTS);
    }

    #[test]
    fn the_desktops_token_arrives_with_the_request() {
        let dir = tempfile::tempdir().unwrap();
        let arrived = window(first(dir.path()));
        let show = Message {
            request: Request::Open(Screen::Disk),
            ..message("x")
        };
        assert!(handed_over(&seat(dir.path(), "a").start(&show, QUICK)));
        assert_eq!(
            arrived.recv_timeout(QUICK.open).unwrap(),
            show,
            "without it the window stays behind the others"
        );
    }

    #[test]
    fn what_a_crash_left_behind_does_not_block_a_start() {
        let dir = tempfile::tempdir().unwrap();
        let seat = seat(dir.path(), "a");
        drop(seat.lock().unwrap());
        drop(UnixListener::bind(seat.socket()).unwrap());
        assert!(seat.socket().exists());
        let arrived = window(first(dir.path()));
        assert!(handed_over(&seat.start(&message("second"), QUICK)));
        assert_eq!(arrived.recv_timeout(QUICK.open).unwrap(), message("second"));
    }

    #[test]
    fn a_window_that_hangs_is_given_up_and_does_not_do_it_later_as_well() {
        let dir = tempfile::tempdir().unwrap();
        let hung = first(dir.path());
        let (_, notice) = open(seat(dir.path(), "a").start(&message("second"), QUICK));
        assert!(notice.unwrap().contains("does not respond"));
        let late = hung.arrivals.try_recv().unwrap();
        assert_eq!(late.take(), None, "the second start does it already");
    }

    #[test]
    fn a_program_that_stopped_is_given_up_and_its_place_taken_once_it_has_ended() {
        let dir = tempfile::tempdir().unwrap();
        let seat = seat(dir.path(), "a");
        let lock = seat.lock().unwrap();
        lock.lock().unwrap();
        let stopped = listen(&seat.socket()).unwrap();
        let begun = Instant::now();
        let (second, notice) = open(seat.clone().start(&message("second"), QUICK));
        assert!(notice.is_some() && begun.elapsed() < Duration::from_secs(3));
        let arrived = window(second);
        drop((stopped, lock));
        connected(&seat);
        assert!(handed_over(&seat.start(&message("third"), QUICK)));
        assert_eq!(arrived.recv_timeout(QUICK.open).unwrap(), message("third"));
    }

    #[test]
    fn a_program_whose_queue_is_full_does_not_block_a_start() {
        let dir = tempfile::tempdir().unwrap();
        let seat = seat(dir.path(), "a");
        let lock = seat.lock().unwrap();
        lock.lock().unwrap();
        let _stopped = listen(&seat.socket()).unwrap();
        let mut waiting = Vec::new();
        while let Ok(stream) = visit(&seat.socket()) {
            waiting.push(stream);
        }
        let begun = Instant::now();
        assert!(!handed_over(&seat.start(&message("second"), QUICK)));
        assert!(begun.elapsed() < Duration::from_secs(3));
    }

    #[test]
    fn a_request_waits_for_a_window_that_is_still_being_opened() {
        let dir = tempfile::tempdir().unwrap();
        let (slow, _) = open(seat(dir.path(), "a").start(&message("first"), QUICK));
        let second = {
            let seat = seat(dir.path(), "a");
            thread::spawn(move || handed_over(&seat.start(&message("second"), QUICK)))
        };
        thread::sleep(QUICK.take * 3);
        slow.opened();
        assert_eq!(window(slow).recv_timeout(QUICK.open).unwrap(), message("second"));
        assert!(second.join().unwrap());
    }

    #[test]
    fn a_window_that_is_closing_leaves_the_request_to_the_next_program() {
        let dir = tempfile::tempdir().unwrap();
        let closing = first(dir.path());
        connected(&seat(dir.path(), "a"));
        let ask = thread::spawn({
            let seat = seat(dir.path(), "a");
            move || seat.hand_over(&message("second"), Instant::now() + QUICK.open, QUICK)
        });
        drop(closing.arrivals.recv_blocking().unwrap());
        assert!(gone(&ask.join().unwrap().unwrap_err()));
        drop(closing);
        let ask = seat(dir.path(), "a").hand_over(&message("third"), Instant::now() + QUICK.open, QUICK);
        assert!(gone(&ask.unwrap_err()));
    }

    #[test]
    fn another_users_program_is_told_nothing_and_not_listened_to() {
        let dir = tempfile::tempdir().unwrap();
        let mine = seat(dir.path(), "a");
        let theirs = Seat {
            user: mine.user + 1,
            ..mine.clone()
        };
        let lock = mine.lock().unwrap();
        lock.lock().unwrap();
        let (inbox, _) = open(theirs.clone().open(lock, None, QUICK, false));
        let until = Instant::now() + QUICK.open;
        let stream = connected(&mine);
        let _ = writeln!(&stream, "{}", serde_json::to_string(&message("x")).unwrap());
        assert!(
            gone(&read_line(&stream, 100, until).unwrap_err()),
            "not even a greeting"
        );
        assert!(inbox.arrivals.is_empty());

        let other = tempfile::tempdir().unwrap();
        let theirs = Seat {
            dir: other.path().into(),
            ..theirs
        };
        let listener = listen(&theirs.socket()).unwrap();
        assert!(!theirs.hand_over(&message("secret"), until, QUICK).unwrap());
        let mut got = Vec::new();
        listener.accept().unwrap().0.read_to_end(&mut got).unwrap();
        assert!(got.is_empty(), "the question is not told to a stranger");
    }

    #[test]
    fn what_is_no_request_does_nothing_and_the_next_one_still_arrives() {
        let dir = tempfile::tempdir().unwrap();
        let inbox = first(dir.path());
        let send = |bytes: &[u8]| {
            let mut stream = connected(&seat(dir.path(), "a"));
            // the other side hangs up in the middle of what is too long
            let _ = stream.write_all(bytes);
            let _ = stream.shutdown(std::net::Shutdown::Write);
            let mut answer = String::new();
            let _ = stream.read_to_string(&mut answer);
            assert!(!answer.contains(TAKEN), "{answer}");
        };
        let good = serde_json::to_string(&message("x")).unwrap();
        send(b"\n");
        send(b"\xff\xfe\n");
        send(good.as_bytes());
        send("[".repeat(100_000).as_bytes());
        send(&vec![b'x'; 2 * MESSAGE_MAX]);
        for request in [
            r#"{"run":"id"}"#,
            r#"{"ask":{"unit":{"name":"a b","user":false}}}"#,
            r#"{"ask":{"unit":{"name":"a","user":false,"restart":true}}}"#,
            r#"{"ask":{"question":"x","answer":"yes"}}"#,
            r#"{"open":"settings"}"#,
            r#"{"mark":{"words":"x"}}"#,
            r#"{"marks":"list"}"#,
            r#"{"unmark":1}"#,
        ] {
            send(format!("{{\"request\":{request},\"token\":null}}\n").as_bytes());
        }
        send(
            good.replace("{\"request\"", "{\"start_agent\":true,\"request\"")
                .as_bytes(),
        );
        send(b"{\"request\":\"raise\",\"token\":\"a\\u0000b\"}\n");
        assert!(inbox.arrivals.is_empty());
        let arrived = window(inbox);
        assert!(handed_over(&seat(dir.path(), "a").start(&message("good"), QUICK)));
        assert_eq!(arrived.recv_timeout(QUICK.open).unwrap(), message("good"));
    }

    #[test]
    fn the_longest_text_fits() {
        let dir = tempfile::tempdir().unwrap();
        let arrived = window(first(dir.path()));
        let long = message(&"\"\\\t".repeat(TEXT_MAX));
        assert!(handed_over(&seat(dir.path(), "a").start(&long, QUICK)));
        assert_eq!(arrived.recv_timeout(QUICK.open).unwrap(), long);
    }

    #[test]
    fn a_program_of_another_build_is_named_and_asked_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let old = first(dir.path());
        let (new, notice) = open(seat(dir.path(), "b").start(&message("second"), QUICK));
        assert!(notice.unwrap().contains(env!("CARGO_PKG_VERSION")));
        assert!(old.arrivals.is_empty());
        let arrived = window(new);
        assert!(handed_over(&seat(dir.path(), "b").start(&message("third"), QUICK)));
        assert_eq!(arrived.recv_timeout(QUICK.open).unwrap(), message("third"));
    }

    #[test]
    fn each_display_has_a_program_of_its_own() {
        let dir = tempfile::tempdir().unwrap();
        let of = |wayland: Option<&Path>, x: Option<&str>| {
            Seat::of(dir.path(), wayland.map(Into::into), x.map(Into::into), "a").map(|s| s.name)
        };
        let here = of(Some(Path::new("wayland-1")), Some(":0"));
        assert_eq!(
            here,
            of(Some(&dir.path().join("wayland-1")), None),
            "both name one socket"
        );
        assert_ne!(here, of(Some(Path::new("wayland-2")), Some(":0")));
        assert_ne!(here, of(None, Some(":0")));
        assert_ne!(of(None, Some(":0")), of(None, Some(":1")));
        assert_eq!(of(None, None), None, "there is no window to bring to the front");
    }

    #[test]
    fn only_the_user_can_open_the_socket_and_a_folder_of_someone_else_is_not_used() {
        let dir = tempfile::tempdir().unwrap();
        let _inbox = first(dir.path());
        let until = Instant::now() + QUICK.open;
        let mode = |path: PathBuf| fs::metadata(path).map(|m| m.mode() & 0o777);
        while mode(seat(dir.path(), "a").socket()).ok() != Some(0o600) && Instant::now() < until {
            thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(mode(seat(dir.path(), "a").socket()).unwrap(), 0o600);
        if rustix::process::geteuid().is_root() {
            return;
        }
        assert!(Seat::of(Path::new("/"), Some("wayland-1".into()), None, "a").is_none());
        assert!(Seat::of(Path::new("run"), Some("wayland-1".into()), None, "a").is_none());
    }
}
