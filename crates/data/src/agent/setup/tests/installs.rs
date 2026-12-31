use std::os::unix::fs::PermissionsExt;
use std::sync::mpsc::Receiver;
use std::time::Instant;

use tempfile::TempDir;

use super::super::catalogue::{Archives, Packages};
use super::*;
use crate::agent::find::look;
use crate::agent::tests::{PATIENCE, launch};
use crate::agent::{Agent, Event, Talk};
use crate::testing::write_program;

const NOTHING: [&str; 0] = [];
const OPENCODE: &str = "#!/bin/sh\necho 2.7.0\n";
const CLAUDE: &str = "#!/bin/sh\necho '2.1.400 (Claude Code)'\n";
const GREETS: &str = "read -r line\necho '{\"id\":0,\"result\":{}}'\nwhile read -r line; do :; done\n";
/// A shell in place of a runtime: it runs the script it is given.
const NODE: &str = "#!/bin/sh\n[ \"$1\" = --version ] && echo v24.1.0 && exit\nexec /bin/sh \"$@\"\n";
/// Makes a connector that only answers when it is told of the right program, and writes down what npm was given.
const NPM: &str = r#"#!/bin/sh
env > env.txt
echo "$@" > args.txt
mkdir -p node_modules
case "$*" in
    *--omit=optional*) echo '[ -x "$CLAUDE_CODE_EXECUTABLE$CODEX_PATH" ] || exit 5' ;;
    *) echo '[ -z "$CLAUDE_CODE_EXECUTABLE$CODEX_PATH" ] || exit 6' ;;
esac > node_modules/entry.js
cat >> node_modules/entry.js <<'END'
read -r line
echo '{"id":0,"result":{}}'
while read -r line; do :; done
END
"#;

struct Home {
    dir: TempDir,
    now: Mutex<Option<Work>>,
}

impl Home {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("bin")).unwrap();
        Self {
            dir,
            now: Mutex::new(None),
        }
    }

    fn with_claude_and_node() -> Self {
        let home = Self::new();
        home.own("claude", CLAUDE);
        home.own("node", NODE);
        home.own("npm", NPM);
        home
    }

    fn root(&self) -> PathBuf {
        self.dir.path().join("assistants")
    }

    /// One of the user's own programs.
    fn own(&self, name: &str, text: &str) -> PathBuf {
        let file = self.dir.path().join("bin").join(name);
        write_program(&file, text);
        file
    }

    fn ground(&self, offered: Offered) -> Ground {
        self.with_node(offered, [None; 4])
    }

    fn with_node(&self, offered: Offered, node: Archives) -> Ground {
        Ground {
            root: self.root(),
            catalogue: Catalogue {
                offered: Box::leak(Box::new([offered])),
                node: ("24.24.0", node),
            },
            here: Some(0),
            folders: vec![self.dir.path().join("bin")],
            held: Held::under(9),
            client,
            free: |_| Some(u64::MAX),
        }
    }

    fn start(&self, ground: Ground) -> Outcome {
        let name = ground.catalogue.offered[0].name;
        ground.start(name, &self.now).unwrap().wait()
    }

    /// Each version there is, and whatever else is beside them.
    fn left(&self) -> Vec<String> {
        let entries = |folder: &Path| -> Vec<PathBuf> {
            let entries = fs::read_dir(folder).into_iter().flatten().flatten();
            entries.map(|e| e.path()).collect()
        };
        let root = self.root();
        let mut all = vec![];
        for top in entries(&root).into_iter().filter(|top| !top.ends_with(".lock")) {
            let below = entries(&top);
            all.extend(if below.is_empty() { vec![top] } else { below });
        }
        let mut all: Vec<_> = all
            .iter()
            .map(|path| path.strip_prefix(&root).unwrap().to_str().unwrap().to_owned())
            .collect();
        all.sort();
        all
    }

    /// An earlier version, as sysman put it there.
    fn earlier(&self) -> PathBuf {
        let folder = self.root().join("opencode/2.6.0");
        fs::create_dir_all(&folder).unwrap();
        write_program(&folder.join("opencode"), "#!/bin/sh\necho 2.6.0\n");
        placed::complete(&folder, &Note::Program("opencode".into())).unwrap();
        folder
    }
}

