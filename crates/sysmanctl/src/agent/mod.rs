mod clients;
mod files;
mod gather;
mod programs;
mod skill;
#[cfg(test)]
mod tests;

use std::fs::File;
use std::io::{BufRead, IsTerminal, Read, Seek, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

use rustix::process::Signal;
use sysman_data::agent::Agent;

use self::clients::{Client, Folder};
use self::files::{State, Written};
use self::skill::{Facts, Page};
use crate::common::Options;

pub const HELP: &str = "sysmanctl agent [status|setup|remove] [--for NAME] [--replace]
Teaches the AI agents you use about this computer: writes a skill, linux-system-state, into
~/.agents/skills and, for Claude Code, ~/.claude/skills.
status (the usual): what was found and written. setup: shows the files, asks, writes them.
remove: takes away what sysman wrote, after the same question.
It asks on a terminal, so that it does not happen by accident. --for: one agent only.
--replace: also write over pages you changed; yours are kept as .bak.
The assistants that Ask in sysman uses are another thing: sysmanctl assistants
Example: sysmanctl agent setup";

const PATIENCE: Duration = Duration::from_secs(30);
const TIME_TO_END: Duration = Duration::from_secs(2);
const ERROR_BYTES: u64 = 16 * 1024;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Verb {
    #[default]
    Status,
    Setup,
    Remove,
}

#[derive(Debug, Default, PartialEq)]
pub struct Asked {
    pub verb: Verb,
    pub replace: bool,
    pub only: Option<String>,
}

impl Asked {
    pub fn from(options: &Options) -> Result<Self, String> {
        let verb = match options.words.as_slice() {
            [] => Verb::Status,
            [word] if word == "status" => Verb::Status,
            [word] if word == "setup" => Verb::Setup,
            [word] if word == "remove" => Verb::Remove,
            _ => return Err("agent takes status, setup or remove.".into()),
        };
        if verb != Verb::Setup && (options.replace || options.only.is_some()) {
            return Err("--for and --replace are for agent setup.".into());
        }
        Ok(Self {
            verb,
            replace: options.replace,
            only: options.only.clone(),
        })
    }
}

/// The agents on this computer by the word `--for` takes, without running any.
pub fn found_names() -> Vec<(String, String)> {
    let found = sysman_data::agent::present();
    let client = |a: &Agent| clients::of(a.name).filter(|c| !c.program.is_empty());
    found
        .iter()
        .filter_map(|a| client(a).map(|c| (c.program.to_owned(), c.name.to_owned())))
        .collect()
}

/// Everything the command looks at and writes to, so that all of it can be made up.
struct World<'a> {
    home: PathBuf,
    record: PathBuf,
    agents: Vec<Agent>,
    facts: Facts,
    help: &'a str,
    date: String,
    mcp: bool,
    sandbox: bool,
    /// How long an agent's own program may take.
    patience: Duration,
}

struct Terminal<'a> {
    /// `None` where no one can be asked.
    answers: Option<&'a mut dyn BufRead>,
    out: &'a mut dyn Write,
}

impl Terminal<'_> {
    fn say(&mut self, line: impl AsRef<str>) {
        // a reader that left early wants no more, and the work goes on
        let _closed = writeln!(self.out, "{}", line.as_ref());
    }

    fn yes(&mut self, question: &str) -> bool {
        let Some(answers) = self.answers.as_mut() else {
            return false;
        };
        let _closed = write!(self.out, "{question} [y/N] ").and_then(|()| self.out.flush());
        let mut answer = String::new();
        answers.read_line(&mut answer).is_ok() && matches!(answer.trim(), "y" | "Y" | "yes" | "Yes")
    }
}

