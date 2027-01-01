pub mod files;
mod parse;
#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, HashSet};
use std::ffi::OsString;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use schema::open_files::mounts::Table;
use schema::startup::{Answer, Item, Key, Kind, Unreadable, clean};

use files::{Dir, Files, Refused, Text};

const MAX_ITEMS: usize = 2000;
const MAX_BYTES: usize = 4 << 20;
const MAX_UNREADABLE: usize = 1000;
/// One user's folders must neither push out what others start nor use up the time for them.
const MAX_FILES_EACH: usize = 300;
const MAX_UNREADABLE_EACH: usize = 50;
const TIME_EACH: Duration = Duration::from_secs(1);
/// Below it are accounts of the system, most of which have no home folder.
const FIRST_PERSON: u32 = 1000;
const NOBODY: u32 = 65534;

const CRONTABS: [&str; 3] = ["/var/spool/cron/crontabs", "/var/spool/cron/tabs", "/var/spool/cron"];
const KEYS: [&str; 2] = [".ssh/authorized_keys", ".ssh/authorized_keys2"];
const AUTOSTART: &str = ".config/autostart";
/// In the order systemd looks: a relative one is in the home folder.
const UNITS: [&str; 6] = [
    ".config/systemd/user",
    "/etc/systemd/user",
    "/run/systemd/user",
    ".local/share/systemd/user",
    "/usr/local/lib/systemd/user",
    "/usr/lib/systemd/user",
];
const HOMES_HIDDEN: &str =
    "The helper may not look into home folders: its service hides them (ProtectHome must be read-only)";

type Stop<'a> = &'a dyn Fn() -> bool;

struct Account {
    name: String,
    uid: u32,
    home: PathBuf,
}

/// What starts by itself for every account in `/etc/passwd`, and the keys that may sign in to it.
pub fn read(root: &Path, stop: Stop) -> Result<Answer, String> {
    let mounts = Table::own().map_err(|e| format!("/proc/self/mountinfo: {e}"))?;
    read_with(root, &mounts, 0, stop)
}

fn read_with(root: &Path, mounts: &Table, admin: u32, stop: Stop) -> Result<Answer, String> {
    let passwd = root.join("etc/passwd");
    let text = std::fs::read(&passwd).map_err(|e| format!("{}: {e}", passwd.display()))?;
    let accounts = accounts(&String::from_utf8_lossy(&text));
    let files = Files::new(root, mounts, admin).map_err(|e| format!("{}: {e}", root.display()))?;

    let mut answer = Answer::default();
    let mut tables = Vec::new();
    for path in CRONTABS {
        match files.dir(Path::new(path)) {
            Ok(dir) => tables.push(dir.of_admin()),
            Err(Refused::Missing) => {}
            Err(why) => answer.unreadable.push(unreadable(None, Path::new(path), why)),
        }
    }
    answer.unreadable.extend(without_account(&files, &tables, &accounts));
    let units: Vec<Dir> = UNITS
        .iter()
        .filter(|p| p.starts_with('/'))
        .filter_map(|p| files.dir(Path::new(p)).ok())
        .collect();

    let mut found = Vec::new();
    let mut homes = HashSet::new();
    for (done, account) in accounts.iter().enumerate() {
        if stop() {
            answer.unreadable.push(Unreadable {
                uid: None,
                what: format!("{} more accounts", accounts.len() - done),
                why: "there was no time left for them".into(),
            });
            break;
        }
        let mut user = User {
            files: &files,
            account,
            stop,
            started: Instant::now(),
            opened: 0,
            full: false,
            items: Vec::new(),
            unreadable: Vec::new(),
            more_unreadable: 0,
        };
        tables.iter().for_each(|t| user.crontab(t));
        match files.dir(&account.home) {
            Ok(_) if !homes.insert((account.uid, &account.home)) => {}
            Ok(home) => {
                user.keys(&home);
                user.autostart(&home);
                user.units(&home, &units);
            }
            Err(Refused::Hidden) => answer.homes_error = Some(HOMES_HIDDEN.into()),
            Err(Refused::Missing | Refused::NotAFile) if !(FIRST_PERSON..NOBODY).contains(&account.uid) => {}
            Err(why) => user.note(&account.home, why),
        }
        answer.unreadable.append(&mut user.unreadable);
        answer.more_unreadable += user.more_unreadable;
        found.push(user.items);
    }
    let all = answer.unreadable.len();
    answer.unreadable.truncate(MAX_UNREADABLE);
    answer.more_unreadable += (all - answer.unreadable.len()) as u64;
    (answer.items, answer.total) = share(found);
    Ok(answer)
}