fn opencode(archive: Archive) -> Offered {
    Offered {
        name: "OpenCode",
        maker: "Anomaly",
        id: "opencode",
        version: "2.7.0",
        program: Some(("opencode", [Some(archive); 4])),
        packages: None,
        proof: &["--version"],
    }
}

const PACKAGES: Packages = Packages {
    list: "{}",
    lock: "{\"lock\":1}",
    entry: "node_modules/entry.js",
    bytes: (10, 20),
    whole: Some((1000, 2000)),
};

fn claude(program: Option<Archive>) -> Offered {
    Offered {
        name: "Claude",
        maker: "Anthropic",
        id: "claude",
        version: "0.120.1",
        program: program.map(|archive| ("claude-agent-acp", [Some(archive); 4])),
        packages: Some(PACKAGES),
        proof: &["--cli", "--version"],
    }
}

fn codex() -> Offered {
    Offered {
        name: "Codex",
        id: "codex",
        version: "2.18.0",
        ..claude(None)
    }
}

fn packed(program: &str) -> Vec<u8> {
    Packer::new().file("opencode", 0o755, program).done()
}

fn served(program: &str) -> (Server, Offered) {
    let content = packed(program);
    let server = Server::of(content.clone());
    let offered = opencode(archive(server.url, &content));
    (server, offered)
}

fn node_with(npm: &str) -> (Server, Archives) {
    let content = Packer::new()
        .file("node-v24/bin/node", 0o755, NODE)
        .file("node-v24/bin/npm", 0o755, npm)
        .done();
    let server = Server::of(content.clone());
    let mut node = archive(server.url, &content);
    node.strip = 1;
    (server, [Some(node); 4])
}

fn offer(ground: &Ground) -> Offer {
    ground.offers().remove(0)
}

fn found(ground: &Ground, name: &str) -> Agent {
    let agents = look(&ground.folders, &ground.held, Some(ASK), &ground.root);
    agents.into_iter().find(|agent| agent.name == name).unwrap()
}

fn launched(ground: &Ground, name: &str) -> Launch {
    found(ground, name).hosting.unwrap()
}

#[test]
fn one_click_installs_it_ready_to_use_and_removing_leaves_the_users_own() {
    let home = Home::new();
    let own = home.own("gemini", "#!/bin/sh\n");
    let (_server, offered) = served(OPENCODE);
    let ground = home.ground(offered);
    let before = offer(&ground);
    assert_eq!(before.step, Step::Install);
    let download = before.download.unwrap();
    assert!(download.parts[0].from == "127.0.0.1" && download.bytes() > 0);
    assert!(!home.root().exists(), "looking changes nothing");

    assert_eq!(home.start(home.ground(offered)), Outcome::Done);
    let after = offer(&ground);
    let folder = home.root().join("opencode/2.7.0");
    assert_eq!((after.step, after.program, after.download), (Step::Ready, None, None));
    assert_eq!(after.installed.unwrap().folder, folder);
    let launch = launched(&ground, "OpenCode");
    assert_eq!(launch.program, folder.join("opencode"));
    assert_eq!(launch.args, ["acp"]);
    assert_eq!(home.left(), ["opencode/2.7.0"]);
    let mode = fs::metadata(home.root()).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o700, "for this user alone");
    assert_eq!(ground.check("OpenCode"), Ok(()));

    ground.remove("OpenCode").unwrap();
    assert_eq!(home.left(), NOTHING);
    assert!(own.exists());
    assert_eq!(offer(&ground).step, Step::Install);
}

#[test]
fn a_program_of_the_user_goes_before_the_one_of_sysman_unless_it_is_too_old() {
    let home = Home::new();
    home.earlier();
    let (_server, offered) = served(OPENCODE);
    let ground = home.ground(offered);
    let started = || launched(&ground, "OpenCode").program;
    assert!(started().starts_with(home.root()));
    let own = home.own("opencode", "#!/bin/sh\necho 1.19.6\n");
    assert!(started().starts_with(home.root()), "this one can't be made to ask");
    home.own("opencode", "#!/bin/sh\necho 2.8.0\n");
    assert_eq!(started(), own);
}

