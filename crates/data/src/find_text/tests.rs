use std::io::Write as _;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::process::Command;
use std::sync::atomic::AtomicUsize;
use std::time::Duration;

use super::*;

fn put(path: impl AsRef<Path>, content: impl AsRef<[u8]>) {
    fs::create_dir_all(path.as_ref().parent().unwrap()).unwrap();
    fs::write(path, content).unwrap();
}

fn gzip(content: &[u8]) -> Vec<u8> {
    let mut out = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    out.write_all(content).unwrap();
    out.finish().unwrap()
}

fn setup() -> Setup {
    Setup {
        mounts: Table::new(),
        unpacked: UNPACKED,
        reading: Box::new(|_| {}),
    }
}

fn finish(search: &Search) -> (Vec<File>, Summary) {
    let mut files = Vec::new();
    loop {
        match search.events.recv_timeout(Duration::from_secs(20)).unwrap() {
            Event::Found(file) => files.push(file),
            Event::Progress(_) => {}
            Event::Done(summary) => {
                files.sort_by(|a, b| a.path.cmp(&b.path));
                return (files, summary);
            }
        }
    }
}

fn search_with(query: &Query, setup: Setup) -> (Vec<File>, Summary) {
    finish(&start_with(query.clone(), setup).unwrap())
}

fn search(query: &Query) -> (Vec<File>, Summary) {
    search_with(query, setup())
}

fn names(root: &Path, files: &[File]) -> Vec<String> {
    let root = fs::canonicalize(root).unwrap();
    files
        .iter()
        .map(|f| find_files::shown(f.path.strip_prefix(&root).unwrap()))
        .collect()
}

fn marked(shown: &Shown) -> Vec<&str> {
    shown.ranges.iter().map(|r| &shown.text[r.clone()]).collect()
}

#[test]
fn hidden_and_git_ignored_files_are_searched() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir(root.join(".git")).unwrap();
    put(root.join(".gitignore"), "secret.conf\n");
    put(root.join(".ignore"), "secret.conf\n");
    put(root.join("secret.conf"), "Listen 80\n");
    put(root.join(".hidden/a"), "x\nlisten 81\n");
    let (files, summary) = search(&Query::new(root, "LISTEN"));
    assert_eq!(names(root, &files), [".hidden/a", "secret.conf"]);
    assert_eq!(files[0].lines[0].number, 2);
    assert_eq!((summary.looked.matches, summary.matched_files), (2, 2));
    let exact = Query {
        case_sensitive: true,
        ..Query::new(root, "Listen")
    };
    assert_eq!(names(root, &search(&exact).0), ["secret.conf"]);
}

#[test]
fn pipes_links_and_binary_files_do_not_stall_or_show_as_text() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let pipe = CString::new(root.join("pipe").as_os_str().as_bytes()).unwrap();
    assert_eq!(unsafe { libc::mkfifo(pipe.as_ptr(), 0o600) }, 0);
    symlink("pipe", root.join("to-pipe")).unwrap();
    put(root.join("image"), b"\0\x01needle\n");
    put(root.join("text"), "needle\n");
    put(root.join("old.bz2"), "needle\n");
    let (files, summary) = search(&Query::new(root, "needle"));
    assert_eq!(names(root, &files), ["text"]);
    assert_eq!(
        (summary.searched, summary.binary, summary.packed, summary.unreadable),
        (1, 1, 1, 0)
    );
}

