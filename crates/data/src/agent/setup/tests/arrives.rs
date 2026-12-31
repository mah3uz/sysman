use std::os::unix::fs::PermissionsExt;
use std::time::Instant;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;

use super::*;

fn content() -> Vec<u8> {
    (0..3_000_000u32).map(|n| (n * 7 / 5) as u8).collect()
}

fn fetch(archive: &Archive) -> (Result<(), Halt>, Option<Vec<u8>>) {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("archive");
    let went = client().fetch(archive, &file, &Work::new("OpenCode"));
    (went, fs::read(file).ok())
}

#[test]
fn a_download_that_breaks_off_goes_on_where_it_was_or_starts_again() {
    for goes_on in [true, false] {
        let all = content();
        let sent = all.clone();
        let server = Server::new(move |number, request, stream| {
            let from = request.from.filter(|_| goes_on);
            assert_eq!(request.from.is_some(), number > 0, "it asks for the rest");
            if number > 1 {
                whole(stream, &sent, from);
                return;
            }
            let from = from.unwrap_or(0);
            let range = format!("Content-Range: bytes {from}-{}/{}\r\n", sent.len() - 1, sent.len());
            match from {
                0 => head(stream, "200 OK", sent.len(), ""),
                _ => head(stream, "206 Partial Content", sent.len() - from, &range),
            }
            stream.write_all(&sent[from..sent.len().min(from + 1_200_000)]).ok();
        });
        let (went, got) = fetch(&archive(server.url, &all));
        assert!(went.is_ok(), "goes on: {goes_on}");
        assert!(got.unwrap() == all);
        assert_eq!(server.asked(), 3);
    }
}

#[test]
fn what_is_not_expected_is_never_taken() {
    let all = content();
    let mut other = all.clone();
    other[2_000_000] ^= 1;
    let longer = [all.clone(), vec![0]].concat();
    for (what, sent) in [("one bit", other), ("longer", longer), ("shorter", all[1..].to_vec())] {
        let server = Server::of(sent);
        let (went, _) = fetch(&archive(server.url, &all));
        assert_eq!(problem_of(went), Problem::WrongContent, "{what}");
        assert_eq!(server.asked(), 1, "asking again would bring the same");
    }
}

#[test]
fn a_server_without_a_length_cannot_fill_the_disk() {
    let all = content();
    let server = Server::new(|_, _, stream| {
        write!(stream, "HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n").ok();
        while stream.write_all(&[7; 65536]).is_ok() {}
    });
    let (went, got) = fetch(&archive(server.url, &all));
    assert_eq!(problem_of(went), Problem::WrongContent);
    assert!(got.unwrap().len() <= all.len());
}

#[test]
fn nothing_is_fetched_without_https() {
    let server = Server::of(content());
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("archive");
    let went = Client::new().fetch(&archive(server.url, &content()), &file, &Work::new("OpenCode"));
    assert!(matches!(problem_of(went), Problem::NotSafe(_)));
    assert_eq!(server.asked(), 0, "not even asked");
}

#[test]
fn a_maker_learns_the_version_of_sysman_and_nothing_else() {
    let all = content();
    let (tx, heads) = std::sync::mpsc::channel();
    let (sent, tx) = (all.clone(), Mutex::new(tx));
    let server = Server::new(move |_, request, stream| {
        tx.lock().unwrap().send(request.head.clone()).unwrap();
        whole(stream, &sent, None);
    });
    assert!(fetch(&archive(server.url, &all)).0.is_ok());
    let head = heads.recv().unwrap().to_lowercase();
    let mut lines: Vec<_> = head
        .lines()
        .skip(1)
        .filter(|line| !line.starts_with("host: "))
        .collect();
    lines.sort_unstable();
    let agent = concat!("user-agent: sysman/", env!("CARGO_PKG_VERSION"));
    assert_eq!(lines, ["accept: */*", agent]);
}

#[test]
fn a_refusal_and_a_fault_of_the_server_are_told_apart() {
    let here = || "127.0.0.1".to_owned();
    for (status, tries, expected) in [
        ("403 Forbidden", 1, Problem::Blocked(here())),
        ("404 Not Found", 1, Problem::Server(here(), 404)),
        ("503 Unavailable", 5, Problem::Server(here(), 503)),
    ] {
        let server = Server::new(move |_, _, stream| head(stream, status, 0, ""));
        assert_eq!(problem_of(fetch(&archive(server.url, b"x")).0), expected);
        assert_eq!(server.asked(), tries, "{status}");
    }
    let nobody = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap();
    let nobody = Box::leak(format!("http://{nobody}/").into_boxed_str());
    assert_eq!(problem_of(fetch(&archive(nobody, b"x")).0), Problem::NoNetwork);
}

fn silent() -> Server {
    Server::new(|_, _, stream| {
        head(stream, "200 OK", 100, "");
        thread::sleep(Duration::from_secs(20));
    })
}

#[test]
fn a_silent_server_is_given_up() {
    let went = fetch(&archive(silent().url, &[7; 100])).0;
    assert_eq!(problem_of(went), Problem::Broken("127.0.0.1".into()));
}

