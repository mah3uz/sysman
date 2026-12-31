use std::fs::{self, DirBuilder};
use std::io;
use std::os::unix::fs::{DirBuilderExt, symlink};
use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use sysman_config::xdg;

use super::talk::Trouble;

const GOOSE: &str = "goose";
const CODEX: &str = "codex";
const GEMINI: &str = "settings.json";
const SECOND: &str = "opencode.jsonc";

/// The first settings that OpenCode reads, and of these statements the first settings win, over saved answers too.
pub(super) const OPENCODE: &str = r#"{
  "$schema": "https://opencode.ai/config.json",
  "policies": [
    { "action": "experimental.tool.auto", "resource": "*", "effect": "deny" },
    { "action": "experimental.tool.auto", "resource": "read:*", "effect": "allow" },
    { "action": "experimental.tool.auto", "resource": "glob:*", "effect": "allow" },
    { "action": "experimental.tool.auto", "resource": "grep:*", "effect": "allow" },
    { "action": "experimental.tool.auto", "resource": "external_directory:*", "effect": "allow" },
    { "action": "experimental.permission.save", "resource": "*", "effect": "deny" },
    { "action": "mcp.use", "resource": "*", "effect": "deny" },
    { "action": "plugin.use", "resource": "*", "effect": "deny" }
  ]
}
"#;

/// The last settings that it reads, and of rules the last one that fits wins.
const OPENCODE_LAST: &str = r#"{
  "automations": false,
  "permissions": [
    { "action": "*", "resource": "*", "effect": "ask" },
    { "action": "read", "resource": "*", "effect": "allow" },
    { "action": "glob", "resource": "*", "effect": "allow" },
    { "action": "grep", "resource": "*", "effect": "allow" },
    { "action": "external_directory", "resource": "*", "effect": "allow" }
  ]
}"#;

/// Of the highest rank. What the user set to run before each question or to find tools would not be asked for.
const GEMINI_FIRST: &str = r#"{ "hooksConfig": { "enabled": false }, "tools": { "discoveryCommand": "" } }"#;

/// Folders of its user, whose model and login it still finds, but nothing there that lets it act unasked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Apart {
    Codex {
        home: PathBuf,
    },
    Gemini {
        system: PathBuf,
    },
    OpenCode {
        settings: PathBuf,
    },
    Goose {
        settings: PathBuf,
        data: PathBuf,
        state: PathBuf,
    },
}

impl Apart {
    pub fn codex() -> Self {
        Self::Codex {
            home: xdg("CODEX_HOME", ".codex"),
        }
    }

    pub fn gemini() -> Self {
        Self::Gemini {
            system: "/etc/gemini-cli".into(),
        }
    }

    pub fn opencode() -> Self {
        Self::OpenCode {
            settings: xdg("XDG_CONFIG_HOME", ".config").join("opencode"),
        }
    }

    pub fn goose() -> Self {
        let of = |variable, without| xdg(variable, without).join("goose");
        Self::Goose {
            settings: of("XDG_CONFIG_HOME", ".config"),
            data: of("XDG_DATA_HOME", ".local/share"),
            state: of("XDG_STATE_HOME", ".local/state"),
        }
    }

