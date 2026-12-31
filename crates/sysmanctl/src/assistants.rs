use std::fmt::Write as _;
use std::io::{BufRead, ErrorKind, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

use jiff::tz::TimeZone;
use serde::Serialize;
use sysman_data::agent::setup::{self, Download, FIRST, Offer, Outcome, Phase, Problem, Progress, Step, Work};
use sysman_data::format::bytes;
use sysman_data::prefs::{self, Prefs};

use crate::common::{self, Options, Report, outside, word};

pub const HELP: &str = "sysmanctl assistants [list|connect NAME|update [NAME]|check NAME|remove NAME|first NAME]
The assistants that Ask in sysman can use, as in Settings, Assistants.
  list            each one, and what comes next
  connect NAME    install or connect what is missing (install is the same)
  update [NAME]   one, or all that have an update
  check NAME      whether it starts
  remove NAME     only what sysman put there
  first NAME      the one that Ask uses first
connect, update and remove say what they will do and ask first; --yes answers yes, and is needed
where there is no terminal to ask on. --json for all of them.
To teach your own AI agents about this computer: sysmanctl agent
Example: sysmanctl assistants connect claude";

const LOOK_AGAIN: Duration = Duration::from_millis(100);

trait Going {
    fn progress(&self) -> Progress;
    fn outcome(&self) -> Option<Outcome>;
    fn stop(&self);
}

impl Going for Work {
    fn progress(&self) -> Progress {
        Work::progress(self)
    }

    fn outcome(&self) -> Option<Outcome> {
        Work::outcome(self)
    }

    fn stop(&self) {
        Work::stop(self);
    }
}

type Start<'a> = dyn Fn(&str) -> Result<Box<dyn Going>, Problem> + 'a;

/// Everything the command looks at and changes, so that all of it can be made up.
struct World<'a> {
    offers: &'a dyn Fn() -> Vec<Offer>,
    start: &'a Start<'a>,
    check: &'a dyn Fn(&str) -> Result<(), Problem>,
    remove: &'a dyn Fn(&str) -> Result<(), Problem>,
    /// Begins to listen for Ctrl-C; the answer says whether it came.
    interrupts: &'a dyn Fn() -> &'static AtomicBool,
    prefs: PathBuf,
    root: bool,
}

struct Terminal<'a> {
    /// `None` where no one can be asked.
    answers: Option<&'a mut dyn BufRead>,
    /// What is said on the way, apart from the answer.
    out: &'a mut dyn Write,
    /// Whether a line can be rewritten.
    live: bool,
}

impl Terminal<'_> {
    fn say(&mut self, line: impl AsRef<str>) {
        let _closed = writeln!(self.out, "{}", line.as_ref());
    }

    fn yes(&mut self, verb: &str, given: bool) -> Result<bool, String> {
        if given {
            return Ok(true);
        }
        let Some(answers) = self.answers.as_mut() else {
            return Err(format!(
                "{verb} asks first, and there is no terminal to ask on; add --yes."
            ));
        };
        let _closed = write!(self.out, "Go on? [y/N] ").and_then(|()| self.out.flush());
        let mut answer = String::new();
        Ok(answers.read_line(&mut answer).is_ok() && matches!(answer.trim(), "y" | "Y" | "yes" | "Yes"))
    }
}

#[derive(Serialize)]
struct Trouble {
    kind: &'static str,
    text: String,
}

#[derive(Serialize)]
struct Item {
    name: &'static str,
    maker: &'static str,
    state: &'static str,
    problem: Option<Trouble>,
    first: bool,
    program: Option<String>,
    installed: Option<Had>,
    download: Option<Fetch>,
}

#[derive(Serialize)]
struct Had {
    version: String,
    connector_only: bool,
    folder: String,
}

#[derive(Serialize)]
struct Fetch {
    bytes: u64,
    installed_bytes: u64,
    into: String,
    parts: Vec<Piece>,
}

#[derive(Serialize)]
struct Piece {
    what: &'static str,
    from: &'static str,
    bytes: u64,
}

