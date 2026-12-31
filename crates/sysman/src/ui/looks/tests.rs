use super::*;
use crate::data::desktop::parse_entry;
use schema::processes::Process;

/// An index of apps, each the text of a `.desktop` file.
fn apps(entries: &[&str]) -> IconIndex {
    let mut by_name = HashMap::new();
    for text in entries {
        let Some(entry) = parse_entry(&format!("[Desktop Entry]\n{text}\n")) else {
            continue;
        };
        for key in entry.keys {
            by_name.entry(key).or_insert_with(|| PathBuf::from(&entry.icon));
        }
    }
    IconIndex::of(by_name)
}

fn card(shown: &Shown) -> &'static str {
    match shown {
        Shown::Card(look) => look.mark,
        other => panic!("no card but {other:?}"),
    }
}

fn icon(name: &str) -> Shown {
    Shown::Icon(name.into())
}

#[test]
fn a_known_program_has_its_card_then_an_app_its_icon_then_neither() {
    let index = apps(&[
        "Exec=firefox %u\nIcon=themed-firefox",
        "Exec=/opt/draw/draw-app\nIcon=draw",
    ]);
    let of = |comm: &str, cmdline: &str| index.program(Program::new(comm, cmdline));
    assert_eq!(
        card(&of("firefox", "/usr/lib/firefox/firefox")),
        "firefox",
        "the icon theme must not change what looks the same in every app"
    );
    assert_eq!(of("draw-app", "/opt/draw/draw-app --new"), icon("draw"));
    assert_eq!(of("own-tool", "/home/me/own-tool"), Shown::Nothing);
    assert_eq!(
        card(&of("nginx", "nginx: worker process")),
        "nginx",
        "its state is not part of its name"
    );
    assert_eq!(card(&of("zsh", "-zsh")), "shell", "a login shell");
}

#[test]
fn an_app_run_by_a_runtime_is_the_app_and_a_script_is_the_runtime() {
    let index = apps(&[
        "Exec=paint-studio %F\nIcon=paint",
        "Exec=python3 /opt/notes/main.py %U\nIcon=notes",
        "Exec=sh -c \"exec something\"\nIcon=wrong",
        "Exec=gimp %U\nIcon=themed-gimp",
        "Exec=electron99 %u\nIcon=electron-itself",
    ]);
    let of = |comm: &str, cmdline: &str| index.program(Program::new(comm, cmdline));
    let electron = "/usr/lib/electron39/electron";
    assert_eq!(
        of("electron", &format!("{electron} /usr/lib/paint-studio/app.asar --flag")),
        icon("paint")
    );
    assert_eq!(
        of(
            "electron",
            &format!("{electron} --type=renderer --app-path=/usr/lib/paint-studio/resources/app.asar")
        ),
        icon("paint"),
        "its helpers belong to it"
    );
    assert_eq!(of("python3", "/usr/bin/python3 /usr/bin/paint-studio"), icon("paint"));
    assert_eq!(
        of("paint-studio", "/bin/sh /home/me/start"),
        icon("paint"),
        "by the name it gave itself"
    );
    assert_eq!(of("python3", "python3 /opt/notes/main.py"), icon("notes"));
    assert_eq!(
        card(&of("sh", "/bin/sh /usr/bin/gimp")),
        "gimp",
        "an app that has a card shows it"
    );

    assert_eq!(
        card(&of("python3", "python3 /home/me/main.py")),
        "python",
        "one app written in Python must not lend its icon to every script"
    );
    assert_eq!(
        card(&of("sh", "sh -c paint-studio")),
        "shell",
        "a line of code is not a file"
    );
    assert_eq!(card(&of("electron", electron)), "electron");
    assert_eq!(of("electron99", "electron99"), icon("electron-itself"));
}

