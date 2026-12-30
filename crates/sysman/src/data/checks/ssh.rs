use std::collections::BTreeMap;
use std::io;
use std::path::Path;

use super::programs::Programs;
use super::{Check, Kind, Machine, State, clean, why};

const DEEPEST: usize = 16;
const UNITS: [&str; 4] = ["ssh.service", "sshd.service", "ssh.socket", "sshd.socket"];
const DROP_INS: &str = "/etc/ssh/sshd_config.d/";
const PASSWORD: &str = "passwordauthentication";
const ASKED: &str = "kbdinteractiveauthentication";
const PAM: &str = "usepam";
const METHODS: &str = "authenticationmethods";
const ROOT: &str = "permitrootlogin";
const KEYS: [&str; 5] = [PASSWORD, ASKED, PAM, METHODS, ROOT];

#[derive(Debug, Clone, PartialEq)]
struct Value {
    value: String,
    /// Empty where nothing sets it and sshd's own default counts.
    file: String,
}

/// sshd takes the first value it meets, so a file that could not be read makes only what comes after it unsure.
#[derive(Debug, Default)]
struct Config {
    values: BTreeMap<String, Value>,
    /// Set for some users or addresses only.
    matched: BTreeMap<String, String>,
    blind: Option<String>,
    drop_ins: bool,
}

fn fits(pattern: &[u8], name: &[u8]) -> bool {
    match (pattern.split_first(), name.split_first()) {
        (None, None) => true,
        (Some((b'*', rest)), _) if fits(rest, name) => true,
        (Some((b'*', _)), Some((_, name))) => fits(pattern, name),
        (Some((b'?', rest)), Some((_, name))) => fits(rest, name),
        (Some((p, rest)), Some((n, name))) => p == n && fits(rest, name),
        _ => false,
    }
}

impl Config {
    fn read(m: &Machine) -> Self {
        let mut c = Self::default();
        // openSUSE ships its own copy below /usr
        let main = ["etc/ssh/sshd_config", "usr/etc/ssh/sshd_config"];
        let there = |p: &&str| !matches!(m.text(p), Err(e) if e.kind() == io::ErrorKind::NotFound);
        match main.into_iter().find(there) {
            Some(path) => c.file(m, path, &mut true, 0),
            None => c.blind = Some("no sshd_config was found".into()),
        }
        c
    }

    fn unread(&mut self, what: &str, why: &str) {
        self.blind.get_or_insert_with(|| format!("/{what}: {why}"));
    }

    fn file(&mut self, m: &Machine, path: &str, active: &mut bool, depth: usize) {
        if depth > DEEPEST {
            return self.unread(path, "too many files include each other");
        }
        let text = match m.text(path) {
            Ok(text) => text,
            Err(e) => return self.unread(path, why(&e)),
        };
        for line in text.lines() {
            let line = line.trim();
            let Some(end) = line.find(|c: char| c.is_whitespace() || c == '=') else {
                continue;
            };
            let key = line[..end].to_lowercase();
            let rest = line[end..].trim_start_matches(|c: char| c.is_whitespace() || c == '=');
            let words = rest.split_whitespace().take_while(|w| !w.starts_with('#'));
            let words: Vec<&str> = words.map(|w| w.trim_matches('"')).collect();
            match key.as_str() {
                k if k.starts_with('#') => {}
                "match" => *active = words.first().is_some_and(|w| w.eq_ignore_ascii_case("all")),
                "include" => {
                    for pattern in words {
                        self.include(m, pattern, *active, depth);
                    }
                }
                "challengeresponseauthentication" | "skeyauthentication" => self.set(ASKED, &words, path, *active),
                key => self.set(key, &words, path, *active),
            }
        }
    }

    fn set(&mut self, key: &str, words: &[&str], path: &str, active: bool) {
        if !KEYS.contains(&key) || words.is_empty() {
            return;
        }
        let value = clean(&words.join(" ").to_lowercase());
        if !active {
            self.matched.entry(key.to_owned()).or_insert(value);
        } else if self.blind.is_none() {
            let file = format!("/{path}");
            self.values.entry(key.to_owned()).or_insert(Value { value, file });
        }
    }

