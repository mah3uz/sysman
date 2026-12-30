use std::collections::BTreeMap;
use std::env;
use std::ffi::OsString;
use std::io::Read;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use serde_json::{Value, json};
use sysman_config::xdg;

use super::limit::{self, Held, Power};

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

struct Known {
    name: &'static str,
    program: &'static str,
    adapter: Option<&'static str>,
    args: &'static [&'static str],
    env: &'static [(&'static str, &'static str)],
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
    args: &[],
    env: &[],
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
        env: &[("DISABLE_AUTOUPDATER", "1")],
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
        env: &[("CODEX_ACP_EXTERNAL_SANDBOX", "true")],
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
        own: &[("GEMINI_CLI_HOME", "", ".gemini")],
        ..PLAIN
    },
    Known {
        name: "OpenCode",
        program: "opencode",
        args: &["acp"],
        settings: Some(("opencode.json", OPENCODE)),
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
    pub version: Option<String>,
    pub hosting: Hosting,
}

pub type Hosting = Result<Launch, Missing>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Missing {
    Adapter(&'static str),
    /// Only from this version on is it known how to make it ask.
    Newer(u32),
    /// It asks only where the kernel can hold it, and this one can't.
    Hold,
    NotTried,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Launch {
    pub(super) program: PathBuf,
    pub(super) args: Vec<String>,
    pub(super) env: BTreeMap<String, String>,
    pub(super) modes: Vec<String>,
    pub(super) settings: Option<(String, String)>,
    pub(super) meta: Option<Value>,
    pub(super) own: Vec<PathBuf>,
}

/// Asks each program found for its version, which can take seconds.
pub fn find() -> Vec<Agent> {
    let home = env::home_dir().unwrap_or_default();
    search(
        &folders(&env::var_os("PATH").unwrap_or_default(), &home),
        &limit::held(),
    )
}

fn folders(path: &OsString, home: &Path) -> Vec<PathBuf> {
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
        if folder.is_absolute() && !folder.ends_with("shims") && !all.contains(&folder) && folder.is_dir() {
            all.push(folder);
        }
    }
    all
}

fn search(folders: &[PathBuf], held: &Held) -> Vec<Agent> {
    let place = |name: &str| {
        folders.iter().map(|dir| dir.join(name)).find(|file| {
            file.metadata()
                .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        })
    };
    let hosted = KNOWN.iter().filter_map(|known| {
        let own = place(known.program);
        let speaks = known.adapter.map_or_else(|| own.clone(), &place);
        let program = own.or_else(|| speaks.clone())?;
        let version = version(&program, folders, VERSION_TAKES);
        let hosting = match (speaks, known.adapter) {
            (None, adapter) => Err(Missing::Adapter(adapter.unwrap_or(known.program))),
            (Some(_), _) if major(version.as_deref()) < known.oldest => Err(Missing::Newer(known.oldest)),
            (Some(_), _) if known.needs_hold && !held.stops(Power::WriteFiles) => Err(Missing::Hold),
            (Some(speaks), _) => Ok(launch(known, speaks, folders)),
        };
        Some(Agent {
            name: known.name,
            program,
            version,
            hosting,
        })
    });
    let others = UNTRIED.iter().filter_map(|&(name, program)| {
        let program = place(program)?;
        Some(Agent {
            name,
            version: version(&program, folders, VERSION_TAKES),
            program,
            hosting: Err(Missing::NotTried),
        })
    });
    hosted.chain(others).collect()
}

fn launch(known: &Known, program: PathBuf, folders: &[PathBuf]) -> Launch {
    let mut env: BTreeMap<_, _> = known.env.iter().map(|&(k, v)| (k.to_owned(), v.to_owned())).collect();
    if let Some(path) = path_for(&program, folders).into_string().ok().filter(|p| !p.is_empty()) {
        env.insert("PATH".to_owned(), path);
    }
    Launch {
        program,
        args: known.args.iter().map(|&a| a.to_owned()).collect(),
        env,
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

    fn program(folder: &Path, name: &str, script: &str) {
        fs::create_dir_all(folder).unwrap();
        fs::write(folder.join(name), format!("#!/bin/sh\n{script}\n")).unwrap();
        fs::set_permissions(folder.join(name), fs::Permissions::from_mode(0o755)).unwrap();
    }

    #[test]
    fn only_an_agent_that_can_be_made_to_ask_is_offered_as_hosted() {
        let home = tempfile::tempdir().unwrap();
        let bin = home.path().join(".local/bin");
        program(&bin, "claude", "echo '2.1.358 (Claude Code)'");
        program(&bin, "opencode", "echo 1.19.6");
        program(&bin, "copilot", "echo 1.0.129.");
        let find = || search(std::slice::from_ref(&bin), &limit::held());
        let found = find();
        let of = |name: &str| found.iter().find(|a| a.name == name).unwrap();
        assert_eq!(of("Claude").version.as_deref(), Some("2.1.358"));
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

        program(&bin, "claude-agent-acp", "echo 0.120.1");
        let found = find();
        let claude = &found.iter().find(|a| a.name == "Claude").unwrap();
        let launch = claude.hosting.as_ref().unwrap();
        assert_eq!(launch.program, bin.join("claude-agent-acp"));
        assert_eq!(launch.modes, ["default"], "the mode that asks is always set");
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
        assert!(hosting(1).is_ok());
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
