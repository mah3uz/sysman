use std::collections::BTreeMap;
use std::env;
use std::ffi::OsString;
use std::fs::File;
use std::io::Read;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use regex::Regex;
use serde_json::{Value, json};

use super::local;
use super::need::OLDEST_NODE;
use crate::assist::secret;

pub(super) const VERSION_TAKES: Duration = Duration::from_secs(15);
const VERSION_BYTES: u64 = 4096;
const SHEBANG_BYTES: u64 = 256;

/// Folders of shims are left out: those may download the program they stand for.
const USUAL: &[&str] = &[
    ".local/bin",
    "bin",
    ".npm-global/bin",
    ".npm-packages/bin",
    ".local/share/npm/bin",
    ".local/share/pnpm",
    ".yarn/bin",
    ".bun/bin",
    ".deno/bin",
    ".cargo/bin",
    ".volta/bin",
    ".opencode/bin",
    ".nix-profile/bin",
];
const VERSIONED: &[&str] = &[
    ".nvm/versions/node",
    ".local/share/mise/installs/node",
    ".local/share/fnm/node-versions",
    ".asdf/installs/nodejs",
];
const SYSTEM: &[&str] = &[
    "/usr/local/bin",
    "/usr/bin",
    "/bin",
    "/snap/bin",
    "/home/linuxbrew/.linuxbrew/bin",
];

struct Known {
    name: &'static str,
    program: &'static str,
    adapter: Option<&'static str>,
    /// How the adapter is told to use the user's own program, and the oldest one that it can use.
    takes: Option<(&'static str, [u32; 3])>,
    args: &'static [&'static str],
    env: &'static [(&'static str, &'static str)],
    modes: &'static [&'static str],
    meta: Option<fn() -> Value>,
    /// More variables, made out of those that are there.
    makes: fn() -> Vec<(&'static str, String)>,
    /// What it takes for a model can be another assistant.
    acts_through: bool,
    /// The first of its versions that can be made to ask. Empty when each can.
    oldest: &'static str,
}

const PLAIN: Known = Known {
    name: "",
    program: "",
    adapter: None,
    takes: None,
    args: &[],
    env: &[],
    modes: &[],
    meta: None,
    makes: Vec::new,
    acts_through: false,
    oldest: "",
};

static KNOWN: &[Known] = &[
    Known {
        name: "Claude",
        program: "claude",
        adapter: Some("claude-agent-acp"),
        takes: Some(("CLAUDE_CODE_EXECUTABLE", [2, 1, 327])),
        modes: &["default"],
        meta: Some(claude),
        ..PLAIN
    },
    Known {
        name: "Codex",
        program: "codex",
        adapter: Some("codex-acp"),
        takes: Some(("CODEX_PATH", [0, 166, 0])),
        modes: &["read-only"],
        ..PLAIN
    },
    Known {
        name: "Gemini",
        program: "gemini",
        args: &["--acp", "--approval-mode", "default"],
        modes: &["default"],
        ..PLAIN
    },
    // `antigravity` is the desktop app, which opens a window when it is run.
    Known {
        name: "Antigravity",
        program: "agy",
        args: &["acp"],
        modes: &["default"],
        oldest: "1.5",
        ..PLAIN
    },
    Known {
        name: "OpenCode",
        program: "opencode",
        args: &["acp"],
        makes: || vec![(OPENCODE, opencode(env::var(OPENCODE).ok().as_deref()))],
        oldest: "2.5",
        ..PLAIN
    },
    Known {
        name: "goose",
        program: "goose",
        args: &["acp"],
        env: &[("GOOSE_MODE", "approve")],
        modes: &["approve"],
        acts_through: true,
        oldest: "1.40",
        ..PLAIN
    },
];

