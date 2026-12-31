use super::super::super::{Level, totals};
use super::*;

fn warned(item: &Item, what: &str) {
    let warnings = item.handling().warnings.join(" ");
    assert_eq!(item.level, Level::YourDecision, "{item:?}");
    assert!(warnings.contains(what), "{}: {warnings}", item.id);
    assert!(item.can_tick() && Plan::of([item]).your_decision().is_some());
}

#[test]
fn what_no_program_makes_again_is_never_said_to_come_back() {
    let f = fixture();
    for (below, len) in [
        ("JetBrains/Idea2026.2/LocalHistory/changes", 10),
        ("rclone/vfs/drive/report.odt", 10),
        ("huggingface/hub/models--x/blobs/a", MB),
        ("huggingface/lerobot/me/recording", 10),
        ("huggingface/token", 10),
        ("lm-studio/models/x/y/a.gguf", MB),
        ("lm-studio/conversations/1.json", 10),
        ("cliphist/db", 10),
        ("zsh/zsh_history", 10),
        ("notes/all.sqlite", 10),
        ("work/deep/down/.git/HEAD", 10),
        ("quiet/blob", 10),
        ("yay/tool/PKGBUILD", 10),
        ("sccache/a/b/0", 10),
    ] {
        f.write(&format!("home/.cache/{below}"), len);
    }
    let all = items(&f);
    let of = |id: &str| all.iter().find(|i| i.id == id).unwrap_or_else(|| panic!("no {id}"));
    for (id, what) in [
        ("cache:JetBrains", "Local History, earlier versions"),
        ("cache:rclone", "not uploaded yet"),
        ("cache:huggingface", "recordings or settings made on this computer"),
        ("cache:lm-studio", "conversations"),
        ("cache:cliphist", "sysman does not know this one. It holds a history"),
        ("cache:zsh", "a history"),
        ("cache:notes", "a database"),
        ("cache:work", "a git repository"),
        (
            "cache:/small",
            "sysman does not know these. Most programs make such files again; some also keep",
        ),
    ] {
        warned(of(id), what);
        assert_eq!(of(id).group, super::super::super::Group::LookFirst);
    }
    for id in [
        "cache:huggingface/hub",
        "cache:lm-studio/models",
        "cache:yay",
        "cache:sccache",
    ] {
        assert_eq!((of(id).level, of(id).warning.as_ref()), (Level::Known, None), "{id}");
    }
    assert!(of("cache:yay").loses.contains("build files you changed yourself"));
    let sums = totals(&all);
    assert_eq!(sums.comes_back, of("cache:sccache").bytes.unwrap());
    let unsure = all.iter().filter(|i| i.level == Level::YourDecision);
    assert_eq!(sums.your_decision, unsure.map(|i| i.bytes.unwrap()).sum::<u64>());

    // a login beside the folders is no folder, and stays when these go
    let (done, _) = run(&f, Plan::of(&all));
    assert!(done.iter().all(|d| d.outcome == Outcome::InTrash), "{done:?}");
    assert!(f.path("home/.cache/huggingface/token").exists());
    assert!(f.path(&format!("{TRASH}/files/zsh/zsh_history")).exists());
}

#[test]
fn what_appears_in_a_known_cache_after_the_yes_is_not_moved_on_it() {
    for new in [
        "whisper/history",
        "whisper/a/b/LocalHistory/x",
        "whisper/.git/HEAD",
        "whisper/Cookies",
        "whisper/index.db",
        "thumbnails/large/shell_history",
        "editor/deep/Conversations/1",
    ] {
        let f = fixture();
        f.write("home/.cache/whisper/base.pt", MB);
        f.write("home/.cache/thumbnails/large/a.png", MB);
        f.write("home/.cache/editor/deep/blob", 30 * MB);
        let top = new.split('/').next().unwrap();
        let id = if top == "thumbnails" {
            top.into()
        } else {
            format!("cache:{top}")
        };
        let cache = item(&f, &id);
        f.write(&format!("home/.cache/{new}"), 10);
        left(&one(&f, &cache), "This was not so when sysman looked: It holds");
        assert!(f.path(&format!("home/.cache/{new}")).exists());
        // looked at again it is asked about
        warned(&item(&f, &id), "It holds");
    }
}

