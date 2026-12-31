use std::cell::RefCell;
use std::collections::HashMap;

use anyhow::Result;
use journal::Entry;
use journal::auth::{AuthEvent, From, Kind, auth_event};
use journal::categories::{Category, source};
use schema::startup::clean;

use super::{Book, Field, Group, Outcome, Part, Short, Text, Time, UNIT_STARTED};
use crate::data::connections::{Network, network};
use crate::data::logs::{self, Part as Word, People, written};

const NAME_CHARS: usize = 64;
const COMMAND_CHARS: usize = 400;
const PROGRAMS_MOST: usize = 200;
const LOOKUPS_MOST: usize = 1000;
const RETRY_US: u64 = 3600 * super::SECOND;
const PROMPT_US: u64 = 300 * super::SECOND;
pub const UNKNOWN_USER: &str = "Unknown user";
pub const HERE: &str = "This computer";
pub const SIGNED_IN: &str = "Signed in";
const NO_PASSWORD: &str = "Not run: no password was given";
pub const WRONG_PASSWORD: &str = "Wrong password";
const NOT_LOGGED: &str = "Not logged";
const RAN: &str = "Allowed";

/// What sshd says about connections that says nothing about who signed in.
const SSH_ROUTINE: &[&str] = &[
    "Accepted ",
    "Bad packet length",
    "Bad protocol",
    "Close session",
    "Connection closed",
    "Connection from",
    "Connection reset",
    "Disconnected from",
    "Disconnecting",
    "Exiting on signal",
    "Failed ",
    "PAM service(sshd) ignoring max retries",
    "PAM ",
    "Postponed",
    "Protocol major versions differ",
    "Read error",
    "Received SIGHUP",
    "Received disconnect",
    "Received signal",
    "Server listening",
    "Starting session",
    "Timeout before authentication",
    "Timeout, client not responding",
    "Unable to negotiate",
    "User child is on pid",
    "banner exchange",
    "beginning MaxStartups",
    "exited MaxStartups",
    "fatal: ",
    "kex_",
    "maximum authentication attempts",
    "ssh_dispatch_run_fatal",
];

pub struct Names {
    name: Box<dyn Fn(u32) -> Option<String>>,
    exists: Box<dyn Fn(&str) -> bool>,
    asked: RefCell<HashMap<String, bool>>,
}

impl Names {
    pub fn new(name: impl Fn(u32) -> Option<String> + 'static, exists: impl Fn(&str) -> bool + 'static) -> Self {
        Self {
            name: Box::new(name),
            exists: Box::new(exists),
            asked: RefCell::default(),
        }
    }

    pub fn of_this_computer() -> Self {
        let people = People::default();
        Self::new(move |uid| people.of([uid]).remove(&uid), logs::is_user)
    }

    // a stranger can name thousands of users, and each may be a question to a directory server
    fn exists(&self, name: &str) -> bool {
        let mut asked = self.asked.borrow_mut();
        if let Some(known) = asked.get(name) {
            return *known;
        }
        asked.len() < LOOKUPS_MOST && *asked.entry(name.to_owned()).or_insert_with(|| (self.exists)(name))
    }
}

pub(super) fn shown(text: &str, most: usize) -> Option<Text> {
    let text = clean(text);
    let text = text.trim();
    let mut short: String = text.chars().take(most).collect();
    if short.len() < text.len() {
        short.push('…');
    }
    (!short.is_empty()).then(|| short.into())
}

fn name(text: &str) -> Option<Text> {
    shown(text, NAME_CHARS)
}

fn command(raw: &str) -> Option<Text> {
    shown(&journal::redact::line(raw), COMMAND_CHARS)
}

struct Act {
    part: Part,
    outcome: Outcome,
    network: Option<Network>,
    values: Vec<(Field, Text)>,
    n: u32,
    query: String,
}

enum Line {
    Act(Act),
    /// A name no account here has, given before any password.
    Knock(From),
    ByRoot,
    Known,
}

