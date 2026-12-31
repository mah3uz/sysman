use std::collections::BTreeMap;
use std::env;
use std::ffi::OsString;
use std::io::Read;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use serde_json::{Value, json};
use sysman_config::xdg;

use super::limit::{self, Held, Power};
use super::setup::{self, Runs};

const VERSION_TAKES: Duration = Duration::from_secs(15);
const VERSION_BYTES: u64 = 4096;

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

pub(super) const SETTINGS: &str = "{settings}";
pub(super) const TEMPORARY: &str = "{temporary}";

/// All that an agent learns of the environment besides its own names: other variables hold keys or make it ask less.
const PASSED: &[&str] = &[
    "HOME",
    "USER",
    "LOGNAME",
    "SHELL",
    "LANG",
    "LANGUAGE",
    "TZ",
    "XDG_CONFIG_HOME",
    "XDG_DATA_HOME",
    "XDG_STATE_HOME",
    "XDG_CACHE_HOME",
    "HTTP_PROXY",
    "HTTPS_PROXY",
    "ALL_PROXY",
    "NO_PROXY",
    "http_proxy",
    "https_proxy",
    "all_proxy",
    "no_proxy",
    "SSL_CERT_FILE",
    "SSL_CERT_DIR",
    "NODE_EXTRA_CA_CERTS",
];

/// For agents that let their user choose among many.
const PROVIDERS: &[&str] = &[
    "ANTHROPIC_API_KEY",
    "OPENAI_API_KEY",
    "GEMINI_API_KEY",
    "GOOGLE_API_KEY",
    "GOOGLE_GENERATIVE_AI_API_KEY",
    "OPENROUTER_API_KEY",
    "GROQ_API_KEY",
    "MISTRAL_API_KEY",
    "DEEPSEEK_API_KEY",
    "XAI_API_KEY",
];

struct Known {
    name: &'static str,
    program: &'static str,
    adapter: Option<&'static str>,
    /// How the adapter is told to use the user's own program, and the oldest one that it can use.
    takes: Option<(&'static str, [u32; 3])>,
    args: &'static [&'static str],
    env: &'static [(&'static str, &'static str)],
    /// Names of its own for an account or a model, passed on from sysman's environment.
    keys: &'static [&'static [&'static str]],
    /// Its asking mode counts on somebody else to hold it.
    needs_hold: bool,
    modes: &'static [&'static str],
    /// A file beside its folder; [`SETTINGS`] in `args` stands for it.
    settings: Option<(&'static str, &'static str)>,
    meta: Option<fn() -> Value>,
    oldest: u32,
    own: &'static [(&'static str, &'static str, &'static str)],
}

const PLAIN: Known = Known {
    name: "",
    program: "",
    adapter: None,
    takes: None,
    args: &[],
    env: &[],
    keys: &[],
    needs_hold: false,
    modes: &[],
    settings: None,
    meta: None,
    oldest: 0,
    own: &[],
};

