//! Any local user can log any text, so a line counts only when fields journald sets itself show who wrote it.

use crate::categories::ids;
use crate::entry::Entry;
use crate::findings::{DISPLAY_MANAGERS, SYSTEM_PATHS, system_manager};
use std::net::IpAddr;

const LINE_BYTES: usize = 16 * 1024;
const NAME_CHARS: usize = 256;
const COMMAND_CHARS: usize = 4096;
const NO_LOGIN: u32 = u32::MAX;

const SSHD: &[&str] = &["sshd", "sshd-session", "sshd-auth"];
/// Set-user-ID programs: journald records the user who runs them rather than root.
const PASSWORD_PROGRAMS: &[&str] = &["sudo", "sudo.ws", "sudo-rs", "su", "su-rs", "doas", "passwd"];
const ACCOUNT_TOOLS: &[&str] = &[
    "useradd", "usermod", "userdel", "groupadd", "groupdel", "gpasswd", "passwd", "chage",
];
/// Set-user-ID, so a person changing their own account is logged under their own user ID.
const OWN_ACCOUNT_TOOLS: &[&str] = &["chsh", "chfn", "unix_update"];
const LOCK_SCREENS: &[&str] = &[
    "hyprlock",
    "swaylock",
    "gtklock",
    "waylock",
    "i3lock",
    "kscreenlocker_greet",
    "xsecurelock",
    "xscreensaver-auth",
    "xfce4-screensaver",
    "mate-screensaver-dialog",
    "cinnamon-screensaver-pam-helper",
    "quickshell",
];
const SIGN_IN_SERVICES: &[&str] = &["login", "remote", "cockpit", "xrdp", "plasmalogin"];
/// They open a PAM session, often `login`'s, for a unit that asks for one: a program's terminal, not a person.
const SERVICE_MANAGERS: &[&str] = &["systemd", "systemd-executor"];
const SUDO_REFUSALS: &[&str] = &[
    "user NOT in sudoers",
    "user NOT authorized on host",
    "command not allowed",
    "a password is required",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Kind {
    SignedIn,
    SignedOut,
    Failed,
    UserUnknown,
    Refused,
    Elevated,
    ElevationRefused,
    Locked,
    AccountAdded,
    AccountChanged,
    AccountRemoved,
    GroupChanged,
    PasswordChanged,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum From {
    Address(IpAddr),
    /// A name from reverse DNS, which the owner of the address chooses.
    Host(String),
    Local,
}

/// logind repeats sign-ins and adds programs' own sessions: count those whose `service` is not "systemd-logind".
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthEvent {
    pub kind: Kind,
    pub user: Option<String>,
    pub by: Option<String>,
    /// From journald's own fields, so prefer it to `by`.
    pub uid: Option<u32>,
    pub from: Option<From>,
    pub method: Option<String>,
    /// As logged, passwords included.
    pub command: Option<String>,
    pub tty: Option<String>,
    pub group: Option<String>,
    pub detail: Option<String>,
    pub count: u32,
    pub service: String,
    /// False for a lock screen, which runs as its user and which that user's other programs can imitate.
    pub trusted: bool,
}

impl AuthEvent {
    fn new(kind: Kind, service: &str) -> AuthEvent {
        AuthEvent {
            kind,
            user: None,
            by: None,
            uid: None,
            from: None,
            method: None,
            command: None,
            tty: None,
            group: None,
            detail: None,
            count: 1,
            service: name(service).unwrap_or_default(),
            trusted: true,
        }
    }

    /// A password was tried and was wrong. Refused keys are not: a client offers each of its keys in turn.
    pub fn wrong_password(&self) -> bool {
        matches!(self.kind, Kind::Failed | Kind::UserUnknown)
            && self
                .method
                .as_deref()
                .is_some_and(|m| m == "password" || m.starts_with("keyboard-interactive"))
    }
}

pub fn auth_event(e: &Entry) -> Option<AuthEvent> {
    let transport = e.get("_TRANSPORT");
    // `sudo -S -p <text>` prints the caller's own text; these programs log through syslog or the journal instead
    if matches!(transport, Some("kernel" | "stdout")) {
        return None;
    }
    let line = clip_bytes(e.message(), LINE_BYTES).trim_end();
    if line.is_empty() {
        return None;
    }
    match e.get("_SYSTEMD_UNIT") {
        Some("systemd-logind.service") => return logind(e, line),
        Some("polkit.service") => return polkit(line),
        _ => {}
    }
    if system_manager(e) {
        return run0(e, line);
    }
    let root = e.get("_UID") == Some("0");
    let program = program(e, root);
    let known = |list: &[&str]| program.is_some_and(|p| list.contains(&p));
    let setuid = known(PASSWORD_PROGRAMS);
    let mut event = if line.starts_with("pam_") {
        if root || setuid {
            pam(line, program)?
        } else if known(LOCK_SCREENS) {
            lock_screen(line, program?)?
        } else {
            return None;
        }
    } else if root && known(SSHD) {
        sshd(line)?
    } else if known(&["sudo", "sudo.ws", "sudo-rs"]) {
        sudo(line)?
    } else if known(&["su", "runuser"]) {
        su(line, program?)?
    } else if known(&["doas"]) {
        doas(line)?
    } else if root && known(ACCOUNT_TOOLS) || known(OWN_ACCOUNT_TOOLS) {
        account(line, program?)?
    } else {
        return None;
    };
    let number = |field: &str| e.get(field).and_then(|v| v.parse::<u32>().ok());
    // doas has already become the other user when it logs a command
    let own = !root && !(known(&["doas"]) && event.kind == Kind::Elevated);
    event.uid = number("_AUDIT_LOGINUID")
        .filter(|u| *u != NO_LOGIN)
        .or_else(|| number("_UID").filter(|_| own));
    Some(event)
}

/// A process names its own `_COMM`, and `_EXE` is missing once it has ended, so `_COMM` is believed from root alone.
fn program(e: &Entry, root: bool) -> Option<&str> {
    match e.get("_EXE") {
        Some(exe) => SYSTEM_PATHS
            .iter()
            .any(|p| exe.starts_with(p))
            .then(|| exe.rsplit('/').next())
            .flatten(),
        None if root => e.get("_COMM"),
        None => None,
    }
}

/// A stranger's user name can look like the rest of the line, so names are found from the right-hand end.
fn sshd(line: &str) -> Option<AuthEvent> {
    let line = line.strip_suffix(" [preauth]").unwrap_or(line);
    if let Some(rest) = line.strip_prefix("Accepted ") {
        return attempt(Kind::SignedIn, rest);
    }
    if let Some(rest) = line.strip_prefix("Failed ") {
        return attempt(Kind::Failed, rest);
    }
    let line = line.strip_prefix("error: ").unwrap_or(line);
    if let Some(rest) = line.strip_prefix("PAM: ") {
        let (_, rest) = rest.split_once(" for ")?;
        let (user, host) = rest.rsplit_once(" from ")?;
        let mut event = stranger(Kind::Failed, user, "illegal user ");
        event.from = origin(host);
        event.method = name("keyboard-interactive/pam");
        return Some(event);
    }
    const TOO_MANY: &str = "maximum authentication attempts exceeded";
    if let Some(rest) = line.strip_prefix(TOO_MANY) {
        let (user, from) = user_from(rest.strip_prefix(" for ")?.strip_suffix(" ssh2")?)?;
        let mut event = stranger(Kind::Refused, user, "invalid user ");
        event.kind = Kind::Refused;
        event.from = from;
        event.detail = name(TOO_MANY);
        return Some(event);
    }
    if let Some(rest) = line.strip_prefix("Invalid user ") {
        let (user, from) = user_from(rest)?;
        let mut event = AuthEvent::new(Kind::UserUnknown, "sshd");
        event.user = name(user);
        event.from = from;
        return Some(event);
    }
    if let Some(rest) = line.strip_prefix("User ") {
        let (who, why) = rest.rsplit_once(" not allowed because ")?;
        let (user, host) = who.rsplit_once(" from ").map_or((who, None), |(u, h)| (u, Some(h)));
        let mut event = AuthEvent::new(Kind::Refused, "sshd");
        event.user = name(user);
        event.from = host.and_then(origin);
        event.detail = name(why);
        return Some(event);
    }
    let rest = line.strip_prefix("drop connection #")?;
    let (address, rest) = rest.split_once(" from [")?.1.split_once("]:")?;
    let (_, rest) = rest.split_once(" on [")?.1.split_once("]:")?;
    let mut event = AuthEvent::new(Kind::Refused, "sshd");
    event.from = origin(address);
    event.detail = rest.split_once(' ').and_then(|(_, why)| name(why));
    Some(event)
}

fn attempt(kind: Kind, rest: &str) -> Option<AuthEvent> {
    let (method, rest) = rest.split_once(" for ")?;
    // clients ask with "none" first, and sshd logs every failure of keyboard-interactive as "PAM: … for" too
    let repeated = kind == Kind::Failed && matches!(method, "none" | "keyboard-interactive/pam");
    if repeated || method.contains(' ') {
        return None;
    }
    let whole = rest.strip_suffix(" ssh2").and_then(user_from);
    // Only keys are described after "ssh2", and a certificate's own text can look like the rest of the line too
    let keyed = matches!(method, "publickey" | "hostbased");
    let mut readings = whole.into_iter().chain(
        rest.match_indices(" ssh2: ")
            .filter(|_| keyed)
            .filter_map(|(at, _)| user_from(&rest[..at])),
    );
    let first = readings.next()?;
    let ambiguous = readings.next().is_some();
    // an account that exists has no such name, so the first reading is the right one
    if ambiguous && kind != Kind::SignedIn {
        let mut event = AuthEvent::new(kind, "sshd");
        event.method = name(method);
        return Some(event);
    }
    let mut event = stranger(kind, first.0, "invalid user ");
    event.from = first.1;
    event.method = name(method);
    Some(event)
}

fn stranger(kind: Kind, user: &str, unknown: &str) -> AuthEvent {
    let (kind, user) = match user.strip_prefix(unknown) {
        Some(user) if kind != Kind::SignedIn => (Kind::UserUnknown, user),
        _ => (kind, user),
    };
    let mut event = AuthEvent::new(kind, "sshd");
    event.user = name(user);
    event
}

fn user_from(text: &str) -> Option<(&str, Option<From>)> {
    let (rest, port) = text.rsplit_once(" port ")?;
    port.parse::<u16>().ok()?;
    // an empty name leaves nothing before " from "
    let (user, address) = rest
        .rsplit_once(" from ")
        .or_else(|| Some(("", rest.strip_prefix("from ")?)))?;
    let from = origin(address);
    (matches!(from, Some(From::Address(_))) || address == "UNKNOWN").then_some((user, from))
}

fn origin(host: &str) -> Option<From> {
    let host = host.trim();
    if host.is_empty() || host == "UNKNOWN" || host.contains(' ') {
        return None;
    }
    let address = host.split('%').next().unwrap_or(host);
    match address.parse() {
        Ok(ip) => Some(From::Address(IpAddr::to_canonical(&ip))),
        Err(_) => name(host).map(From::Host),
    }
}

fn sudo(line: &str) -> Option<AuthEvent> {
    let (by, rest) = line.trim_start().split_once(" : ")?;
    let (before, after) = match rest.strip_prefix("USER=") {
        Some(after) => ("", after),
        None => rest.split_once(" ; USER=")?,
    };
    let (user, after) = after.split_once(" ; ")?;
    let command = match after.strip_prefix("COMMAND=") {
        Some(command) => command,
        None => after.split_once(" ; COMMAND=")?.1,
    };
    let own = ["HOST=", "TTY=", "CHROOT=", "PWD="]
        .iter()
        .any(|k| before.starts_with(k))
        || before.is_empty();
    let refusal = if own { None } else { before.split(" ; ").next() };
    let kind = match refusal {
        None if matches!(command.split(' ').next(), Some("list" | "validate")) => return None,
        None => Kind::Elevated,
        Some(why) if sudo_refusal(why) => Kind::ElevationRefused,
        Some(_) => return None,
    };
    let mut event = AuthEvent::new(kind, "sudo");
    // a folder or command that itself says USER= leaves two readings; the command then keeps all that follows
    event.user = name(user).filter(|_| rest.matches(" ; USER=").count() <= 1);
    event.by = name(by);
    event.from = Some(From::Local);
    event.tty = before
        .split("PWD=")
        .next()
        .and_then(|b| b.split(" ; ").find_map(|s| s.strip_prefix("TTY=")))
        .and_then(terminal);
    event.detail = refusal.and_then(name);
    event.command = clean(command, COMMAND_CHARS);
    Some(event)
}

fn sudo_refusal(why: &str) -> bool {
    let after_count = why.trim_start_matches(|c: char| c.is_ascii_digit());
    after_count.starts_with(" incorrect password attempt") || SUDO_REFUSALS.iter().any(|r| why.starts_with(r))
}

fn su(line: &str, program: &str) -> Option<AuthEvent> {
    let failed = ["FAILED SU ", "FAILED RUNUSER "]
        .iter()
        .find_map(|p| line.strip_prefix(p));
    let (user, rest) = failed.unwrap_or(line).strip_prefix("(to ")?.split_once(") ")?;
    let (by, tty) = rest.rsplit_once(" on ")?;
    let kind = if failed.is_some() {
        Kind::ElevationRefused
    } else {
        Kind::Elevated
    };
    let mut event = AuthEvent::new(kind, program);
    event.user = name(user);
    event.by = name(by);
    event.from = Some(From::Local);
    event.tty = terminal(tty);
    Some(event)
}

fn doas(line: &str) -> Option<AuthEvent> {
    let refused = |by: &str, why: &str, command: Option<&str>| {
        let mut event = AuthEvent::new(Kind::ElevationRefused, "doas");
        event.by = name(by);
        event.from = Some(From::Local);
        event.detail = name(why);
        event.command = command.and_then(|c| clean(c, COMMAND_CHARS));
        Some(event)
    };
    if let Some(by) = line.strip_prefix("failed auth for ") {
        return refused(by, "wrong password", None);
    }
    if let Some(rest) = line.strip_prefix("command not permitted for ") {
        let (by, command) = rest.split_once(": ")?;
        return refused(by, "command not allowed", Some(command));
    }
    let (by, rest) = line.split_once(" ran command ")?;
    let mut readings = rest.match_indices(" as ").filter_map(|(at, sep)| {
        let (user, folder) = rest[at + sep.len()..].split_once(" from ")?;
        (!user.contains(' ') && folder.starts_with('/')).then_some((at, user))
    });
    let (at, user) = readings.next()?;
    // a folder or argument that says "as … from /" leaves two readings; the command then keeps all that follows
    let ambiguous = readings.next().is_some();
    let mut event = AuthEvent::new(Kind::Elevated, "doas");
    event.user = name(user).filter(|_| !ambiguous);
    event.by = name(by);
    event.from = Some(From::Local);
    event.command = clean(if ambiguous { rest } else { &rest[..at] }, COMMAND_CHARS);
    Some(event)
}

fn pam_line(line: &str) -> Option<(&str, &str, &str)> {
    let (module, rest) = line.split_once('(')?;
    let (scope, text) = rest.split_once("): ")?;
    let (service, phase) = scope.rsplit_once(':')?;
    (!module.contains(' ')).then_some((service, phase, text))
}

fn pam(line: &str, program: Option<&str>) -> Option<AuthEvent> {
    // a script passing other machines' logs on, not a program that asked for a password
    if program == Some("logger") {
        return None;
    }
    let (service, phase, text) = pam_line(line)?;
    if let Some(rest) = text.strip_prefix("Consecutive login failures for user ") {
        let mut event = AuthEvent::new(Kind::Locked, service);
        event.user = name(rest.strip_suffix(" account temporarily locked")?);
        return Some(event);
    }
    let ssh = program.is_some_and(|p| SSHD.contains(&p));
    match phase {
        // sshd says the same in its own words, with the address
        "auth" if ssh => None,
        "auth" if text.starts_with("check pass; user unknown") => Some(AuthEvent::new(Kind::UserUnknown, service)),
        "auth" => wrong_password(service, text),
        "session" => {
            let manager = program.is_some_and(|p| SERVICE_MANAGERS.contains(&p));
            let sign_in = sign_in_service(service) && !manager;
            if let Some(rest) = text.strip_prefix("session opened for user ") {
                let user = rest.rsplit_once(" by ").map_or(rest, |(u, _)| u);
                let user = user.rsplit_once("(uid=").map_or(user, |(u, _)| u);
                return (sign_in && !greeter(user)).then(|| {
                    let mut event = AuthEvent::new(Kind::SignedIn, service);
                    event.user = name(user);
                    event
                });
            }
            let user = text.strip_prefix("session closed for user ")?;
            ((sign_in || ssh) && !greeter(user)).then(|| {
                let mut event = AuthEvent::new(Kind::SignedOut, service);
                event.user = name(user);
                event
            })
        }
        "chauthtok" => {
            let mut event = AuthEvent::new(Kind::PasswordChanged, service);
            event.user = name(text.strip_prefix("password changed for ")?);
            Some(event)
        }
        _ => None,
    }
}

fn sign_in_service(service: &str) -> bool {
    let base = service.split('-').next().unwrap_or(service);
    let person = !service.ends_with("-greeter") && !service.ends_with("-launch-environment");
    person && (SIGN_IN_SERVICES.contains(&base) || DISPLAY_MANAGERS.contains(&base))
}

fn greeter(user: &str) -> bool {
    user.contains("greeter") || matches!(user, "gdm" | "sddm" | "lightdm" | "greetd" | "_greetd")
}

fn wrong_password(service: &str, text: &str) -> Option<AuthEvent> {
    let (what, about) = text.split_once("; ")?;
    let count = match what {
        "authentication failure" => 1,
        _ => {
            let (n, rest) = what.split_once(' ')?;
            matches!(rest, "more authentication failure" | "more authentication failures")
                .then(|| n.parse::<u32>().ok())??
        }
    };
    let (about, user) = about.rsplit_once(" user=").map_or((about, None), |(a, u)| (a, Some(u)));
    let field = |key: &str| {
        about
            .split(' ')
            .find_map(|word| word.strip_prefix(key))
            .filter(|v| !v.is_empty())
    };
    let mut event = AuthEvent::new(Kind::Failed, service);
    event.user = user.and_then(name);
    // a getty has no login name yet and says "LOGIN"
    let logname = field("logname=").filter(|v| *v != "LOGIN");
    event.by = field("ruser=").or(logname).and_then(name);
    event.from = match field("rhost=") {
        Some(host) => origin(host),
        None => Some(From::Local),
    };
    event.method = name("password");
    event.tty = field("tty=").and_then(terminal);
    event.count = count;
    Some(event)
}

fn lock_screen(line: &str, program: &str) -> Option<AuthEvent> {
    let (_, phase, text) = pam_line(line)?;
    let mut event = (phase == "auth").then(|| wrong_password(program, text))??;
    event.trusted = false;
    event.from = Some(From::Local);
    Some(event)
}

/// Before systemd 256 the line has no class, and a greeter's or a scheduled job's session would read as a person's.
fn logind(e: &Entry, line: &str) -> Option<AuthEvent> {
    if e.get("MESSAGE_ID") != Some(ids::SESSION_NEW) {
        return None;
    }
    let (_, rest) = line.strip_prefix("New session '")?.split_once("' of user '")?;
    let (user, rest) = rest.split_once("' with class '")?;
    let (class, _) = rest.split_once('\'')?;
    (class == "user").then(|| {
        let mut event = AuthEvent::new(Kind::SignedIn, "systemd-logind");
        event.user = name(user);
        event
    })
}

fn polkit(line: &str) -> Option<AuthEvent> {
    let (_, rest) = line
        .strip_prefix("Operator of ")?
        .split_once(" FAILED to authenticate to gain authorization for action ")?;
    let (action, rest) = rest.split_once(" for ")?;
    let (subject, by) = rest.strip_suffix(')')?.rsplit_once(" (owned by unix-user:")?;
    let mut event = AuthEvent::new(Kind::ElevationRefused, "polkit");
    event.by = name(by);
    event.from = Some(From::Local);
    event.detail = name(action);
    event.command = subject
        .split_once(" [")
        .and_then(|(_, c)| clean(c.strip_suffix(']')?, COMMAND_CHARS))
        .filter(|c| c != "<unknown>");
    Some(event)
}

fn run0(e: &Entry, line: &str) -> Option<AuthEvent> {
    let rest = line.strip_prefix("Started ")?;
    let described = e
        .get("UNIT")
        .and_then(|unit| rest.strip_prefix(unit)?.strip_prefix(" - "))
        .unwrap_or(rest);
    let command = described.strip_prefix("[run0] ")?;
    let mut event = AuthEvent::new(Kind::Elevated, "run0");
    event.from = Some(From::Local);
    event.command = clean(command.strip_suffix('.').unwrap_or(command), COMMAND_CHARS);
    Some(event)
}

fn account(line: &str, tool: &str) -> Option<AuthEvent> {
    let make = |kind, user: Option<&str>, group: Option<&str>, by: Option<&str>, detail: &str| {
        let mut event = AuthEvent::new(kind, tool);
        event.user = user.and_then(name);
        event.group = group.and_then(name);
        event.by = by.and_then(name);
        event.detail = name(detail);
        Some(event)
    };
    let quoted = |prefix: &str| line.strip_prefix(prefix)?.split_once('\'');
    let last = |rest: &'_ str, prefix: &str| Some(rest.strip_prefix(prefix)?.strip_suffix('\'')?.to_string());

    if tool == "unix_update" {
        let user = line.strip_prefix("password changed for ")?;
        return make(Kind::PasswordChanged, Some(user), None, None, "");
    }
    if matches!(tool, "chsh" | "chfn") {
        let (user, rest) = quoted("changed user '")?;
        return make(Kind::AccountChanged, Some(user), None, None, rest);
    }
    if let Some(rest) = line.strip_prefix("members of group ") {
        let (group, rest) = rest.split_once(" set by ")?;
        let (by, members) = rest.split_once(" to")?;
        let detail = format!("members set to {}", members.trim());
        return make(Kind::GroupChanged, None, Some(group), Some(by), &detail);
    }
    if let Some(rest) = line.strip_prefix("new user: name=") {
        return make(Kind::AccountAdded, Some(rest.split_once(", UID=")?.0), None, None, "");
    }
    if let Some(rest) = line.strip_prefix("new group: name=") {
        let group = rest.split_once(", GID=")?.0;
        return make(Kind::GroupChanged, None, Some(group), None, "new group");
    }
    if let Some((user, rest)) = quoted("add '") {
        let group = last(rest, " to group '")?;
        return make(Kind::GroupChanged, Some(user), Some(&group), None, "added");
    }
    if let Some((user, rest)) = quoted("delete '") {
        let group = last(rest, " from group '")?;
        return make(Kind::GroupChanged, Some(user), Some(&group), None, "removed");
    }
    if let Some((user, "")) = quoted("delete user '") {
        return make(Kind::AccountRemoved, Some(user), None, None, "");
    }
    if let Some((group, " removed")) = quoted("group '") {
        return make(Kind::GroupChanged, None, Some(group), None, "group removed");
    }
    if let Some((user, rest)) = quoted("password for '") {
        let by = last(rest, " changed by '")?;
        return make(Kind::PasswordChanged, Some(user), None, Some(&by), "");
    }
    if let Some((user, rest)) = quoted("change user '") {
        return match rest.trim_start() {
            "password" => make(Kind::PasswordChanged, Some(user), None, None, ""),
            what => make(Kind::AccountChanged, Some(user), None, None, what),
        };
    }
    if let Some((user, rest)) = quoted("change user name '") {
        return make(Kind::AccountChanged, Some(user), None, None, &format!("renamed{rest}"));
    }
    if let Some((user, " password")) = quoted("lock user '") {
        return make(Kind::AccountChanged, Some(user), None, None, "password locked");
    }
    if let Some((user, " password")) = quoted("unlock user '") {
        return make(Kind::AccountChanged, Some(user), None, None, "password unlocked");
    }
    if let Some(user) = line.strip_prefix("changed password expiry for ") {
        return make(Kind::AccountChanged, Some(user), None, None, "password expiry");
    }
    let (user, rest) = line.strip_prefix("user ")?.split_once(' ')?;
    let (what, by, group) = if let Some(rest) = rest.strip_prefix("added by ") {
        let (by, group) = rest.split_once(" to group ")?;
        ("added", by, group)
    } else {
        let (by, group) = rest.strip_prefix("removed by ")?.split_once(" from group ")?;
        ("removed", by, group)
    };
    make(Kind::GroupChanged, Some(user), Some(group), Some(by), what)
}

