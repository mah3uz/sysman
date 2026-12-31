use std::sync::{Arc, OnceLock};

use gpui::Context;

use super::{Account, Assistants, Came, Ways, is_here, is_ready};
use crate::data::agent::setup::{Download, Installed, Offer, Part, Phase, Problem, Progress, Step, Work};
use crate::data::agent::{Agent, Launch, Missing};
use crate::data::assist::Choice;

const SCENES: [&str; 11] = [
    "connect", "none", "ready", "running", "checking", "failed", "stopped", "done", "removed", "all", "silent",
];

/// `SYSMAN_DEV_ASSISTANTS=<scene>` shows made-up assistants, and nothing of it is ever installed or started.
pub fn scene() -> Option<&'static str> {
    static SCENE: OnceLock<Option<&'static str>> = OnceLock::new();
    *SCENE.get_or_init(|| {
        let name = std::env::var("SYSMAN_DEV_ASSISTANTS").ok()?;
        let scene = SCENES.into_iter().find(|s| *s == name);
        if scene.is_none() {
            eprintln!("SYSMAN_DEV_ASSISTANTS: no scene {name:?}; known are {SCENES:?}");
        }
        Some(scene.unwrap_or("none"))
    })
}

fn mb(n: u64) -> u64 {
    n << 20
}

fn download(name: &str, parts: Vec<Part>, room: u64) -> Option<Download> {
    let folder = format!(
        "/home/robin/.local/share/sysman/assistants/{}/1.4.2",
        name.to_lowercase()
    );
    Some(Download {
        parts,
        installed_bytes: mb(room),
        into: folder.into(),
    })
}

fn part(what: &'static str, from: &'static str, bytes: u64) -> Part {
    Part {
        what,
        from,
        bytes: mb(bytes),
    }
}

fn installed(name: &str, connector_only: bool) -> Option<Installed> {
    Some(Installed {
        version: "1.4.2".into(),
        folder: format!(
            "/home/robin/.local/share/sysman/assistants/{}/1.4.2",
            name.to_lowercase()
        )
        .into(),
        connector_only,
    })
}

pub fn claude() -> Offer {
    Offer {
        name: "Claude",
        maker: "Anthropic",
        step: Step::Connect,
        program: Some("/home/robin/.local/bin/claude".into()),
        download: download("Claude", vec![part("the connector", "npm", 31)], 96),
        installed: None,
    }
}

fn to_install(name: &'static str, maker: &'static str, from: &'static str, size: u64, room: u64) -> Offer {
    Offer {
        name,
        maker,
        step: Step::Install,
        program: None,
        download: download(name, vec![part(name, from, size)], room),
        installed: None,
    }
}

pub fn ready(offer: Offer) -> Offer {
    Offer {
        step: Step::Ready,
        installed: installed(offer.name, offer.program.is_some()),
        download: None,
        ..offer
    }
}

pub fn others() -> Vec<Offer> {
    vec![
        to_install("Codex", "OpenAI", "npm", 118, 402),
        to_install("Antigravity", "Google", "antigravity.google", 96, 340),
        to_install("OpenCode", "Anomaly", "github.com", 44, 152),
        to_install("goose", "Block", "github.com", 61, 188),
        Offer {
            download: download("Local model", vec![part("Ollama", "ollama.com", 820)], 2_100),
            ..to_install("Local model", "Ollama", "ollama.com", 0, 0)
        },
    ]
}

pub fn offers(scene: &str) -> Vec<Offer> {
    let claude = match scene {
        "none" => to_install("Claude", "Anthropic", "claude.ai", 74, 230),
        "ready" | "done" | "silent" | "all" => ready(claude()),
        _ => claude(),
    };
    let mut all = vec![claude];
    all.extend(others());
    if scene == "ready" {
        all[1] = Offer {
            step: Step::Update,
            installed: installed("Codex", false),
            ..all[1].clone()
        };
    }
    if scene == "all" {
        let node = vec![part("the connector", "npm", 22), part("Node.js", "nodejs.org", 29)];
        all[1] = Offer {
            step: Step::Connect,
            program: Some("/usr/bin/codex".into()),
            download: download("Codex", node, 214),
            ..all[1].clone()
        };
        all[2] = Offer {
            step: Step::Problem(Problem::TooOld {
                name: "Antigravity",
                oldest: 1,
            }),
            program: Some("/usr/bin/antigravity".into()),
            download: None,
            ..all[2].clone()
        };
    }
    all
}

pub fn choices() -> Vec<Choice> {
    let here = offers(scene().unwrap_or("none")).into_iter().filter(is_here);
    let agent = here.map(|offer| Agent {
        name: offer.name,
        program: "/nonexistent".into(),
        version: None,
        hosting: match is_ready(&offer) {
            true => Ok(Launch::nowhere()),
            false => Err(Missing::Adapter("a connector")),
        },
    });
    agent.map(Choice::of).collect()
}

pub fn at_work(name: &'static str) -> Work {
    let progress = Progress {
        phase: Phase::Fetching("the connector"),
        done: mb(12) + 400_000,
        of: mb(31),
    };
    Work::made_up(name, progress, None)
}

/// Also while `SYSMAN_DEV_HELP` shows made-up answers, beside which no real assistant is looked for.
pub fn ways() -> Option<Ways> {
    let scene = scene().or(std::env::var_os("SYSMAN_DEV_HELP").map(|_| "none"))?;
    Some(Ways {
        offers: Arc::new(move || offers(scene)),
        start: Arc::new(|name| {
            let known = offers("all").into_iter().find(|o| o.name == name);
            known.map(|o| at_work(o.name)).ok_or(Problem::NotOffered)
        }),
        check: Arc::new(|_| Ok(())),
        remove: Arc::new(|_| Ok(())),
    })
}

pub(super) fn set(all: &mut Assistants, cx: &mut Context<Assistants>) {
    let came = match scene() {
        Some("running") => return all.follow(at_work("Claude"), cx),
        Some("checking") => {
            let progress = Progress {
                phase: Phase::Checking,
                done: 0,
                of: 0,
            };
            return all.follow(Work::made_up("Claude", progress, None), cx);
        }
        Some("failed") => Came::Failed(Problem::Blocked("registry.npmjs.org".into())),
        Some("stopped") => Came::Stopped,
        Some("done") => Came::Ready,
        Some("removed") => Came::Removed { connector_only: true },
        Some("silent") => Came::Silent(Problem::DoesNotStart("it ended with code 127".into())),
        Some("all") => {
            all.accounts.insert("Claude", Account::Missing);
            return;
        }
        _ => return,
    };
    all.came.insert("Claude", came);
}