#[derive(Serialize)]
struct Listed {
    assistants: Vec<Item>,
    first: Option<String>,
    next: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Came {
    Done,
    /// There was nothing to do.
    Already,
    Declined,
    Stopped,
    Failed,
    Refused,
}

#[derive(Serialize)]
struct One {
    name: Option<&'static str>,
    outcome: Came,
    problem: Option<Trouble>,
    #[serde(skip)]
    said: String,
}

#[derive(Serialize)]
struct Acted {
    action: &'static str,
    results: Vec<One>,
}

fn one(name: &'static str, outcome: Came, said: impl Into<String>) -> One {
    One {
        name: Some(name),
        outcome,
        problem: None,
        said: said.into(),
    }
}

fn kind(problem: &Problem) -> &'static str {
    match problem {
        Problem::NoNetwork => "no_network",
        Problem::Blocked(_) => "blocked",
        Problem::NotSafe(_) => "not_safe",
        Problem::Server(..) => "server",
        Problem::Broken(_) => "broken_download",
        Problem::WrongContent => "wrong_content",
        Problem::Space { .. } => "space",
        Problem::DiskFull => "disk_full",
        Problem::Disk(_) => "disk",
        Problem::NotForThisProcessor => "not_for_this_processor",
        Problem::NoNode => "no_node",
        Problem::TooOld { .. } => "too_old",
        Problem::Hold(_) => "cannot_be_held_back",
        Problem::NotTried(_) => "not_tried",
        Problem::DoesNotStart(_) => "does_not_start",
        Problem::Busy => "busy",
        Problem::InUse(_) => "in_use",
        Problem::NotOffered => "not_offered",
        Problem::NotInstalled(_) => "not_installed",
        Problem::Unexpected(_) => "unexpected",
    }
}

fn trouble(problem: &Problem) -> Trouble {
    Trouble {
        kind: kind(problem),
        text: outside(&problem.text()),
    }
}

fn failed(name: &'static str, problem: &Problem) -> One {
    let trouble = trouble(problem);
    One {
        said: format!("{name}: {}", trouble.text),
        problem: Some(trouble),
        ..one(name, Came::Failed, "")
    }
}

fn state(step: &Step) -> (&'static str, &'static str) {
    match step {
        Step::Ready => ("ready", "Ready"),
        Step::Connect => ("not_connected", "Not connected"),
        Step::Install => ("not_installed", "Not installed"),
        Step::Update => ("update", "Update"),
        Step::Problem(_) => ("problem", ""),
    }
}

fn usable(offer: &Offer) -> bool {
    matches!(offer.step, Step::Ready | Step::Update)
}

fn command(verb: &str, name: &str) -> String {
    format!("sysmanctl assistants {verb} {}", word(&name.to_lowercase()))
}

fn path(path: &Path) -> String {
    outside(&path.display().to_string())
}

fn next(offers: &[Offer], first: Option<&str>) -> Option<String> {
    let find = |step: Step| offers.iter().find(|o| o.step == step);
    if find(Step::Update).is_some() {
        return Some("sysmanctl assistants update".into());
    }
    let missing = find(Step::Connect).or_else(|| find(Step::Install));
    let ready = offers.iter().find(|o| usable(o));
    let chosen = offers.iter().any(|o| usable(o) && Some(o.name) == first);
    match (ready, missing) {
        (None, Some(o)) => Some(command("connect", o.name)),
        (Some(o), _) if !chosen => Some(command("first", o.name)),
        (_, Some(o)) => Some(command("connect", o.name)),
        (Some(o), None) => Some(command("check", o.name)),
        (None, None) => None,
    }
}

fn list(options: &Options, world: &World) -> Report {
    let offers = (world.offers)();
    let first: Option<String> = Prefs::load(world.prefs.clone()).get(FIRST);
    let data = Listed {
        next: next(&offers, first.as_deref()),
        assistants: offers
            .iter()
            .map(|o| Item {
                name: o.name,
                maker: o.maker,
                state: state(&o.step).0,
                problem: match &o.step {
                    Step::Problem(problem) => Some(trouble(problem)),
                    _ => None,
                },
                first: first.as_deref() == Some(o.name),
                program: o.program.as_deref().map(path),
                installed: o.installed.as_ref().map(|had| Had {
                    version: had.version.clone(),
                    connector_only: had.connector_only,
                    folder: path(&had.folder),
                }),
                download: o.download.as_ref().map(|d| Fetch {
                    bytes: d.bytes(),
                    installed_bytes: d.installed_bytes,
                    into: path(&d.into),
                    parts: d
                        .parts
                        .iter()
                        .map(|p| Piece {
                            what: p.what,
                            from: p.from,
                            bytes: p.bytes,
                        })
                        .collect(),
                }),
            })
            .collect(),
        first,
    };
    let text = || {
        let mut out = String::new();
        for (item, offer) in data.assistants.iter().zip(&offers) {
            let said = item.problem.as_ref().map_or(state(&offer.step).1, |p| p.text.as_str());
            let first = if item.first { ", goes first" } else { "" };
            let _ = writeln!(out, "{}: {said}{first}", item.name);
            if let Some(had) = &item.installed {
                let what = if had.connector_only { "the connector " } else { "" };
                let _ = writeln!(out, "  installed by sysman: {what}{}", had.version);
            }
            if let Some(fetch) = &item.download {
                let verb = if offer.step == Step::Update {
                    "update"
                } else {
                    "connect"
                };
                let parts: Vec<String> = fetch
                    .parts
                    .iter()
                    .map(|p| format!("{} from {}", p.what, p.from))
                    .collect();
                let _ = writeln!(
                    out,
                    "  {verb} fetches {}: {}",
                    bytes(fetch.bytes as f64),
                    parts.join(", ")
                );
            }
        }
        if let Some(next) = &data.next {
            let _ = writeln!(out, "Next: {next}");
        }
        out
    };
    Report {
        answered: true,
        text: render(options, &data, text),
    }
}

