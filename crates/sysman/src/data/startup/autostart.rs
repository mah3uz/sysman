//! Desktop autostart entries, and the two ways an item can be turned off.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use sysman_config::edit::write_atomic;

use super::{Found, Item, Kind, Session, hash, under};
use crate::data::units::{ActError, Id, Verb, act};

#[derive(Default)]
struct Entry {
    name: Option<String>,
    exec: Option<String>,
    try_exec: Option<String>,
    only: Option<Vec<String>>,
    not: Vec<String>,
    hidden: bool,
}

fn parse(text: &str) -> Entry {
    let mut entry = Entry::default();
    let mut inside = false;
    for line in text.lines().map(str::trim) {
        if line.starts_with('[') {
            inside = line == "[Desktop Entry]";
            continue;
        }
        let Some((key, value)) = line.split_once('=').filter(|_| inside) else {
            continue;
        };
        let value = value.trim();
        let list = || value.split(';').filter(|v| !v.is_empty()).map(str::to_owned).collect();
        match key.trim() {
            "Name" => entry.name = Some(value.to_owned()),
            "Exec" => entry.exec = Some(value.to_owned()),
            "TryExec" => entry.try_exec = Some(value.to_owned()),
            "OnlyShowIn" => entry.only = Some(list()),
            "NotShowIn" => entry.not = list(),
            "Hidden" => entry.hidden = value == "true",
            _ => {}
        }
    }
    entry
}

pub(super) fn load(found: &mut Found, session: &Session) {
    let dirs: Vec<PathBuf> = std::iter::once(&session.config_home)
        .chain(&session.config_dirs)
        .map(|d| d.join("autostart"))
        .collect();
    // not `layered`: an override linked to /dev/null is still an entry, a turned off one
    let mut files: Vec<(String, PathBuf, Vec<PathBuf>)> = Vec::new();
    for dir in &dirs {
        for name in found.names(dir).into_iter().filter(|n| n.ends_with(".desktop")) {
            let path = dir.join(&name);
            match files.iter_mut().find(|f| f.0 == name) {
                Some(file) => file.2.push(path),
                None => files.push((name, path, Vec::new())),
            }
        }
    }
    for (file, path, shadowed) in files {
        let masked = super::is_masked(found.root, &path);
        let text = if masked { None } else { found.text(&path) };
        let read = masked || text.is_some();
        let text = text.unwrap_or_default();
        let mut entry = parse(&text);
        entry.hidden |= masked;
        // an override that only hides an entry does not say what it hides
        if entry.exec.is_none()
            && let Some(below) = shadowed.first().and_then(|p| found.text(p))
        {
            let below = parse(&below);
            entry.exec = below.exec;
            entry.name = entry.name.or(below.name);
        }
        let shown = entry
            .only
            .as_ref()
            .is_none_or(|only| only.iter().any(|d| session.desktops.contains(d)))
            && !entry.not.iter().any(|d| session.desktops.contains(d));
        let installed = entry
            .try_exec
            .as_ref()
            .is_none_or(|program| on_path(found, program, &session.path));
        let exec = entry.exec.unwrap_or_default();
        let fingerprint = if read { hash(&[&exec]) } else { found.content(&path) };
        let item = found.add(
            Kind::Autostart,
            format!("autostart:{file}"),
            entry.name.as_deref().unwrap_or(&file),
            &exec,
            &path,
            fingerprint,
        );
        // an entry that could not be read may well run
        item.enabled = !read || !entry.hidden && shown && installed && !exec.is_empty();
    }
}

fn on_path(found: &Found, program: &str, path: &[PathBuf]) -> bool {
    let program = Path::new(program);
    if program.is_absolute() {
        found.exists(program)
    } else {
        path.iter().any(|dir| found.exists(&dir.join(program)))
    }
}

/// Stops a unit, timer or autostart entry from starting by itself and says what it did. Nothing else can be turned
/// off here. Blocking, for as long as polkit's dialog is open.
pub fn disable(item: &Item, root: &Path, config_home: &Path) -> Result<String, String> {
    disable_with(item, root, config_home, &act)
}

pub(super) fn disable_with(
    item: &Item,
    root: &Path,
    config_home: &Path,
    act: &dyn Fn(Verb, &Id) -> Result<(), ActError>,
) -> Result<String, String> {
    match item.kind {
        Kind::Unit | Kind::Timer => {
            // the id keeps the unit's own name, which for a linked unit need not be the file's
            let name = item.id.splitn(3, ':').nth(2).ok_or("The unit has no name")?.to_owned();
            let id = Id {
                name: name.clone(),
                user: item.user_manager,
            };
            act(Verb::Disable, &id).map_err(|e| match e {
                ActError::Protected => format!("{name} is needed by the session and was left on"),
                ActError::NoAgent { command } => format!("Nothing can ask for a password. Run: {command}"),
                ActError::Failed(why) => why,
            })?;
            Ok(format!("Disabled {name}"))
        }
        Kind::Autostart => {
            let file = item.path.file_name().ok_or("The entry has no file name")?;
            let target = config_home.join("autostart").join(file);
            let real = under(root, &target);
            let text = match fs::read_to_string(&real) {
                Ok(text) => text,
                Err(e) if e.kind() == io::ErrorKind::NotFound => super::open(root, &item.path)
                    .and_then(|(file, _)| io::read_to_string(io::Read::take(file, super::READ_LIMIT)))
                    .map_err(|e| format!("{}: {e}", item.path.display()))?,
                Err(e) => return Err(format!("{}: {e}", target.display())),
            };
            write_atomic(&real, &hidden(&text)).map_err(|e| format!("{}: {e}", target.display()))?;
            Ok(format!("Wrote {} with Hidden=true", target.display()))
        }
        _ => Err("This kind of item cannot be turned off here".to_owned()),
    }
}

/// The entry with `Hidden=true` in its main group, every other line kept.
fn hidden(text: &str) -> String {
    let mut lines: Vec<&str> = text.lines().collect();
    let Some(header) = lines.iter().position(|l| l.trim() == "[Desktop Entry]") else {
        return format!("[Desktop Entry]\nHidden=true\n{text}");
    };
    let end = lines[header + 1..]
        .iter()
        .position(|l| l.trim().starts_with('['))
        .map_or(lines.len(), |n| header + 1 + n);
    let mut at = header + 1;
    while at < lines.len().min(end) {
        if lines[at].split_once('=').is_some_and(|(k, _)| k.trim() == "Hidden") {
            lines.remove(at);
        } else {
            at += 1;
        }
    }
    lines.insert(header + 1, "Hidden=true");
    lines.join("\n") + "\n"
}
