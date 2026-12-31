mod about;
mod agent;
mod assistants;
mod boot;
mod case;
mod changes;
mod common;
mod complete;
mod connections;
mod files;
mod here;
mod logs;
mod mcp;
mod moment;
mod now;
mod processes;
mod services;
mod why;

use std::io::Write;
use std::process::ExitCode;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread;
use std::time::Duration;

use common::{Format, NotRead, Options, Report};
use jiff::tz::TimeZone;
use serde::Serialize;
use sysman_data::agent::keep;

const LIMIT: Duration = Duration::from_secs(20);

const HELP: &str = "sysmanctl - the state of this computer. It reads only, with three exceptions:
`case` keeps its own notes, `agent` writes its own skill files and `assistants` installs what Ask
uses, the last two when you agree.

  about        what this computer is              sysmanctl about
  now          what needs attention now           sysmanctl now
  processes    what is running and what it uses   sysmanctl processes --by memory
  services     services, failed ones first        sysmanctl services --failed
  connections  who talks to whom, open ports      sysmanctl connections --listening
  files        who uses a file, what is open      sysmanctl files /mnt
  boot         how the last start went            sysmanctl boot --compare
  why          why it runs, or what is wrong      sysmanctl why slow
  changes      what changed, newest first         sysmanctl changes --since 2h
  logs         search the system log              sysmanctl logs unit:sshd since:1h
  moment       what went on at one time           sysmanctl moment 19:40
  case         problems and what helped          sysmanctl case list
  agent        teach your AI agents this computer sysmanctl agent setup
  assistants   the assistants that Ask can use  sysmanctl assistants
  mcp          the same as tools for AI agents    sysmanctl mcp --help

Options of every command that answers:
  --json       one JSON object instead of text
  --limit N    lines of each list
Exit code: 0 answered, 1 could not be answered, 2 asked wrongly.
sysmanctl <command> --help tells more. sysmanctl --version";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Command {
    About,
    Now,
    Processes,
    Services,
    Connections,
    Files,
    Boot,
    Why,
    Changes,
    Logs,
    Moment,
    Case,
    Agent,
    Assistants,
    Mcp,
}

impl Command {
    const ALL: [Self; 15] = [
        Self::About,
        Self::Now,
        Self::Processes,
        Self::Services,
        Self::Connections,
        Self::Files,
        Self::Boot,
        Self::Why,
        Self::Changes,
        Self::Logs,
        Self::Moment,
        Self::Case,
        Self::Agent,
        Self::Assistants,
        Self::Mcp,
    ];

    fn name(self) -> &'static str {
        match self {
            Self::About => "about",
            Self::Now => "now",
            Self::Processes => "processes",
            Self::Services => "services",
            Self::Connections => "connections",
            Self::Files => "files",
            Self::Boot => "boot",
            Self::Why => "why",
            Self::Changes => "changes",
            Self::Logs => "logs",
            Self::Moment => "moment",
            Self::Case => "case",
            Self::Agent => "agent",
            Self::Assistants => "assistants",
            Self::Mcp => "mcp",
        }
    }

    fn named(word: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|c| c.name() == word)
    }

    /// `None` for what must not be cut off: it writes, waits for a person, or runs as long as it is asked.
    fn limit(self) -> Option<Duration> {
        (!matches!(self, Self::Case | Self::Agent | Self::Assistants | Self::Mcp)).then_some(LIMIT)
    }

    fn takes_words(self) -> bool {
        matches!(
            self,
            Self::Processes
                | Self::Services
                | Self::Connections
                | Self::Files
                | Self::Why
                | Self::Logs
                | Self::Moment
                | Self::Agent
                | Self::Assistants
        )
    }

    fn help(self) -> &'static str {
        match self {
            Self::About => about::HELP,
            Self::Now => now::HELP,
            Self::Processes => processes::HELP,
            Self::Services => services::HELP,
            Self::Connections => connections::HELP,
            Self::Files => files::HELP,
            Self::Boot => boot::HELP,
            Self::Why => why::HELP,
            Self::Changes => changes::HELP,
            Self::Logs => logs::HELP,
            Self::Moment => moment::HELP,
            Self::Case => case::HELP,
            Self::Agent => agent::HELP,
            Self::Assistants => assistants::HELP,
            Self::Mcp => mcp::HELP,
        }
    }
}

#[derive(Debug, PartialEq)]
enum Asked {
    Run(Command, Options),
    Print(String),
}

