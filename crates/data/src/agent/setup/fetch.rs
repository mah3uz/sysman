use std::fs::OpenOptions;
use std::io::{ErrorKind, Read, Seek, SeekFrom, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::sync::Arc;
use std::sync::mpsc::{self, RecvTimeoutError, SyncSender};
use std::thread;
use std::time::Duration;

use sha2::{Digest, Sha256};
use ureq::tls::{Certificate, RootCerts, TlsConfig};
use ureq::{Agent, Timeout};

use super::catalogue::Archive;
use super::{Halt, Phase, Problem, Work, disk};

const CONNECT: Duration = Duration::from_secs(20);
const ANSWER: Duration = Duration::from_secs(60);
const BLOCK: usize = 1 << 16;
const BLOCKS_AHEAD: usize = 8;
const TICK: Duration = Duration::from_millis(100);
const TRIES: u32 = 5;
/// A try that brought less than this counts against [`TRIES`].
const WORTH: u64 = 1 << 20;

pub(super) struct Client {
    agent: Agent,
    wait: Duration,
}

enum Piece {
    From(u64),
    Bytes(Vec<u8>),
}

impl Client {
    pub fn new() -> Self {
        Self::with(true, Duration::from_secs(30), Duration::from_secs(1))
    }

    /// Only a test may allow what is not HTTPS. It counts for each address that is redirected to, too.
    pub(super) fn with(only_https: bool, silence: Duration, wait: Duration) -> Self {
        let certificates = rustls_native_certs::load_native_certs().certs;
        let certificates = certificates.iter().map(|c| Certificate::from_der(c).to_owned());
        let tls = TlsConfig::builder()
            .root_certs(RootCerts::Specific(Arc::new(certificates.collect())))
            .unversioned_rustls_crypto_provider(Arc::new(rustls::crypto::ring::default_provider()))
            .build();
        let config = Agent::config_builder()
            .https_only(only_https)
            .tls_config(tls)
            .user_agent(concat!("sysman/", env!("CARGO_PKG_VERSION")))
            .timeout_resolve(Some(CONNECT))
            .timeout_connect(Some(CONNECT))
            .timeout_recv_response(Some(ANSWER))
            .timeout_per_read(Some(silence))
            .timeout_per_write(Some(silence))
            .build();
        Self {
            agent: config.into(),
            wait,
        }
    }

    /// The file is only complete, and only what was expected, when this gives `Ok`.
    pub fn fetch(&self, archive: &Archive, to: &Path, work: &Work) -> Result<(), Halt> {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(to)
            .map_err(disk)?;
        let mut hash = Sha256::new();
        let mut have = 0;
        let mut tries = 0;
        while have < archive.bytes {
            let before = have;
            let ended = self.attempt(archive, have, work, |piece| {
                match piece {
                    Piece::From(at) if at == have => {}
                    Piece::From(_) => {
                        file.set_len(0)
                            .and_then(|()| file.seek(SeekFrom::Start(0)))
                            .map_err(disk)?;
                        hash = Sha256::new();
                        have = 0;
                    }
                    Piece::Bytes(bytes) => {
                        have += bytes.len() as u64;
                        if have > archive.bytes {
                            return Err(Problem::WrongContent);
                        }
                        file.write_all(&bytes).map_err(disk)?;
                        hash.update(&bytes);
                    }
                }
                work.tell(Phase::Fetching(archive.what), have, archive.bytes);
                Ok(())
            });
            let halt = match ended {
                Err(halt) => halt,
                Ok(()) if have < archive.bytes => Problem::Broken(host(archive.url).into()).into(),
                Ok(()) => continue,
            };
            tries = if have >= before + WORTH { 1 } else { tries + 1 };
            match &halt {
                Halt::Problem(Problem::NoNetwork) if have == 0 => return Err(halt),
                Halt::Problem(Problem::NoNetwork | Problem::Broken(_) | Problem::Server(_, 500..)) if tries < TRIES => {
                    work.sleep(self.wait * 2u32.pow(tries - 1))?;
                }
                _ => return Err(halt),
            }
        }
        if format!("{:x}", hash.finalize()) != archive.sha256 {
            return Err(Problem::WrongContent.into());
        }
        Ok(())
    }

    /// On a thread of its own, since neither a name server nor a silent one can be interrupted. It ends by itself.
    fn attempt(
        &self,
        archive: &Archive,
        have: u64,
        work: &Work,
        mut take: impl FnMut(Piece) -> Result<(), Problem>,
    ) -> Result<(), Halt> {
        let (tx, pieces) = mpsc::sync_channel(BLOCKS_AHEAD);
        let agent = self.agent.clone();
        let (url, size) = (archive.url, archive.bytes);
        thread::spawn(move || {
            if let Err(problem) = read(&agent, url, size, have, &tx) {
                tx.send(Err(problem)).ok();
            }
        });
        loop {
            work.go_on()?;
            match pieces.recv_timeout(TICK) {
                Ok(piece) => take(piece?)?,
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return Ok(()),
            }
        }
    }
}

fn read(
    agent: &Agent,
    url: &str,
    size: u64,
    have: u64,
    tx: &SyncSender<Result<Piece, Problem>>,
) -> Result<(), Problem> {
    let host = host(url);
    let mut request = agent.get(url);
    if have > 0 {
        request = request.header("Range", format!("bytes={have}-"));
    }
    let response = request.call().map_err(|e| problem(e, host))?;
    let header = |name: &str| response.headers().get(name)?.to_str().ok();
    let from = match response.status().as_u16() {
        206 if header("content-range") == Some(&format!("bytes {have}-{}/{size}", size - 1)) => have,
        200 => 0,
        _ => return Err(Problem::Broken(host.into())),
    };
    if header("content-length").is_some_and(|n| n.parse() != Ok(size - from)) {
        return Err(Problem::WrongContent);
    }
    if tx.send(Ok(Piece::From(from))).is_err() {
        return Ok(());
    }
    let mut body = response.into_body().into_reader();
    let mut got = from;
    loop {
        let mut block = vec![0; BLOCK];
        let n = body.read(&mut block).map_err(|e| problem(e.into(), host))?;
        if n == 0 {
            break;
        }
        got += n as u64;
        block.truncate(n);
        if tx.send(Ok(Piece::Bytes(block))).is_err() {
            return Ok(());
        }
    }
    if got < size {
        return Err(Problem::Broken(host.into()));
    }
    Ok(())
}

pub(super) fn host(url: &str) -> &str {
    let host = url.split('/').nth(2).unwrap_or(url);
    host.split(':').next().unwrap_or(host)
}

fn problem(e: ureq::Error, host: &str) -> Problem {
    let host = host.to_owned();
    match e {
        ureq::Error::StatusCode(401 | 403 | 407 | 451) | ureq::Error::ConnectProxyFailed(_) => Problem::Blocked(host),
        ureq::Error::StatusCode(number) => Problem::Server(host, number),
        ureq::Error::HostNotFound
        | ureq::Error::ConnectionFailed
        | ureq::Error::Timeout(Timeout::Resolve | Timeout::Connect) => Problem::NoNetwork,
        ureq::Error::Io(e) => match e.kind() {
            ErrorKind::InvalidData => Problem::NotSafe(host),
            ErrorKind::ConnectionRefused | ErrorKind::HostUnreachable | ErrorKind::NetworkUnreachable => {
                Problem::NoNetwork
            }
            _ => Problem::Broken(host),
        },
        ureq::Error::Rustls(_) | ureq::Error::Tls(_) | ureq::Error::TlsRequired | ureq::Error::RequireHttpsOnly(_) => {
            Problem::NotSafe(host)
        }
        _ => Problem::Broken(host),
    }
}