impl World<'_> {
    fn short(&self, path: &Path) -> String {
        match path.strip_prefix(&self.home) {
            Ok(rest) => format!("~/{}", rest.display()),
            Err(_) => path.display().to_string(),
        }
    }

    fn skill_folder(&self, folder: Folder) -> PathBuf {
        let base = match folder {
            Folder::Shared => ".agents",
            Folder::Claude => ".claude",
        };
        self.home.join(base).join("skills").join(skill::NAME)
    }

    fn folders(&self, only: Option<&Agent>) -> Vec<Folder> {
        let reads = |folder| {
            self.agents
                .iter()
                .filter(|a| only.is_none_or(|o| o.name == a.name))
                .any(|a| clients::of(a.name).is_some_and(|c| c.reads == Some(folder)))
        };
        [Folder::Shared, Folder::Claude]
            .into_iter()
            .filter(|f| reads(*f))
            .collect()
    }

    fn names(&self) -> String {
        let names: Vec<&str> = self
            .agents
            .iter()
            .map(|a| clients::of(a.name).map_or(a.name, |c| c.name))
            .collect();
        names.join(", ")
    }

    fn found(&self, terminal: &mut Terminal) {
        if self.sandbox {
            terminal.say(crate::here::LIMITED);
        }
        if self.agents.is_empty() {
            terminal.say("No AI agent was found.");
            return;
        }
        terminal.say(format!("Found: {}.", self.names()));
        let unread: Vec<&str> = self
            .agents
            .iter()
            .filter(|a| clients::of(a.name).is_none_or(|c| c.reads.is_none()))
            .map(|a| a.name)
            .collect();
        if !unread.is_empty() {
            terminal.say(format!("Not known whether it reads skills: {}.", unread.join(", ")));
        }
    }
}

fn status(world: &World, terminal: &mut Terminal) -> u8 {
    world.found(terminal);
    let written = match Written::load(&world.record) {
        Ok(written) => written,
        Err(why) => {
            terminal.say(why);
            return 1;
        }
    };
    if written.files.is_empty() && written.mcp.is_empty() {
        terminal.say("sysman has written nothing. To set up: sysmanctl agent setup");
        return 0;
    }
    let pages = skill::pages(&world.facts, world.help, &world.date);
    let mut stale = false;
    for folder in [Folder::Shared, Folder::Claude] {
        let root = world.skill_folder(folder);
        if !written.files.keys().any(|f| f.starts_with(&root)) {
            continue;
        }
        terminal.say(format!("{}:", world.short(&root)));
        let wanted = |path: &Path| {
            pages
                .iter()
                .find(|p| root.join(&p.path) == path)
                .map(|p| p.text.as_str())
        };
        let mut all: Vec<PathBuf> = written.files.keys().filter(|f| f.starts_with(&root)).cloned().collect();
        all.extend(pages.iter().map(|p| root.join(&p.path)));
        all.sort();
        all.dedup();
        for path in all {
            let now = files::state(&path, wanted(&path), &written);
            let said = match now {
                State::Absent if written.files.contains_key(&path) => "gone",
                State::Absent => "not written yet",
                State::Current => "up to date",
                State::Older if wanted(&path).is_none() => "no longer needed",
                State::Older => "out of date",
                State::Changed => "changed by you",
                State::Foreign => "not written by sysman",
                State::Link => "a link, not written by sysman",
            };
            stale |= now != State::Current;
            let name = path.strip_prefix(&root).unwrap_or(&path);
            terminal.say(format!("  {}: {said}", name.display()));
        }
    }
    if !written.mcp.is_empty() {
        let names: Vec<&str> = written.mcp.iter().map(String::as_str).collect();
        terminal.say(format!("MCP server added to: {}.", names.join(", ")));
    }
    if stale {
        terminal.say("To bring it up to date: sysmanctl agent setup");
    }
    0
}

enum Step {
    Write(PathBuf, String),
    Replace(PathBuf, String),
    Delete(PathBuf),
}

impl Step {
    fn path(&self) -> &Path {
        match self {
            Self::Write(path, _) | Self::Replace(path, _) | Self::Delete(path) => path,
        }
    }

