use std::fs::{File, OpenOptions, rename};
use std::io::Write;
use std::path::PathBuf;
use std::time::SystemTime;

use flate2::Compression;
use flate2::write::GzEncoder;

use super::super::Guard;
use super::*;

const XZ: &[u8] = &[
    0xfd, 0x37, 0x7a, 0x58, 0x5a, 0x0, 0x0, 0x4, 0xe6, 0xd6, 0xb4, 0x46, 0x2, 0x0, 0x21, 0x1, 0x16, 0x0, 0x0, 0x0,
    0x74, 0x2f, 0xe5, 0xa3, 0xe0, 0x0, 0x47, 0x0, 0x30, 0x5d, 0x0, 0x19, 0xc, 0x2, 0x92, 0xb2, 0xa9, 0x5e, 0x7a, 0x7,
    0x76, 0x5f, 0xf1, 0x10, 0xd9, 0x8d, 0x23, 0x5a, 0xe6, 0x3b, 0xbb, 0x14, 0x1a, 0xcb, 0x4f, 0x8, 0xfc, 0xe5, 0x48,
    0x57, 0xc3, 0x95, 0xb5, 0xc0, 0x33, 0x75, 0x29, 0x1c, 0xeb, 0x6e, 0x30, 0x1c, 0x2e, 0x75, 0x7, 0x61, 0x97, 0xe2,
    0x0, 0x0, 0x5a, 0xae, 0xf4, 0x9e, 0x2b, 0xe7, 0x10, 0xaf, 0x0, 0x1, 0x4c, 0x48, 0x80, 0x7c, 0x4d, 0x4, 0x1f, 0xb6,
    0xf3, 0x7d, 0x1, 0x0, 0x0, 0x0, 0x0, 0x4, 0x59, 0x5a,
];

struct Log {
    dir: tempfile::TempDir,
}

impl Log {
    fn new(text: impl AsRef<[u8]>) -> Log {
        let log = Log {
            dir: tempfile::tempdir().unwrap(),
        };
        fs::write(log.path(), text).unwrap();
        log
    }

    fn path(&self) -> PathBuf {
        self.dir.path().join("app.log")
    }

    fn part(&self) -> Part {
        part(&self.path(), Packing::None)
    }

    fn add(&self, text: &str) {
        let mut f = OpenOptions::new().append(true).create(true).open(self.path()).unwrap();
        f.write_all(text.as_bytes()).unwrap();
    }

    fn follow(&self) -> Follow {
        Reader::open(&self.part(), true).unwrap().follow().unwrap()
    }
}

fn part(path: &Path, packing: Packing) -> Part {
    Part {
        path: path.to_path_buf(),
        size: 0,
        modified_us: 0,
        packing,
        guard: Guard::None,
    }
}

fn texts(lines: &[Line]) -> Vec<&str> {
    lines.iter().map(|l| l.text.as_str()).collect()
}

fn all_back(r: &mut Reader, step: usize) -> Vec<Line> {
    let mut out: Vec<Line> = Vec::new();
    loop {
        let mut c = r.back(step).unwrap();
        c.lines.append(&mut out);
        out = c.lines;
        if c.start {
            return out;
        }
    }
}

fn numbered(n: usize) -> String {
    (0..n).map(|i| format!("line {i} {}\n", "x".repeat(i % 97))).collect()
}

#[test]
fn reading_back_in_steps_gives_every_line_once_and_in_order() {
    let text = numbered(5_000);
    for text in [text.clone(), text.trim_end().to_string(), format!("\n\n{text}\n")] {
        let log = Log::new(&text);
        let mut r = Reader::open(&log.part(), false).unwrap();
        let lines = all_back(&mut r, 7);
        assert_eq!(texts(&lines), text.lines().collect::<Vec<_>>());
        for l in lines.iter().step_by(501) {
            assert!(
                text[l.at as usize..].starts_with(&l.text),
                "`at` leads back to the line"
            );
        }
    }
    assert!(
        Reader::open(&Log::new("").part(), false)
            .unwrap()
            .back(5)
            .unwrap()
            .start
    );
}

#[test]
fn a_huge_line_keeps_its_beginning_and_does_not_grow_memory() {
    let log = Log::new(format!("before\nSTART{}\nafter\n", "z".repeat(1_000_000)));
    let mut r = Reader::open(&log.part(), false).unwrap();
    let lines = all_back(&mut r, 1);
    assert_eq!(lines.len(), 3);
    assert!(lines[1].cut && lines[1].text.starts_with("START") && lines[1].text.len() == LINE_CAP);
    assert_eq!((texts(&lines)[0], texts(&lines)[2]), ("before", "after"));

    let log = Log::new("");
    let mut f = log.follow();
    log.add(&format!("START{}\nafter\n", "z".repeat(1_000_000)));
    let news = f.poll().unwrap();
    assert!(news.lines[0].cut && news.lines[0].text.len() == LINE_CAP);
    assert_eq!(texts(&news.lines)[1], "after");
}

