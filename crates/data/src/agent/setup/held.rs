use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::super::find::{Launch, TEMPORARY};
use super::super::keep::{self, Hold, Job, Kept, Word};
use super::super::limit::{self, Power};
use super::super::message::last_words;
use super::super::talk::{self, Told};
use super::{Halt, Problem, Work, disk};

const LINE_BYTES: u64 = 1 << 20;
const TICK: Duration = Duration::from_millis(200);
const LAST_WORDS_TAKE: Duration = Duration::from_secs(1);
/// A cold start of a large program from a hard disk.
const STARTS: Duration = Duration::from_secs(120);
const BUSY_TRIES: u32 = 10;

pub(in crate::agent) struct Ended {
    /// It said what was waited for, or ended without an error.
    pub well: bool,
    pub signal: Option<i32>,
    pub said: String,
    pub late: bool,
}

enum News {
    Line(Vec<u8>),
    Word(Word),
    Gone,
}

/// A folder of its own as home, so that it finds nothing of the user and leaves nothing with them.
pub(super) fn job(
    program: &Path,
    args: Vec<String>,
    mut env: BTreeMap<String, String>,
    place: &Path,
) -> Result<Job, Problem> {
    let (home, temporary, work) = (place.join("home"), place.join("tmp"), place.join("work"));
    for folder in [&home, &temporary, &work] {
        fs::create_dir_all(folder).map_err(disk)?;
    }
    let text = |path: &Path| path.to_string_lossy().into_owned();
    for value in env.values_mut() {
        *value = value.replace(TEMPORARY, &text(&temporary));
    }
    env.insert("HOME".into(), text(&home));
    env.insert("LC_ALL".into(), "C".into());
    env.extend(["TMPDIR", "TMP", "TEMP"].map(|name| (name.to_owned(), text(&temporary))));
    Ok(Job {
        program: program.to_owned(),
        args,
        env,
        folder: work,
        hold: if limit::helps() {
            Hold::All(vec![place.to_owned()])
        } else {
            Hold::Nothing
        },
    })
}

/// Ends it, and all that it started, once `enough` is true of a line, it is stopped or the time is over.
/// Both `enough` and `meanwhile` can answer it.
pub(in crate::agent) fn run(
    job: &Job,
    say: Option<&Value>,
    mut enough: impl FnMut(&[u8], &mut File) -> bool,
    within: Duration,
    go_on: impl Fn() -> Result<(), Halt>,
    mut meanwhile: impl FnMut(&mut File),
) -> Result<Ended, Halt> {
    let Kept {
        mut keeper,
        control,
        words,
        mut stdin,
        stdout,
        stderr,
    } = keep::start(job).map_err(disk)?;
    let (tx, news) = mpsc::channel();
    let lines = tx.clone();
    thread::spawn(move || read_lines(stdout, |line| lines.send(News::Line(line)).is_ok()));
    thread::spawn(move || {
        for line in BufReader::new(words).lines().map_while(Result::ok) {
            if let Ok(word) = serde_json::from_str(&line) {
                tx.send(News::Word(word)).ok();
            }
        }
        tx.send(News::Gone).ok();
    });
    let (tx, said) = mpsc::channel();
    thread::spawn(move || tx.send(talk::read_errors(stderr)));
    if let Some(say) = say {
        writeln!(stdin, "{say}").ok();
    }
    let mut told = Told::default();
    let mut why = None;
    let mut ended = Ended {
        well: false,
        signal: None,
        said: String::new(),
        late: false,
    };
    let start = Instant::now();
    let stopped = loop {
        if let Err(halt) = go_on() {
            break Some(halt);
        }
        if start.elapsed() > within {
            ended.late = true;
            break None;
        }
        match news.recv_timeout(TICK) {
            Ok(News::Line(line)) => {
                if enough(&line, &mut stdin) {
                    ended.well = true;
                    break None;
                }
            }
            Ok(News::Word(Word::NotStarted(text))) => why = Some(text),
            Ok(News::Word(word @ Word::Over(code, signal))) => {
                told.hear(word);
                ended.signal = signal;
                ended.well = say.is_none() && code == Some(0);
                break None;
            }
            Ok(News::Word(word)) => told.hear(word),
            Ok(News::Gone) | Err(RecvTimeoutError::Disconnected) => {
                told.all = true;
                break None;
            }
            Err(RecvTimeoutError::Timeout) => meanwhile(&mut stdin),
        }
    };
    drop((stdin, control));
    let next = || match news.recv_timeout(LAST_WORDS_TAKE) {
        Ok(News::Word(word)) => Some(Some(word)),
        Ok(News::Line(_)) => Some(None),
        Ok(News::Gone) | Err(_) => None,
    };
    told.settle(&mut keeper, next, limit::held().stops(Power::WriteFiles));
    if let Some(halt) = stopped {
        return Err(halt);
    }
    ended.said = match why {
        Some(why) => why,
        None => last_words(&said.recv_timeout(LAST_WORDS_TAKE).unwrap_or_default()),
    };
    Ok(ended)
}