fn put(values: &mut Vec<(Field, Text)>, field: Field, value: Option<Text>) {
    values.extend(value.map(|v| (field, v)));
}

fn elevator(service: &str) -> Option<&'static str> {
    Some(match service {
        "sudo" | "sudo-i" => "sudo",
        "su" | "su-l" => "su",
        "runuser" | "runuser-l" => "runuser",
        "doas" => "doas",
        "polkit" | "polkit-1" => "polkit",
        "run0" | "systemd-run0" => "run0",
        _ => return None,
    })
}

fn how(e: &AuthEvent) -> String {
    let (base, rest) = e.service.split_once('-').unwrap_or((&e.service, ""));
    if !e.trusted {
        return format!("Screen lock ({})", e.service);
    }
    match base {
        "sshd" => match e.method.as_deref() {
            Some("publickey") => "SSH key".into(),
            Some("password") => "SSH password".into(),
            Some(m) if m.starts_with("keyboard-interactive") => "SSH password prompt".into(),
            Some(m) => format!("SSH {m}"),
            None => "SSH".into(),
        },
        "login" => "Text console".into(),
        "gdm" | "sddm" | "lightdm" | "greetd" | "lxdm" | "plasmalogin" | "ly" | "xdm" if rest == "autologin" => {
            format!("Automatic sign-in ({base})")
        }
        "gdm" | "sddm" | "lightdm" | "greetd" | "lxdm" | "plasmalogin" | "ly" | "xdm" => {
            format!("Login screen ({base})")
        }
        _ => e.service.clone(),
    }
}

pub(super) fn text(value: &str) -> String {
    written(false, &Word::Text, value)
}

fn from_values(e: &AuthEvent, how: &str) -> (Text, Option<Network>) {
    let here = |screen: bool| match screen {
        true => (HERE.into(), Some(Network::Machine)),
        false => (NOT_LOGGED.into(), None),
    };
    match &e.from {
        Some(From::Address(ip)) => (ip.to_string().into(), Some(network(*ip))),
        // the other side chooses this name, so it says nothing about where that is
        Some(From::Host(host)) => (name(host).unwrap_or_else(|| NOT_LOGGED.into()), Some(Network::Internet)),
        Some(From::Local) => here(true),
        None => here(how.starts_with("Login") || how.starts_with("Text") || how.starts_with("Automatic")),
    }
}