static KNOWN: &[Known] = &[
    Known {
        name: "Claude",
        program: "claude",
        adapter: Some("claude-agent-acp"),
        takes: Some(("CLAUDE_CODE_EXECUTABLE", [2, 1, 327])),
        env: &[("DISABLE_AUTOUPDATER", "1"), ("CLAUDE_CODE_TMPDIR", TEMPORARY)],
        keys: &[&[
            "ANTHROPIC_API_KEY",
            "ANTHROPIC_AUTH_TOKEN",
            "ANTHROPIC_BASE_URL",
            "CLAUDE_CODE_OAUTH_TOKEN",
        ]],
        modes: &["default"],
        meta: Some(claude),
        own: &[
            ("CLAUDE_CONFIG_DIR", ".claude", ""),
            ("", ".claude.json", ""),
            ("XDG_CACHE_HOME", ".cache", "claude-cli-nodejs"),
            ("XDG_STATE_HOME", ".local/state", "claude"),
        ],
        ..PLAIN
    },
    Known {
        name: "Codex",
        program: "codex",
        adapter: Some("codex-acp"),
        takes: Some(("CODEX_PATH", [0, 166, 0])),
        env: &[("CODEX_ACP_EXTERNAL_SANDBOX", "true")],
        keys: &[&["OPENAI_API_KEY", "CODEX_API_KEY"]],
        needs_hold: true,
        modes: &["external-sandbox"],
        own: &[("CODEX_HOME", ".codex", "")],
        ..PLAIN
    },
    Known {
        name: "Gemini",
        program: "gemini",
        args: &["--acp", "--approval-mode", "default", "--admin-policy", SETTINGS],
        modes: &["default"],
        settings: Some(("policy.toml", GEMINI)),
        keys: &[&[
            "GEMINI_API_KEY",
            "GOOGLE_API_KEY",
            "GOOGLE_CLOUD_PROJECT",
            "GOOGLE_CLOUD_LOCATION",
            "GOOGLE_GENAI_USE_VERTEXAI",
            "GOOGLE_APPLICATION_CREDENTIALS",
        ]],
        own: &[("GEMINI_CLI_HOME", "", ".gemini")],
        ..PLAIN
    },
    Known {
        name: "OpenCode",
        program: "opencode",
        args: &["acp"],
        settings: Some(("opencode.json", OPENCODE)),
        keys: &[PROVIDERS, &["OPENCODE_API_KEY"]],
        oldest: 2,
        own: &[
            ("XDG_CONFIG_HOME", ".config", "opencode"),
            ("XDG_DATA_HOME", ".local/share", "opencode"),
            ("XDG_STATE_HOME", ".local/state", "opencode"),
            ("XDG_CACHE_HOME", ".cache", "opencode"),
        ],
        ..PLAIN
    },
    Known {
        name: "goose",
        program: "goose",
        args: &["acp"],
        env: &[("GOOSE_MODE", "approve")],
        keys: &[PROVIDERS, &["GOOSE_PROVIDER", "GOOSE_MODEL"]],
        modes: &["approve"],
        own: &[
            ("XDG_CONFIG_HOME", ".config", "goose"),
            ("XDG_DATA_HOME", ".local/share", "goose"),
            ("XDG_STATE_HOME", ".local/state", "goose"),
        ],
        ..PLAIN
    },
];

const UNTRIED: &[(&str, &str)] = &[
    ("Copilot", "copilot"),
    ("Cursor", "cursor-agent"),
    ("Qwen Code", "qwen"),
    ("Kimi", "kimi"),
    ("Auggie", "auggie"),
    ("Droid", "droid"),
    ("Amp", "amp"),
    ("Mistral Vibe", "vibe"),
    ("Cline", "cline"),
    ("Antigravity", "agy"),
    ("Grok", "grok"),
];

/// Settings of the user can allow commands beforehand or run hooks; without them each change is asked for.
fn claude() -> Value {
    json!({ "claudeCode": { "options": { "settingSources": [], "allowDangerouslySkipPermissions": false } } })
}

/// Of the highest rank, so that nothing the user allowed beforehand passes unasked.
const GEMINI: &str = r#"[[rule]]
toolName = ["run_shell_command", "write_file", "replace", "web_fetch", "invoke_agent", "activate_skill", "mcp_*"]
decision = "ask_user"
priority = 999
"#;

/// The last rule that fits wins, and a file nearer to the folder comes after the user's own.
const OPENCODE: &str = r#"{
  "$schema": "https://opencode.ai/config.json",
  "permissions": [
    { "action": "*", "resource": "*", "effect": "ask" },
    { "action": "read", "resource": "*", "effect": "allow" },
    { "action": "glob", "resource": "*", "effect": "allow" },
    { "action": "grep", "resource": "*", "effect": "allow" },
    { "action": "external_directory", "resource": "*", "effect": "allow" }
  ]
}
"#;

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
    Newer(u32),
    /// It asks only where the kernel can hold it, and this one can't.
    Hold,
    NotTried,
    /// Its version decides, and it was not run to learn it.
    Unasked,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Launch {
    pub(super) program: PathBuf,
    pub(super) args: Vec<String>,
    pub(super) env: BTreeMap<String, String>,
    pub(super) passes: Vec<String>,
    pub(super) modes: Vec<String>,
    pub(super) settings: Option<(String, String)>,
    pub(super) meta: Option<Value>,
    pub(crate) own: Vec<PathBuf>,
    pub(super) in_use: Option<PathBuf>,
}