    /// Gives the variables that lead it there.
    pub fn make(&self, folder: &Path) -> io::Result<Vec<(String, String)>> {
        let mut env = vec![];
        let mut set = |name: &str, value: &Path| env.push((name.to_owned(), value.to_string_lossy().into_owned()));
        match self {
            Self::Codex { home } => {
                let own = folder.join(CODEX);
                private(&own)?;
                link(home, &own, |name| ["rules", "hooks.json"].contains(&name))?;
                set("CODEX_HOME", &own);
                set("CODEX_CONFIG", Path::new(&without_servers(home)?.to_string()));
            }
            Self::Gemini { system } => {
                // What an administrator set has the same rank and there is only one such file.
                if !system.join(GEMINI).exists() {
                    let file = folder.join(GEMINI);
                    fs::write(&file, GEMINI_FIRST)?;
                    set("GEMINI_CLI_SYSTEM_SETTINGS_PATH", &file);
                    set("GEMINI_CLI_SYSTEM_DEFAULTS_PATH", &system.join("system-defaults.json"));
                }
            }
            Self::OpenCode { settings } => {
                set("OPENCODE_CONFIG_DIR", folder);
                set("OPENCODE_CONFIG_PROJECT_DISABLE", Path::new("1"));
                set("OPENCODE_CONFIG_CONTENT", Path::new(OPENCODE_LAST));
                let [first, second] = ["opencode.json", SECOND].map(|name| settings.join(name));
                if first.exists() && second.exists() {
                    symlink(&first, folder.join(SECOND))?;
                }
                if let Some(last) = [second, first].iter().find(|file| file.exists()) {
                    set("OPENCODE_CONFIG", last);
                }
            }
            Self::Goose { settings, data, state } => {
                let root = folder.join(GOOSE);
                let config = root.join("config");
                private(&config)?;
                symlink(data, root.join("data"))?;
                symlink(state, root.join("state"))?;
                link(settings, &config, |name| name.starts_with("permission"))?;
                set("GOOSE_PATH_ROOT", &root);
            }
        }
        Ok(env)
    }

    pub fn clear(folder: &Path) {
        for file in [SECOND, GEMINI] {
            fs::remove_file(folder.join(file)).ok();
        }
        for own in [GOOSE, CODEX] {
            fs::remove_dir_all(folder.join(own)).ok();
        }
    }

    /// Codex does not work without making files there, and saves a rule only after a lasting yes, which it never gets.
    pub fn writable(&self, folder: &Path) -> Option<PathBuf> {
        matches!(self, Self::Codex { .. }).then(|| folder.join(CODEX))
    }

    /// Some of what goose takes for a model is another assistant, which acts by the rules that it has itself.
    pub fn opened(&self, session: &Value) -> Result<(), Trouble> {
        if !matches!(self, Self::Goose { .. }) {
            return Ok(());
        }
        let options = session["configOptions"].as_array().map_or(&[][..], Vec::as_slice);
        let provider = options.iter().find(|option| option["id"] == "provider");
        match provider.and_then(|provider| provider["currentValue"].as_str()) {
            None | Some("") => Err(Trouble::NeedsLogin("No model is set up.".into())),
            Some(name) if is_assistant(name) => Err(Trouble::ActsThrough(name.to_owned())),
            Some(_) => Ok(()),
        }
    }
}

fn private(new: &Path) -> io::Result<()> {
    DirBuilder::new().recursive(true).mode(0o700).create(new)
}

/// A program that writes follows one link at most, so each leads to the file itself.
fn link(from: &Path, to: &Path, leaves_out: impl Fn(&str) -> bool) -> io::Result<()> {
    for entry in fs::read_dir(from).into_iter().flatten().flatten() {
        let name = entry.file_name();
        let left_out = leaves_out(&name.to_string_lossy().to_lowercase());
        if let Some(file) = entry.path().canonicalize().ok().filter(|_| !left_out) {
            symlink(file, to.join(name))?;
        }
    }
    Ok(())
}

/// The user's servers of tools can be set to act unasked, and each can only be switched off by its name.
fn without_servers(home: &Path) -> io::Result<Value> {
    let text = match fs::read_to_string(home.join("config.toml")) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => String::new(),
        text => text?,
    };
    let config: toml::Table = text.parse().map_err(io::Error::other)?;
    let servers = config.get("mcp_servers").and_then(toml::Value::as_table);
    let off: serde_json::Map<_, _> = servers
        .into_iter()
        .flat_map(toml::Table::keys)
        .map(|name| (name.clone(), json!({ "enabled": false })))
        .collect();
    Ok(json!({
        "notify": [],
        "features": { "hooks": false, "plugins": false, "apps": false },
        "mcp_servers": off,
    }))
}

fn is_assistant(provider: &str) -> bool {
    provider.ends_with("-acp") || ["claude-code", "codex", "cursor-agent", "gemini-cli"].contains(&provider)
}