#[test]
fn compressed_logs_are_searched_and_unpacking_is_bounded() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    put(root.join("app.log.2.gz"), gzip(b"one\nneedle\n"));
    put(
        root.join("app.log.3.zst"),
        zstd::encode_all(&b"needle\n"[..], 1).unwrap(),
    );
    put(root.join("bad.gz"), "not packed at all");
    let (files, summary) = search(&Query::new(root, "needle"));
    assert_eq!(names(root, &files), ["app.log.2.gz", "app.log.3.zst"]);
    assert_eq!(files[0].lines[0].number, 2);
    assert_eq!(summary.unreadable, 1, "a damaged archive is not an empty one");

    fs::remove_file(root.join("bad.gz")).unwrap();
    let mut bomb = b"needle\n".repeat(10);
    bomb.extend(b"filler\n".repeat(100_000));
    bomb.extend(b"needle\n");
    put(root.join("app.log.2.gz"), gzip(&bomb));
    let small = Setup {
        unpacked: 100_000,
        ..setup()
    };
    let (_, summary) = search_with(&Query::new(root, "needle"), small);
    assert_eq!(summary.looked.matches, 11);
    assert_eq!(summary.cut, 1, "a part that was not read must be said");
}

#[test]
fn an_endless_line_stays_bounded() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    put(root.join("endless"), vec![b'a'; LINE_MEMORY * 3]);
    let mut long = vec![b'b'; 1 << 20];
    long.extend(b"needle");
    long.extend(vec![b'c'; 1 << 20]);
    put(root.join("long"), long);
    let (files, summary) = search(&Query::new(root, "needle"));
    assert_eq!(summary.cut, 1);
    assert_eq!(summary.unreadable, 0);
    assert!(summary.looked.bytes < (LINE_MEMORY * 2) as u64);
    let shown = &files[0].lines[0].shown;
    assert!(shown.text.len() <= SHOWN + 6, "{}", shown.text.len());
    assert_eq!(marked(shown), ["needle"]);
}

#[test]
fn cancel_stops_inside_a_big_file_at_low_priority() {
    let dir = tempfile::tempdir().unwrap();
    put(dir.path().join("big"), b"nothing here\n".repeat(1 << 20));
    let cancel = Arc::new(AtomicBool::new(false));
    let nice = Arc::new(AtomicUsize::new(0));
    let reads = AtomicUsize::new(0);
    let (stop, seen) = (cancel.clone(), nice.clone());
    let setup = Setup {
        reading: Box::new(move |_| {
            if reads.fetch_add(1, Ordering::SeqCst) == 2 {
                seen.store(
                    unsafe { libc::getpriority(libc::PRIO_PROCESS, 0) } as usize,
                    Ordering::SeqCst,
                );
                stop.store(true, Ordering::SeqCst);
            }
        }),
        ..setup()
    };
    let query = Query::new(dir.path(), "needle");
    let matcher = query.matcher().unwrap();
    let (tx, events) = mpsc::sync_channel(16);
    let search = Search {
        events,
        cancel: cancel.clone(),
    };
    thread::spawn(move || run(query, &setup, matcher, &cancel, &tx));
    let (_, summary) = finish(&search);
    assert!(summary.cancelled);
    assert!(summary.looked.bytes < 1 << 20, "read {}", summary.looked.bytes);
    assert_eq!(summary.unreadable, 0);
    assert_eq!(nice.load(Ordering::SeqCst), 10);
}

#[test]
fn dropping_a_search_that_nobody_reads_stops_it() {
    let dir = tempfile::tempdir().unwrap();
    for i in 0..500 {
        put(dir.path().join(format!("f{i}")), "needle\n");
    }
    let reads = Arc::new(AtomicUsize::new(0));
    let count = reads.clone();
    let setup = Setup {
        reading: Box::new(move |_| {
            count.fetch_add(1, Ordering::SeqCst);
        }),
        ..setup()
    };
    let search = start_with(Query::new(dir.path(), "needle"), setup).unwrap();
    thread::sleep(Duration::from_millis(100));
    drop(search);
    thread::sleep(Duration::from_millis(100));
    let after = reads.load(Ordering::SeqCst);
    assert!(after < 500, "{after}");
}

#[test]
fn an_unreadable_file_is_reported() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    put(root.join("locked"), "needle\n");
    put(root.join("open"), "needle\n");
    fs::set_permissions(root.join("locked"), fs::Permissions::from_mode(0o000)).unwrap();
    let (files, summary) = search(&Query::new(root, "needle"));
    assert_eq!(names(root, &files), ["open"]);
    assert_eq!(summary.unreadable, 1, "an incomplete search must not look complete");
    assert_eq!(summary.examples, [fs::canonicalize(root).unwrap().join("locked")]);
}