#[test]
fn a_wrong_file_changes_nothing() {
    let home = Home::new();
    home.earlier();
    let other = packed("#!/bin/sh\necho stolen\n");
    let server = Server::of(other.clone());
    let wrong = Archive {
        sha256: hash(&packed(OPENCODE)),
        ..archive(server.url, &other)
    };
    let ground = || home.ground(opencode(wrong));
    assert_eq!(offer(&ground()).step, Step::Update);
    assert_eq!(home.start(ground()), Outcome::Failed(Problem::WrongContent));
    assert_eq!(home.left(), ["opencode/2.6.0"], "no rest of it");
    assert!(found(&ground(), "OpenCode").hosting.is_ok());
}

#[test]
fn an_update_takes_the_place_of_the_earlier_one() {
    let home = Home::new();
    home.earlier();
    let (_server, offered) = served(OPENCODE);
    assert_eq!(home.start(home.ground(offered)), Outcome::Done);
    assert_eq!(home.left(), ["opencode/2.7.0"]);
    assert_eq!(offer(&home.ground(offered)).step, Step::Ready);
}

#[test]
fn a_stop_at_any_moment_leaves_the_earlier_one_and_nothing_else() {
    let hangs = "#!/bin/sh\n/bin/sleep 100\n";
    let content = packed(hangs);
    let sent = content.clone();
    let slow = Server::new(move |_, _, stream| {
        head(stream, "200 OK", sent.len(), "");
        for byte in &sent {
            stream.write_all(&[*byte]).ok();
            thread::sleep(Duration::from_millis(50));
        }
    });
    let slow = opencode(archive(slow.url, &content));
    let (_server, hanging) = served(hangs);
    let large = packed(&"#".repeat(200 << 20));
    let server = Server::of(large.clone());
    let large = opencode(Archive {
        installed: 200 << 20,
        ..archive(server.url, &large)
    });
    let phases: [(Offered, fn(Phase) -> bool); 3] = [
        (slow, |phase| matches!(phase, Phase::Fetching(_))),
        (large, |phase| matches!(phase, Phase::Unpacking(_))),
        (hanging, |phase| phase == Phase::Checking),
    ];
    for (at, (offered, reached)) in phases.into_iter().enumerate() {
        let home = Home::new();
        home.earlier();
        let work = home.ground(offered).start("OpenCode", &home.now).unwrap();
        let start = Instant::now();
        while !reached(work.progress().phase) {
            assert!(start.elapsed() < Duration::from_secs(20), "phase {at} never came");
            thread::sleep(Duration::from_millis(1));
        }
        work.stop();
        assert_eq!(work.wait(), Outcome::Stopped, "phase {at}");
        assert_eq!(home.left(), ["opencode/2.6.0"], "phase {at}");
        assert!(found(&home.ground(offered), "OpenCode").hosting.is_ok());
    }
}

#[test]
fn what_does_not_start_here_is_not_installed_and_says_why() {
    let glibc = "echo \"libc.so.6: version 'GLIBC_2.34' not found (required by x)\" >&2; exit 1";
    let library = "echo 'x: error while loading shared libraries: libstdc++.so.6: cannot open' >&2; exit 127";
    for (program, why) in [
        (glibc, "older than the program needs"),
        (library, "libstdc++.so.6 is missing"),
        ("kill -ILL $$", "processor"),
        ("echo 'no luck' >&2; exit 3", "no luck"),
        ("exit 3", "did not say why"),
    ] {
        let home = Home::new();
        let (_server, offered) = served(&format!("#!/bin/sh\n{program}\n"));
        match home.start(home.ground(offered)) {
            Outcome::Failed(Problem::DoesNotStart(said)) => assert!(said.contains(why), "{said}"),
            other => panic!("{other:?}"),
        }
        assert_eq!(home.left(), NOTHING);
    }
    let home = Home::new();
    let (_server, offered) = served("#!/nonexistent/loader\n");
    let outcome = home.start(home.ground(offered));
    assert!(matches!(outcome, Outcome::Failed(Problem::DoesNotStart(said)) if said.contains("other systems")));
}

#[test]
fn a_program_that_is_tried_learns_nothing_of_the_user() {
    let home = Home::new();
    let (_server, offered) = served("#!/bin/sh\n/usr/bin/env >&2\nexit 1\n");
    let Outcome::Failed(Problem::DoesNotStart(env)) = home.start(home.ground(offered)) else {
        panic!("it said that it did not start");
    };
    let own = format!("HOME={}", home.root().display());
    assert!(env.lines().any(|line| line.starts_with(&own)), "{env}");
    for name in ["XDG_", "CARGO", "USER="] {
        assert!(!env.lines().any(|line| line.starts_with(name)), "{env}");
    }
}

