use std::ffi::{OsStr, OsString};
use std::fs;
use std::io::{self, Read};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::{Duration, Instant};

use rustix::process::{Pid, Resource, Signal, getrlimit, kill_process_group, setrlimit};
use serde_json::Value;

use super::hold::{STOPPED, Stop};
use super::{Env, find_files::shown, own, plain_file, small_file};

const ANSWER: u64 = 16 << 20;
const SAID: u64 = 16 << 10;
const POLL: Duration = Duration::from_millis(10);
const GRACE: Duration = Duration::from_secs(5);
/// A project can name a file without an end as its own, which cargo reads whole.
const MEMORY: u64 = 2 << 30;
/// Written by cargo into every build folder it makes.
const TAG: &[u8] = b"Signature: 8a477f597d28d172789f06886806bc55";
const ELSEWHERE: [&str; 3] = ["CARGO_TARGET_DIR", "CARGO_BUILD_TARGET_DIR", "CARGO_BUILD_BUILD_DIR"];

pub(super) fn words(folder: &Path) -> Vec<OsString> {
    let manifest = folder.with_file_name("Cargo.toml");
    let words: [&OsStr; 6] = [
        "clean".as_ref(),
        "--offline".as_ref(),
        "--manifest-path".as_ref(),
        manifest.as_os_str(),
        "--target-dir".as_ref(),
        folder.as_os_str(),
    ];
    words.map(OsStr::to_owned).to_vec()
}

pub(super) fn of_project(folder: &Path) -> bool {
    fs::symlink_metadata(folder.with_file_name("Cargo.toml")).is_ok_and(|m| m.is_file())
}

/// Whether cargo itself can clean this folder and nothing else goes with it.
pub(super) fn check(env: &Env, folder: &Path, stop: &Stop) -> Result<(), String> {
    let project = folder.parent().ok_or("It has no project.")?;
    let manifest = project.join("Cargo.toml");
    if !of_project(folder) {
        return Err("Its project file, Cargo.toml, is no longer beside it.".into());
    }
    let mut start = Vec::new();
    let tag = folder.join("CACHEDIR.TAG");
    if fs::symlink_metadata(&tag).is_ok_and(|m| m.is_file())
        && let Ok(Some(file)) = plain_file(&tag)
    {
        let _ = file.take(TAG.len() as u64).read_to_end(&mut start);
    }
    if start != TAG {
        return Err("Nothing in it says that cargo made it.".into());
    }
    if let Some(own) = own::look(env, folder).text() {
        return Err(own);
    }
    for name in ELSEWHERE {
        if let Some(value) = env.vars.get(name)
            && Path::new(value) != folder
        {
            return Err(format!("{name} is set, so cargo keeps build files in another folder."));
        }
    }
    let home = env.vars.get("CARGO_HOME").map(PathBuf::from);
    let home = home.or_else(|| Some(Path::new(env.vars.get("HOME")?).join(".cargo")));
    let above = project.ancestors().map(|dir| dir.join(".cargo"));
    for dir in above.chain(home) {
        for name in ["config.toml", "config"] {
            settings(&dir.join(name), folder)?;
        }
    }
    asked(env, folder, project, &manifest, stop)
}

fn settings(file: &Path, folder: &Path) -> Result<(), String> {
    let unclear = || format!("The cargo settings in {} can't be understood.", shown(file));
    let text = match small_file(file) {
        Ok(text) => text.and_then(|t| String::from_utf8(t).ok()).ok_or_else(unclear)?,
        Err(e) if [io::ErrorKind::NotFound, io::ErrorKind::NotADirectory].contains(&e.kind()) => return Ok(()),
        Err(_) => return Err(unclear()),
    };
    let set: toml::Table = text.parse().map_err(|_| unclear())?;
    if set.contains_key("include") {
        return Err(format!("{} takes settings from other files.", shown(file)));
    }
    let build = set.get("build").and_then(toml::Value::as_table);
    for key in ["target-dir", "build-dir"] {
        let Some(value) = build.and_then(|b| b.get(key)) else {
            continue;
        };
        let base = file.parent().and_then(Path::parent);
        let named = value.as_str().zip(base).map(|(value, base)| base.join(value));
        if named.as_deref() != Some(folder) {
            return Err(format!(
                "{} makes cargo keep build files in another folder.",
                shown(file)
            ));
        }
    }
    Ok(())
}