#[test]
fn the_limits_bound_what_is_given_and_the_rest_is_counted() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    for name in ["a", "b", "c"] {
        put(root.join(name), "needle\n".repeat(20));
    }
    put(root.join("large"), "needle\n".repeat(100));
    let mut query = Query::new(root, "needle");
    query.per_file = 5;
    query.limit = 8;
    query.max_file_size = 200;
    let (files, summary) = search(&query);
    assert_eq!(files.iter().map(|f| f.lines.len()).sum::<usize>(), 8);
    assert!(files.iter().all(|f| f.lines.len() <= 5 && f.matches == 20));
    assert_eq!((summary.looked.matches, summary.matched_files), (60, 3));
    assert_eq!(summary.too_large, 1);
    assert!(summary.limited);
}

#[test]
fn match_ranges_fall_on_the_right_characters() {
    let matcher = Query::new("/", "écho").matcher().unwrap();
    let text = "Ω\t\x1b ÉCHO, écho".as_bytes();
    let all = shown(&matcher, text);
    assert_eq!(all.text, "Ω \u{fffd} ÉCHO, écho");
    assert_eq!(marked(&all), ["ÉCHO", "écho"]);

    let far = format!("{}écho \u{202e}end", "é".repeat(200));
    let cut = shown(&matcher, far.as_bytes());
    assert!(cut.text.starts_with('…') && cut.text.ends_with("écho \u{fffd}end"));
    assert_eq!(marked(&cut), ["écho"]);

    let broken = shown(&matcher, b"\xff\xfe \xc3\xa9cho");
    assert_eq!(marked(&broken), ["écho"]);
}

#[test]
fn a_password_is_masked_and_the_search_still_reads_it() {
    let dir = tempfile::tempdir().unwrap();
    put(dir.path().join("db.conf"), "password=hunter2\nhost=db\n");
    let (files, _) = search(&Query::new(dir.path(), "hunter2"));
    let line = &files[0].lines[0];
    assert_eq!(marked(&line.shown), ["hunter2"]);
    assert!(!line.masked.as_ref().unwrap().text.contains("hunter2"));
    assert_eq!(search(&Query::new(dir.path(), "host")).0[0].lines[0].masked, None);
}

#[test]
fn a_password_in_a_settings_file_is_masked_though_spaces_part_it_from_its_name() {
    let dir = tempfile::tempdir().unwrap();
    put(dir.path().join("app.conf"), "  password = hunter2 # db\n");
    let files = search(&Query::new(dir.path(), "password")).0;
    let line = &files[0].lines[0];
    assert!(line.shown.text.contains("hunter2"));
    assert_eq!(line.masked.as_ref().unwrap().text, "  password = *** # db");
}

#[test]
fn a_bad_pattern_is_refused_at_once_with_a_plain_message() {
    let dir = tempfile::tempdir().unwrap();
    let refused = |text: &str| {
        let query = Query {
            regex: true,
            ..Query::new(dir.path(), text)
        };
        start(query).err().unwrap()
    };
    let broken = refused("(unclosed");
    assert!(broken.contains("unclosed group") && !broken.contains('\n'), "{broken}");
    assert_eq!(refused(r"\w{1000}{1000}"), "The pattern needs too much memory");
    assert!(start(Query::new(dir.path(), "")).is_err());
    assert!(start(Query::new(dir.path(), "(plain")).is_ok());
}

