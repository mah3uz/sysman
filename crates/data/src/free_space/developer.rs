use std::ffi::OsString;
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use super::super::find_files::shown;
use super::hold::{Seen, Stop};
use super::{Env, Group, Item, Out, Place, Removal, caches, cargo, measure, own};

const DEPTH: usize = 12;
/// Further in are packages of other people, which can have any names.
pub(super) const LEVELS: usize = 1;
const WORTH_SHOWING: u64 = 1 << 20;

struct Tool {
    id: &'static str,
    name: &'static str,
    what: &'static str,
    /// The variable that moves the folder, and where it is otherwise.
    var: &'static str,
    base: Base,
    parts: &'static [&'static str],
    programs: &'static [&'static str],
    /// Something else that a person should know goes with it.
    also: Option<&'static str>,
    /// The tool's own way, when it is installed.
    command: Option<(&'static str, &'static str)>,
}

#[derive(Clone, Copy)]
enum Base {
    Cache(&'static str),
    Home(&'static str),
    GoModules,
}

const TOOLS: [Tool; 6] = [
    Tool {
        id: "dev:pip",
        name: "Python package downloads",
        what: "Python packages kept so they need not be downloaded twice.",
        var: "PIP_CACHE_DIR",
        base: Base::Cache("pip"),
        parts: &[],
        programs: &["pip", "pip3"],
        also: None,
        command: Some(("pip", "pip cache purge")),
    },
    Tool {
        id: "dev:uv",
        name: "Python package downloads (uv)",
        what: "Python packages kept so projects can be set up without downloading again.",
        var: "UV_CACHE_DIR",
        base: Base::Cache("uv"),
        parts: &[],
        programs: &["uv", "uvx"],
        also: Some("Environments that were set up with links into it stop working until they are made again."),
        command: Some(("uv", "uv cache clean")),
    },
    Tool {
        id: "dev:npm",
        name: "JavaScript package downloads",
        what: "JavaScript packages kept so they need not be downloaded twice.",
        var: "npm_config_cache",
        base: Base::Home(".npm"),
        parts: &["_cacache"],
        programs: &["npm", "npx"],
        also: None,
        command: Some(("npm", "npm cache clean --force")),
    },
    Tool {
        id: "dev:go-modules",
        name: "Go package downloads",
        what: "Source code of the Go packages your projects use.",
        var: "GOMODCACHE",
        base: Base::GoModules,
        parts: &[],
        programs: &["go", "gopls"],
        also: None,
        command: Some(("go", "go clean -modcache")),
    },
    Tool {
        id: "dev:go-build",
        name: "Go build leftovers",
        what: "Results of earlier builds, kept to make the next one faster.",
        var: "GOCACHE",
        base: Base::Cache("go-build"),
        parts: &[],
        programs: &["go", "gopls"],
        also: Some("Inputs that fuzz tests found go too, and take long to find again."),
        command: None,
    },
    Tool {
        id: "dev:cargo",
        name: "Rust package downloads",
        what: "Source code of the Rust packages your projects use.",
        var: "CARGO_HOME",
        base: Base::Home(".cargo"),
        parts: &["registry/cache", "registry/src", "git/checkouts"],
        programs: &["cargo", "rustc", "rust-analyzer"],
        also: None,
        command: None,
    },
];

fn find(env: &Env, tool: &Tool) -> Result<Option<PathBuf>, String> {
    match tool.base {
        Base::Cache(below) => {
            if env.vars.contains_key(tool.var) {
                env.folder(tool.var, below)
            } else {
                Ok(env.cache()?.map(|c| c.join(below)))
            }
        }
        Base::Home(below) => env.folder(tool.var, below),
        Base::GoModules => {
            if env.vars.contains_key(tool.var) {
                return env.folder(tool.var, "go/pkg/mod");
            }
            let Some(go) = env.vars.get("GOPATH") else {
                return env.folder(tool.var, "go/pkg/mod");
            };
            let first = std::env::split_paths(go).next().unwrap_or_default();
            let first = env.own(&first, "GOPATH")?;
            Ok(Some(first.join("pkg/mod")))
        }
    }
}

fn parts(tool: &Tool, folder: PathBuf) -> Vec<PathBuf> {
    match tool.parts {
        [] => vec![folder],
        parts => parts.iter().map(|p| folder.join(p)).collect(),
    }
}

/// Where the tools keep their folders, whether there are any or not.
pub(super) fn places(env: &Env) -> Vec<PathBuf> {
    let found = TOOLS.iter().filter_map(|tool| {
        let set = env.vars.get(tool.var).map(PathBuf::from);
        Some(parts(tool, find(env, tool).ok().flatten().or(set)?))
    });
    found.flatten().collect()
}

fn roots(env: &Env, tool: &Tool, folder: PathBuf) -> Vec<PathBuf> {
    parts(tool, folder)
        .into_iter()
        .filter(|p| env.plain_folder(p) && fs::canonicalize(p).is_ok_and(|real| real == *p))
        .collect()
}

/// The folders these rules offer, so that no other rule offers them again.
pub(super) fn claimed(env: &Env) -> Vec<PathBuf> {
    TOOLS
        .iter()
        .filter_map(|tool| Some(roots(env, tool, find(env, tool).ok()??)))
        .flatten()
        .collect()
}

pub(super) fn owner(env: &Env, path: &Path) -> Option<bool> {
    let tool = TOOLS.iter().find(|tool| {
        let folder = find(env, tool).ok().flatten();
        folder.is_some_and(|f| roots(env, tool, f).iter().any(|r| r == path))
    })?;
    Some(tool.programs.iter().any(|p| env.programs.runs(p)))
}

pub(super) fn caches(env: &Env, out: &Out) {
    for tool in &TOOLS {
        if env.stopped() {
            return;
        }
        let again = "They are downloaded or built again when needed, if still published and you are online.";
        let loses = tool.also.map_or(again.into(), |also| format!("{again} {also}"));
        let item = Item::new(tool.id, tool.name, Group::ComesBack)
            .says(tool.what, loses)
            .of(tool.programs[0]);
        let folder = match find(env, tool) {
            Ok(Some(folder)) => folder,
            Ok(None) => continue,
            Err(why) => {
                out.send(item.cant_tell(why));
                continue;
            }
        };
        let mut size = measure::Size::default();
        let paths = roots(env, tool, folder);
        let mut seen = Vec::new();
        for path in &paths {
            let one = measure::folder(env, path, LEVELS);
            seen.extend(Seen::of(path, env.now, one.kept.clone()));
            size.merge(one);
        }
        if size.files == 0 {
            continue;
        }
        let mut item = match tool.command {
            // the tool would take along what only the person can judge
            Some((program, line)) if env.has(program) && size.kept.is_empty() => item.by(Removal::Command {
                line: line.into(),
                root: false,
            }),
            _ => item,
        };
        caches::found(&mut item, &size);
        if item.removal == Removal::Trash {
            item.seen = seen;
            item.place = Some(Place::Developer);
            item.running = tool.programs.iter().any(|p| env.programs.runs(p));
            item.program = Some(tool.programs[0].into());
        }
        item.paths = paths;
        out.send(item);
    }
}

struct Project {
    folder: PathBuf,
    node: bool,
}

pub(super) fn build_folders(env: &Env, out: &Out) {
    let home = match env.home() {
        Ok(home) => home,
        Err(why) => {
            let item = Item::new("build", "Build files of your projects", Group::LookFirst);
            return out.send(item.cant_tell(why));
        }
    };
    let mut closed = claimed(env);
    closed.extend(env.cache().ok().flatten());
    let mut left = env.limit;
    search(env, &home, DEPTH, &closed, &mut |found| {
        measured(env, out, found, &mut left)
    });
}

/// Hidden folders are programs' own, and nothing below one is a project of the user's.
fn search(env: &Env, dir: &Path, depth: usize, closed: &[PathBuf], found: &mut dyn FnMut(Project)) {
    if env.stopped() {
        return;
    }
    let Ok(listing) = fs::read_dir(dir) else {
        return;
    };
    for entry in listing.flatten() {
        let name: OsString = entry.file_name();
        if name.as_encoded_bytes().starts_with(b".") || !entry.file_type().is_ok_and(|t| t.is_dir()) {
            continue;
        }
        let path = entry.path();
        if closed.contains(&path) || env.is_mount(&path) {
            continue;
        }
        let marker = match name.to_str() {
            Some("target") => Some(("Cargo.toml", false)),
            Some("node_modules") => Some(("package.json", true)),
            _ => None,
        };
        match marker {
            Some((file, node)) if fs::symlink_metadata(dir.join(file)).is_ok_and(|m| m.is_file()) => {
                found(Project { folder: path, node });
            }
            // without its list of packages nothing says it can be made again, here or inside
            Some((_, true)) => {}
            _ if depth > 0 => search(env, &path, depth - 1, closed, found),
            _ => {}
        }
    }
}

/// `left` is the time cargo may still take, for all projects together.
fn measured(env: &Env, out: &Out, Project { folder, node }: Project, left: &mut Duration) {
    if !fs::symlink_metadata(&folder).is_ok_and(|m| m.uid() == env.uid) {
        return;
    }
    let size = measure::folder(env, &folder, 0);
    if size.bytes() < WORTH_SHOWING {
        return;
    }
    let Some(project) = folder.parent() else {
        return;
    };
    let of = shown(project.file_name().unwrap_or_default());
    let id = format!("build:{}", folder.display());
    let mut item = if node {
        Item::new(id, format!("Installed JavaScript libraries of {of}"), Group::LookFirst).says(
            "Libraries the project downloaded to run and build.",
            "The project stops working until they are installed again, which needs its package list, \
             lock file and the internet.",
        )
    } else {
        Item::new(id, format!("Build files of {of}"), Group::LookFirst)
            .says(
                "What was made when the project was last built.",
                "The next build starts from the beginning and takes longer.",
            )
            .by(Removal::Tool {
                program: "cargo",
                words: cargo::words(&folder),
            })
    };
    size.fill(&mut item);
    item.running = env.programs.holds(project);
    item.project = Some(project.to_path_buf());
    item.place = Some(if node { Place::Libraries } else { Place::Build });
    if !node {
        let began = Instant::now();
        let stop = Stop {
            cancel: &env.cancel,
            until: began + *left,
        };
        let refused = cargo::check(env, &folder, &stop).err();
        *left = left.saturating_sub(began.elapsed());
        // whatever keeps cargo from cleaning it, the person can still put the folder away
        if let Some(why) = refused {
            let own = own::look(env, &folder);
            if let Some(text) = own.text().filter(|text| *text != why) {
                item.decide(&text);
            }
            item.decide(&why);
            item.removal = Removal::Trash;
            item.seen = Seen::of(&folder, env.now, own.all()).into_iter().collect();
        }
    }
    item.paths = vec![folder];
    out.send(item);
}