/// They come on top of the user's settings, and there a rule that asks counts for more than one that allows.
fn claude() -> Value {
    let ask: Vec<_> = secret::PLACES.iter().map(|place| format!("Read({place})")).collect();
    json!({ "claudeCode": { "options": {
        "allowDangerouslySkipPermissions": false,
        "settings": { "permissions": { "ask": ask } },
    } } })
}

/// Settings that it reads after those of the user.
pub(super) const OPENCODE: &str = "OPENCODE_CONFIG_CONTENT";

/// It has no mode that asks, and a permission that asks would undo what the user denies. This policy does not.
fn opencode(set: Option<&str>) -> String {
    let mut settings = set
        .and_then(|set| serde_json::from_str::<Value>(&without_comments(set)).ok())
        .filter(Value::is_object)
        .unwrap_or_else(|| json!({}));
    let mut policies = match settings["policies"].take() {
        Value::Array(policies) => policies,
        _ => vec![],
    };
    policies.extend(asking());
    settings["policies"] = policies.into();
    settings.to_string()
}

pub(super) fn asking() -> [Value; 3] {
    [("*", "deny"), ("glob:*", "allow"), ("external_directory:*", "allow")]
        .map(|(resource, effect)| json!({ "action": "experimental.tool.auto", "resource": resource, "effect": effect }))
}