    fn include(&mut self, m: &Machine, pattern: &str, active: bool, depth: usize) {
        let full = Path::new("/etc/ssh").join(pattern);
        let full = full.to_string_lossy();
        let (dir, name) = full.rsplit_once('/').unwrap_or(("", &full));
        self.drop_ins |= active && full.starts_with(DROP_INS);
        if dir.contains(['*', '?', '[']) || name.contains('[') {
            return self.unread(full.trim_start_matches('/'), "its pattern is not understood here");
        }
        let dir = dir.trim_start_matches('/');
        let entries = match std::fs::read_dir(m.root.join(dir)) {
            Ok(entries) => entries,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return,
            Err(e) => return self.unread(dir, why(&e)),
        };
        let names = entries.flatten().map(|e| e.file_name().to_string_lossy().into_owned());
        let hidden = |n: &String| n.starts_with('.') && !name.starts_with('.');
        let mut names: Vec<String> = names
            .filter(|n| !hidden(n) && fits(name.as_bytes(), n.as_bytes()))
            .collect();
        names.sort();
        for name in names {
            // a Match inside ends with its file
            let mut active = active;
            self.file(m, &format!("{dir}/{name}"), &mut active, depth + 1);
        }
    }

    fn get(&self, key: &str, default: &str) -> Result<Value, String> {
        match (self.values.get(key), &self.blind) {
            (Some(v), _) => Ok(v.clone()),
            (None, Some(why)) => Err(why.clone()),
            (None, None) => Ok(Value {
                value: default.to_owned(),
                file: String::new(),
            }),
        }
    }

    fn is(&self, key: &str, default: &str, value: &str) -> Result<bool, String> {
        self.get(key, default).map(|v| v.value == value)
    }

    /// PAM asks for the same password under another name, which the first setting does not turn off.
    fn passwords(&self) -> Result<bool, String> {
        if let Some(methods) = self.values.get(METHODS)
            && methods.value != "any"
        {
            let alone = |list: &str| {
                list.split(',')
                    .all(|w| w.starts_with("password") || w.starts_with("keyboard"))
            };
            return Ok(methods.value.split_whitespace().any(alone));
        }
        let plain = self.is(PASSWORD, "yes", "yes");
        let (asked, pam) = (self.is(ASKED, "yes", "yes"), self.is(PAM, "no", "yes"));
        let pam = match (asked, pam) {
            (Ok(false), _) | (_, Ok(false)) => Ok(false),
            (Ok(true), Ok(true)) => Ok(true),
            (Err(e), _) | (_, Err(e)) => Err(e),
        };
        match (plain, pam) {
            (Ok(true), _) | (_, Ok(true)) => Ok(true),
            (Err(e), _) | (_, Err(e)) => Err(e),
            _ => self.get(METHODS, "any").map(|_| false),
        }
    }
}

const NAMES: [(&str, &str, &str, &str); 5] = [
    (PASSWORD, "Password", "PasswordAuthentication", "yes"),
    (ASKED, "Prompt", "KbdInteractiveAuthentication", "yes"),
    (PAM, "PAM", "UsePAM", "no"),
    (METHODS, "Needed", "AuthenticationMethods", "any"),
    (ROOT, "Root", "PermitRootLogin", "prohibit-password"),
];

fn told(mut check: Check, config: &Config, keys: &[&str]) -> Check {
    if let (Some(why), true) = (&config.blind, config.values.is_empty()) {
        return check.fact("Settings", why.clone());
    }
    for (key, label, name, default) in NAMES.iter().filter(|(k, ..)| keys.contains(k)) {
        let text = match config.get(key, default) {
            Ok(v) if v.file.is_empty() => format!("{name} {}, by default", v.value),
            Ok(v) => format!("{name} {} · {}", v.value, v.file),
            Err(why) => format!("{name} is not known · {why}"),
        };
        check = check.fact(*label, text);
        if let Some(value) = config.matched.get(*key) {
            check = check.fact("For some", format!("{name} {value}, in a Match block"));
        }
    }
    check
}

