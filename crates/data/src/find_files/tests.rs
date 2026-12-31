use std::fs::File;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::process::Command;
use std::sync::atomic::AtomicUsize;

use super::*;

fn put(path: impl AsRef<Path>, len: usize) {
    fs::create_dir_all(path.as_ref().parent().unwrap()).unwrap();
    fs::write(path, vec![7u8; len]).unwrap();
}

fn touch(path: &Path, secs: u64) {
    let file = File::options().write(true).open(path).unwrap();
    file.set_modified(UNIX_EPOCH + Duration::from_secs(secs)).unwrap();
}

fn table(mountinfo: &str) -> Table {
    let mut table = Table::new();
    table.add(mountinfo.as_bytes(), b"/", 0, &|| false);
    table
}

fn setup(mounts: Table) -> Setup {
    Setup {
        mounts,
        seen: Box::new(|_| {}),
    }
}

fn finish(search: &Search) -> (Vec<Arc<Hit>>, Summary) {
    loop {
        match search.events.recv_timeout(Duration::from_secs(20)).unwrap() {
            Event::Update { .. } => {}
            Event::Done { results, summary } => return (results, summary),
        }
    }
}

fn search(query: &Query) -> (Vec<Arc<Hit>>, Summary) {
    finish(&start_with(query.clone(), setup(Table::new())))
}

fn names(root: &Path, hits: &[Arc<Hit>]) -> Vec<String> {
    let root = fs::canonicalize(root).unwrap();
    let mut out: Vec<_> = hits
        .iter()
        .map(|h| shown(h.path.strip_prefix(&root).unwrap()))
        .collect();
    out.sort();
    out
}

#[test]
fn hidden_and_git_ignored_files_are_found() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir(root.join(".git")).unwrap();
    fs::write(root.join(".gitignore"), "secret.log\n").unwrap();
    fs::write(root.join(".ignore"), "secret.log\n").unwrap();
    put(root.join("secret.log"), 1);
    put(root.join(".hidden/secret.log"), 1);
    let mut query = Query::new(root);
    query.name = "SECRET".into();
    let (hits, _) = search(&query);
    assert_eq!(names(root, &hits), [".hidden/secret.log", "secret.log"]);
    query.hidden = false;
    assert_eq!(
        names(root, &search(&query).0),
        ["secret.log"],
        "nor what is below a hidden folder"
    );
}

#[test]
fn a_link_loop_ends() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir(root.join("a")).unwrap();
    symlink(root, root.join("a/back")).unwrap();
    let (hits, summary) = search(&Query::new(root));
    assert_eq!(names(root, &hits), ["a", "a/back"]);
    assert_eq!(summary.unreadable, 0);
}

#[test]
fn a_folder_without_permission_is_reported() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    put(root.join("locked/inside"), 1);
    put(root.join("open"), 1);
    fs::set_permissions(root.join("locked"), fs::Permissions::from_mode(0o000)).unwrap();
    let (hits, summary) = search(&Query::new(root));
    fs::set_permissions(root.join("locked"), fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(names(root, &hits), ["locked", "open"]);
    assert_eq!(summary.unreadable, 1, "an incomplete search must not look complete");
    assert_eq!(summary.examples, [fs::canonicalize(root).unwrap().join("locked")]);
}

#[test]
fn a_start_folder_that_is_missing_is_an_error_and_not_an_empty_answer() {
    let dir = tempfile::tempdir().unwrap();
    let (_, summary) = search(&Query::new(dir.path().join("gone")));
    assert!(summary.error.is_some());
}

fn many(root: &Path) {
    for folder in 0..40 {
        for file in 0..50 {
            put(root.join(format!("d{folder}/f{file}")), 0);
        }
    }
}

