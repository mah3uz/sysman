use std::fs;
use std::path::{Path, PathBuf};

use super::{Env, Group, Item, Out, Place, Removal, developer, find_files, measure};

/// Below this a program's cache is counted with the others.
const OWN_ITEM: u64 = 20 << 20;

struct Known {
    folder: &'static str,
    name: &'static str,
    processes: &'static [&'static str],
    kind: Kind,
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Browser(&'static str),
    Music,
    Models,
    Builds,
}

const fn known(folder: &'static str, name: &'static str, processes: &'static [&'static str], kind: Kind) -> Known {
    Known {
        folder,
        name,
        processes,
        kind,
    }
}

const KNOWN: [Known; 14] = [
    known(
        "mozilla",
        "Firefox cache",
        &["firefox", "firefox-bin", "firefox-esr"],
        Kind::Browser("Firefox"),
    ),
    known(
        "google-chrome",
        "Google Chrome cache",
        &["chrome"],
        Kind::Browser("Google Chrome"),
    ),
    known(
        "chromium",
        "Chromium cache",
        &["chromium", "chromium-browser", "chrome"],
        Kind::Browser("Chromium"),
    ),
    known(
        "BraveSoftware",
        "Brave cache",
        &["brave", "brave-browser"],
        Kind::Browser("Brave"),
    ),
    known(
        "microsoft-edge",
        "Microsoft Edge cache",
        &["msedge"],
        Kind::Browser("Microsoft Edge"),
    ),
    known("vivaldi", "Vivaldi cache", &["vivaldi-bin"], Kind::Browser("Vivaldi")),
    known("opera", "Opera cache", &["opera"], Kind::Browser("Opera")),
    known("spotify", "Spotify cache", &["spotify"], Kind::Music),
    known("huggingface", "Downloaded AI models (Hugging Face)", &[], Kind::Models),
    known("torch", "Downloaded AI models (PyTorch)", &[], Kind::Models),
    known("whisper", "Downloaded AI models (Whisper)", &["whisper"], Kind::Models),
    known(
        "lm-studio",
        "Downloaded AI models (LM Studio)",
        &["lm-studio"],
        Kind::Models,
    ),
    known("yay", "Software built on this computer (yay)", &["yay"], Kind::Builds),
    known(
        "paru",
        "Software built on this computer (paru)",
        &["paru"],
        Kind::Builds,
    ),
];

fn thumbs() -> Item {
    Item::new("thumbnails", "Picture previews", Group::ComesBack).says(
        "Small copies of your pictures and videos, shown by the file manager.",
        "They are made again when you next open those folders, which is slower the first time.",
    )
}

pub(super) fn thumbnails(env: &Env, out: &Out) {
    let folder = match env.cache() {
        Ok(Some(cache)) => cache.join("thumbnails"),
        Ok(None) => return,
        Err(why) => return out.send(thumbs().cant_tell(why)),
    };
    if !env.plain_folder(&folder) {
        return;
    }
    let size = measure::folder(env, &folder, &[]);
    if size.files == 0 {
        return;
    }
    let mut item = thumbs();
    size.fill(&mut item);
    item.paths = vec![folder];
    item.place = Some(Place::Thumbnails);
    out.send(item);
}

fn known_by(name: &str) -> Option<&'static Known> {
    KNOWN.iter().find(|k| k.folder == name)
}

/// The program that `folder` is the cache of is running, or something has a file in it open.
pub(super) fn running(env: &Env, folder: &Path) -> bool {
    let name = find_files::shown(folder.file_name().unwrap_or_default());
    env.programs.holds(folder)
        || match known_by(&name) {
            Some(k) => k.processes.iter().any(|p| env.programs.runs(p)),
            None => env.programs.runs(&name.to_lowercase()),
        }
}

fn rest() -> Item {
    Item::new("cache:other", "Other app caches", Group::ComesBack).says(
        "Smaller amounts that programs saved to start or load faster.",
        "The programs download or make them again.",
    )
}

pub(super) fn apps(env: &Env, out: &Out) {
    let cache = match env.cache() {
        Ok(Some(cache)) => cache,
        Ok(None) => return,
        Err(why) => return out.send(rest().cant_tell(why)),
    };
    let listing = match fs::read_dir(&cache) {
        Ok(listing) => listing,
        Err(_) => return out.send(rest().cant_tell("The cache folder could not be read")),
    };
    let mut claimed = developer::claimed(env);
    claimed.push(cache.join("thumbnails"));
    let mut folders: Vec<PathBuf> = listing.flatten().map(|e| e.path()).collect();
    folders.sort();
    let (mut small, mut others) = (Vec::new(), measure::Size::default());
    for folder in folders {
        if env.stopped() {
            return;
        }
        if claimed.contains(&folder) || !env.plain_folder(&folder) {
            continue;
        }
        let inside: Vec<PathBuf> = claimed.iter().filter(|c| c.starts_with(&folder)).cloned().collect();
        let size = measure::folder(env, &folder, &inside);
        // the whole of a folder that holds a profile is left alone
        if size.profile || size.files == 0 {
            continue;
        }
        let name = find_files::shown(folder.file_name().unwrap_or_default());
        let known = known_by(&name);
        let running = running(env, &folder);
        if size.bytes() < OWN_ITEM && known.is_none() {
            // what a running program uses is never offered among the rest
            if !running {
                others.merge(size);
                small.push(folder);
            }
            continue;
        }
        let mut item = one(&name, known);
        size.fill(&mut item);
        item.running = running;
        item.program = Some(match known.map(|k| k.kind) {
            Some(Kind::Browser(browser)) => browser.into(),
            _ => name.clone(),
        });
        // other tools' folders inside would go with it
        if !inside.is_empty() {
            item.removal = Removal::InProgram(name.clone());
        }
        item.paths = vec![folder];
        item.place = (item.removal == Removal::Trash).then_some(Place::Cache);
        out.send(item);
    }
    if !small.is_empty() {
        let mut item = rest();
        others.fill(&mut item);
        item.paths = small;
        item.place = Some(Place::Cache);
        out.send(item);
    }
}

fn one(folder: &str, known: Option<&Known>) -> Item {
    let id = format!("cache:{folder}");
    let Some(known) = known else {
        return Item::new(id, format!("Cache of {folder}"), Group::ComesBack).says(
            "Things this program saved to start or load faster.",
            "The program downloads or makes them again.",
        );
    };
    let group = match known.kind {
        Kind::Browser(_) => Group::ComesBack,
        _ => Group::LookFirst,
    };
    let item = Item::new(id, known.name, group);
    match known.kind {
        Kind::Browser(browser) => item
            .says(
                "Copies of web pages and pictures you visited. Passwords and history are not in it.",
                "Pages load from the internet again, which is slower the first time.",
            )
            .by(Removal::InProgram(browser.into())),
        Kind::Music => item
            .says(
                "Music and pictures Spotify saved.",
                "Music saved for offline listening may be in it and would have to be downloaded again.",
            )
            .by(Removal::InProgram("Spotify".into())),
        Kind::Models => item.says(
            "AI models that programs downloaded.",
            "They are large to download again, and some may no longer be offered.",
        ),
        Kind::Builds => item.says(
            "Software sources and packages built when installing from the user repository.",
            "Old built packages are how you go back to an earlier version.",
        ),
    }
}
