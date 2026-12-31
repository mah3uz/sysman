use std::io::{self, BufRead, BufReader, ErrorKind, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::{Duration, Instant};

use rustix::net::sockopt::{Timeout, set_socket_timeout};
use rustix::net::{AddressFamily, SocketAddrUnix, SocketFlags, SocketType, connect as connect_to, socket_with};

fn late() -> io::Error {
    io::Error::new(ErrorKind::TimedOut, "no answer in time")
}

/// A listener that was stopped still has its queue, and once that is full a plain `connect` waits for ever.
pub fn connect(path: &Path, within: Duration) -> io::Result<UnixStream> {
    let socket = socket_with(AddressFamily::UNIX, SocketType::STREAM, SocketFlags::CLOEXEC, None)?;
    set_socket_timeout(&socket, Timeout::Send, Some(within))?;
    match connect_to(&socket, &SocketAddrUnix::new(path)?) {
        Err(rustix::io::Errno::AGAIN) => Err(late()),
        other => other.map(|()| socket.into()).map_err(Into::into),
    }
}

/// Ends at one time for all of what is read; the limit of a socket itself begins anew with each byte.
pub struct Until {
    stream: UnixStream,
    pub deadline: Instant,
}

impl Until {
    pub fn connect(path: &Path, deadline: Instant) -> io::Result<Self> {
        let left = left(deadline)?;
        connect(path, left).map(|stream| Self { stream, deadline })
    }
}

fn left(deadline: Instant) -> io::Result<Duration> {
    let left = deadline.saturating_duration_since(Instant::now());
    if left.is_zero() { Err(late()) } else { Ok(left) }
}

impl Read for Until {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.stream.set_read_timeout(Some(left(self.deadline)?))?;
        self.stream.read(buf).map_err(|e| match e.kind() {
            ErrorKind::WouldBlock => late(),
            _ => e,
        })
    }
}

impl Write for Until {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.stream.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.stream.flush()
    }
}

/// One line for one line, on a connection of its own; the limit is for all of it. Empty when the other side hung up.
pub fn ask(path: &Path, request: &str, within: Duration) -> io::Result<String> {
    let mut stream = Until::connect(path, Instant::now() + within)?;
    stream.write_all(format!("{request}\n").as_bytes())?;
    let mut line = String::new();
    BufReader::new(stream).read_line(&mut line)?;
    Ok(line)
}

#[cfg(test)]
mod tests {
    use std::os::unix::net::UnixListener;
    use std::sync::mpsc;
    use std::thread;

    use super::*;

    const LIMIT: Duration = Duration::from_millis(200);

    /// Panics where `work` waits for ever.
    fn ends<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> T {
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || tx.send(work()));
        rx.recv_timeout(Duration::from_secs(20)).expect("it hangs")
    }

    #[test]
    fn a_stopped_listener_with_a_full_queue_is_given_up() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("s");
        let listener = UnixListener::bind(&path).unwrap();
        // SAFETY: a listening socket may be told a new length for its queue.
        assert_eq!(
            unsafe { libc::listen(std::os::fd::AsRawFd::as_raw_fd(&listener), 0) },
            0
        );
        let queued = connect(&path, LIMIT).unwrap();
        let refused = ends(move || connect(&path, LIMIT)).unwrap_err();
        assert_eq!(refused.kind(), ErrorKind::TimedOut);
        drop((queued, listener));
    }

    #[test]
    fn a_listener_that_sends_a_byte_now_and_then_does_not_get_a_new_limit_each_time() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("s");
        let listener = UnixListener::bind(&path).unwrap();
        thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            while stream.write_all(b"x").is_ok() {
                thread::sleep(LIMIT / 4);
            }
        });
        let answer = ends(move || ask(&path, "{}", LIMIT)).unwrap_err();
        assert_eq!(answer.kind(), ErrorKind::TimedOut);
    }
}