fn sign_in(e: &AuthEvent, names: &Names) -> Act {
    let how = how(e);
    let (from, network) = from_values(e, &how);
    let allowed = e.kind == Kind::SignedIn;
    // what was typed as a name may be the password, so only names that are accounts here are shown
    let user = match (&e.user, e.kind) {
        (Some(user), Kind::SignedIn) => name(user),
        (Some(user), kind) if kind != Kind::UserUnknown && names.exists(user) => name(user),
        (None, Kind::SignedIn | Kind::Refused | Kind::Locked) => None,
        _ => Some(UNKNOWN_USER.into()),
    };
    let known = user.as_deref().filter(|u| *u != UNKNOWN_USER);
    let result: Text = match e.kind {
        Kind::SignedIn => SIGNED_IN.into(),
        Kind::Locked => "Locked for a while".into(),
        Kind::Refused => match e.detail.as_deref().and_then(name) {
            Some(why) if why.contains("MaxStartups") => "Refused: too many connections at once".into(),
            Some(why) => format!("Refused: {why}").into(),
            None => "Refused".into(),
        },
        _ if e.wrong_password() => WRONG_PASSWORD.into(),
        _ if e.method.as_deref() == Some("publickey") => "Key not accepted".into(),
        _ => "Not accepted".into(),
    };
    let mut query = vec![written(false, &Word::Key("cat"), Category::SignIns.key())];
    match &e.from {
        Some(From::Address(ip)) if e.service == "sshd" && e.detail.is_none() => query.push(text(&format!("{ip} port"))),
        Some(From::Address(ip)) => query.push(text(&ip.to_string())),
        Some(From::Host(host)) => query.push(text(host)),
        _ => {}
    }
    match (e.kind, e.service.as_str(), known) {
        (Kind::SignedIn, "sshd", Some(user)) => query.push(text(&format!("for {user} from"))),
        (Kind::SignedIn, _, Some(user)) => query.push(text(&format!("session opened for user {user}"))),
        (Kind::SignedIn, ..) => query.push(text("Accepted")),
        (Kind::Failed, "sshd", Some(user)) => query.push(text(&format!("for {user} from"))),
        (Kind::Failed | Kind::UserUnknown, "sshd", _) => query.push(written(true, &Word::Text, "Accepted")),
        (Kind::Failed, _, Some(user)) => query.extend([text("authentication failure"), text(&format!("user={user}"))]),
        (Kind::Failed | Kind::UserUnknown, ..) => query.push(text("authentication failure")),
        (_, _, Some(user)) => query.push(text(user)),
        _ => {}
    }
    let mut values = Vec::new();
    put(&mut values, Field::User, user);
    put(&mut values, Field::From, Some(from));
    put(&mut values, Field::How, name(&how));
    put(&mut values, Field::Result, Some(result));
    Act {
        part: Part::SignIns,
        outcome: match e.kind {
            Kind::Refused | Kind::Locked => Outcome::Refused,
            _ if allowed => Outcome::Allowed,
            _ => Outcome::Failed,
        },
        network,
        values,
        n: e.count,
        query: query.join(" "),
    }
}

fn person(e: &AuthEvent, names: &Names) -> Option<Text> {
    let by_id = e.uid.map(|uid| (names.name)(uid).unwrap_or_else(|| uid.to_string()));
    let believed = !matches!(e.kind, Kind::Failed | Kind::UserUnknown);
    let named = || e.by.clone().filter(|by| believed || names.exists(by));
    by_id.or_else(named).and_then(|n| name(&n))
}

fn rights(e: &AuthEvent, through: &'static str, names: &Names) -> Line {
    let failed = matches!(e.kind, Kind::Failed | Kind::UserUnknown);
    if e.kind == Kind::Elevated && e.uid.is_none() && e.by.as_deref() == Some("root") {
        return Line::ByRoot;
    }
    let target = match through {
        "polkit" => Some("root".into()),
        _ if failed => None,
        _ => e.user.as_deref().and_then(name),
    };
    let asked = |user: &String| (through != "su" && names.exists(user)).then(|| name(user)).flatten();
    let who = person(e, names).or_else(|| e.user.as_ref().filter(|_| failed).and_then(asked));
    let command = e.command.as_deref().and_then(command);
    let detail = e.detail.as_deref().and_then(name);
    // scripts ask with `sudo -n`, which is no refusal of a person
    let unasked = detail.as_deref() == Some("a password is required");
    let result: Text = match (e.kind, through, detail) {
        (Kind::Elevated, ..) => RAN.into(),
        (Kind::ElevationRefused, "polkit", _) => "Refused: not authenticated".into(),
        _ if unasked => NO_PASSWORD.into(),
        (Kind::ElevationRefused, _, Some(why)) => format!("Refused: {why}").into(),
        (Kind::ElevationRefused, ..) => "Refused".into(),
        _ => WRONG_PASSWORD.into(),
    };
    let mut query = match through {
        "polkit" => vec![
            written(false, &Word::Key("unit"), "polkit"),
            text("FAILED to authenticate"),
        ],
        "run0" => vec![text("[run0]")],
        _ => vec![written(false, &Word::Key("cat"), Category::SignIns.key())],
    };
    match (through, failed) {
        ("polkit" | "run0", false) => {}
        (_, true) => query.extend([text("authentication failure"), text(&format!("({}", e.service))]),
        ("sudo", _) => {
            query.push(text("COMMAND="));
            query.extend(e.by.as_deref().and_then(name).map(|by| text(&format!("{by} : "))));
        }
        ("doas", _) => query.push(written(false, &Word::Key("source"), "doas")),
        _ => query.extend(
            e.user
                .as_deref()
                .and_then(name)
                .map(|user| text(&format!("(to {user})"))),
        ),
    }
    let mut values = Vec::new();
    put(&mut values, Field::User, who);
    put(&mut values, Field::As, target);
    put(
        &mut values,
        Field::Command,
        command.or_else(|| e.detail.as_deref().filter(|_| through == "polkit").and_then(name)),
    );
    put(&mut values, Field::Result, Some(result));
    let tty = e.tty.as_deref().map(|t| t.strip_prefix("/dev/").unwrap_or(t));
    put(&mut values, Field::Terminal, tty.and_then(name));
    put(&mut values, Field::Through, Some(through.into()));
    Line::Act(Act {
        part: Part::Rights,
        outcome: match e.kind {
            Kind::Elevated => Outcome::Allowed,
            Kind::ElevationRefused if !unasked => Outcome::Refused,
            _ => Outcome::Failed,
        },
        network: None,
        values,
        n: e.count,
        query: query.join(" "),
    })
}

