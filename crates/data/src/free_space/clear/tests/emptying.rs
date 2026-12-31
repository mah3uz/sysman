use std::process::Stdio;

use super::*;

const NOTE: &str = "[Trash Info]\nPath=/where/it/was\nDeletionDate=2026-12-01T10:00:00\n";

/// A folder of `folders` times `files` pictures in the Trash, with its note.
fn photos(f: &Fixture, folders: usize, files: usize) {
    for d in 0..folders {
        for n in 0..files {
            f.write(&format!("{TRASH}/files/photos/{d}/{n}"), 0);
        }
    }
    f.text(&format!("{TRASH}/info/photos.trashinfo"), NOTE);
}

fn names(folder: &Path) -> Vec<String> {
    let entries = fs::read_dir(folder).into_iter().flatten().flatten();
    let mut names: Vec<_> = entries.map(|e| e.file_name().into_string().unwrap()).collect();
    names.sort();
    names
}

fn files_below(folder: &Path) -> usize {
    let entries = fs::read_dir(folder).into_iter().flatten().flatten();
    entries
        .map(|e| match e.file_type() {
            Ok(t) if t.is_dir() => files_below(&e.path()),
            _ => 1,
        })
        .sum()
}

/// What the folder is called now, under its own name or the one sysman gave it.
fn in_trash(files: &Path) -> Option<PathBuf> {
    names(files).first().map(|name| files.join(name))
}

/// Waits for sysman to have removed so many, and tells whether there is something left to act on.
fn wait_for(files: &Path, whole: usize, gone: usize) -> Option<PathBuf> {
    loop {
        let thing = in_trash(files)?;
        let left = files_below(&thing);
        if left == 0 {
            return None;
        }
        if whole - left >= gone {
            return Some(thing);
        }
    }
}

#[test]
fn what_is_restored_at_any_moment_stays() {
    let mut half_way = 0;
    for round in 0..60 {
        let f = fixture();
        photos(&f, 8, 40);
        let bin = item(&f, "trash");
        let (files, home) = (f.path(&format!("{TRASH}/files")), f.path("home/photos"));
        let to = home.clone();
        let restore = thread::spawn(move || {
            let thing = wait_for(&files, 320, round * 5)?;
            let mut note = thing.file_name()?.to_owned();
            note.push(".trashinfo");
            fs::rename(&thing, &to).ok()?;
            let _ = fs::remove_file(files.with_file_name("info").join(note));
            Some(files_below(&to))
        });
        let done = one(&f, &bin);
        let Some(restored) = restore.join().unwrap() else {
            continue;
        };
        half_way += usize::from(done.outcome == Outcome::Partly);
        // one file may be on its way out at the very moment
        assert!(files_below(&home) + 1 >= restored, "{restored} {done:?}");
        if files_below(&home) > 0 {
            let told = ["moved meanwhile", "changed after sysman looked"];
            let whole = files_below(&home) == 320;
            assert!(whole || told.iter().any(|t| done.text.contains(t)), "{done:?}");
        }
        assert_eq!(names(&f.path(&format!("{TRASH}/files"))), [""; 0]);
        assert_eq!(names(&f.path(&format!("{TRASH}/info"))), [""; 0]);
    }
    assert!(half_way > 0, "it was never restored half way");
}

#[test]
fn a_folder_inside_that_is_taken_out_stays_and_the_rest_goes() {
    let mut half_way = 0;
    for _ in 0..20 {
        let f = fixture();
        for n in 0..300 {
            f.write(&format!("{TRASH}/files/photos/a/deep/{n}"), 0);
        }
        let bin = item(&f, "trash");
        let (files, home) = (f.path(&format!("{TRASH}/files")), f.path("home/deep"));
        let to = home.clone();
        let take = thread::spawn(move || {
            let thing = wait_for(&files, 300, 20)?;
            fs::rename(thing.join("a/deep"), &to).ok()?;
            Some(files_below(&to))
        });
        one(&f, &bin);
        if let Some(taken) = take.join().unwrap() {
            half_way += usize::from(taken > 1);
            assert!(files_below(&home) + 1 >= taken, "{taken}");
        }
    }
    assert!(half_way > 0, "it was never taken out half way");
}