fn terminal(tty: &str) -> Option<String> {
    name(tty).filter(|t| !matches!(t.as_str(), "none" | "unknown"))
}

fn name(text: &str) -> Option<String> {
    clean(text, NAME_CHARS)
}

fn clean(text: &str, max: usize) -> Option<String> {
    let text: String = text.trim().chars().filter(|c| !c.is_control()).take(max).collect();
    (!text.is_empty()).then_some(text)
}

fn clip_bytes(text: &str, max: usize) -> &str {
    let mut end = text.len().min(max);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

#[cfg(test)]
mod tests {
    use super::*;

    type Writer = &'static [(&'static str, &'static str)];

    const SSH: Writer = &[
        ("_UID", "0"),
        ("_EXE", "/usr/lib/ssh/sshd-session"),
        ("_COMM", "sshd-session"),
    ];
    const SUDO: Writer = &[
        ("_UID", "1000"),
        ("_EXE", "/usr/bin/sudo"),
        ("_TRANSPORT", "syslog"),
        ("_AUDIT_LOGINUID", "1000"),
    ];
    const SU: Writer = &[("_UID", "1000"), ("_EXE", "/usr/bin/su")];
    const DOAS: Writer = &[("_UID", "1000"), ("_EXE", "/usr/bin/doas")];
    const RUNUSER: Writer = &[("_UID", "0"), ("_EXE", "/usr/bin/runuser")];
    const LOGIN: Writer = &[("_UID", "0"), ("_EXE", "/usr/bin/login")];
    const DESKTOP: Writer = &[("_UID", "0"), ("_EXE", "/usr/lib/gdm-session-worker")];
    const EXECUTOR: Writer = &[("_UID", "0"), ("_EXE", "/usr/lib/systemd/systemd-executor")];
    const PASSWD: Writer = &[("_UID", "1000"), ("_EXE", "/usr/bin/passwd")];
    const LOCKER: Writer = &[("_UID", "1000"), ("_EXE", "/usr/bin/swaylock")];
    const POLKIT: Writer = &[("_UID", "102"), ("_SYSTEMD_UNIT", "polkit.service")];
    const LOGIND: Writer = &[
        ("_UID", "0"),
        ("_SYSTEMD_UNIT", "systemd-logind.service"),
        ("MESSAGE_ID", ids::SESSION_NEW),
    ];
    const MANAGER: Writer = &[("_PID", "1"), ("_UID", "0"), ("UNIT", "run-p12-i34.service")];
    const USERADD: Writer = &[("_UID", "0"), ("_EXE", "/usr/bin/useradd"), ("_AUDIT_LOGINUID", "1000")];
    const USERMOD: Writer = &[("_UID", "0"), ("_EXE", "/usr/sbin/usermod")];
    const USERDEL: Writer = &[("_UID", "0"), ("_EXE", "/usr/sbin/userdel")];
    const GPASSWD: Writer = &[("_UID", "0"), ("_EXE", "/usr/bin/gpasswd")];
    const CHAGE: Writer = &[("_UID", "0"), ("_EXE", "/usr/bin/chage")];
    const CHSH: Writer = &[("_UID", "0"), ("_EXE", "/usr/bin/chsh")];
    const CHFN: Writer = &[("_UID", "0"), ("_EXE", "/usr/bin/chfn")];
    const UNIX_UPDATE: Writer = &[("_UID", "0"), ("_EXE", "/usr/sbin/unix_update")];

    const LINES: &[(Writer, &str, Kind)] = &[
        (
            SSH,
            "Accepted publickey for alice from 192.0.2.9 port 4000 ssh2: ED25519 SHA256:abcdef",
            Kind::SignedIn,
        ),
        (
            SSH,
            "Accepted password for alice from 2001:db8::7 port 4000 ssh2",
            Kind::SignedIn,
        ),
        (
            SSH,
            "Failed password for root from 203.0.113.5 port 51000 ssh2",
            Kind::Failed,
        ),
        (
            SSH,
            "Failed password for invalid user bob from 203.0.113.5 port 51000 ssh2",
            Kind::UserUnknown,
        ),
        (
            SSH,
            "Failed publickey for alice from 192.0.2.9 port 4000 ssh2: RSA SHA256:abcdef",
            Kind::Failed,
        ),
        (
            SSH,
            "error: PAM: Authentication failure for root from 203.0.113.5",
            Kind::Failed,
        ),
        (
            SSH,
            "error: PAM: Authentication failure for illegal user bob from 203.0.113.5",
            Kind::UserUnknown,
        ),
        (SSH, "Invalid user bob from 203.0.113.5 port 51000", Kind::UserUnknown),
        (
            SSH,
            "error: maximum authentication attempts exceeded for invalid user bob from 203.0.113.5 port 51000 ssh2 [preauth]",
            Kind::Refused,
        ),
        (
            SSH,
            "User carol from 198.51.100.4 not allowed because not listed in AllowUsers",
            Kind::Refused,
        ),
        (SSH, "User carol not allowed because account is locked", Kind::Refused),
        (
            SSH,
            "drop connection #11 from [203.0.113.5]:51000 on [192.0.2.1]:22 past MaxStartups",
            Kind::Refused,
        ),
        (
            SSH,
            "pam_unix(sshd:session): session closed for user alice",
            Kind::SignedOut,
        ),
        (
            SSH,
            "pam_faillock(sshd:auth): Consecutive login failures for user alice account temporarily locked",
            Kind::Locked,
        ),
        (
            SUDO,
            "   alice : TTY=pts/3 ; PWD=/home/alice ; USER=root ; COMMAND=/usr/bin/ls -l",
            Kind::Elevated,
        ),
        (SUDO, "alice : PWD=/ ; USER=root ; COMMAND=/usr/bin/id", Kind::Elevated),
        (
            SUDO,
            "alice : TTY=pts/3 ; PWD=/ ; USER=root ; GROUP=adm ; ENV=LANG=C ; COMMAND=/usr/bin/id",
            Kind::Elevated,
        ),
        (
            SUDO,
            "bob : user NOT in sudoers ; TTY=pts/3 ; PWD=/ ; USER=root ; COMMAND=/usr/bin/id",
            Kind::ElevationRefused,
        ),
        (
            SUDO,
            "bob : command not allowed ; TTY=pts/3 ; PWD=/ ; USER=root ; COMMAND=/usr/bin/id",
            Kind::ElevationRefused,
        ),
        (
            SUDO,
            "alice : 3 incorrect password attempts ; TTY=pts/3 ; PWD=/ ; USER=root ; COMMAND=/usr/bin/id",
            Kind::ElevationRefused,
        ),
        (
            SUDO,
            "pam_unix(sudo:auth): authentication failure; logname=alice uid=1000 euid=0 tty=/dev/pts/3 ruser=alice rhost=  user=alice",
            Kind::Failed,
        ),
        (
            SUDO,
            "pam_unix(sudo:auth): 2 more authentication failures; logname=alice uid=1000 euid=0 tty=/dev/pts/3 ruser=alice rhost=  user=alice",
            Kind::Failed,
        ),
        (SU, "(to root) alice on pts/1", Kind::Elevated),
        (SU, "FAILED SU (to root) alice on pts/1", Kind::ElevationRefused),
        (RUNUSER, "(to postgres) root on none", Kind::Elevated),
        (
            DOAS,
            "alice ran command /usr/bin/id -u as root from /home/alice",
            Kind::Elevated,
        ),
        (
            DOAS,
            "command not permitted for bob: /usr/bin/id",
            Kind::ElevationRefused,
        ),
        (DOAS, "failed auth for alice", Kind::ElevationRefused),
        (
            LOGIN,
            "pam_unix(login:auth): check pass; user unknown",
            Kind::UserUnknown,
        ),
        (
            LOGIN,
            "pam_unix(login:session): session opened for user alice(uid=1000) by alice(uid=0)",
            Kind::SignedIn,
        ),
        (
            DESKTOP,
            "pam_unix(gdm-password:session): session opened for user alice by (uid=0)",
            Kind::SignedIn,
        ),
        (
            DESKTOP,
            "pam_unix(gdm-password:session): session closed for user alice",
            Kind::SignedOut,
        ),
        (
            PASSWD,
            "pam_unix(passwd:chauthtok): password changed for alice",
            Kind::PasswordChanged,
        ),
        (
            LOCKER,
            "pam_unix(swaylock:auth): authentication failure; logname=alice uid=1000 euid=1000 tty= ruser= rhost=  user=alice",
            Kind::Failed,
        ),
        (
            POLKIT,
            "Operator of unix-session:2 FAILED to authenticate to gain authorization for action org.example.pkexec for unix-process:900:12 [/usr/bin/example --now] (owned by unix-user:alice)",
            Kind::ElevationRefused,
        ),
        (
            LOGIND,
            "New session '3' of user 'alice' with class 'user' and type 'wayland'.",
            Kind::SignedIn,
        ),
        (MANAGER, "Started [run0] /usr/bin/ls -l.", Kind::Elevated),
        (
            MANAGER,
            "Started run-p12-i34.service - [run0] /usr/bin/ls -l.",
            Kind::Elevated,
        ),
        (
            USERADD,
            "new user: name=dave, UID=1005, GID=1005, home=/home/dave, shell=/bin/bash, from=/dev/pts/1",
            Kind::AccountAdded,
        ),
        (USERADD, "new group: name=dave, GID=1005", Kind::GroupChanged),
        (USERMOD, "add 'dave' to group 'wheel'", Kind::GroupChanged),
        (USERMOD, "delete 'dave' from group 'wheel'", Kind::GroupChanged),
        (
            USERMOD,
            "change user 'dave' shell from '/bin/sh' to '/bin/zsh'",
            Kind::AccountChanged,
        ),
        (USERMOD, "change user name 'dave' to 'david'", Kind::AccountChanged),
        (USERMOD, "change user 'dave' password", Kind::PasswordChanged),
        (USERMOD, "lock user 'dave' password", Kind::AccountChanged),
        (USERDEL, "delete user 'dave'", Kind::AccountRemoved),
        (GPASSWD, "user dave added by root to group wheel", Kind::GroupChanged),
        (
            GPASSWD,
            "user dave removed by root from group wheel",
            Kind::GroupChanged,
        ),
        (CHAGE, "changed password expiry for dave", Kind::AccountChanged),
        (UNIX_UPDATE, "password changed for dave", Kind::PasswordChanged),
        (CHSH, "changed user 'dave' shell to '/bin/bash'", Kind::AccountChanged),
        (CHFN, "changed user 'dave' information", Kind::AccountChanged),
        (
            GPASSWD,
            "members of group audio set by root to dave",
            Kind::GroupChanged,
        ),
    ];

    fn entry(writer: &[(&str, &str)], message: &str) -> Entry {
        let mut e = Entry::default();
        for (k, v) in writer.iter().chain(&[("MESSAGE", message)]) {
            e.fields.insert(k.to_string(), v.to_string());
        }
        e
    }

    fn read(writer: Writer, message: &str) -> AuthEvent {
        auth_event(&entry(writer, message)).unwrap_or_else(|| panic!("not read: {message}"))
    }

    fn address(text: &str) -> Option<From> {
        Some(From::Address(text.parse().unwrap()))
    }

    #[test]
    fn every_known_line_has_its_kind() {
        for (writer, message, kind) in LINES {
            assert_eq!(read(writer, message).kind, *kind, "{message}");
        }
    }

    #[test]
    fn the_same_lines_from_a_users_own_program_are_ordinary_text() {
        let own: &[&[(&str, &str)]] = &[
            &[("_UID", "1000"), ("_EXE", "/usr/bin/logger"), ("_TRANSPORT", "syslog")],
            &[("_UID", "1000"), ("_EXE", "/home/alice/bin/sudo"), ("_COMM", "sudo")],
            &[("_UID", "1000"), ("_EXE", "/home/alice/bin/sshd"), ("_COMM", "sshd")],
            &[("_UID", "1000"), ("_EXE", "/usr/bin/sshd")],
            &[("_UID", "1000"), ("_EXE", "/usr/sbin/useradd")],
            &[("_UID", "1000"), ("_COMM", "sudo")],
            &[("_UID", "1000"), ("_PID", "1"), ("_COMM", "systemd")],
            &[
                ("_UID", "1000"),
                ("_SYSTEMD_UNIT", "user@1000.service"),
                ("_COMM", "systemd"),
            ],
            &[],
        ];
        for writer in own {
            for (_, message, _) in LINES {
                let mut e = entry(writer, message);
                e.fields.insert("SYSLOG_IDENTIFIER".into(), "sshd".into());
                e.fields.insert("MESSAGE_ID".into(), ids::SESSION_NEW.into());
                assert_eq!(auth_event(&e), None, "{message} from {writer:?}");
            }
        }
    }

    #[test]
    fn what_a_believed_program_prints_for_its_caller_is_not_believed() {
        // `sudo -S -p 'root : TTY=…'` puts any text on the standard error of the real sudo
        for (writer, message, _) in LINES {
            let mut e = entry(writer, message);
            e.fields.insert("_TRANSPORT".into(), "stdout".into());
            assert_eq!(auth_event(&e), None, "{message}");
        }
    }

    #[test]
    fn a_program_is_believed_only_about_its_own_work() {
        const FAILED: &str = "Failed password for root from 203.0.113.5 port 51000 ssh2";
        const ELEVATED: &str = "alice : TTY=pts/3 ; PWD=/ ; USER=root ; COMMAND=/usr/bin/id";
        for (writer, message) in [
            (SUDO, FAILED),
            (USERADD, FAILED),
            (SSH, ELEVATED),
            (SUDO, "delete user 'dave'"),
            (LOCKER, ELEVATED),
            (POLKIT, FAILED),
        ] {
            assert_eq!(auth_event(&entry(writer, message)), None, "{message}");
        }
        let relay = [("_UID", "0"), ("_EXE", "/usr/bin/logger")];
        for (_, message, _) in LINES {
            assert_eq!(auth_event(&entry(&relay, message)), None, "{message}");
        }
    }

    #[test]
    fn an_ssh_name_that_imitates_the_line_does_not_move_the_blame() {
        const NAME: &str = "x from 198.51.100.7 port 1 ssh2";
        for (message, kind) in [
            (
                format!("Failed password for invalid user {NAME} from 203.0.113.5 port 51000 ssh2"),
                Kind::UserUnknown,
            ),
            (
                format!("Invalid user {NAME} from 203.0.113.5 port 51000"),
                Kind::UserUnknown,
            ),
            (
                format!(
                    "maximum authentication attempts exceeded for invalid user {NAME} from 203.0.113.5 port 51000 ssh2 [preauth]"
                ),
                Kind::Refused,
            ),
            (
                format!("error: PAM: Authentication failure for illegal user {NAME} from 203.0.113.5"),
                Kind::UserUnknown,
            ),
        ] {
            let a = read(SSH, &message);
            assert_eq!((a.kind, a.user.as_deref()), (kind, Some(NAME)), "{message}");
            assert_eq!(a.from, address("203.0.113.5"), "{message}");
        }
        // a stranger's key can carry text of its own after the address, so two readings are none
        for message in [
            "Failed publickey for invalid user x from 198.51.100.7 port 1 ssh2: y from 203.0.113.5 port 51000 ssh2: RSA SHA256:abc",
            "Failed publickey for invalid user x from 203.0.113.5 port 51000 ssh2: RSA-CERT SHA256:abc ID a from 198.51.100.7 port 1 ssh2",
        ] {
            let a = read(SSH, message);
            assert_eq!((a.user, a.from), (None, None), "{message}");
        }
    }

    #[test]
    fn ssh_lines_give_user_address_and_method() {
        let a = read(
            SSH,
            "Accepted publickey for alice from 2001:db8::7 port 4000 ssh2: ED25519 SHA256:abcdef",
        );
        assert_eq!(
            (a.user.as_deref(), a.from, a.method.as_deref()),
            (Some("alice"), address("2001:db8::7"), Some("publickey"))
        );
        let a = read(SSH, "Invalid user  from 203.0.113.5 port 51000");
        assert_eq!((a.user, a.from), (None, address("203.0.113.5")), "an empty name");
        let a = read(
            SSH,
            "User carol from host.example.org not allowed because listed in DenyUsers",
        );
        assert_eq!(a.from, Some(From::Host("host.example.org".into())));
        assert_eq!(a.detail.as_deref(), Some("listed in DenyUsers"));
        let a = read(
            SSH,
            "drop connection #1 from [2001:db8::9]:51000 on [2001:db8::1]:22 past MaxStartups",
        );
        assert_eq!(
            (a.from, a.detail.as_deref()),
            (address("2001:db8::9"), Some("past MaxStartups"))
        );
    }

    #[test]
    fn one_ssh_try_is_counted_once_though_three_lines_tell_it() {
        for message in [
            "Failed none for invalid user bob from 203.0.113.5 port 51000 ssh2",
            "Failed keyboard-interactive/pam for root from 203.0.113.5 port 51000 ssh2",
            "pam_unix(sshd:auth): authentication failure; logname= uid=0 euid=0 tty=ssh ruser= rhost=203.0.113.5  user=root",
            "pam_unix(sshd:session): session opened for user alice(uid=1000) by (uid=0)",
            "Partial publickey for alice from 192.0.2.9 port 4000 ssh2: RSA SHA256:abc",
        ] {
            assert_eq!(auth_event(&entry(SSH, message)), None, "{message}");
        }
        assert!(read(SSH, "Failed password for root from 203.0.113.5 port 51000 ssh2").wrong_password());
        assert!(
            !read(
                SSH,
                "Failed publickey for alice from 192.0.2.9 port 4000 ssh2: RSA SHA256:abcdef"
            )
            .wrong_password(),
            "a client offers each key it has"
        );
        assert!(!read(SSH, "Invalid user bob from 203.0.113.5 port 51000").wrong_password());
    }

    #[test]
    fn one_line_for_several_wrong_passwords_counts_them_all() {
        let failed = |text: &str| {
            let line = format!(
                "pam_unix(sudo:auth): {text}; logname=alice uid=1000 euid=0 tty=/dev/pts/3 ruser=alice rhost=  user=alice"
            );
            auth_event(&entry(SUDO, &line))
        };
        let a = failed("2 more authentication failures").unwrap();
        assert_eq!(
            (a.count, a.user.as_deref(), a.from),
            (2, Some("alice"), Some(From::Local))
        );
        assert_eq!(failed("1 more authentication failure").unwrap().count, 1);
        assert_eq!(failed("99999999999 more authentication failures"), None);
        assert_eq!(failed("many more authentication failures"), None);
    }

    #[test]
    fn a_failure_over_the_network_in_another_program_names_the_host() {
        let a = read(
            &[("_UID", "0"), ("_EXE", "/usr/lib/cockpit/cockpit-session")],
            "pam_unix(cockpit:auth): authentication failure; logname= uid=0 euid=0 tty= ruser= rhost=::ffff:203.0.113.5  user=root",
        );
        assert_eq!((a.from, a.service.as_str()), (address("203.0.113.5"), "cockpit"));
    }

    #[test]
    fn sudo_says_who_ran_what_as_whom_and_why_not() {
        let a = read(
            SUDO,
            "  alice : TTY=pts/3 ; PWD=/srv ; USER=root ; ENV=A=1 ; COMMAND=/bin/sh -c a ; b",
        );
        assert_eq!((a.by.as_deref(), a.user.as_deref()), (Some("alice"), Some("root")));
        assert_eq!(
            (a.tty.as_deref(), a.command.as_deref()),
            (Some("pts/3"), Some("/bin/sh -c a ; b"))
        );
        let a = read(
            SUDO,
            "bob : 1 incorrect password attempt ; TTY=pts/3 ; PWD=/ ; USER=root ; COMMAND=/usr/bin/id",
        );
        assert_eq!(a.detail.as_deref(), Some("1 incorrect password attempt"));
        assert!(!a.wrong_password(), "PAM's own lines count the tries");
        for message in [
            "alice : (command continued) command not allowed ; USER=root ; COMMAND=/usr/bin/id",
            "alice : problem with defaults entries ; TTY=pts/3 ; PWD=/ ; USER=root ; COMMAND=/usr/bin/id",
            "alice : TTY=pts/3 ; PWD=/ ; USER=root ; COMMAND=list",
            "pam_unix(sudo:session): session opened for user root(uid=0) by alice(uid=1000)",
        ] {
            assert_eq!(auth_event(&entry(SUDO, message)), None, "{message}");
        }
    }

    #[test]
    fn doas_says_who_ran_what_and_never_takes_the_other_user_for_the_person() {
        let e = read(DOAS, "alice ran command /usr/bin/id -u as bob from /home/alice");
        assert_eq!(
            (e.by.as_deref(), e.user.as_deref(), e.command.as_deref()),
            (Some("alice"), Some("bob"), Some("/usr/bin/id -u"))
        );
        assert_eq!(e.uid, None, "the line is written after doas became bob");
        let e = read(DOAS, "alice ran command /bin/x as root from / as bob from /tmp");
        assert_eq!(e.user, None, "either could be the command's own text");
        assert!(e.command.unwrap().contains("as bob from /tmp"), "nothing is left out");
        assert_eq!(read(DOAS, "failed auth for alice").uid, Some(1000));
    }

    #[test]
    fn a_folder_named_like_sudos_own_fields_hides_nothing() {
        let a = read(
            SUDO,
            "alice : TTY=pts/3 ; PWD=/tmp/x ; USER=nobody ; COMMAND=/bin/true ; USER=root ; COMMAND=/bin/evil",
        );
        assert_eq!(a.user, None, "either could be the folder's text");
        assert!(a.command.unwrap().ends_with("USER=root ; COMMAND=/bin/evil"));
        let a = read(SUDO, "alice : PWD=/tmp/TTY=pts/9 ; USER=root ; COMMAND=/bin/id");
        assert_eq!((a.tty, a.user.as_deref()), (None, Some("root")));
    }

    #[test]
    fn the_person_is_the_one_who_signed_in_whatever_the_line_says() {
        const LINE: &str = "root : PWD=/ ; USER=root ; COMMAND=/usr/bin/id";
        let uid = |fields: &[(&str, &str)]| {
            let mut writer = vec![("_EXE", "/usr/bin/sudo")];
            writer.extend(fields);
            auth_event(&entry(&writer, LINE)).unwrap().uid
        };
        assert_eq!(uid(&[("_UID", "0"), ("_AUDIT_LOGINUID", "1000")]), Some(1000));
        assert_eq!(uid(&[("_UID", "1001")]), Some(1001), "no audit session read");
        assert_eq!(uid(&[("_UID", "0")]), None);
        assert_eq!(
            uid(&[("_UID", "0"), ("_AUDIT_LOGINUID", "4294967295")]),
            None,
            "nobody signed in"
        );
    }

    #[test]
    fn only_a_persons_session_is_a_sign_in() {
        for (writer, message) in [
            (
                LOGIND,
                "New session '4' of user 'alice' with class 'manager' and type 'unspecified'.",
            ),
            (
                LOGIND,
                "New session 'c1' of user 'gdm' with class 'greeter' and type 'wayland'.",
            ),
            (LOGIND, "New session 5 of user alice."),
            (LOGIND, "Removed session 5."),
            (
                EXECUTOR,
                "pam_unix(login:session): session opened for user alice(uid=1000) by alice(uid=1000)",
            ),
            (
                DESKTOP,
                "pam_unix(gdm-launch-environment:session): session opened for user alice by (uid=0)",
            ),
            (
                DESKTOP,
                "pam_unix(greetd:session): session opened for user greeter(uid=960) by (uid=0)",
            ),
            (DESKTOP, "pam_unix(sddm-greeter:session): session closed for user sddm"),
            (
                DESKTOP,
                "pam_unix(crond:session): session opened for user root(uid=0) by root(uid=0)",
            ),
            (
                DESKTOP,
                "pam_unix(systemd-user:session): session opened for user alice(uid=1000) by alice(uid=0)",
            ),
        ] {
            assert_eq!(auth_event(&entry(writer, message)), None, "{message}");
        }
    }

    #[test]
    fn a_lock_screen_is_named_by_its_program_and_not_trusted() {
        let a = read(
            LOCKER,
            "pam_unix(login:auth): authentication failure; logname= uid=1000 euid=1000 tty= ruser= rhost=203.0.113.5  user=root",
        );
        assert!(!a.trusted);
        assert_eq!(
            (a.service.as_str(), a.from, a.uid),
            ("swaylock", Some(From::Local), Some(1000))
        );
    }

    #[test]
    fn polkit_and_run0_say_what_was_asked_for() {
        let a = read(
            POLKIT,
            "Operator of unix-session:2 FAILED to authenticate to gain authorization for action org.example.pkexec for unix-process:900:12 [/bin/x ] (owned by unix-user:root) y] (owned by unix-user:alice)",
        );
        assert_eq!(
            (a.by.as_deref(), a.detail.as_deref()),
            (Some("alice"), Some("org.example.pkexec"))
        );
        assert_eq!(a.command.as_deref(), Some("/bin/x ] (owned by unix-user:root) y"));
        let a = read(MANAGER, "Started run-p12-i34.service - [run0] /usr/bin/ls -l.");
        assert_eq!(a.command.as_deref(), Some("/usr/bin/ls -l"));
        assert_eq!(
            auth_event(&entry(MANAGER, "Started other.service - [run0] /usr/bin/ls.")),
            None
        );
    }

    #[test]
    fn the_account_changes_other_distributions_log_are_read_with_their_subject() {
        let members = read(GPASSWD, "members of group audio set by root to dave");
        assert_eq!(members.group.as_deref(), Some("audio"));
        assert_eq!(members.by.as_deref(), Some("root"));
        assert_eq!(members.detail.as_deref(), Some("members set to dave"));
        let emptied = read(GPASSWD, "members of group audio set by root to ");
        assert_eq!(emptied.detail.as_deref(), Some("members set to"));
        let shell = read(CHSH, "changed user 'erin' shell to '/bin/bash'");
        assert_eq!(shell.user.as_deref(), Some("erin"));
        assert_eq!(shell.detail.as_deref(), Some("shell to '/bin/bash'"));
        assert_eq!(
            read(UNIX_UPDATE, "password changed for erin").user.as_deref(),
            Some("erin")
        );
    }

    #[test]
    fn a_person_changing_their_own_account_is_read_only_with_the_programs_own_path() {
        for (exe, line) in [
            ("/usr/sbin/unix_update", "password changed for erin"),
            ("/usr/bin/chsh", "changed user 'erin' shell to '/bin/bash'"),
            ("/usr/bin/chfn", "changed user 'erin' information"),
        ] {
            let e = entry(&[("_UID", "1001"), ("_EXE", exe)], line);
            assert_eq!(auth_event(&e).and_then(|a| a.uid), Some(1001), "{line}");
            let comm = exe.rsplit('/').next().unwrap();
            let forged = [("_UID", "1001"), ("_COMM", comm), ("SYSLOG_IDENTIFIER", comm)];
            assert_eq!(
                auth_event(&entry(&forged, line)),
                None,
                "a user's line without _EXE is anyone's text: {line}"
            );
        }
    }

    #[test]
    fn a_gettys_placeholder_login_name_is_not_a_person() {
        let failed = read(
            LOGIN,
            "pam_unix(login:auth): authentication failure; logname=LOGIN uid=0 euid=0 tty=/dev/ttyS0 ruser= rhost=  user=dave",
        );
        assert_eq!((failed.by, failed.user.as_deref()), (None, Some("dave")));
    }

    #[test]
    fn account_lines_name_the_account_the_group_and_who_did_it() {
        let a = read(
            USERADD,
            "new user: name=dave, UID=1005, GID=1005, home=/home/dave, shell=/bin/bash, from=none",
        );
        assert_eq!((a.user.as_deref(), a.uid), (Some("dave"), Some(1000)));
        let a = read(GPASSWD, "user dave removed by carol from group wheel");
        assert_eq!(
            (
                a.user.as_deref(),
                a.by.as_deref(),
                a.group.as_deref(),
                a.detail.as_deref()
            ),
            (Some("dave"), Some("carol"), Some("wheel"), Some("removed"))
        );
        let a = read(USERMOD, "change user 'dave' shell from '/bin/sh' to '/bin/zsh'");
        assert_eq!(a.detail.as_deref(), Some("shell from '/bin/sh' to '/bin/zsh'"));
        let shadow = "add 'dave' to shadow group 'wheel'";
        assert_eq!(auth_event(&entry(USERMOD, shadow)), None, "the same change again");
    }

    #[test]
    fn text_is_bounded_and_has_no_control_characters() {
        let long = "é".repeat(5000);
        let a = read(
            SUDO,
            &format!("al\u{1b}[31mice : PWD=/ ; USER=root ; COMMAND=/bin/{long}"),
        );
        assert_eq!(a.by.as_deref(), Some("al[31mice"));
        assert_eq!(a.command.unwrap().chars().count(), COMMAND_CHARS);
        let a = read(SSH, &format!("Invalid user {long} from 203.0.113.5 port 51000"));
        assert_eq!(a.user.unwrap().chars().count(), NAME_CHARS);
        let huge = format!("Invalid user {} from 203.0.113.5 port 51000", "a".repeat(LINE_BYTES));
        assert_eq!(auth_event(&entry(SSH, &huge)), None, "its end was not read");
    }

    #[test]
    fn mangled_lines_never_panic_or_escape_the_bounds() {
        const PIECES: &[&str] = &[
            "",
            " ",
            " from ",
            " port ",
            " ssh2",
            " ssh2: ",
            " for ",
            " ; ",
            "USER=",
            " ; COMMAND=",
            "'",
            "(",
            "): ",
            ":",
            "[",
            "]:",
            "\0",
            "\n",
            "é",
            "\u{202e}",
            "=",
            " on ",
            "invalid user ",
            "99999999999999999999",
            "-1",
        ];
        let check = |writer: Writer, message: &str| {
            if let Some(a) = auth_event(&entry(writer, message)) {
                let texts = [&a.user, &a.by, &a.method, &a.command, &a.tty, &a.group, &a.detail];
                for text in texts.into_iter().flatten().chain([&a.service]) {
                    assert!(text.chars().count() <= COMMAND_CHARS, "{message}");
                    assert!(!text.chars().any(char::is_control), "{message}");
                }
            }
        };
        for (i, (writer, message, _)) in LINES.iter().enumerate() {
            let cuts: Vec<usize> = (0..=message.len()).filter(|i| message.is_char_boundary(*i)).collect();
            let other = LINES[(i * 7 + 3) % LINES.len()].1;
            for &at in &cuts {
                let (head, tail) = message.split_at(at);
                check(writer, head);
                check(writer, tail);
                check(writer, &format!("{head}{message}"));
                check(writer, &format!("{head}{other}{tail}"));
                for piece in PIECES {
                    check(writer, &format!("{head}{piece}{tail}"));
                    check(writer, &format!("{head}{piece}"));
                    if let Some((_, rest)) = tail.split_once(' ') {
                        check(writer, &format!("{head}{piece}{rest}"));
                    }
                }
            }
            check(writer, &message.repeat(400));
            check(writer, &message.chars().rev().collect::<String>());
        }
    }
}