fn parse(args: &[String]) -> Result<Asked, String> {
    let mut command = None;
    let mut options = Options::default();
    let mut help = false;
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-h" | "--help" => help = true,
            "--version" => return Ok(Asked::Print(format!("sysmanctl {}", env!("CARGO_PKG_VERSION")))),
            "--json" | "--limit" if command == Some(Command::Agent) => {
                return Err("agent has no --json or --limit.".into());
            }
            "--replace" if command == Some(Command::Agent) => options.replace = true,
            "--for" if command == Some(Command::Agent) => {
                options.only = Some(args.next().ok_or("--for needs the name of an agent.")?.clone());
            }
            "--json" => options.format = Format::Json,
            "--limit" if command == Some(Command::Assistants) => return Err("assistants has no --limit.".into()),
            "--yes" if command == Some(Command::Assistants) => options.yes = true,
            "--limit" => {
                let n = args.next().and_then(|n| n.parse().ok()).filter(|n| *n > 0);
                options.limit = Some(n.ok_or("--limit needs a number above 0.")?);
            }
            // it reads its own options
            word if command == Some(Command::Case) => options.words.push(word.to_owned()),
            "--since" if command == Some(Command::Changes) => {
                options.since = Some(
                    args.next()
                        .ok_or("--since needs a time, such as 2h or yesterday.")?
                        .clone(),
                );
            }
            "--by" if command == Some(Command::Processes) => {
                let by = args.next().and_then(|by| processes::By::named(by));
                options.by = by.ok_or("--by needs cpu, memory, disk or started.")?;
            }
            "--failed" if command == Some(Command::Services) => options.failed = true,
            "--all" if command == Some(Command::Services) => options.all = true,
            "--user" if command == Some(Command::Services) => options.user = true,
            "--listening" if command == Some(Command::Connections) => options.listening = true,
            "--compare" if command == Some(Command::Boot) => options.compare = true,
            "--deleted" if command == Some(Command::Files) => options.deleted = true,
            "--similar" if command == Some(Command::Logs) => options.similar = true,
            "--files" if command == Some(Command::Logs) => options.files = true,
            word if command.is_some_and(Command::takes_words) && !word.starts_with("--") => {
                options.words.push(word.to_owned());
            }
            word if command.is_none() && !word.starts_with('-') => {
                command = Some(
                    Command::named(word)
                        .ok_or_else(|| format!("Unknown command {word:?}; sysmanctl --help lists them."))?,
                );
            }
            other => {
                return Err(format!(
                    "Unknown option {other:?}; sysmanctl --help lists what there is."
                ));
            }
        }
    }
    if command == Some(Command::Agent) && (options.format != Format::Text || options.limit.is_some()) {
        return Err("agent has no --json or --limit.".into());
    }
    if command == Some(Command::Assistants) && options.limit.is_some() {
        return Err("assistants has no --limit.".into());
    }
    Ok(match command {
        Some(command) if help => Asked::Print(command.help().into()),
        Some(command) => Asked::Run(command, options),
        None if help || options == Options::default() => Asked::Print(HELP.into()),
        None => return Err("Name a command; sysmanctl --help lists them.".into()),
    })
}

fn has(command: &str) -> bool {
    Command::named(command).is_some()
}

fn answer(command: Command, mut options: Options) -> Result<Report, String> {
    options.here = here::look();
    match command {
        Command::About => Ok(about::run(&options)),
        Command::Now => Ok(now::run(&options)),
        Command::Processes => Ok(processes::run(&options)),
        Command::Services => Ok(services::run(&options)),
        Command::Connections => Ok(connections::run(&options)),
        Command::Files => files::run(&options),
        Command::Boot => Ok(boot::run(&options)),
        Command::Why => why::run(&options),
        Command::Changes => changes::run(&options),
        Command::Logs => logs::run(&options),
        Command::Moment => moment::run(&options),
        Command::Case => case::run(&options),
        Command::Assistants => assistants::run(&options),
        Command::Agent => unreachable!("answered before"),
        Command::Mcp => Err("mcp takes no options; sysmanctl mcp --help tells more.".into()),
    }
}

fn answer_in_time(command: Command, options: Options) -> Result<Report, String> {
    let Some(limit) = command.limit() else {
        return answer(command, options);
    };
    let work = options.clone();
    within(limit, move || answer(command, work)).unwrap_or_else(|| Ok(late(command, &options, limit)))
}