#[test]
fn a_stop_does_not_wait_for_a_silent_server() {
    let dir = tempfile::tempdir().unwrap();
    let work = Work::new("OpenCode");
    let stopper = work.clone();
    thread::spawn(move || {
        thread::sleep(Duration::from_millis(200));
        stopper.stop();
    });
    let start = Instant::now();
    let patient = Client::with(false, Duration::from_secs(20), Duration::from_secs(20));
    let went = patient.fetch(&archive(silent().url, &[7; 100]), &dir.path().join("archive"), &work);
    assert!(matches!(went, Err(Halt::Stopped)));
    assert!(start.elapsed() < Duration::from_secs(5));
}

/// Beside a file that nothing in an archive may reach.
fn unpacked(content: &[u8], change: impl Fn(&mut Archive)) -> (tempfile::TempDir, Result<(), Halt>) {
    let dir = tempfile::tempdir().unwrap();
    let (from, into) = (dir.path().join("archive"), dir.path().join("in"));
    fs::write(&from, content).unwrap();
    fs::write(dir.path().join("outside"), "mine").unwrap();
    fs::create_dir(&into).unwrap();
    let mut archive = archive("", content);
    change(&mut archive);
    let went = unpack::unpack(&archive, &from, &into, &Work::new("OpenCode"));
    (dir, went)
}

#[test]
fn nothing_in_an_archive_reaches_out_of_its_folder() {
    let new = Packer::new;
    let text = |packer: Packer, name: &str| packer.file(name, 0o644, "theirs");
    let hostile = [
        ("a name that goes up", text(new(), "../outside")),
        ("one that goes up later", text(new(), "a/../../outside")),
        ("a name from the root", text(new(), "/tmp/sysman-test-outside")),
        ("a link that goes up", new().link("a", "../outside")),
        ("a link from the root", new().link("a", "/etc/passwd")),
        (
            "a link through another one",
            text(new(), "x/y").link("x/up", "..").link("a", "x/up/../outside"),
        ),
        ("a file through a link", text(new().link("a", ".."), "a/outside")),
        ("a file over a link", text(new().link("a", "../outside"), "a")),
        (
            "a second name for a file",
            new().entry(EntryType::Link, "a", 0o644, b"", "../outside"),
        ),
        ("a device", new().entry(EntryType::Char, "a", 0o666, b"", "")),
        ("a pipe", new().entry(EntryType::Fifo, "a", 0o666, b"", "")),
        ("a link to nothing", new().link("a", "nothing")),
        ("a name twice", text(text(new(), "a"), "a")),
    ];
    for (what, packer) in hostile {
        let (dir, went) = unpacked(&packer.done(), |_| {});
        assert_eq!(problem_of(went), Problem::WrongContent, "{what}");
        assert_eq!(
            fs::read_to_string(dir.path().join("outside")).unwrap(),
            "mine",
            "{what}"
        );
        assert!(!Path::new("/tmp/sysman-test-outside").exists());
    }
}

#[test]
fn an_archive_cannot_be_larger_than_it_was() {
    let packed = Packer::new().file("a", 0o644, &"0".repeat(2_000_000)).done();
    assert!(packed.len() < 100_000, "it hides its size");
    let (_dir, went) = unpacked(&packed, |archive| archive.installed = 1_999_999);
    assert_eq!(problem_of(went), Problem::WrongContent);
    let (_dir, went) = unpacked(&packed[..packed.len() / 2], |archive| archive.installed = 2_000_000);
    assert_eq!(problem_of(went), Problem::WrongContent, "half of it");
}

#[test]
fn a_program_stays_one_and_loses_the_rights_of_somebody_else() {
    let packed = Packer::new()
        .file("./bin/run", 0o6777, "x")
        .file("bin/text", 0o666, "x")
        .link("run", "bin/run")
        .done();
    let (dir, went) = unpacked(&packed, |_| {});
    assert!(went.is_ok());
    let mode = |name: &str| {
        let file = dir.path().join("in").join(name);
        fs::metadata(file).unwrap().permissions().mode() & 0o7777
    };
    assert_eq!(
        mode("run") & 0o7122,
        0o100,
        "neither set-user-id nor writable by others"
    );
    assert_eq!(mode("bin/text") & 0o7122, 0);
}

#[test]
fn node_comes_packed_in_another_way_and_below_a_folder() {
    let packed = STANDARD.decode(XZ).unwrap();
    let (dir, went) = unpacked(&packed, |archive| {
        archive.packed = Packed::Xz;
        archive.strip = 1;
    });
    assert!(went.is_ok());
    assert_eq!(fs::read_to_string(dir.path().join("in/link")).unwrap(), "#!/bin/sh\n");
}

const XZ: &str = "/Td6WFoAAATm1rRGBMCgAYBQIQEWAAAAAAAAAG40PjrgJ/8AmF0AOhvKYyQElLNKyLzR/kJLZSRpo4+5r+nTnRrc9VQMIru37ywfBxC38hhnJwWfR6iszm8xH00hmlHUjwNR/DwLvtvXHsHjBeuTBVxVXzzOdhiebIyT97JgwSqELwgV4dfgjSqusdNWnJ8CtwBcV8/sgZXgW1y+61Jkc/8sFqFgJiUmhPAV615P8m48yUHwACgQkMS1oIAb8YAA5DVo0yT1SesAAbwBgFAAAOi22BKxxGf7AgAAAAAEWVo=";
