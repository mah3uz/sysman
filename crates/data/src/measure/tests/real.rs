use super::*;

fn real() -> Tools {
    Tools {
        name: "sysman-measure-test",
        shell: SHELL.into(),
        grace: Duration::from_millis(500),
        ..Tools::real()
    }
}

fn units() -> String {
    let out = Command::new("systemctl")
        .args(["--user", "list-units", "--all", "--no-legend", "--plain"])
        .arg(format!("sysman-measure-test-{}-*", std::process::id()))
        .output()
        .unwrap();
    String::from_utf8(out.stdout).unwrap()
}

fn none_left() {
    let begun = Instant::now();
    while !units().is_empty() && begun.elapsed() < SOON {
        thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(units(), "");
}

fn run(command: &str) -> (Report, Shown) {
    finished(&start_with(real(), command, Path::new("/"), Options::default()).unwrap())
}

// the reason for all of this: `time` misses what the command does not wait for
#[test]
#[ignore = "makes units of the user's own systemd"]
fn the_use_of_children_is_counted() {
    let busy = "i=0; while [ $i -lt 300000 ]; do i=$((i+1)); done";
    let (alone, _) = run(busy);
    let dir = tempfile::tempdir().unwrap();
    let flag = dir.path().join("done");
    let flag = flag.display();
    let (child, _) = run(&format!(
        "(sh -c '{busy}; : > {flag}' &); while [ ! -e {flag} ]; do sleep 0.05; done"
    ));
    let used = |r: &Report| r.runs[0].numbers.user_us.unwrap() + r.runs[0].numbers.system_us.unwrap();
    assert!(used(&alone) > 50_000, "{alone:?}");
    assert!(used(&child) * 10 > used(&alone) * 7, "{child:?} {alone:?}");

    let (big, _) = run("sh -c 'x=$(head -c 50000000 /dev/zero | tr \"\\0\" a); sleep 0.1'");
    assert!(big.runs[0].numbers.memory.unwrap() > 45_000_000, "{big:?}");
    none_left();
}

#[test]
#[ignore = "makes units of the user's own systemd"]
fn the_real_systemd_changes_nothing_in_the_command_and_its_end() {
    let (report, output) = run(AS_TYPED);
    assert_eq!(without_number(&output.first), without_number(&by_a_shell(AS_TYPED)));
    assert!(report.left.is_empty() && report.runs[0].numbers.user_us.is_ok());
    assert_eq!(run("exit 7").0.runs[0].ended, Ended::Code(7));
    assert_eq!(run("kill -9 $$").0.runs[0].ended, Ended::Signal(9));
    none_left();
}

#[test]
#[ignore = "makes units of the user's own systemd"]
fn stop_ends_the_whole_group_also_what_left_the_session() {
    let away = "trap '' TERM; setsid sh -c 'trap \"\" TERM; echo $$; while :; do sleep 0.1; done' & echo $$; while :; do sleep 0.1; done";
    let run = start_with(real(), away, Path::new("/"), Options::default()).unwrap();
    let pids = printed(&run, 2);
    run.stop();
    let (report, _) = finished(&run);
    assert_eq!(report.runs[0].ended, Ended::Stopped);
    assert!(report.runs[0].numbers.memory.is_ok(), "read before the group went");
    assert!(report.left.is_empty() && !pids.iter().any(|pid| alive(pid)));
    none_left();
}

#[test]
#[ignore = "makes units of the user's own systemd"]
fn what_outlives_the_command_keeps_running_until_it_is_ended() {
    let run = start_with(real(), "setsid sleep 60 & echo $!", Path::new("/"), Options::default()).unwrap();
    let (report, _) = finished(&run);
    assert_eq!(report.left.len(), 1, "{report:?}");
    let pid = report.left[0].pid.to_string();
    thread::sleep(Duration::from_millis(1200));
    assert!(alive(&pid));
    run.stop();
    until(&run, |event| {
        matches!(event, Event::LeftEnded(still) if still.is_empty()).then_some(())
    });
    assert!(!alive(&pid));
    none_left();
}
