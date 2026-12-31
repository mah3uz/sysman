use gpui_kit_assets::IconName;

use super::{Account, Assistants, Came, Next, is_ready};
use crate::charts::format::bytes;
use crate::data::agent::setup::{Download, Installed, Offer, Step};
use crate::ui::widgets::confirm::Confirm;
use crate::ui::widgets::mark::Tone;

impl Next {
    pub fn label(self) -> &'static str {
        match self {
            Self::Connect => "Connect",
            Self::Install => "Install",
            Self::Update => "Update",
            Self::SignIn => "Sign in",
        }
    }
}

/// What is fetched, from whom, how large it is and what room it takes.
pub fn fetches(download: &Download) -> String {
    let parts: Vec<String> = download
        .parts
        .iter()
        .map(|p| format!("{} from {}", p.what, p.from))
        .collect();
    let what = match parts.split_last() {
        Some((last, [])) => last.clone(),
        Some((last, rest)) => format!("{} and {last}", rest.join(", ")),
        None => return String::new(),
    };
    let (size, room) = (bytes(download.bytes() as f64), bytes(download.installed_bytes as f64));
    format!("Fetches {what}: {size}. Takes {room} on the disk.")
}

/// How it stands, in a word or two.
pub fn state(all: &Assistants, offer: &Offer) -> (Tone, &'static str) {
    let name = offer.name;
    if all.at_work() == Some(name) {
        return match all.stopping() {
            true => (Tone::Notice, "Stopping…"),
            false => (Tone::Notice, "Being set up"),
        };
    }
    if all.removes(name) {
        return (Tone::Notice, "Being removed");
    }
    match (&offer.step, all.came(name)) {
        (_, Some(Came::Silent(_))) => (Tone::Warning, "Does not answer"),
        (Step::Problem(_), _) => (Tone::Warning, "Can't be used here"),
        _ if is_ready(offer) && all.account(name) == Account::Missing => (Tone::Warning, "Not signed in"),
        (Step::Ready, _) => (Tone::Good, "Ready"),
        (Step::Update, _) => (Tone::Good, "Ready, newer version"),
        (Step::Connect, _) => (Tone::Quiet, "Not connected"),
        (Step::Install, _) => (Tone::Quiet, "Not installed"),
    }
}

/// What came of the last thing that was done with it, in a sentence.
pub fn came_of_it(name: &str, came: &Came) -> (IconName, Tone, String) {
    let bad = |text| (IconName::TriangleAlert, Tone::Warning, text);
    match came {
        Came::Ready => (
            IconName::CircleCheck,
            Tone::Good,
            format!("Ready. Continue with {name} in Ask."),
        ),
        Came::Stopped => (IconName::Info, Tone::Quiet, "Stopped. Nothing was changed.".into()),
        Came::Removed { connector_only: true } => (
            IconName::Info,
            Tone::Quiet,
            format!("Disconnected. Your own {name} and your login stay."),
        ),
        Came::Removed { connector_only: false } => (IconName::Info, Tone::Quiet, "Removed. Your login stays.".into()),
        Came::Failed(why) | Came::Silent(why) | Came::NotRemoved(why) => bad(why.text()),
    }
}

/// What a screen reader is told while one is set up, and how that ended.
pub fn told(all: &Assistants) -> Option<String> {
    if let Some((name, now)) = all.at_work().zip(all.progress()) {
        return Some(format!("Setting up {name}. {}.", now.phase.text()));
    }
    let ended = |came: &&Came| matches!(came, Came::Ready | Came::Failed(_) | Came::Stopped);
    let (name, came) = all
        .offers()?
        .iter()
        .find_map(|o| Some((o.name, all.came(o.name).filter(ended)?)))?;
    Some(format!("{name}: {}", came_of_it(name, came).2))
}

pub fn removing(name: &str, installed: &Installed) -> Confirm {
    let folder = installed.folder.display();
    let (title, explain) = match installed.connector_only {
        true => (
            format!("Disconnect {name}?"),
            format!(
                "sysman deletes what it fetched to connect {name}, in {folder}. Your own {name}, its settings and your \
                 login stay."
            ),
        ),
        false => (
            format!("Remove {name}?"),
            format!(
                "sysman deletes the {name} that it installed, in {folder}. Its settings and your login stay, and so \
                 does a {name} that you installed yourself."
            ),
        ),
    };
    Confirm {
        title: title.into(),
        explain: explain.into(),
        action: if installed.connector_only {
            "Disconnect"
        } else {
            "Remove"
        },
        danger: true,
    }
}
