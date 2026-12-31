use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::process::Command;
use std::time::Instant;

use super::*;

mod earlier;
mod real;

const SOON: Duration = Duration::from_secs(20);
const CPU: &str = "usage_usec 30\nuser_usec 10\nsystem_usec 20\n";

struct Scene {
    dir: tempfile::TempDir,
}

impl Scene {
    /// A systemd-run that makes a folder with the given files where the kernel would make a group.
    fn new(version: u32, files: &[(&str, &str)]) -> Self {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("made")).unwrap();
        for (name, text) in files {
            fs::write(dir.path().join("made").join(name), text).unwrap();
        }
        let script = format!(
            r#"#!/bin/sh
cd_to={}
[ "$1" = --version ] && {{ echo "systemd {version} ({version}.4-1)"; exit; }}
: > "$cd_to/options"
while [ "$1" != -- ]; do
  printf '%s\n' "$1" >> "$cd_to/options"
  [ "$1" = --unit ] && unit=$2
  shift
done
shift
mkdir -p "$cd_to/groups/user"
cp -r "$cd_to/made" "$cd_to/groups/user/$unit"
ln -sfn "$cd_to/groups/user/$unit" "$cd_to/group"
echo "0::/user/$unit" > "$cd_to/own"
exec "$@"
"#,
            dir.path().display()
        );
        let scene = Self { dir };
        scene.program("systemd-run", &script);
        scene
    }

    fn whole() -> Self {
        Self::new(
            255,
            &[
                ("cpu.stat", CPU),
                ("memory.current", "4096\n"),
                ("memory.peak", "1048576\n"),
                ("memory.stat", "anon 5\nactive_file 100\ninactive_file 200\n"),
                ("memory.events", "oom 0\noom_kill 0\n"),
                ("io.stat", "8:0 rbytes=4096 wbytes=0 rios=1 wios=0\n"),
            ],
        )
    }

    fn program(&self, name: &str, script: &str) {
        let path = self.dir.path().join(name);
        fs::write(&path, script).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    }

    fn tools(&self) -> Tools {
        Tools {
            systemd_run: self.dir.path().join("systemd-run").into(),
            own_group: self.dir.path().join("own"),
            groups: self.dir.path().join("groups"),
            shell: SHELL.into(),
            name: "sysman-measure-test",
            grace: Duration::from_millis(300),
        }
    }

    fn run(&self, command: &str) -> (Report, Shown) {
        finished(&start_with(self.tools(), command, self.dir.path(), Options::default()).unwrap())
    }
}

fn no_systemd() -> Tools {
    Tools {
        systemd_run: "/nonexistent/systemd-run".into(),
        own_group: "/proc/self/cgroup".into(),
        ..Scene::whole().tools()
    }
}

fn until<T>(run: &Run, mut wanted: impl FnMut(Event) -> Option<T>) -> T {
    let begun = Instant::now();
    while begun.elapsed() < SOON {
        match run.events.try_recv() {
            Ok(event) => {
                if let Some(found) = wanted(event) {
                    return found;
                }
            }
            Err(_) => thread::sleep(Duration::from_millis(5)),
        }
    }
    panic!("it did not come");
}

fn finished(run: &Run) -> (Report, Shown) {
    let report = until(run, |event| match event {
        Event::Finished(report) => Some(report),
        _ => None,
    });
    (report, run.output())
}

fn printed(run: &Run, lines: usize) -> Vec<String> {
    until(run, |_| {
        let all: Vec<_> = run.output().first.lines().map(str::to_owned).collect();
        (all.len() >= lines).then_some(all)
    })
}

fn alive(pid: &str) -> bool {
    let stat = fs::read_to_string(format!("/proc/{pid}/stat")).unwrap_or_default();
    stat.rsplit(')')
        .next()
        .is_some_and(|rest| !rest.trim().is_empty() && !rest.starts_with(" Z"))
}

const AS_TYPED: &str = "printf '%s\\n' \"it's $((40 + 2)) $$HOME 100% %h %% \\$x ${none:-a  b}\" '$PATH \"$$\" \\'\nprintf '%s|' \"new\nline\" \\; '*' `echo é`";

fn by_a_shell(command: &str) -> String {
    let out = Command::new(SHELL).args(["-c", command]).output().unwrap();
    String::from_utf8(out.stdout).unwrap()
}