fn render<T: Serialize>(options: &Options, data: &T, text: impl FnOnce() -> String) -> String {
    let at = (common::now_us(), &TimeZone::system());
    common::render(options, "assistants", at, data, text)
}

fn acted(options: &Options, action: &'static str, results: Vec<One>) -> Report {
    let data = Acted { action, results };
    let text = || {
        let said: Vec<&str> = data.results.iter().map(|r| r.said.as_str()).collect();
        said.join("\n")
    };
    Report {
        answered: !data
            .results
            .iter()
            .any(|r| matches!(r.outcome, Came::Failed | Came::Stopped | Came::Refused)),
        text: render(options, &data, text),
    }
}

fn explain(verb: &str, offer: &Offer, terminal: &mut Terminal) {
    let title = if verb == "update" { "Update" } else { "Connect" };
    terminal.say(format!("{title} {} ({})", offer.name, offer.maker));
    let Some(Download {
        parts,
        installed_bytes,
        into,
    }) = &offer.download
    else {
        return;
    };
    terminal.say("Fetched:");
    for part in parts {
        terminal.say(format!(
            "  {} from {}, {}",
            part.what,
            part.from,
            bytes(part.bytes as f64)
        ));
    }
    let all = offer.download.as_ref().map_or(0, Download::bytes);
    terminal.say(format!(
        "In all {} to fetch, {} of room once installed, into {}",
        bytes(all as f64),
        bytes(*installed_bytes as f64),
        path(into)
    ));
}

fn line(progress: Progress, live: bool) -> String {
    let Progress { phase, done, of } = progress;
    match phase {
        Phase::Fetching(_) | Phase::Unpacking(_) if of > 0 && live => {
            format!("{}: {} of {}", phase.text(), bytes(done as f64), bytes(of as f64))
        }
        Phase::Fetching(_) if of > 0 => format!("{}, {}", phase.text(), bytes(of as f64)),
        _ => phase.text(),
    }
}

fn follow(work: &dyn Going, interrupted: &AtomicBool, terminal: &mut Terminal) -> Outcome {
    let mut said: Option<Progress> = None;
    let mut stopping = false;
    let outcome = loop {
        if let Some(outcome) = work.outcome() {
            break outcome;
        }
        if !stopping && interrupted.load(Ordering::Relaxed) {
            stopping = true;
            work.stop();
            let clear = if terminal.live { "\r\x1b[K" } else { "" };
            terminal.say(format!("{clear}Stopping..."));
        }
        let now = work.progress();
        if !stopping {
            if terminal.live {
                let _closed = write!(terminal.out, "\r\x1b[K{}", line(now, true)).and_then(|()| terminal.out.flush());
            } else if said.is_none_or(|was| was.phase != now.phase) {
                terminal.say(line(now, false));
            }
            said = Some(now);
        }
        thread::sleep(LOOK_AGAIN);
    };
    if terminal.live && said.is_some() && !stopping {
        let _closed = write!(terminal.out, "\r\x1b[K");
    }
    // Ctrl-C also reaches the programs it started, which then look like failures.
    match outcome {
        Outcome::Failed(_) if interrupted.load(Ordering::Relaxed) => Outcome::Stopped,
        outcome => outcome,
    }
}