#[test]
fn packages_of_other_people_may_have_any_names() {
    let f = fixture();
    f.write("home/.cache/composer/files/me/history/a.zip", MB);
    f.write("home/.cache/composer/vcs/https---x.git/HEAD", 10);
    f.write("home/.npm/_cacache/content-v2/token", MB);
    for id in ["cache:composer", "dev:npm"] {
        assert_eq!(item(&f, id).level, Level::Known, "{id}");
    }
    // moved there by a setting, it is not only packages any more
    f.write("home/.cache/huggingface/token", 10);
    let mut env = f.env(&[]);
    env.vars
        .insert("PIP_CACHE_DIR".into(), f.path("home/.cache/huggingface").into());
    let found = look(&env, RULES);
    warned(found.iter().find(|i| i.id == "dev:pip").unwrap(), "a login");
}

#[test]
fn settings_and_saved_work_are_named_before_they_go() {
    let f = fixture();
    f.write("home/.xdg/notes/all", 10);
    f.write("home/.xdg/whisper/base.pt", 10);
    f.write("home/.xdg/Trash/files/old", 10);
    let here = |_: Arc<AtomicBool>| {
        let mut env = f.env(&[]);
        for name in ["XDG_CACHE_HOME", "XDG_DATA_HOME"] {
            env.vars.insert(name.into(), f.path("home/.xdg").into());
        }
        env
    };
    let found = look(&here(Arc::default()), &[caches::apps]);
    let ids: Vec<_> = found.iter().map(|i| i.id.as_str()).collect();
    assert_eq!(ids, ["cache:whisper", "cache:notes"], "the Trash is not a cache");
    warned(&found[0], "Your settings and saved work of whisper are in it.");
    warned(&found[1], "Your settings and saved work of notes are in it.");
}

/// Every way to remove, at a level that would allow it.
fn ways(item: &Item) -> Vec<Item> {
    let mut out = Vec::new();
    for removal in [
        Removal::Trash,
        Removal::Delete { why: String::new() },
        Removal::Tool {
            program: "cargo",
            words: Vec::new(),
        },
    ] {
        for level in [Level::Known, Level::YourDecision] {
            let mut one = item.clone();
            (one.removal, one.level, one.warning) = (removal.clone(), level, Some("Sure?".into()));
            out.push(one);
        }
    }
    out
}

#[test]
fn nothing_reaches_what_may_never_go() {
    let f = fixture();
    let editor = editor(&f);
    f.write("home/disk/data", 10);
    f.write(&format!("{TRASH}/files/old"), 10);
    f.write("home/.cache/thumbnails/a.png", 10);
    f.write("home/web/package.json", 10);
    f.write("home/web/node_modules/x/index.js", 2 * MB);
    let real: Vec<Item> = items(&f)
        .into_iter()
        .filter(|i| i.can_tick() && i.id != "trash")
        .collect();
    assert!(real.len() >= 3);
    let point = f.path("home/disk").display().to_string();
    let here = |_| {
        let mut env = f.env(&[]);
        env.mounts.add(
            format!("40 1 8:1 / {point} rw - ext4 /dev/sdb1 rw\n").as_bytes(),
            b"/",
            0,
            &|| false,
        );
        env
    };
    for path in [
        "home",
        "",
        "home/disk",
        "home/.cache",
        "home/.local/share",
        TRASH,
        "home/web",
        "sys",
    ] {
        let path = f.path(path);
        // nothing was judged at all
        let mut made_up = Item::new("x", "x", super::super::super::Group::ComesBack);
        made_up.paths = vec![path.clone()];
        for item in ways(&made_up) {
            assert!(!item.can_tick() && Plan::of([&item]).steps().is_empty());
        }
        for item in &real {
            for mut item in ways(item) {
                item.seen[0].id = hold::Id::at(&path).unwrap();
                item.paths = vec![path.clone()];
                for step in run_in(&f, Plan::of([&item]), &here).0 {
                    assert_eq!(step.outcome, Outcome::Left, "{path:?} {item:?} {step:?}");
                }
            }
        }
        assert!(path.exists());
    }
    let mut widened = editor.clone();
    widened.paths.push(f.path("home"));
    assert!(ways(&widened).iter().all(|i| !i.can_tick()));
    let mut held_back = real.iter().find(|i| i.level == Level::Known).unwrap().clone();
    held_back.level = Level::Never;
    assert!(!held_back.can_tick());
    // what is not sure can't be called known afterwards either
    let mut sure = editor;
    (sure.level, sure.warning) = (Level::Known, None);
    assert!(!sure.can_tick());
}

