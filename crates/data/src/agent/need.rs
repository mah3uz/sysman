use std::path::PathBuf;

use super::find::{self, Agent, Missing, VERSION_TAKES};
use super::local::{HOST, Lack, Local};

/// The key in the app's settings for the one that Ask uses first; the value is an [`Assistant::name`].
pub const FIRST: &str = "ask.assistant";
pub const NEEDS_NODE: &str = "It needs Node.js 22 or newer with npm: install them with your package manager.";
pub(super) const OLDEST_NODE: u32 = 22;
const RUN: &str = "Run this in a terminal. sysman connects by itself when it is done.";

/// An assistant, and what is to be done to use it in Ask. Without an account it can be connected and still ask for one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Assistant {
    pub name: &'static str,
    pub maker: &'static str,
    pub state: State,
    pub program: Option<PathBuf>,
    pub step: Option<Step>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Connected,
    /// It is here, and only what connects it is missing.
    NotConnected,
    /// It is connected, but the Node.js that runs the connector is missing or too old.
    NeedsNode,
    TooOld(&'static str),
    Absent,
}

/// What the user does themselves: nothing of it is ever run or fetched here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Step {
    pub words: String,
    pub command: Option<String>,
    pub page: Option<&'static str>,
}

impl State {
    pub fn word(self) -> &'static str {
        match self {
            Self::Connected => "Connected",
            Self::Absent => "Not installed",
            _ => "Not connected",
        }
    }
}

impl Assistant {
    pub fn is_here(&self) -> bool {
        self.program.is_some()
    }

    /// Whether the user can do something about it.
    pub fn can_be_connected(&self) -> bool {
        self.is_here() && self.state != State::Connected
    }
}

struct Known {
    name: &'static str,
    maker: &'static str,
    page: &'static str,
    sign_in: &'static str,
    package: Option<&'static str>,
    /// Also named where it is not installed.
    offered: bool,
}

const KNOWN: &[Known] = &[
    Known {
        name: "Claude",
        maker: "Anthropic",
        page: "https://code.claude.com/docs/en/setup",
        sign_in: "claude auth login",
        package: Some("@agentclientprotocol/claude-agent-acp@0.120.1"),
        offered: true,
    },
    Known {
        name: "Codex",
        maker: "OpenAI",
        page: "https://learn.chatgpt.com/docs/codex/cli",
        sign_in: "codex login",
        package: Some("@agentclientprotocol/codex-acp@2.18.0"),
        offered: true,
    },
    Known {
        name: "Gemini",
        maker: "Google",
        page: "https://www.geminicli.com/docs/get-started/installation",
        sign_in: "gemini",
        package: None,
        offered: false,
    },
    Known {
        name: "Antigravity",
        maker: "Google",
        page: "https://antigravity.google/docs/getting-started/?tab=cli",
        sign_in: "agy",
        package: None,
        offered: true,
    },
    Known {
        name: "OpenCode",
        maker: "Anomaly",
        page: "https://opencode.ai/docs/",
        sign_in: "opencode auth login",
        package: None,
        offered: true,
    },
    Known {
        name: "goose",
        maker: "Agentic AI Foundation",
        page: "https://goose-docs.ai/docs/getting-started/installation",
        sign_in: "goose configure",
        package: None,
        offered: true,
    },
];

pub(crate) fn too_old(name: &str, oldest: &str) -> String {
    format!("sysman works with {name} {oldest} and newer. Update {name}, then come back.")
}

/// The command that signs in to it, to be run in a terminal.
pub fn sign_in(name: &str) -> Option<&'static str> {
    KNOWN.iter().find(|known| known.name == name).map(|known| known.sign_in)
}

/// The assistants on this computer and those that could be. Blocks: some are run to learn their version.
pub fn look() -> Vec<Assistant> {
    look_in(&find::usual())
}

/// The model on this computer, in the same words as the others.
pub fn of_local(local: &Local) -> Assistant {
    let page = KNOWN.iter().find(|known| known.name == HOST).map(|known| known.page);
    let (state, words, page) = match &local.agent.hosting {
        Ok(_) => (State::Connected, None, None),
        Err(Missing::Newer(oldest)) => (State::TooOld(oldest), Some(too_old(HOST, oldest)), page),
        Err(Missing::Model(Lack::Host)) => (State::Absent, Some(Lack::Host.text()), page),
        Err(Missing::Model(lack)) => (
            State::NotConnected,
            Some(format!("{}. {}", lack.title(), lack.text())),
            None,
        ),
        Err(_) => (State::NotConnected, None, page),
    };
    Assistant {
        name: local.agent.name,
        maker: "this computer",
        state,
        program: Some(local.agent.program.clone()).filter(|program| !program.as_os_str().is_empty()),
        step: words.map(|words| Step {
            words,
            command: None,
            page,
        }),
    }
}