/// OpenCode also takes JSON with comments and with a comma after the last of a list.
fn without_comments(text: &str) -> String {
    let drop = |text: &str, what: &str| {
        let pattern = Regex::new(&format!(r#"("(?:\\.|[^"\\])*")|{what}"#)).expect("a constant");
        pattern.replace_all(text, "$1$2").into_owned()
    };
    drop(&drop(text, r"//[^\n]*|/\*(?s:.*?)\*/"), r",(\s*[\]}])")
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Agent {
    pub name: &'static str,
    pub program: PathBuf,
    /// Only of those whose version decides whether they can be hosted; the others are not run to learn it.
    pub version: Option<String>,
    pub hosting: Hosting,
}

pub type Hosting = Result<Launch, Missing>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Missing {
    Adapter(&'static str),
    /// Only from this version on is it known how to make it ask.
    Newer(&'static str),
    /// Its version decides, and it was not run to learn it.
    Unasked,
    /// What connects it is there, but not the Node.js that runs it.
    Node,
    /// Of a model on this computer: why it can't be used.
    Model(local::Lack),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Launch {
    pub(super) program: PathBuf,
    pub(super) args: Vec<String>,
    pub(super) env: BTreeMap<String, String>,
    pub(super) modes: Vec<String>,
    pub(super) meta: Option<Value>,
    pub(super) acts_through: bool,
    /// The one model that it may use, as it names it itself.
    pub(super) only: Option<String>,
}

#[cfg(any(test, debug_assertions, feature = "test-support"))]
impl Launch {
    /// Of an assistant that is not there: there is nothing that could be started.
    pub fn nowhere() -> Self {
        Self {
            program: "/nonexistent".into(),
            args: vec![],
            env: BTreeMap::new(),
            modes: vec![],
            meta: None,
            acts_through: false,
            only: None,
        }
    }
}

/// Runs a program only where its version decides, which can take seconds.
pub fn find() -> Vec<Agent> {
    look(&usual(), Some(VERSION_TAKES))
}

/// As [`find`], but runs nothing.
pub fn present() -> Vec<Agent> {
    look(&usual(), None)
}

pub(super) fn usual() -> Vec<PathBuf> {
    let home = env::home_dir().unwrap_or_default();
    folders(&env::var_os("PATH").unwrap_or_default(), &home)
}

pub(crate) fn folders(path: &OsString, home: &Path) -> Vec<PathBuf> {
    let versions = VERSIONED.iter().flat_map(|dir| {
        let mut found: Vec<_> = std::fs::read_dir(home.join(dir))
            .into_iter()
            .flatten()
            .flatten()
            .flat_map(|e| [e.path().join("bin"), e.path().join("installation/bin")])
            .collect();
        found.sort();
        found.reverse();
        found
    });
    let mut all = vec![];
    for folder in env::split_paths(path)
        .chain(USUAL.iter().map(|dir| home.join(dir)))
        .chain(versions)
        .chain(SYSTEM.iter().map(PathBuf::from))
    {
        if folder.is_absolute()
            && !folder.ends_with("shims")
            && !all.contains(&folder)
            && folder.is_dir()
            && trusted(&folder, true)
        {
            all.push(folder);
        }
    }
    all
}

/// Whether only this user and root can change what lies there.
fn trusted(path: &Path, is_folder: bool) -> bool {
    const STICKY: u32 = 0o1000;
    let Ok(path) = path.canonicalize() else {
        return false;
    };
    // SAFETY: takes nothing and cannot fail.
    let me = unsafe { libc::geteuid() };
    path.ancestors().enumerate().all(|(above, place)| {
        place.metadata().is_ok_and(|m| {
            // Where the sticky bit is set, others can add files but not replace this one.
            let kept = m.mode() & STICKY != 0 && (above > 0 || !is_folder);
            let by_group = m.mode() & 0o020 != 0 && shared(m.gid(), me);
            [0, me].contains(&m.uid()) && (kept || m.mode() & 0o002 == 0 && !by_group)
        })
    })
}

/// Many systems give each user a group of their own and let it write; that is nobody else.
fn shared(group: u32, me: u32) -> bool {
    let read = |file| std::fs::read_to_string(file).unwrap_or_default();
    has_others(group, me, &read("/etc/passwd"), &read("/etc/group"))
}

fn has_others(group: u32, me: u32, users: &str, groups: &str) -> bool {
    let fields = |line: &str| line.split(':').map(str::to_owned).collect::<Vec<_>>();
    let number = |fields: &[String], at: usize| fields.get(at).and_then(|n| n.parse::<u32>().ok());
    let harmless = |user: Option<u32>| user == Some(me) || user == Some(0);
    let users: Vec<_> = users.lines().map(fields).collect();
    let Some(found) = groups.lines().map(fields).find(|g| number(g, 2) == Some(group)) else {
        return true;
    };
    let named = found.get(3).map(String::as_str).unwrap_or_default();
    let known = |name: &str| users.iter().find(|u| u[0] == name).and_then(|u| number(u, 2));
    named
        .split(',')
        .filter(|name| !name.is_empty())
        .any(|name| !harmless(known(name)))
        || users
            .iter()
            .any(|u| number(u, 3) == Some(group) && !harmless(number(u, 2)))
}

#[cfg(test)]
fn search(folders: &[PathBuf]) -> Vec<Agent> {
    look(folders, Some(VERSION_TAKES))
}

pub(super) fn place(name: &str, folders: &[PathBuf]) -> Option<PathBuf> {
    folders.iter().map(|dir| dir.join(name)).find(|file| can_run(file))
}

fn can_run(file: &Path) -> bool {
    file.metadata()
        .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        && trusted(file, false)
}

/// Without `ask` no program is run.
pub(super) fn look(folders: &[PathBuf], ask: Option<Duration>) -> Vec<Agent> {
    KNOWN.iter().filter_map(|known| agent(known, folders, ask)).collect()
}

pub(super) fn one(name: &str, folders: &[PathBuf], ask: Option<Duration>) -> Option<Agent> {
    agent(known(name)?, folders, ask)
}

fn agent(known: &Known, folders: &[PathBuf], ask: Option<Duration>) -> Option<Agent> {
    let place = |name: &str| place(name, folders);
    let own = place(known.program);
    let speaks = known.adapter.map_or_else(|| own.clone(), &place);
    let program = own.clone().or_else(|| speaks.clone())?;
    let decides = !known.oldest.is_empty() || known.takes.is_some() && own.is_some() && speaks.is_some();
    let version = ask
        .filter(|_| decides)
        .and_then(|within| version(&program, folders, within));
    let hosting = match (speaks, known.adapter) {
        (None, adapter) => Err(Missing::Adapter(adapter.unwrap_or(known.program))),
        (Some(_), _) if !known.oldest.is_empty() && ask.is_none() => Err(Missing::Unasked),
        (Some(_), _) if parts(version.as_deref().unwrap_or_default()) < parts(known.oldest) => {
            Err(Missing::Newer(known.oldest))
        }
        (Some(speaks), Some(_)) if is_for_node(&speaks) && !has_node(speaks.parent(), folders, ask) => {
            Err(Missing::Node)
        }
        (Some(speaks), _) => {
            // One that did not say its version is still better than none.
            let own = own.filter(|_| version.as_deref().is_none_or(|version| fits(known, version)));
            Ok(launch(known, speaks, own.as_deref(), folders))
        }
    };
    Some(Agent {
        name: known.name,
        program,
        version,
        hosting,
    })
}

fn fits(known: &Known, version: &str) -> bool {
    known.takes.is_some_and(|(_, oldest)| parts(version) >= oldest)
}

fn parts(version: &str) -> [u32; 3] {
    let mut parts = version.split('.').map(|n| n.parse().unwrap_or(0));
    std::array::from_fn(|_| parts.next().unwrap_or(0))
}

fn known(name: &str) -> Option<&'static Known> {
    KNOWN.iter().find(|known| known.name == name)
}

/// Whether an adapter can use the user's own program. Runs it to learn that.
pub(super) fn is_usable(name: &str, folders: &[PathBuf]) -> bool {
    known(name).is_some_and(|known| {
        let version = place(known.program, folders).and_then(|own| version(&own, folders, VERSION_TAKES));
        version.is_some_and(|version| fits(known, &version))
    })
}

/// What connects it to sysman, where that is a program of its own.
pub(super) fn connector(name: &str, folders: &[PathBuf]) -> Option<PathBuf> {
    place(known(name)?.adapter?, folders)
}

fn is_for_node(program: &Path) -> bool {
    let mut start = vec![];
    let read = File::open(program).and_then(|file| file.take(SHEBANG_BYTES).read_to_end(&mut start));
    let line = start.split(|&byte| byte == b'\n').next().unwrap_or_default();
    read.is_ok() && line.starts_with(b"#!") && line.windows(4).any(|part| part == b"node")
}

/// The one that a connector in `beside` would run with. Without `ask` its version is not looked at.
pub(super) fn has_node(beside: Option<&Path>, folders: &[PathBuf], ask: Option<Duration>) -> bool {
    let first = beside.map(Path::to_owned).into_iter().chain(folders.iter().cloned());
    let version = |node: &Path| version(node, folders, ask?);
    place("node", &first.collect::<Vec<_>>())
        .is_some_and(|node| version(&node).is_none_or(|version| major(Some(&version)) >= OLDEST_NODE))
}

fn launch(known: &Known, program: PathBuf, own: Option<&Path>, folders: &[PathBuf]) -> Launch {
    let set = known.env.iter().map(|&(name, value)| (name, value.to_owned()));
    let mut env: BTreeMap<_, _> = set
        .chain((known.makes)())
        .map(|(name, value)| (name.to_owned(), value))
        .collect();
    let all = with_all(&env::var_os("PATH").unwrap_or_default(), folders);
    if let Some(path) = path_for(&program, &all).into_string().ok().filter(|p| !p.is_empty()) {
        env.insert("PATH".to_owned(), path);
    }
    if let (Some((variable, _)), Some(own)) = (known.takes, own) {
        env.insert(variable.to_owned(), own.to_string_lossy().into_owned());
    }
    Launch {
        program,
        args: known.args.iter().map(|&a| a.to_owned()).collect(),
        env,
        modes: known.modes.iter().map(|&m| m.to_owned()).collect(),
        meta: known.meta.map(|make| make()),
        acts_through: known.acts_through,
        only: None,
    }
}

/// The user's own `PATH`, and after it where sysman finds programs: one that starts from a menu has a short one.
fn with_all(path: &OsString, folders: &[PathBuf]) -> Vec<PathBuf> {
    let mut all: Vec<_> = env::split_paths(path).collect();
    for folder in folders {
        if !all.contains(folder) {
            all.push(folder.clone());
        }
    }
    all
}

/// A script beside its interpreter must find that one first.
fn path_for(program: &Path, folders: &[PathBuf]) -> OsString {
    let own = program.parent().map(Path::to_owned);
    let rest = folders.iter().filter(|f| Some(*f) != own.as_ref()).cloned();
    env::join_paths(own.clone().into_iter().chain(rest)).unwrap_or_default()
}

fn major(version: Option<&str>) -> u32 {
    version
        .and_then(|v| v.split('.').next()?.parse().ok())
        .unwrap_or_default()
}

fn version(program: &Path, folders: &[PathBuf], takes: Duration) -> Option<String> {
    let mut child = Command::new(program)
        .arg("--version")
        .env("PATH", path_for(program, folders))
        .current_dir("/")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()
        .ok()?;
    let out = child.stdout.take()?;
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let mut text = vec![];
        out.take(VERSION_BYTES).read_to_end(&mut text).ok();
        tx.send(text).ok();
    });
    let said = rx.recv_timeout(takes);
    // SAFETY: the child leads this group and is not yet waited for, so the number is still its own.
    unsafe { libc::kill(-(child.id() as i32), libc::SIGKILL) };
    child.wait().ok();
    number(&String::from_utf8_lossy(&said.ok()?))
}

fn number(said: &str) -> Option<String> {
    said.split_ascii_whitespace()
        .map(|word| word.trim_start_matches('v').trim_end_matches([',', '.', ')']))
        .find(|word| word.contains('.') && word.starts_with(|c: char| c.is_ascii_digit()))
        .map(|word| word.chars().filter(|c| c.is_ascii_graphic()).take(40).collect())
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::time::Instant;

    use super::*;
    use crate::testing::write_program;

    fn program(folder: &Path, name: &str, script: &str) {
        fs::create_dir_all(folder).unwrap();
        write_program(&folder.join(name), &format!("#!/bin/sh\n{script}\n"));
    }

    #[test]
    fn only_an_agent_that_can_be_made_to_ask_is_offered_as_hosted() {
        let home = tempfile::tempdir().unwrap();
        let bin = home.path().join(".local/bin");
        program(&bin, "claude", ": > \"$0.ran\"");
        program(&bin, "opencode", "echo 2.4.6");
        let find = || search(std::slice::from_ref(&bin));
        let found = find();
        let of = |name: &str| found.iter().find(|a| a.name == name).unwrap();
        assert_eq!(of("OpenCode").version.as_deref(), Some("2.4.6"));
        assert_eq!(of("Claude").hosting, Err(Missing::Adapter("claude-agent-acp")));
        assert_eq!(
            of("OpenCode").hosting,
            Err(Missing::Newer("2.5")),
            "it is not known how to make it ask"
        );
        assert!(
            !found.iter().any(|a| a.name == "Codex"),
            "what is not there is not listed"
        );

        let ran = fs::read_dir(&bin)
            .unwrap()
            .flatten()
            .filter(|e| e.path().extension().is_some());
        assert_eq!(ran.count(), 0, "a program is not run just to be listed");

        program(&bin, "claude-agent-acp", "");
        let found = find();
        let claude = &found.iter().find(|a| a.name == "Claude").unwrap();
        let launch = claude.hosting.as_ref().unwrap();
        assert_eq!(launch.program, bin.join("claude-agent-acp"));
        assert_eq!(launch.modes, ["default"], "the mode that asks is always set");
    }

    #[test]
    fn both_of_google_are_listed_and_its_desktop_app_is_never_run() {
        let bin = tempfile::tempdir().unwrap();
        program(bin.path(), "antigravity", ": > \"$0.ran\"; echo 2.43.1");
        program(bin.path(), "gemini", "echo 0.74.1");
        let names = || {
            let found = search(&[bin.path().to_owned()]);
            found
                .into_iter()
                .map(|a| (a.name, a.hosting.is_ok()))
                .collect::<Vec<_>>()
        };
        assert_eq!(names(), [("Gemini", true)]);
        assert!(!bin.path().join("antigravity.ran").exists(), "it would open a window");
        program(bin.path(), "agy", "echo 1.4.9");
        assert_eq!(
            names(),
            [("Gemini", true), ("Antigravity", false)],
            "it can't be hosted yet"
        );
        program(bin.path(), "agy", "echo 1.5.0");
        assert_eq!(names(), [("Gemini", true), ("Antigravity", true)]);
    }

    #[test]
    fn a_connector_is_told_of_the_users_own_program_from_the_version_on_that_it_can_use() {
        let bin = tempfile::tempdir().unwrap();
        program(bin.path(), "claude-agent-acp", "");
        program(bin.path(), "codex-acp", "");
        let told = |own: &str, version: &str, variable: &str| {
            program(bin.path(), own, version);
            let found = search(&[bin.path().to_owned()]);
            let agent = found.into_iter().find(|a| a.program.ends_with(own)).unwrap();
            agent.hosting.unwrap().env.get(variable).cloned()
        };
        let of = |own: &str| Some(bin.path().join(own).display().to_string());
        assert_eq!(told("claude", "echo 2.1.326", "CLAUDE_CODE_EXECUTABLE"), None);
        assert_eq!(told("claude", "echo 2.1.327", "CLAUDE_CODE_EXECUTABLE"), of("claude"));
        assert_eq!(told("codex", "echo 0.165.9", "CODEX_PATH"), None);
        assert_eq!(told("codex", "echo 0.166.0", "CODEX_PATH"), of("codex"));
        assert_eq!(told("codex", "exit 1", "CODEX_PATH"), of("codex"), "it may well work");
    }

    #[test]
    fn looking_for_what_is_there_runs_nothing() {
        // a page that only tells how things are must not start a program of another maker
        let bin = tempfile::tempdir().unwrap();
        program(bin.path(), "opencode", ": > \"$0.ran\"; echo 2.0.0");
        let found = look(&[bin.path().to_owned()], None);
        assert_eq!(found[0].hosting, Err(Missing::Unasked));
        assert!(!bin.path().join("opencode.ran").exists());
    }

    #[test]
    fn a_folder_that_moves_with_the_current_one_or_downloads_programs_is_not_searched() {
        let home = tempfile::tempdir().unwrap();
        for folder in ["shims", "real", ".local/bin"] {
            program(&home.path().join(folder), "claude", "echo 1.0");
        }
        let path = env::join_paths([
            PathBuf::from("./bin"),
            PathBuf::new(),
            home.path().join("shims"),
            home.path().join("real"),
        ]);
        let folders = folders(&path.unwrap(), home.path());
        assert_eq!(folders[..2], [home.path().join("real"), home.path().join(".local/bin")]);
        assert!(folders.iter().all(|f| f.is_absolute() && !f.ends_with("shims")));
    }

    #[test]
    fn a_program_that_somebody_else_could_replace_is_not_used() {
        let home = tempfile::tempdir().unwrap();
        let bin = home.path().join("bin");
        program(&bin, "claude", "");
        let mode = |path: &Path, mode| fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
        let listed = || {
            let path = OsString::from(&bin);
            search(&folders(&path, home.path())[..1])
                .iter()
                .any(|a| a.program.starts_with(&bin))
        };
        assert!(listed());
        mode(&bin.join("claude"), 0o757);
        assert!(!listed(), "others may write to the file");
        mode(&bin.join("claude"), 0o755);
        mode(&bin, 0o1777);
        assert!(!listed(), "others may add programs beside it");
        mode(&bin, 0o755);
        mode(home.path(), 0o777);
        assert!(!listed(), "others may put another folder in its place");
        mode(home.path(), 0o755);
        assert!(listed());
    }

    #[test]
    fn a_group_of_ones_own_is_nobody_else() {
        let users = "root:x:0:0::/root:/bin/sh\nme:x:1000:1000::/home/me:/bin/sh\nyou:x:1001:100::/home/you:/bin/sh\n";
        let groups = "root:x:0:\nme:x:1000:\nusers:x:100:\nstaff:x:50:me\nteam:x:51:me,you\n";
        let others = |group| has_others(group, 1000, users, groups);
        assert!(!others(1000) && !others(50) && !others(0));
        assert!(others(100), "another user has it as the first group");
        assert!(others(51), "another user is listed");
        assert!(others(7), "nothing is known about it");
    }

    fn of(name: &str) -> Launch {
        launch(known(name).unwrap(), "/opt/x/bin/it".into(), None, &["/opt/y".into()])
    }

    #[test]
    fn each_is_started_so_that_it_asks_before_it_changes_something() {
        assert_eq!(of("Claude").modes, ["default"]);
        assert_eq!(of("Codex").modes, ["read-only"]);
        assert_eq!(of("Gemini").modes, ["default"]);
        assert_eq!(of("Antigravity").modes, ["default"]);
        assert!(
            of("Gemini")
                .args
                .ends_with(&["--approval-mode".into(), "default".into()])
        );
        let goose = of("goose");
        assert_eq!(
            (goose.modes, goose.env["GOOSE_MODE"].as_str()),
            (vec!["approve".into()], "approve")
        );
        let settings = of("OpenCode").env[OPENCODE].clone();
        for (action, effect) in [("shell", "ask"), ("read", "ask"), ("edit", "ask"), ("glob", "allow")] {
            assert_eq!(decides(&[], &settings, &[], action), effect, "{action}");
        }
    }

    /// As OpenCode does it: the last permission that fits, and then a policy can make a question of what is not denied.
    fn decides(global: &[Value], ours: &str, agent: &[Value], action: &str) -> String {
        let ours: Value = serde_json::from_str(ours).unwrap();
        let list = |name: &str| ours[name].as_array().cloned().unwrap_or_default();
        let last = |rules: &[Value], field: &str, names: [&str; 2]| {
            let fits = rules.iter().rfind(|rule| names.iter().any(|name| rule[field] == *name));
            fits.map(|rule| rule["effect"].as_str().unwrap().to_owned())
        };
        let permissions = [global, &list("permissions"), agent].concat();
        let permitted = last(&permissions, "action", [action, "*"]).unwrap_or("allow".into());
        let mut policies = list("policies");
        policies.retain(|policy| policy["action"] == "experimental.tool.auto");
        let automatic = last(&policies, "resource", [&format!("{action}:*"), "*"]);
        if permitted != "deny" && automatic.as_deref() == Some("deny") {
            return "ask".into();
        }
        permitted
    }

    fn rule(action: &str, effect: &str) -> Value {
        json!({ "action": action, "resource": "*", "effect": effect })
    }

    #[test]
    fn what_the_user_denied_to_opencode_stays_denied_and_what_they_allowed_asks() {
        let theirs = [
            rule("*", "allow"),
            rule("edit", "deny"),
            rule("glob", "deny"),
            rule("external_directory", "deny"),
        ];
        let ours = opencode(None);
        for action in ["edit", "glob", "external_directory"] {
            assert_eq!(decides(&theirs, &ours, &[], action), "deny", "{action}");
            assert_eq!(decides(&[], &ours, &theirs, action), "deny", "{action} of one agent");
        }
        assert_eq!(decides(&theirs, &ours, &[], "shell"), "ask");
        assert_eq!(decides(&[], &ours, &theirs, "shell"), "ask", "also where one agent may");
    }

    #[test]
    fn settings_with_comments_are_kept_and_broken_ones_do_not_stop_it() {
        let theirs = r#"{
            // "model": "old",
            "model": "a//b /* c */ \" , ]", /* one
            or two */
            "permissions": [{ "action": "shell", "resource": "*", "effect": "deny", }, // never
            ],
        }"#;
        let ours = opencode(Some(theirs));
        let settings: Value = serde_json::from_str(&ours).unwrap();
        assert_eq!(settings["model"], "a//b /* c */ \" , ]");
        assert_eq!(decides(&[], &ours, &[], "shell"), "deny");
        for broken in ["", "{", "[]", "7", "{ /* }", r#"{ "policies": 7 }"#] {
            assert_eq!(decides(&[], &opencode(Some(broken)), &[], "shell"), "ask", "{broken}");
        }
    }

    #[test]
    fn what_the_user_set_stays_and_only_the_asking_is_added() {
        for known in KNOWN {
            let launch = launch(known, "/opt/x/bin/it".into(), None, &[]);
            let ours = ["PATH", "GOOSE_MODE", OPENCODE];
            assert!(
                launch.env.keys().all(|name| ours.contains(&name.as_str())),
                "{:?}",
                launch.env
            );
            for off in ["settingSources", "none", "admin-policy", "CODEX_HOME"] {
                assert!(!format!("{launch:?}").contains(off), "{}: {off}", known.name);
            }
        }
        let automatic = json!({ "action": "experimental.tool.auto", "resource": "*", "effect": "allow" });
        let theirs = json!({ "model": "m", "permissions": [rule("*", "allow")], "policies": [automatic] });
        let ours = opencode(Some(&theirs.to_string()));
        let settings: Value = serde_json::from_str(&ours).unwrap();
        assert_eq!(settings["model"], "m");
        assert_eq!(settings["permissions"], theirs["permissions"]);
        assert_eq!(settings["policies"][0], theirs["policies"][0], "it is theirs");
        assert_eq!(decides(&[], &ours, &[], "shell"), "ask", "and ours comes after it");
    }

    #[test]
    fn claude_asks_before_it_reads_a_secret_whatever_the_user_allowed() {
        let meta = of("Claude").meta.unwrap();
        let ask = &meta["claudeCode"]["options"]["settings"]["permissions"]["ask"];
        let ask: Vec<String> = serde_json::from_value(ask.clone()).unwrap();
        for rule in ["Read(~/.ssh/**)", "Read(//**/.env)", "Read(//**/*.pem)"] {
            assert!(ask.iter().any(|has| has == rule), "{rule}");
        }
        assert!(
            ask.iter()
                .all(|rule| rule.starts_with("Read(~/") || rule.starts_with("Read(//")),
            "anything else counts from the folder of the talk: {ask:?}"
        );
    }

    #[test]
    fn the_path_is_the_users_own_with_what_sysman_finds_after_it() {
        let folders = ["/opt/y".into(), "/usr/bin".into()];
        let all = with_all(&"/home/me/.asdf/shims:/usr/bin".into(), &folders);
        assert_eq!(all, ["/home/me/.asdf/shims", "/usr/bin", "/opt/y"].map(PathBuf::from));
        assert_eq!(
            path_for(Path::new("/opt/y/it"), &all),
            "/opt/y:/home/me/.asdf/shims:/usr/bin"
        );
    }

    #[test]
    fn a_program_that_never_answers_does_not_hold_up_the_list() {
        let home = tempfile::tempdir().unwrap();
        program(home.path(), "claude", "sleep 100");
        let start = Instant::now();
        assert_eq!(
            version(&home.path().join("claude"), &[], Duration::from_millis(200)),
            None
        );
        assert!(start.elapsed() < Duration::from_secs(5));
    }
}