#[test]
fn cancel_stops_the_walk_which_runs_at_low_priority() {
    let dir = tempfile::tempdir().unwrap();
    many(dir.path());
    let entries = AtomicUsize::new(0);
    let nice = Arc::new(Mutex::new(0));
    let (seen, cancel) = (nice.clone(), Arc::new(AtomicBool::new(false)));
    let stop = cancel.clone();
    let setup = Setup {
        mounts: Table::new(),
        seen: Box::new(move |_| {
            if entries.fetch_add(1, Ordering::SeqCst) == 10 {
                *seen.lock().unwrap() = unsafe { libc::getpriority(libc::PRIO_PROCESS, 0) };
                stop.store(true, Ordering::SeqCst);
            }
        }),
    };
    let (tx, events) = mpsc::sync_channel(1);
    let query = Query::new(dir.path());
    let search = Search {
        events,
        cancel: cancel.clone(),
    };
    thread::spawn(move || run(query, setup, &cancel, &tx));
    let (_, summary) = finish(&search);
    assert!(summary.cancelled);
    let looked = summary.looked.files + summary.looked.folders;
    assert!(looked < 100, "went on to {looked} of 2040 entries");
    assert_eq!(*nice.lock().unwrap(), 10, "a search must give way to other work");
}

#[test]
fn dropping_a_search_stops_it() {
    let dir = tempfile::tempdir().unwrap();
    many(dir.path());
    let entries = Arc::new(AtomicUsize::new(0));
    let count = entries.clone();
    let setup = Setup {
        mounts: Table::new(),
        seen: Box::new(move |_| {
            count.fetch_add(1, Ordering::SeqCst);
            thread::sleep(Duration::from_millis(2));
        }),
    };
    let search = start_with(Query::new(dir.path()), setup);
    thread::sleep(Duration::from_millis(50));
    drop(search);
    thread::sleep(Duration::from_millis(100));
    let after = entries.load(Ordering::SeqCst);
    thread::sleep(Duration::from_millis(100));
    assert_eq!(entries.load(Ordering::SeqCst), after);
    assert!(after < 2000);
}

#[test]
fn the_limit_keeps_the_best_and_not_the_first_and_counts_the_rest() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    for i in 0..30 {
        let path = root.join(format!("f{i:02}"));
        put(&path, (i * 37) % 30 + 1);
        touch(&path, 1_000_000 + ((i * 11) % 30) as u64);
    }
    let mut query = Query::new(root);
    query.limit = 3;
    let kept = |order| {
        let (hits, summary) = search(&Query { order, ..query.clone() });
        assert_eq!(summary.looked.found, 30);
        assert!(summary.limited);
        hits
    };
    let sizes: Vec<_> = kept(Order::Largest).iter().map(|h| h.size).collect();
    assert_eq!(sizes, [30, 29, 28]);
    let times: Vec<_> = kept(Order::Newest)
        .iter()
        .map(|h| h.modified.duration_since(UNIX_EPOCH).unwrap().as_secs())
        .collect();
    assert_eq!(times, [1_000_029, 1_000_028, 1_000_027]);
    let first: Vec<_> = kept(Order::Name).iter().map(|h| h.name()).collect();
    assert_eq!(first, ["f00", "f01", "f02"]);
}

fn odd(root: &Path) {
    let names: [&[u8]; 12] = [
        b"plain.log",
        b"Upper.LOG",
        b"it's \"quoted\".log",
        b"two\nlines.log",
        b"-leading-dash.log",
        b"$(touch pwned);`x`.log",
        b"star*[1]?.log",
        b"back\\slash.log",
        "caf\u{e9}.log".as_bytes(),
        b"latin\xff.log",
        b".hidden.log",
        b"other.txt",
    ];
    for (i, name) in names.iter().enumerate() {
        let path = root.join(OsStr::from_bytes(name));
        put(&path, i * 10);
        touch(&path, 1_000_000 + i as u64);
    }
    put(root.join("sub.log/deep.log"), 500);
    put(root.join("far [1]/unseen.log"), 5);
    symlink("plain.log", root.join("link.log")).unwrap();
}

fn found_by_line(line: &str) -> Vec<Vec<u8>> {
    let line = format!("{}-print0", line.strip_suffix("-print").unwrap());
    let out = Command::new("bash").args(["-c", &line]).output().unwrap();
    assert!(
        out.status.success(),
        "{line}: {}",
        shown(OsString::from_vec(out.stderr))
    );
    let mut paths: Vec<_> = out
        .stdout
        .split(|b| *b == 0)
        .filter(|p| !p.is_empty())
        .map(<[u8]>::to_vec)
        .collect();
    paths.sort();
    paths
}