fn accounts(passwd: &str) -> Vec<Account> {
    let mut seen = HashSet::new();
    let account = |line: &str| {
        let mut fields = line.split(':');
        let name = fields.next().filter(|n| !n.is_empty())?.to_owned();
        let uid = fields.nth(1)?.parse().ok()?;
        let home = PathBuf::from(fields.nth(2)?);
        Some(Account { name, uid, home })
    };
    passwd
        .lines()
        .filter_map(account)
        .filter(|a| a.home.is_absolute() && seen.insert((a.name.clone(), a.uid)))
        .collect()
}

fn without_account(files: &Files, tables: &[Dir], accounts: &[Account]) -> Vec<Unreadable> {
    let known: HashSet<&[u8]> = accounts.iter().map(|a| a.name.as_bytes()).collect();
    let mut out = Vec::new();
    for dir in tables {
        let names = match files.names(dir, Path::new("."), files.admin) {
            Ok((names, _)) => names,
            Err(why) => {
                out.push(unreadable(None, &dir.path, why));
                continue;
            }
        };
        for name in names {
            let temporary = [&b"."[..], b"#", b"tmp."]
                .iter()
                .any(|p| name.as_bytes().starts_with(p));
            if !temporary && !known.contains(name.as_bytes()) && files.is_file(dir, Path::new(&name)) {
                out.push(Unreadable {
                    uid: None,
                    what: clean(&dir.path.join(&name).to_string_lossy()),
                    why: "/etc/passwd has no account of this name".into(),
                });
            }
        }
    }
    out
}

fn unreadable(uid: Option<u32>, what: &Path, why: impl std::fmt::Display) -> Unreadable {
    Unreadable {
        uid,
        what: clean(&what.to_string_lossy()),
        why: why.to_string(),
    }
}

/// Takes one item of every user in turn, so that whoever has the most loses theirs first.
fn share(found: Vec<Vec<Item>>) -> (Vec<Item>, Option<u64>) {
    let all: usize = found.iter().map(Vec::len).sum();
    let longest = found.iter().map(Vec::len).max().unwrap_or(0);
    let mut kept = vec![0; found.len()];
    let (mut items, mut bytes) = (0, 0);
    'full: for n in 0..longest {
        for (user, kept) in found.iter().zip(&mut kept) {
            let Some(item) = user.get(n) else { continue };
            bytes += item.name.len() + item.runs.len() + item.path.as_os_str().len() + 200;
            if items == MAX_ITEMS || bytes > MAX_BYTES {
                break 'full;
            }
            items += 1;
            *kept += 1;
        }
    }
    let cut = found.into_iter().zip(kept);
    let items: Vec<Item> = cut.flat_map(|(user, n)| user.into_iter().take(n)).collect();
    let total = (items.len() < all).then_some(all as u64);
    (items, total)
}

enum Got {
    Text(Text),
    Missing,
    Masked,
    Refused,
}

struct User<'a> {
    files: &'a Files<'a>,
    account: &'a Account,
    stop: Stop<'a>,
    started: Instant,
    opened: usize,
    full: bool,
    items: Vec<Item>,
    unreadable: Vec<Unreadable>,
    more_unreadable: u64,
}