/// Whether what connects it is there. Runs nothing.
pub fn connector_is_there(name: &str) -> bool {
    find::connector(name, &find::usual()).is_some()
}

fn look_in(folders: &[PathBuf]) -> Vec<Assistant> {
    let agents = find::look(folders, Some(VERSION_TAKES));
    let found = KNOWN.iter().filter_map(|known| {
        let agent = agents.iter().find(|agent| agent.name == known.name);
        let state = match state(agent)? {
            State::Absent if !known.offered => return None,
            state => state,
        };
        // Looked at only where it is said: each of the two runs a program.
        let asks = state == State::NotConnected;
        let node = !asks || find::has_node(None, folders, Some(VERSION_TAKES)) && find::place("npm", folders).is_some();
        let own = asks && find::is_usable(known.name, folders);
        Some(known.assistant(state, agent.map(|agent| agent.program.clone()), node, own))
    });
    found.collect()
}

fn state(agent: Option<&Agent>) -> Option<State> {
    Some(match agent.map(|agent| &agent.hosting) {
        None => State::Absent,
        Some(Ok(_)) => State::Connected,
        Some(Err(Missing::Adapter(_))) => State::NotConnected,
        Some(Err(Missing::Node)) => State::NeedsNode,
        Some(Err(Missing::Newer(oldest))) => State::TooOld(oldest),
        Some(Err(Missing::Unasked | Missing::Model(_))) => return None,
    })
}

impl Known {
    /// `node`: what installs and runs the connector is there. `own`: the connector can use the user's own program.
    fn assistant(&self, state: State, program: Option<PathBuf>, node: bool, own: bool) -> Assistant {
        let step = |words: String, command, page| Some(Step { words, command, page });
        Assistant {
            name: self.name,
            maker: self.maker,
            step: match state {
                State::Connected => None,
                State::NotConnected if node => step(RUN.into(), self.command(own), None),
                State::NotConnected => step(format!("{NEEDS_NODE} {RUN}"), self.command(own), None),
                State::NeedsNode => step(NEEDS_NODE.into(), None, None),
                State::TooOld(oldest) => step(too_old(self.name, oldest), None, Some(self.page)),
                State::Absent => step("How to install".into(), None, Some(self.page)),
            },
            state,
            program,
        }
    }

    /// Without what is optional there is no second copy of the assistant, which is by far the largest part.
    fn command(&self, own: bool) -> Option<String> {
        let less = if own { " --omit=optional" } else { "" };
        Some(format!("npm install -g --prefix ~/.local{less} {}", self.package?))
    }
}