fn account(e: &AuthEvent, names: &Names) -> Act {
    let group = e.group.as_deref().and_then(name);
    let detail = e.detail.as_deref().and_then(name);
    let capital = |text: &str| {
        let mut chars = text.chars();
        chars.next().map(|c| c.to_uppercase().chain(chars).collect::<String>())
    };
    let change: String = match (e.kind, detail.as_deref()) {
        (Kind::AccountAdded, _) => "Account added".into(),
        (Kind::AccountRemoved, _) => "Account removed".into(),
        (Kind::PasswordChanged, _) => "Password changed".into(),
        (Kind::GroupChanged, Some("added")) => "Added to a group".into(),
        (Kind::GroupChanged, Some("removed")) => "Removed from a group".into(),
        (Kind::GroupChanged, Some("new group")) => "Group added".into(),
        (_, Some(what)) => capital(what).unwrap_or_default(),
        _ => "Changed".into(),
    };
    let mut values = Vec::new();
    put(&mut values, Field::User, e.user.as_deref().and_then(name));
    put(&mut values, Field::Change, Some(change.into()));
    put(&mut values, Field::Group, group);
    put(&mut values, Field::By, person(e, names));
    put(&mut values, Field::Through, name(&e.service));
    Act {
        part: Part::Accounts,
        outcome: Outcome::Changed,
        network: None,
        values,
        n: 1,
        query: written(false, &Word::Key("cat"), Category::SignIns.key()),
    }
}

fn sort_out(e: &AuthEvent, names: &Names) -> Line {
    let failed = matches!(e.kind, Kind::Failed | Kind::UserUnknown);
    match e.kind {
        Kind::SignedOut => Line::Known,
        Kind::SignedIn if e.service == "systemd-logind" => Line::Known,
        Kind::UserUnknown if e.method.is_none() => match &e.from {
            Some(from) => Line::Knock(from.clone()),
            // the line after it counts the try
            None => Line::Known,
        },
        Kind::AccountAdded
        | Kind::AccountChanged
        | Kind::AccountRemoved
        | Kind::GroupChanged
        | Kind::PasswordChanged => Line::Act(account(e, names)),
        Kind::Elevated | Kind::ElevationRefused => rights(e, elevator(&e.service).unwrap_or("sudo"), names),
        _ if failed && let Some(through) = elevator(&e.service) => rights(e, through, names),
        _ => Line::Act(sign_in(e, names)),
    }
}

