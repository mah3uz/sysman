mod about;
mod agent;
mod boot;
mod case;
mod changes;
mod common;
mod connections;
mod files;
mod here;
mod logs;
mod moment;
mod now;
mod processes;
mod services;
mod why;

use std::io::Write;
use std::process::ExitCode;

use common::{Format, Options, Report};

const HELP: &str = "sysmanctl - the state of this computer. It reads only, with two exceptions:
`case` keeps its own notes, and `agent` writes its own skill files when you agree.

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

Options of every command but agent:
  --json       one JSON object instead of text
  --limit N    lines of each list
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
}

impl Command {
    fn named(word: &str) -> Option<Self> {
        match word {
            "about" => Some(Self::About),
            "now" => Some(Self::Now),
            "processes" => Some(Self::Processes),
            "services" => Some(Self::Services),
            "connections" => Some(Self::Connections),
            "files" => Some(Self::Files),
            "boot" => Some(Self::Boot),
            "why" => Some(Self::Why),
            "changes" => Some(Self::Changes),
            "logs" => Some(Self::Logs),
            "moment" => Some(Self::Moment),
            "case" => Some(Self::Case),
            "agent" => Some(Self::Agent),
            _ => None,
        }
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

fn main() -> ExitCode {
    for (name, value) in here::missing_variables() {
        // SAFETY: nothing has started a thread yet.
        unsafe { std::env::set_var(name, value) };
    }
    let args: Vec<String> = std::env::args_os()
        .skip(1)
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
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
        Asked::Run(command, mut options) => {
            options.here = here::look();
            match command {
                Command::Agent => unreachable!("answered above"),
                Command::About => about::run(&options),
                Command::Now => now::run(&options),
                Command::Processes => processes::run(&options),
                Command::Services => services::run(&options),
                Command::Connections => connections::run(&options),
                Command::Files => match files::run(&options) {
                    Ok(report) => report,
                    Err(why) => return bad(&why),
                },
                Command::Boot => boot::run(&options),
                Command::Why => match why::run(&options) {
                    Ok(report) => report,
                    Err(why) => return bad(&why),
                },
                Command::Changes => match changes::run(&options) {
                    Ok(report) => report,
                    Err(why) => return bad(&why),
                },
                Command::Logs => match logs::run(&options) {
                    Ok(report) => report,
                    Err(why) => return bad(&why),
                },
                Command::Moment => match moment::run(&options) {
                    Ok(report) => report,
                    Err(why) => return bad(&why),
                },
                Command::Case => match case::run(&options) {
                    Ok(report) => report,
                    Err(why) => return bad(&why),
                },
            }
        }
    };
    let mut out = std::io::stdout().lock();
    match writeln!(out, "{}", report.text).and_then(|()| out.flush()) {
        Err(e) if e.kind() != std::io::ErrorKind::BrokenPipe => ExitCode::FAILURE,
        _ if report.answered => ExitCode::SUCCESS,
        _ => ExitCode::FAILURE,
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
        ] {
            let Ok(Asked::Print(help)) = parsed(&format!("{name} --help")) else {
                panic!("{name}");
            };
            assert!(help.contains(&format!("Example: sysmanctl {name}")), "{help}");
        }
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