fn found_by_line(root: &Path, line: &str) -> Vec<(Vec<u8>, u64)> {
    let out = Command::new("bash")
        .args(["-c", &format!("{line} --null")])
        .output()
        .unwrap();
    assert!(
        matches!(out.status.code(), Some(0 | 1)),
        "{line}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let mut found = Vec::new();
    let mut rest = &out.stdout[..];
    while let Some(nul) = rest.iter().position(|b| *b == 0) {
        let path = Path::new(OsStr::from_bytes(&rest[..nul]));
        let path = root.join(path.strip_prefix(".").unwrap_or(path));
        let after = &rest[nul + 1..];
        let colon = after.iter().position(|b| *b == b':').unwrap();
        let number = std::str::from_utf8(&after[..colon]).unwrap().parse().unwrap();
        found.push((path.into_os_string().into_vec(), number));
        let end = after.iter().position(|b| *b == b'\n').unwrap();
        rest = &after[end + 1..];
    }
    found.sort();
    found
}

#[test]
fn the_rg_line_returns_the_same_matches() {
    if Command::new("rg").arg("--version").output().is_err() {
        eprintln!("skipped: rg is not installed");
        return;
    }
    let dir = tempfile::Builder::new().prefix("o'dd \n-").tempdir().unwrap();
    let root = fs::canonicalize(dir.path()).unwrap();
    let content = "-n flag\nUpper UPPER\nit's $(touch pwned);`x`\na.c abc\ncaf\u{e9} CAF\u{c9}\nend\r\n";
    for name in [
        "plain.log",
        "Upper.LOG",
        ".hidden.log",
        "{a,b}.log",
        "!bang.log",
        "two\nlines.log",
        "old.bz2",
        "far [1]/unseen.log",
        "sub.log/deep.txt",
    ] {
        put(root.join(name), content);
    }
    put(root.join(".gitignore"), "plain.log\n");
    put(root.join("app.log.1.gz"), gzip(content.as_bytes()));
    put(root.join("bin.log"), b"\0 -n flag abc\n");
    put(root.join("big.log"), content.repeat(100));
    symlink("plain.log", root.join("link.log")).unwrap();
    let point = root
        .join("far [1]")
        .to_str()
        .unwrap()
        .replace(' ', "\\040")
        .replace('\n', "\\012");
    let mountinfo = format!("20 1 8:1 / / rw - ext4 /dev/a rw\n30 20 0:44 / {point} rw - nfs4 s:/ rw\n");
    let table = || {
        let mut table = Table::new();
        table.add(mountinfo.as_bytes(), b"/", 0, &|| false);
        table
    };
    let all = Query {
        max_file_size: 1000,
        ..Query::new(&root, "abc")
    };
    let text = |text: &str| Query {
        text: text.into(),
        ..all.clone()
    };
    let regex = |pattern: &str| Query {
        regex: true,
        ..text(pattern)
    };
    let queries = [
        all.clone(),
        text("-n"),
        text("--files"),
        text("$(touch pwned);`"),
        text("it's"),
        text("a.c"),
        text("CAF\u{c9}"),
        regex("a.c"),
        regex("^upper"),
        regex("end$"),
        Query {
            case_sensitive: true,
            ..text("UPPER")
        },
        Query {
            name: ".log".into(),
            ..all.clone()
        },
        Query {
            name: "*.LOG".into(),
            ..all.clone()
        },
        Query {
            name: "{a,b}".into(),
            ..all.clone()
        },
        Query {
            name: "!bang".into(),
            ..all.clone()
        },
        Query {
            name: "old".into(),
            ..all.clone()
        },
        Query {
            cross: Cross::All,
            ..all.clone()
        },
        Query {
            hidden: false,
            ..all.clone()
        },
        Query {
            hidden: false,
            name: ".log".into(),
            ..all.clone()
        },
    ];
    for query in queries {
        let (files, _) = search_with(
            &query,
            Setup {
                mounts: table(),
                ..setup()
            },
        );
        let mut ours: Vec<_> = files
            .iter()
            .flat_map(|f| {
                f.lines
                    .iter()
                    .map(|l| (f.path.as_os_str().as_bytes().to_vec(), l.number))
            })
            .collect();
        ours.sort();
        let line = query.command_with(&table());
        assert_eq!(ours, found_by_line(&root, &line), "{line}");
        assert!(!line.contains('\n'), "{line}");
    }
    assert!(!root.join("pwned").exists() && !Path::new("pwned").exists());
}