fn install(offer: &Offer, world: &World, terminal: &mut Terminal, done: String) -> One {
    let interrupted = (world.interrupts)();
    let work = match (world.start)(offer.name) {
        Ok(work) => work,
        Err(problem) => return failed(offer.name, &problem),
    };
    match follow(work.as_ref(), interrupted, terminal) {
        Outcome::Done => one(offer.name, Came::Done, done),
        Outcome::Stopped => one(
            offer.name,
            Came::Stopped,
            format!("{}: stopped. Nothing is half done.", offer.name),
        ),
        Outcome::Failed(problem) => failed(offer.name, &problem),
    }
}

fn ready(name: &str) -> String {
    format!("Ready. Open Ask in sysman and choose Continue with {name}.")
}

fn connect(offer: &Offer, yes: bool, world: &World, terminal: &mut Terminal) -> Result<One, String> {
    Ok(match &offer.step {
        Step::Problem(problem) => failed(offer.name, problem),
        Step::Ready => one(offer.name, Came::Already, ready(offer.name)),
        Step::Update => {
            let said = format!(
                "{}\nAn update is there: {}",
                ready(offer.name),
                command("update", offer.name)
            );
            one(offer.name, Came::Already, said)
        }
        Step::Connect | Step::Install => {
            explain("connect", offer, terminal);
            if !terminal.yes("connect", yes)? {
                return Ok(one(offer.name, Came::Declined, "Nothing was fetched or changed."));
            }
            install(offer, world, terminal, ready(offer.name))
        }
    })
}

fn update(
    offers: &[Offer],
    named: Option<&Offer>,
    yes: bool,
    world: &World,
    terminal: &mut Terminal,
) -> Result<Vec<One>, String> {
    let due: Vec<&Offer> = match named {
        Some(Offer {
            name,
            step: Step::Problem(problem),
            ..
        }) => return Ok(vec![failed(name, problem)]),
        Some(offer) if offer.step != Step::Update => {
            let said = format!("{} has no update.", offer.name);
            return Ok(vec![one(offer.name, Came::Already, said)]);
        }
        Some(offer) => vec![offer],
        None => offers.iter().filter(|o| o.step == Step::Update).collect(),
    };
    if due.is_empty() {
        return Ok(vec![One {
            name: None,
            outcome: Came::Already,
            problem: None,
            said: "Nothing to update.".into(),
        }]);
    }
    for offer in &due {
        explain("update", offer, terminal);
    }
    if !terminal.yes("update", yes)? {
        let declined = |o: &&Offer| one(o.name, Came::Declined, format!("{}: not updated.", o.name));
        return Ok(due.iter().map(declined).collect());
    }
    let mut results = Vec::new();
    for offer in due {
        let result = install(offer, world, terminal, format!("{} is updated.", offer.name));
        let stopped = result.outcome == Came::Stopped;
        results.push(result);
        if stopped {
            break;
        }
    }
    Ok(results)
}

fn remove(offer: &Offer, yes: bool, world: &World, terminal: &mut Terminal) -> Result<One, String> {
    let stays = "Your own program, its settings and your login stay.";
    let Some(had) = &offer.installed else {
        let said = format!("sysman installed nothing for {}. {stays}", offer.name);
        return Ok(one(offer.name, Came::Already, said));
    };
    let what = if had.connector_only {
        "the connector"
    } else {
        "the assistant"
    };
    terminal.say(format!(
        "Remove what sysman installed for {}: {what} {}, in {}",
        offer.name,
        had.version,
        path(&had.folder)
    ));
    terminal.say(stays);
    if !terminal.yes("remove", yes)? {
        return Ok(one(offer.name, Came::Declined, "Nothing was removed."));
    }
    Ok(match (world.remove)(offer.name) {
        Ok(()) => {
            let said = format!("Removed what sysman installed for {}. {stays}", offer.name);
            one(offer.name, Came::Done, said)
        }
        Err(problem) => failed(offer.name, &problem),
    })
}

/// A file that can't be read as settings is left alone, as saving would replace all that is in it.
fn save_first(file: &Path, name: &str) -> Result<(), String> {
    let why = |why: &str| Err(format!("{} {why}; nothing was changed.", path(file)));
    match std::fs::read_to_string(file) {
        Ok(text) if toml::from_str::<toml::Table>(&text).is_err() => return why("has a mistake in it"),
        Err(e) if e.kind() != ErrorKind::NotFound => return why("can't be read"),
        _ => {}
    }
    Prefs::load(file.to_owned()).set(FIRST, &name);
    match Prefs::load(file.to_owned()).get::<String>(FIRST) {
        Some(saved) if saved == name => Ok(()),
        _ => why("could not be written"),
    }
}