    /// Whether the file is still as it was when this was planned, which can be long ago after a question.
    fn still_fits(&self, world: &World, written: &Written) -> bool {
        let path = self.path();
        let roots = [Folder::Shared, Folder::Claude].map(|f| world.skill_folder(f));
        let linked = roots
            .iter()
            .find(|root| path.starts_with(root))
            .is_none_or(|root| files::linked(root, path).is_some());
        let now = files::state(path, None, written);
        !linked
            && match self {
                Self::Write(..) | Self::Delete(_) => matches!(now, State::Absent | State::Older),
                Self::Replace(..) => now == State::Changed,
            }
    }
}

fn plan(
    world: &World,
    pages: &[Page],
    folders: &[Folder],
    replace: bool,
    written: &Written,
) -> (Vec<Step>, Vec<String>) {
    let mut steps = Vec::new();
    let mut left = Vec::new();
    for &folder in folders {
        let root = world.skill_folder(folder);
        let paths: Vec<PathBuf> = pages.iter().map(|p| root.join(&p.path)).collect();
        let gone: Vec<&PathBuf> = written
            .files
            .keys()
            .filter(|f| f.starts_with(&root) && !paths.contains(f))
            .collect();
        let linked = paths
            .iter()
            .chain(gone.iter().copied())
            .find_map(|p| files::linked(&root, p));
        if let Some(link) = linked {
            left.push(format!(
                "{} is a link or not a folder. sysman does not write through it; nothing is written in {}.",
                world.short(&link),
                world.short(&root)
            ));
            continue;
        }
        for (page, path) in pages.iter().zip(&paths) {
            let shown = world.short(path);
            let text = page.text.clone();
            match files::state(path, Some(&page.text), written) {
                State::Absent | State::Older => steps.push(Step::Write(path.clone(), text)),
                State::Current => {}
                State::Changed if replace => steps.push(Step::Replace(path.clone(), text)),
                State::Changed => left.push(format!(
                    "{shown}: you changed it. --replace keeps yours as .bak and writes the new one."
                )),
                State::Foreign => left.push(format!("{shown}: not written by sysman.")),
                State::Link => left.push(format!("{shown}: a link, and sysman does not write through links.")),
            }
        }
        for path in gone {
            match files::state(path, None, written) {
                State::Older | State::Absent => steps.push(Step::Delete(path.clone())),
                _ => left.push(format!("{}: no longer needed, but you changed it.", world.short(path))),
            }
        }
    }
    (steps, left)
}

fn show_folder_links(world: &World, steps: &[Step], folders: &[Folder], terminal: &mut Terminal) {
    for &folder in folders {
        let root = world.skill_folder(folder);
        let used = steps
            .iter()
            .any(|s| matches!(s, Step::Write(p, _) | Step::Replace(p, _) if p.starts_with(&root)));
        let Some(there) = root.ancestors().skip(1).find(|a| a.exists()) else {
            continue;
        };
        let real = there.canonicalize().unwrap_or_else(|_| there.to_owned());
        let home = world.home.canonicalize().unwrap_or_else(|_| world.home.clone());
        if used
            && there
                .strip_prefix(&world.home)
                .is_ok_and(|rest| home.join(rest) != real)
        {
            terminal.say(format!(
                "{} is a link, so these files land in {}.",
                world.short(there),
                real.strip_prefix(&home)
                    .map_or_else(|_| real.display().to_string(), |r| format!("~/{}", r.display()))
            ));
        }
    }
}

fn command_line(world: &World, agent: &Agent, words: &str) -> String {
    format!("{} {words}", world.short(&agent.program))
}