/// One that is not looked for, with the true words and commands of its state.
#[cfg(any(test, debug_assertions, feature = "test-support"))]
pub fn made_up(name: &str, state: State, node: bool) -> Assistant {
    let known = KNOWN.iter().find(|known| known.name == name).expect("one of them");
    let program = (state != State::Absent).then(|| format!("/home/robin/.local/bin/{}", name.to_lowercase()).into());
    known.assistant(state, program, node, true)
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::Path;

    use super::*;
    use crate::testing::write_program;

    /// A home with made-up programs that note how they were called.
    struct Home(tempfile::TempDir);

    impl Home {
        fn new(programs: &[(&str, &str)]) -> Self {
            let home = Self(tempfile::tempdir().unwrap());
            for (name, version) in programs {
                home.program(&format!(".local/bin/{name}"), version);
            }
            home
        }

        fn program(&self, place: &str, version: &str) {
            let file = self.0.path().join(place);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            let calls = self.0.path().join("calls");
            let script = format!(
                "#!/bin/sh\necho \"${{0##*/}} $*\" >> {}\necho {version}\n",
                calls.display()
            );
            write_program(&file, &script);
        }

        fn calls(&self) -> String {
            fs::read_to_string(self.0.path().join("calls")).unwrap_or_default()
        }

        /// As with a `PATH` that has nothing of the user's.
        fn look(&self) -> Vec<Assistant> {
            let mut folders = find::folders(&"".into(), self.0.path());
            folders.retain(|folder| folder.starts_with(self.0.path()));
            look_in(&folders)
        }

        fn of(&self, name: &str) -> Assistant {
            self.look().into_iter().find(|a| a.name == name).unwrap()
        }

        /// What the command would leave behind.
        fn follow(&self, command: &str) {
            let words: Vec<_> = command.split(' ').collect();
            assert_eq!(words[..3], ["npm", "install", "-g"]);
            let prefix = words[words.iter().position(|w| *w == "--prefix").unwrap() + 1];
            let folder = prefix
                .strip_prefix("~/")
                .expect("in the home, where no administrator is needed");
            let (package, _) = words.last().unwrap().rsplit_once('@').unwrap();
            let program = Path::new(package).file_name().unwrap().to_str().unwrap();
            self.program(&format!("{folder}/bin/{program}"), "1.0.0");
        }
    }

    fn command(assistant: &Assistant) -> &str {
        assistant.step.as_ref().unwrap().command.as_deref().unwrap()
    }

    #[test]
    fn the_command_is_the_one_that_connects_it_where_sysman_looks() {
        let home = Home::new(&[
            ("claude", "2.1.327"),
            ("codex", "0.166.0"),
            ("node", "v22.0.0"),
            ("npm", "11.0.0"),
        ]);
        for name in ["Claude", "Codex"] {
            let before = home.of(name);
            assert_eq!(before.state, State::NotConnected);
            home.follow(command(&before));
            let after = home.of(name);
            assert_eq!((after.state, after.step), (State::Connected, None));
        }
    }

    #[test]
    fn a_second_copy_is_left_out_only_where_the_users_own_program_is_new_enough() {
        for (version, less) in [
            ("2.1.327", true),
            ("2.2.0", true),
            ("2.1.326", false),
            ("no idea", false),
        ] {
            let home = Home::new(&[("claude", version), ("node", "v24.1.0"), ("npm", "11.0.0")]);
            let claude = home.of("Claude");
            assert_eq!(
                command(&claude).contains("--omit=optional"),
                less,
                "{version}: without a program it could not start"
            );
        }
    }

    #[test]
    fn nothing_here_asks_for_an_administrator_or_runs_what_a_page_sends() {
        for known in KNOWN {
            for command in [known.command(true).unwrap_or_default(), known.sign_in.into()] {
                for word in ["sudo", "pkexec", "doas", "curl", "|", "/usr"] {
                    assert!(!command.contains(word), "{command}");
                }
            }
            assert!(known.page.starts_with("https://"), "{}", known.page);
        }
    }

    #[test]
    fn looking_starts_nothing_but_the_question_for_a_version() {
        let home = Home::new(&[
            ("claude", "2.1.400"),
            ("codex", "0.180.0"),
            ("opencode", "2.7.0"),
            ("goose", "1.64.0"),
            ("gemini", "0.74.1"),
            ("agy", "1.6.7"),
            ("node", "v22.0.0"),
            ("npm", "11.0.0"),
        ]);
        home.look();
        let calls = home.calls();
        assert!(calls.contains("claude --version"), "{calls}");
        for call in calls.lines() {
            assert!(call.ends_with(" --version") && !call.starts_with("npm"), "{call}");
        }
    }

    #[test]
    fn a_missing_or_old_node_is_said_before_the_command_and_when_the_connector_is_there() {
        for programs in [
            &[("claude", "2.2.0")][..],
            &[("claude", "2.2.0"), ("node", "v20.1.0"), ("npm", "10.0.0")],
        ] {
            let home = Home::new(programs);
            let claude = home.of("Claude");
            let words = &claude.step.as_ref().unwrap().words;
            assert!(words.starts_with(NEEDS_NODE), "{words}");
            let connector = home.0.path().join(".local/bin/claude-agent-acp");
            write_program(&connector, "#!/usr/bin/env node\n");
            assert_eq!(home.of("Claude").state, State::NeedsNode, "it could not start");
            home.program(".local/bin/node", "v22.4.0");
            assert_eq!(home.of("Claude").state, State::Connected);
        }
    }

    #[test]
    fn each_that_can_not_be_used_says_why_and_one_that_is_not_here_has_the_page_of_its_maker() {
        let home = Home::new(&[("opencode", "1.19.6")]);
        let old = home.of("OpenCode");
        assert_eq!(old.state, State::TooOld("2.5"));
        assert!(old.step.unwrap().words.contains("OpenCode 2.5 and newer"));
        let absent = home.of("goose");
        assert!(absent.state == State::Absent && absent.step.unwrap().page.is_some());
        assert!(
            !home.look().iter().any(|a| a.name == "Gemini"),
            "its maker moved most people to another one"
        );
    }
}