fn find_out(check: Check) -> Check {
    check
        .say("An administrator can ask the server itself:")
        .run("sudo sshd -T | grep -iE 'passwordauth|kbdinteractive|permitroot'")
}

pub(super) fn checks(m: &Machine, programs: &Programs) -> Vec<Check> {
    let unit = UNITS.into_iter().find(|u| m.on(u) == Some(true));
    if unit.is_none() && programs.sshd.is_none() {
        return vec![];
    }
    let mut config = Config::read(m);
    let command = programs.sshd.clone().unwrap_or_default().to_lowercase();
    if command.contains(" -f") || KEYS.iter().any(|k| command.contains(k)) {
        config.values.clear();
        config.blind = Some("the server was started with settings of its own".into());
    }
    let reload = |c: Check| {
        let name = if unit.is_some_and(|u| u.starts_with("sshd")) {
            "sshd"
        } else {
            "ssh"
        };
        match unit {
            Some(_) => c
                .say("Then check the settings and load them:")
                .run(format!("sudo sshd -t && sudo systemctl reload {name}")),
            None => c.say("Then reload the SSH server."),
        }
    };
    let set = |c: Check, line: &str| {
        if config.drop_ins && config.blind.is_none() {
            c.run(format!("echo '{line}' | sudo tee -a {DROP_INS}00-local.conf"))
        } else {
            c.say(format!("Set \"{line}\" in /etc/ssh/sshd_config."))
        }
    };
    let passwords = config.passwords();
    let sometimes = |key: &str, value: &str| config.matched.get(key).is_some_and(|v| v == value);
    let new = |state, found: &str| Check::new(Kind::SshPassword, state, found);
    let password = match &passwords {
        Ok(true) => {
            let mut c = new(State::Look, "A password is enough to sign in over SSH")
                .say("First make sure you can sign in with a key, or you lock yourself out. Then turn passwords off:");
            c = set(c, "PasswordAuthentication no");
            if config.is(ASKED, "yes", "yes") == Ok(true) && config.is(PAM, "no", "yes") == Ok(true) {
                c = set(c, "KbdInteractiveAuthentication no");
            }
            reload(c)
        }
        Ok(false) if sometimes(PASSWORD, "yes") || sometimes(ASKED, "yes") => find_out(new(
            State::Unknown,
            "Passwords are off, except for some users or addresses",
        )),
        Ok(false) => new(State::Fine, "SSH asks for a key; a password alone is not enough"),
        Err(_) => find_out(new(State::Unknown, "The settings of the SSH server could not be read")),
    };
    let new = |state, found: &str| Check::new(Kind::SshRoot, state, found);
    let root = match (config.get(ROOT, "prohibit-password"), &passwords) {
        (Ok(v), _) if v.value != "yes" && sometimes(ROOT, "yes") => find_out(new(
            State::Unknown,
            "Root is kept out, except for some users or addresses",
        )),
        (Ok(v), _) if v.value == "no" => new(State::Fine, "Root cannot sign in over SSH"),
        (Ok(v), _) if v.value != "yes" => new(State::Fine, "Root can sign in over SSH with a key only"),
        (Ok(_), Ok(false)) => new(State::Fine, "Root can sign in over SSH with a key only"),
        (Ok(_), Ok(true)) => {
            let c = new(State::Look, "Root can sign in over SSH with a password")
                .say("Sign in as yourself and use sudo. Make sure that works first, then keep root out:");
            reload(set(c, "PermitRootLogin no"))
        }
        (Ok(_), Err(_)) => find_out(new(
            State::Unknown,
            "Root may sign in over SSH; whether with a password is not known",
        )),
        (Err(_), _) => find_out(new(State::Unknown, "The settings of the SSH server could not be read")),
    };
    let methods: &[&str] = if config.values.contains_key(METHODS) {
        &[PASSWORD, ASKED, PAM, METHODS]
    } else {
        &[PASSWORD, ASKED, PAM]
    };
    vec![told(password, &config, methods), told(root, &config, &[ROOT])]
}
