use super::super::history::*;
use super::*;
use std::os::unix::fs::PermissionsExt;

fn measured(at_us: u64, millis: u64) -> Measured {
    let number = |n| Ok(n);
    Measured {
        at_us,
        time: Duration::from_millis(millis),
        slept: Duration::ZERO,
        ended: Ended::Code(0),
        numbers: Numbers {
            user_us: number(millis * 900),
            system_us: number(millis * 100),
            memory: number(50 << 20),
            files: number(0),
            read: Err(Missing::NoDiskCount),
            written: number(0),
        },
    }
}

fn kept(command: &str, millis: &[u64]) -> Kept {
    let report = Report {
        runs: millis.iter().map(|&ms| measured(1000, ms)).collect(),
        ..Report::default()
    };
    Kept::of(command, Path::new("/src"), &report).unwrap()
}

fn history() -> (tempfile::TempDir, History) {
    let dir = tempfile::tempdir().unwrap();
    let history = History::at(dir.path().join("sysman/measured.jsonl"));
    (dir, history)
}

#[test]
fn the_middle_is_not_moved_by_one_slow_run() {
    let run = kept("make", &[100, 900, 104, 102]);
    assert_eq!(
        run.time,
        Spread {
            least: 100_000,
            middle: 103_000,
            most: 900_000
        }
    );
    assert!(run.uneven());
    assert!(!kept("make", &[100, 104, 102]).uneven());
    assert_eq!(run.read, Err(Missing::NoDiskCount), "a missing number stays missing");
}

// "3% faster" about runs that differ by 10% would send a person after nothing
#[test]
fn a_difference_within_the_spread_is_called_the_same() {
    let time = |now: &[u64], before: &[u64]| compare(&kept("x", now), &kept("x", before)).differences.remove(0);
    let same = time(&[100, 105, 110], &[108, 112, 118]);
    assert!(
        same.within_spread && same.words.starts_with("About the same"),
        "{same:?}"
    );
    let faster = time(&[100, 101, 102], &[200, 202, 204]);
    assert!(!faster.within_spread);
    assert_eq!(faster.words, "50% less: 101 ms, 202 ms before");
    assert_eq!(faster.percent.map(f64::round), Some(-50.));
    assert!(time(&[100], &[108]).within_spread, "one run alone says little");
    assert_eq!(time(&[300], &[100]).words, "200% more: 300 ms, 100 ms before");
}

#[test]
fn a_comparison_says_what_makes_it_weak() {
    let now = kept("x", &[100, 101]);
    assert_eq!(compare(&now, &now).cautions, Vec::<String>::new());
    let mut other = now.clone();
    other.ended = Ended::Code(2);
    assert!(compare(&now, &other).cautions[0].contains("code 2"));
    let mut cold = now.clone();
    let all = |n| {
        Ok(Spread {
            least: n,
            middle: n,
            most: n,
        })
    };
    (cold.memory, cold.files) = (all(500 << 20), all(450 << 20));
    assert!(
        compare(&now, &cold).cautions[0].contains("files"),
        "a warm cache is no saving"
    );
    let read = &compare(&now, &now).differences[3];
    assert!(read.percent.is_none() && read.words.contains(Missing::NoDiskCount.words()));
    assert!(!compare(&now, &kept("x", &[1, 5])).cautions.is_empty());
}

// the file outlives the terminal in which such a command would have been forgotten
#[test]
fn no_password_gets_into_the_history() {
    let (_dir, history) = history();
    let secrets = [
        "mysql -uroot -phunter2 shop",
        "cd /src\nmysql -uroot -phunter2 shop",
        "cd /src &&\n  PGPASSWORD=hunter2 psql",
        "curl -u me:hunter2 \\\n  https://h/",
        "app --password 'two\nhunter2 words'",
        "git clone https://me:hunter2@h/x",
    ];
    for command in secrets {
        let run = kept(command, &[5]);
        assert!(!run.whole, "{command}: it cannot be run again from here");
        history.add(run).unwrap();
    }
    let text = fs::read_to_string(&history.path).unwrap();
    assert!(!text.contains("hunter2"), "{text}");
    let plain = "for i in 1 2; do\n  echo \"$i 100%\"\ndone";
    assert!(kept(plain, &[5]).whole && kept(plain, &[5]).command == plain);
}

#[test]
fn the_history_is_for_its_owner_alone_and_keeps_only_the_newest() {
    let (_dir, history) = history();
    assert_eq!(history.read(), Ok(vec![]));
    for i in 0..MOST_KEPT + 5 {
        history.add(kept(&format!("run {i}"), &[5])).unwrap();
    }
    let all = history.read().unwrap();
    assert_eq!(all.len(), MOST_KEPT);
    assert_eq!(
        all[0].command,
        format!("run {}", MOST_KEPT + 4),
        "of the same moment, each has its own number"
    );
    assert_eq!(fs::metadata(&history.path).unwrap().permissions().mode() & 0o777, 0o600);
    let names = fs::read_dir(history.path.parent().unwrap()).unwrap().count();
    assert_eq!(names, 1, "no unfinished file stays");

    let rest = history.remove(all[1].id).unwrap();
    assert!(rest.len() == MOST_KEPT - 1 && rest[1] == all[2]);
    assert_eq!(history.remove_all(), Ok(vec![]));
    assert_eq!(fs::read(&history.path).unwrap(), b"");
}

// one bad line must cost neither the others nor the next run
#[test]
fn a_damaged_history_gives_what_is_still_good() {
    let (_dir, history) = history();
    history.add(kept("first", &[5])).unwrap();
    history.add(kept("second", &[5])).unwrap();
    let mut text = fs::read(&history.path).unwrap();
    let half = text.len() / 4;
    text.extend_from_within(..half);
    text.extend(b"\n\xff\xfe\0\n{\"id\":1}\n");
    fs::write(&history.path, text).unwrap();
    let names = |all: Vec<Kept>| all.into_iter().map(|k| k.command).collect::<Vec<_>>();
    assert_eq!(names(history.read().unwrap()), ["second", "first"]);
    assert_eq!(
        names(history.add(kept("third", &[5])).unwrap()),
        ["third", "second", "first"]
    );
}

#[test]
fn a_history_that_cannot_be_read_is_not_written_over() {
    let (_dir, history) = history();
    fs::create_dir_all(&history.path).unwrap();
    assert!(history.read().is_err());
    assert!(history.add(kept("x", &[5])).is_err());
    assert!(history.path.is_dir());
}

#[test]
fn two_at_once_lose_no_run() {
    let (_dir, history) = history();
    thread::scope(|scope| {
        for i in 0..4 {
            let history = &history;
            scope.spawn(move || {
                for n in 0..5 {
                    history.add(kept(&format!("{i} {n}"), &[5])).unwrap();
                }
            });
        }
    });
    assert_eq!(history.read().unwrap().len(), 20);
}

// an undo that made an old run the newest would compare the next one with the wrong run
#[test]
fn a_run_that_is_put_back_has_its_old_place() {
    let (_dir, history) = history();
    for ms in [1, 2, 3] {
        history.add(kept(&format!("run {ms}"), &[ms])).unwrap();
    }
    let all = history.read().unwrap();
    history.remove(all[1].id).unwrap();
    assert_eq!(history.put_back(all[1].clone(), 1).unwrap(), all);
    assert_eq!(history.put_back(all[1].clone(), 1).unwrap(), all, "once is enough");
    history.remove_all().unwrap();
    assert_eq!(history.put_back(all[2].clone(), 2).unwrap(), all[2..]);
}