#[test]
fn a_trash_moved_away_as_a_whole_is_not_emptied_there() {
    let mut half_way = 0;
    for _ in 0..20 {
        let f = fixture();
        photos(&f, 3, 100);
        let bin = item(&f, "trash");
        let (files, home) = (f.path(&format!("{TRASH}/files")), f.path("home/rescued"));
        let to = home.clone();
        let take = thread::spawn(move || {
            wait_for(&files, 300, 20)?;
            fs::rename(&files, &to).ok()?;
            Some(files_below(&to))
        });
        one(&f, &bin);
        if let Some(taken) = take.join().unwrap() {
            half_way += usize::from(taken > 1);
            assert!(files_below(&home) + 1 >= taken, "{taken}");
        }
    }
    assert!(half_way > 0, "it was never moved half way");
}

#[test]
fn a_thing_of_the_same_name_thrown_away_meanwhile_keeps_its_note() {
    let mut meanwhile = 0;
    for _ in 0..20 {
        let f = fixture();
        photos(&f, 3, 100);
        let bin = item(&f, "trash");
        let trash = f.path(TRASH);
        let at = trash.clone();
        let throw = thread::spawn(move || {
            let note = at.join("info/photos.trashinfo");
            let began = Instant::now();
            while note.exists() {
                assert!(began.elapsed() < Duration::from_secs(10), "its name is never free");
            }
            let during = !names(&at.join("files")).is_empty();
            fs::write(note, "another").unwrap();
            fs::write(at.join("files/photos"), "another").unwrap();
            during
        });
        let done = one(&f, &bin);
        meanwhile += usize::from(throw.join().unwrap());
        assert_eq!(done.outcome, Outcome::Cleared, "{done:?}");
        for kept in ["info/photos.trashinfo", "files/photos"] {
            assert_eq!(fs::read_to_string(trash.join(kept)).unwrap(), "another");
        }
    }
    assert!(meanwhile > 0, "it was never thrown away meanwhile");
}