#[test]
fn the_find_line_returns_the_same_files_odd_names_included() {
    let dir = tempfile::Builder::new().prefix("o'dd \n-").tempdir().unwrap();
    let root = fs::canonicalize(dir.path()).unwrap();
    odd(&root);
    let at = |secs| Some(UNIX_EPOCH + Duration::from_secs(secs));
    let point = root
        .join("far [1]")
        .to_str()
        .unwrap()
        .replace(' ', "\\040")
        .replace('\n', "\\012");
    let mountinfo = format!("20 1 8:1 / / rw - ext4 /dev/a rw\n30 20 0:44 / {point} rw - nfs4 s:/ rw\n");
    let all = Query::new(&root);
    let named = |name: &str| Query {
        name: name.into(),
        ..all.clone()
    };
    let queries = [
        all.clone(),
        named(".log"),
        named("*.log"),
        named("caf?.log"),
        named("latin"),
        named("it's \"q"),
        named("two\nlines"),
        named("-leading"),
        named("$(touch pwned);`"),
        named("\\slash"),
        named("[us]*"),
        named("CAF\u{c9}"),
        Query {
            min_size: Some(30),
            max_size: Some(90),
            kind: Some(EntryKind::File),
            ..all.clone()
        },
        Query {
            changed_after: at(1_000_002),
            changed_before: at(1_000_005),
            owner: Some(unsafe { libc::getuid() }),
            ..all.clone()
        },
        Query {
            kind: Some(EntryKind::Link),
            ..all.clone()
        },
        Query {
            hidden: false,
            ..named(".log")
        },
        Query {
            kind: Some(EntryKind::Folder),
            owner: Some(unsafe { libc::getuid() } + 1),
            ..all.clone()
        },
    ];
    for query in queries {
        let (hits, _) = finish(&start_with(query.clone(), setup(table(&mountinfo))));
        let mut walked: Vec<_> = hits.iter().map(|h| h.path.as_os_str().as_bytes().to_vec()).collect();
        walked.sort();
        let line = query.command_with(&table(&mountinfo));
        assert_eq!(walked, found_by_line(&line), "{line}");
        assert!(!line.contains('\n'), "{line}");
        if query.name == ".log" && query.hidden {
            assert_eq!(walked.len(), 14, "nothing from the share, everything else");
        }
    }
    assert!(!root.join("pwned").exists() && !Path::new("pwned").exists());
}

#[test]
fn shares_and_kernel_folders_are_left_out_until_asked_and_named() {
    let info = "20 1 8:1 / / rw - ext4 /dev/a rw\n\
        21 20 0:5 / /proc rw - proc proc rw\n\
        22 21 0:6 / /proc/sys/fs/binfmt_misc rw - binfmt_misc b rw\n\
        23 20 8:2 / /home rw - ext4 /dev/b rw\n\
        24 23 0:44 / /home/nas rw - nfs4 s:/ rw\n\
        25 20 8:3 / /win rw - fuseblk /dev/c rw\n";
    let left = |cross| -> Vec<(String, Why)> {
        skipped(Path::new("/"), cross, &table(info))
            .into_iter()
            .map(|s| (shown(s.path), s.why))
            .collect()
    };
    let at = |path: &str, why| (path.to_string(), why);
    assert_eq!(
        left(Cross::None),
        [
            at("/home", Why::OtherDisk),
            at("/proc", Why::System),
            at("/win", Why::OtherDisk)
        ]
    );
    assert_eq!(
        left(Cross::Disks),
        [at("/home/nas", Why::Network), at("/proc", Why::System)]
    );
    assert_eq!(left(Cross::All), []);
}

#[test]
fn a_name_shown_on_screen_has_no_control_characters() {
    assert_eq!(shown(OsStr::from_bytes(b"a\x1b[2J\nb\xff")), "a[2Jb\u{fffd}");
    assert_eq!(
        shown("invoice\u{202e}fdp.exe"),
        "invoice\u{fffd}fdp.exe",
        "it must not read as a .pdf"
    );
}