impl Launch {
    /// Of an assistant that is not there: there is nothing that could be started.
    #[cfg(any(test, debug_assertions, feature = "test-support"))]
    pub fn nowhere() -> Self {
        Self::plain("/nonexistent".into())
    }

    pub(super) fn plain(program: PathBuf) -> Self {
        Self {
            program,
            args: vec![],
            env: BTreeMap::new(),
            passes: vec![],
            modes: vec![],
            settings: None,
            meta: None,
            own: vec![],
            in_use: None,
        }
    }
}

/// Runs a program only where its version decides, which can take seconds.
pub fn find() -> Vec<Agent> {
    look(&usual(), &limit::held(), Some(VERSION_TAKES), &setup::root())
}

/// As [`find`], but runs nothing.
pub fn present() -> Vec<Agent> {
    look(&usual(), &limit::held(), None, &setup::root())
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
pub(super) fn trusted(path: &Path, is_folder: bool) -> bool {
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

/// The part of `all` that an agent is given: a short list and the names in `passes`.
pub(crate) fn environment(
    all: impl IntoIterator<Item = (OsString, OsString)>,
    passes: &[String],
) -> BTreeMap<String, String> {
    all.into_iter()
        .filter_map(|(name, value)| Some((name.into_string().ok()?, value.into_string().ok()?)))
        .filter(|(name, _)| PASSED.contains(&name.as_str()) || name.starts_with("LC_") || passes.contains(name))
        .collect()
}

#[cfg(test)]
fn search(folders: &[PathBuf], held: &Held) -> Vec<Agent> {
    look(folders, held, Some(VERSION_TAKES), Path::new("/nonexistent"))
}

pub(super) fn place(name: &str, folders: &[PathBuf]) -> Option<PathBuf> {
    folders.iter().map(|dir| dir.join(name)).find(|file| can_run(file))
}

fn can_run(file: &Path) -> bool {
    file.metadata()
        .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        && trusted(file, false)
}

type Speaks = (Runs, Option<PathBuf>);

/// Without `ask` no program is run.
pub(super) fn look(folders: &[PathBuf], held: &Held, ask: Option<Duration>, root: &Path) -> Vec<Agent> {
    let hosted = KNOWN.iter().filter_map(|known| hosted(known, folders, held, ask, root));
    let others = UNTRIED.iter().filter_map(|&(name, program)| {
        let program = place(program, folders)?;
        Some(Agent {
            name,
            version: None,
            program,
            hosting: Err(Missing::NotTried),
        })
    });
    hosted.chain(others).collect()
}

/// As [`find`], and runs no other one.
pub(super) fn find_one(name: &str) -> Option<Agent> {
    hosted(
        known(name)?,
        &usual(),
        &limit::held(),
        Some(VERSION_TAKES),
        &setup::root(),
    )
}

fn hosted(known: &Known, folders: &[PathBuf], held: &Held, ask: Option<Duration>, root: &Path) -> Option<Agent> {
    let place = |name: &str| place(name, folders);
    let own = place(known.program);
    let made = setup::made(root, known.name)
        .filter(|made| can_run(&made.program) && made.files().all(|file| trusted(file, false)));
    let asked = |program: &Path| version(program, folders, ask?);
    let (version, speaks) = match known.adapter {
        Some(adapter) => {
            let runs = place(adapter).map(Runs::of_user).or(made);
            connected(known, adapter, own.clone(), runs, asked)
        }
        None => alone(known, own.clone(), made, asked, ask.is_some()),
    };
    let program = own.or_else(|| Some(speaks.as_ref().ok()?.0.program.clone()))?;
    let hosting = speaks.and_then(|(runs, own)| {
        if known.needs_hold && !held.stops(Power::WriteFiles) {
            return Err(Missing::Hold);
        }
        Ok(launch(known, runs, own.as_deref(), folders))
    });
    Some(Agent {
        name: known.name,
        program,
        version,
        hosting,
    })
}

fn alone(
    known: &Known,
    own: Option<PathBuf>,
    made: Option<Runs>,
    asked: impl FnOnce(&Path) -> Option<String>,
    asks: bool,
) -> (Option<String>, Result<Speaks, Missing>) {
    if known.oldest == 0 {
        let runs = own.map(Runs::of_user).or(made);
        return (
            None,
            runs.map(|runs| (runs, None)).ok_or(Missing::Adapter(known.program)),
        );
    }
    let version = own.as_deref().and_then(asked);
    let fits = major(version.as_deref()) >= known.oldest;
    let missing = if asks {
        Missing::Newer(known.oldest)
    } else {
        Missing::Unasked
    };
    match (own.filter(|_| fits), made) {
        (Some(own), _) => (version, Ok((Runs::of_user(own), None))),
        (None, Some(made)) => (made.version.clone(), Ok((made, None))),
        (None, None) => (version, Err(missing)),
    }
}

fn connected(
    known: &Known,
    adapter: &'static str,
    own: Option<PathBuf>,
    runs: Option<Runs>,
    asked: impl FnOnce(&Path) -> Option<String>,
) -> (Option<String>, Result<Speaks, Missing>) {
    let Some(runs) = runs else {
        return (None, Err(Missing::Adapter(adapter)));
    };
    let version = own.as_deref().and_then(asked);
    let fits = version.as_deref().map(|version| fits(known, version));
    // One that did not say its version is still better than none.
    let own = own.filter(|_| fits.unwrap_or(!runs.whole));
    if own.is_none() && !runs.whole {
        return (version, Err(Missing::Adapter(adapter)));
    }
    (version, Ok((runs, own)))
}

fn fits(known: &Known, version: &str) -> bool {
    let mut parts = version.split('.').map(|n| n.parse().unwrap_or(0));
    let version: [u32; 3] = std::array::from_fn(|_| parts.next().unwrap_or(0));
    known.takes.is_some_and(|(_, oldest)| version >= oldest)
}

fn known(name: &str) -> Option<&'static Known> {
    KNOWN.iter().find(|known| known.name == name)
}

/// The user's own program, if an adapter can use it. Runs it to learn that.
pub(super) fn usable(name: &str, folders: &[PathBuf]) -> Option<PathBuf> {
    let known = known(name)?;
    let own = place(known.program, folders)?;
    let version = version(&own, folders, VERSION_TAKES)?;
    fits(known, &version).then_some(own)
}

pub(super) fn is_there(name: &str, folders: &[PathBuf]) -> Option<PathBuf> {
    place(known(name)?.program, folders)
}

pub(super) fn can_be_held(name: &str, held: &Held) -> bool {
    known(name).is_none_or(|known| !known.needs_hold || held.stops(Power::WriteFiles))
}

pub(super) fn launch_of(name: &str, runs: Runs, own: Option<&Path>, folders: &[PathBuf]) -> Option<Launch> {
    Some(launch(known(name)?, runs, own, folders))
}

/// 0 for a program that does not say it.
pub(super) fn major_of(program: &Path, folders: &[PathBuf]) -> u32 {
    major(version(program, folders, VERSION_TAKES).as_deref())
}

fn launch(known: &Known, runs: Runs, own: Option<&Path>, folders: &[PathBuf]) -> Launch {
    let Runs {
        program, args, in_use, ..
    } = runs;
    let mut env: BTreeMap<_, _> = known.env.iter().map(|&(k, v)| (k.to_owned(), v.to_owned())).collect();
    if let Some(path) = path_for(&program, folders).into_string().ok().filter(|p| !p.is_empty()) {
        env.insert("PATH".to_owned(), path);
    }
    if let (Some((variable, _)), Some(own)) = (known.takes, own) {
        env.insert(variable.to_owned(), own.to_string_lossy().into_owned());
    }
    Launch {
        program,
        args: args
            .into_iter()
            .chain(known.args.iter().map(|&a| a.to_owned()))
            .collect(),
        env,
        passes: known
            .keys
            .concat()
            .into_iter()
            .chain(known.own.iter().map(|own| own.0))
            .map(str::to_owned)
            .collect(),
        modes: known.modes.iter().map(|&m| m.to_owned()).collect(),
        settings: known.settings.map(|(name, text)| (name.to_owned(), text.to_owned())),
        meta: known.meta.map(|make| make()),
        own: known
            .own
            .iter()
            .map(|(variable, without, below)| {
                let base = xdg(variable, without);
                if below.is_empty() { base } else { base.join(below) }
            })
            .collect(),
        in_use,
    }
}

/// A script beside its interpreter must find that one first, and a program started from a menu has a short `PATH`.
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
        .env_clear()
        .envs(environment(env::vars_os(), &[]))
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
        program(&bin, "claude", "touch \"$0.ran\"");
        program(&bin, "opencode", "echo 1.19.6");
        program(&bin, "copilot", "touch \"$0.ran\"");
        let find = || search(std::slice::from_ref(&bin), &limit::held());
        let found = find();
        let of = |name: &str| found.iter().find(|a| a.name == name).unwrap();
        assert_eq!(of("OpenCode").version.as_deref(), Some("1.19.6"));
        assert_eq!(of("Claude").hosting, Err(Missing::Adapter("claude-agent-acp")));
        assert_eq!(
            of("OpenCode").hosting,
            Err(Missing::Newer(2)),
            "its older settings are others"
        );
        assert_eq!(of("Copilot").hosting, Err(Missing::NotTried));
        assert!(
            !found.iter().any(|a| a.name == "Codex"),
            "what is not there is not listed"
        );

        program(&bin, "claude-agent-acp", "touch \"$0.ran\"");
        let found = find();
        let ran = fs::read_dir(&bin)
            .unwrap()
            .flatten()
            .filter(|e| e.path().extension().is_some());
        assert_eq!(ran.count(), 0, "a program is not run just to be listed");
        let claude = &found.iter().find(|a| a.name == "Claude").unwrap();
        let launch = claude.hosting.as_ref().unwrap();
        assert_eq!(launch.program, bin.join("claude-agent-acp"));
        assert_eq!(launch.modes, ["default"], "the mode that asks is always set");
    }

    #[test]
    fn looking_for_what_is_there_runs_nothing() {
        // a page that only tells how things are must not start a program of another maker
        let bin = tempfile::tempdir().unwrap();
        program(bin.path(), "opencode", "touch \"$0.ran\"; echo 2.0.0");
        let found = look(
            &[bin.path().to_owned()],
            &limit::held(),
            None,
            Path::new("/nonexistent"),
        );
        assert_eq!(found[0].hosting, Err(Missing::Unasked));
        assert!(!bin.path().join("opencode.ran").exists());
    }

    #[test]
    fn codex_is_not_offered_where_nothing_holds_it() {
        let home = tempfile::tempdir().unwrap();
        program(home.path(), "codex-acp", "echo 2.18.0");
        let hosting = |abi| search(&[home.path().to_owned()], &Held::under(abi)).remove(0).hosting;
        assert_eq!(
            hosting(0),
            Err(Missing::Hold),
            "its asking mode has no sandbox of its own"
        );
        assert_eq!(
            hosting(8),
            Err(Missing::Hold),
            "a request to another program gets round it"
        );
        assert!(hosting(9).is_ok());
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
        program(&bin, "copilot", "");
        let mode = |path: &Path, mode| fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
        let listed = || {
            let path = OsString::from(&bin);
            search(&folders(&path, home.path())[..1], &limit::held())
                .iter()
                .any(|a| a.program.starts_with(&bin))
        };
        assert!(listed());
        mode(&bin.join("copilot"), 0o757);
        assert!(!listed(), "others may write to the file");
        mode(&bin.join("copilot"), 0o755);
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

    #[test]
    fn an_agent_is_given_its_own_key_and_none_of_the_others() {
        let names = [
            "HOME",
            "LC_TIME",
            "PATH",
            "ANTHROPIC_API_KEY",
            "GITHUB_TOKEN",
            "OPENAI_API_KEY",
            "CLAUDE_CONFIG_DIR",
            "GOOSE_MODE",
            "NODE_OPTIONS",
            "LD_PRELOAD",
            "DBUS_SESSION_BUS_ADDRESS",
            "XDG_RUNTIME_DIR",
            "WAYLAND_DISPLAY",
            "DISPLAY",
            "SSH_AUTH_SOCK",
            "TMUX",
        ];
        let all = names.map(|name| (name.into(), "x".into()));
        let claude = launch(&KNOWN[0], Runs::of_user("/usr/bin/claude-agent-acp".into()), None, &[]);
        let passed: Vec<_> = environment(all, &claude.passes).into_keys().collect();
        assert_eq!(passed, ["ANTHROPIC_API_KEY", "CLAUDE_CONFIG_DIR", "HOME", "LC_TIME"]);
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