/// The number of the process differs from one shell to the next.
fn without_number(text: &str) -> String {
    let (start, rest) = text.split_once(" 42 ").unwrap_or((text, ""));
    format!("{start} 42 {}", rest.trim_start_matches(|c: char| c.is_ascii_digit()))
}

// a letter changed on the way would run another command than the one the user agreed to
#[test]
fn a_command_arrives_as_it_was_typed() {
    let scene = Scene::whole();
    let (report, output) = scene.run(AS_TYPED);
    assert_eq!(without_number(&output.first), without_number(&by_a_shell(AS_TYPED)));
    assert!(
        output
            .first
            .contains("100% %h %% $x a  b\n$PATH \"$$\" \\\nnew\nline|;|*|é|")
    );
    assert_eq!(report.runs[0].ended, Ended::Code(0));

    let options = fs::read_to_string(scene.dir.path().join("options")).unwrap();
    assert!(
        options.contains("--expand-environment=no\n"),
        "systemd-run reads `$` itself otherwise"
    );
    assert!(
        !options.contains("printf"),
        "the journal would keep the command: {options}"
    );
}

// an older systemd-run refuses an option that it does not know, and nothing would be counted there
#[test]
fn an_older_systemd_is_only_given_what_it_knows() {
    for (version, oom, expand) in [(249, false, false), (253, true, false), (254, true, true)] {
        let scene = Scene::new(version, &[("cpu.stat", CPU)]);
        scene.run("true");
        let options = fs::read_to_string(scene.dir.path().join("options")).unwrap();
        assert_eq!(options.contains("OOMPolicy"), oom, "{version}");
        assert_eq!(options.contains("--expand-environment"), expand, "{version}");
    }
}

#[test]
fn it_runs_in_the_folder_without_input_or_a_terminal_and_the_shell_takes_no_option_from_it() {
    let scene = Scene::whole();
    let (_, output) = scene.run("pwd -P; cat; (: </dev/tty) 2>/dev/null || echo none; env | grep -c _sysman");
    let folder = scene.dir.path().canonicalize().unwrap();
    assert_eq!(output.first, format!("{}\nnone\n0\n", folder.display()));
    let (report, _) = scene.run("-c 'exit 0'");
    assert_eq!(
        report.runs[0].ended,
        Ended::Code(127),
        "it is a command that does not exist"
    );
}

// a script that fails, one that was killed and one without memory are three different findings
#[test]
fn how_it_ended_is_told_exactly() {
    let scene = Scene::whole();
    let ended = |command: &str| scene.run(command).0.runs[0].ended;
    assert_eq!(ended("exit 7"), Ended::Code(7));
    assert_eq!(ended("exit 137"), Ended::Code(137), "a code is not taken for a signal");
    assert_eq!(ended("kill -9 $$"), Ended::Signal(9));
    let oom = format!(
        "echo 'oom_kill 1' > {}/group/memory.events;",
        scene.dir.path().display()
    );
    assert_eq!(ended(&format!("{oom} kill -9 $$")), Ended::OutOfMemory);
    assert_eq!(
        ended(&format!("{oom} exit 0")),
        Ended::Code(0),
        "it got over the loss of a part"
    );
}

#[test]
fn only_what_was_used_after_the_start_counts() {
    let scene = Scene::whole();
    let group = scene.dir.path().join("group");
    let (report, _) = scene.run(&format!(
        "cd {}; printf 'user_usec 1010\\nsystem_usec 520\\n' > cpu.stat; echo '8:0 rbytes=5096 wbytes=7' > io.stat",
        group.display()
    ));
    let numbers = &report.runs[0].numbers;
    assert_eq!((numbers.user_us, numbers.system_us), (Ok(1000), Ok(500)));
    assert_eq!((numbers.read, numbers.written), (Ok(1000), Ok(7)));
    assert_eq!((numbers.memory, numbers.files), (Ok(1 << 20), Ok(300)));
    let busy = report.runs[0].cores().unwrap() * report.runs[0].time.as_micros() as f64;
    assert!((busy - 1500.).abs() < 1., "{busy}");
}

