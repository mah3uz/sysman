use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::sync::Barrier;
use std::sync::atomic::AtomicBool;
use std::thread;
use std::time::{Duration, Instant, UNIX_EPOCH};

use super::store::save_at;
use super::*;

const NOW: u64 = 1_800_000_000_000_000;
const DAY: u64 = 86_400_000_000;

fn folder() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let asks = dir.path().join("sysman/asks");
    INSTEAD.set(asks.clone());
    (dir, asks)
}

fn ask(said: &str, at_us: u64) -> Ask {
    Ask {
        said: said.into(),
        at_us,
        about: Some(About::Words),
        ..Ask::default()
    }
}

fn line(by: By, text: &str) -> Line {
    Line {
        by,
        text: text.into(),
        at_us: NOW,
        step: false,
    }
}

fn talk(said: &str, at_us: u64) -> Talk {
    let mut talk = Talk::new(at_us);
    talk.asks.push(ask(said, at_us));
    talk
}

fn keep(talk: &Talk) -> Saved {
    save_at(talk, NOW, || true).unwrap()
}

fn saved(said: &str, at_us: u64) -> Talk {
    let talk = talk(said, at_us);
    assert_eq!(keep(&talk), Saved::Kept);
    talk
}

fn at(dir: &Path, talk: &Talk) -> PathBuf {
    dir.join(format!("{}.json", talk.id()))
}

fn listed() -> Vec<String> {
    list().unwrap().talks.into_iter().map(|h| h.id).collect()
}

/// As if it was tidied then, so that the clock is believed.
fn tidied(path: &Path, at_us: u64) {
    fs::create_dir_all(path).unwrap();
    fs::write(path.join(".tidied"), format!("{{\"last_us\":{at_us}}}")).unwrap();
}

fn written(file: &Path, at_us: u64) {
    let at = UNIX_EPOCH + Duration::from_micros(at_us);
    fs::File::options()
        .write(true)
        .open(file)
        .unwrap()
        .set_modified(at)
        .unwrap();
}

fn found(words: &str) -> Vec<String> {
    search(words, &AtomicBool::new(false)).unwrap()
}

#[test]
fn what_was_asked_is_read_back_as_it_was_with_its_line_breaks_and_for_its_owner_alone() {
    let (_dir, path) = folder();
    let mut talk = talk("why is it slow?\nsince monday", NOW);
    let first = &mut talk.asks[0];
    first.about = Some(About::Thing {
        thing: Thing::Unit {
            name: "cups.service".into(),
            user: false,
        },
        at_us: Some(5),
    });
    first.title = Some("The disk is full".into());
    first.parts.push(Part {
        title: "What was seen".into(),
        lines: vec!["/home is full".into(), "mysql \\\n  -u me".into()],
    });
    first
        .talk
        .push(line(By::Assistant, "Look:\n\n```\n\tdf -h \\\n  /home\n```"));
    first.assistant = Some("Claude".into());
    talk.asks.push(Ask {
        about: Some(About::Moment(7)),
        ..ask("and then?", NOW)
    });
    assert_eq!(keep(&talk), Saved::Kept);
    let kept = read(talk.id()).unwrap();
    assert_eq!(kept.asks, talk.asks);
    assert_eq!((kept.id(), kept.started_us, kept.cut), (talk.id(), NOW, false));
    let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
    assert_eq!((mode(&path), mode(&at(&path, &talk))), (0o700, 0o600));
}

#[test]
fn a_secret_in_any_kind_of_text_never_reaches_the_disk() {
    let (_dir, path) = folder();
    let key = "-----BEGIN OPENSSH PRIVATE KEY-----\nhunter2a\nhunter2b\n-----END OPENSSH PRIVATE KEY-----";
    let secrets = [
        "login password=hunter2 now",
        "My wifi password is hunter2",
        "first\nmysql -u me -phunter2\nlast",
        "$ mysql -phunter2",
        "me@desk:~$ mysql -phunter2",
        "- mysql -phunter2",
        "1. mysql -phunter2",
        "Run: mysql -phunter2",
        "ExecStart=-/usr/bin/mysql -phunter2",
        "mysql -u root \\\n  -phunter2",
        "$ mysql \\\r\n-u root \\\r\n-phunter2",
        "mysql -phun\u{200b}ter2",
        "password\u{1b}[0m=hunter2",
        key,
        "hunter2b\n-----END OPENSSH PRIVATE KEY-----\nlast",
        "-----BEGIN PRIVATE KEY-----\nhunter2 without an end",
    ];
    for secret in secrets {
        let mut talk = talk(secret, NOW);
        let first = &mut talk.asks[0];
        first.title = Some(secret.into());
        first.assistant = Some(secret.into());
        first.about = Some(About::Thing {
            thing: Thing::Program(secret.into()),
            at_us: None,
        });
        first.parts.push(Part {
            title: secret.into(),
            lines: secret.lines().map(str::to_owned).collect(),
        });
        first.talk.push(line(By::Sysman, secret));
        assert_eq!(keep(&talk), Saved::Kept);
        rename(talk.id(), secret).unwrap();
        let text = fs::read_to_string(at(&path, &talk)).unwrap();
        for part in ["hunter2", "hun", "ter2"] {
            assert!(!text.contains(part), "{secret:?}: {text}");
        }
        assert_eq!(read(talk.id()).unwrap().asks[0].about, None, "half a name asks nothing");
    }
    let text = |said: &str| {
        let talk = saved(said, NOW);
        read(talk.id()).unwrap().asks.remove(0).said
    };
    assert_eq!(
        text(&format!("before\n{key}\nafter")).lines().next_back(),
        Some("after")
    );
    assert_eq!(
        text("certificate:\n-----END CERTIFICATE-----"),
        "certificate:\n-----END CERTIFICATE-----"
    );
}