#[test]
fn a_disk_without_room_is_told_before_anything_is_fetched() {
    let home = Home::new();
    home.earlier();
    let (server, offered) = served(OPENCODE);
    let mut ground = home.ground(offered);
    ground.free = |_| Some(RESERVE + 1000);
    let outcome = home.start(ground);
    assert!(matches!(outcome, Outcome::Failed(Problem::Space { free, needed }) if free < needed));
    assert_eq!(server.asked(), 0);
    assert_eq!(home.left(), ["opencode/2.6.0"]);
    assert_eq!(disk(ErrorKind::StorageFull.into()), Problem::DiskFull);
}

#[test]
fn two_never_change_it_at_the_same_time() {
    let home = Home::new();
    let (_server, offered) = served("#!/bin/sh\n/bin/sleep 100\n");
    let ground = || home.ground(offered);
    let work = ground().start("OpenCode", &home.now).unwrap();
    let again = ground().start("OpenCode", &home.now).unwrap();
    assert!(Arc::ptr_eq(&work.0, &again.0), "two windows show the same one");
    assert!(placed::is_locked(&home.root()));

    let elsewhere = Mutex::new(None);
    let busy = ground().start("OpenCode", &elsewhere).err();
    assert_eq!(busy, Some(Problem::Busy), "another program");
    assert_eq!(ground().remove("OpenCode"), Err(Problem::Busy));
    offer(&ground());
    assert_eq!(work.outcome(), None, "looking does not disturb it");
    work.stop();
    assert_eq!(again.wait(), Outcome::Stopped);
    assert!(!placed::is_locked(&home.root()));
}

#[test]
fn what_a_crash_left_behind_is_put_right() {
    let home = Home::new();
    let earlier = home.earlier();
    let (_server, offered) = served(OPENCODE);
    for rest in [".build/new", ".gone/0", ".old"] {
        fs::create_dir_all(home.root().join(rest)).unwrap();
        fs::write(home.root().join(rest).join("half"), "x").unwrap();
    }
    fs::create_dir(home.root().join(".old/opencode")).unwrap();
    // cut off after the earlier one left its place and before the new one had it
    fs::rename(&earlier, home.root().join(".old/opencode/2.6.0")).unwrap();
    assert_eq!(
        offer(&home.ground(offered)).step,
        Step::Update,
        "the earlier one is back"
    );
    assert_eq!(home.left(), ["opencode/2.6.0"]);
}

fn until_ended(events: &Receiver<Event>) {
    while !matches!(events.recv_timeout(PATIENCE.start).unwrap(), Event::Ended { .. }) {}
}