fn run_agent(world: &World, agent: &Agent, words: &str) -> Result<(), String> {
    let told = |e: std::io::Error| e.to_string();
    // a pipe would stay open as long as anything the agent started
    let errors = rustix::fs::memfd_create("errors", rustix::fs::MemfdFlags::CLOEXEC).map_err(|e| told(e.into()))?;
    let mut errors = File::from(errors);
    let mut child = Command::new(&agent.program)
        .args(words.split_whitespace())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(errors.try_clone().map_err(told)?)
        .spawn()
        .map_err(told)?;
    let Some(status) = ended(&mut child, world.patience).map_err(told)? else {
        // asked first, as it may be writing its settings
        let _gone = rustix::process::kill_process(rustix::process::Pid::from_child(&child), Signal::TERM);
        if ended(&mut child, TIME_TO_END).map_err(told)?.is_none() {
            child.kill().and_then(|()| child.wait()).map_err(told)?;
        }
        return Err(format!(
            "it did not end within {} seconds and was stopped",
            world.patience.as_secs()
        ));
    };
    if status.success() {
        return Ok(());
    }
    let mut said = Vec::new();
    errors.rewind().map_err(told)?;
    errors.take(ERROR_BYTES).read_to_end(&mut said).map_err(told)?;
    let said = String::from_utf8_lossy(&said);
    let line = said.lines().find(|l| !l.trim().is_empty()).unwrap_or("");
    Err(format!("{status} {}", crate::common::outside(line)))
}

