use super::super::super::Level;
use super::*;

/// The item as it is when the Trash can't take it.
fn for_good(item: &Item) -> Item {
    let mut item = item.clone();
    item.removal = Removal::Delete {
        why: "The Trash is on another disk.".into(),
    };
    item
}

#[test]
fn a_move_that_fails_deletes_nothing_and_is_asked_about_anew() {
    let f = fixture();
    let editor = editor(&f);
    let info = f.path(&format!("{TRASH}/info"));
    fs::create_dir_all(&info).unwrap();
    fs::set_permissions(&info, fs::Permissions::from_mode(0o555)).unwrap();
    let done = one(&f, &editor);
    left(&done, "no permission");
    let blob = f.path("home/.cache/editor/deep/blob");
    assert!(blob.exists());

    let again = done.for_good.unwrap();
    let handling = again.handling();
    assert_eq!((handling.way, handling.undo), (Way::ForGood, false));
    let text = "The Trash can't take this. It is deleted for good and can't be put back. You have no permission";
    assert!(handling.text.starts_with(text), "{}", handling.text);
    let plan = Plan::of([&*again]);
    assert_eq!((plan.steps()[0].promise(), plan.in_trash()), ("Can't be undone.", 0));
    assert_eq!(plan.for_good().unwrap().bytes(), again.bytes.unwrap());
    assert!(again.bytes.unwrap() >= 30 * MB as u64);
    let done = run(&f, plan).0.remove(0);
    assert_eq!((done.outcome, done.for_good), (Outcome::Cleared, None));
    assert!(!f.path("home/.cache/editor").exists());
    assert_eq!(count(&f.path(&format!("{TRASH}/files"))), 0);
    fs::set_permissions(&info, fs::Permissions::from_mode(0o755)).unwrap();
}

#[test]
fn for_other_reasons_deleting_is_not_offered() {
    let f = fixture();
    let editor = editor(&f);
    fs::rename(f.path("home/.cache/editor"), f.path("home/moved")).unwrap();
    f.write("home/.cache/editor/work", 10);
    assert_eq!(one(&f, &editor).for_good, None);
}

#[test]
fn deleting_follows_no_link_and_keeps_what_came_since() {
    let f = fixture();
    let thesis = f.write("home/Documents/thesis", 100);
    f.write("home/.cache/editor/deep/blob", 30 * MB);
    symlink(f.path("home/Documents"), f.path("home/.cache/editor/link")).unwrap();
    symlink(&thesis, f.path("home/.cache/editor/deep/link")).unwrap();
    let editor = for_good(&item(&f, "cache:editor"));
    f.write("home/.cache/editor/new/since", 10);
    let done = one(&f, &editor);
    assert_eq!(done.outcome, Outcome::Partly, "{done:?}");
    assert!(
        done.text
            .starts_with("Files and folders gone for good: 4. The rest was left: It changed"),
        "{done:?}"
    );
    assert!(f.path("home/.cache/editor/new/since").exists());
    assert!(!f.path("home/.cache/editor/deep").exists());
    assert_eq!(fs::metadata(&thesis).unwrap().len(), 100);

    // another folder at the same place, and a link to one
    let editor = for_good(&item(&f, "cache:/small"));
    fs::rename(f.path("home/.cache/editor"), f.path("home/moved")).unwrap();
    f.write("home/.cache/editor/work", 10);
    left(&one(&f, &editor), "Another folder has taken its place");
    fs::remove_dir_all(f.path("home/.cache/editor")).unwrap();
    symlink(f.path("home/moved"), f.path("home/.cache/editor")).unwrap();
    left(&one(&f, &editor), "a link or a file in its place");
    assert!(f.path("home/moved/new/since").exists());
}

#[test]
fn a_disk_inside_is_never_deleted() {
    if !in_own_namespace("deleting::a_disk_inside_is_never_deleted") {
        return;
    }
    let f = fixture();
    let thesis = f.write("home/Documents/thesis", 100);
    f.write("home/.cache/editor/share/x", 10);
    let editor = for_good(&editor(&f));
    let inside = f.path("home/.cache/editor/share");
    mount_bind(f.path("home/Documents"), &inside).unwrap();
    left(&one(&f, &editor), "another part of this one");
    // attached after everything was looked at
    let me = unsafe { libc::getuid() };
    let held = hold::hold(&f.path("home/.cache/editor"), me).unwrap();
    let stop = Stop {
        cancel: &AtomicBool::new(false),
        until: Instant::now() + STEP_LIMIT,
    };
    let (gone, done) = hold::delete(&held, SystemTime::now(), me, &stop);
    assert!(gone > 0 && done.is_err());
    assert!(thesis.exists());
}

