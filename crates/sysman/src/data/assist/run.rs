use std::collections::BTreeMap;
use std::env;
use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read};
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use sysman_config::xdg;

use super::act::{Command, Line};
use super::rights::Reach;
use super::text::{Masker, Tail};
use crate::data::agent::find;
use crate::data::agent::keep::{self, Hold, Job, KEEPER_TAKES, Kept, Word};
use crate::data::agent::message::plain;
use crate::data::agent::talk::Told;
use crate::data::agent::{Power, held};

pub(super) const LONGEST: Duration = Duration::from_secs(600);
const OUTPUT_BYTES: usize = 64 * 1024;
const LINE_BYTES: u64 = 16 * 1024;
const TICK: Duration = Duration::from_millis(100);
const LAST_WORDS_TAKE: Duration = Duration::from_secs(1);
const SHELLS: [&str; 3] = ["/bin/bash", "/usr/bin/bash", "/bin/sh"];
/// No such socket: what asks the system over it can put up a password window, which nobody could tell from a true one.
const NO_SYSTEM_BUS: &str = "unix:path=/dev/null/closed";
const SYSTEM_BUS: &str = "/run/dbus/system_bus_socket";
/// They only tell the names of users. An account that is not in `/etc/passwd` can't use `ssh` without them.
const NAMES_OF_USERS: [&str; 3] = [
    "/run/systemd/userdb/io.systemd.Multiplexer",
    "/run/nscd/socket",
    "/var/lib/sss/pipes/nss",
];