fn routine(e: &Entry) -> bool {
    let line = e.message();
    let program = e.get("_COMM").unwrap_or_default();
    let line = line.strip_prefix("error: ").unwrap_or(line);
    if let Some((scope, _)) = line.strip_prefix("pam_").and_then(|l| l.split_once("): ")) {
        return scope.ends_with(":session") || scope.ends_with(":setcred") || scope.ends_with("(sshd:auth");
    }
    if line.starts_with("gkr-pam: ") {
        return true;
    }
    match program {
        "systemd-logind" | "polkitd" => true,
        p if p.starts_with("sshd") => SSH_ROUTINE.iter().any(|r| line.starts_with(r)),
        p if p.starts_with("sudo") => ["COMMAND=list", "COMMAND=validate"].iter().any(|c| line.contains(c)),
        _ => false,
    }
}

type Key = (Part, Outcome, Vec<(Field, Text)>);

#[derive(Default)]
struct Shelf {
    groups: Vec<Group>,
    at: HashMap<Key, usize>,
}

impl Shelf {
    fn add(&mut self, act: Act, t_us: u64) {
        let at = *self
            .at
            .entry((act.part, act.outcome, act.values.clone()))
            .or_insert_with(|| {
                self.groups.push(Group {
                    part: act.part,
                    outcome: act.outcome,
                    network: act.network,
                    values: act.values,
                    times: vec![],
                    query: act.query,
                    line: None,
                });
                self.groups.len() - 1
            });
        self.groups[at].times.push(Time {
            t_us,
            n: act.n,
            wrong: 0,
        });
    }
}

/// `entries` come newest first, so that what does not fit is the oldest.
pub fn digest(entries: impl Iterator<Item = Result<Entry>>, names: &Names, most: usize) -> Result<Book> {
    let mut book = Book::default();
    let mut shelf = Shelf::default();
    let mut unknown: HashMap<Text, u64> = HashMap::new();
    let mut knocks: HashMap<From, Vec<u64>> = HashMap::new();
    let mut events = 0;
    for e in entries {
        let e = e?;
        if events == most {
            book.short = Some(Short::TooMany);
            break;
        }
        let event = auth_event(&e);
        if event.is_none() && e.get("MESSAGE_ID") == Some(UNIT_STARTED) {
            continue;
        }
        book.lines += 1;
        book.from_us = e.t_us;
        let Some(event) = event else {
            if !routine(&e) {
                let program = name(e.get("SYSLOG_IDENTIFIER").unwrap_or_else(|| source(&e)));
                let program = program.unwrap_or_else(|| "unnamed".into());
                if unknown.len() < PROGRAMS_MOST || unknown.contains_key(&program) {
                    *unknown.entry(program).or_default() += 1;
                } else {
                    *unknown.entry("other programs".into()).or_default() += 1;
                }
            }
            continue;
        };
        events += 1;
        match sort_out(&event, names) {
            Line::Act(act) => shelf.add(act, e.t_us),
            Line::Knock(from) => knocks.entry(from).or_default().push(e.t_us),
            Line::ByRoot => book.by_root += 1,
            Line::Known => {}
        }
    }
    add_knocks(&mut shelf, knocks);
    book.groups = shelf.groups;
    for g in &mut book.groups {
        g.times.reverse();
    }
    note_tries(&mut book.groups);
    take_prompts(&mut book.groups);
    book.unknown = unknown.into_iter().collect();
    book.unknown.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    Ok(book)
}

/// sshd names an unknown user before any password, so those lines count only where no try follows them.
fn add_knocks(shelf: &mut Shelf, knocks: HashMap<From, Vec<u64>>) {
    let tried: std::collections::HashSet<Text> = shelf
        .groups
        .iter()
        .filter(|g| g.part == Part::SignIns && g.get(Field::User).is_some_and(|u| &**u == UNKNOWN_USER))
        .filter_map(|g| g.get(Field::From).cloned())
        .collect();
    for (from, times) in knocks {
        let (from, net) = match &from {
            From::Address(ip) => (Text::from(ip.to_string()), Some(network(*ip))),
            From::Host(host) => (name(host).unwrap_or_else(|| NOT_LOGGED.into()), Some(Network::Internet)),
            From::Local => (HERE.into(), Some(Network::Machine)),
        };
        if tried.contains(&from) {
            continue;
        }
        let query = [
            written(false, &Word::Key("cat"), Category::SignIns.key()),
            text("Invalid user"),
            text(&from),
        ];
        for t_us in times {
            let act = Act {
                part: Part::SignIns,
                outcome: Outcome::Failed,
                network: net,
                values: vec![
                    (Field::User, UNKNOWN_USER.into()),
                    (Field::From, from.clone()),
                    (Field::How, "SSH".into()),
                    (Field::Result, "Left without a password".into()),
                ],
                n: 1,
                query: query.join(" "),
            };
            shelf.add(act, t_us);
        }
    }
}