// 0 bytes would be read as "it used no disk"
#[test]
fn a_number_that_is_missing_has_its_reason_and_is_not_nothing() {
    let numbers = |files: &[(&str, &str)]| Scene::new(255, files).run("true").0.runs[0].numbers.clone();
    let old = numbers(&[
        ("cpu.stat", CPU),
        ("memory.current", "1\n"),
        ("memory.stat", "anon 1\n"),
    ]);
    assert_eq!(old.user_us, Ok(0), "measured, and nothing");
    assert_eq!(old.memory, Err(Missing::OldKernel));
    assert_eq!(
        (old.read, old.written),
        (Err(Missing::NoDiskCount), Err(Missing::NoDiskCount))
    );
    assert_eq!(numbers(&[("cpu.stat", CPU)]).memory, Err(Missing::NoMemoryCount));

    let run = start_with(no_systemd(), "echo ran", Path::new("/"), Options::default()).unwrap();
    let (report, output) = finished(&run);
    assert_eq!(output.first, "ran\n", "it runs once also without systemd");
    assert_eq!(report.runs[0].numbers, Numbers::none(Missing::NoSession));
    assert_eq!(report.runs[0].cores(), Err(Missing::NoSession));
    assert!(!report.runs[0].time.is_zero());

    let scene = Scene::whole();
    let (report, _) = scene.run(&format!("rm -r {}/groups/user/*", scene.dir.path().display()));
    assert_eq!(report.runs[0].numbers, Numbers::none(Missing::Gone));
}

// in a group that is not its own, sysman would count other programs and end them at a stop
#[test]
fn a_group_with_other_programs_in_it_is_never_taken() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir_all(dir.path().join("app/x.scope")).unwrap();
    let group = |line| tree::group(dir.path(), line, "x.scope");
    assert_eq!(group("0::/app/x.scope"), Ok(dir.path().join("app/x.scope")));
    assert_eq!(group("0::/app"), Err(Missing::NoSession));
    assert_eq!(group("0::/"), Err(Missing::NoSession));
    assert_eq!(
        group("0::/other/x.scope"),
        Err(Missing::NoSession),
        "not to be seen from here"
    );
    assert_eq!(group("12:cpu,cpuacct:/app/x.scope"), Err(Missing::OldGroups));
}

#[test]
fn an_encrypted_disk_is_not_counted_twice() {
    let io = "254:0 rbytes=10 wbytes=3\n259:0 rbytes=10 wbytes=3 rios=1\n";
    assert_eq!(tree::sum(io, "rbytes=", |device| device == "254:0"), 10);
}

const STUBBORN: &str = "trap '' TERM; (trap '' TERM; echo in; while :; do sleep 0.1; done) & echo $!; echo $$; while :; do sleep 0.1; done";

// what goes on after "Stop" goes on unseen
#[test]
fn stop_ends_the_whole_tree_also_what_does_not_listen() {
    for now in [false, true] {
        let mut tools = no_systemd();
        if now {
            tools.grace = Duration::from_secs(600);
        }
        let run = start_with(tools, STUBBORN, Path::new("/"), Options::default()).unwrap();
        let pids: Vec<_> = printed(&run, 3).into_iter().filter(|line| line != "in").collect();
        assert!(pids.len() == 2 && pids.iter().all(|pid| alive(pid)), "{pids:?}");
        let asked = Instant::now();
        if now {
            run.stop_now()
        } else {
            run.stop()
        }
        let (report, _) = finished(&run);
        assert_eq!(report.runs[0].ended, Ended::Stopped);
        assert!(
            now || asked.elapsed() >= Duration::from_millis(300),
            "it is asked first"
        );
        assert!(report.left.is_empty() && !pids.iter().any(|pid| alive(pid)));
    }
}

#[test]
fn stop_does_not_end_with_the_command_when_a_child_goes_on() {
    let child = "(trap '' TERM; while :; do sleep 0.1; done) & echo $!; sleep 60";
    let run = start_with(no_systemd(), child, Path::new("/"), Options::default()).unwrap();
    let pid = printed(&run, 1).remove(0);
    thread::sleep(Duration::from_millis(100));
    run.stop();
    let (report, _) = finished(&run);
    assert!(report.left.is_empty() && !alive(&pid));
}

#[test]
fn a_command_that_listens_can_end_in_its_own_way() {
    let run = start_with(
        no_systemd(),
        "trap 'echo saved; exit 3' TERM; echo up; while :; do sleep 0.05; done",
        Path::new("/"),
        Options {
            runs: 5,
            ..Options::default()
        },
    )
    .unwrap();
    printed(&run, 1);
    run.stop();
    let (report, output) = finished(&run);
    assert_eq!(output.first, "up\nsaved\n");
    assert_eq!(
        (report.runs.len(), report.cut.as_deref()),
        (1, Some("You stopped it.")),
        "no next run"
    );
}