fn main() -> ExitCode {
    for (name, value) in here::missing_variables() {
        // SAFETY: nothing has started a thread yet.
        unsafe { std::env::set_var(name, value) };
    }
    let args: Vec<String> = std::env::args_os()
        .skip(1)
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    if let [first, rest @ ..] = &args[..]
        && first == "complete"
    {
        complete::run(rest);
        return ExitCode::SUCCESS;
    }
    if args.first().is_some_and(|a| a == keep::ARGUMENT) {
        keep::run();
    }
    let asked = match parse(&args) {
        Ok(asked) => asked,
        Err(why) => return bad(&why),
    };
    if let Asked::Run(Command::Agent, options) = &asked {
        return match agent::Asked::from(options) {
            Ok(asked) => ExitCode::from(agent::run(&asked, &here::look(), HELP, has("mcp"))),
            Err(why) => bad(&why),
        };
    }
    let report = match asked {
        Asked::Print(text) => Report { text, answered: true },
        Asked::Run(Command::Mcp, options) if options == Options::default() => return mcp::run(),
        Asked::Run(command, options) => match answer_in_time(command, options) {
            Ok(report) => report,
            Err(why) => return bad(&why),
        },
    };
    let mut out = std::io::stdout().lock();
    match writeln!(out, "{}", report.text).and_then(|()| out.flush()) {
        Err(e) if e.kind() != std::io::ErrorKind::BrokenPipe => ExitCode::FAILURE,
        _ if report.answered => ExitCode::SUCCESS,
        _ => ExitCode::FAILURE,
    }
}

/// `None` when the time ran out; `work` then goes on until the program ends.
fn within<T: Send + 'static>(limit: Duration, work: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    let (tx, rx) = mpsc::channel();
    let worker = thread::spawn(move || drop(tx.send(work())));
    match rx.recv_timeout(limit) {
        Ok(done) => Some(done),
        Err(RecvTimeoutError::Timeout) => None,
        Err(RecvTimeoutError::Disconnected) => {
            std::panic::resume_unwind(worker.join().expect_err("it ended without an answer"))
        }
    }
}

fn late(command: Command, options: &Options, limit: Duration) -> Report {
    #[derive(Serialize)]
    struct Late {
        complete: bool,
        not_read: Vec<NotRead>,
    }
    let name = command.name();
    let why = format!(
        "no answer within {} seconds, so nothing of it is shown",
        limit.as_secs()
    );
    let data = Late {
        complete: false,
        not_read: vec![NotRead::new(name, why)],
    };
    let at = (common::now_us(), &TimeZone::system());
    let text = || {
        let mut out = "Not all could be read in time.\n".to_owned();
        common::not_read_text(&mut out, &data.not_read);
        out
    };
    Report {
        text: common::render(options, name, at, &data, text),
        answered: false,
    }
}

fn bad(why: &str) -> ExitCode {
    let _closed = writeln!(std::io::stderr(), "{why}");
    ExitCode::from(2)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parsed(line: &str) -> Result<Asked, String> {
        parse(&line.split_whitespace().map(str::to_owned).collect::<Vec<_>>())
    }

    #[test]
    fn what_it_does_not_know_is_refused_in_one_sentence_and_not_guessed() {
        for bad in [
            "nwo",
            "now --jsno",
            "now extra",
            "now --since 2h",
            "changes --limit 0",
            "changes --since",
            "logs --jsno",
            "now --similar",
            "--json",
            "mcp now",
        ] {
            let why = parsed(bad).expect_err(bad);
            assert!(!why.contains('\n') && why.ends_with('.'), "{why}");
        }
    }

    #[test]
    fn each_command_has_its_own_help_with_an_example() {
        for name in [
            "about",
            "now",
            "processes",
            "services",
            "connections",
            "files",
            "boot",
            "why",
            "changes",
            "logs",
            "moment",
            "case",
            "assistants",
            "mcp",
        ] {
            let Ok(Asked::Print(help)) = parsed(&format!("{name} --help")) else {
                panic!("{name}");
            };
            assert!(help.contains(&format!("Example: sysmanctl {name}")), "{help}");
        }
    }

    #[test]
    fn what_never_answers_is_given_up_and_said_except_where_it_would_be_cut_while_writing() {
        let short = Duration::from_millis(20);
        assert_eq!(within(short, || thread::sleep(Duration::from_secs(60))), None);
        assert_eq!(within(LIMIT, || 5), Some(5));
        for command in Command::ALL {
            let writes = matches!(
                command,
                Command::Case | Command::Agent | Command::Assistants | Command::Mcp
            );
            assert_eq!(command.limit().is_none(), writes, "{command:?}");
        }
        let said = |format| {
            let options = Options {
                format,
                ..Options::default()
            };
            late(Command::Why, &options, LIMIT)
        };
        let text = said(Format::Text);
        assert!(
            text.text
                .starts_with("Not all could be read in time.\nNot read:\n  why: no answer within 20 seconds")
        );
        assert!(!text.answered);
        let json: serde_json::Value = serde_json::from_str(&said(Format::Json).text).unwrap();
        assert_eq!((&json["complete"], &json["command"]), (&false.into(), &"why".into()));
    }

    #[test]
    fn options_are_taken_wherever_they_stand() {
        let Ok(Asked::Run(Command::Changes, options)) = parsed("--json changes --since 3d --limit 4") else {
            panic!();
        };
        assert_eq!((options.format, options.limit), (Format::Json, Some(4)));
        assert_eq!(options.since.as_deref(), Some("3d"));
    }
}