#[test]
fn deleting_stops_between_two_files_and_says_what_is_gone() {
    let mut half_way = 0;
    for _ in 0..20 {
        let f = fixture();
        for n in 0..1500 {
            f.write(&format!("home/.cache/editor/{n}"), 0);
        }
        f.write("home/.cache/editor/history", 1);
        let editor = for_good(&item(&f, "cache:editor"));
        let plan = Plan::of([&editor]);
        let folder = f.path("home/.cache/editor");
        let yes = agreed(&plan);
        let f = Arc::new(f);
        let own = f.clone();
        let clearing = start_with(plan, yes, move |_| own.env(&[])).unwrap();
        while count(&folder) > 1400 {
            thread::yield_now();
        }
        clearing.stop_now();
        let done = loop {
            if let Progress::Done(_, done) = clearing.events.recv_timeout(Duration::from_secs(10)).unwrap() {
                break done;
            }
        };
        let still = count(&folder);
        if still > 0 {
            half_way += 1;
            assert_eq!(done.outcome, Outcome::Partly, "{done:?}");
            let text = format!(
                "Files and folders gone for good: {}. The rest was left: You stopped it",
                1501 - still
            );
            assert!(done.text.starts_with(&text), "{still} {done:?}");
        }
    }
    assert!(half_way > 0, "it was never stopped half way");
}

#[test]
fn what_is_moved_away_while_it_is_deleted_stays() {
    let mut half_way = 0;
    for _ in 0..20 {
        let f = fixture();
        for n in 0..1000 {
            f.write(&format!("home/.cache/editor/in/{n}"), 0);
        }
        f.write("home/.cache/editor/history", 1);
        let editor = for_good(&item(&f, "cache:editor"));
        let (from, to) = (f.path("home/.cache/editor/in"), f.path("home/rescued"));
        let home = to.clone();
        let rescue = thread::spawn(move || {
            while count(&from) > 900 {
                thread::yield_now();
            }
            fs::rename(&from, &to).ok()?;
            Some(count(&to))
        });
        one(&f, &editor);
        if let Some(rescued) = rescue.join().unwrap() {
            half_way += usize::from(rescued > 1);
            assert!(count(&home) + 1 >= rescued, "{rescued}");
        }
    }
    assert!(half_way > 0, "it was never moved half way");
}

#[test]
fn the_trash_of_the_disk_itself_comes_before_deleting() {
    if !in_own_namespace("deleting::the_trash_of_the_disk_itself_comes_before_deleting") {
        return;
    }
    let f = fixture();
    let cache = f.path("home/.cache");
    attach(&cache, c"size=100m,mode=755");
    let point = cache.display().to_string();
    let here = |_: Arc<AtomicBool>| {
        let mut env = f.env(&[]);
        env.mounts.add(
            format!("40 1 8:1 / {point} rw - ext4 /dev/sdb1 rw\n").as_bytes(),
            b"/",
            0,
            &|| false,
        );
        env
    };
    f.write("home/.cache/editor/history", 30 * MB);
    let find = || {
        let found = look(&here(Arc::default()), RULES);
        assert!(
            found
                .iter()
                .all(|i| !i.name.contains(".Trash-") || i.removal == Removal::Empty)
        );
        found.into_iter().find(|i| i.id == "cache:editor").unwrap()
    };
    let editor = find();
    assert_eq!(editor.removal, Removal::Trash);
    let done = run_in(&f, Plan::of([&editor]), &here).0.remove(0);
    assert_eq!(done.outcome, Outcome::InTrash, "{done:?}");
    let trash = cache.join(format!(".Trash-{}", unsafe { libc::getuid() }));
    assert!(trash.join("files/editor/history").exists());
    let note = fs::read_to_string(trash.join("info/editor.trashinfo")).unwrap();
    // on a disk of its own the path counts from its top
    assert!(note.contains("\nPath=editor\n"), "{note}");

    f.write("home/.cache/editor/history", 10);
    fs::remove_dir_all(&trash).unwrap();
    fs::write(&trash, "in the way").unwrap();
    let editor = find();
    assert_eq!(editor.level, Level::YourDecision);
    assert_eq!(editor.handling().way, Way::ForGood);
    assert!(editor.can_tick() && Plan::of([&editor]).for_good().is_some());
}