#[test]
fn a_long_text_is_masked_to_its_end_and_what_is_left_out_is_said() {
    let (_dir, path) = folder();
    let long = format!("{}\nmysql -phunter2\n", "the disk is full\n".repeat(1000));
    let longer = format!("{} password=hunter2 {}", "é ".repeat(33_300), "x ".repeat(50_000));
    let mut talk = talk(&long, NOW);
    talk.asks[0].talk.push(line(By::User, &longer));
    assert_eq!(keep(&talk), Saved::Kept);
    assert!(!fs::read_to_string(at(&path, &talk)).unwrap().contains("hunter2"));
    let kept = read(talk.id()).unwrap();
    assert_eq!(kept.asks[0].said, long.replace("hunter2", "***"));
    let text = &kept.asks[0].talk[0].text;
    assert!(text.len() <= TEXT_MAX && text.ends_with("too long to keep)"));
    assert!(list().unwrap().talks[0].title.chars().count() <= 200);
}

#[test]
fn a_talk_that_was_removed_does_not_come_back_with_its_next_line() {
    let (_dir, path) = folder();
    let mut open = saved("no sound", NOW);
    let mut on_another_thread = open.clone();
    let mut again = read(open.id()).unwrap();
    remove(open.id()).unwrap();
    for talk in [&mut open, &mut on_another_thread, &mut again] {
        talk.asks.push(ask("still none", NOW));
        assert_eq!(keep(talk), Saved::Gone);
    }
    assert!(!at(&path, &open).exists());
    assert_eq!(remove(open.id()), Ok(()), "what is gone is removed");
    let mut other = talk("no picture", NOW);
    assert_eq!(keep(&other.clone()), Saved::Kept, "the first save, by a copy");
    assert_eq!(remove_all().unwrap(), 1);
    other.asks.push(ask("and now?", NOW));
    assert_eq!(keep(&other), Saved::Gone);
    fs::remove_dir_all(&path).unwrap();
    assert_eq!(keep(&other), Saved::Gone, "also when the folder was removed by hand");
}

#[test]
fn an_old_talk_goes_on_under_its_id_with_its_earlier_asks_as_they_were() {
    let (_dir, path) = folder();
    let mut old = talk("mysql -phunter2", NOW - 9 * DAY);
    old.asks[0].talk.push(line(By::User, &"é".repeat(TEXT_MAX)));
    old.asks[0].talk[0].at_us = NOW - 9 * DAY;
    assert_eq!(keep(&old), Saved::Kept);
    let newer = saved("newer", NOW - DAY);
    // what stands there may be masked in another way than this version would
    let file = at(&path, &old);
    let text = fs::read_to_string(&file).unwrap();
    let other = text.replace("mysql -p***", "mysql -pXXXX");
    assert_ne!(text, other);
    fs::write(&file, other).unwrap();
    assert_eq!(listed(), [newer.id(), old.id()]);

    let mut again = read(old.id()).unwrap();
    let before = again.asks.clone();
    assert_eq!(before[0].said, "mysql -pXXXX");
    for n in 1..3 {
        again.asks.push(ask("password=hunter2", NOW));
        assert_eq!(keep(&again), Saved::Kept);
        let kept = read(old.id()).unwrap();
        assert_eq!(kept.asks[..1], before);
        assert_eq!((kept.asks.len(), &*kept.asks[n].said), (n + 1, "password=***"));
    }
    assert_eq!(listed(), [old.id(), newer.id()], "it was used last");
}