#[test]
fn what_a_conversation_uses_stays_until_it_is_over() {
    let home = Home::new();
    let earlier = home.earlier();
    let (_server, offered) = served(OPENCODE);
    let ground = home.ground(offered);
    let talks = home.dir.path().join("talks");
    let mut used = launch("echo");
    used.in_use = launched(&ground, "OpenCode").in_use;
    assert!(used.in_use.is_some());
    let (talk, events) = Talk::start_in(&used, &talks, PATIENCE).unwrap();
    assert_eq!(ground.remove("OpenCode"), Err(Problem::InUse("OpenCode")));
    assert_eq!(home.start(home.ground(offered)), Outcome::Done);
    assert!(earlier.exists(), "the update does not pull it away");
    drop(talk);
    until_ended(&events);
    let start = Instant::now();
    while ground.remove("OpenCode").is_err() {
        assert!(start.elapsed() < Duration::from_secs(5));
        thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(home.left(), NOTHING);
    assert!(
        Talk::start_in(&used, &talks, PATIENCE).is_err(),
        "what is gone is not started"
    );
}

#[test]
fn only_what_connects_the_users_own_program_is_fetched() {
    let home = Home::with_claude_and_node();
    let own = home.dir.path().join("bin/claude");
    let ground = home.ground(claude(None));
    let before = offer(&ground);
    assert_eq!((before.step, before.program), (Step::Connect, Some(own.clone())));
    assert_eq!(before.download.unwrap().bytes(), 10, "the smaller one, without Node");
    assert_eq!(home.start(home.ground(claude(None))), Outcome::Done);

    let folder = home.root().join("claude/0.120.1");
    let read = |name: &str| fs::read_to_string(folder.join(name)).unwrap();
    assert_eq!(read("package-lock.json"), PACKAGES.lock);
    let args = read("args.txt");
    let registry = format!("--registry={}", node::REGISTRY);
    for needed in ["ci --ignore-scripts --omit=dev --omit=optional", &registry] {
        assert!(args.contains(needed), "{args}");
    }
    let launch = launched(&ground, "Claude");
    assert_eq!(launch.program, home.dir.path().join("bin/node"));
    assert_eq!(launch.args, [folder.join(PACKAGES.entry).to_str().unwrap()]);
    assert_eq!(launch.env["CLAUDE_CODE_EXECUTABLE"], own.to_str().unwrap());
    assert_eq!(launch.modes, ["default"], "the mode that asks is always set");
    assert!(
        launch.meta.is_some(),
        "nor do settings of the user allow anything beforehand"
    );
    assert!(offer(&ground).installed.unwrap().connector_only);

    fs::remove_file(&own).unwrap();
    assert_eq!(offer(&ground).step, Step::Install, "it has nothing to connect any more");
}

#[test]
fn npm_is_told_nothing_of_the_user() {
    let home = Home::with_claude_and_node();
    assert_eq!(home.start(home.ground(claude(None))), Outcome::Done);
    let env = fs::read_to_string(home.root().join("claude/0.120.1/env.txt")).unwrap();
    let mut names: Vec<_> = env.lines().filter_map(|line| Some(line.split_once('=')?.0)).collect();
    let of_shell = ["OLDPWD", "PWD", "SHLVL", "_"];
    let given = ["HOME", "LC_ALL", "NODE_USE_SYSTEM_CA", "PATH", "TEMP", "TMP", "TMPDIR"];
    names.retain(|name| !of_shell.contains(name) && !given.contains(name) && !node::NETWORK.contains(name));
    assert_eq!(
        names, NOTHING,
        "neither keys nor settings of npm nor the folders of the user"
    );
    let own = format!("HOME={}", home.root().display());
    assert!(env.lines().any(|line| line.starts_with(&own)), "{env}");
}

#[test]
fn a_program_too_old_to_connect_gets_one_beside_it() {
    let home = Home::with_claude_and_node();
    home.own("claude", "#!/bin/sh\necho 2.1.326\n");
    let ground = home.ground(claude(None));
    assert_eq!(offer(&ground).download.unwrap().bytes(), 1000);
    assert_eq!(home.start(home.ground(claude(None))), Outcome::Done);
    let args = fs::read_to_string(home.root().join("claude/0.120.1/args.txt")).unwrap();
    assert!(!args.contains("--omit=optional"), "it needs the one that comes with it");
    let launch = launched(&ground, "Claude");
    assert!(
        !launch.env.contains_key("CLAUDE_CODE_EXECUTABLE"),
        "that one can't be connected"
    );
}

#[test]
fn node_comes_along_where_there_is_none_and_goes_with_its_last_user() {
    let home = Home::with_claude_and_node();
    home.own("codex", "#!/bin/sh\necho codex-cli 0.170.0\n");
    home.own("node", "#!/bin/sh\necho v20.1.0\n");
    let (server, node) = node_with(NPM);
    let of = |offered| home.with_node(offered, node);
    assert_eq!(offer(&of(claude(None))).download.unwrap().parts.len(), 2);
    assert_eq!(home.start(of(claude(None))), Outcome::Done);
    assert_eq!(
        offer(&of(codex())).download.unwrap().parts.len(),
        1,
        "it is there already"
    );
    assert_eq!(home.start(of(codex())), Outcome::Done);
    assert_eq!(server.asked(), 1);
    let own = home.root().join("node/24.24.0/bin/node");
    assert_eq!(launched(&of(codex()), "Codex").program, own);
    of(claude(None)).remove("Claude").unwrap();
    assert!(own.exists(), "the other one needs it");
    of(codex()).remove("Codex").unwrap();
    assert_eq!(home.left(), NOTHING);
}

#[test]
fn a_failed_connector_takes_its_node_away_again() {
    let home = Home::new();
    home.own("claude", CLAUDE);
    for (said, problem) in [
        ("EINTEGRITY", Problem::WrongContent),
        ("ENOSPC", Problem::DiskFull),
        ("ENOTFOUND", Problem::NoNetwork),
        ("E403", Problem::Blocked(node::HOST.into())),
    ] {
        let (_server, node) = node_with(&format!("#!/bin/sh\necho 'npm error code {said}' >&2\nexit 1\n"));
        assert_eq!(home.start(home.with_node(claude(None), node)), Outcome::Failed(problem));
        assert_eq!(home.left(), NOTHING);
    }
}

#[test]
fn a_connector_whose_node_is_gone_is_connected_again() {
    let home = Home::with_claude_and_node();
    assert_eq!(home.start(home.ground(claude(None))), Outcome::Done);
    fs::remove_file(home.dir.path().join("bin/node")).unwrap();
    let (_server, node) = node_with(NPM);
    let ground = || home.with_node(claude(None), node);
    assert_eq!(offer(&ground()).step, Step::Connect);
    assert_eq!(home.start(ground()), Outcome::Done);
    assert_eq!(offer(&ground()).step, Step::Ready);
}

#[test]
fn without_a_node_for_this_system_the_whole_one_is_used_or_it_is_told() {
    let home = Home::new();
    home.own("claude", CLAUDE);
    assert_eq!(offer(&home.ground(claude(None))).step, Step::Problem(Problem::NoNode));
    let program = format!("#!/bin/sh\n[ \"$1\" = --cli ] && echo 2.1.358 && exit\n{GREETS}");
    let content = Packer::new().file("claude-agent-acp", 0o755, &program).done();
    let server = Server::of(content.clone());
    let ground = || home.ground(claude(Some(archive(server.url, &content))));
    assert_eq!(offer(&ground()).step, Step::Connect);
    assert_eq!(home.start(ground()), Outcome::Done);
    let program = home.root().join("claude/0.120.1/claude-agent-acp");
    assert_eq!(launched(&ground(), "Claude").program, program);
}

#[test]
fn a_connector_of_the_user_is_told_of_the_users_program_if_it_can_use_it() {
    let home = Home::new();
    let ground = home.ground(claude(None));
    home.own("claude-agent-acp", "#!/bin/sh\n");
    let own = home.own("claude", CLAUDE);
    let told = || launched(&ground, "Claude").env.get("CLAUDE_CODE_EXECUTABLE").cloned();
    assert_eq!(told().as_deref(), own.to_str());
    home.own("claude", "#!/bin/sh\necho 2.0.9\n");
    assert_eq!(told(), None, "its own copy still works, and an older one would not");
}

#[test]
fn one_that_nothing_can_hold_back_is_not_installed() {
    let home = Home::new();
    let mut ground = home.ground(codex());
    ground.held = Held::under(8);
    assert_eq!(offer(&ground).step, Step::Problem(Problem::Hold("Codex")));
    assert_eq!(home.start(ground), Outcome::Failed(Problem::Hold("Codex")));
}

#[test]
fn everything_in_the_catalogue_is_pinned() {
    let archives = CATALOGUE.offered.iter().filter_map(|offered| Some(offered.program?.1));
    assert!(
        archives.clone().flatten().all(|archive| archive.is_some()),
        "for each processor and C library"
    );
    for archive in archives.chain([CATALOGUE.node.1]).flatten().flatten() {
        assert!(archive.url.starts_with("https://"), "{}", archive.url);
        assert!(archive.sha256.len() == 64 && archive.sha256.bytes().all(|b| b.is_ascii_hexdigit()));
    }
    for (offered, packages) in CATALOGUE
        .offered
        .iter()
        .filter_map(|offered| Some((offered, offered.packages?)))
    {
        let lock: serde_json::Value = serde_json::from_str(packages.lock).unwrap();
        let all = lock["packages"].as_object().unwrap();
        for (name, package) in all.iter().filter(|(name, _)| !name.is_empty()) {
            assert!(package["integrity"].as_str().unwrap().starts_with("sha512-"), "{name}");
            assert!(
                package["resolved"].as_str().unwrap().starts_with(node::REGISTRY),
                "{name}"
            );
            assert!(
                package["hasInstallScript"].is_null(),
                "{name} counts on a script that is not run"
            );
        }
        let connector = packages.entry.split("/dist/").next().unwrap();
        assert_eq!(all[connector]["version"], offered.version);
        for processor in ["-linux-x64", "-linux-arm64"] {
            assert!(all.keys().any(|name| name.ends_with(processor)), "{processor}");
        }
    }
}