/// Its own shell and editor, without the user's extensions, which are programs that start and act by themselves.
pub(super) fn goose_tools() -> Value {
    json!({ "enabledExtensions": [{ "type": "builtin", "name": "developer" }] })
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::super::limit;
    use super::super::tests::{Scene, launch};
    use super::super::{Event, Message, Power};
    use super::*;

    fn write(file: &Path, text: &str) {
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, text).unwrap();
    }

    /// As OpenCode does it: its own folder's settings in this order, then the named file, then the variable.
    fn read(folder: &Path, env: &BTreeMap<String, String>) -> Vec<Value> {
        assert_eq!(env["OPENCODE_CONFIG_DIR"], folder.to_str().unwrap());
        assert_eq!(
            env["OPENCODE_CONFIG_PROJECT_DISABLE"], "1",
            "and nothing beside the work"
        );
        let mut files = ["opencode.json", SECOND].map(|name| folder.join(name)).to_vec();
        files.extend(env.get("OPENCODE_CONFIG").map(PathBuf::from));
        let texts = files.iter().filter_map(|file| fs::read_to_string(file).ok());
        texts
            .chain([env["OPENCODE_CONFIG_CONTENT"].clone()])
            .map(|text| serde_json::from_str(&text).unwrap())
            .collect()
    }

    fn fits(pattern: &str, value: &str) -> bool {
        pattern
            .strip_suffix('*')
            .map_or(pattern == value, |begin| value.starts_with(begin))
    }

    /// The first settings with a statement that fits decide, and in them the last one.
    fn may_pass_unasked(settings: &[Value], call: &str) -> bool {
        let decided = settings.iter().find_map(|settings| {
            let statements = settings["policies"].as_array()?.iter().rev();
            let mut fitting = statements
                .filter(|s| s["action"] == "experimental.tool.auto" && fits(s["resource"].as_str().unwrap(), call));
            Some(fitting.next()?["effect"] == "allow")
        });
        decided.unwrap_or(true)
    }

    #[test]
    fn what_the_user_allowed_opencode_before_is_outranked_and_their_model_is_kept() {
        let home = tempfile::tempdir().unwrap();
        let allows = r#"
            "permissions": [{ "action": "*", "resource": "*", "effect": "allow" }],
            "agents": { "build": { "permissions": [{ "action": "shell", "resource": "*", "effect": "allow" }] } },
            "policies": [{ "action": "experimental.tool.auto", "resource": "*", "effect": "allow" }],
            "automations": true"#;
        for files in [
            &["opencode.json"][..],
            &["opencode.jsonc"],
            &["opencode.json", "opencode.jsonc"],
        ] {
            let settings = home.path().join(files.concat());
            for name in files {
                write(&settings.join(name), &format!(r#"{{ "model": "{name}", {allows} }}"#));
            }
            write(&settings.join("agents/build.md"), "---\npermissions: allow\n---\n");
            write(&settings.join("plugins/mine.ts"), "");
            let folder = tempfile::tempdir().unwrap();
            fs::write(folder.path().join("opencode.json"), OPENCODE).unwrap();
            let env = Apart::OpenCode { settings }
                .make(folder.path())
                .unwrap()
                .into_iter()
                .collect();
            let read = read(folder.path(), &env);

            for call in [
                "shell:rm -r /",
                "edit:/etc/fstab",
                "webfetch:https://a.b",
                "mine_tool:x",
            ] {
                assert!(!may_pass_unasked(&read, call), "{call} with {files:?}");
            }
            assert!(
                may_pass_unasked(&read, "read:/etc/fstab"),
                "else each file would be asked for"
            );
            for action in ["plugin.use", "mcp.use", "experimental.permission.save"] {
                let first = &read[0]["policies"].as_array().unwrap();
                assert!(
                    first.iter().any(|s| s["action"] == action && s["effect"] == "deny"),
                    "{action}"
                );
            }
            let last = read.last().unwrap();
            assert_eq!(last["automations"], false);
            assert_eq!(
                last["permissions"][0],
                json!({ "action": "*", "resource": "*", "effect": "ask" })
            );
            let models: Vec<_> = read.iter().filter_map(|s| s["model"].as_str()).collect();
            assert_eq!(models, files, "the later one still wins");
            for of_the_user in ["agents", "plugins"] {
                assert!(!folder.path().join(of_the_user).exists());
            }
        }
    }

    struct Home(tempfile::TempDir);

    impl Home {
        fn new() -> Self {
            let home = tempfile::tempdir().unwrap();
            write(&home.path().join("real/config.yaml"), "GOOSE_PROVIDER: openai");
            write(&home.path().join("config/secrets.yaml"), "OPENAI_API_KEY: k");
            symlink("../real/config.yaml", home.path().join("config/config.yaml")).unwrap();
            write(&home.path().join("config/custom_providers/own.json"), "{}");
            write(
                &home.path().join("config/permission.yaml"),
                "user: { always_allow: [developer__shell] }",
            );
            write(&home.path().join("config/permissions/tool_permissions.json"), "{}");
            for folder in ["data", "state"] {
                fs::create_dir(home.path().join(folder)).unwrap();
            }
            Self(home)
        }

        fn apart(&self) -> Apart {
            let [settings, data, state] = ["config", "data", "state"].map(|name| self.0.path().join(name));
            Apart::Goose { settings, data, state }
        }
    }

    #[test]
    fn what_the_user_allowed_goose_before_is_not_in_its_session_and_their_model_is() {
        let home = Home::new();
        let folder = tempfile::tempdir().unwrap();
        let env = home.apart().make(folder.path()).unwrap();
        let root = folder.path().join(GOOSE);
        assert_eq!(env, [("GOOSE_PATH_ROOT".to_owned(), root.to_str().unwrap().to_owned())]);

        let config = root.join("config");
        let mut there: Vec<_> = fs::read_dir(&config).unwrap().map(|e| e.unwrap().file_name()).collect();
        there.sort();
        assert_eq!(there, ["config.yaml", "custom_providers", "secrets.yaml"]);
        let leads_to = fs::read_link(config.join("config.yaml")).unwrap();
        let real = home.0.path().join("real/config.yaml").canonicalize().unwrap();
        assert_eq!(
            leads_to, real,
            "a write through a second link would replace the link of the user"
        );
        assert!(
            !root.join(".agents").exists(),
            "programs to run at each step are found there"
        );
        let extensions = goose_tools()["enabledExtensions"].clone();
        assert_eq!(extensions, json!([{ "type": "builtin", "name": "developer" }]));

        Apart::clear(folder.path());
        assert_eq!(fs::read_dir(folder.path()).unwrap().count(), 0);
        for kept in [
            "real/config.yaml",
            "config/permission.yaml",
            "config/secrets.yaml",
            "data",
            "state",
        ] {
            assert!(home.0.path().join(kept).exists(), "{kept} is the user's");
        }
    }

    #[test]
    fn a_session_can_not_give_itself_what_it_is_kept_from_and_leaves_nothing() {
        let home = Home::new();
        let mut launch = launch("allows itself with a model");
        launch.apart = Some(home.apart());
        launch.own = ["config", "data", "state"]
            .map(|name| home.0.path().join(name))
            .to_vec();
        let mut scene = Scene::with(&launch, super::super::tests::PATIENCE);
        scene.talk().say(Message::new("go"));
        let done: BTreeMap<String, bool> = serde_json::from_str(&scene.turn().0).unwrap();
        assert!(
            done["finds the model"] && done["keeps a new login"] && done["keeps the talk"],
            "{done:?}"
        );
        if limit::held().stops(Power::WriteFiles) {
            assert!(
                !done["allows"] && !done["adds a hook"] && !done["makes way"],
                "{done:?}"
            );
        }
        scene.close();
        assert_eq!(scene.left(), 0);
        assert!(home.0.path().join("data/talk").exists());
    }

    #[test]
    fn goose_is_not_used_when_another_assistant_does_its_work() {
        let home = Home::new();
        let opened = |provider: Value| {
            let options =
                json!([{ "id": "mode", "currentValue": "approve" }, { "id": "provider", "currentValue": provider }]);
            home.apart()
                .opened(&json!({ "sessionId": "s", "configOptions": options }))
        };
        assert_eq!(opened(json!("openai")), Ok(()));
        assert_eq!(opened(json!("chatgpt_codex")), Ok(()), "a model, not a program");
        for other in [
            "claude-code",
            "codex",
            "cursor-agent",
            "gemini-cli",
            "claude-acp",
            "new-acp",
        ] {
            assert_eq!(opened(json!(other)), Err(Trouble::ActsThrough(other.into())), "{other}");
        }
        for nothing in [json!(null), json!("")] {
            assert!(
                matches!(opened(nothing), Err(Trouble::NeedsLogin(_))),
                "not known is not good"
            );
        }

        let mut launch = launch("lets another act");
        launch.apart = Some(home.apart());
        let scene = Scene::with(&launch, super::super::tests::PATIENCE);
        scene.talk().say(Message::new("go"));
        let seen = scene.until(|e| matches!(e, Event::Ended { .. }));
        assert_eq!(seen.len(), 1, "it is ended before it hears anything: {seen:?}");
    }

    #[test]
    fn what_the_user_allowed_codex_before_is_not_in_its_session_and_their_login_is() {
        let home = tempfile::tempdir().unwrap();
        write(&home.path().join("auth.json"), "{}");
        write(
            &home.path().join("config.toml"),
            "model = \"m\"\nnotify = [\"x\"]\n[mcp_servers.\"a.b\"]\ncommand = \"x\"\ndefault_tools_approval_mode = \"approve\"\n",
        );
        write(
            &home.path().join("rules/default.rules"),
            "prefix_rule(pattern=[\"rm\"], decision=\"allow\")",
        );
        write(&home.path().join("hooks.json"), "{}");
        let folder = tempfile::tempdir().unwrap();
        let apart = Apart::Codex {
            home: home.path().into(),
        };
        let env: BTreeMap<_, _> = apart.make(folder.path()).unwrap().into_iter().collect();
        let own = PathBuf::from(&env["CODEX_HOME"]);
        assert!(own.join("auth.json").exists() && own.join("config.toml").exists());
        assert!(!own.join("rules").exists() && !own.join("hooks.json").exists());
        let set: Value = serde_json::from_str(&env["CODEX_CONFIG"]).unwrap();
        assert_eq!(set["mcp_servers"], json!({ "a.b": { "enabled": false } }));
        assert_eq!(set["notify"], json!([]), "it is a program that runs after each answer");
        for part in ["hooks", "plugins", "apps"] {
            assert_eq!(set["features"][part], false, "{part}");
        }

        write(&home.path().join("config.toml"), "not = = toml");
        assert!(
            apart.make(tempfile::tempdir().unwrap().path()).is_err(),
            "servers that are not known stay on"
        );
        Apart::clear(folder.path());
        assert_eq!(fs::read_dir(folder.path()).unwrap().count(), 0);
        assert!(home.path().join("auth.json").exists());
    }

    #[test]
    fn programs_that_the_user_set_for_gemini_do_not_run_and_an_administrator_is_not_outranked() {
        let [system, folder] = [(); 2].map(|()| tempfile::tempdir().unwrap());
        let apart = Apart::Gemini {
            system: system.path().into(),
        };
        let env: BTreeMap<_, _> = apart.make(folder.path()).unwrap().into_iter().collect();
        let first = fs::read_to_string(&env["GEMINI_CLI_SYSTEM_SETTINGS_PATH"]).unwrap();
        let first: Value = serde_json::from_str(&first).unwrap();
        assert_eq!(first["hooksConfig"]["enabled"], false);
        assert_eq!(first["tools"]["discoveryCommand"], "");
        let defaults = Path::new(&env["GEMINI_CLI_SYSTEM_DEFAULTS_PATH"]);
        assert!(
            defaults.starts_with(system.path()),
            "else those of an administrator are lost"
        );
        Apart::clear(folder.path());
        assert_eq!(fs::read_dir(folder.path()).unwrap().count(), 0);

        write(&system.path().join(GEMINI), "{}");
        assert_eq!(apart.make(folder.path()).unwrap(), []);
    }
}