#[test]
fn closing_the_view_ends_the_command() {
    let run = start_with(no_systemd(), STUBBORN, Path::new("/"), Options::default()).unwrap();
    let pids = printed(&run, 3);
    drop(run);
    let begun = Instant::now();
    while pids.iter().any(|pid| alive(pid)) && begun.elapsed() < SOON {
        thread::sleep(Duration::from_millis(5));
    }
    assert!(!pids.iter().any(|pid| alive(pid)));
}

// a server that a script starts on purpose is the user's to end
#[test]
fn what_outlives_the_command_is_told_and_ended_only_when_asked() {
    let options = Options {
        runs: 3,
        ..Options::default()
    };
    let start = || start_with(no_systemd(), "sleep 60 & echo $!", Path::new("/"), options).unwrap();
    let run = start();
    let (report, output) = finished(&run);
    let pid = output.first.trim().to_owned();
    assert_eq!(report.runs[0].ended, Ended::Code(0));
    assert!(
        report.runs[0].time < Duration::from_secs(5),
        "the time is that of the command"
    );
    let left: Vec<_> = report
        .left
        .iter()
        .map(|p| (p.pid.to_string(), p.name.as_str()))
        .collect();
    assert_eq!(left, [(pid.clone(), "sleep")]);
    assert!(
        report.runs.len() == 1 && report.cut.is_some(),
        "it would disturb the next run"
    );
    assert!(alive(&pid));
    run.stop();
    let still = until(&run, |event| match event {
        Event::LeftEnded(still) => Some(still),
        _ => None,
    });
    assert!(still.is_empty() && !alive(&pid));

    let run = start();
    let pid = finished(&run).1.first.trim().to_owned();
    drop(run);
    thread::sleep(Duration::from_millis(100));
    assert!(alive(&pid));
    Command::new("kill").arg(&pid).status().unwrap();
}

