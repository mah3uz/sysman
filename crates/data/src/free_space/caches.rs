use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use super::hold::{Id, Seen};
use super::{Env, Group, Item, Out, Place, Removal, developer, find_files, measure, trash};

/// Below this a program's cache is counted with the others.
const OWN_ITEM: u64 = 20 << 20;
const UNKNOWN: &str = "sysman does not know this one.";
const MOSTLY: &str = "Most programs make such files again; some also keep history or files not sent yet in here.";
const KEEPS: &str = "Files that programs keep in the cache folder.";
const PERHAPS: &str = "The program loses what it kept there.";
/// No folder has a slash in its name.
const SMALL: &str = "cache:/small";
const LOCAL_HISTORY: &str = "To clear only the rest, choose Invalidate Caches in the program's File menu instead.";

struct Rule {
    /// Exactly what the source names, below the cache folder.
    folder: &'static str,
    name: &'static str,
    processes: &'static [&'static str],
    kind: Kind,
    /// Only its first level is the program's own; further in are packages of other people, with any names.
    packages: bool,
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Browser(&'static str),
    Ide,
    Models,
    Builds(&'static str),
    Compiler(&'static str),
    Shaders,
    Browsers(&'static str),
    Packages(&'static str),
    Symbols,
}

const fn rule(folder: &'static str, name: &'static str, processes: &'static [&'static str], kind: Kind) -> Rule {
    let packages = matches!(kind, Kind::Builds(_) | Kind::Browsers(_) | Kind::Packages(_));
    Rule {
        folder,
        name,
        processes,
        kind,
        packages,
    }
}

const FIREFOX: &[&str] = &["firefox", "firefox-bin", "firefox-esr"];
const CHROMIUM: &[&str] = &["chromium", "chromium-browser", "chrome"];
const IDES: &[&str] = &[
    "idea",
    "pycharm",
    "webstorm",
    "phpstorm",
    "goland",
    "clion",
    "rustrover",
    "rider",
    "rubymine",
    "datagrip",
    "studio",
];

const RULES: [Rule; 19] = [
    rule("mozilla/firefox", "Firefox cache", FIREFOX, Kind::Browser("Firefox")),
    rule(
        "google-chrome",
        "Google Chrome cache",
        &["chrome"],
        Kind::Browser("Google Chrome"),
    ),
    rule("chromium", "Chromium cache", CHROMIUM, Kind::Browser("Chromium")),
    rule(
        "BraveSoftware/Brave-Browser",
        "Brave cache",
        &["brave", "brave-browser"],
        Kind::Browser("Brave"),
    ),
    rule(
        "JetBrains",
        "Indexes and Local History of JetBrains programs",
        IDES,
        Kind::Ide,
    ),
    rule(
        "huggingface/hub",
        "Downloaded AI models (Hugging Face)",
        &[],
        Kind::Models,
    ),
    rule(
        "torch/hub/checkpoints",
        "Downloaded AI models (PyTorch)",
        &[],
        Kind::Models,
    ),
    rule("whisper", "Downloaded AI models (Whisper)", &["whisper"], Kind::Models),
    rule(
        "lm-studio/models",
        "Downloaded AI models (LM Studio)",
        &["lm-studio"],
        Kind::Models,
    ),
    rule("yay", "Build files of yay", &["yay"], Kind::Builds("yay")),
    rule("paru/clone", "Build files of paru", &["paru"], Kind::Builds("paru")),
    rule(
        "sccache",
        "Compiler results (sccache)",
        &["sccache"],
        Kind::Compiler("sccache"),
    ),
    rule(
        "ccache",
        "Compiler results (ccache)",
        &["ccache"],
        Kind::Compiler("ccache"),
    ),
    rule(
        "ms-playwright",
        "Test browsers (Playwright)",
        &[],
        Kind::Browsers("npx playwright install"),
    ),
    rule(
        "puppeteer",
        "Test browsers (Puppeteer)",
        &[],
        Kind::Browsers("npx puppeteer browsers install"),
    ),
    rule(
        "composer",
        "PHP package downloads",
        &["composer"],
        Kind::Packages("Composer"),
    ),
    rule("mesa_shader_cache", "Prepared graphics programs", &[], Kind::Shaders),
    rule(
        "nvidia/GLCache",
        "Prepared graphics programs (NVIDIA)",
        &[],
        Kind::Shaders,
    ),
    rule(
        "debuginfod_client",
        "Downloaded debug information",
        &["gdb"],
        Kind::Symbols,
    ),
];

impl Rule {
    fn levels(&self) -> usize {
        if self.packages { 1 } else { usize::MAX }
    }

    fn item(&self) -> Item {
        let group = match self.kind {
            Kind::Ide | Kind::Models | Kind::Builds(_) => Group::LookFirst,
            _ => Group::ComesBack,
        };
        let item = Item::new(format!("cache:{}", self.folder), self.name, group);
        match self.kind {
            Kind::Browser(browser) => item
                .says(
                    "Copies of web pages and pictures you visited. Passwords and history are not in it.",
                    "Pages load from the internet again, which is slower the first time.",
                )
                .by(Removal::InProgram(browser.into())),
            Kind::Ide => item.says(
                "What these programs know of your projects, and Local History, their earlier versions of your files.",
                "The indexes are made again, which takes a while. Local History is not.",
            ),
            Kind::Models => item.says(
                "AI models that programs downloaded.",
                "They are large to download again, and some may no longer be offered.",
            ),
            Kind::Builds(helper) => item.says(
                format!("What {helper} downloaded and built to install software from the user repository."),
                "It is downloaded and built again when needed. Older packages, which are how you go back to an earlier \
                 version, and build files you changed yourself are in it too.",
            ),
            Kind::Compiler(tool) => item.says(
                format!("Results of earlier builds that {tool} keeps to make the next ones faster."),
                "The next builds take longer.",
            ),
            Kind::Browsers(line) => item.says(
                "Browsers downloaded to test web pages.",
                format!("Tests don't run until they are downloaded again with {line}."),
            ),
            Kind::Packages(tool) => item.says(
                format!("Packages that {tool} keeps so they need not be downloaded twice."),
                "They are downloaded again when needed, if still published and you are online.",
            ),
            Kind::Shaders => item.says(
                "Parts of games and other programs, prepared for your graphics card.",
                "They are made again when a program needs them, which can make it stutter at first.",
            ),
            Kind::Symbols => item.says(
                "Information about programs that was downloaded to find the cause of a crash.",
                "It is downloaded again when needed, if you are online.",
            ),
        }
    }
}

fn thumbs() -> Item {
    Item::new("thumbnails", "Picture previews", Group::ComesBack).says(
        "Small copies of your pictures and videos, shown by the file manager.",
        "They are made again when you next open those folders, which is slower the first time.",
    )
}

/// What `size` found that no program makes again goes into the item as a question.
pub(super) fn found(item: &mut Item, size: &measure::Size) {
    size.fill(item);
    if !size.kept.is_empty() {
        item.decide(&said(&size.kept));
    }
}

fn said(kept: &BTreeSet<String>) -> String {
    kept.iter().map(String::as_str).collect::<Vec<_>>().join(" ")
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
    let size = measure::folder(env, &folder, usize::MAX);
    if size.files == 0 {
        return;
    }
    let mut item = thumbs();
    found(&mut item, &size);
    item.seen = Seen::of(&folder, env.now, size.kept).into_iter().collect();
    item.paths = vec![folder];
    item.place = Some(Place::Thumbnails);
    out.send(item);
}

/// How deep the names in a folder a rule names are looked at.
pub(super) fn levels(cache: &Path, path: &Path) -> Option<usize> {
    rule_of(cache, path).map(Rule::levels)
}

fn rule_of(cache: &Path, path: &Path) -> Option<&'static Rule> {
    RULES.iter().find(|r| cache.join(r.folder) == path)
}

pub(super) fn running(env: &Env, cache: &Path, folder: &Path) -> bool {
    if let Some(rule) = rule_of(cache, folder) {
        return env.programs.holds(folder) || rule.processes.iter().any(|p| env.programs.runs(p));
    }
    top(cache, folder).is_some_and(|top| {
        let name = find_files::shown(top.file_name().unwrap_or_default());
        env.programs.holds(&top) || env.programs.runs(&name.to_lowercase())
    })
}

/// The program's own folder that `path` is in.
fn top(cache: &Path, path: &Path) -> Option<PathBuf> {
    Some(cache.join(path.strip_prefix(cache).ok()?.components().next()?))
}

/// Folders below the cache folder that have an item of their own.
fn named(env: &Env, cache: &Path) -> Vec<PathBuf> {
    let mut out = developer::claimed(env);
    out.push(cache.join("thumbnails"));
    let trash = trash::places(env).0.into_iter().map(|(place, _)| place);
    out.extend(trash.filter(|place| place.parent() == Some(cache)));
    out.extend(RULES.iter().filter_map(|rule| there(env, cache, rule)));
    out
}

fn there(env: &Env, cache: &Path, rule: &Rule) -> Option<PathBuf> {
    let path = cache.join(rule.folder);
    let real = env.plain_folder(&path) && fs::canonicalize(&path).is_ok_and(|real| real == path);
    real.then_some(path)
}

/// The largest folders in `folder` that hold none of the `named` ones.
fn others(env: &Env, named: &[PathBuf], folder: &Path) -> Vec<PathBuf> {
    if !env.plain_folder(folder) || named.iter().any(|n| n == folder) {
        return Vec::new();
    }
    if !named.iter().any(|n| n.starts_with(folder)) {
        return vec![folder.to_path_buf()];
    }
    let mut inner: Vec<PathBuf> = fs::read_dir(folder)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .collect();
    inner.sort();
    inner.iter().flat_map(|p| others(env, named, p)).collect()
}

/// Whether `path` is a whole folder of the cache folder, or a piece beside one that a rule names.
pub(super) fn unknown(env: &Env, cache: &Path, path: &Path) -> bool {
    let Some(parent) = path.parent().filter(|p| p.starts_with(cache)) else {
        return false;
    };
    let named = named(env, cache);
    let apart = !named.iter().any(|n| n.starts_with(path) || path.starts_with(n));
    // the named one may have been removed a moment ago, by the same plan
    let rules = RULES.iter().map(|rule| cache.join(rule.folder));
    let piece = || {
        rules
            .chain(developer::places(env))
            .any(|named| named.starts_with(parent))
    };
    apart && (parent == cache || piece())
}

pub(super) fn apps(env: &Env, out: &Out) {
    let rest = |paths: usize| {
        let name = format!(
            "{paths} smaller folder{} in the cache folder",
            if paths == 1 { "" } else { "s" }
        );
        Item::new(SMALL, name, Group::LookFirst).says(KEEPS, PERHAPS)
    };
    let cant = |why: &str| {
        let item = Item::new(SMALL, "Other folders in the cache folder", Group::LookFirst);
        out.send(item.cant_tell(why));
    };
    let cache = match env.cache() {
        Ok(Some(cache)) => cache,
        Ok(None) => return,
        Err(why) => return cant(&why),
    };
    let Ok(listing) = fs::read_dir(&cache) else {
        return cant("The cache folder could not be read");
    };
    let claimed = developer::claimed(env);
    for rule in &RULES {
        let Some(folder) = there(env, &cache, rule).filter(|f| !claimed.contains(f)) else {
            continue;
        };
        if env.stopped() {
            return;
        }
        let size = measure::folder(env, &folder, rule.levels());
        if size.files == 0 {
            continue;
        }
        let mut item = rule.item();
        found(&mut item, &size);
        if rule.kind == Kind::Ide {
            item.decide(LOCAL_HISTORY);
        }
        if !size.kept.is_empty() {
            item.removal = Removal::Trash;
        }
        item.running = running(env, &cache, &folder);
        // models and an IDE's index are kept for any of several
        if !matches!(rule.kind, Kind::Ide | Kind::Models) {
            item.runs = rule.processes.first().map(ToString::to_string);
        }
        item.program = Some(match rule.kind {
            Kind::Browser(browser) => browser.into(),
            Kind::Ide => "A JetBrains program".into(),
            _ => rule.processes.first().unwrap_or(&rule.folder).to_string(),
        });
        if claimed.iter().any(|c| c.starts_with(&folder)) {
            item.refused = Some(ANOTHER.into());
        }
        if item.removal == Removal::Trash {
            item.place = Some(Place::Cache);
            item.seen = Seen::of(&folder, env.now, size.kept).into_iter().collect();
        }
        item.paths = vec![folder];
        out.send(item);
    }
    let named = named(env, &cache);
    let mut tops: Vec<PathBuf> = listing.flatten().map(|e| e.path()).collect();
    tops.sort();
    let mut small = (Vec::new(), Vec::new(), measure::Size::default());
    for folder in tops {
        if env.stopped() {
            return;
        }
        let paths = others(env, &named, &folder);
        let (mut size, mut seen) = (measure::Size::default(), Vec::new());
        for path in &paths {
            let one = measure::folder(env, path, usize::MAX);
            seen.extend(Seen::of(path, env.now, one.kept.clone()));
            size.merge(one);
        }
        if size.files == 0 {
            continue;
        }
        let running = paths.iter().any(|p| running(env, &cache, p));
        let apart = |p: &PathBuf| {
            let other = env.never(p).is_some() || env.saved_work(p).is_some();
            other || !Id::at(p).is_some_and(|id| trash::takes(env, p, &id).is_ok())
        };
        if size.bytes() < OWN_ITEM && size.kept.is_empty() && !running && !paths.iter().any(apart) {
            small.0.extend(paths);
            small.1.extend(seen);
            small.2.merge(size);
            continue;
        }
        let name = find_files::shown(folder.file_name().unwrap_or_default());
        let rest = if paths == std::slice::from_ref(&folder) {
            ""
        } else {
            ", what is left of it"
        };
        let title = format!("{name} (in the cache folder{rest})");
        // two names that are shown alike are still two folders
        let id = match folder.file_name().map(|n| n.to_str().ok_or(n)) {
            Some(Ok(plain)) => format!("cache:{plain}"),
            odd => format!("cache:/{odd:?}"),
        };
        let mut item = Item::new(id, title, Group::LookFirst).says(KEEPS, PERHAPS);
        item.decide(UNKNOWN);
        if size.kept.is_empty() {
            item.decide(MOSTLY);
        }
        found(&mut item, &size);
        item.running = running;
        item.program = Some(name);
        item.paths = paths;
        item.seen = seen;
        item.place = Some(Place::Unknown);
        out.send(item);
    }
    let (paths, seen, size) = small;
    if !paths.is_empty() {
        let mut item = rest(paths.len());
        item.decide(&format!("sysman does not know these. {MOSTLY}"));
        size.fill(&mut item);
        item.paths = paths;
        item.seen = seen;
        item.place = Some(Place::Unknown);
        out.send(item);
    }
}

pub(super) const ANOTHER: &str = "Downloads of another tool are kept inside it.";
