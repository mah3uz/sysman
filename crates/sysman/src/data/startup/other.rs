use std::path::{Path, PathBuf};

use journal::redact;
use schema::startup::Key;

use super::{Found, Kind, hash};

pub(super) fn load(found: &mut Found, home: &Path) {
    preload(found);
    udev(found);
    modules(found);
    keys(found, home);
}

fn lines(text: &str) -> impl Iterator<Item = &str> {
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with(['#', ';']))
}

pub(super) fn preload(found: &mut Found) {
    let path = Path::new("/etc/ld.so.preload");
    let Some(text) = found.text(path) else {
        return;
    };
    for line in text.lines() {
        let line = line.split('#').next().unwrap_or_default();
        for library in line.split([' ', '\t', ':']).filter(|l| !l.is_empty()) {
            let item = found.add(
                Kind::Preload,
                format!("preload:{library}"),
                library,
                library,
                path,
                hash(&[library]),
            );
            item.user = "every user".to_owned();
        }
    }
}

fn system_dirs(tail: &str) -> [PathBuf; 4] {
    ["/etc", "/run", "/usr/local/lib", "/usr/lib"].map(|base| Path::new(base).join(tail))
}

fn udev(found: &mut Found) {
    for (name, path) in found.layered(&system_dirs("udev/rules.d"), ".rules") {
        let Some(text) = found.text(&path) else {
            continue;
        };
        let text = text.replace("\\\n", "");
        let runs: Vec<String> = lines(&text).flat_map(run_values).collect();
        if runs.is_empty() {
            continue;
        }
        let shown: Vec<String> = runs.iter().map(|r| quoted(r)).collect();
        let item = found.add(
            Kind::Udev,
            format!("udev:{name}"),
            &name,
            &shown.join("; "),
            &path,
            hash(&[&runs.join("; ")]),
        );
        item.user = "root".to_owned();
    }
}

fn run_values(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = line;
    while let Some(open) = rest.find('"') {
        let key = rest[..open].trim_start_matches([',', ' ', '\t']);
        let Some(end) = closing(&rest[open + 1..]).map(|i| open + 1 + i) else {
            break;
        };
        let name = key.trim_end_matches([' ', '\t', '=', '+', ':', 'e']);
        if matches!(name, "RUN" | "RUN{program}") {
            out.push(rest[open + 1..end].to_owned());
        }
        rest = &rest[end + 1..];
    }
    out
}

fn closing(text: &str) -> Option<usize> {
    let mut escaped = false;
    for (i, c) in text.char_indices() {
        if c == '"' && !escaped {
            return Some(i);
        }
        escaped = c == '\\' && !escaped;
    }
    None
}

/// What stands between two quotes: an escaped quote inside it would hide where a command begins.
fn quoted(text: &str) -> String {
    redact::command(&text.replace("\\\"", "\"")).replace('"', "\\\"")
}

fn options(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some((name, value)) = rest.split_once('"') {
        let end = closing(value).unwrap_or(value.len());
        out += &format!("{}\"{}\"", redact::line(name), quoted(&value[..end]));
        rest = value.get(end + 1..).unwrap_or_default();
    }
    out + &redact::line(rest)
}

fn modules(found: &mut Found) {
    for (name, path) in found.layered(&system_dirs("modules-load.d"), ".conf") {
        let Some(text) = found.text(&path) else {
            continue;
        };
        let listed: Vec<&str> = lines(&text).collect();
        if listed.is_empty() {
            continue;
        }
        let joined = listed.join(", ");
        let item = found.add(
            Kind::Modules,
            format!("modules:{name}"),
            &name,
            &joined,
            &path,
            hash(&[&joined]),
        );
        item.user = "root".to_owned();
    }
}

/// A line that cannot be read is named by number only, since it may hold a key.
fn keys(found: &mut Found, home: &Path) {
    let path = home.join(".ssh/authorized_keys");
    let Some(text) = found.text(&path) else {
        return;
    };
    for (n, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some(key) = Key::parse(line) else {
            found.unreadable(
                format!("{} line {}", path.display(), n + 1),
                "not a key that could be read",
            );
            continue;
        };
        let name = if key.comment.is_empty() {
            &key.fingerprint
        } else {
            &key.comment
        };
        let mut runs = format!("{} {}", key.kind, key.fingerprint);
        if !key.options.is_empty() {
            runs = format!("{runs} {}", options(&key.options));
        }
        found.add(
            Kind::SshKey,
            format!("sshkey:{}", key.fingerprint),
            name,
            &runs,
            &path,
            hash(&[&key.fingerprint, &key.options]),
        );
    }
}