fn asked(env: &Env, folder: &Path, project: &Path, manifest: &Path, stop: &Stop) -> Result<(), String> {
    let args = ["metadata", "--no-deps", "--offline", "--format-version", "1"].map(OsString::from);
    let args = args.into_iter().chain(["--manifest-path".into(), manifest.into()]);
    let ran = run(env, project, &args.collect::<Vec<_>>(), stop)?;
    if !ran.ok {
        return Err(format!("cargo can't read the project. {}", ran.said).trim_end().into());
    }
    let answer: Value =
        serde_json::from_slice(&ran.stdout).map_err(|_| "What cargo says of the project can't be understood.")?;
    let named = |key: &str| answer[key].as_str().map(Path::new);
    match named("workspace_root") {
        Some(root) if root == project => {}
        Some(root) => {
            return Err(format!(
                "It is part of the project in {}, which keeps the build files.",
                shown(root)
            ));
        }
        None => return Err("What cargo says of the project can't be understood.".into()),
    }
    // older versions have no build folder of its own to name
    let build = answer.get("build_directory").is_none() || named("build_directory") == Some(folder);
    if named("target_directory") != Some(folder) || !build {
        return Err("cargo keeps the build files of this project in another folder.".into());
    }
    Ok(())
}

pub(super) struct Ended {
    pub ok: bool,
    stdout: Vec<u8>,
    pub said: String,
}

pub(super) fn run(env: &Env, project: &Path, args: &[OsString], stop: &Stop) -> Result<Ended, String> {
    stop.check()?;
    let program = env.program("cargo").ok_or("cargo, which cleans it, was not found.")?;
    if fs::canonicalize(&program).is_ok_and(|p| p.starts_with(project)) {
        return Err("The cargo that would run is a file of the project itself.".into());
    }
    let mut command = Command::new(program);
    command
        .args(args)
        .env_clear()
        .envs(
            env.vars
                .iter()
                .filter(|(k, _)| !k.starts_with("CARGO_") || *k == "CARGO_HOME"),
        )
        .env("LC_ALL", "C")
        .env("RUSTUP_AUTO_INSTALL", "0")
        // from inside the project, its settings could name programs of its own to run
        .current_dir("/")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0);
    unsafe {
        command.pre_exec(|| {
            let mut limit = getrlimit(Resource::As);
            let most = limit.maximum.map_or(MEMORY, |max| max.min(MEMORY));
            (limit.current, limit.maximum) = (Some(most), Some(most));
            Ok(setrlimit(Resource::As, limit)?)
        });
    }
    let mut child = command.spawn().map_err(|_| "cargo could not be run.")?;
    let stdout = drain(child.stdout.take(), ANSWER);
    let stderr = drain(child.stderr.take(), SAID);
    let status = wait(&mut child, stop)?;
    // something it started may still hold the pipes
    let read = |from: Receiver<Vec<u8>>| from.recv_timeout(GRACE).unwrap_or_default();
    Ok(Ended {
        ok: status.success(),
        stdout: read(stdout),
        said: complaint(&read(stderr)),
    })
}

/// Reads to the end so that the program never waits, and keeps the first `limit` bytes.
fn drain(from: Option<impl Read + Send + 'static>, limit: u64) -> Receiver<Vec<u8>> {
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let Some(mut from) = from else { return };
        let mut kept = Vec::new();
        let _ = from.by_ref().take(limit).read_to_end(&mut kept);
        let _ = io::copy(&mut from, &mut io::sink());
        let _ = tx.send(kept);
    });
    rx
}

fn wait(child: &mut Child, stop: &Stop) -> Result<ExitStatus, String> {
    loop {
        if let Some(status) = child.try_wait().map_err(|_| "cargo was lost sight of.")? {
            return Ok(status);
        }
        if stop.cancelled() || Instant::now() >= stop.until {
            break;
        }
        thread::sleep(POLL);
    }
    let group = Pid::from_child(child);
    for signal in [Signal::TERM, Signal::KILL] {
        let _ = kill_process_group(group, signal);
        let asked = Instant::now();
        while asked.elapsed() < GRACE {
            if !matches!(child.try_wait(), Ok(None)) {
                return Err(if stop.cancelled() {
                    STOPPED.into()
                } else {
                    "cargo took too long and was ended.".into()
                });
            }
            thread::sleep(POLL);
        }
    }
    Err("cargo does not end; it may still be at work.".into())
}

fn complaint(bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(bytes);
    let mut lines = text.lines().map(str::trim).filter(|l| !l.is_empty());
    let first = lines.clone().find(|l| l.starts_with("error")).or_else(|| lines.next());
    shown(first.unwrap_or_default()).chars().take(300).collect()
}