#[test]
fn a_file_with_no_line_end_for_a_long_way_does_not_hold_up_the_caller() {
    let log = Log::new("first\n");
    let file = OpenOptions::new().write(true).open(log.path()).unwrap();
    file.set_len(200 << 20).unwrap();
    let mut r = Reader::open(&log.part(), false).unwrap();
    let c = r.back(10).unwrap();
    assert!(
        c.lines.is_empty() && !c.start,
        "one call reads a bounded part of the file"
    );
    assert_eq!(
        texts(&all_back(&mut r, 10)),
        ["first", ""],
        "NULs left by a power loss are not text"
    );
}

#[test]
fn a_line_after_a_run_of_nuls_keeps_its_text() {
    let log = Log::new([b"a\n".as_slice(), &[0; 200_000], b"b\n"].concat());
    assert_eq!(
        texts(&all_back(&mut Reader::open(&log.part(), false).unwrap(), 9)),
        ["a", "b"]
    );
}

#[test]
fn packed_parts_are_read_from_the_end_too() {
    let text = numbered(400_000);
    assert!(
        text.len() as u64 > WINDOW * 2,
        "the first lines are outside what is kept at first"
    );
    let dir = tempfile::tempdir().unwrap();
    let gz = dir.path().join("a.gz");
    let mut e = GzEncoder::new(File::create(&gz).unwrap(), Compression::fast());
    e.write_all(text.as_bytes()).unwrap();
    e.finish().unwrap();
    let zst = dir.path().join("a.zst");
    fs::write(&zst, zstd::encode_all(text.as_bytes(), 1).unwrap()).unwrap();
    for (path, packing) in [(gz, Packing::Gzip), (zst, Packing::Zstd)] {
        let mut r = Reader::open(&part(&path, packing), false).unwrap();
        assert_eq!(texts(&r.back(1).unwrap().lines), [text.lines().last().unwrap()]);
        assert_eq!(texts(&r.first(1).unwrap()), ["line 0 "]);
        let lines = all_back(&mut r, 100_000);
        assert_eq!(lines.len(), 399_999);
        assert!(texts(&lines).into_iter().eq(text.lines().take(399_999)), "{packing:?}");
        assert!(!r.is_incomplete());
    }
    let xz = dir.path().join("a.xz");
    fs::write(&xz, XZ).unwrap();
    let mut r = Reader::open(&part(&xz, Packing::Xz), false).unwrap();
    assert_eq!(all_back(&mut r, 9)[1].text, "2026-12-28 10:00:01 INFO packed two");
}

#[test]
fn a_damaged_packed_part_gives_what_it_has_and_says_so() {
    let mut e = GzEncoder::new(Vec::new(), Compression::fast());
    e.write_all(numbered(50_000).as_bytes()).unwrap();
    let whole = e.finish().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.gz");
    fs::write(&path, &whole[..whole.len() / 2]).unwrap();
    let mut r = Reader::open(&part(&path, Packing::Gzip), false).unwrap();
    assert!(r.is_incomplete() && !r.back(5).unwrap().lines.is_empty());
    fs::write(&path, "not packed at all").unwrap();
    assert!(Reader::open(&part(&path, Packing::Gzip), false).is_err());
    assert!(Reader::open(&part(&path, Packing::Other), false).is_err());
}

#[test]
fn an_xz_file_asking_for_gigabytes_is_refused() {
    let mut huge = XZ.to_vec();
    huge[16] = 40;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.xz");
    fs::write(&path, huge).unwrap();
    let e = Reader::open(&part(&path, Packing::Xz), false).err().unwrap();
    assert_eq!(e.kind(), ErrorKind::Unsupported);
}

#[test]
fn a_line_still_being_written_is_given_once_and_whole() {
    let log = Log::new("one\ntw");
    let mut r = Reader::open(&log.part(), true).unwrap();
    assert_eq!(texts(&r.back(9).unwrap().lines), ["one"]);
    let mut f = r.follow().unwrap();
    assert!(f.poll().unwrap().lines.is_empty());
    log.add("o\nthree\n");
    assert_eq!(texts(&f.poll().unwrap().lines), ["two", "three"]);
    log.add("prompt: ");
    assert!(f.poll().unwrap().lines.is_empty());
    let later: Vec<Line> = (0..3).flat_map(|_| f.poll().unwrap().lines).collect();
    assert_eq!(
        texts(&later),
        ["prompt: "],
        "a line that never ends is still shown, once"
    );
    let old = SystemTime::now() - Duration::from_secs(60);
    OpenOptions::new()
        .append(true)
        .open(log.path())
        .unwrap()
        .set_modified(old)
        .unwrap();
    let mut r = Reader::open(&log.part(), true).unwrap();
    assert_eq!(texts(&r.back(1).unwrap().lines), ["prompt: "]);
}