/// The way to the user's session, which an agent never gets. Names that hold keys are not among them.
const SESSION: &[&str] = &[
    "XDG_RUNTIME_DIR",
    "DBUS_SESSION_BUS_ADDRESS",
    "XDG_CURRENT_DESKTOP",
    "XDG_SESSION_TYPE",
    "XDG_SESSION_ID",
    "XDG_DATA_DIRS",
    "XDG_CONFIG_DIRS",
    "WAYLAND_DISPLAY",
    "DISPLAY",
    "XAUTHORITY",
    "HYPRLAND_INSTANCE_SIGNATURE",
    "SWAYSOCK",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum End {
    Code(i32),
    Signal(i32),
    TookTooLong,
    Stopped,
    NotStarted(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outcome {
    pub end: End,
    /// Without passwords, and only the end of a long one.
    pub output: String,
    pub cut: bool,
    /// Nothing that it started runs any more. When false, something may, as always when it asked another program.
    pub gone: bool,
}

impl Outcome {
    pub fn not_started(why: impl Into<String>) -> Self {
        Self {
            end: End::NotStarted(why.into()),
            output: String::new(),
            cut: false,
            gone: true,
        }
    }
}

struct Shared {
    control: Mutex<Option<File>>,
    stopped: AtomicBool,
}

impl Shared {
    fn close(&self) -> bool {
        let control = self.control.lock().unwrap_or_else(PoisonError::into_inner).take();
        control.is_some()
    }

    fn closed(&self) -> bool {
        self.control.lock().unwrap_or_else(PoisonError::into_inner).is_none()
    }
}

/// A command that runs. Dropping it ends the command and everything that it started.
pub(super) struct Running {
    shared: Arc<Shared>,
    pub keeper: i32,
}

impl Running {
    pub fn stop(&self) {
        self.shared.stopped.store(true, Ordering::Relaxed);
        self.shared.close();
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        self.stop();
    }
}

/// What a command finds around it.
pub(super) struct Around {
    pub folders: Vec<PathBuf>,
    /// Those of `folders` that belong to root. A program that gets a socket comes from one of them.
    pub kept_folders: Vec<PathBuf>,
    pub variables: Vec<(OsString, OsString)>,
    pub system_bus: PathBuf,
    /// The kernel keeps a command from every socket that is not opened to it.
    pub held: bool,
}

impl Around {
    pub fn here(writable: &[PathBuf]) -> Self {
        let folders = folders(writable);
        let of_root = |folder: &&PathBuf| {
            let real = folder.canonicalize().and_then(|real| real.metadata());
            real.is_ok_and(|real| real.uid() == 0)
        };
        Self {
            kept_folders: folders.iter().filter(of_root).cloned().collect(),
            folders,
            variables: env::vars_os().collect(),
            system_bus: SYSTEM_BUS.into(),
            held: held().stops(Power::AskPrograms),
        }
    }

    fn sockets(&self, reach: Reach, env: &BTreeMap<String, String>) -> Vec<PathBuf> {
        let runtime = env.get("XDG_RUNTIME_DIR").map(PathBuf::from);
        let below = |names: &[&str]| {
            let runtime = runtime.iter();
            runtime
                .flat_map(|folder| names.iter().map(|name| folder.join(name)))
                .collect()
        };
        let mut open = match reach {
            Reach::Own => vec![],
            Reach::SystemBus => vec![self.system_bus.clone()],
            Reach::UserServices => below(&["systemd/private"]),
            Reach::Pulse => below(&["pulse/native"]),
            Reach::Pipewire => below(&["pipewire-0", "pipewire-0-manager"]),
            Reach::SessionBus => {
                let named = env.get("DBUS_SESSION_BUS_ADDRESS").and_then(|address| {
                    let path = address
                        .split([';', ','])
                        .find_map(|part| part.strip_prefix("unix:path="))?;
                    Some(vec![path.into()])
                });
                named.unwrap_or_else(|| below(&["bus"]))
            }
        };
        open.extend(NAMES_OF_USERS.map(PathBuf::from));
        open
    }
}

/// Where programs are looked for: not where the agent could have put one under a usual name.
pub(super) fn folders(writable: &[PathBuf]) -> Vec<PathBuf> {
    let home = env::home_dir().unwrap_or_default();
    find::folders(&env::var_os("PATH").unwrap_or_default(), &home)
        .into_iter()
        .filter(|folder| !within(folder, writable))
        .collect()
}

pub(super) fn within(path: &Path, writable: &[PathBuf]) -> bool {
    // What is not there yet could still be put there, so the way to it counts.
    let real = path
        .ancestors()
        .find_map(|above| {
            let real = above.canonicalize().ok()?;
            Some(path.strip_prefix(above).map_or(real.clone(), |below| real.join(below)))
        })
        .unwrap_or_else(|| path.to_owned());
    writable
        .iter()
        .any(|place| real.starts_with(place) || place.canonicalize().is_ok_and(|place| real.starts_with(place)))
}

pub(super) fn shell() -> &'static str {
    SHELLS
        .into_iter()
        .find(|shell| Path::new(shell).exists())
        .unwrap_or("/bin/sh")
}

fn variables(
    all: impl IntoIterator<Item = (OsString, OsString)>,
    folders: &[PathBuf],
    system_bus: Option<&Path>,
) -> BTreeMap<String, String> {
    let session: Vec<_> = SESSION.iter().map(|&name| name.to_owned()).collect();
    let mut env = find::environment(all, &session);
    let path = env::join_paths(folders).unwrap_or_default();
    env.insert("PATH".into(), path.to_string_lossy().into_owned());
    let system_bus = system_bus.map_or(NO_SYSTEM_BUS.into(), |bus| format!("unix:path={}", bus.display()));
    env.insert("DBUS_SYSTEM_BUS_ADDRESS".into(), system_bus);
    env
}

/// An empty folder that takes no files, so that a relative name can neither hit nor leave anything.
struct Nowhere(PathBuf);

impl Nowhere {
    fn make() -> std::io::Result<Self> {
        static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let state = if cfg!(test) {
            env::temp_dir()
        } else {
            xdg("XDG_STATE_HOME", ".local/state")
        };
        let runs = state.join("sysman/runs");
        fs::DirBuilder::new().recursive(true).mode(0o700).create(&runs)?;
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
        let next = NEXT.fetch_add(1, Ordering::Relaxed);
        let folder = runs.join(format!("{}-{}-{next}", now.as_nanos(), std::process::id()));
        fs::DirBuilder::new().mode(0o500).create(&folder)?;
        Ok(Self(folder))
    }
}

impl Drop for Nowhere {
    fn drop(&mut self) {
        fs::remove_dir(&self.0).ok();
    }
}

/// Runs it as the user, held by a keeper of its own that ends all of it. `done` is called once, on another thread.
pub(super) fn start(
    command: &Command,
    reach: Reach,
    around: &Around,
    longest: Duration,
    done: impl FnOnce(Outcome) + Send + 'static,
) -> Option<Running> {
    let nowhere = match Nowhere::make() {
        Ok(nowhere) => nowhere,
        Err(e) => {
            done(Outcome::not_started(e.to_string()));
            return None;
        }
    };
    let folders = if reach == Reach::Own {
        &around.folders
    } else {
        &around.kept_folders
    };
    let (program, args) = match &command.line {
        Line::Shell(text) => (shell().into(), vec!["-c".into(), "--".into(), text.clone()]),
        Line::Words(words) => (found(&words[0], folders), words[1..].to_vec()),
    };
    let system_bus = (reach == Reach::SystemBus).then_some(around.system_bus.as_path());
    let env = variables(around.variables.iter().cloned(), folders, system_bus);
    let job = Job {
        program,
        args,
        hold: if around.held {
            Hold::Sockets(around.sockets(reach, &env))
        } else {
            Hold::Nothing
        },
        env,
        folder: command.folder.clone().unwrap_or_else(|| nowhere.0.clone()),
    };
    let kept = match keep::start(&job) {
        Ok(kept) => kept,
        Err(e) => {
            done(Outcome::not_started(e.to_string()));
            return None;
        }
    };
    let Kept {
        mut keeper,
        control,
        words,
        stdin,
        stdout,
        stderr,
    } = kept;
    drop(stdin);
    let shared = Arc::new(Shared {
        control: Mutex::new(Some(control)),
        stopped: AtomicBool::new(false),
    });
    let running = Running {
        shared: shared.clone(),
        keeper: keeper.id() as i32,
    };
    let (tx, heard) = mpsc::channel::<Word>();
    thread::spawn(move || {
        for line in BufReader::new(words).lines().map_while(Result::ok) {
            if let Ok(word) = serde_json::from_str(&line) {
                tx.send(word).ok();
            }
        }
    });
    let output = Arc::new(Mutex::new(Tail::default()));
    let (tx, read) = mpsc::channel::<()>();
    for stream in [stdout, stderr] {
        let (output, tx) = (output.clone(), tx.clone());
        thread::spawn(move || {
            collect(stream, &output);
            drop(tx);
        });
    }
    drop(tx);
    thread::spawn(move || {
        let _nowhere = nowhere;
        let started = Instant::now();
        let mut told = Told::default();
        let mut not_started = None;
        let mut late = false;
        let mut closed = None;
        loop {
            match heard.recv_timeout(TICK) {
                Ok(Word::NotStarted(why)) => not_started = Some(why),
                Ok(word) => told.hear(word),
                Err(RecvTimeoutError::Disconnected) => break,
                Err(RecvTimeoutError::Timeout) => {}
            }
            if closed.is_none() && shared.closed() {
                closed = Some(Instant::now());
            } else if closed.is_none() && told.over.is_none() && started.elapsed() >= longest {
                late = shared.close();
            }
            if closed.is_some_and(|at| at.elapsed() > KEEPER_TAKES) {
                break;
            }
        }
        shared.close();
        told.settle(
            &mut keeper,
            || heard.recv_timeout(LAST_WORDS_TAKE).ok().map(Some),
            false,
        );
        // Both ends of the pipes are closed by now, unless something got away with them.
        read.recv_timeout(LAST_WORDS_TAKE).ok();
        let end = match (not_started, told.over) {
            (Some(why), _) => End::NotStarted(why),
            _ if late => End::TookTooLong,
            (_, Some((Some(code), _))) => End::Code(code),
            _ if shared.stopped.load(Ordering::Relaxed) => End::Stopped,
            (_, over) => End::Signal(over.and_then(|o| o.1).unwrap_or(libc::SIGKILL)),
        };
        let output = output.lock().unwrap_or_else(PoisonError::into_inner);
        done(Outcome {
            end,
            output: output.text().trim_end().to_owned(),
            cut: output.cut,
            gone: told.gone && !reach.asks_others(),
        });
    });
    Some(running)
}

fn found(program: &str, folders: &[PathBuf]) -> PathBuf {
    if program.contains('/') {
        return program.into();
    }
    let place = folders.iter().map(|folder| folder.join(program));
    // A name that is nowhere stays a path, so that it is not looked for anywhere else.
    place
        .into_iter()
        .find(|file| file.is_file())
        .unwrap_or_else(|| Path::new("/nowhere").join(program))
}

fn collect(stream: File, output: &Mutex<Tail>) {
    let mut reader = BufReader::new(stream);
    let mut masker = Masker::default();
    let mut line = vec![];
    let keep = |text: &str| {
        if !text.is_empty() {
            let mut output = output.lock().unwrap_or_else(PoisonError::into_inner);
            output.push(text, OUTPUT_BYTES);
        }
    };
    loop {
        line.clear();
        let read = reader.by_ref().take(LINE_BYTES).read_until(b'\n', &mut line);
        if !read.is_ok_and(|n| n > 0) {
            break;
        }
        keep(&masker.push(&plain(&String::from_utf8_lossy(&line))));
    }
    let rest = masker.rest();
    if !rest.is_empty() {
        keep(&(rest + "\n"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::os::linux::net::SocketAddrExt;
    use std::os::unix::net::{SocketAddr, UnixListener, UnixStream};

    const LONG: Duration = Duration::from_secs(60);

    fn shell_line(text: &str) -> Command {
        Command {
            line: Line::Shell(text.into()),
            folder: None,
        }
    }

    fn all_folders() -> Vec<PathBuf> {
        vec!["/usr/bin".into(), "/bin".into()]
    }

    fn begin(command: &Command, longest: Duration) -> (Option<Running>, mpsc::Receiver<Outcome>) {
        let (tx, rx) = mpsc::channel();
        let running = start(command, Reach::Own, &around(), longest, move |outcome| {
            tx.send(outcome).unwrap();
        });
        (running, rx)
    }

    fn around() -> Around {
        Around {
            folders: all_folders(),
            kept_folders: all_folders(),
            variables: env::vars_os().filter(|(name, _)| !is_session(name)).collect(),
            system_bus: "/nowhere/bus".into(),
            held: held().stops(Power::AskPrograms),
        }
    }

    fn is_session(name: &OsString) -> bool {
        name.to_str().is_none_or(|name| SESSION.contains(&name))
    }

    fn outcome(command: &Command) -> Outcome {
        let (_running, rx) = begin(command, LONG);
        rx.recv_timeout(LONG).unwrap()
    }

    fn alive(pid: &str) -> bool {
        Path::new("/proc").join(pid.trim()).exists()
    }

    #[test]
    fn a_shell_line_runs_as_written_and_words_never_meet_a_shell() {
        let done = outcome(&shell_line("printf '%s|' \"a  b\" $((1+1)); echo bad >&2; exit 3"));
        assert_eq!(done.end, End::Code(3));
        assert!(
            done.output.contains("a  b|2|") && done.output.contains("bad"),
            "{done:?}"
        );
        assert!(done.gone && !done.cut);
        let odd = outcome(&shell_line("-x; echo here")).output;
        assert!(
            odd.lines().any(|line| line == "here"),
            "it is no option of the shell: {odd}"
        );

        let words = ["printf", "%s", "$HOME; echo `id` *"].map(str::to_owned).to_vec();
        let words = Command {
            line: Line::Words(words),
            folder: None,
        };
        assert_eq!(outcome(&words).output, "$HOME; echo `id` *");
    }

    #[test]
    fn it_has_no_more_rights_no_keys_and_no_way_to_a_password_window() {
        let done = outcome(&shell_line(
            "grep NoNewPrivs /proc/self/status; env; pwd; ls -A; touch x; echo end",
        ));
        let line = |name: &str| done.output.lines().find(|l| l.starts_with(name)).map(str::to_owned);
        assert!(
            line("NoNewPrivs").unwrap().ends_with('1'),
            "sudo and the like give nothing"
        );
        assert_eq!(
            line("DBUS_SYSTEM_BUS_ADDRESS").unwrap(),
            format!("DBUS_SYSTEM_BUS_ADDRESS={NO_SYSTEM_BUS}")
        );
        assert!(
            done.output.contains("sysman/runs/"),
            "it starts in none of the user's folders"
        );
        assert!(
            done.output.contains("Permission denied"),
            "and leaves nothing there: {done:?}"
        );
        let names = [
            "PATH",
            "HOME",
            "GITHUB_TOKEN",
            "BASH_ENV",
            "LD_PRELOAD",
            "SSH_AUTH_SOCK",
            "DISPLAY",
        ];
        let all = names.map(|name| (OsString::from(name), OsString::from("x")));
        let given: Vec<_> = variables(all, &all_folders(), Some(Path::new("/bus")))
            .into_iter()
            .collect();
        assert_eq!(
            given,
            [
                ("DBUS_SYSTEM_BUS_ADDRESS", "unix:path=/bus"),
                ("DISPLAY", "x"),
                ("HOME", "x"),
                ("PATH", "/usr/bin:/bin"),
            ]
            .map(|(n, v)| (n.into(), v.into()))
        );
    }

    /// Run by the tests below as a program inside a command.
    #[test]
    fn reaches() {
        let Some(sockets) = env::var_os("SYSMAN_TEST_REACH") else {
            return;
        };
        let own = tempfile::tempdir().unwrap();
        let own = own.path().join("own");
        let _own = UnixListener::bind(&own).unwrap();
        for socket in env::split_paths(&sockets).chain([own]) {
            let reached = match socket.to_str().unwrap().strip_prefix('@') {
                Some(name) => UnixStream::connect_addr(&SocketAddr::from_abstract_name(name).unwrap()),
                None => UnixStream::connect(&socket),
            };
            if reached.is_ok() {
                println!("reached {}", socket.file_name().unwrap().display());
            }
        }
    }

    fn reached(reach: Reach, held: bool) -> Vec<String> {
        let place = tempfile::tempdir().unwrap();
        for folder in ["pulse", "systemd"] {
            fs::create_dir(place.path().join(folder)).unwrap();
        }
        let names = [
            "bus",
            "docker.sock",
            "pipewire-0",
            "pulse/native",
            "system_bus",
            "systemd/private",
            "wayland-1",
        ];
        let sockets = names.map(|name| place.path().join(name));
        let _listen = sockets.each_ref().map(|socket| UnixListener::bind(socket).unwrap());
        let hidden = format!("{}/hidden", place.path().display());
        let _hidden = UnixListener::bind_addr(&SocketAddr::from_abstract_name(&hidden).unwrap()).unwrap();
        let all = env::join_paths(sockets.iter().cloned().chain([format!("@{hidden}").into()])).unwrap();
        let runtime = place.path().as_os_str().to_owned();
        let around = Around {
            system_bus: place.path().join("system_bus"),
            variables: vec![("XDG_RUNTIME_DIR".into(), runtime)],
            held,
            ..around()
        };
        let line = shell_line(&format!(
            "SYSMAN_TEST_REACH={} {} --exact data::assist::run::tests::reaches --nocapture",
            all.display(),
            env::current_exe().unwrap().display()
        ));
        let (tx, rx) = mpsc::channel();
        let _running = start(&line, reach, &around, LONG, move |outcome| tx.send(outcome).unwrap());
        let done = rx.recv_timeout(LONG).unwrap();
        assert_eq!(done.end, End::Code(0), "{done:?}");
        assert_eq!(done.gone, !reach.asks_others(), "what it asked for goes on elsewhere");
        let reached = done.output.lines().filter_map(|line| line.split_once("reached "));
        let mut reached: Vec<_> = reached.map(|(_, name)| name.to_owned()).collect();
        reached.sort();
        reached
    }

    #[test]
    fn a_command_reaches_only_the_socket_that_was_opened_and_its_own() {
        if held().stops(Power::AskPrograms) {
            for (reach, open) in [
                (Reach::Own, None),
                (Reach::SystemBus, Some("system_bus")),
                (Reach::SessionBus, Some("bus")),
                (Reach::UserServices, Some("private")),
                (Reach::Pulse, Some("native")),
                (Reach::Pipewire, Some("pipewire-0")),
            ] {
                let mut expected: Vec<_> = open.into_iter().chain(["own"]).collect();
                expected.sort_unstable();
                assert_eq!(
                    reached(reach, true),
                    expected,
                    "a service outside would do anything for it"
                );
            }
        }
        assert_eq!(
            reached(Reach::Own, false).len(),
            9,
            "without the hold all of them answer"
        );
    }

    #[test]
    fn a_command_whose_sockets_are_held_still_writes_and_moves_files_anywhere() {
        let place = tempfile::tempdir().unwrap();
        let line = format!(
            "cd {} && mkdir a b && echo 1 > a/x && mv a/x b/y && ln b/y a/z && mv b c && mv c a/c && echo 2 >> a/z && \
             ln -s z a/s && rm a/z && cat a/c/y",
            place.path().display()
        );
        let done = outcome(&shell_line(&line));
        assert_eq!((done.end, done.output.as_str()), (End::Code(0), "1\n2"));
    }

    #[test]
    fn ordinary_commands_work_without_the_sockets() {
        use std::io::Write;
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        thread::spawn(move || {
            let mut stream = listener.accept().unwrap().0;
            let mut request = BufReader::new(stream.try_clone().unwrap()).lines();
            while request.next().is_some_and(|line| !line.unwrap().is_empty()) {}
            stream
                .write_all(b"HTTP/1.0 200 OK\r\nContent-Length: 4\r\n\r\nhere")
                .unwrap();
        });
        let done = outcome(&shell_line(&format!("curl -s --noproxy '*' http://localhost:{port}/")));
        assert_eq!(done.output, "here", "names are looked up over a socket first: {done:?}");
        let place = tempfile::tempdir().unwrap();
        let line = format!(
            "cd {} && git init -q && touch x && git status --short",
            place.path().display()
        );
        assert_eq!(outcome(&shell_line(&line)).output, "?? x");
        let me = outcome(&shell_line("id -un")).output;
        assert_eq!(me.lines().count(), 1, "{me}");
    }

    #[test]
    fn output_is_bounded_and_without_secrets() {
        let done = outcome(&shell_line(
            "echo password=hunter2; seq 200000; printf 'password=hunt'; sleep 0.2; echo er2; echo last",
        ));
        assert!(done.cut && done.output.len() <= OUTPUT_BYTES);
        assert!(done.output.ends_with("last"));
        assert!(
            !done.output.contains("er2"),
            "{}",
            &done.output[done.output.len() - 60..]
        );
    }

    #[test]
    fn nothing_that_a_command_started_outlives_it() {
        let done = outcome(&shell_line("setsid sleep 1000 >/dev/null 2>&1 & echo $!"));
        assert_eq!(done.end, End::Code(0));
        assert!(done.gone);
        assert!(!alive(&done.output), "{done:?}");
    }

    #[test]
    fn a_command_ends_when_its_time_is_over_or_it_is_stopped_or_dropped() {
        let line = shell_line("trap '' TERM; echo $$; sleep 1000");
        let (_running, rx) = begin(&line, Duration::from_millis(500));
        let done = rx.recv_timeout(LONG).unwrap();
        assert_eq!(done.end, End::TookTooLong);
        assert!(done.gone && !alive(&done.output));

        for drops in [false, true] {
            let (running, rx) = begin(&line, LONG);
            let running = running.unwrap();
            thread::sleep(Duration::from_millis(300));
            assert!(rx.try_recv().is_err());
            let kept = if drops {
                drop(running);
                None
            } else {
                running.stop();
                Some(running)
            };
            let done = rx.recv_timeout(LONG).unwrap();
            assert_eq!(done.end, End::Stopped);
            assert!(done.gone && !alive(&done.output));
            drop(kept);
        }
    }

    #[test]
    fn a_program_that_is_nowhere_is_said_not_to_have_started() {
        let words = Command {
            line: Line::Words(vec!["no-such-program".into()]),
            folder: None,
        };
        assert!(matches!(outcome(&words).end, End::NotStarted(_)));
    }

    #[test]
    fn a_program_that_the_agent_could_have_put_there_is_not_looked_for() {
        let home = tempfile::tempdir().unwrap();
        let own = home.path().join("own");
        fs::create_dir_all(own.join("bin")).unwrap();
        std::os::unix::fs::symlink(own.join("bin"), home.path().join("link")).unwrap();
        assert!(within(&home.path().join("link"), std::slice::from_ref(&own)));
        assert!(!within(&home.path().join("own2"), &[own]));
    }
}