#[test]
fn nothing_begins_without_a_yes_to_exactly_that() {
    let f = fixture();
    let editor = editor(&f);
    f.write("home/.cache/whisper/base.pt", MB);
    f.write("home/.cache/other/blob", 30 * MB);
    let (known, other) = (item(&f, "cache:whisper"), item(&f, "cache:other"));
    let mut for_good = other.clone();
    for_good.removal = Removal::Delete { why: "No room.".into() };
    assert_own(&f);
    let begins = |plan: Plan, yes: Vec<Yes>| {
        let steps = plan.steps().len();
        // every look at the computer by a plan that did begin finds nothing to do
        let begun = start_with(plan, yes, |stop| {
            let mut env = Env::here(stop);
            env.vars.insert("HOME".into(), "/nowhere".into());
            env
        });
        if let Err(refused) = &begun {
            assert_eq!(refused.plan.steps().len(), steps);
        }
        begun.is_ok()
    };
    let yes = |plan: &Plan| agreed(plan);

    assert!(begins(Plan::of([&known]), vec![]));
    assert!(!begins(Plan::of([&known, &editor]), vec![]));
    assert!(!begins(Plan::of([&known, &editor]), yes(&Plan::of([&known, &editor]))));
    let plan = Plan::of([&known, &editor]);
    let said = yes(&plan);
    assert!(begins(plan, said));

    let mut plan = Plan::of([&editor]);
    let said = yes(&plan);
    plan.steps.push(Step::of(&other).unwrap());
    assert!(!begins(plan, said), "one more than was agreed to");
    let plan = Plan::of([&known]);
    let editors = yes(&Plan::of([&editor]));
    assert!(!begins(plan, editors), "a yes that nothing asked for");

    let both = || Plan::of([&editor, &for_good]);
    let plan = both();
    let to_trash = plan.your_decision().unwrap();
    assert_eq!(to_trash.asks().len(), 1);
    let said = vec![to_trash.yes()];
    assert!(!begins(plan, said), "deleted on a yes to the Trash");
    let plan = both();
    let question = plan.for_good().unwrap();
    let ask = &question.asks()[0];
    assert_eq!(
        (ask.name.as_str(), ask.bytes),
        (other.name.as_str(), other.bytes.unwrap())
    );
    assert!(question.text().contains("can't be put back"));
    let said = vec![question.yes()];
    assert!(!begins(plan, said), "moved on a yes to deleting");
    let plan = both();
    let said = vec![plan.for_good().unwrap().yes(), plan.for_good().unwrap().yes()];
    assert!(!begins(plan, said), "one yes given twice");
    let plan = both();
    let said = yes(&plan);
    assert!(begins(plan, said));
}