#[test]
fn a_renamed_log_is_read_to_its_end_before_the_new_one() {
    let log = Log::new("one\n");
    let mut f = log.follow();
    log.add("two\n");
    let old = log.dir.path().join("app.log.1");
    rename(log.path(), &old).unwrap();
    log.add("four\n");
    assert_eq!(texts(&f.poll().unwrap().lines), ["two"]);
    let mut late = OpenOptions::new().append(true).open(&old).unwrap();
    late.write_all(b"three\n").unwrap();
    let news = f.poll().unwrap();
    assert_eq!(
        texts(&news.lines),
        ["three", "four"],
        "the program had not reopened its log yet"
    );
    assert_eq!((news.restarted, news.from_old), (Some(Restart::Replaced), 1));
    log.add("five\n");
    assert_eq!(texts(&f.poll().unwrap().lines), ["five"]);
}

#[test]
fn a_deleted_log_is_let_go_and_picked_up_when_it_comes_back() {
    let log = Log::new("one\n");
    let mut f = log.follow();
    log.add("two\n");
    fs::remove_file(log.path()).unwrap();
    assert_eq!(texts(&f.poll().unwrap().lines), ["two"]);
    assert!(
        f.file.is_none(),
        "holding it open would keep its space on the disk in use"
    );
    assert!(f.poll().unwrap().lines.is_empty());
    log.add("three\n");
    assert_eq!(texts(&f.poll().unwrap().lines), ["three"]);
}

#[test]
fn a_log_emptied_in_place_is_read_again_from_its_start() {
    let log = Log::new("old one\nold two\n");
    let mut f = log.follow();
    fs::write(log.path(), "new\n").unwrap();
    let news = f.poll().unwrap();
    assert_eq!(
        (texts(&news.lines), news.restarted),
        (vec!["new"], Some(Restart::Truncated))
    );
    fs::write(log.path(), "longer than it was before\nand more\n").unwrap();
    let news = f.poll().unwrap();
    assert_eq!(
        texts(&news.lines),
        ["longer than it was before", "and more"],
        "its size alone looks like growth"
    );
    assert!(f.poll().unwrap().lines.is_empty());
}

#[test]
fn a_burst_is_given_in_bounded_pieces() {
    let log = Log::new("");
    let mut f = log.follow();
    let text = numbered(150_000);
    log.add(&text);
    let mut lines = Vec::new();
    let mut calls = 0;
    loop {
        let news = f.poll().unwrap();
        lines.extend(news.lines);
        calls += 1;
        if !news.more {
            break;
        }
    }
    assert!(calls > 1);
    assert!(texts(&lines).into_iter().eq(text.lines()));
}

#[test]
fn reading_leaves_the_access_time_alone() {
    let log = Log::new("one\n");
    let old = SystemTime::now() - Duration::from_secs(1_000_000);
    let times = fs::FileTimes::new().set_accessed(old).set_modified(old);
    OpenOptions::new()
        .append(true)
        .open(log.path())
        .unwrap()
        .set_times(times)
        .unwrap();
    Reader::open(&log.part(), true).unwrap().back(5).unwrap();
    assert_eq!(fs::metadata(log.path()).unwrap().accessed().unwrap(), old);
}

#[test]
fn a_guarded_part_is_read_only_if_the_open_file_is_the_one_it_names() {
    // between a look at a path and its opening, a link can take its place
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    fs::write(root.join("secret"), "a\n").unwrap();
    fs::write(root.join("app.log"), "b\n").unwrap();
    fs::write(root.join("two.log"), "b\n").unwrap();
    fs::hard_link(root.join("two.log"), root.join("other")).unwrap();
    let mut gz = GzEncoder::new(File::create(root.join("secret.gz")).unwrap(), Compression::fast());
    gz.write_all(b"a\n").unwrap();
    gz.finish().unwrap();
    std::os::unix::fs::symlink(root.join("secret"), root.join("link.log")).unwrap();
    std::os::unix::fs::symlink(root.join("secret.gz"), root.join("link.gz")).unwrap();
    let open = |name: &str, packing, guard| {
        let part = Part {
            guard,
            ..part(&root.join(name), packing)
        };
        Reader::open(&part, true).is_ok()
    };
    use Guard::{Closed, Itself, ItselfAlone};
    assert!(open("app.log", Packing::None, Itself) && open("app.log", Packing::None, ItselfAlone));
    assert!(open("two.log", Packing::None, Itself) && !open("two.log", Packing::None, ItselfAlone));
    assert!(!open("app.log", Packing::None, Closed));
    assert!(open("link.log", Packing::None, Guard::None) && !open("link.log", Packing::None, Itself));
    assert!(open("link.gz", Packing::Gzip, Guard::None) && !open("link.gz", Packing::Gzip, Itself));
}
