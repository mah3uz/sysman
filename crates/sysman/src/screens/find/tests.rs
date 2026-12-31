use std::fs::{self, File};
use std::os::unix::fs::PermissionsExt;
use std::thread::sleep;
use std::time::Instant;

use gpui::{Focusable, Modifiers, TestAppContext, VisualTestContext};

use super::model::Changed;
use super::*;
use crate::screens::disk::Disk;
use crate::ui::context::{Link, find_in as link_to};
use crate::ui::shell::{Shell, Tab, navigate, settle, test_window};
use crate::ui::views::View;

const SECRET: &str = "correct-horse-battery";

fn find_in(folder: &Path, cx: &mut TestAppContext) -> Entity<Find> {
    let feed = cx.new(|_| ProcessFeed::default());
    let folder = folder.to_path_buf();
    cx.new(|cx| {
        let mut find = Find::new(feed, None, cx);
        find.form = Form::of(folder);
        find
    })
}

fn finish(find: &Entity<Find>, cx: &mut TestAppContext) {
    let end = Instant::now() + Duration::from_secs(20);
    while find.update(cx, |find, cx| find.poll(cx)) {
        assert!(Instant::now() < end, "the search does not end");
        sleep(Duration::from_millis(5));
    }
}

fn names(find: &Entity<Find>, cx: &mut TestAppContext) -> Vec<String> {
    find.read_with(cx, |find, cx| {
        let files = find.files.read(cx).hits.iter().map(|h| h.name());
        files.chain(find.groups.iter().map(|g| g.name.clone())).collect()
    })
}

fn said(find: &Entity<Find>, cx: &mut TestAppContext) -> String {
    find.read_with(cx, |find, cx| {
        let found = find.shown.as_ref().unwrap();
        let lines: usize = find.groups.iter().map(|g| g.lines.len()).sum();
        let listed = lines + find.files.read(cx).hits.len();
        found
            .answer
            .said(listed as u64, find.groups.len() as u64, found.removed)
    })
}

fn by_name(find: &Entity<Find>, name: &str, cx: &mut TestAppContext) {
    find.update(cx, |find, cx| find.refine(|form| form.name = name.into(), cx));
}

fn by_text(find: &Entity<Find>, text: &str, cx: &mut TestAppContext) {
    find.update(cx, |find, cx| {
        find.turn_to(What::Text, cx);
        find.form.text = text.into();
        find.start(cx);
    });
}

fn folder_with(files: &[(&str, &str)]) -> tempfile::TempDir {
    let folder = tempfile::tempdir().unwrap();
    for (name, text) in files {
        fs::write(folder.path().join(name), text).unwrap();
    }
    folder
}

#[gpui::test]
fn what_an_old_search_found_never_stands_under_a_new_one(cx: &mut TestAppContext) {
    let folder = folder_with(&[("apple.txt", ""), ("pear.txt", "")]);
    let find = find_in(folder.path(), cx);
    by_name(&find, "apple", cx);
    finish(&find, cx);
    assert_eq!(names(&find, cx), ["apple.txt"]);

    // the old search still has its results to give
    by_name(&find, "txt", cx);
    by_name(&find, "pear", cx);
    assert!(
        names(&find, cx).is_empty(),
        "the list is emptied before the new search says anything"
    );
    find.read_with(cx, |find, _| assert!(find.later.is_none()));
    finish(&find, cx);
    assert_eq!(names(&find, cx), ["pear.txt"]);
}