#[test]
fn a_running_program_is_a_warning_and_one_that_starts_later_a_reason() {
    let f = fixture();
    let editor = editor(&f);
    f.write("home/.cache/whisper/base.pt", MB);
    let open = |_| {
        let mut env = f.env(&[]);
        env.programs.names = ["editor".into(), "whisper".into()].into();
        env
    };
    let found = look(&open(Arc::<AtomicBool>::default()), RULES);
    let whisper = found.iter().find(|i| i.id == "cache:whisper").unwrap();
    assert_eq!(whisper.level, Level::Known);
    let plan = Plan::of([whisper]);
    let asked = plan.your_decision().unwrap();
    let warning = "whisper is running. Close it first, or it may lose what it is doing.";
    assert_eq!(asked.asks()[0].warnings, [warning]);
    assert_eq!(run_in(&f, plan, &open).0[0].outcome, Outcome::InTrash);
    left(&run_in(&f, Plan::of([&editor]), &open).0[0], "running now");
}

#[test]
fn what_starts_while_sysman_looks_through_a_folder_keeps_it() {
    let f = fixture();
    f.write("home/.cache/nest/a/x", 15 * MB);
    f.write("home/.cache/nest/b/x", 15 * MB);
    f.write("home/.cache/nest/uv/x", MB);
    f.write("home/web/package.json", 10);
    f.write("home/web/node_modules/x/index.js", 2 * MB);
    let with_uv = || {
        let mut env = f.env(&[]);
        env.vars
            .insert("UV_CACHE_DIR".into(), f.path("home/.cache/nest/uv").into());
        env
    };
    let found = look(&with_uv(), RULES);
    let nest = found.iter().find(|i| i.id == "cache:nest").unwrap();
    assert_eq!(nest.paths.len(), 2);
    let later = |nth: u32, change: &dyn Fn(&mut Env)| {
        let asked = std::cell::Cell::new(0);
        let here = |_| {
            asked.set(asked.get() + 1);
            let mut env = with_uv();
            if asked.get() >= nth {
                change(&mut env);
            }
            env
        };
        run_in(&f, Plan::of([nest]), &here).0.remove(0)
    };
    left(
        &later(2, &|env| env.programs.names = ["nest".into()].into()),
        "running now",
    );
    left(
        &later(2, &|env| env.programs.open = vec![f.path("home/.cache/nest")]),
        "",
    );
    let point = f.path("home/.cache/nest/a").display().to_string();
    let attach = |env: &mut Env| {
        let line = format!("40 1 8:1 / {point} rw - ext4 /dev/sdb1 rw\n");
        env.mounts.add(line.as_bytes(), b"/", 0, &|| false);
    };
    let done = later(2, &attach);
    assert_eq!(done.left[0].0, f.path("home/.cache/nest/a"));
    // the first had gone when the program started, the second was still to go
    assert!(f.path("home/.cache/nest/a/x").exists() && !f.path("home/.cache/nest/b").exists());

    let web = item(&f, &format!("build:{}", f.path("home/web/node_modules").display()));
    let asked = std::cell::Cell::new(0);
    let here = |_| {
        asked.set(asked.get() + 1);
        let mut env = f.env(&[]);
        if asked.get() == 2 {
            env.programs.open = vec![f.path("home/web")];
        }
        env
    };
    left(&run_in(&f, Plan::of([&web]), &here).0[0], "running now");
}

#[test]
fn what_is_moved_to_the_trash_is_never_emptied_with_it() {
    let f = fixture();
    throw_away(&f, "old", MB);
    let editor = editor(&f);
    let mut plan = Plan::of([&editor, &item(&f, "trash")]);
    // even when the Trash comes last
    plan.steps.reverse();
    let (done, _) = run(&f, plan);
    assert_eq!((done[0].outcome, done[1].outcome), (Outcome::InTrash, Outcome::Cleared));
    assert!(done[1].text.contains("threw away since is still there"));
    assert!(f.path(&format!("{TRASH}/files/editor/deep/blob")).exists());
}

