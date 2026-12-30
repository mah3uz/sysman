//! The preload list, udev rules that run programs, modules loaded at boot and the keys that may sign in over SSH.

use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use super::{Found, Kind, clean, hash};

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

fn preload(found: &mut Found) {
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
        let joined = runs.join("; ");
        let item = found.add(
            Kind::Udev,
            format!("udev:{name}"),
            &name,
            &joined,
            &path,
            hash(&[&joined]),
        );
        item.user = "root".to_owned();
    }
}

/// What a rule's `RUN` keys name, programs and built-ins the rule asks udev to run apart from the latter.
fn run_values(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = line;
    while let Some(open) = rest.find('"') {
        let key = rest[..open].trim_start_matches([',', ' ', '\t']);
        let mut end = None;
        let mut escaped = false;
        for (i, c) in rest[open + 1..].char_indices() {
            if c == '"' && !escaped {
                end = Some(open + 1 + i);
                break;
            }
            escaped = c == '\\' && !escaped;
        }
        let Some(end) = end else {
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

/// The keys of `authorized_keys`, each as its type, fingerprint, comment and options. The key itself is never kept,
/// and a line that cannot be read is named by number only, since it may hold one.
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
            runs = format!("{runs} {}", key.options);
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

struct Key {
    kind: String,
    fingerprint: String,
    comment: String,
    options: String,
}

impl Key {
    fn parse(line: &str) -> Option<Self> {
        let mut quoted = false;
        let mut escaped = false;
        let mut words = Vec::new();
        let mut start = 0;
        for (i, c) in line.char_indices().chain([(line.len(), ' ')]) {
            if c == '"' && !escaped {
                quoted = !quoted;
            }
            escaped = c == '\\' && !escaped;
            if (c == ' ' || c == '\t') && !quoted {
                if i > start {
                    words.push((start, &line[start..i]));
                }
                start = i + 1;
            }
        }
        let at = words.iter().take(2).position(|(_, w)| key_type(w))?;
        let (offset, kind) = words[at];
        let blob = decode(words.get(at + 1)?.1)?;
        // the blob begins with its own type, so a word that only looks like a key is not taken for one
        let length = u32::from_be_bytes(blob.get(..4)?.try_into().ok()?) as usize;
        if blob.get(4..4usize.checked_add(length)?)? != kind.as_bytes() {
            return None;
        }
        let comment = words.get(at + 2).map_or("", |(i, _)| &line[*i..]);
        Some(Self {
            kind: clean(kind),
            fingerprint: format!("SHA256:{}", encode(&Sha256::digest(&blob))),
            comment: clean(comment),
            options: clean(line[..offset].trim()),
        })
    }
}

fn key_type(word: &str) -> bool {
    ["ssh-", "ecdsa-sha2-", "sk-ssh-", "sk-ecdsa-", "rsa-sha2-"]
        .iter()
        .any(|p| word.starts_with(p))
}

const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

fn decode(text: &str) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let (mut bits, mut n) = (0u32, 0);
    for c in text.trim_end_matches('=').bytes() {
        bits = bits << 6 | ALPHABET.iter().position(|a| *a == c)? as u32;
        n += 6;
        if n >= 8 {
            n -= 8;
            out.push((bits >> n) as u8);
        }
    }
    Some(out)
}

/// Base64 without padding, as `ssh-keygen -l` prints a fingerprint.
fn encode(bytes: &[u8]) -> String {
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let bits = chunk
            .iter()
            .enumerate()
            .fold(0u32, |all, (i, b)| all | u32::from(*b) << (16 - 8 * i));
        for i in 0..=chunk.len() {
            out.push(ALPHABET[(bits >> (18 - 6 * i)) as usize & 63] as char);
        }
    }
    out
}