fn typed_wrong(g: &Group) -> bool {
    g.outcome == Outcome::Failed && g.get(Field::Result).is_some_and(|r| &**r == WRONG_PASSWORD)
}

fn wrong_times(groups: &[Group], part: Part, by: Field) -> HashMap<(Text, Text), Vec<(u64, u32)>> {
    let mut out: HashMap<(Text, Text), Vec<(u64, u32)>> = HashMap::new();
    for g in groups.iter().filter(|g| g.part == part && typed_wrong(g)) {
        if let (Some(user), Some(by)) = (g.get(Field::User), g.get(by)) {
            let times = g.times.iter().map(|t| (t.t_us, t.n));
            out.entry((user.clone(), by.clone())).or_default().extend(times);
        }
    }
    out.values_mut().for_each(|t| t.sort_unstable());
    out
}

type Pair = (Text, Text);

/// Tells each success how many wrong passwords came before it, since the success before that and within `within_us`.
fn after(groups: &mut [Group], part: Part, by: Field, within_us: u64) -> HashMap<Pair, Vec<(u64, u64)>> {
    let wrong = wrong_times(groups, part, by);
    let mut ends: HashMap<Pair, Vec<(u64, usize, usize)>> = HashMap::new();
    for (gi, g) in groups.iter().enumerate() {
        let ends_it = g.outcome == Outcome::Allowed || part == Part::Rights && !typed_wrong(g);
        if g.part == part
            && ends_it
            && let (Some(user), Some(by)) = (g.get(Field::User), g.get(by))
        {
            let key = (user.clone(), by.clone());
            if wrong.contains_key(&key) {
                let times = g.times.iter().enumerate().map(|(ti, t)| (t.t_us, gi, ti));
                ends.entry(key).or_default().extend(times);
            }
        }
    }
    let mut taken: HashMap<Pair, Vec<(u64, u64)>> = HashMap::new();
    for (key, mut ends) in ends {
        ends.sort_unstable();
        let mut last = 0;
        for (t, gi, ti) in ends {
            let from = last.max(t.saturating_sub(within_us));
            let tries = wrong[&key].iter().filter(|(w, _)| (from..=t).contains(w));
            groups[gi].times[ti].wrong = tries.map(|(_, n)| n).sum();
            taken.entry(key.clone()).or_default().push((from, t));
            last = t + 1;
        }
    }
    taken
}

fn note_tries(groups: &mut [Group]) {
    after(groups, Part::SignIns, Field::From, RETRY_US);
}

/// A wrong password at a prompt belongs to the command it was for, so it is not listed a second time.
fn take_prompts(groups: &mut Vec<Group>) {
    let taken = after(groups, Part::Rights, Field::Through, PROMPT_US);
    for g in groups.iter_mut().filter(|g| g.part == Part::Rights && typed_wrong(g)) {
        let (Some(user), Some(by)) = (g.get(Field::User), g.get(Field::Through)) else {
            continue;
        };
        if let Some(spans) = taken.get(&(user.clone(), by.clone())) {
            g.times
                .retain(|t| !spans.iter().any(|(from, to)| (*from..=*to).contains(&t.t_us)));
        }
    }
    groups.retain(|g| !g.times.is_empty());
}