#[test]
fn a_build_folder_with_something_of_the_person_goes_to_the_trash_and_not_through_cargo() {
    let f = fixture();
    cargo(&f, "", "");
    let id = project(&f);
    let target = "home/code/app/target";
    for made in [
        "release/libapp.rlib",
        "release/libapp.d",
        "release/.cargo-lock",
        "fast/.fingerprint/x",
        "fast/app",
        "fast/app.d",
        "x86_64-unknown-linux-musl/release/app",
        "x86_64-unknown-linux-musl/release/app.d",
        "x86_64-unknown-linux-musl/CACHEDIR.TAG",
        "debug/examples/show-12ab",
        "debug/examples/show-12ab.d",
        "debug/deps/anything",
        "doc/index.html",
        "tmp/x",
        "flycheck0/stdout",
        ".rustc_info.json",
    ] {
        f.write(&format!("{target}/{made}"), 1);
    }
    assert_eq!((item(&f, &id).warning, item(&f, &id).level), (None, Level::Known));
    for own in [
        "notes.txt",
        "criterion/base.json",
        "debug/app.db",
        "debug/examples/data.csv",
        "x86_64-unknown-linux-musl/release/settings.toml",
        "fast/results/1",
    ] {
        let file = f.write(&format!("{target}/{own}"), 1);
        let name = own.strip_suffix("/base.json").or(own.strip_suffix("/1")).unwrap_or(own);
        let app = item(&f, &id);
        warned(&app, &format!("There is something of yours in it: {name}."));
        assert_eq!(app.removal, Removal::Trash);
        fs::remove_file(&file).unwrap();
        let folder = file.parent().unwrap();
        if own.contains("base") || own.contains("results") {
            fs::remove_dir(folder).unwrap();
        }
    }
    // put in since, and each name counts, not only that there was one
    let clean = item(&f, &id);
    f.write(&format!("{target}/a.txt"), 1);
    left(&one(&f, &clean), "something of yours in it: a.txt");
    let one_told = item(&f, &id);
    f.write(&format!("{target}/b.txt"), 1);
    left(&one(&f, &one_told), "something of yours in it: b.txt");
    for name in ["c", "d"] {
        f.write(&format!("{target}/{name}"), 1);
    }
    let app = item(&f, &id);
    warned(&app, "a.txt, b.txt, c and 1 more");
    assert_eq!(one(&f, &app).outcome, Outcome::InTrash);
    assert!(f.path(&format!("{TRASH}/files/target/a.txt")).exists());
    assert!(!ran(&f).contains("clean"));
}

#[test]
fn a_program_that_something_starts_from_a_build_folder_is_named() {
    let f = fixture();
    cargo(&f, "", "");
    let id = project(&f);
    let program = f.path("home/code/app/target/debug/app");
    for (file, line) in [
        (
            "home/.config/systemd/user/app.service",
            "ExecStart=%h/code/app/target/debug/app\n".to_string(),
        ),
        (
            "sys/etc/systemd/system/x.service.d/own.conf",
            format!("ExecStart={}\n", program.display()),
        ),
        (
            "home/.local/share/applications/app.desktop",
            format!("Exec=\"{}\" %U\n", program.display()),
        ),
        (
            "home/.config/autostart/start.desktop",
            "Exec=sh -c $HOME/code/app/target/debug/app\n".into(),
        ),
        (
            "home/.local/bin/run",
            "#!/bin/sh\nexec ~/code/app/target/debug/app\n".into(),
        ),
    ] {
        f.text(file, &line);
        let name = file.rsplit('/').next().unwrap();
        warned(
            &item(&f, &id),
            &format!("A program in it is started from elsewhere: {name}."),
        );
        fs::remove_file(f.path(file)).unwrap();
    }
    // the folder of another project that begins with the same name
    f.text("home/.local/bin/other", "exec ~/code/app/target-2/app\n");
    let clean = item(&f, &id);
    assert_eq!(clean.level, Level::Known);
    fs::create_dir_all(f.path("home/.cargo/bin")).unwrap();
    symlink(&program, f.path("home/.cargo/bin/app")).unwrap();
    warned(&item(&f, &id), "started from elsewhere: app.");
    left(&one(&f, &clean), "started from elsewhere");
    assert!(program.exists());
}