#[gpui::test]
fn leaving_stops_the_search_and_coming_back_shows_what_it_had(cx: &mut TestAppContext) {
    let folder = folder_with(&[("apple.txt", "")]);
    let find = find_in(folder.path(), cx);
    by_name(&find, "apple", cx);
    let running = find.read_with(cx, |find, cx| find.keep(cx));
    assert_eq!(
        running.shown.as_ref().unwrap().answer.stage,
        Stage::Stopped,
        "nothing looks any more once the screen is left"
    );

    finish(&find, cx);
    let kept = find.read_with(cx, |find, cx| find.keep(cx));
    let gone = find.downgrade();
    drop(find);
    cx.run_until_parked();
    assert!(
        gone.upgrade().is_none(),
        "a timer that holds the screen would keep the search going"
    );

    let feed = cx.new(|_| ProcessFeed::default());
    let back = cx.new(|cx| Find::new(feed, Some(kept.clone()), cx));
    assert_eq!(names(&back, cx), ["apple.txt"]);
    back.read_with(cx, |back, cx| {
        assert!(back.run.is_none(), "coming back does not search again by itself");
        assert_eq!(back.keep(cx), kept);
    });
}

#[gpui::test]
fn a_stopped_search_says_so_and_keeps_what_it_found(cx: &mut TestAppContext) {
    let folder = folder_with(&[]);
    for i in 0..3000 {
        File::create(folder.path().join(format!("{i}.txt"))).unwrap();
    }
    let find = find_in(folder.path(), cx);
    find.update(cx, |find, cx| {
        find.form.name = "txt".into();
        find.start(cx);
        find.stop(cx);
    });
    finish(&find, cx);
    assert!(said(&find, cx).starts_with("Stopped early: "), "{}", said(&find, cx));
}

#[gpui::test]
fn a_password_is_neither_kept_nor_copied(cx: &mut TestAppContext) {
    let folder = folder_with(&[("mail.conf", &format!("server = one\n  password = {SECRET}\n"))]);
    let find = find_in(folder.path(), cx);
    for text in ["password", SECRET] {
        by_text(&find, text, cx);
        finish(&find, cx);
        find.update(cx, |find, cx| {
            assert_eq!(find.groups.len(), 1);
            let found = &find.shown.as_ref().unwrap().results;
            assert!(
                !format!("{found:?}").contains(SECRET),
                "nothing can show what is not there"
            );
            assert_eq!(find.rows[1], Row::Line(0, 0));
            find.choose(Some(1), cx);
            find.copy(cx);
        });
        let copied = cx.read_from_clipboard().and_then(|c| c.text()).unwrap();
        assert!(copied.starts_with("password") && !copied.contains(SECRET), "{copied}");
    }
}

#[gpui::test]
fn a_name_of_odd_characters_stays_one_plain_line(cx: &mut TestAppContext) {
    let folder = folder_with(&[("two\nlines\u{202e}fdp.exe", "word"), ("tab\tand\u{1b}[31mred", "word")]);
    let find = find_in(folder.path(), cx);
    find.update(cx, |find, cx| {
        find.form.kind = Some(EntryKind::File);
        find.start(cx);
    });
    finish(&find, cx);
    let mut seen = names(&find, cx);
    by_text(&find, "word", cx);
    finish(&find, cx);
    seen.extend(names(&find, cx));
    assert_eq!(seen.len(), 4);
    let odd = |c: char| c.is_control() || c == '\u{202e}';
    assert!(!seen.concat().contains(odd), "{seen:?}");
    find.read_with(cx, |find, _| {
        assert!(
            find.groups.iter().all(|g| g.path.exists()),
            "the actions still go to the file by its true name"
        );
    });
}

#[gpui::test]
fn the_count_is_of_all_that_matched_and_a_limit_is_told(cx: &mut TestAppContext) {
    let lines = "word\n".repeat(find_text_per_file() + 40);
    let folder = folder_with(&[("a.txt", &lines), ("b.txt", "word\nother\n")]);
    let find = find_in(folder.path(), cx);
    by_text(&find, "word", cx);
    finish(&find, cx);
    let told = said(&find, cx);
    assert!(
        told.starts_with("Limit reached: 101 of 141 lines") && told.ends_with("from 2 files"),
        "{told}"
    );
    find.read_with(cx, |find, _| {
        let more: Vec<_> = find.rows.iter().filter(|r| matches!(r, Row::More(..))).collect();
        assert_eq!(more, [&Row::More(0, 40)], "and it is told at the file it is about");
    });

    by_text(&find, "other", cx);
    finish(&find, cx);
    let told = said(&find, cx);
    assert!(told.starts_with("1 line with “other” in 1 file"), "{told}");
}