#[test]
fn two_who_go_on_with_the_same_talk_do_not_lose_what_the_other_asked() {
    let (_dir, path) = folder();
    let id = saved("one", NOW).id().to_owned();
    let (mut first, mut second) = (read(&id).unwrap(), read(&id).unwrap());
    first.asks.push(ask("from the first", NOW));
    second.asks.push(ask("from the second", NOW));
    assert_eq!((keep(&first), keep(&second)), (Saved::Kept, Saved::Changed));
    assert_eq!(read(&id).unwrap().asks, first.asks);
    let start = Barrier::new(4);
    thread::scope(|s| {
        for n in 0..4 {
            let (id, path, start) = (&id, path.clone(), &start);
            s.spawn(move || {
                INSTEAD.set(path);
                start.wait();
                for m in 0..5 {
                    loop {
                        let mut talk = read(id).unwrap();
                        talk.asks.push(ask(&format!("{n}.{m}"), NOW));
                        match keep(&talk) {
                            Saved::Kept => break,
                            Saved::Changed => {}
                            other => panic!("{other:?}"),
                        }
                    }
                }
            });
        }
    });
    let talk = read(&id).unwrap();
    let mut said: Vec<&str> = talk.asks.iter().map(|a| a.said.as_str()).collect();
    said.sort_unstable();
    said.dedup();
    assert_eq!(said.len(), 22, "{said:?}");
}

#[test]
fn talks_that_begin_in_the_same_moment_are_both_kept() {
    let (_dir, path) = folder();
    let start = Barrier::new(8);
    thread::scope(|s| {
        for n in 0..8 {
            let (path, start) = (path.clone(), &start);
            s.spawn(move || {
                INSTEAD.set(path);
                start.wait();
                saved(&format!("talk {n}"), NOW);
            });
        }
    });
    assert_eq!(listed().len(), 8);
    let one = saved("one", NOW);
    let mut same = talk("another", NOW);
    same.id = one.id.clone();
    assert!(save_at(&same, NOW, || true).unwrap_err().contains("already"));
    assert_eq!(read(one.id()).unwrap().asks, one.asks);
}

#[test]
fn a_new_title_stays_through_saves_and_costs_no_line() {
    let (_dir, _) = folder();
    let mut open = saved("no sound", NOW - 2 * DAY);
    let newer = saved("newer", NOW - DAY);
    let before = list().unwrap().talks[1].last_us;
    rename(open.id(), " The\nheadphones password=hunter2 ").unwrap();
    let head = |n: usize| list().unwrap().talks.remove(n);
    assert_eq!(head(1).title, "The headphones password=***");
    assert_eq!(
        (head(1).last_us, head(0).id),
        (before, newer.id().to_owned()),
        "it is not used by that"
    );
    assert_eq!(found("HEADPHONES"), [open.id()]);

    open.asks.push(ask("still none", NOW));
    assert_eq!(keep(&open), Saved::Kept, "a new title is not a change by another");
    assert_eq!(
        (head(0).title.as_str(), head(0).asks),
        ("The headphones password=***", 2)
    );
    assert_eq!(read(open.id()).unwrap().title(), head(0).title);
    rename(open.id(), &"é".repeat(5000)).unwrap();
    assert_eq!(head(0).title.chars().count(), 200);
    rename(open.id(), " \u{200b}\n").unwrap();
    assert_eq!(head(0).title, "no sound");
    remove(open.id()).unwrap();
    assert!(rename(open.id(), "x").is_err());
    assert_eq!(listed(), [newer.id()]);
}

#[test]
fn a_title_given_while_a_talk_is_saved_loses_neither() {
    let (_dir, path) = folder();
    let mut open = saved("one", NOW);
    let start = Barrier::new(2);
    thread::scope(|s| {
        let (id, start) = (open.id().to_owned(), &start);
        s.spawn(move || {
            INSTEAD.set(path);
            start.wait();
            for n in 0..30 {
                rename(&id, &format!("title {n}")).unwrap();
            }
        });
        start.wait();
        for n in 0..30 {
            open.asks.push(ask(&n.to_string(), NOW));
            assert_eq!(keep(&open), Saved::Kept);
        }
    });
    let head = list().unwrap().talks.remove(0);
    assert_eq!((head.title.as_str(), head.asks), ("title 29", 31));
}

