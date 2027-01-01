use std::collections::HashMap;
use std::fmt;
use std::fs::File;
use std::io::{self, Read};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::fs::MetadataExt;
use std::os::unix::net::UnixStream;
use std::sync::Arc;
use std::sync::mpsc::{SyncSender, TrySendError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use schema::cgroups::cgroup_path;

use crate::connections::{u16_at, u32_at, u64_at, unit_name};
use crate::daemon::until_tick;
use crate::sys::Sys;

/// Takes the arguments one by one, since once joined a password with spaces in it has no visible end.
pub type Redact = fn(&[&str]) -> String;

/// A burst of thousands a second fills two between two looks at the queue, and five when samples are slow.
pub const QUEUE: usize = 8;
/// The database looks for a batch with each sample, so one that comes with a sample waits for nothing.
const BATCH_EVERY: Duration = Duration::from_secs(6);
const BATCH_MAX: usize = 5000;
const LONG_NS: i64 = 10 * SEC;
const SWEEP_NS: i64 = 300 * SEC;

const BUSY_STARTS: u32 = 200;
const CALM_STARTS: u32 = 150;
const STREAK_S: u32 = 10;
const COST_WINDOW_NS: i64 = 30 * SEC;

/// `/proc` gives start times in steps of this.
const TICK_NS: i64 = 10_000_000;
/// `/proc` shows a new program a little before the kernel reports it.
const SETTLE_NS: i64 = 10_000_000;
/// `/proc` can forget a process a little before the kernel sends its end.
const LATE_END_NS: i64 = SEC;
const SEC: i64 = 1_000_000_000;

const CMDLINE_READ: usize = 4096;
const CMDLINE_KEPT: usize = 200;

const RCVBUF: libc::c_int = 4 << 20;
const ANSWER_WITHIN: Duration = Duration::from_secs(1);
const SLICE_NS: u64 = 100_000;
const SO_MEMINFO: libc::c_int = 55;
/// Inodes the kernel reserves for the first PID and user namespaces.
const FIRST_NAMESPACES: [(&str, u64); 2] = [("pid", 0xEFFF_FFFC), ("user", 0xEFFF_FFFD)];

const AT_CONNECTOR: usize = 16;
const AT_ACK: usize = 28;
const AT_LEN: usize = 32;
const AT_EVENT: usize = 36;
const AT_TIME: usize = 44;
const AT_DATA: usize = 52;

const EXEC: u32 = libc::PROC_EVENT_EXEC;
const EXIT: u32 = libc::PROC_EVENT_EXIT;

#[derive(Debug, Clone, PartialEq)]
pub enum Unsupported {
    OlderKernel(String),
    NotBuilt,
    Namespace,
    Denied,
    Failed(String),
}

impl fmt::Display for Unsupported {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Self::OlderKernel(running) => write!(
                f,
                "seeing every program as it starts needs Linux 6.6 or newer; this system runs {running}"
            ),
            Self::NotBuilt => f.write_str("this system's kernel was built without reports of programs starting"),
            Self::Namespace => f.write_str(
                "sysmand runs in a container or sandbox, where the kernel does not report programs starting",
            ),
            Self::Denied => f.write_str("a security policy on this system does not let sysmand see programs starting"),
            Self::Failed(e) => write!(f, "asking the kernel to report programs starting: {e}"),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Batch {
    pub records: Vec<Record>,
    /// Read without command lines and units, to cost less.
    pub lighter: bool,
    pub counts: Counts,
}

/// Totals since the start, so a refused batch takes none of them with it.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Counts {
    pub events_lost: u64,
    /// In batches nobody had room for.
    pub records_refused: u64,
    /// Starts of programs that had gone before they could be read.
    pub nameless: u64,
    /// Starts of other users' programs where `/proc` is mounted with `hidepid`.
    pub hidden: u64,
}

/// `(t_us, pid)` is the key a `Running` record shares with its later `Ended` one.
#[derive(Debug, Clone, PartialEq)]
pub struct Record {
    pub t_us: i64,
    pub pid: u32,
    pub ppid: Option<u32>,
    pub uid: Option<u32>,
    pub program: Option<Arc<Program>>,
    pub parent: Option<Arc<Program>>,
    pub cmdline: Option<String>,
    pub unit: Option<String>,
    pub stage: Stage,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Program {
    pub exe: Option<String>,
    pub comm: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Stage {
    /// Insert: its only record.
    Finished(End),
    /// Insert: an `Ended` record may follow.
    Running,
    /// Update the row of its `Running` record, which is missing if that batch was refused.
    Ended(End),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct End {
    pub t_us: i64,
    pub how: How,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum How {
    Exited(Status),
    /// It started another program in its own process.
    Replaced,
    /// Its end was lost; `t_us` is when it was found gone.
    Unseen,
}

/// A raw wait status.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Status(pub u32);

/// Dropping it stops the capture; if its thread fails, the channel closes.
#[derive(Debug)]
pub struct Capture {
    stop: Option<UnixStream>,
    thread: Option<JoinHandle<Option<Batch>>>,
}

impl Capture {
    /// Without `redact` no command line is read. `budget_pct` of one core is what the thread may use before it reads less.
    pub fn start(budget_pct: f64, redact: Option<Redact>, batches: SyncSender<Batch>) -> Result<Self, Unsupported> {
        let listener = Listener::subscribe()?;
        Self::run(listener, Tracker::new(Host::new(redact), budget_pct), batches).map_err(failed)
    }

    fn run<P: Procs + Send + 'static>(
        listener: Listener,
        tracker: Tracker<P>,
        batches: SyncSender<Batch>,
    ) -> io::Result<Self> {
        let (stop, stopped) = UnixStream::pair()?;
        let thread = thread::Builder::new()
            .name("execs".into())
            .spawn(move || serve(listener, stopped, tracker, batches))?;
        Ok(Self {
            stop: Some(stop),
            thread: Some(thread),
        })
    }

    /// The last batch, if the queue had no room for it.
    pub fn stop(mut self) -> Option<Batch> {
        self.join()
    }

    fn join(&mut self) -> Option<Batch> {
        self.stop = None;
        self.thread.take()?.join().ok()?
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        self.join();
    }
}

fn failed(e: io::Error) -> Unsupported {
    Unsupported::Failed(e.to_string())
}

fn serve<P: Procs>(
    listener: Listener,
    stopped: UnixStream,
    mut tracker: Tracker<P>,
    batches: SyncSender<Batch>,
) -> Option<Batch> {
    short_slice();
    let mut due = Instant::now() + until_tick(BATCH_EVERY);
    let mut stop_ns = None;
    loop {
        let asked = clock(libc::CLOCK_MONOTONIC);
        let fds = [stopped.as_raw_fd(), listener.fd.as_raw_fd()];
        let polled = poll(fds, due.saturating_duration_since(Instant::now()));
        if let Ok([true, _]) = polled {
            stop_ns.get_or_insert_with(|| clock(libc::CLOCK_MONOTONIC));
        }
        match polled {
            Ok([true, false]) => break,
            Ok([false, false]) => tracker.caught_up(asked),
            // an interrupted poll does not say that the queue is empty
            Ok(_) | Err(_) => match listener.recv() {
                // or a busy system would never let it end
                Ok(Some(event)) if stop_ns.is_some_and(|at| event.mono_ns > at) => break,
                Ok(Some(event)) => tracker.handle(event),
                Ok(None) => {}
                Err(e) => {
                    eprintln!("execs: reading the kernel's process events: {e}");
                    break;
                }
            },
        }
        let tick = Instant::now() >= due;
        if tick {
            tracker.tick(listener.dropped(), clock(libc::CLOCK_THREAD_CPUTIME_ID));
            due = Instant::now() + until_tick(BATCH_EVERY);
        }
        if tick || tracker.full() {
            tracker.give(&batches);
        }
    }
    tracker.close(listener.dropped());
    tracker.give(&batches)
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Event {
    mono_ns: i64,
    what: What,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum What {
    Exec { pid: u32 },
    Exit { pid: u32, status: u32, ppid: Option<u32> },
    Answer { ack: u32, err: u32 },
}

fn parse(msg: &[u8]) -> Option<Event> {
    let msg = msg.get(..u32_at(msg, 0)? as usize)?;
    if (u32_at(msg, AT_CONNECTOR)?, u32_at(msg, AT_CONNECTOR + 4)?) != (libc::CN_IDX_PROC, libc::CN_VAL_PROC) {
        return None;
    }
    let msg = msg.get(..AT_EVENT + usize::from(u16_at(msg, AT_LEN)?))?;
    let data = |n: usize| u32_at(msg, AT_DATA + 4 * n);
    let what = match u32_at(msg, AT_EVENT)? {
        libc::PROC_EVENT_NONE => What::Answer {
            ack: u32_at(msg, AT_ACK)?,
            err: data(0)?,
        },
        EXEC => What::Exec { pid: data(1)? },
        // where they differ only a thread ended
        EXIT if data(0)? == data(1)? => What::Exit {
            pid: data(1)?,
            status: data(2)?,
            // zero once its parent has collected it
            ppid: Some(data(5)?).filter(|&p| p != 0),
        },
        _ => return None,
    };
    Some(Event {
        mono_ns: u64_at(msg, AT_TIME)? as i64,
        what,
    })
}

struct Listener {
    fd: OwnedFd,
    /// The port of the only sender believed; the kernel's is 0.
    from: u32,
    counted: bool,
}

impl Drop for Listener {
    fn drop(&mut self) {
        // closing the socket alone would leave the kernel counting a listener until the next boot
        if self.counted {
            let _ = self.control(0, &[libc::PROC_CN_MCAST_IGNORE]);
        }
    }
}

impl Listener {
    fn subscribe() -> Result<Self, Unsupported> {
        // SAFETY: socket takes no pointers, and the new fd is checked before it is owned.
        let fd = unsafe {
            let fd = libc::socket(
                libc::AF_NETLINK,
                libc::SOCK_DGRAM | libc::SOCK_CLOEXEC,
                libc::NETLINK_CONNECTOR,
            );
            if fd < 0 {
                return Err(refused(io::Error::last_os_error()));
            }
            OwnedFd::from_raw_fd(fd)
        };
        let mut listener = Self {
            fd,
            from: 0,
            counted: false,
        };
        // the kernel doubles what it is asked for
        let _ = listener.set(libc::SO_RCVBUF, &(RCVBUF / 2));
        listener.drop_thread_ends().map_err(failed)?;
        listener.address(libc::bind, 0, 1).map_err(refused)?;
        listener.address(libc::connect, 0, 0).map_err(refused)?;

        // every listener gets every answer, so ours needs a number of its own
        let token = std::process::id().rotate_left(16) ^ clock(libc::CLOCK_MONOTONIC) as u32;
        listener
            .control(token, &[libc::PROC_CN_MCAST_LISTEN])
            .map_err(refused)?;
        listener.counted = true;
        listener.await_answer(token.wrapping_add(1))?;
        // the choice of events comes second because it would keep the answer away too
        listener
            .control(0, &[libc::PROC_CN_MCAST_LISTEN, EXEC | EXIT])
            .map_err(refused)?;
        Ok(listener)
    }

    fn await_answer(&self, expected: u32) -> Result<(), Unsupported> {
        let deadline = Instant::now() + ANSWER_WITHIN;
        while Instant::now() < deadline {
            let _ = poll(
                [self.fd.as_raw_fd()],
                deadline.saturating_duration_since(Instant::now()),
            );
            // events prove nothing: they can arrive although the kernel ignored the request
            if let Some(event) = self.recv().map_err(failed)?
                && let What::Answer { ack, err } = event.what
                && ack == expected
            {
                return match err {
                    0 => Ok(()),
                    e => Err(refused(io::Error::from_raw_os_error(e as i32))),
                };
            }
        }
        Err(if in_first_namespaces(&Sys::host()) {
            Unsupported::NotBuilt
        } else {
            Unsupported::Namespace
        })
    }

    fn drop_thread_ends(&self) -> io::Result<()> {
        let op = |code: u32, jt, jf, k| libc::sock_filter {
            code: code as u16,
            jt,
            jf,
            k,
        };
        let load = libc::BPF_LD | libc::BPF_W | libc::BPF_ABS;
        let equal = libc::BPF_JMP | libc::BPF_JEQ;
        let mut code = [
            op(load, 0, 0, AT_EVENT as u32),
            // a load reads big-endian
            op(equal | libc::BPF_K, 0, 4, EXIT.to_be()),
            op(load, 0, 0, AT_DATA as u32),
            op(libc::BPF_MISC | libc::BPF_TAX, 0, 0, 0),
            op(load, 0, 0, AT_DATA as u32 + 4),
            op(equal | libc::BPF_X, 0, 1, 0),
            op(libc::BPF_RET | libc::BPF_K, 0, 0, u32::MAX),
            op(libc::BPF_RET | libc::BPF_K, 0, 0, 0),
        ];
        self.set(
            libc::SO_ATTACH_FILTER,
            &libc::sock_fprog {
                len: code.len() as u16,
                filter: code.as_mut_ptr(),
            },
        )
    }

    fn set<T>(&self, option: libc::c_int, value: &T) -> io::Result<()> {
        // SAFETY: the pointer and size are those of a live value, and what a filter points to outlives the call.
        let set = unsafe {
            libc::setsockopt(
                self.fd.as_raw_fd(),
                libc::SOL_SOCKET,
                option,
                (&raw const *value).cast(),
                size_of::<T>() as libc::socklen_t,
            )
        };
        if set == 0 {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
    }

    fn get<const N: usize>(&self, option: libc::c_int) -> [u32; N] {
        let mut value = [0u32; N];
        let mut len = size_of_val(&value) as libc::socklen_t;
        // SAFETY: writes at most `len` bytes, the size of the live array.
        unsafe {
            libc::getsockopt(
                self.fd.as_raw_fd(),
                libc::SOL_SOCKET,
                option,
                value.as_mut_ptr().cast(),
                &raw mut len,
            )
        };
        value
    }

    fn dropped(&self) -> u32 {
        self.get::<9>(SO_MEMINFO)[libc::SK_MEMINFO_DROPS as usize]
    }

    fn address(
        &self,
        call: unsafe extern "C" fn(libc::c_int, *const libc::sockaddr, libc::socklen_t) -> libc::c_int,
        port: u32,
        groups: u32,
    ) -> io::Result<()> {
        // SAFETY: sockaddr_nl is plain data for which all zeroes is a valid value.
        let mut addr: libc::sockaddr_nl = unsafe { std::mem::zeroed() };
        addr.nl_family = libc::AF_NETLINK as _;
        addr.nl_pid = port;
        addr.nl_groups = groups;
        // SAFETY: `call` is bind or connect; the pointer and size are those of a live sockaddr_nl.
        let done = unsafe {
            call(
                self.fd.as_raw_fd(),
                (&raw const addr).cast(),
                size_of_val(&addr) as libc::socklen_t,
            )
        };
        if done == 0 {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
    }

    fn control(&self, ack: u32, body: &[u32]) -> io::Result<()> {
        self.send(&message(ack, body))
    }

    fn send(&self, msg: &[u8]) -> io::Result<()> {
        // SAFETY: the pointer and length are those of a live buffer.
        let sent = unsafe { libc::send(self.fd.as_raw_fd(), msg.as_ptr().cast(), msg.len(), 0) };
        if sent < 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(())
        }
    }

    fn recv(&self) -> io::Result<Option<Event>> {
        let mut buf = [0u8; 256];
        // SAFETY: sockaddr_nl is plain data for which all zeroes is a valid value.
        let mut sender: libc::sockaddr_nl = unsafe { std::mem::zeroed() };
        let mut len = size_of_val(&sender) as libc::socklen_t;
        // SAFETY: writes at most `buf.len()` bytes into `buf` and `len` into `sender`, both live.
        let n = unsafe {
            libc::recvfrom(
                self.fd.as_raw_fd(),
                buf.as_mut_ptr().cast(),
                buf.len(),
                libc::MSG_DONTWAIT,
                (&raw mut sender).cast(),
                &raw mut len,
            )
        };
        let Ok(n) = usize::try_from(n) else {
            let e = io::Error::last_os_error();
            return match e.raw_os_error() {
                // ENOBUFS reports a loss, which the drop counter gives exactly
                Some(libc::ENOBUFS | libc::EAGAIN | libc::EINTR) => Ok(None),
                _ => Err(e),
            };
        };
        if len as usize != size_of_val(&sender) || sender.nl_pid != self.from {
            return Ok(None);
        }
        Ok(parse(&buf[..n]))
    }
}

fn message(ack: u32, body: &[u32]) -> Vec<u8> {
    let len = size_of_val(body);
    let mut m = ((AT_EVENT + len) as u32).to_ne_bytes().to_vec();
    m.extend((libc::NLMSG_DONE as u16).to_ne_bytes());
    m.extend([0; 10]);
    for n in [libc::CN_IDX_PROC, libc::CN_VAL_PROC, 0, ack] {
        m.extend(n.to_ne_bytes());
    }
    m.extend((len as u16).to_ne_bytes());
    m.extend([0; 2]);
    m.extend(body.iter().flat_map(|n| n.to_ne_bytes()));
    m
}

fn refused(e: io::Error) -> Unsupported {
    let running = Sys::host().read_opt("/proc/sys/kernel/osrelease").unwrap_or_default();
    explain(e, running)
}

fn explain(e: io::Error, running: String) -> Unsupported {
    match e.raw_os_error() {
        Some(libc::EPERM) if before_6_6(&running) => Unsupported::OlderKernel(running),
        Some(libc::EPERM | libc::EACCES | libc::EAFNOSUPPORT) => Unsupported::Denied,
        Some(libc::EPROTONOSUPPORT) => Unsupported::NotBuilt,
        // the connector lives in the first network namespace only
        Some(libc::ECONNREFUSED) => Unsupported::Namespace,
        _ => failed(e),
    }
}

fn before_6_6(release: &str) -> bool {
    let mut parts = release.split(|c: char| !c.is_ascii_digit()).map(|n| n.parse().ok());
    matches!((parts.next().flatten(), parts.next().flatten()), (Some(a), Some(b)) if (a, b) < (6u32, 6u32))
}

fn in_first_namespaces(sys: &Sys) -> bool {
    FIRST_NAMESPACES.iter().all(|(name, inode)| {
        std::fs::metadata(sys.path(format!("/proc/self/ns/{name}"))).is_ok_and(|m| m.ino() == *inode)
    })
}

fn poll<const N: usize>(fds: [RawFd; N], timeout: Duration) -> io::Result<[bool; N]> {
    let mut polled = fds.map(|fd| libc::pollfd {
        fd,
        events: libc::POLLIN,
        revents: 0,
    });
    // rounded up, or the last millisecond would be spent spinning
    let ms = timeout.as_nanos().div_ceil(1_000_000) as libc::c_int;
    // SAFETY: the pointer and count are those of a live array.
    let n = unsafe { libc::poll(polled.as_mut_ptr(), N as libc::nfds_t, ms) };
    if n < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(polled.map(|p| p.revents != 0))
}

/// Gets this thread run before a short program has gone; without it only names are lost.
fn short_slice() {
    // SAFETY: sched_attr is plain data for which all zeroes is a valid value.
    let mut attr: libc::sched_attr = unsafe { std::mem::zeroed() };
    let size = size_of_val(&attr) as u32;
    // SAFETY: writes at most `size` bytes, the size of the live struct; thread 0 is the calling one.
    let got = unsafe { libc::syscall(libc::SYS_sched_getattr, 0, &raw mut attr, size, 0) };
    if got != 0 || ![libc::SCHED_OTHER, libc::SCHED_BATCH].contains(&(attr.sched_policy as libc::c_int)) {
        return;
    }
    attr.sched_runtime = SLICE_NS;
    // SAFETY: reads `attr.size` bytes, which the kernel set to no more than the live struct's size.
    unsafe { libc::syscall(libc::SYS_sched_setattr, 0, &raw const attr, 0) };
}

fn clock(id: libc::clockid_t) -> i64 {
    // SAFETY: timespec is plain data for which all zeroes is a valid value.
    let mut t: libc::timespec = unsafe { std::mem::zeroed() };
    // SAFETY: writes one timespec into a live one.
    unsafe { libc::clock_gettime(id, &raw mut t) };
    t.tv_sec as i64 * SEC + t.tv_nsec as i64
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct Moment {
    mono: i64,
    boot: i64,
    wall: i64,
}

impl Moment {
    /// The event clock stops in sleep and is never set, so its offset from the others is taken as each event arrives.
    fn of(self, event_ns: i64) -> Self {
        let ago = self.mono - event_ns;
        Self {
            mono: event_ns,
            boot: self.boot - ago,
            wall: self.wall - ago,
        }
    }

    fn unix_us(self) -> i64 {
        self.wall / 1000
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Began {
    Gone,
    Hidden,
    /// On the boot clock, and never later than it did.
    At(i64),
}

impl Began {
    fn after(self, moment: Moment) -> bool {
        matches!(self, Self::At(ns) if ns > moment.boot)
    }
}

trait Procs {
    fn now(&self) -> Moment;
    fn facts(&mut self, pid: u32, lighter: bool) -> Facts;
    fn program(&mut self, pid: u32) -> Option<Program>;
    fn began(&mut self, pid: u32) -> Began;
}

#[derive(Debug, Clone, Default, PartialEq)]
struct Facts {
    exe: Option<String>,
    comm: Option<String>,
    cmdline: Option<String>,
    ppid: Option<u32>,
    uid: Option<u32>,
    unit: Option<String>,
    hidden: bool,
}

impl Facts {
    fn shed(&mut self, next: &Self) {
        let own = |mine: &mut Option<String>, next: &Option<String>| {
            if next.is_none() || mine == next {
                *mine = None;
            }
        };
        own(&mut self.exe, &next.exe);
        own(&mut self.comm, &next.comm);
        own(&mut self.cmdline, &next.cmdline);
    }

    fn named(&self) -> bool {
        self.exe.is_some() || self.comm.is_some() || self.cmdline.is_some()
    }

    fn program(&self) -> Option<Arc<Program>> {
        (self.exe.is_some() || self.comm.is_some()).then(|| {
            Arc::new(Program {
                exe: self.exe.clone(),
                comm: self.comm.clone(),
            })
        })
    }
}

struct Held {
    start: Moment,
    read_ns: i64,
    facts: Facts,
    program: Option<Arc<Program>>,
    parent: Option<Arc<Program>>,
    given: bool,
    /// When `/proc` no longer had it; its end may still be waiting to be read.
    gone: Option<Moment>,
}

impl Held {
    fn record(&self, pid: u32, stage: Stage) -> Record {
        Record {
            t_us: self.start.unix_us(),
            pid,
            ppid: self.facts.ppid,
            uid: self.facts.uid,
            program: self.program.clone(),
            parent: self.parent.clone(),
            cmdline: self.facts.cmdline.clone(),
            unit: self.facts.unit.clone(),
            stage,
        }
    }
}

struct Tracker<P> {
    procs: P,
    running: HashMap<u32, Held>,
    parents: HashMap<u32, Arc<Program>>,
    pace: Pace,
    /// Every event sent before this has been handled.
    handled_ns: i64,
    swept_ns: i64,
    dropped: u32,
    records: Vec<Record>,
    lighter: bool,
    counts: Counts,
    counts_given: Counts,
}

impl<P: Procs> Tracker<P> {
    fn new(procs: P, budget_pct: f64) -> Self {
        let now = procs.now().mono;
        Self {
            procs,
            running: HashMap::new(),
            parents: HashMap::new(),
            pace: Pace::new(now, budget_pct),
            handled_ns: now,
            swept_ns: now,
            dropped: 0,
            records: Vec::new(),
            lighter: false,
            counts: Counts::default(),
            counts_given: Counts::default(),
        }
    }

    fn handle(&mut self, event: Event) {
        let now = self.procs.now();
        let at = now.of(event.mono_ns);
        match event.what {
            What::Exec { pid } => self.exec(pid, at, now),
            What::Exit { pid, status, ppid } => self.exit(pid, Status(status), ppid, at),
            What::Answer { .. } => {}
        }
        self.caught_up(event.mono_ns);
    }

    fn caught_up(&mut self, ns: i64) {
        self.handled_ns = self.handled_ns.max(ns);
    }

    fn exec(&mut self, pid: u32, at: Moment, now: Moment) {
        self.pace.start(now.mono);
        self.parents.remove(&pid);
        let mut facts = self.procs.facts(pid, self.pace.lighter());
        let read_ns = self.procs.now().mono;
        // read this late, the PID may already be another process's
        if read_ns - at.mono >= TICK_NS && facts.named() {
            let began = self.procs.began(pid);
            if began == Began::Gone || began.after(at) {
                facts = Facts::default();
            }
        }
        if let Some(mut old) = self.running.remove(&pid) {
            let how = if self.procs.began(pid).after(old.start) {
                How::Unseen
            } else {
                How::Replaced
            };
            if at.mono - old.read_ns < SETTLE_NS {
                old.facts.shed(&facts);
                old.program = old.facts.program();
            }
            self.end(pid, old, at, how);
        }
        let held = Held {
            start: at,
            read_ns,
            program: facts.program(),
            parent: facts.ppid.and_then(|p| self.parent(p)),
            facts,
            given: false,
            gone: None,
        };
        self.running.insert(pid, held);
    }

    fn exit(&mut self, pid: u32, status: Status, ppid: Option<u32>, at: Moment) {
        self.parents.remove(&pid);
        let Some(mut held) = self.running.remove(&pid) else {
            return;
        };
        if held.facts.ppid.is_none() {
            held.facts.ppid = ppid;
            held.parent = ppid.and_then(|p| self.parent(p));
        }
        self.end(pid, held, at, How::Exited(status));
    }

    fn parent(&mut self, ppid: u32) -> Option<Arc<Program>> {
        if let Some(held) = self.running.get(&ppid) {
            return held.program.clone();
        }
        if let Some(known) = self.parents.get(&ppid) {
            return Some(known.clone());
        }
        let program = Arc::new(self.procs.program(ppid)?);
        self.parents.insert(ppid, program.clone());
        Some(program)
    }

    fn end(&mut self, pid: u32, held: Held, at: Moment, how: How) {
        let end = End {
            // the clock may have been set back while it ran
            t_us: at.unix_us().max(held.start.unix_us()),
            how,
        };
        let stage = if held.given {
            Stage::Ended(end)
        } else {
            self.counts.start(&held.facts);
            Stage::Finished(end)
        };
        self.records.push(held.record(pid, stage));
    }

    fn tick(&mut self, dropped: u32, spent_ns: i64) {
        let now = self.procs.now();
        self.pace.advance(now.mono);
        self.pace.spend(now.mono, spent_ns);
        let lost = dropped.wrapping_sub(self.dropped);
        self.dropped = dropped;
        self.counts.events_lost += u64::from(lost);

        self.end_unseen(self.handled_ns);
        if lost > 0 || now.mono - self.swept_ns >= SWEEP_NS {
            self.swept_ns = now.mono;
            self.parents.clear();
            for (&pid, held) in &mut self.running {
                let began = self.procs.began(pid);
                if held.gone.is_none() && (began == Began::Gone || began.after(held.start)) {
                    held.gone = Some(now);
                }
            }
        }
        self.give_running(LONG_NS, now);
    }

    fn end_unseen(&mut self, handled_ns: i64) {
        let unseen: Vec<(u32, Moment)> = self
            .running
            .iter()
            .filter_map(|(&pid, h)| Some((pid, h.gone.filter(|g| g.mono + LATE_END_NS < handled_ns)?)))
            .collect();
        for (pid, gone) in unseen {
            if let Some(held) = self.running.remove(&pid) {
                self.end(pid, held, gone, How::Unseen);
            }
        }
    }

    fn give_running(&mut self, longer_than: i64, now: Moment) {
        for (&pid, held) in &mut self.running {
            if !held.given && held.gone.is_none() && now.mono - held.start.mono > longer_than {
                self.counts.start(&held.facts);
                self.records.push(held.record(pid, Stage::Running));
                held.given = true;
            }
        }
    }

    fn close(&mut self, dropped: u32) {
        self.tick(dropped, self.pace.spent_ns);
        self.end_unseen(i64::MAX);
        self.give_running(i64::MIN, self.procs.now());
    }

    fn full(&self) -> bool {
        self.records.len() >= BATCH_MAX || self.lighter != self.pace.lighter()
    }

    fn give(&mut self, batches: &SyncSender<Batch>) -> Option<Batch> {
        let lighter = std::mem::replace(&mut self.lighter, self.pace.lighter());
        if self.records.is_empty() && self.counts == self.counts_given {
            return None;
        }
        let batch = Batch {
            records: std::mem::take(&mut self.records),
            lighter,
            counts: self.counts,
        };
        match batches.try_send(batch) {
            Ok(()) => {
                self.counts_given = self.counts;
                None
            }
            Err(TrySendError::Full(batch) | TrySendError::Disconnected(batch)) => {
                self.counts.records_refused += batch.records.len() as u64;
                Some(batch)
            }
        }
    }
}

impl Counts {
    fn start(&mut self, facts: &Facts) {
        if facts.hidden {
            self.hidden += 1;
        } else if !facts.named() {
            self.nameless += 1;
        }
    }
}

struct Pace {
    second: i64,
    starts: u32,
    streak: u32,
    crowded: bool,
    budget_pct: f64,
    window_ns: i64,
    spent_ns: i64,
    costly: bool,
}

impl Pace {
    fn new(now_ns: i64, budget_pct: f64) -> Self {
        Self {
            second: now_ns / SEC,
            starts: 0,
            streak: 0,
            crowded: false,
            budget_pct,
            window_ns: now_ns,
            spent_ns: 0,
            costly: false,
        }
    }

    fn lighter(&self) -> bool {
        self.crowded || self.costly
    }

    fn start(&mut self, now_ns: i64) {
        self.advance(now_ns);
        self.starts += 1;
    }

    fn advance(&mut self, now_ns: i64) {
        while self.second < now_ns / SEC {
            let change = if self.crowded {
                self.starts < CALM_STARTS
            } else {
                self.starts > BUSY_STARTS
            };
            self.streak = if change { self.streak + 1 } else { 0 };
            if self.streak == STREAK_S {
                self.crowded = !self.crowded;
                self.streak = 0;
            }
            self.starts = 0;
            self.second += 1;
        }
    }

    fn spend(&mut self, now_ns: i64, spent_ns: i64) {
        let window = now_ns - self.window_ns;
        if window < COST_WINDOW_NS {
            return;
        }
        let pct = 100.0 * (spent_ns - self.spent_ns) as f64 / window as f64;
        // the same load costs more once everything is read again, so it must first fall well below the budget
        let limit = if self.costly {
            self.budget_pct / 2.0
        } else {
            self.budget_pct
        };
        self.costly = pct > limit;
        (self.window_ns, self.spent_ns) = (now_ns, spent_ns);
    }
}

struct Host {
    sys: Sys,
    redact: Option<Redact>,
    tick_ns: i64,
    buf: Vec<u8>,
}

impl Host {
    fn new(redact: Option<Redact>) -> Self {
        // SAFETY: sysconf has no preconditions.
        let clk_tck = unsafe { libc::sysconf(libc::_SC_CLK_TCK) };
        Self {
            sys: Sys::host(),
            redact,
            tick_ns: SEC / (clk_tck as i64).max(1),
            buf: vec![0; CMDLINE_READ],
        }
    }

    /// Lossy, since a name or an argument need not be UTF-8.
    fn read(&mut self, pid: u32, file: &str) -> Option<String> {
        let mut f = File::open(self.sys.path(format!("/proc/{pid}/{file}"))).ok()?;
        let n = f.read(&mut self.buf).ok()?;
        Some(String::from_utf8_lossy(&self.buf[..n]).into_owned())
    }

    fn exe(&self, pid: u32) -> Option<String> {
        let path = std::fs::read_link(self.sys.path(format!("/proc/{pid}/exe"))).ok()?;
        Some(path.to_string_lossy().into_owned())
    }

    fn cmdline(&mut self, pid: u32) -> Option<String> {
        let redact = self.redact?;
        let raw = self.read(pid, "cmdline")?;
        let line = redact(&raw.split('\0').collect::<Vec<_>>());
        let line = line.trim();
        (!line.is_empty()).then(|| line.chars().take(CMDLINE_KEPT).collect())
    }
}

impl Procs for Host {
    fn now(&self) -> Moment {
        // in this order a pause between two reads makes `boot` late, never early
        Moment {
            mono: clock(libc::CLOCK_MONOTONIC),
            boot: clock(libc::CLOCK_BOOTTIME),
            wall: clock(libc::CLOCK_REALTIME),
        }
    }

    fn facts(&mut self, pid: u32, lighter: bool) -> Facts {
        // these two go when the program exits, the others only once its parent has noticed
        let exe = self.exe(pid);
        let cmdline = if lighter { None } else { self.cmdline(pid) };
        let status = self.read(pid, "status").unwrap_or_default();
        let (comm, ppid, uid) = parse_status(&status);
        let unit = if lighter { None } else { self.read(pid, "cgroup") };
        let mut facts = Facts {
            exe,
            comm,
            cmdline,
            ppid,
            uid,
            unit: unit.and_then(|text| Some(fold(&unit_name(cgroup_path(&text)?)?))),
            hidden: false,
        };
        facts.hidden = !facts.named() && anothers(pid);
        facts
    }

    fn program(&mut self, pid: u32) -> Option<Program> {
        let exe = self.exe(pid);
        let (comm, ..) = parse_status(&self.read(pid, "status")?);
        Some(Program { exe, comm })
    }

    fn began(&mut self, pid: u32) -> Began {
        let ticks = self.read(pid, "stat").and_then(|stat| {
            // comm may contain spaces and parentheses, so split on the last ")"
            stat.rsplit_once(')')?.1.split_whitespace().nth(19)?.parse::<i64>().ok()
        });
        match ticks {
            Some(n) => Began::At(n * self.tick_ns),
            None if anothers(pid) => Began::Hidden,
            None => Began::Gone,
        }
    }
}

/// Whether `pid` is a living process of another user, which `hidepid` keeps out of `/proc`.
fn anothers(pid: u32) -> bool {
    // SAFETY: signal 0 only checks that the process exists and may be signalled.
    let sent = unsafe { libc::kill(pid as libc::pid_t, 0) };
    sent != 0 && io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

fn parse_status(text: &str) -> (Option<String>, Option<u32>, Option<u32>) {
    let field = |key: &str| text.lines().find_map(|l| l.strip_prefix(key)).map(str::trim);
    (
        field("Name:").map(str::to_owned),
        field("PPid:").and_then(|v| v.parse().ok()).filter(|&p| p != 0),
        field("Uid:").and_then(|v| v.split_whitespace().next()?.parse().ok()),
    )
}

/// Puts `*` for the number or random id of a unit made for one occasion, or each would be a unit of its own for ever.
fn fold(unit: &str) -> String {
    let Some((name, kind)) = unit.rsplit_once('.') else {
        return unit.to_string();
    };
    let folded = if let Some((head, instance)) = name.split_once('@') {
        fold_instance(head, instance)
    } else if kind == "scope" {
        fold_parts(name)
    } else {
        // any other service with a number in its name was named so by somebody
        fold_parts(name).filter(|n| n == "run-*")
    };
    folded.map_or_else(|| unit.to_string(), |n| format!("{n}.{kind}"))
}

fn fold_instance(head: &str, instance: &str) -> Option<String> {
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    if let Some((_, name)) = head.strip_prefix("dbus-:").and_then(|h| h.split_once('-')) {
        return digits(instance).then(|| format!("dbus-:*-{name}@*"));
    }
    // a socket's service for one connection: a count, then addresses or a PID and a uid
    let connection = instance
        .split_once('-')
        .is_some_and(|(n, rest)| digits(n) && rest.bytes().all(|b| b.is_ascii_hexdigit() || b":.-_%[]".contains(&b)));
    (connection || (instance.len() >= 16 && random(instance))).then(|| format!("{head}@*"))
}

fn fold_parts(name: &str) -> Option<String> {
    // `run-u12`, `run-p345-i678` and `session-c1` put a letter before the number
    let lettered = name.starts_with("run-") || name.starts_with("session-");
    let number = |p: &str| !p.is_empty() && (p.bytes().all(|b| b.is_ascii_digit()) || (p.len() >= 6 && random(p)));
    let mut parts: Vec<&str> = Vec::new();
    let mut found = false;
    for part in name.split('-') {
        let bare = part
            .strip_prefix(|c: char| lettered && c.is_ascii_lowercase())
            .unwrap_or(part);
        // the later groups of a UUID can be short
        let more = found && part.bytes().all(|b| b.is_ascii_hexdigit());
        if number(part) || number(bare) || more {
            found = true;
            if parts.last() != Some(&"*") {
                parts.push("*");
            }
        } else {
            parts.push(part);
        }
    }
    found.then(|| parts.join("-"))
}

/// Hexadecimal with a digit in it, so not a word.
fn random(s: &str) -> bool {
    s.bytes().all(|b| b.is_ascii_hexdigit()) && s.bytes().any(|b| b.is_ascii_digit())
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;
    use std::os::unix::fs::symlink;
    use std::process::Command;
    use std::sync::mpsc::{Receiver, RecvError, sync_channel};

    use super::*;
    use crate::testutil::Fixture;

    const MS: i64 = 1_000_000;
    const T0: i64 = 500 * SEC;
    const SLEPT: i64 = 1000 * SEC;
    const WALL: i64 = 1_700_000_000 * SEC;
    const BUDGET: f64 = 1.0;

    fn bytes(what: u32, ack: u32, ns: i64, data: [u32; 6]) -> Vec<u8> {
        let mut m = Vec::new();
        for n in [76u32, 3, 9, 0, 1, 1, 7, ack] {
            m.extend(n.to_ne_bytes());
        }
        m.extend(40u16.to_ne_bytes());
        m.extend([0; 2]);
        for n in [what, 3] {
            m.extend(n.to_ne_bytes());
        }
        m.extend(ns.to_ne_bytes());
        m.extend(data.iter().flat_map(|n| n.to_ne_bytes()));
        assert_eq!(m.len(), 76);
        m
    }

    fn exec(ns: i64, pid: u32) -> Vec<u8> {
        bytes(2, 0, ns, [pid, pid, 0, 0, 0, 0])
    }

    fn exit(ns: i64, pid: u32, status: u32, ppid: u32) -> Vec<u8> {
        bytes(0x8000_0000, 0, ns, [pid, pid, status, 17, ppid, ppid])
    }

    fn thread_exit(ns: i64, pid: u32) -> Vec<u8> {
        bytes(0x8000_0000, 0, ns, [pid + 1, pid, 0, 17, 1, 1])
    }

    #[derive(Default)]
    struct Fake {
        now: Moment,
        procs: HashMap<u32, (Facts, Began)>,
        lighter: Vec<bool>,
    }

    impl Procs for Fake {
        fn now(&self) -> Moment {
            self.now
        }

        fn facts(&mut self, pid: u32, lighter: bool) -> Facts {
            self.lighter.push(lighter);
            self.procs.get(&pid).map(|p| p.0.clone()).unwrap_or_default()
        }

        fn program(&mut self, pid: u32) -> Option<Program> {
            let (f, _) = self.procs.get(&pid)?;
            Some(Program {
                exe: f.exe.clone(),
                comm: f.comm.clone(),
            })
        }

        fn began(&mut self, pid: u32) -> Began {
            self.procs.get(&pid).map_or(Began::Gone, |p| p.1)
        }
    }

    fn facts(name: &str, ppid: u32) -> Facts {
        Facts {
            exe: Some(format!("/usr/bin/{name}")),
            comm: Some(name.into()),
            cmdline: Some(format!("{name} --flag")),
            ppid: Some(ppid),
            uid: Some(1000),
            unit: Some("a.service".into()),
            hidden: false,
        }
    }

    fn tracker() -> Tracker<Fake> {
        let mut fake = Fake {
            now: Moment {
                mono: T0,
                boot: T0 + SLEPT,
                wall: WALL + T0,
            },
            ..Fake::default()
        };
        fake.procs.insert(10, (facts("shell", 1), Began::At(0)));
        Tracker::new(fake, BUDGET)
    }

    impl Tracker<Fake> {
        fn to(&mut self, mono: i64) {
            let by = mono - self.procs.now.mono;
            self.procs.now.mono += by;
            self.procs.now.boot += by;
            self.procs.now.wall += by;
        }

        fn show(&mut self, pid: u32, name: &str) {
            let began = Began::At(self.procs.now.boot);
            self.procs.procs.insert(pid, (facts(name, 10), began));
        }

        fn becomes(&mut self, pid: u32, name: &str) {
            self.procs.procs.get_mut(&pid).unwrap().0 = facts(name, 10);
        }

        fn feed(&mut self, msg: &[u8]) {
            let event = parse(msg).unwrap();
            self.to(self.procs.now.mono.max(event.mono_ns));
            self.handle(event);
        }

        fn starts(&mut self, ns: i64, pid: u32, name: &str) {
            self.to(ns);
            self.show(pid, name);
            self.feed(&exec(ns, pid));
        }

        fn ends(&mut self, ns: i64, pid: u32, status: u32) {
            self.feed(&exit(ns, pid, status, 10));
            self.procs.procs.remove(&pid);
        }

        fn tick_at(&mut self, ns: i64, dropped: u32) {
            self.to(ns);
            self.tick(dropped, 0);
        }

        fn told(&mut self) -> Vec<(u32, Option<String>, Stage)> {
            let mut told: Vec<_> = std::mem::take(&mut self.records)
                .into_iter()
                .map(|r| (r.pid, r.program.and_then(|p| p.comm.clone()), r.stage))
                .collect();
            told.sort_by_key(|r| r.0);
            told
        }
    }

    fn us(ns: i64) -> i64 {
        (WALL + ns) / 1000
    }

    fn end(ns: i64, how: How) -> End {
        End { t_us: us(ns), how }
    }

    fn exited(ns: i64, status: u32) -> End {
        end(ns, How::Exited(Status(status)))
    }

    fn name(s: &str) -> Option<String> {
        Some(s.into())
    }

    #[test]
    fn events_are_read_from_the_kernels_layout() {
        let what = |m: &[u8]| parse(m).map(|e| e.what);
        assert_eq!(parse(&exec(5, 70)).unwrap().mono_ns, 5);
        assert_eq!(what(&exec(5, 70)), Some(What::Exec { pid: 70 }));
        assert_eq!(
            what(&exit(5, 70, 256, 10)),
            Some(What::Exit {
                pid: 70,
                status: 256,
                ppid: Some(10)
            })
        );
        assert_eq!(
            what(&exit(5, 70, 0, 0)),
            Some(What::Exit {
                pid: 70,
                status: 0,
                ppid: None
            })
        );
        assert_eq!(
            what(&bytes(0, 42, 5, [1, 0, 0, 0, 0, 0])),
            Some(What::Answer { ack: 42, err: 1 })
        );
        assert_eq!(what(&thread_exit(5, 70)), None, "a thread's end is not its program's");
        assert_eq!(what(&bytes(1, 0, 5, [1, 1, 2, 2, 0, 0])), None, "a fork");
    }

    #[test]
    fn a_message_cut_short_or_from_another_connector_is_no_event() {
        let good = exit(5, 70, 0, 10);
        for n in 0..good.len() {
            assert_eq!(parse(&good[..n]), None, "{n} bytes");
        }
        let with = |at: usize, n: u16| {
            let mut m = good.clone();
            m[at..at + 2].copy_from_slice(&n.to_ne_bytes());
            parse(&m)
        };
        assert_eq!(with(0, 77), None, "longer than what arrived");
        assert_eq!(with(0, 60), None, "shorter than its contents");
        assert_eq!(with(32, 41), None, "an event longer than its message");
        assert_eq!(with(32, 20), None, "an event without its fields");
        assert_eq!(with(16, 2), None, "another connector's index");
        assert_eq!(with(20, 2), None, "another connector's value");
        assert_eq!(parse(&[0xff; 256]), None);
    }

    #[test]
    fn requests_have_the_layout_the_kernel_expects() {
        let mut want = Vec::new();
        for n in [44u32, 3, 0, 0, 1, 1, 0, 99, 8, 1, 0x8000_0002] {
            want.extend(n.to_ne_bytes());
        }
        assert_eq!(message(99, &[1, EXEC | EXIT]), want);
    }

    #[test]
    fn a_program_is_recorded_once_at_its_end_with_how_it_ended() {
        let mut t = tracker();
        t.starts(T0, 70, "make");
        assert!(t.records.is_empty());
        t.ends(T0 + 3 * MS, 70, 2 << 8);
        assert_eq!(
            t.records,
            vec![Record {
                t_us: us(T0),
                pid: 70,
                ppid: Some(10),
                uid: Some(1000),
                program: Some(Arc::new(Program {
                    exe: name("/usr/bin/make"),
                    comm: name("make"),
                })),
                parent: Some(Arc::new(Program {
                    exe: name("/usr/bin/shell"),
                    comm: name("shell"),
                })),
                cmdline: name("make --flag"),
                unit: name("a.service"),
                stage: Stage::Finished(exited(T0 + 3 * MS, 512)),
            }]
        );
    }

    #[test]
    fn a_long_program_is_given_while_it_runs_and_its_end_carries_the_same_key() {
        let mut t = tracker();
        t.starts(T0, 70, "server");
        t.tick_at(T0 + 10 * SEC, 0);
        assert!(t.records.is_empty());
        t.tick_at(T0 + 15 * SEC, 0);
        t.tick_at(T0 + 20 * SEC, 0);
        assert_eq!(t.records.len(), 1, "given once");
        let first = t.records.remove(0);
        assert_eq!(first.stage, Stage::Running);
        t.procs.now.wall -= 60 * SEC;
        t.ends(T0 + 30 * SEC, 70, 0);
        let last = t.records.remove(0);
        assert_eq!((last.t_us, last.pid), (first.t_us, first.pid));
        assert_eq!(
            last.stage,
            Stage::Ended(exited(T0, 0)),
            "with the clock set back, an end is still not before its start"
        );
        assert_eq!(t.counts, Counts::default());
    }

    #[test]
    fn a_second_program_in_the_same_process_ends_the_first_without_a_status() {
        let mut t = tracker();
        t.starts(T0, 70, "env");
        t.becomes(70, "python3");
        t.feed(&exec(T0 + 40 * MS, 70));
        t.ends(T0 + 50 * MS, 70, 0);
        assert_eq!(
            t.told(),
            [
                (70, name("env"), Stage::Finished(end(T0 + 40 * MS, How::Replaced))),
                (70, name("python3"), Stage::Finished(exited(T0 + 50 * MS, 0))),
            ]
        );
    }

    #[test]
    fn what_may_have_been_read_from_the_second_program_is_not_given_to_the_first() {
        let mut t = tracker();
        t.show(70, "second");
        t.to(T0 + MS);
        t.feed(&exec(T0, 70));
        t.feed(&exec(T0 + MS / 2, 70));
        assert_eq!(t.told(), [(70, None, Stage::Finished(end(T0 + MS / 2, How::Replaced)))]);
        assert_eq!(t.counts.nameless, 1);

        let mut t = tracker();
        t.starts(T0, 70, "first");
        t.becomes(70, "second");
        t.feed(&exec(T0 + MS, 70));
        assert_eq!(t.told()[0].1, name("first"), "read in time, each is its own");
        assert_eq!(t.counts.nameless, 0);
    }

    #[test]
    fn a_fork_that_starts_no_program_leaves_no_record() {
        let mut t = tracker();
        t.show(70, "shell");
        t.ends(T0 + MS, 70, 0);
        t.tick_at(T0 + 20 * SEC, 0);
        t.close(0);
        assert!(t.records.is_empty());
        assert_eq!(t.counts, Counts::default());
    }

    #[test]
    fn a_program_gone_before_it_was_read_is_kept_with_its_parent_from_the_end() {
        let mut t = tracker();
        t.feed(&exec(T0, 70));
        t.feed(&exit(T0 + MS / 4, 70, 0, 10));
        let r = &t.records[0];
        assert_eq!((r.program.clone(), r.uid, r.ppid), (None, None, Some(10)));
        assert_eq!(r.parent.as_ref().unwrap().comm, name("shell"));
        assert_eq!(r.stage, Stage::Finished(exited(T0 + MS / 4, 0)));
        assert_eq!((t.counts.nameless, t.counts.hidden), (1, 0));

        t.feed(&exec(T0 + SEC, 71));
        t.feed(&exit(T0 + SEC + 1, 71, 0, 0));
        assert_eq!((t.records[1].ppid, &t.records[1].parent), (None, &None));
    }

    #[test]
    fn a_program_hidden_by_proc_is_neither_nameless_nor_gone() {
        let mut t = tracker();
        let hidden = Facts {
            hidden: true,
            ..Facts::default()
        };
        t.procs.procs.insert(70, (hidden, Began::Hidden));
        t.feed(&exec(T0, 70));
        t.tick_at(T0 + 5 * SEC, 1);
        t.caught_up(T0 + 6 * SEC);
        t.tick_at(T0 + 10 * SEC, 1);
        t.feed(&exit(T0 + 11 * SEC, 70, 0, 10));
        assert_eq!(t.told(), [(70, None, Stage::Finished(exited(T0 + 11 * SEC, 0)))]);
        assert_eq!((t.counts.nameless, t.counts.hidden), (0, 1));
    }

    #[test]
    fn a_pid_used_again_within_a_second_is_two_programs() {
        let mut t = tracker();
        t.starts(T0, 70, "first");
        t.ends(T0 + 100 * MS, 70, 1 << 8);
        t.starts(T0 + 300 * MS, 70, "second");
        t.ends(T0 + 400 * MS, 70, 0);
        assert_eq!(
            t.told(),
            [
                (70, name("first"), Stage::Finished(exited(T0 + 100 * MS, 256))),
                (70, name("second"), Stage::Finished(exited(T0 + 400 * MS, 0))),
            ]
        );
    }

    #[test]
    fn a_start_read_after_its_pid_was_used_again_does_not_take_the_new_processs_name() {
        let mut t = tracker();
        t.to(T0 + 500 * MS);
        t.show(70, "second");
        t.to(T0 + 600 * MS);
        for m in [exec(T0, 70), exit(T0 + MS, 70, 0, 10), exec(T0 + 501 * MS, 70)] {
            t.feed(&m);
        }
        t.ends(T0 + 700 * MS, 70, 0);
        assert_eq!(
            t.told().into_iter().map(|r| r.1).collect::<Vec<_>>(),
            [None, name("second")]
        );
        assert_eq!(t.counts.nameless, 1);

        let mut t = tracker();
        t.show(71, "slow");
        t.to(T0 + 600 * MS);
        t.feed(&exec(T0, 71));
        t.ends(T0 + 700 * MS, 71, 0);
        assert_eq!(t.told()[0].1, name("slow"), "late, but still the same process");
    }

    #[test]
    fn a_lost_end_is_found_after_a_drop_by_pid_and_start_time() {
        let mut t = tracker();
        for (pid, n) in [
            (70, "gone"),
            (71, "reused"),
            (72, "alive"),
            (73, "queued"),
            (74, "sent late"),
        ] {
            t.starts(T0, pid, n);
        }
        t.to(T0 + SEC);
        t.procs.procs.remove(&70);
        t.show(71, "other");
        t.procs.procs.remove(&73);
        t.procs.procs.remove(&74);
        t.tick_at(T0 + 5 * SEC, 12);
        assert_eq!(t.counts.events_lost, 12);
        assert!(t.records.is_empty(), "an end may still be waiting to be read");

        t.feed(&exit(T0 + 4 * SEC, 73, 3 << 8, 10));
        t.feed(&exit(T0 + 5 * SEC + 2 * MS, 80, 0, 10));
        t.tick_at(T0 + 10 * SEC, 12);
        t.feed(&exit(T0 + 5 * SEC + MS, 74, 0, 10));
        assert_eq!(
            t.told(),
            [
                (73, name("queued"), Stage::Finished(exited(T0 + 4 * SEC, 768))),
                (74, name("sent late"), Stage::Finished(exited(T0 + 5 * SEC + MS, 0))),
            ],
            "still reading what came before the check or just after it"
        );
        t.caught_up(T0 + 11 * SEC);
        t.tick_at(T0 + 15 * SEC, 12);
        assert_eq!(
            t.told(),
            [
                (70, name("gone"), Stage::Finished(end(T0 + 5 * SEC, How::Unseen))),
                (71, name("reused"), Stage::Finished(end(T0 + 5 * SEC, How::Unseen))),
                (72, name("alive"), Stage::Running),
            ]
        );
        assert_eq!(t.running.len(), 1);
        assert_eq!(t.counts.events_lost, 12, "the socket's counter is a total");
    }

    #[test]
    fn held_programs_are_checked_now_and_then_without_a_drop() {
        let mut t = tracker();
        t.starts(T0, 70, "server");
        t.tick_at(T0 + 15 * SEC, 0);
        t.procs.procs.remove(&70);
        t.caught_up(T0 + 290 * SEC);
        t.tick_at(T0 + 290 * SEC, 0);
        t.tick_at(T0 + 300 * SEC, 0);
        t.caught_up(T0 + 302 * SEC);
        t.tick_at(T0 + 305 * SEC, 0);
        assert_eq!(
            t.told(),
            [
                (70, name("server"), Stage::Running),
                (70, name("server"), Stage::Ended(end(T0 + 300 * SEC, How::Unseen))),
            ]
        );
        assert!(t.running.is_empty() && t.parents.is_empty());
    }

    #[test]
    fn a_start_in_a_pid_whose_end_was_lost_does_not_say_the_first_was_replaced() {
        let mut t = tracker();
        t.starts(T0, 70, "first");
        t.starts(T0 + SEC, 70, "second");
        assert_eq!(
            t.told(),
            [(70, name("first"), Stage::Finished(end(T0 + SEC, How::Unseen)))]
        );
    }

    fn storm(t: &mut Tracker<Fake>, from_s: i64, seconds: i64, rate: i64) {
        for s in from_s..from_s + seconds {
            for i in 0..rate {
                let ns = T0 + s * SEC + i * (SEC / rate);
                t.feed(&exec(ns, 70));
                t.feed(&exit(ns + 1, 70, 0, 10));
            }
        }
    }

    #[test]
    fn a_storm_of_starts_is_read_lightly_until_it_calms() {
        let mut t = tracker();
        storm(&mut t, 0, 9, 201);
        storm(&mut t, 9, 1, 199);
        storm(&mut t, 10, 10, 201);
        assert!(!t.pace.lighter() && !t.full(), "never ten busy seconds in a row");
        let (tx, rx) = sync_channel(4);
        t.give(&tx);
        t.procs.lighter.clear();

        storm(&mut t, 20, 1, 1);
        assert_eq!(t.procs.lighter, [true], "read without command line and unit");
        assert!(t.full(), "the two kinds go in batches of their own");
        t.give(&tx);
        assert!(!t.full());
        assert!(!rx.recv().unwrap().lighter && !rx.recv().unwrap().lighter);

        storm(&mut t, 21, 30, 180);
        assert!(t.pace.lighter(), "between the two limits nothing changes");
        storm(&mut t, 51, 9, 100);
        assert!(t.pace.lighter());
        t.give(&tx);
        assert!(rx.recv().unwrap().lighter);
        t.tick_at(T0 + 61 * SEC, 0);
        assert!(!t.pace.lighter(), "calm is noticed without another start");
    }

    #[test]
    fn a_thread_over_its_budget_reads_lightly_whatever_the_rate() {
        let mut t = tracker();
        let (mut at, mut spent) = (T0, 0);
        let mut window = |t: &mut Tracker<Fake>, pct: f64| {
            for _ in 0..6 {
                at += 5 * SEC;
                spent += (pct / 100.0 * 5e9) as i64;
                t.to(at);
                t.tick(0, spent);
            }
            t.pace.lighter()
        };
        assert!(!window(&mut t, BUDGET * 0.9));
        assert!(window(&mut t, BUDGET * 1.2), "one slow start a second is enough");
        assert!(
            window(&mut t, BUDGET * 0.8),
            "a load that only fits while read lightly stays so"
        );
        assert!(!window(&mut t, BUDGET * 0.4));
        t.to(T0 + 125 * SEC);
        t.starts(T0 + 126 * SEC, 70, "x");
        assert_eq!(t.procs.lighter, [false]);
    }

    #[test]
    fn neither_sleep_nor_a_clock_change_moves_a_row() {
        const HOUR: i64 = 3600 * SEC;
        let mut t = tracker();
        t.starts(T0, 70, "before");
        t.procs.now.boot += 8 * HOUR;
        t.procs.now.wall += 8 * HOUR;
        t.starts(T0 + SEC, 71, "slept");
        t.procs.now.wall += HOUR;
        t.ends(T0 + 2 * SEC, 71, 0);
        t.ends(T0 + 2 * SEC, 70, 0);
        let last = exited(T0 + 2 * SEC + 9 * HOUR, 0);
        let times: Vec<_> = t.records.iter().map(|r| (r.t_us, r.stage)).collect();
        assert_eq!(
            times,
            [
                (us(T0 + SEC + 8 * HOUR), Stage::Finished(last)),
                (us(T0), Stage::Finished(last)),
            ]
        );

        let mut t = tracker();
        t.starts(T0, 70, "server");
        t.procs.now.boot += 8 * HOUR;
        t.tick_at(T0 + 5 * SEC, 1);
        assert!(
            t.running[&70].gone.is_none(),
            "a process from before the sleep is still the same one"
        );
    }

    #[test]
    fn a_batch_nobody_takes_is_dropped_and_counted() {
        let mut t = tracker();
        let (tx, rx) = sync_channel(1);
        for i in 0..3 {
            t.starts(T0 + i * SEC, 70, "x");
            t.ends(T0 + i * SEC + 1, 70, 0);
            t.give(&tx);
            assert!(t.records.is_empty());
        }
        assert_eq!(rx.try_recv().unwrap().counts.records_refused, 0);
        t.give(&tx);
        let late = rx.try_recv().unwrap();
        assert_eq!(
            (late.records.len(), late.counts.records_refused),
            (0, 2),
            "each held one"
        );
        t.give(&tx);
        assert!(rx.try_recv().is_err(), "a count is told once");

        drop(rx);
        t.starts(T0 + 4 * SEC, 70, "x");
        t.ends(T0 + 5 * SEC, 70, 0);
        t.give(&tx);
        assert_eq!(t.counts.records_refused, 3);
        assert!(t.records.is_empty());
    }

    #[test]
    fn what_a_stop_finds_no_room_for_is_handed_back_and_not_lost() {
        let (l, kernel) = pair();
        let (tx, rx) = sync_channel(0);
        let capture = Capture::run(l, tracker(), tx).unwrap();
        kernel.send(&exec(T0, 70)).unwrap();
        thread::sleep(Duration::from_millis(300));
        assert_eq!(capture.stop().unwrap().records.len(), 1);
        assert_eq!(rx.recv(), Err(RecvError), "the thread is gone");
    }

    #[test]
    fn what_waits_in_memory_holds_no_secret() {
        let f = Fixture::new().file("proc/70/cmdline", "mysql\0--password=hunter2\0-u\0me\0");
        let now = clock(libc::CLOCK_MONOTONIC);
        let mut t = Tracker::new(host(&f, Some(journal::redact::args)), BUDGET);
        t.handle(parse(&exec(now, 70)).unwrap());
        let (tx, rx) = sync_channel(1);
        t.close(0);
        t.give(&tx);
        let queued = format!("{:?}", rx.try_recv().unwrap());
        assert!(queued.contains("--password=***"), "{queued}");
        assert!(!queued.contains("hunter2"), "{queued}");
    }

    #[test]
    fn a_batch_leaves_early_before_it_grows_too_long() {
        let mut t = tracker();
        for i in 0..BATCH_MAX as i64 {
            assert!(!t.full());
            t.feed(&exec(T0 + i * SEC, 70));
            t.feed(&exit(T0 + i * SEC + 1, 70, 0, 10));
        }
        assert!(t.full());
    }

    #[test]
    fn stopping_gives_what_still_runs() {
        let mut t = tracker();
        t.starts(T0, 70, "young");
        t.starts(T0, 71, "gone");
        t.procs.procs.remove(&71);
        t.to(T0 + SEC);
        t.close(1);
        assert_eq!(
            t.told(),
            [
                (70, name("young"), Stage::Running),
                (71, name("gone"), Stage::Finished(end(T0 + SEC, How::Unseen))),
            ]
        );
    }

    fn host(f: &Fixture, redact: Option<Redact>) -> Host {
        Host {
            sys: f.sys(),
            ..Host::new(redact)
        }
    }

    // above any PID the kernel gives out, so no process of this machine answers for it
    const NOBODY: u32 = 1 << 30;

    #[test]
    fn proc_is_read_with_the_secret_removed_before_the_cut() {
        const SECRET: &str = "hunter2hunter2hunter2hunter2hunter2hunter2";
        let long = "x".repeat(150);
        let dir = format!("proc/{NOBODY}");
        let f = Fixture::new()
            .file(
                &format!("{dir}/cmdline"),
                &format!("tool\0{long}\0--token\0{SECRET}\0{long}\0"),
            )
            .file(
                &format!("{dir}/status"),
                "Name:\ta b\nUmask:\t0022\nPid:\t70\nPPid:\t10\nUid:\t1000\t0\t0\t0\n",
            )
            .file(
                &format!("{dir}/cgroup"),
                "0::/user.slice/user-1000.slice/user@1000.service/app.slice/app-x-4242.scope\n",
            )
            .file(
                &format!("{dir}/stat"),
                "70 (a) b) S 10 70 70 0 -1 0 0 0 0 0 0 0 0 0 20 0 1 0 4200 1 1 0\n",
            );
        symlink("/usr/bin/tool", f.path().join(&dir).join("exe")).unwrap();
        let redact: Redact = |args| {
            assert_eq!(args[0], "tool");
            assert!(args.contains(&SECRET), "the secret is an argument of its own: {args:?}");
            args.join(" ").replace(SECRET, "***")
        };
        let mut h = host(&f, Some(redact));
        let facts = h.facts(NOBODY, false);
        let cmdline = facts.cmdline.clone().unwrap();
        assert_eq!(cmdline, format!("tool {long} --token *** {}", "x".repeat(32)));
        assert_eq!(cmdline.chars().count(), CMDLINE_KEPT);
        assert_eq!(
            Facts { cmdline: None, ..facts },
            Facts {
                exe: name("/usr/bin/tool"),
                comm: name("a b"),
                cmdline: None,
                ppid: Some(10),
                uid: Some(1000),
                unit: name("app-x-*.scope"),
                hidden: false,
            }
        );
        assert_eq!(h.began(NOBODY), Began::At(4200 * h.tick_ns));

        let light = h.facts(NOBODY, true);
        assert_eq!((light.cmdline, light.unit, light.comm), (None, None, name("a b")));
        let off = host(&f, None).facts(NOBODY, false);
        assert_eq!(off.cmdline, None, "switched off, it is not read");
        assert_eq!(h.facts(NOBODY + 1, false), Facts::default());
        assert_eq!(h.began(NOBODY + 1), Began::Gone);
        assert_eq!(parse_status("Name:\ta\nPPid:\t0\n"), (name("a"), None, None));
    }

    #[test]
    fn a_process_missing_from_proc_but_alive_is_hidden() {
        // SAFETY: geteuid has no preconditions and cannot fail.
        if unsafe { libc::geteuid() } == 0 {
            eprintln!("skipped: root may signal every process");
            return;
        }
        let f = Fixture::new();
        let mut h = host(&f, None);
        assert_eq!(h.began(1), Began::Hidden);
        assert!(h.facts(1, false).hidden);
        assert_eq!(h.began(std::process::id()), Began::Gone, "one's own is never hidden");
    }

    #[test]
    fn a_unit_is_found_in_every_cgroup_layout_or_left_out() {
        for (cgroup, unit) in [
            (
                "12:cpu,cpuacct:/\n1:name=systemd:/system.slice/cups.service\n0::/system.slice/cups.service\n",
                name("cups.service"),
            ),
            (
                "9:memory:/user.slice\n1:name=systemd:/user.slice/user-1000.slice/session-3.scope\n",
                name("session-*.scope"),
            ),
            ("5:cpu:/openrc.sshd\n1:name=openrc:/openrc.sshd\n", None),
            ("1:name=elogind:/4\n", None),
            ("0::/\n", None),
            ("", None),
        ] {
            let f = Fixture::new().file(&format!("proc/{NOBODY}/cgroup"), cgroup);
            assert_eq!(host(&f, None).facts(NOBODY, false).unit, unit, "{cgroup}");
        }
    }

    #[test]
    fn a_command_line_is_bounded_and_need_not_be_text() {
        let f = Fixture::new().file("proc/70/cmdline", &"é".repeat(5000));
        let write = |file: &str, text: &[u8]| std::fs::write(f.path().join("proc/70").join(file), text).unwrap();
        let length: Redact = |args| args.join(" ").trim().chars().count().to_string();
        assert_eq!(host(&f, Some(length)).cmdline(70), name("2048"));
        write("cmdline", b"a\xff\0b\0\0");
        assert_eq!(host(&f, Some(|args| args.join(" "))).cmdline(70), name("a\u{fffd} b"));
        write("cmdline", b"\0\0");
        assert_eq!(host(&f, Some(|args| args.join(" "))).cmdline(70), None);
        write(
            "stat",
            b"70 (na\xc3) S 10 70 70 0 -1 0 0 0 0 0 0 0 0 0 20 0 1 0 7 1 1 0\n",
        );
        assert!(
            matches!(host(&f, None).began(70), Began::At(_)),
            "a name cut in the middle of a character is still a process"
        );
    }

    #[test]
    fn units_made_for_one_occasion_share_a_name() {
        for (unit, folded) in [
            ("app-gnome-firefox-12345.scope", "app-gnome-firefox-*.scope"),
            ("app-Hyprland-editor-f98cfc56.scope", "app-Hyprland-editor-*.scope"),
            ("session-12.scope", "session-*.scope"),
            ("session-c1.scope", "session-*.scope"),
            ("run-u12.service", "run-*.service"),
            ("run-p4021-i998877.scope", "run-*.scope"),
            ("run-r9f3c5a7be01d4c22a9b1c0d4e5f60718.scope", "run-*.scope"),
            ("docker-cd29ba772c204c26cd29ba772c204c26.scope", "docker-*.scope"),
            (
                "vte-spawn-1a2b3c4d-abcd-4fff-beef-0123456789ab.scope",
                "vte-spawn-*.scope",
            ),
            (
                "app-konsole@9f3c5a7be01d4c22a9b1c0d4e5f60718.service",
                "app-konsole@*.service",
            ),
            ("sshd@12-192.0.2.1:22-198.51.100.7:50022.service", "sshd@*.service"),
            ("sshd@3-2001:db8::1:22-2001:db8::2:50022.service", "sshd@*.service"),
            ("systemd-coredump@4-1234-0.service", "systemd-coredump@*.service"),
            (
                "dbus-:1.2-org.example.Notes@7.service",
                "dbus-:*-org.example.Notes@*.service",
            ),
        ] {
            assert_eq!(fold(unit), folded);
        }
        for unit in [
            "init.scope",
            "user@1000.service",
            "getty@tty1.service",
            "app-print\\x2dapplet@autostart.service",
            "openvpn@office-2.service",
            "udisks2.service",
            "backup-2024.service",
            "run-backup-2.service",
            "nginx.service",
            "app-facade.scope",
        ] {
            assert_eq!(fold(unit), unit);
        }
    }

    #[test]
    fn a_refusal_says_why_in_plain_words() {
        let of = |code, running: &str| explain(io::Error::from_raw_os_error(code), running.into());
        for running in [
            "6.1.0-28-amd64",
            "5.15.0-130-generic",
            "5.14.0-503.el9.x86_64",
            "4.18.0",
        ] {
            let why = of(libc::EPERM, running);
            assert_eq!(why, Unsupported::OlderKernel(running.into()));
            assert!(why.to_string().contains("6.6") && why.to_string().contains(running));
        }
        for running in ["6.6.0", "6.12.9-amd64", "7.0-rc1", ""] {
            assert_eq!(of(libc::EPERM, running), Unsupported::Denied, "{running}");
        }
        assert_eq!(of(libc::EACCES, "5.10.0"), Unsupported::Denied);
        assert_eq!(of(libc::ECONNREFUSED, "6.8.0"), Unsupported::Namespace);
        assert_eq!(of(libc::EPROTONOSUPPORT, "6.8.0"), Unsupported::NotBuilt);
        assert!(matches!(of(libc::ENOMEM, "6.8.0"), Unsupported::Failed(_)));
    }

    /// Two connected sockets, the second standing in for the kernel, which needs no privilege.
    fn pair() -> (Listener, Listener) {
        let socket = || {
            // SAFETY: socket takes no pointers, and the new fd is checked before it is owned.
            let fd = unsafe {
                let fd = libc::socket(
                    libc::AF_NETLINK,
                    libc::SOCK_DGRAM | libc::SOCK_CLOEXEC,
                    libc::NETLINK_USERSOCK,
                );
                assert!(fd >= 0);
                OwnedFd::from_raw_fd(fd)
            };
            let l = Listener {
                fd,
                from: 0,
                counted: false,
            };
            l.address(libc::bind, 0, 0).unwrap();
            l
        };
        let port = |l: &Listener| {
            // SAFETY: sockaddr_nl is plain data for which all zeroes is a valid value.
            let mut addr: libc::sockaddr_nl = unsafe { std::mem::zeroed() };
            let mut len = size_of_val(&addr) as libc::socklen_t;
            // SAFETY: writes at most `len` bytes, the size of the live address.
            let got = unsafe { libc::getsockname(l.fd.as_raw_fd(), (&raw mut addr).cast(), &raw mut len) };
            assert_eq!(got, 0);
            addr.nl_pid
        };
        let (mut a, mut b) = (socket(), socket());
        (a.from, b.from) = (port(&b), port(&a));
        a.address(libc::connect, a.from, 0).unwrap();
        b.address(libc::connect, b.from, 0).unwrap();
        a.counted = true;
        (a, b)
    }

    fn waiting(l: &Listener) -> bool {
        poll([l.fd.as_raw_fd()], Duration::ZERO).unwrap()[0]
    }

    fn raw(l: &Listener) -> Vec<u8> {
        assert!(poll([l.fd.as_raw_fd()], Duration::from_secs(10)).unwrap()[0]);
        let mut buf = [0u8; 256];
        // SAFETY: writes at most `buf.len()` bytes into `buf`.
        let n = unsafe { libc::recv(l.fd.as_raw_fd(), buf.as_mut_ptr().cast(), buf.len(), 0) };
        buf[..usize::try_from(n).unwrap()].to_vec()
    }

    #[test]
    fn only_the_kernel_is_believed() {
        let (mut l, kernel) = pair();
        kernel.send(&exec(5, 70)).unwrap();
        assert_eq!(l.recv().unwrap().map(|e| e.what), Some(What::Exec { pid: 70 }));
        l.from = 0;
        kernel.send(&exec(5, 70)).unwrap();
        assert!(waiting(&l));
        assert_eq!(l.recv().unwrap(), None);
        assert!(!waiting(&l));
        assert_eq!(l.recv().unwrap(), None, "an empty queue is no error");
    }

    #[test]
    fn the_filter_keeps_thread_ends_out_of_the_queue() {
        let (l, kernel) = pair();
        l.drop_thread_ends().unwrap();
        kernel.send(&thread_exit(5, 70)).unwrap();
        assert!(!waiting(&l));
        for m in [exec(5, 70), exit(5, 70, 0, 1), bytes(0, 9, 5, [0; 6])] {
            kernel.send(&m).unwrap();
            assert_eq!(raw(&l), m);
        }
    }

    #[test]
    fn only_the_answer_to_this_request_shows_support() {
        let (l, kernel) = pair();
        kernel.send(&bytes(0, 1, 5, [0; 6])).unwrap();
        kernel.send(&exec(5, 70)).unwrap();
        assert!(matches!(
            l.await_answer(42),
            Err(Unsupported::Namespace | Unsupported::NotBuilt)
        ));
        kernel.send(&exec(5, 70)).unwrap();
        kernel.send(&bytes(0, 42, 5, [0; 6])).unwrap();
        assert_eq!(l.await_answer(42), Ok(()));
        let err = libc::EACCES as u32;
        kernel.send(&bytes(0, 42, 5, [err, 0, 0, 0, 0, 0])).unwrap();
        assert_eq!(l.await_answer(42), Err(Unsupported::Denied));
    }

    #[test]
    fn stopping_ends_the_thread_tells_the_kernel_and_gives_the_rest() {
        let (l, kernel) = pair();
        let (tx, rx) = sync_channel(QUEUE);
        let mut t = tracker();
        t.show(70, "make");
        let capture = Capture::run(l, t, tx).unwrap();
        kernel.send(&exec(T0, 70)).unwrap();
        kernel.send(&exit(T0 + MS, 70, 0, 10)).unwrap();
        thread::sleep(Duration::from_millis(300));
        let begun = Instant::now();
        drop(capture);
        assert!(begun.elapsed() < BATCH_EVERY / 2, "it does not wait for the next batch");
        assert_eq!(raw(&kernel), message(0, &[2]));
        assert_eq!(rx.recv().unwrap().records.len(), 1);
        assert_eq!(rx.recv(), Err(RecvError), "the thread is gone");
        assert!(kernel.send(&exec(T0, 71)).is_err(), "the socket is gone");
    }

    #[test]
    fn a_stop_reads_what_still_waits_and_nothing_later() {
        let (l, kernel) = pair();
        let (tx, rx) = sync_channel(QUEUE);
        let (stop, stopped) = UnixStream::pair().unwrap();
        let mut t = tracker();
        for pid in [70, 71, 72] {
            t.show(pid, "make");
        }
        kernel.send(&exec(T0, 70)).unwrap();
        kernel.send(&exit(T0 + MS, 70, 0, 10)).unwrap();
        kernel.send(&exec(T0 + MS, 71)).unwrap();
        let later = clock(libc::CLOCK_MONOTONIC) + 3600 * SEC;
        for ns in [later, later + 1] {
            kernel.send(&exec(ns, 72)).unwrap();
        }
        // a program that another test starts holds a copy for a moment, so closing it may come late
        stop.shutdown(std::net::Shutdown::Both).unwrap();
        assert_eq!(serve(l, stopped, t, tx), None);
        let told: Vec<_> = rx
            .recv()
            .unwrap()
            .records
            .into_iter()
            .map(|r| (r.pid, r.stage))
            .collect();
        assert_eq!(told.len(), 2, "{told:?}");
        assert!(matches!(told[0], (70, Stage::Finished(_))), "{told:?}");
        assert_eq!(told[1], (71, Stage::Running));
    }

    #[test]
    fn a_panic_in_the_thread_still_tells_the_kernel() {
        struct Broken;
        impl Procs for Broken {
            fn now(&self) -> Moment {
                Moment::default()
            }
            fn facts(&mut self, _: u32, _: bool) -> Facts {
                panic!("on purpose")
            }
            fn program(&mut self, _: u32) -> Option<Program> {
                None
            }
            fn began(&mut self, _: u32) -> Began {
                Began::Gone
            }
        }
        let (l, kernel) = pair();
        let (tx, rx) = sync_channel(QUEUE);
        let capture = Capture::run(l, Tracker::new(Broken, BUDGET), tx).unwrap();
        kernel.send(&exec(T0, 70)).unwrap();
        assert_eq!(raw(&kernel), message(0, &[2]));
        assert_eq!(rx.recv(), Err(RecvError));
        drop(capture);
    }

    #[test]
    fn a_kernel_that_never_counted_the_listener_is_told_nothing() {
        let (mut l, kernel) = pair();
        l.counted = false;
        drop(l);
        assert!(!waiting(&kernel));
    }

    #[test]
    fn the_short_slice_keeps_policy_and_nice_value() {
        let attr = || {
            // SAFETY: sched_attr is plain data for which all zeroes is a valid value.
            let mut a: libc::sched_attr = unsafe { std::mem::zeroed() };
            // SAFETY: writes at most the size of the live struct.
            let got = unsafe { libc::syscall(libc::SYS_sched_getattr, 0, &raw mut a, size_of_val(&a), 0) };
            assert_eq!(got, 0);
            a
        };
        thread::spawn(move || {
            let before = attr();
            short_slice();
            let after = attr();
            assert_eq!(
                (after.sched_policy, after.sched_nice, after.sched_flags),
                (before.sched_policy, before.sched_nice, before.sched_flags)
            );
            // zero from a kernel that has no slices to report
            assert!([0, SLICE_NS].contains(&after.sched_runtime), "{}", after.sched_runtime);
        })
        .join()
        .unwrap();
    }

    fn connector_sockets() -> HashSet<String> {
        let own: HashSet<String> = std::fs::read_dir("/proc/self/fd")
            .unwrap()
            .flatten()
            .filter_map(|e| std::fs::read_link(e.path()).ok()?.into_os_string().into_string().ok())
            .collect();
        std::fs::read_to_string("/proc/net/netlink")
            .unwrap()
            .lines()
            .map(|l| l.split_whitespace().collect::<Vec<_>>())
            .filter(|f| f.get(1) == Some(&"11"))
            .filter_map(|f| Some(f.last()?.to_string()))
            .filter(|inode| own.contains(&format!("socket:[{inode}]")))
            .collect()
    }

    fn ended(rx: &Receiver<Batch>, pids: &HashSet<u32>) -> (HashMap<u32, Record>, Counts) {
        let (mut found, mut counts) = (HashMap::new(), Counts::default());
        let deadline = Instant::now() + Duration::from_secs(30);
        while !pids.iter().all(|p| found.contains_key(p)) && Instant::now() < deadline {
            let Ok(batch) = rx.recv_timeout(Duration::from_secs(1)) else {
                continue;
            };
            counts = batch.counts;
            let ours = batch
                .records
                .into_iter()
                .filter(|r| pids.contains(&r.pid) && r.stage != Stage::Running);
            found.extend(ours.map(|r| (r.pid, r)));
        }
        (found, counts)
    }

    #[test]
    fn a_few_hundred_short_programs_are_found_on_this_machine() {
        let (tx, rx) = sync_channel(64);
        let started = Capture::start(100.0, Some(|args| args.join(" ").replace("0.5", "***")), tx);
        let capture = match started {
            Ok(c) => c,
            Err(e) => {
                eprintln!("skipped: {e}");
                assert!(connector_sockets().is_empty(), "a refusal leaves nothing behind");
                return;
            }
        };
        assert!(!connector_sockets().is_empty());
        let mut pids = HashSet::new();
        for _ in 0..300 {
            let mut child = Command::new("true").spawn().unwrap();
            pids.insert(child.id());
            child.wait().unwrap();
        }
        let mut failing = Command::new("false").spawn().unwrap();
        failing.wait().unwrap();
        let mut killed = Command::new("sleep").arg("60").spawn().unwrap();
        // killed at once it could still be on its way to becoming the program
        thread::sleep(Duration::from_millis(200));
        killed.kill().unwrap();
        killed.wait().unwrap();
        let mut slow = Command::new("sleep").arg("0.5").spawn().unwrap();
        slow.wait().unwrap();
        pids.extend([failing.id(), killed.id(), slow.id()]);

        let (found, counts) = ended(&rx, &pids);
        let missing = pids.iter().filter(|p| !found.contains_key(p)).count() as u64;
        assert!(missing <= counts.events_lost, "{missing} missing, {counts:?}");
        if missing == 0 {
            let end = |pid: u32| match found[&pid].stage {
                Stage::Finished(e) => e,
                s => panic!("{s:?}"),
            };
            assert_eq!(end(failing.id()).how, How::Exited(Status(1 << 8)));
            assert_eq!(end(killed.id()).how, How::Exited(Status(libc::SIGKILL as u32)));
            let r = &found[&slow.id()];
            assert_eq!(r.program.as_ref().unwrap().comm, name("sleep"));
            assert_eq!(r.cmdline, name("sleep ***"));
            assert_eq!(r.ppid, Some(std::process::id()));
            assert!(r.parent.is_some());
            let ran = end(slow.id()).t_us - r.t_us;
            assert!((500_000..5_000_000).contains(&ran), "{ran} µs");
            let age = clock(libc::CLOCK_REALTIME) / 1000 - r.t_us;
            assert!((0..60_000_000).contains(&age), "{age} µs ago");
        }
        drop(capture);
        while rx.try_recv().is_ok() {}
        assert_eq!(rx.recv(), Err(RecvError), "the thread is gone");
        assert!(connector_sockets().is_empty());

        let l = Listener::subscribe().unwrap();
        l.set(libc::SO_RCVBUF, &1).unwrap();
        for _ in 0..50 {
            Command::new("true").status().unwrap();
        }
        assert!(l.dropped() > 0, "a queue nobody reads fills up");
        while waiting(&l) {
            l.recv().unwrap();
        }
        Command::new("true").status().unwrap();
        assert!(waiting(&l), "events arrive again once it is empty");
    }
}
