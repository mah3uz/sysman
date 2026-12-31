mod arrives;
mod installs;

use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicUsize, Ordering};

use flate2::Compression;
use flate2::write::GzEncoder;
use sha2::{Digest, Sha256};
use tar::{EntryType, Header};

use super::catalogue::Packed;
use super::*;

/// On this computer only. It ends with the test program.
struct Server {
    url: &'static str,
    asked: Arc<AtomicUsize>,
}

struct Request {
    head: String,
    from: Option<usize>,
}

impl Server {
    fn new(answer: impl Fn(usize, &Request, &mut TcpStream) + Send + Sync + 'static) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/file", listener.local_addr().unwrap());
        let asked = Arc::new(AtomicUsize::new(0));
        let (count, answer) = (asked.clone(), Arc::new(answer));
        thread::spawn(move || {
            for mut stream in listener.incoming().flatten() {
                let (count, answer) = (count.clone(), answer.clone());
                thread::spawn(move || {
                    let lines = BufReader::new(stream.try_clone().unwrap())
                        .lines()
                        .map_while(Result::ok);
                    let head = lines.take_while(|line| !line.is_empty()).collect::<Vec<_>>().join("\n");
                    let range = head.to_lowercase();
                    let range = range.split_once("range: bytes=").and_then(|(_, r)| r.split_once('-'));
                    let from = range.map(|(from, _)| from.parse().unwrap());
                    let number = count.fetch_add(1, Ordering::SeqCst);
                    answer(number, &Request { head, from }, &mut stream);
                });
            }
        });
        Self {
            url: Box::leak(url.into_boxed_str()),
            asked,
        }
    }

    fn of(content: Vec<u8>) -> Self {
        Self::new(move |_, request, stream| whole(stream, &content, request.from))
    }

    fn asked(&self) -> usize {
        self.asked.load(Ordering::SeqCst)
    }
}

fn head(stream: &mut TcpStream, status: &str, length: usize, more: &str) {
    write!(
        stream,
        "HTTP/1.1 {status}\r\nContent-Length: {length}\r\nConnection: close\r\n{more}\r\n"
    )
    .ok();
}

fn whole(stream: &mut TcpStream, content: &[u8], from: Option<usize>) {
    let from = from.unwrap_or(0);
    if from == 0 {
        head(stream, "200 OK", content.len(), "");
    } else {
        let range = format!(
            "Content-Range: bytes {from}-{}/{}\r\n",
            content.len() - 1,
            content.len()
        );
        head(stream, "206 Partial Content", content.len() - from, &range);
    }
    stream.write_all(&content[from..]).ok();
}

struct Packer(tar::Builder<GzEncoder<Vec<u8>>>);

impl Packer {
    fn new() -> Self {
        Self(tar::Builder::new(GzEncoder::new(vec![], Compression::fast())))
    }

    /// Writes the name as it is, which the library refuses to do for hostile ones.
    fn entry(mut self, kind: EntryType, name: &str, mode: u32, content: &[u8], link: &str) -> Self {
        let mut header = Header::new_gnu();
        header.set_entry_type(kind);
        header.set_mode(mode);
        header.set_size(content.len() as u64);
        let old = header.as_old_mut();
        old.name[..name.len()].copy_from_slice(name.as_bytes());
        old.linkname[..link.len()].copy_from_slice(link.as_bytes());
        header.set_cksum();
        self.0.append(&header, content).unwrap();
        self
    }

    fn file(self, name: &str, mode: u32, content: &str) -> Self {
        self.entry(EntryType::Regular, name, mode, content.as_bytes(), "")
    }

    fn link(self, name: &str, to: &str) -> Self {
        self.entry(EntryType::Symlink, name, 0o777, b"", to)
    }

    fn done(self) -> Vec<u8> {
        self.0.into_inner().unwrap().finish().unwrap()
    }
}

fn hash(content: &[u8]) -> &'static str {
    Box::leak(format!("{:x}", Sha256::digest(content)).into_boxed_str())
}

fn archive(url: &'static str, content: &[u8]) -> Archive {
    Archive {
        what: "OpenCode",
        url,
        bytes: content.len() as u64,
        sha256: hash(content),
        packed: Packed::Gz,
        strip: 0,
        installed: 1 << 20,
    }
}

/// Fast to give up, and allowed to speak to the server of the test.
fn client() -> Client {
    Client::with(false, Duration::from_millis(600), Duration::from_millis(5))
}

fn problem_of(went: Result<(), Halt>) -> Problem {
    match went {
        Err(Halt::Problem(problem)) => problem,
        Err(Halt::Stopped) => panic!("it was stopped"),
        Ok(()) => panic!("it went well"),
    }
}