#[test]
fn a_talk_that_fills_its_file_keeps_its_beginning_and_can_still_be_read_and_renamed() {
    let (_dir, path) = folder();
    let mut long = talk("first", NOW - 40 * DAY);
    for n in 0..40 {
        long.asks[0]
            .talk
            .push(line(By::Assistant, &format!("{n} {}", "\"\n".repeat(20_000))));
    }
    long.asks.push(ask("last", NOW));
    assert_eq!(keep(&long), Saved::Kept);
    let kept = read(long.id()).unwrap();
    let lines = kept.asks[0].talk.len();
    assert!(kept.cut && kept.asks.len() == 1 && (10..40).contains(&lines), "{lines}");
    assert!(
        kept.asks[0].talk[lines - 1]
            .text
            .starts_with(&format!("{} ", lines - 1))
    );
    assert_eq!(
        list().unwrap().talks[0].last_us,
        NOW,
        "what was left out was still said"
    );
    rename(long.id(), &"\u{1f600}".repeat(300)).unwrap();
    assert!(fs::metadata(at(&path, &long)).unwrap().len() <= FILE_MAX as u64);
    assert_eq!(read(long.id()).unwrap().asks, kept.asks);
    assert_eq!(keep(&long), Saved::Kept);
    assert_eq!(tidy(NOW).unwrap(), 0);
}

#[test]
fn the_oldest_go_first_and_never_the_one_that_is_saved() {
    let (_dir, path) = folder();
    let old = saved("old", NOW - 20 * DAY);
    let mut used = saved("old but used", NOW - 29 * DAY);
    let filler = saved("x", NOW - 10 * DAY);
    for n in 3..COUNT_MAX as u64 {
        let name = format!("{}.json", id(filler.started_us, n));
        fs::copy(at(&path, &filler), path.join(name)).unwrap();
    }
    used.asks.push(ask("again", NOW - DAY));
    assert_eq!(keep(&used), Saved::Kept);
    assert_eq!(count_and_size().0, COUNT_MAX);
    let oldest = saved("the oldest of all", NOW - 28 * DAY);
    assert_eq!(count_and_size().0, COUNT_MAX);
    assert!(at(&path, &oldest).exists() && at(&path, &used).exists() && !at(&path, &old).exists());

    remove_all().unwrap();
    let big = |at_us| {
        let mut talk = talk("big", at_us);
        let text = "word ".repeat(19_000);
        talk.asks[0].talk = vec![line(By::User, &text); 10];
        talk.asks[0].talk.iter_mut().for_each(|l| l.at_us = at_us);
        assert_eq!(keep(&talk), Saved::Kept);
        talk
    };
    let first = big(NOW - 5 * DAY);
    let second = big(NOW - 6 * DAY);
    for n in 0..20 {
        big(NOW - DAY + n);
    }
    assert!(count_and_size().1 <= ALL_MAX && count_and_size().0 == 21);
    assert!(at(&path, &first).exists() && !at(&path, &second).exists());
}

#[test]
fn what_is_pinned_stays_through_saves_and_does_not_grow_old() {
    let (_dir, path) = folder();
    tidied(&path, NOW);
    let pinned = saved("pinned", NOW - 20 * DAY);
    pin(pinned.id(), true).unwrap();
    assert!(list().unwrap().talks[0].pinned);
    let mut goes_on = read(pinned.id()).unwrap();
    goes_on.asks[0].talk.push(line(By::User, "still"));
    assert_eq!(keep(&goes_on), Saved::Kept);
    assert!(list().unwrap().talks[0].pinned, "the copy in memory knew nothing of it");

    let old = saved("old", NOW - 31 * DAY);
    pin(old.id(), true).unwrap();
    assert_eq!(tidy(NOW).unwrap(), 0);
    assert!(at(&path, &old).exists());
    pin(old.id(), false).unwrap();
    assert_eq!(tidy(NOW).unwrap(), 1);
}