#[test]
fn in_the_trash_is_no_more_than_what_comes_free() {
    let f = fixture();
    f.write("home/web/package.json", 10);
    f.write("home/web/node_modules/own/a.js", 2 * MB);
    fs::create_dir_all(f.path("home/web/node_modules/x")).unwrap();
    for n in 0..5 {
        let store = f.write(&format!("home/.local/share/store/{n}"), 5 * MB);
        fs::hard_link(store, f.path(&format!("home/web/node_modules/x/{n}"))).unwrap();
    }
    let twice = f.write("home/web/node_modules/own/b.js", MB);
    fs::hard_link(twice, f.path("home/web/node_modules/own/c.js")).unwrap();
    let web = item(&f, &format!("build:{}", f.path("home/web/node_modules").display()));
    let me = unsafe { libc::getuid() };
    let stop = Stop {
        cancel: &AtomicBool::new(false),
        until: Instant::now() + STEP_LIMIT,
    };
    let held = hold::hold(&web.paths[0], me).unwrap();
    let found = hold::inspect(&held, me, &Default::default(), 0, &stop).unwrap();
    assert!(found.bytes < 4 * MB as u64, "{found:?}");
    let done = one(&f, &web);
    assert_eq!(done.in_trash, web.bytes.unwrap());
    assert!(
        (3 * MB as u64..4 * MB as u64).contains(&done.in_trash),
        "{}",
        done.in_trash
    );

    let editor = editor(&f);
    f.write("home/.cache/editor/deep/grew", 9 * MB);
    assert_eq!(one(&f, &editor).in_trash, editor.bytes.unwrap());
}

#[test]
fn what_other_programs_free_is_not_counted() {
    if !in_own_namespace("deleting::what_other_programs_free_is_not_counted") {
        return;
    }
    let f = fixture();
    attach(&f.path("home"), c"size=300m,mode=755");
    fs::create_dir_all(f.path("home/.local/share")).unwrap();
    let env = || {
        let mut env = f.env(&[]);
        let line = format!("40 1 0:50 / {} rw - tmpfs tmpfs rw\n", f.path("home").display());
        env.mounts.add(line.as_bytes(), b"/", 0, &|| false);
        env
    };
    // the first question to the computer comes after the space was read
    let other = |_| {
        let _ = fs::remove_file(f.path("home/of another program"));
        env()
    };
    let find = |id: &str| look(&env(), RULES).into_iter().find(|i| i.id == id).unwrap();
    throw_away(&f, "old", 8 * MB);
    let bin = find("trash");
    f.write("home/of another program", 100 * MB);
    let (done, all) = run_in(&f, Plan::of([&bin]), &other);
    assert_eq!(done[0].freed, bin.bytes);
    assert_eq!(all.came_free(), bin.bytes);

    f.write("home/.cache/editor/blob", 30 * MB);
    let editor = find("cache:editor");
    f.write("home/of another program", 100 * MB);
    let (done, all) = run_in(&f, Plan::of([&editor]), &other);
    assert_eq!((done[0].freed, all.came_free(), all.disks.len()), (None, Some(0), 0));
}

#[test]
fn what_could_not_be_found_out_is_said() {
    let f = fixture();
    cargo(&f, "", "chmod 000 $target/debug; echo 'error: no' >&2; exit 1");
    let app = item(&f, &project(&f));
    let (done, all) = run(&f, Plan::of([&app]));
    fs::set_permissions(f.path("home/code/app/target/debug"), fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(done[0].outcome, Outcome::Unclear);
    assert_eq!(
        done[0].text,
        "It is not known how much was removed. cargo could not clean it. error: no"
    );
    assert_eq!(all.came_free(), None);

    cargo(&f, "", "rm $target/debug/app.d; exit 1");
    let done = one(&f, &item(&f, &project(&f)));
    // an empty file frees nothing, but it is gone
    assert_eq!(done.outcome, Outcome::Partly, "{done:?}");
}

#[test]
fn another_thing_that_ended_in_the_trash_is_told_without_a_contradiction() {
    let f = fixture();
    let plan = Plan::of([&editor(&f)]);
    let did = Did {
        swapped: true,
        ..Did::left(&f.path("home/.cache/editor"), "It is in the Trash.".into())
    };
    let done = did.done(&plan.steps()[0], None);
    assert_eq!(
        (done.outcome, done.text.as_str()),
        (Outcome::Left, "Not cleared. It is in the Trash.")
    );
}