#[test]
fn stopped_or_refused_half_way_the_rest_has_its_name_and_note_again() {
    let f = fixture();
    photos(&f, 2, 3);
    let closed = f.path(&format!("{TRASH}/files/photos/1"));
    let bin = item(&f, "trash");
    fs::set_permissions(&closed, fs::Permissions::from_mode(0o000)).unwrap();
    let done = one(&f, &bin);
    fs::set_permissions(&closed, fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(done.outcome, Outcome::Partly, "{done:?}");
    assert_eq!(files_below(&closed), 3);
    let note = f.path(&format!("{TRASH}/info/photos.trashinfo"));
    assert_eq!(fs::read_to_string(&note).unwrap(), NOTE);
    assert_eq!(names(&f.path(&format!("{TRASH}/info"))), ["photos.trashinfo"]);

    let mut half_way = 0;
    for _ in 0..20 {
        let f = fixture();
        photos(&f, 3, 100);
        let bin = f.path(TRASH);
        let cancel = AtomicBool::new(false);
        let emptied = thread::scope(|s| {
            s.spawn(|| {
                wait_for(&bin.join("files"), 300, 20);
                cancel.store(true, Ordering::Relaxed);
            });
            let stop = Stop {
                cancel: &cancel,
                until: Instant::now() + STEP_LIMIT,
            };
            let me = unsafe { libc::getuid() };
            hold::empty(&hold::hold(&bin, me).unwrap(), &seen(&bin), me, &stop).unwrap()
        });
        if !emptied.left.is_empty() {
            half_way += 1;
            assert_eq!(names(&bin.join("files")), ["photos"]);
            assert_eq!(fs::read_to_string(bin.join("info/photos.trashinfo")).unwrap(), NOTE);
        }
    }
    assert!(half_way > 0, "it was never stopped half way");
}

#[test]
fn when_the_time_is_over_the_trash_is_not_called_empty() {
    let f = fixture();
    throw_away(&f, "old", MB);
    let bin = item(&f, "trash");
    let plan = Plan::of([&bin]);
    let (step, env, path) = (&plan.steps()[0], f.env(&[]), f.path(TRASH));
    let cancel = AtomicBool::new(false);
    let stop = |until| Stop { cancel: &cancel, until };
    let ready = step.check(&env, &path, &step.seen[0], &stop(Instant::now() + STEP_LIMIT));
    let did = step.empty(&env, &path, &step.seen[0], ready.unwrap(), &stop(Instant::now()));
    let done = did.done(step, None);
    left(&done, "took too long");
    assert_eq!(names(&path.join("files")), ["old"]);
}

#[test]
fn what_came_in_the_very_moment_after_the_look_counts_as_new() {
    // file times lag behind the usual clock, and what looks older than the look is deleted for good
    let f = fixture();
    for i in 0..200 {
        let looked = hold::file_clock();
        let made = fs::File::open(f.write(&format!("home/new/{i}"), 1)).unwrap();
        assert!(hold::changed_since(&rustix::fs::fstat(&made).unwrap(), looked), "{i}");
    }
}

#[test]
fn what_was_put_in_after_the_look_stays_and_is_told() {
    let f = fixture();
    throw_away(&f, "old", MB);
    let bin = item(&f, "trash");
    assert!(
        Plan::of([&bin]).steps()[0]
            .text()
            .contains("What was in this Trash when sysman looked goes")
    );
    throw_away(&f, "later", 10);
    let done = one(&f, &bin);
    assert_eq!(done.outcome, Outcome::Cleared);
    assert!(
        done.text.ends_with("What you threw away since is still there."),
        "{done:?}"
    );
    assert_eq!(names(&f.path(&format!("{TRASH}/files"))), ["later"]);

    let f = fixture();
    f.write("home/work/thesis", 10);
    for name in ["direct", "nested/inner", "moved/inner"] {
        f.write(&format!("{TRASH}/files/{name}/old"), 10);
    }
    let bin = item(&f, "trash");
    f.write(&format!("{TRASH}/files/direct/later"), 10);
    f.write(&format!("{TRASH}/files/nested/inner/later"), 10);
    // its files are old, only the folder itself came since
    fs::rename(f.path("home/work"), f.path(&format!("{TRASH}/files/moved/inner/work"))).unwrap();
    let done = one(&f, &bin);
    assert!(done.text.contains("changed after sysman looked"), "{done:?}");
    for kept in ["direct/later", "nested/inner/later", "moved/inner/work/thesis"] {
        assert!(f.path(&format!("{TRASH}/files/{kept}")).exists(), "{kept}");
    }
}

#[test]
fn a_file_with_several_names_in_the_trash_goes_with_all_of_them() {
    let f = fixture();
    let first = f.write(&format!("{TRASH}/files/a/1"), 10);
    fs::hard_link(&first, f.path(&format!("{TRASH}/files/a/2"))).unwrap();
    fs::hard_link(&first, f.path(&format!("{TRASH}/files/b"))).unwrap();
    let done = one(&f, &item(&f, "trash"));
    assert_eq!((done.outcome, done.left.len()), (Outcome::Cleared, 0), "{done:?}");
    assert!(names(&f.path(&format!("{TRASH}/files"))).is_empty());
}

#[test]
fn without_a_way_to_never_replace_a_taken_name_is_still_not_used() {
    let f = fixture();
    f.write("home/dir/a", 1);
    f.write("home/dir/b", 2);
    let dir: OwnedFd = fs::File::open(f.path("home/dir")).unwrap().into();
    let rename = |from: &str, to: &str| hold::rename_if_free(&dir, from.as_ref(), to.as_ref());
    assert!(rename("a", "b").is_err());
    assert_eq!(fs::read(f.path("home/dir/b")).unwrap().len(), 2);
    rename("a", "c").unwrap();
    assert_eq!(names(&f.path("home/dir")), ["b", "c"]);
}

fn traced(request: libc::c_uint, tid: i32, at: usize, data: *mut libc::c_void) -> i64 {
    unsafe { libc::ptrace(request as _, tid, at, data) as i64 }
}

fn wait_thread() -> Option<(i32, i32)> {
    let mut status = 0;
    let tid = unsafe { libc::waitpid(-1, &mut status, libc::__WALL | libc::__WNOTHREAD) };
    (tid > 0 && libc::WIFSTOPPED(status)).then_some((tid, status))
}

/// Ends the program right after the `nth` call that changes a disk; `false` when it made fewer.
fn killed_after(nth: usize, trash: &Path) -> bool {
    const CHANGES: [i64; 4] = [
        libc::SYS_linkat,
        libc::SYS_renameat2,
        libc::SYS_unlinkat,
        libc::SYS_fchmod,
    ];
    let test = "free_space::clear::tests::emptying::a_kill_at_any_step_hides_nothing";
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", test])
        .env("SYSMAN_TEST_EMPTY", trash)
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let (tid, _) = wait_thread().expect("the program can be followed");
    let options = libc::PTRACE_O_TRACESYSGOOD | libc::PTRACE_O_EXITKILL;
    traced(libc::PTRACE_SETOPTIONS, tid, 0, options as usize as *mut _);
    let (mut seen, mut changing) = (0, false);
    let killed = loop {
        traced(libc::PTRACE_SYSCALL, tid, 0, std::ptr::null_mut());
        if wait_thread().is_none() {
            break false;
        }
        let mut info: libc::ptrace_syscall_info = unsafe { std::mem::zeroed() };
        let size = size_of_val(&info);
        traced(libc::PTRACE_GET_SYSCALL_INFO, tid, size, (&raw mut info).cast());
        if info.op == libc::PTRACE_SYSCALL_INFO_ENTRY {
            changing = CHANGES.contains(&(unsafe { info.u.entry.nr } as i64));
        } else if info.op == libc::PTRACE_SYSCALL_INFO_EXIT && std::mem::take(&mut changing) {
            seen += 1;
            if seen == nth {
                break true;
            }
        }
    };
    if killed {
        child.kill().unwrap();
        while wait_thread().is_some() {}
    }
    let _ = child.wait();
    killed
}

#[test]
fn a_kill_at_any_step_hides_nothing() {
    if let Some(trash) = std::env::var_os("SYSMAN_TEST_EMPTY").map(PathBuf::from) {
        let me = unsafe { libc::getuid() };
        let (held, listed) = (hold::hold(&trash, me).unwrap(), seen(&trash));
        let stop = Stop {
            cancel: &AtomicBool::new(false),
            until: Instant::now() + STEP_LIMIT,
        };
        traced(libc::PTRACE_TRACEME, 0, 0, std::ptr::null_mut());
        unsafe { libc::raise(libc::SIGSTOP) };
        let _ = hold::empty(&held, &listed, me, &stop);
        unsafe { libc::_exit(0) };
    }
    let mut steps = 0;
    loop {
        let f = fixture();
        assert_own(&f);
        photos(&f, 1, 2);
        f.write(&format!("{TRASH}/files/stays/a"), 0);
        f.write(&format!("{TRASH}/files/stays/closed/b"), 0);
        f.text(&format!("{TRASH}/info/stays.trashinfo"), NOTE);
        let closed = |mode| {
            for thing in fs::read_dir(f.path(&format!("{TRASH}/files"))).unwrap().flatten() {
                let folder = thing.path().join("closed");
                if folder.exists() {
                    fs::set_permissions(folder, fs::Permissions::from_mode(mode)).unwrap();
                }
            }
        };
        closed(0o000);
        let trash = f.path(TRASH);
        let killed = killed_after(steps + 1, &trash);
        closed(0o700);
        let things = names(&trash.join("files"));
        assert!(!things.is_empty());
        for thing in &things {
            // file managers don't show the first, and only list what has the second
            assert!(!thing.starts_with('.'), "{things:?} after {steps}");
            let note = fs::read_to_string(trash.join(format!("info/{thing}.trashinfo")));
            assert_eq!(note.unwrap(), NOTE, "{thing} after {steps}");
        }
        let again = item(&f, "trash");
        assert_eq!(again.seen[0].inside.len(), things.len());
        assert_eq!(one(&f, &again).outcome, Outcome::Cleared);
        assert_eq!(names(&trash.join("files")), [""; 0]);
        if !killed {
            break;
        }
        steps += 1;
    }
    assert!(steps >= 15, "only {steps} steps were seen");
}

#[test]
fn what_is_exchanged_with_it_all_the_time_is_never_removed() {
    for _ in 0..60 {
        let f = fixture();
        for n in 0..40 {
            f.write(&format!("home/Documents/{n}"), 1);
            f.write(&format!("{TRASH}/files/old/{n}.old"), 1);
        }
        let bin = item(&f, "trash");
        let (docs, old) = (f.path("home/Documents"), f.path(&format!("{TRASH}/files/old")));
        let over = AtomicBool::new(false);
        thread::scope(|s| {
            s.spawn(|| {
                while !over.load(Ordering::Relaxed) {
                    let _ = rustix::fs::renameat_with(
                        rustix::fs::CWD,
                        &docs,
                        rustix::fs::CWD,
                        &old,
                        rustix::fs::RenameFlags::EXCHANGE,
                    );
                }
            });
            one(&f, &bin);
            over.store(true, Ordering::Relaxed);
        });
        let holds = |folder: &Path| (0..40).all(|n| folder.join(n.to_string()).exists());
        let mut places = vec![f.path("home/Documents")];
        places.extend(in_trash(&f.path(&format!("{TRASH}/files"))));
        assert!(places.iter().any(|p| holds(p)), "Documents are gone");
    }
}

#[test]
fn another_thing_that_has_the_name_by_then_is_not_removed() {
    let f = fixture();
    photos(&f, 1, 2);
    a_step_later();
    let trash = f.path(TRASH);
    let [files, above]: [OwnedFd; 2] = [trash.join("files"), trash.clone()].map(|p| fs::File::open(p).unwrap().into());
    let stat = rustix::fs::fstat(&files).unwrap();
    let up = hold::Level::of(&above, "files".as_ref(), &stat, None);
    let cancel = AtomicBool::new(false);
    let stop = Stop {
        cancel: &cancel,
        until: Instant::now() + STEP_LIMIT,
    };
    let mut remover = hold::Remover {
        uid: unsafe { libc::getuid() },
        dev: stat.st_dev,
        since: hold::file_clock(),
        stop: &stop,
        gone: 0,
        linked: Default::default(),
    };
    let number = fs::metadata(trash.join("files/photos")).unwrap().ino();
    let mut remove = |number| remover.remove(&files, "photos".as_ref(), Some(number), Some(&up), 0);
    assert!(remove(number + 1).unwrap_err().contains("moved meanwhile"));
    assert_eq!(files_below(&trash.join("files/photos")), 2);
    remove(number).unwrap();
    assert!(!trash.join("files/photos").exists());
}

#[test]
fn the_question_names_all_that_goes_and_nothing_that_came_after_it() {
    let f = fixture();
    throw_away(&f, "no origin", 10);
    f.write(&format!("{TRASH}/files/notes.2.txt"), 10);
    let note = "[Trash Info]\nPath=/home/sam/My%20notes%2Fk%C3%BCche.txt\nDeletionDate=2026-12-01T10:00:00\n";
    f.text(&format!("{TRASH}/info/notes.2.txt.trashinfo"), note);
    f.write(&format!("{TRASH}/files/no note"), 10);
    let plan = Plan::of([&item(&f, "trash")]);
    assert_eq!(plan.your_decision(), None);
    let question = plan.for_good().expect("emptying is for good");
    let thrown = question.asks()[0].thrown.clone().unwrap();
    let mut told: Vec<_> = thrown
        .iter()
        .map(|t| (t.name.to_str().unwrap(), t.from.as_deref().and_then(Path::to_str)))
        .collect();
    told.sort();
    assert_eq!(
        told,
        [
            ("no note", None),
            ("no origin", None),
            ("notes.2.txt", Some("/home/sam/My notes/küche.txt")),
        ]
    );
    assert!(!question.text().contains("can't take"), "{}", question.text());

    throw_away(&f, "after the question", 10);
    let done = run(&f, plan).0.remove(0);
    assert_eq!(done.outcome, Outcome::Cleared);
    assert_eq!(names(&f.path(&format!("{TRASH}/files"))), ["after the question"]);
}

#[test]
fn notes_of_the_trash_of_another_disk_count_from_its_top() {
    let f = fixture();
    let trash = f.path("mnt/.Trash-1000");
    f.write("mnt/.Trash-1000/files/film.mkv", 10);
    f.text(
        "mnt/.Trash-1000/info/film.mkv.trashinfo",
        "[Trash Info]\nPath=films/film.mkv\n",
    );
    let thrown = hold::listed(&trash, Some(&f.path("mnt")));
    assert_eq!(thrown[0].from, Some(f.path("mnt/films/film.mkv")));
}