impl User<'_> {
    fn note(&mut self, what: &Path, why: impl std::fmt::Display) {
        if self.unreadable.len() < MAX_UNREADABLE_EACH {
            self.unreadable.push(unreadable(Some(self.account.uid), what, why));
        } else {
            self.more_unreadable += 1;
        }
    }

    fn over(&mut self) -> bool {
        if !self.full
            && (self.opened >= MAX_FILES_EACH
                || self.items.len() >= MAX_ITEMS
                || self.started.elapsed() > TIME_EACH
                || (self.stop)())
        {
            self.full = true;
            // in front, where a flood of other reasons cannot push it out
            let what = format!("what else {} starts", clean(&self.account.name));
            let why = "more than is read for one user, or too slow to read";
            self.unreadable
                .insert(0, unreadable(Some(self.account.uid), Path::new(&what), why));
        }
        self.full
    }

    fn text(&mut self, dir: &Dir, name: &Path) -> Got {
        if self.over() {
            return Got::Refused;
        }
        let read = self.files.read(dir, name, self.account.uid);
        self.opened += usize::from(!matches!(read, Err(Refused::Missing)));
        match read {
            Ok(text) => Got::Text(text),
            Err(Refused::Missing) => Got::Missing,
            Err(Refused::Masked) => Got::Masked,
            Err(why) => {
                self.note(&dir.path.join(name), why);
                Got::Refused
            }
        }
    }

    fn names(&mut self, dir: &Dir, name: &Path) -> Vec<OsString> {
        if self.over() {
            return Vec::new();
        }
        self.opened += 1;
        match self.files.names(dir, name, self.account.uid) {
            Ok((names, cut)) => {
                if cut {
                    self.note(&dir.path.join(name), "more names than are read");
                }
                names
            }
            Err(Refused::Missing) => Vec::new(),
            Err(why) => {
                self.note(&dir.path.join(name), why);
                Vec::new()
            }
        }
    }

    fn add(&mut self, kind: Kind, name: &str, runs: &str, path: PathBuf, changed: Option<u64>) -> &mut Item {
        self.items.push(Item {
            kind,
            name: clean(name),
            schedule: None,
            runs: clean(runs),
            user: clean(&self.account.name),
            uid: self.account.uid,
            path,
            changed,
            enabled: true,
        });
        self.items.last_mut().expect("just pushed")
    }

    fn crontab(&mut self, dir: &Dir) {
        let name = Path::new(&self.account.name);
        let Got::Text(file) = self.text(dir, name) else {
            return;
        };
        let path = dir.path.join(name);
        for (n, line) in parse::lines(&file.text) {
            match parse::cron(line) {
                parse::Cron::Job { schedule, command } => {
                    let account = &self.account.name;
                    let item = self.add(Kind::Cron, account, &command, path.clone(), file.changed);
                    item.schedule = Some(schedule);
                }
                parse::Cron::Setting => {}
                parse::Cron::Bad => self.bad_line(&path, n, "not a schedule and a command"),
            }
        }
    }

    /// By its number only: what the line says may be a secret.
    fn bad_line(&mut self, path: &Path, n: usize, why: &str) {
        self.note(Path::new(&format!("{} line {n}", path.display())), why);
    }

    fn keys(&mut self, home: &Dir) {
        for name in KEYS.map(Path::new) {
            let Got::Text(file) = self.text(home, name) else {
                continue;
            };
            let path = home.path.join(name);
            for (n, line) in parse::lines(&file.text) {
                let Some(key) = Key::parse(line) else {
                    self.bad_line(&path, n, "not a key that could be read");
                    continue;
                };
                let comment = parse::comment(&key.comment);
                let name = if comment.is_empty() { &key.fingerprint } else { &comment };
                let runs = format!("{} {}", key.kind, key.fingerprint);
                self.add(Kind::SshKey, name, &runs, path.clone(), file.changed);
            }
        }
    }

    fn autostart(&mut self, home: &Dir) {
        for file in self.names(home, Path::new(AUTOSTART)) {
            if !file.as_bytes().ends_with(b".desktop") {
                continue;
            }
            let name = Path::new(AUTOSTART).join(&file);
            let got = self.text(home, &name);
            let (entry, changed, enabled) = match got {
                Got::Text(t) => {
                    let entry = parse::desktop(&t.text);
                    let enabled = !entry.hidden && !entry.exec.is_empty();
                    (entry, t.changed, enabled)
                }
                Got::Missing => continue,
                Got::Masked => (parse::Desktop::default(), None, false),
                // an entry that could not be read may well run
                Got::Refused => (parse::Desktop::default(), None, true),
            };
            let shown = entry.name.unwrap_or_else(|| file.to_string_lossy().into_owned());
            let path = home.path.join(&name);
            self.add(Kind::Autostart, &shown, &entry.exec, path, changed).enabled = enabled;
        }
    }

    fn units(&mut self, home: &Dir, system: &[Dir]) {
        let mut enabled: BTreeMap<String, PathBuf> = BTreeMap::new();
        let mut added: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for base in UNITS.into_iter().filter(|p| !p.starts_with('/')).map(Path::new) {
            for folder in self.names(home, base) {
                let Some(folder) = folder.to_str() else { continue };
                let inside = base.join(folder);
                let Some((of, what)) = folder.rsplit_once('.') else {
                    continue;
                };
                match what {
                    "wants" | "requires" | "upholds" => {
                        for name in self.names(home, &inside) {
                            let Some(unit) = name.to_str().filter(|n| parse::is_unit(n)) else {
                                continue;
                            };
                            if enabled.len() < MAX_ITEMS {
                                let link = home.path.join(&inside).join(unit);
                                enabled.entry(unit.to_owned()).or_insert(link);
                            }
                        }
                    }
                    "d" if parse::is_unit(of) => {
                        let texts = self.drop_ins(home, &inside, of);
                        added.entry(of.to_owned()).or_default().extend(texts);
                    }
                    _ => {}
                }
            }
        }
        for (unit, link) in enabled {
            self.unit(home, system, &unit, link, &added);
        }
    }

    fn drop_ins(&mut self, home: &Dir, folder: &Path, unit: &str) -> Vec<String> {
        let mut texts = Vec::new();
        for file in self.names(home, folder) {
            if !file.as_bytes().ends_with(b".conf") {
                continue;
            }
            let name = folder.join(&file);
            let (text, changed) = match self.text(home, &name) {
                Got::Text(t) => (t.text, t.changed),
                Got::Refused => (String::new(), None),
                Got::Missing | Got::Masked => continue,
            };
            let shown = format!("{unit}: {}", file.to_string_lossy());
            let runs = parse::commands(std::slice::from_ref(&text));
            self.add(Kind::DropIn, &shown, &runs, home.path.join(&name), changed);
            texts.push(text);
        }
        texts
    }

    fn unit(&mut self, home: &Dir, system: &[Dir], unit: &str, link: PathBuf, added: &BTreeMap<String, Vec<String>>) {
        let mut texts = Vec::new();
        let (mut path, mut changed, mut on) = (link, None, true);
        match self.unit_file(home, system, unit) {
            (Got::Text(t), file) => {
                texts.push(t.text);
                (path, changed) = (file, t.changed);
            }
            (Got::Masked, file) => (path, on) = (file, false),
            (Got::Refused, file) if !self.full => path = file,
            (Got::Refused, _) => {}
            (Got::Missing, _) => self.note(&path, "its unit file was not found"),
        }
        texts.extend(added.get(unit).into_iter().flatten().cloned());
        let mut runs = parse::commands(&texts);
        let timer = unit.ends_with(".timer");
        if on && let Some(starts) = parse::activates(unit, &texts) {
            let mut texts = match self.unit_file(home, system, &starts) {
                (Got::Text(t), _) => vec![t.text],
                _ => Vec::new(),
            };
            texts.extend(added.get(&starts).into_iter().flatten().cloned());
            runs = match parse::commands(&texts) {
                command if command.is_empty() => starts,
                command => format!("{starts}: {command}"),
            };
        }
        let kind = if timer { Kind::Timer } else { Kind::Unit };
        let item = self.add(kind, unit, &runs, path, changed);
        item.enabled = on;
        item.schedule = timer.then(|| clean(&parse::schedule(&texts)));
    }

    /// Looks the unit up by its name where systemd would, since its link is not followed.
    fn unit_file(&mut self, home: &Dir, system: &[Dir], unit: &str) -> (Got, PathBuf) {
        for name in [Some(unit.to_owned()), parse::template(unit)].into_iter().flatten() {
            for place in UNITS {
                let (dir, name) = match system.iter().find(|d| d.path == Path::new(place)) {
                    Some(dir) => (dir, PathBuf::from(&name)),
                    None if place.starts_with('/') => continue,
                    None => (home, Path::new(place).join(&name)),
                };
                match self.text(dir, &name) {
                    Got::Missing => {}
                    got => return (got, dir.path.join(name)),
                }
            }
        }
        (Got::Missing, PathBuf::new())
    }
}