// Written as sysman did before it kept a pin and how an assistant was left.
#[test]
fn a_conversation_of_before_is_listed_with_its_assistant_and_opens_as_it_was() {
    let (_dir, path) = folder();
    saved("x", NOW);
    let stand = |title: &str, parts: &str, talk: &str, assistant: &str| {
        let id = format!("{NOW}-00000000000000ab");
        let file = path.join(format!("{id}.json"));
        let ask = format!(
            r#"{{"said":"no sound","at_us":{NOW},"about":"words","title":{title},"parts":{parts},"talk":{talk},"assistant":{assistant}}}"#
        );
        let text = format!(
            r#"{{"version":1,"revision":3,"name":"Mine","started_us":{NOW},"last_us":{NOW},"cut":false,"asks":[{ask}]}}"#
        );
        fs::write(&file, text).unwrap();
        let head = list().unwrap().talks.into_iter().find(|h| h.id == id).unwrap();
        let talk = read(&id).unwrap();
        assert_eq!(talk.head(), head, "the list and the page say the same");
        assert_eq!((&*head.title, head.pinned), ("Mine", false));
        assert_eq!(keep(&talk), Saved::Kept);
        assert_eq!(read(&id).unwrap().asks, talk.asks);
        (head.assistant, head.stand)
    };
    let lines = |by: &str| format!(r#"[{{"by":"user","text":"a","at_us":1}},{{"by":"{by}","text":"b","at_us":2}}]"#);
    let claude = || Some("Claude".to_owned());
    assert_eq!(
        stand("null", "[]", &lines("assistant"), r#""Claude""#),
        (claude(), Stand::Answered)
    );
    assert_eq!(
        stand(r#""A""#, "[]", &lines("sysman"), r#""Claude""#),
        (claude(), Stand::Stopped)
    );
    assert_eq!(
        stand("null", "[]", &lines("user"), r#""Claude""#),
        (claude(), Stand::Stopped)
    );
    assert_eq!(stand(r#""A cause""#, "[]", "[]", "null"), (None, Stand::Answered));
    assert_eq!(stand("null", "[]", "[]", "null"), (None, Stand::Stopped));
}

#[test]
fn what_was_not_used_for_thirty_days_goes_and_nothing_that_is_not_ours() {
    let (dir, path) = folder();
    tidied(&path, NOW);
    let elsewhere = dir.path().join("elsewhere");
    let old = saved("old", NOW - 31 * DAY);
    let kept = saved("kept", NOW - 29 * DAY);
    let mut used = talk("began long ago", NOW - 90 * DAY);
    used.asks[0].talk.push(line(By::User, "still"));
    assert_eq!(keep(&used), Saved::Kept);
    assert_eq!(tidy(NOW).unwrap(), 0, "each save looks for old ones too");
    assert!(!at(&path, &old).exists());

    let old = saved("old", NOW - 31 * DAY);
    let text = fs::read_to_string(at(&path, &old)).unwrap();
    fs::write(&elsewhere, &text).unwrap();
    let long_ago = NOW - 80 * DAY;
    let foreign = [
        "notes.json".to_owned(),
        format!("{long_ago}.json"),
        format!("{long_ago}-00000000000000AB.json"),
        format!("+{long_ago}-00000000000000ab.json"),
        format!("{long_ago}-00000000000000ab.json.bak"),
        ".sysman-notes.part".to_owned(),
    ];
    for name in &foreign {
        fs::write(path.join(name), &text).unwrap();
    }
    let newer = path.join(format!("{long_ago}-00000000000000ab.json"));
    let newer_text = text.replace("\"version\":1", "\"version\":2");
    assert_ne!(text, newer_text);
    fs::write(&newer, &newer_text).unwrap();
    let link = path.join(format!("{long_ago}-00000000000000ac.json"));
    symlink(&elsewhere, &link).unwrap();
    fs::write(path.join(".sysman-1-0.part"), "half").unwrap();

    assert_eq!(tidy(NOW).unwrap(), 1);
    assert!(!at(&path, &old).exists() && at(&path, &kept).exists() && at(&path, &used).exists());
    assert!(
        !path.join(".sysman-1-0.part").exists(),
        "what a crash left is not in the list"
    );
    assert_eq!(fs::read_to_string(&newer).unwrap(), newer_text);
    assert!(link.is_symlink());

    assert_eq!(remove_all().unwrap(), 4);
    assert!(foreign.iter().all(|name| path.join(name).exists()) && path.join(".lock").exists());
    assert_eq!(fs::read_to_string(&elsewhere).unwrap(), text);
}

#[test]
fn a_clock_that_jumped_does_not_clear_the_history() {
    let (_dir, _) = folder();
    let at_zero = saved("before the clock was set", 0);
    let ahead = saved("a year ahead", NOW + 365 * DAY);
    let now = saved("now", NOW);
    for clock in [NOW, 0, 5 * DAY, NOW + DAY] {
        assert_eq!(tidy(clock).unwrap(), 0, "{clock}");
        assert_eq!(save_at(&now, clock, || true).unwrap(), Saved::Kept);
    }
    assert_eq!(listed(), [ahead.id(), now.id(), at_zero.id()]);
}

// A firmware that lost its battery, or a virtual machine, can start in another year.
#[test]
fn a_clock_that_jumps_ahead_removes_nothing_until_it_says_the_same_on_another_day() {
    let (_dir, path) = folder();
    tidied(&path, NOW);
    let yesterday = saved("yesterday", NOW - DAY);
    let file = at(&path, &yesterday);
    for ahead in [29 * DAY, 60 * DAY, 400 * DAY] {
        assert_eq!(tidy(NOW + ahead).unwrap(), 0, "{ahead}");
        let now = talk("asked under the wrong clock", NOW + ahead);
        assert_eq!(save_at(&now, NOW + ahead + 1, || true).unwrap(), Saved::Kept);
        assert!(file.exists(), "a save removed it");
        assert_eq!(tidy(NOW + ahead + DAY / 2).unwrap(), 0, "still the same day");
        remove(now.id()).unwrap();
        assert_eq!(tidy(NOW).unwrap(), 0, "the clock is right again");
    }
    assert_eq!(tidy(NOW + 60 * DAY).unwrap(), 0);
    assert_eq!(tidy(NOW + 61 * DAY).unwrap(), 1, "so much time did pass");
    assert!(!file.exists());
}

#[test]
fn a_folder_of_before_the_note_loses_nothing_by_an_update_until_the_next_day() {
    let (_dir, path) = folder();
    let old = saved("old", NOW - 31 * DAY);
    fs::remove_file(path.join(".tidied")).unwrap();
    assert_eq!(tidy(NOW).unwrap(), 0);
    assert!(at(&path, &old).exists() && read(old.id()).is_ok());
    assert_eq!(tidy(NOW + 400 * DAY).unwrap(), 0, "one jump does not bear out another");
    assert_eq!(tidy(NOW + 401 * DAY).unwrap(), 1);
}

#[test]
fn a_clock_that_jumped_leaves_the_limit_of_number() {
    let (_dir, path) = folder();
    tidied(&path, NOW);
    let first = saved("first", NOW);
    for n in 1..=COUNT_MAX as u64 {
        fs::copy(at(&path, &first), path.join(format!("{}.json", id(NOW + n, n)))).unwrap();
    }
    assert_eq!(tidy(NOW + 60 * DAY).unwrap(), 1);
    assert_eq!(count_and_size().0, COUNT_MAX);
}

#[test]
fn one_that_was_written_under_a_wrong_clock_grows_old_too() {
    let (_dir, path) = folder();
    let ahead = saved("years ahead", NOW + 5 * 365 * DAY);
    let at_zero = saved("before the clock was set", 5 * DAY);
    written(&at(&path, &ahead), NOW + 5 * 365 * DAY);
    written(&at(&path, &at_zero), 5 * DAY);
    for days in [0, 1, 29] {
        tidied(&path, NOW + days * DAY);
        assert_eq!(tidy(NOW + days * DAY).unwrap(), 0, "{days}");
    }
    tidied(&path, NOW + 31 * DAY);
    assert_eq!(tidy(NOW + 31 * DAY).unwrap(), 2);
}

#[test]
fn a_damaged_one_goes_after_its_days_and_one_of_a_newer_sysman_stays() {
    let (_dir, path) = folder();
    let damaged = saved("damaged", NOW - DAY);
    let newer = saved("newer", NOW - DAY);
    let text = fs::read_to_string(at(&path, &damaged)).unwrap();
    fs::write(at(&path, &damaged), &text[..text.len() - 3]).unwrap();
    fs::write(at(&path, &newer), "{\"version\":2,\"all\":\"else\"}").unwrap();
    for (days, removed) in [(28, 0), (30, 1), (400, 0)] {
        tidied(&path, NOW + days * DAY);
        assert_eq!(tidy(NOW + days * DAY).unwrap(), removed, "{days}");
    }
    assert!(!at(&path, &damaged).exists() && at(&path, &newer).exists());
}

#[test]
fn what_a_newer_sysman_wrote_is_read_as_far_as_it_is_known_and_else_left_alone() {
    let (_dir, path) = folder();
    let mut talk = talk("why?", NOW);
    talk.asks[0].talk.push(line(By::User, "a line"));
    assert_eq!(keep(&talk), Saved::Kept);
    let file = at(&path, &talk);
    let text = fs::read_to_string(&file).unwrap();
    for (about, by) in [("{\"picture\":{\"of\":1}}", "\"robot\""), ("7", "{\"named\":\"x\"}")] {
        let more = text
            .replace("\"about\":\"words\"", &format!("\"about\":{about},\"mood\":\"new\""))
            .replace("\"by\":\"user\"", &format!("\"by\":{by}"));
        fs::write(&file, more).unwrap();
        let kept = read(talk.id()).unwrap();
        assert_eq!((kept.asks[0].about.clone(), kept.asks[0].talk[0].by), (None, By::Other));
        assert_eq!(kept.asks[0].talk[0].text, "a line");
    }
    let newer = text.replace("\"version\":1", "\"version\":2");
    for other in [newer.as_str(), "{ not json", "", &text[..text.len() / 2]] {
        fs::write(&file, other).unwrap();
        let all = list().unwrap();
        assert!(all.talks.is_empty() && all.broken[0].id == talk.id());
        assert!(save_at(&talk, NOW, || true).is_err() && rename(talk.id(), "x").is_err());
        assert!(read(talk.id()).is_err() && found("line").is_empty());
        assert_eq!(fs::read_to_string(&file).unwrap(), other);
        assert_eq!(count_and_size(), (1, other.len() as u64));
    }
    remove(talk.id()).unwrap();
    assert!(listed().is_empty());
}

#[test]
fn a_pipe_a_folder_or_a_link_is_named_and_nothing_waits_or_writes_through_it() {
    let (dir, path) = folder();
    let elsewhere = dir.path().join("elsewhere");
    let talks: Vec<Talk> = (0..3).map(|n| saved("x", NOW - n)).collect();
    let files: Vec<PathBuf> = talks.iter().map(|t| at(&path, t)).collect();
    fs::rename(&files[0], &elsewhere).unwrap();
    let before = fs::read_to_string(&elsewhere).unwrap();
    symlink(&elsewhere, &files[0]).unwrap();
    fs::remove_file(&files[1]).unwrap();
    let mode = rustix::fs::Mode::from_raw_mode(0o600);
    rustix::fs::mknodat(rustix::fs::CWD, &files[1], rustix::fs::FileType::Fifo, mode, 0).unwrap();
    fs::remove_file(&files[2]).unwrap();
    fs::create_dir(&files[2]).unwrap();
    let broken = list().unwrap().broken;
    assert_eq!(broken.len(), 3);
    assert!(broken[0].why.ends_with("it is a link"), "{}", broken[0].why);
    for talk in &talks {
        assert!(save_at(talk, NOW, || true).is_err() && rename(talk.id(), "y").is_err());
    }
    assert!(remove_all().is_err(), "a folder is not removed, and that is said");
    assert!(!files[0].is_symlink() && !files[1].exists() && files[2].is_dir());
    assert_eq!(fs::read_to_string(&elsewhere).unwrap(), before);

    fs::remove_file(path.join(".lock")).unwrap();
    symlink(&elsewhere, path.join(".lock")).unwrap();
    let why = save_at(&talk("z", NOW), NOW, || true).unwrap_err();
    assert!(why.contains(".lock cannot be used"), "{why}");
}

#[test]
fn only_an_id_of_our_own_becomes_a_path() {
    let (dir, path) = folder();
    let good = saved("x", NOW).id().to_owned();
    fs::copy(path.join(format!("{good}.json")), dir.path().join("sysman/x.json")).unwrap();
    let upper = good.to_uppercase();
    let others = [
        "../x",
        "x",
        "",
        "1",
        "1-2",
        "01-00000000000000ab",
        "1-+0000000000000ab",
        "1-00000000000000ab/../x",
    ];
    for id in others.into_iter().chain((upper != good).then_some(&*upper)) {
        assert!(
            read(id).is_err() && remove(id).is_err() && rename(id, "x").is_err(),
            "{id}"
        );
        let mut talk = talk("x", NOW);
        talk.id = id.into();
        assert!(save_at(&talk, NOW, || true).is_err(), "{id}");
    }
    assert!(dir.path().join("sysman/x.json").exists());
    assert_eq!(listed(), [good]);
}

#[test]
fn a_save_that_fails_says_why_and_leaves_what_was_there() {
    let (_dir, path) = folder();
    let mut open = saved("one", NOW);
    let file = at(&path, &open);
    let before = fs::read_to_string(&file).unwrap();
    open.asks.push(ask("two", NOW));
    let held = fs::File::open(path.join(".lock")).unwrap();
    held.lock().unwrap();
    let why = save_at(&open, NOW, || true).unwrap_err();
    assert!(why.contains("conversations locked for 5 seconds"), "{why}");
    drop(held);
    assert_eq!(fs::read_to_string(&file).unwrap(), before);
    assert_eq!(keep(&open), Saved::Kept, "the next one saves all of it");
    assert_eq!(read(open.id()).unwrap().asks.len(), 2);

    INSTEAD.set("/proc/sysman-asks".into());
    let why = save_at(&talk("x", NOW), NOW, || true).unwrap_err();
    assert!(why.starts_with("The conversation could not be saved: "), "{why}");
}

#[test]
fn a_full_disk_is_told_and_costs_nothing_that_was_saved() {
    const INSIDE: &str = "SYSMAN_TEST_SMALL_DISK";
    let Some(disk) = std::env::var_os(INSIDE) else {
        let unshare = || std::process::Command::new("unshare");
        if !unshare().args(["-Urm", "true"]).status().is_ok_and(|s| s.success()) {
            eprintln!("skipped: this system does not let a user make a mount namespace");
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let ran = unshare()
            .arg("-Urm")
            .arg(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "asks::tests::a_full_disk_is_told_and_costs_nothing_that_was_saved",
            ])
            .env(INSIDE, dir.path())
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&ran.stdout);
        assert!(ran.status.success() && said.contains("1 passed"), "{said}");
        return;
    };
    rustix::mount::mount(
        "tmpfs",
        &disk,
        "tmpfs",
        rustix::mount::MountFlags::empty(),
        c"size=256k",
    )
    .unwrap();
    let path = Path::new(&disk).join("asks");
    INSTEAD.set(path.clone());
    let mut open = saved("one", NOW);
    let before = open.asks.clone();
    open.asks[0].talk = vec![line(By::User, &"word ".repeat(15_000)); 5];
    let why = save_at(&open, NOW, || true).unwrap_err();
    assert_eq!(why, "The conversation could not be saved: the disk is full");
    assert_eq!(read(open.id()).unwrap().asks, before);
    let names = fs::read_dir(&path).unwrap().count();
    assert_eq!(names, 3, "the talk, the lock and the note, nothing half-written");
    open.asks[0].talk.truncate(1);
    assert_eq!(keep(&open), Saved::Kept);
}

#[test]
fn nothing_is_written_while_no_history_is_wanted() {
    let (_dir, path) = folder();
    assert!(on(), "for somebody who never chose");
    assert!(set_on(false).is_err(), "the settings of a test cannot be written");
    assert_eq!(save(&talk("x", NOW)).unwrap(), Saved::Off, "it holds until the end");
    assert!(set_on(true).is_err());
    assert!(on() && !path.exists());
    assert_eq!(tidy(NOW).unwrap() + remove_all().unwrap() + listed().len(), 0);
    assert!(!path.exists(), "nor by looking");

    let asked = std::cell::Cell::new(0);
    let turned_off_meanwhile = || asked.replace(asked.get() + 1) == 0;
    assert_eq!(save_at(&talk("x", NOW), NOW, turned_off_meanwhile).unwrap(), Saved::Off);
    assert!(listed().is_empty());
}

#[test]
fn a_talk_is_found_by_all_its_words_wherever_they_stand() {
    let (_dir, _) = folder();
    let mut one = talk("Why is the PRINTER offline?", NOW - 1);
    one.asks[0].title = Some("Größe".into());
    one.asks[0].parts.push(Part {
        title: "Log".into(),
        lines: vec!["cups \"failed\"\tto start".into()],
    });
    one.asks[0].talk.push(line(By::Assistant, "Restart it"));
    assert_eq!(keep(&one), Saved::Kept);
    let two = saved("the printer again", NOW);
    assert_eq!(found("printer"), [two.id(), one.id()]);
    assert_eq!(found("restart  GRÖSSE printer"), [] as [&str; 0]);
    for words in ["restart GRÖßE Printer log", "\"failed\" offline"] {
        assert_eq!(found(words), [one.id()], "{words}");
    }
    for words in ["printer scanner", "at_us", "assistant"] {
        assert!(found(words).is_empty(), "{words}");
    }
    assert!(search("printer", &AtomicBool::new(true)).unwrap().is_empty());
}

#[test]
#[ignore = "measures"]
fn how_long_a_full_history_takes() {
    let (_dir, _) = folder();
    let text = "The disk of this computer was full on Monday, and \"cups\" failed.\n".repeat(15);
    for n in 0..COUNT_MAX as u64 {
        let mut talk = talk(&format!("why is it slow {n}?"), NOW - n);
        for _ in 0..4 {
            let mut ask = ask("and then?", NOW - n);
            ask.talk = vec![line(By::Assistant, &text); 5];
            talk.asks.push(ask);
        }
        assert_eq!(keep(&talk), Saved::Kept);
    }
    let (count, bytes) = count_and_size();
    println!("{count} talks, {} bytes each", bytes / count as u64);
    for _ in 0..3 {
        let at = Instant::now();
        assert_eq!(list().unwrap().talks.len(), COUNT_MAX);
        let listed = at.elapsed();
        let at = Instant::now();
        assert_eq!(found("cups monday nowhere").len(), 0);
        let searched = at.elapsed();
        let more = talk("one more", NOW);
        let at = Instant::now();
        assert_eq!(keep(&more), Saved::Kept);
        println!("list {listed:?}, search {searched:?}, save {:?}", at.elapsed());
    }
}