// a crash of sysman must not leave a command behind that nobody sees
#[test]
fn when_sysman_is_gone_the_command_ends() {
    let (asks, inbox) = mpsc::channel();
    let job = Job {
        tools: no_systemd(),
        command: "echo $$; exec sleep 60".into(),
        folder: "/".into(),
        runs: 1,
        warm_up: false,
        output: Arc::default(),
        events: async_channel::unbounded().0,
        asks,
        inbox,
    };
    let mut child = job.starter("sysman-measure-test-gone.scope", false).spawn().unwrap();
    use std::io::Write;
    let mut go = child.stdin.take().unwrap();
    go.write_all(b"\n").unwrap();
    thread::sleep(Duration::from_millis(200));
    assert!(child.try_wait().unwrap().is_none(), "it runs while sysman is there");
    drop(go);
    let begun = Instant::now();
    while child.try_wait().unwrap().is_none() {
        if begun.elapsed() > SOON {
            child.kill().unwrap();
            panic!("it went on");
        }
        thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn a_stop_before_it_began_means_it_never_runs() {
    let scene = Scene::whole();
    scene.program("systemd-run", "#!/bin/sh\n[ \"$1\" = --version ] || exec sleep 60\n");
    let run = start_with(scene.tools(), "touch ran", scene.dir.path(), Options::default()).unwrap();
    thread::sleep(Duration::from_millis(100));
    run.stop();
    let (report, _) = finished(&run);
    assert!(report.runs.is_empty() && report.cut.is_some());
    assert!(!scene.dir.path().join("ran").exists());
}

// a build prints for hours, and sysman has to stay small
#[test]
fn of_too_much_output_the_beginning_and_the_end_are_kept_and_the_rest_is_counted() {
    let (_, output) =
        Scene::whole().run("i=0; echo begin; head -c 3000000 /dev/zero | tr '\\0' 'x' | fold -w 99; echo; echo end");
    assert!(output.first.starts_with("begin\nxxx") && output.last.ends_with("x\nend\n"));
    assert!(output.first.len() <= 64 << 10 && output.last.len() <= 64 << 10);
    let shown = (output.first.len() + output.last.len()) as u64;
    let lines = (output.first.lines().count() + output.last.lines().count()) as u64;
    let all = 6 + 3_000_000 + 3_000_000 / 99 + 1 + 4;
    assert_eq!(output.skipped_bytes + shown, all);
    assert_eq!(output.skipped_lines + lines, 3_000_000 / 99 + 3);
}

#[test]
fn what_it_prints_cannot_act_on_the_text_around_it() {
    let (_, output) =
        Scene::whole().run("printf '\\033[31mred\\033[0m a\\007\\010b \\342\\200\\256c\\n'; echo err >&2");
    assert_eq!(output.first, "red ab c\nerr\n");
}

#[test]
fn a_command_is_run_as_often_as_asked_after_one_that_does_not_count() {
    let scene = Scene::whole();
    let options = Options { runs: 3, warm_up: true };
    let run = start_with(scene.tools(), "echo x >> count", scene.dir.path(), options).unwrap();
    let mut started = Vec::new();
    let report = until(&run, |event| match event {
        Event::Started { run, of, warm_up } => {
            started.push((run, of, warm_up));
            None
        }
        Event::Finished(report) => Some(report),
        _ => None,
    });
    assert_eq!(started, [(1, 3, true), (1, 3, false), (2, 3, false), (3, 3, false)]);
    assert!(report.warm_up.is_some() && report.runs.len() == 3 && report.cut.is_none());
    assert_eq!(
        fs::read_to_string(scene.dir.path().join("count")).unwrap(),
        "x\nx\nx\nx\n"
    );
}

#[test]
fn a_password_prompt_is_foreseen() {
    for command in [
        "sudo make install",
        "make && sudo -n x",
        "A=1 /usr/bin/sudo x",
        "(doas x)",
        "true\nsu -c x",
    ] {
        assert!(advice(command).is_some_and(|text| text.contains("fail")), "{command}");
    }
    assert!(advice("pkexec x").is_some_and(|text| !text.contains("fail")));
    for command in ["make", "echo sudo", "cat sudo.txt", "subl x"] {
        assert_eq!(advice(command), None, "{command}");
    }
}

#[test]
fn what_cannot_be_run_is_refused_with_a_reason() {
    let refused =
        |command, folder: &str| start_with(no_systemd(), command, Path::new(folder), Options::default()).err();
    assert!(refused(" \n", "/").is_some());
    assert!(refused("a\0b", "/").is_some());
    assert!(refused("true", "/nonexistent").is_some_and(|why| why.contains("/nonexistent")));
    assert_eq!(shell(Some("/usr/bin/nologin".into())), Path::new(SHELL));
    assert_eq!(shell(Some("zsh".into())), Path::new(SHELL));
}

// the line is there to check sysman by, so it has to run the very same command
#[test]
fn the_line_for_a_terminal_runs_the_same_command() {
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().join("it's $here");
    fs::create_dir(&folder).unwrap();
    let line = command_with(Path::new(SHELL), AS_TYPED, &folder);
    let scene = Scene::whole();
    // the service manager makes one `$` of two
    scene.program(
        "systemd-run",
        r#"#!/bin/sh
while [ "$1" != -- ]; do case $1 in --working-directory=*) cd "${1#*=}" && pwd;; esac; shift; done
exec "$2" "$3" "$(printf '%s' "$4" | sed 's/\$\$/$/g')"
"#,
    );
    let path = format!("{}:{}", scene.dir.path().display(), std::env::var("PATH").unwrap());
    let out = Command::new(SHELL)
        .args(["-c", &line])
        .env("PATH", path)
        .output()
        .unwrap();
    let want = format!("{}\n{}", folder.display(), by_a_shell(AS_TYPED));
    assert_eq!(
        without_number(&String::from_utf8_lossy(&out.stdout)),
        without_number(&want)
    );
}

// a link, another program or an assistant that could reach it would run commands in the user's name
#[test]
fn nothing_but_a_view_can_start_a_command() {
    fn look(folder: &Path, found: &mut Vec<PathBuf>) {
        for entry in fs::read_dir(folder).unwrap().flatten() {
            let path = entry.path();
            if path.is_dir() {
                look(&path, found);
            } else if fs::read_to_string(&path).is_ok_and(|text| {
                text.contains("data::measure")
                    || text.contains("crate::measure")
                    || text.contains("measure::start")
                    || text.contains("measure::{")
            }) {
                found.push(path);
            }
        }
    }
    let data = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let app = data.join("../../sysman/src");
    let mut found = Vec::new();
    look(&data, &mut found);
    look(&app, &mut found);
    found.retain(|path| !path.starts_with(data.join("measure")) && !path.starts_with(app.join("screens")));
    assert_eq!(found, Vec::<PathBuf>::new());
}