fn first(offer: &Offer, world: &World) -> One {
    if let Err(why) = save_first(&world.prefs, offer.name) {
        return failed(offer.name, &Problem::Unexpected(why));
    }
    let mut said = format!(
        "Ask uses {} first.\nIf sysman is open, close it and open it again: before that it can put the old choice back.",
        offer.name
    );
    if !usable(offer) {
        let _ = write!(said, "\nIt is not ready yet: {}", command("connect", offer.name));
    }
    one(offer.name, Came::Done, said)
}

fn named<'a>(offers: &'a [Offer], typed: &str) -> Result<&'a Offer, String> {
    let same = |o: &&Offer| o.name.to_lowercase() == typed.to_lowercase();
    offers.iter().find(same).ok_or_else(|| {
        let names: Vec<&str> = offers.iter().map(|o| o.name).collect();
        format!("There is no assistant {typed:?}; there are {}.", names.join(", "))
    })
}

fn run_with(options: &Options, world: &World, terminal: &mut Terminal) -> Result<Report, String> {
    let words: Vec<&str> = options.words.iter().map(String::as_str).collect();
    let (action, typed) = match words[..] {
        [] | ["list"] => ("list", None),
        ["connect" | "install", name] => ("connect", Some(name)),
        ["update"] => ("update", None),
        ["update", name] => ("update", Some(name)),
        ["check", name] => ("check", Some(name)),
        ["remove", name] => ("remove", Some(name)),
        ["first", name] => ("first", Some(name)),
        _ => {
            return Err(
                "assistants takes list, connect NAME, update [NAME], check NAME, remove NAME or first NAME.".into(),
            );
        }
    };
    if options.yes && !matches!(action, "connect" | "update" | "remove") {
        return Err(format!("assistants {action} asks nothing, so it has no --yes."));
    }
    if action == "list" {
        return Ok(list(options, world));
    }
    if world.root && action != "check" {
        let said = format!("assistants {action} is for you, not for root: run it without sudo.");
        let refused = One {
            name: None,
            outcome: Came::Refused,
            problem: None,
            said,
        };
        return Ok(acted(options, action, vec![refused]));
    }
    let offers = (world.offers)();
    let offer = typed.map(|typed| named(&offers, typed)).transpose()?;
    let results = match (action, offer) {
        ("update", offer) => update(&offers, offer, options.yes, world, terminal)?,
        ("connect", Some(offer)) => vec![connect(offer, options.yes, world, terminal)?],
        ("remove", Some(offer)) => vec![remove(offer, options.yes, world, terminal)?],
        ("first", Some(offer)) => vec![first(offer, world)],
        ("check", Some(offer)) => vec![match (world.check)(offer.name) {
            Ok(()) => one(offer.name, Came::Done, format!("{} starts and answers.", offer.name)),
            Err(problem) => failed(offer.name, &problem),
        }],
        _ => unreachable!("every other action has a name"),
    };
    Ok(acted(options, action, results))
}

static INTERRUPTED: AtomicBool = AtomicBool::new(false);

extern "C" fn interrupted(_: libc::c_int) {
    INTERRUPTED.store(true, Ordering::Relaxed);
}

fn interrupts() -> &'static AtomicBool {
    for signal in [libc::SIGINT, libc::SIGTERM, libc::SIGHUP] {
        // SAFETY: the handler only stores to an atomic.
        unsafe { libc::signal(signal, interrupted as *const () as libc::sighandler_t) };
    }
    &INTERRUPTED
}

pub fn run(options: &Options) -> Result<Report, String> {
    let stdin = std::io::stdin();
    let mut answers = stdin.is_terminal().then(|| stdin.lock());
    let mut out = std::io::stderr();
    let live = out.is_terminal();
    let mut terminal = Terminal {
        answers: answers.as_mut().map(|a| a as &mut dyn BufRead),
        out: &mut out,
        live,
    };
    let world = World {
        offers: &setup::offers,
        start: &|name| setup::start(name).map(|work| Box::new(work) as Box<dyn Going>),
        check: &setup::check,
        remove: &setup::remove,
        interrupts: &interrupts,
        prefs: prefs::default_path(),
        root: rustix::process::geteuid().is_root(),
    };
    run_with(options, &world, &mut terminal)
}

#[cfg(test)]
mod tests;