fn read_lines(stdout: File, take: impl Fn(Vec<u8>) -> bool) {
    let mut reader = BufReader::new(stdout);
    loop {
        let mut line = vec![];
        let read = reader.by_ref().take(LINE_BYTES).read_until(b'\n', &mut line);
        if !read.is_ok_and(|n| n > 0) || !take(line) {
            return;
        }
    }
}

/// Runs it with these arguments only, or greets it as Ask does. Neither opens a session, so nothing is paid for.
pub(super) fn starts(launch: &Launch, proof: Option<&[&str]>, place: &Path, work: &Work) -> Result<(), Halt> {
    let args = match proof {
        Some(proof) => proof.iter().map(|&a| a.to_owned()).collect(),
        None => launch.args.clone(),
    };
    let mut env = launch.env.clone();
    // for the case that it would like to sign in at once
    env.insert("NO_BROWSER".into(), "1".into());
    let job = job(&launch.program, args, env, place)?;
    let hello = json!({ "jsonrpc": "2.0", "id": 0, "method": "initialize", "params": talk::hello() });
    let answers = |line: &[u8], _: &mut File| {
        serde_json::from_slice::<Value>(line).is_ok_and(|line| line["id"] == 0 && line["result"].is_object())
    };
    let once = || match proof {
        Some(_) => run(&job, None, |_, _| false, STARTS, || work.go_on(), |_| {}),
        None => run(&job, Some(&hello), answers, STARTS, || work.go_on(), |_| {}),
    };
    let mut ended = once()?;
    for _ in 0..BUSY_TRIES {
        // A program that sysman starts at this moment can still have the new file open for writing.
        if !ended.said.contains("os error 26)") {
            break;
        }
        work.sleep(TICK)?;
        ended = once()?;
    }
    if ended.well {
        return Ok(());
    }
    Err(Problem::DoesNotStart(why(&ended)).into())
}

fn why(ended: &Ended) -> String {
    let said = &ended.said;
    let library = [
        "error while loading shared libraries: ",
        "Error loading shared library ",
    ];
    let library = library
        .iter()
        .find_map(|before| said.split_once(before)?.1.split(':').next());
    if said.contains("GLIBC") && said.contains("not found") {
        "This system is older than the program needs. A newer release of it can run it.".into()
    } else if let Some(library) = library {
        format!("The library {library} is missing. Install it with the package manager of your system, then try again.")
    } else if said.contains("os error 2)") {
        "This system can't run programs that were made for other systems.".into()
    } else if ended.signal == Some(libc::SIGILL) {
        "The processor of this computer is too old for it.".into()
    } else if ended.late {
        format!("It did not answer within {} seconds.", STARTS.as_secs())
    } else if said.is_empty() {
        "It ended at once and did not say why.".into()
    } else {
        said.clone()
    }
}

pub(super) fn paths(folders: &[PathBuf]) -> String {
    std::env::join_paths(folders)
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned()
}