fn find_text_per_file() -> usize {
    crate::data::find_text::PER_FILE
}

#[test]
fn a_cut_list_says_which_part_of_all_it_is() {
    let answer = |order, stage| Answer {
        what: What::Files,
        folder: "/data".into(),
        words: String::new(),
        order,
        stage,
        looked: 90_000,
        found: 48_212,
        files: 0,
        limited: true,
        notes: Vec::new(),
        error: None,
        at: 0,
    };
    assert_eq!(
        answer(Order::Largest, Stage::Done).said(10_000, 0, (0, 0)),
        "Limit reached: the 10,000 largest of 48,212 are listed"
    );
    assert_eq!(
        answer(Order::Newest, Stage::Done).said(9_999, 0, (1, 1)),
        "Limit reached: the 9,999 newest of 48,211 are listed",
        "what went to the Trash is no longer counted"
    );
    let partial = answer(Order::Newest, Stage::Done);
    assert!(
        asks_again(&partial, (Col::Size, true)),
        "the largest may not be among the newest"
    );
    assert!(!asks_again(&partial, (Col::Owner, true)));
    let whole = Answer {
        limited: false,
        ..partial
    };
    assert!(
        !asks_again(&whole, (Col::Size, true)),
        "all is here, so it is only sorted"
    );
}

#[gpui::test]
fn the_list_stays_as_it_is_under_the_pointer(cx: &mut TestAppContext) {
    let folder = folder_with(&[("apple.txt", ""), ("pear.txt", "")]);
    let find = find_in(folder.path(), cx);
    by_name(&find, "txt", cx);
    finish(&find, cx);
    find.update(cx, |find, cx| {
        let Some(Results::Files(all)) = find.shown.as_ref().map(|f| f.results.clone()) else {
            panic!("files were asked for");
        };
        find.shown.as_mut().unwrap().results = Results::Files(vec![all[0].clone()].into());
        find.list_again(cx);
        find.point(true, cx);
        let asked = find.asked(cx).ok().flatten().unwrap();
        (find.shown.as_mut().unwrap().answer, find.run) = Run::start(asked, 0);
    });
    finish(&find, cx);
    assert_eq!(names(&find, cx).len(), 1);
    let kept = find.read_with(cx, |find, cx| find.keep(cx));
    assert_eq!(
        kept.shown.unwrap().results.len(),
        2,
        "what waits is not lost by leaving"
    );
    find.update(cx, |find, cx| find.point(false, cx));
    assert_eq!(names(&find, cx).len(), 2);
}

#[gpui::test]
fn what_went_to_the_trash_does_not_come_back(cx: &mut TestAppContext) {
    let folder = folder_with(&[("apple.txt", "word"), ("pear.txt", "word")]);
    let find = find_in(folder.path(), cx);
    by_name(&find, "txt", cx);
    finish(&find, cx);
    by_text(&find, "word", cx);
    finish(&find, cx);
    find.update(cx, |find, cx| find.forget(folder.path().join("apple.txt"), cx));
    assert_eq!(names(&find, cx), ["pear.txt"]);
    assert!(said(&find, cx).starts_with("1 line with “word” in 1 file"));
    find.update(cx, |find, cx| find.turn_to(What::Files, cx));
    assert_eq!(names(&find, cx), ["pear.txt"], "nor in the list of the other search");
    assert!(said(&find, cx).starts_with("1 found"));
}