fn ended(child: &mut Child, limit: Duration) -> std::io::Result<Option<ExitStatus>> {
    let started = Instant::now();
    loop {
        let status = child.try_wait()?;
        if status.is_some() || started.elapsed() >= limit {
            return Ok(status);
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Only an agent whose own program was found can be asked to add something: an adapter is another program.
fn own_program(agent: &Agent, client: &Client) -> bool {
    agent.program.file_name().is_some_and(|n| n == client.program)
}

fn offer_mcp(world: &World, only: Option<&Agent>, written: &mut Written, terminal: &mut Terminal) -> bool {
    let adds: Vec<(&Agent, &Client, &str)> = world
        .agents
        .iter()
        .filter(|a| only.is_none_or(|o| o.name == a.name))
        .filter_map(|a| {
            let client = clients::of(a.name)?;
            let words = client.mcp_add?;
            (own_program(a, client) && !written.mcp.contains(client.name)).then_some((a, client, words))
        })
        .collect();
    if adds.is_empty() {
        return true;
    }
    terminal.say(
        "\nsysman can also be an MCP server of your agents, which reaches the system from outside their sandbox. \
         These commands would add it, for all your folders:",
    );
    for (agent, _, words) in &adds {
        terminal.say(format!("  {}", command_line(world, agent, words)));
    }
    if !terminal.yes("Run them?") {
        terminal.say("No MCP server added.");
        return true;
    }
    let mut all = true;
    for (agent, client, words) in adds {
        match run_agent(world, agent, words) {
            Ok(()) => {
                written.mcp.insert(client.name.to_owned());
                terminal.say(format!("Added to {}.", client.name));
                // this may be stopped during the next one, and `remove` has to know of this one
                if let Err(e) = written.save(&world.record) {
                    all = false;
                    terminal.say(format!("{}: {e}", world.short(&world.record)));
                }
            }
            Err(why) => {
                all = false;
                terminal.say(format!("{} did not add it: {why}", client.name));
            }
        }
    }
    all
}

fn setup(world: &World, asked: &Asked, terminal: &mut Terminal) -> u8 {
    world.found(terminal);
    let only = match &asked.only {
        None => None,
        Some(name) => {
            let found = world.agents.iter().find(|a| {
                let client = clients::of(a.name);
                a.name.eq_ignore_ascii_case(name)
                    || client.is_some_and(|c| c.name.eq_ignore_ascii_case(name) || c.program.eq_ignore_ascii_case(name))
            });
            let Some(found) = found else {
                terminal.say(format!("No agent {name:?} was found. Nothing was written."));
                return 1;
            };
            Some(found)
        }
    };
    let folders = world.folders(only);
    if folders.is_empty() {
        terminal.say("None of them is known to read skills. Nothing was written.");
        return 1;
    }
    let mut written = match Written::load(&world.record) {
        Ok(written) => written,
        Err(why) => {
            terminal.say(format!("{why}\nNothing was written."));
            return 1;
        }
    };
    let pages = skill::pages(&world.facts, world.help, &world.date);
    let (steps, left) = plan(world, &pages, &folders, asked.replace, &written);
    for line in &left {
        terminal.say(line);
    }
    if terminal.answers.is_none() {
        for step in &steps {
            say_step(world, step, terminal);
        }
        terminal.say("Nothing was written: there is no terminal to ask on.");
        return 1;
    }
    if steps.is_empty() {
        terminal.say("No file to write.");
    } else {
        for step in &steps {
            say_step(world, step, terminal);
        }
        show_folder_links(world, &steps, &folders, terminal);
        if !terminal.yes("Do this?") {
            terminal.say("Nothing was written.");
            return 1;
        }
        // the record must be writable before there is anything it has to remember
        let done = written
            .save(&world.record)
            .map_err(|e| format!("{}: {e}", world.short(&world.record)))
            .and_then(|()| apply(world, steps, &mut written, terminal));
        files::sweep(&mut written);
        let saved = written.save(&world.record).map_err(|e| e.to_string());
        if let Err(why) = done.and(saved) {
            terminal.say(why);
            return 1;
        }
        terminal.say("Done.");
    }
    let allow: Vec<(&str, &str)> = world
        .agents
        .iter()
        .filter(|a| only.is_none_or(|o| o.name == a.name))
        .filter_map(|a| clients::of(a.name))
        .filter_map(|c| Some((c.name, c.allow?)))
        .collect();
    if !allow.is_empty() {
        terminal.say("\nYour agents may ask before each sysmanctl command. To change that, you can add this yourself:");
        for (name, text) in allow {
            terminal.say(format!("{name}, {}", text.replace('\n', "\n  ")));
        }
    }
    if world.mcp {
        let added = offer_mcp(world, only, &mut written, terminal);
        if let Err(e) = written.save(&world.record) {
            terminal.say(e.to_string());
            return 1;
        }
        if !added {
            return 1;
        }
    }
    0
}

fn say_step(world: &World, step: &Step, terminal: &mut Terminal) {
    let line = match step {
        Step::Write(path, _) => format!("  write  {}", world.short(path)),
        Step::Replace(path, _) => format!("  write  {} (yours is kept as .bak)", world.short(path)),
        Step::Delete(path) => format!("  delete {}", world.short(path)),
    };
    terminal.say(line);
}

fn say_changed(world: &World, path: &Path, terminal: &mut Terminal) {
    terminal.say(format!(
        "{}: changed since the question was asked, left as it is.",
        world.short(path)
    ));
}

fn apply(world: &World, steps: Vec<Step>, written: &mut Written, terminal: &mut Terminal) -> Result<(), String> {
    for step in steps {
        let path = step.path().to_owned();
        if !step.still_fits(world, written) {
            say_changed(world, &path, terminal);
            continue;
        }
        let failed = |e: std::io::Error| format!("{}: {e}", world.short(&path));
        match step {
            Step::Write(path, text) => files::write(&path, &text, written),
            Step::Replace(path, text) => files::keep(&path).and_then(|kept| {
                terminal.say(format!("Yours is now {}.", world.short(&kept)));
                files::write(&path, &text, written)
            }),
            Step::Delete(path) => files::delete(&path, written),
        }
        .map_err(failed)?;
        written.save(&world.record).map_err(|e| e.to_string())?;
    }
    Ok(())
}

fn remove(world: &World, terminal: &mut Terminal) -> u8 {
    let mut written = match Written::load(&world.record) {
        Ok(written) => written,
        Err(why) => {
            terminal.say(why);
            return 1;
        }
    };
    if written.files.is_empty() && written.mcp.is_empty() {
        terminal.say("sysman has written nothing; there is nothing to remove.");
        return 0;
    }
    let mut delete = Vec::new();
    for path in written.files.keys() {
        if Step::Delete(path.clone()).still_fits(world, &written) {
            delete.push(path.clone());
        } else {
            terminal.say(format!("{}: changed by you, left where it is.", world.short(path)));
        }
    }
    let mut commands = Vec::new();
    let mut by_hand = Vec::new();
    for name in &written.mcp {
        let Some(client) = clients::CLIENTS.iter().find(|c| c.name == name) else {
            continue;
        };
        let agent = world
            .agents
            .iter()
            .find(|a| a.name == client.found_as && own_program(a, client));
        match (client.mcp_remove, agent) {
            (Ok(words), Some(agent)) => commands.push((client.name, agent, words)),
            (Ok(words), None) => terminal.say(format!(
                "{name} was not found. To take the MCP server out: {} {words}",
                client.program
            )),
            (Err(how), _) => by_hand.push(format!("{name} has no command to take the MCP server out: {how}.")),
        }
    }
    for path in &delete {
        say_step(world, &Step::Delete(path.clone()), terminal);
    }
    for (_, agent, words) in &commands {
        terminal.say(format!("  run    {}", command_line(world, agent, words)));
    }
    if terminal.answers.is_none() {
        terminal.say("Nothing was removed: there is no terminal to ask on.");
        return 1;
    }
    if (!delete.is_empty() || !commands.is_empty()) && !terminal.yes("Do this?") {
        terminal.say("Nothing was removed.");
        return 1;
    }
    let mut failed = false;
    for path in delete {
        if !Step::Delete(path.clone()).still_fits(world, &written) {
            say_changed(world, &path, terminal);
            continue;
        }
        if let Err(e) = files::delete(&path, &mut written) {
            failed = true;
            terminal.say(format!("{}: {e}", world.short(&path)));
        }
    }
    for (name, agent, words) in commands {
        match run_agent(world, agent, words) {
            Ok(()) => {
                written.mcp.remove(name);
                if let Err(e) = written.save(&world.record) {
                    failed = true;
                    terminal.say(format!("{}: {e}", world.short(&world.record)));
                }
            }
            Err(why) => {
                failed = true;
                terminal.say(format!("{name} did not remove it: {why}"));
            }
        }
    }
    // what is left to a person is said once, not remembered
    written
        .mcp
        .retain(|name| clients::CLIENTS.iter().any(|c| c.name == name && c.mcp_remove.is_ok()));
    files::sweep(&mut written);
    if let Err(e) = written.save(&world.record) {
        terminal.say(e.to_string());
        return 1;
    }
    terminal.say("Done.");
    for root in [Folder::Shared, Folder::Claude].map(|f| world.skill_folder(f)) {
        for path in files::kept(&root) {
            terminal.say(format!(
                "{}: your own page from before, left where it is.",
                world.short(&path)
            ));
        }
    }
    for line in by_hand {
        terminal.say(line);
    }
    u8::from(failed)
}

fn act(world: &World, asked: &Asked, terminal: &mut Terminal) -> u8 {
    match asked.verb {
        Verb::Status => status(world, terminal),
        Verb::Setup => setup(world, asked, terminal),
        Verb::Remove => remove(world, terminal),
    }
}

/// `help` is the program's list of commands; `mcp` whether it has that command.
pub fn run(asked: &Asked, here: &crate::here::Here, help: &str, mcp: bool) -> u8 {
    let world = gather::world(here, help, mcp);
    let stdin = std::io::stdin();
    let mut answers = stdin.is_terminal().then(|| stdin.lock());
    let mut out = std::io::stdout();
    let mut terminal = Terminal {
        answers: answers.as_mut().map(|a| a as &mut dyn BufRead),
        out: &mut out,
    };
    act(&world, asked, &mut terminal)
}