#[test]
fn a_cut_name_is_known_only_where_one_look_begins_with_it() {
    let index = apps(&[
        "Exec=picture-organizer\nIcon=pictures",
        "Exec=long-name-of-a-player\nIcon=player",
        "Exec=long-name-of-a-painter\nIcon=painter",
    ]);
    let of = |comm: &str, cmdline: &str| index.program(Program::new(comm, cmdline));
    let cut = &"systemd-journald"[..KEPT];
    assert_eq!(card(&of(cut, "")), "sys-log", "the kernel kept 15 bytes of it");
    let kept = cut_names(&[
        ("own-name-of-an-editor", "editor", 1),
        ("own-name-of-an-editor-helper", "editor", 1),
        ("own-name-of-a-player", "player", 1),
        ("own-name-of-a-painter", "painter", 1),
        ("own-name-of-a-plotter", "player", 1),
    ]);
    assert!(kept["own-name-of-an-"].is_some(), "both look the same");
    assert_eq!(kept["own-name-of-a-p"], None, "the same for cards");
    assert_eq!(of("picture-organiz", ""), icon("pictures"));
    assert_eq!(of("long-name-of-a-", ""), Shown::Nothing, "either would be a guess");
    assert_eq!(
        of("long-name-of-a-", "/usr/bin/long-name-of-a-player"),
        icon("player"),
        "the command line has the whole name"
    );
    assert_eq!(
        of(cut, "/opt/own/systemd-journal-of-my-own"),
        Shown::Nothing,
        "the whole name is another one"
    );
    assert_eq!(
        card(&of(
            "input-remapper-",
            "/usr/bin/python3 /usr/bin/input-remapper-service"
        )),
        "sys-input"
    );
}

#[test]
fn a_part_of_a_name_is_no_reason_for_a_look() {
    let index = apps(&["Exec=draw\nIcon=draw"]);
    for name in [
        "git-of-mine",
        "my-git",
        "gi",
        "firefox-helper-x",
        "draw-things",
        "dra",
        "bash.old",
    ] {
        assert_eq!(index.program(Program::new(name, name)), Shown::Nothing, "{name}");
        assert_eq!(index.service(&format!("{name}.service")), Shown::Nothing, "{name}");
    }
}

#[test]
fn a_kernel_thread_is_the_kernels_and_a_program_without_a_command_line_is_not() {
    let index = IconIndex::default();
    let live = |pid, ppid, comm: &str| Process {
        pid,
        ppid,
        comm: comm.into(),
        ..Process::default()
    };
    assert_eq!(
        card(&index.program((&live(77, 2, "kworker/3:1-events")).into())),
        "sys-kernel"
    );
    assert_eq!(
        card(&index.program((&live(90, 2, "kswapd0")).into())),
        "sys-memory",
        "known by name"
    );
    assert_eq!(
        index.program((&live(500, 41, "own-tool")).into()),
        Shown::Nothing,
        "one that has ended and waits for its parent has no command line either"
    );
    assert_eq!(
        card(&index.program(Program::recorded("kworker/3:1", None))),
        "sys-kernel"
    );
    assert_eq!(
        index.program(Program::recorded("own-tool", Some("own-tool"))),
        Shown::Nothing
    );
}

#[test]
fn a_service_is_known_by_its_units_name_and_other_units_are_not_programs() {
    let index = apps(&["Exec=sync-tool\nIcon=sync"]);
    let mark = |unit: &str| card(&index.service(unit));
    assert_eq!(mark("cups.service"), "sys-print", "its program is called cupsd");
    assert_eq!(index.program(Program::new("bluetooth", "")), Shown::Nothing);
    assert_eq!(
        mark("bluetooth.service"),
        "bluetooth",
        "its program is called bluetoothd"
    );
    assert_eq!(mark("bluetooth"), "bluetooth", "listed without its kind");
    assert_eq!(mark("postgresql@16-main.service"), "postgresql", "one of a template");
    assert_eq!(mark("docker.socket"), "docker");
    assert_eq!(index.service("sync-tool.service"), icon("sync"));
    for unit in ["docker.mount", "bluetooth.target", "git.slice", "docker.scope"] {
        assert_eq!(
            index.service(unit),
            Shown::Nothing,
            "{unit} is a name for something else"
        );
    }
}

#[test]
fn every_listed_name_has_the_look_the_crate_gives_it() {
    for (name, mark, colour) in appmarks::PROGRAMS {
        let look = look(name).unwrap();
        assert_eq!((look.mark, look.colour), (mark, colour), "{name}");
    }
}

#[test]
fn a_line_that_runs_several_programs_has_the_look_of_none_of_them() {
    // a crontab line often only asks something first, and the program after it does the work
    let run = |command| Program::run_by(command).map(|p| (p.comm, p.cmdline));
    assert_eq!(
        run("/usr/bin/restic backup /home"),
        Some(("restic", "/usr/bin/restic backup /home"))
    );
    assert_eq!(run("env LANG=C git gc"), Some(("git", "git gc")));
    assert_eq!(
        run("\"/opt/git tools/sync\" --all"),
        Some(("sync", "")),
        "not the look of git"
    );
    assert_eq!(run("test -x /usr/bin/git && docker prune"), None);
    assert_eq!(run("curl https://example.org | bash"), None);
}