#[gpui::test]
fn what_could_not_be_opened_is_counted_and_named(cx: &mut TestAppContext) {
    let folder = folder_with(&[("apple.txt", "")]);
    let sealed = folder.path().join("sealed");
    fs::create_dir(&sealed).unwrap();
    fs::set_permissions(&sealed, fs::Permissions::from_mode(0o000)).unwrap();
    if fs::read_dir(&sealed).is_ok() {
        return;
    }
    let find = find_in(folder.path(), cx);
    by_name(&find, "apple", cx);
    finish(&find, cx);
    find.read_with(cx, |find, _| {
        let notes = &find.shown.as_ref().unwrap().answer.notes;
        assert_eq!(notes.len(), 1);
        assert_eq!(notes[0].line, "1 file or folder could not be opened");
        assert_eq!(notes[0].places, [shown(&sealed)]);
    });
}

#[gpui::test]
fn a_starting_point_finds_large_old_files_and_no_others(cx: &mut TestAppContext) {
    let folder = folder_with(&[]);
    let year = Duration::from_secs(400 * 86_400);
    for (name, size, age) in [
        ("old and large.iso", 200u64 << 20, year),
        ("older and larger.iso", 300 << 20, year * 2),
        ("old and small.iso", 4096, year),
        ("new and large.iso", 200 << 20, Duration::ZERO),
    ] {
        let file = File::create(folder.path().join(name)).unwrap();
        file.set_len(size).unwrap();
        file.set_modified(std::time::SystemTime::now() - age).unwrap();
    }
    let find = find_in(folder.path(), cx);
    find.update(cx, |find, cx| find.begin(&model::STARTS[0], cx));
    finish(&find, cx);
    assert_eq!(names(&find, cx), ["older and larger.iso", "old and large.iso"]);
}

#[gpui::test]
fn another_folder_starts_without_the_filters_of_the_last(cx: &mut TestAppContext) {
    let folder = folder_with(&[("apple.txt", "")]);
    let find = find_in(folder.path(), cx);
    find.update(cx, |find, cx| find.begin(&model::STARTS[1], cx));
    let other = tempfile::tempdir().unwrap();
    find.update(cx, |find, cx| {
        find.look_in(other.path(), cx);
        assert!(find.run.is_none() && find.shown.is_none());
        assert_eq!(find.form, Form::of(other.path().to_path_buf()));
    });
}

#[test]
fn nothing_is_searched_until_something_is_asked() {
    let now = Zoned::now();
    let mut form = Form::of("/".into());
    assert!(
        form.asked(Order::Newest, &now).unwrap().is_none(),
        "all files of a disk is no question"
    );
    form.changed = Changed::NotYear;
    let Ok(Some(Asked::Files(query))) = form.asked(Order::Largest, &now) else {
        panic!("a filter alone is a question");
    };
    assert!(query.changed_after.is_none() && query.changed_before.unwrap() < std::time::SystemTime::now());
    form.folder = "not/a/full/path".into();
    form.picked = None;
    assert!(form.asked(Order::Newest, &now).is_err());
}

fn go((tab, view, link): (Tab, View, Link), cx: &mut VisualTestContext) {
    cx.update(|_, cx| navigate(tab, view, link, cx));
    settle(cx);
}

fn open(shell: &Entity<Shell>, cx: &VisualTestContext) -> Option<Entity<Find>> {
    let disk: Entity<Disk> = shell.read_with(cx, |shell, _| shell.screen().expect("Disk is open"));
    disk.read_with(cx, |disk, _| disk.find.clone())
}

#[gpui::test]
fn turning_to_the_map_stops_the_search_and_a_link_starts_afresh(cx: &mut TestAppContext) {
    let folder = folder_with(&[("apple.txt", ""), ("pear.txt", "")]);
    let (shell, cx) = test_window(cx);
    go(link_to(folder.path().into()), cx);
    let find = open(&shell, cx).unwrap();
    find.update(cx, |find, cx| {
        find.refine(|form| form.name = "apple".into(), cx);
        assert!(find.run.is_some());
    });
    let gone = find.downgrade();
    drop(find);

    let map = (Tab::Disk, View::DiskMap, Link::default());
    go(map, cx);
    assert!(open(&shell, cx).is_none() && gone.upgrade().is_none());

    go((Tab::Disk, View::Find, Link::default()), cx);
    open(&shell, cx).unwrap().read_with(cx, |find, _| {
        assert!(find.run.is_none());
        assert_eq!(find.form.name, "apple", "what was asked is still there");
    });
    let other = tempfile::tempdir().unwrap();
    go(link_to(other.path().into()), cx);
    open(&shell, cx).unwrap().read_with(cx, |find, _| {
        assert_eq!(find.form, Form::of(other.path().into()));
        assert!(find.shown.is_none(), "what was found elsewhere is not in this folder");
    });
}

#[gpui::test]
fn tab_goes_past_the_table_to_the_actions_and_back(cx: &mut TestAppContext) {
    let folder = folder_with(&[("apple.txt", "")]);
    let (shell, cx) = test_window(cx);
    // a window that is not the active one hears nothing about the focus
    cx.update(|window, _| window.activate_window());
    go(link_to(folder.path().into()), cx);
    let find = open(&shell, cx).unwrap();
    find.update(cx, |find, cx| {
        find.form.name = "apple".into();
        find.start(cx);
    });
    let end = Instant::now() + Duration::from_secs(20);
    while find.read_with(cx, |find, _| find.run.is_some()) {
        assert!(Instant::now() < end);
        sleep(Duration::from_millis(5));
        settle(cx);
    }
    find.update(cx, |find, cx| find.files.step(1, cx));
    settle(cx);
    let table = find.read_with(cx, |find, cx| find.files.state.as_ref().unwrap().focus_handle(cx));
    let mut around = |shift: bool| {
        cx.simulate_modifiers_change(Modifiers {
            shift,
            ..Modifiers::default()
        });
        let mut seen = Vec::new();
        loop {
            cx.simulate_keystrokes(if shift { "shift-tab" } else { "tab" });
            settle(cx);
            let at = cx.update(|window, cx| window.focused(cx)).unwrap();
            assert!(at != table, "the table would keep Tab to itself");
            if seen.contains(&at) {
                return seen.len();
            }
            seen.push(at);
        }
    };
    let there = around(false);
    assert!(
        there > 10,
        "all of the screen is reached, not only what comes before the table: {there}"
    );
    assert_eq!(around(true), there);

    cx.simulate_modifiers_change(Modifiers::default());
    cx.simulate_click(gpui::point(gpui::px(3.), gpui::px(400.)), Modifiers::default());
    cx.update(|window, cx| table.focus(window, cx));
    settle(cx);
    let stayed = cx.update(|window, _| table.is_focused(window));
    assert!(stayed, "only a move by Tab is passed on");
}

#[gpui::test]
fn a_row_taken_by_mouse_is_walked_on_by_keys(cx: &mut TestAppContext) {
    let folder = folder_with(&[("apple.txt", ""), ("apricot.txt", ""), ("grape.txt", "")]);
    let (shell, cx) = test_window(cx);
    let find = found(&shell, &folder, cx);
    let keys = find.read_with(cx, |find, _| find.keys.clone());
    let selected = |cx: &mut VisualTestContext| find.read_with(cx, |find, cx| find.files.read(cx).selected.clone());
    crate::ui::widgets::table::worked_by_mouse(keys, false, selected, cx);
}

fn found(shell: &Entity<Shell>, folder: &tempfile::TempDir, cx: &mut VisualTestContext) -> Entity<Find> {
    go(link_to(folder.path().into()), cx);
    let find = open(shell, cx).unwrap();
    find.update(cx, |find, cx| {
        find.form.name = "p".into();
        find.start(cx);
    });
    let end = Instant::now() + Duration::from_secs(20);
    while find.read_with(cx, |find, _| find.run.is_some()) {
        assert!(Instant::now() < end);
        sleep(Duration::from_millis(5));
        settle(cx);
    }
    find
}
