use std::fmt::Write;

use jiff::tz::TimeZone;
use serde::Serialize;
use sysman_data::format::bytes;
use sysman_data::units::{self, Unit, log};

use crate::common::{self, More, NotRead, Options, Report, named, outside, rfc3339, short, unit_named, word};
use crate::here::REFUSED;

pub const HELP: &str = "sysmanctl services [WORDS] [--failed|--all] [--user] [--limit N] [--json]
Services of the system and of your own sign-in. Without words: the failed ones, then the running.
WORDS: each has to be in the name or description; then stopped ones are listed too.
An exact unit name, such as sshd.service, tells more about that one. --user: only your own.
Example: sysmanctl services --failed";

pub const LIMIT: usize = 30;
const LINES: usize = 5;

#[derive(Debug, Serialize)]
pub struct Quoted {
    pub at: String,
    pub quoted: String,
}

#[derive(Debug, Serialize)]
pub struct Detail {
    pub result: Option<String>,
    /// The result in words, when the last run did not end well.
    pub why: Option<String>,
    pub restarts: Option<u32>,
    pub unit_file: Option<String>,
    pub overrides: Vec<String>,
    pub failed_needs: Vec<String>,
    pub log: Vec<Quoted>,
    pub see: String,
}

#[derive(Debug, Serialize)]
pub struct Row {
    pub name: String,
    pub scope: &'static str,
    pub state: String,
    pub sub_state: String,
    pub since: Option<String>,
    pub main_pid: Option<u32>,
    pub memory_bytes: Option<u64>,
    /// systemd's word for the unit file, such as enabled or static.
    pub boot: Option<String>,
    #[serde(skip)]
    starts: Option<String>,
    pub description: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<Detail>,
}

#[derive(Debug, Serialize)]
pub struct Data {
    pub failed: Option<usize>,
    pub running: Option<usize>,
    /// False when one of the service managers could not be asked.
    pub complete: bool,
    #[serde(skip)]
    pub nothing: Option<&'static str>,
    pub services: Vec<Row>,
    pub more: Option<More>,
    pub not_read: Vec<NotRead>,
}

/// What only the service manager and the journal can tell of one unit.
struct About {
    needs: Result<Vec<String>, String>,
    log: Result<Vec<log::Line>, String>,
}

trait Source {
    /// Every unit of one manager.
    fn list(&self, user: bool) -> Result<Vec<Unit>, String>;
    /// The unit with its properties read.
    fn read(&self, unit: &Unit) -> Result<Unit, String>;
    fn about(&self, unit: &Unit) -> About;
}

struct Live;

impl Source for Live {
    fn list(&self, user: bool) -> Result<Vec<Unit>, String> {
        units::list(&*units::connect(user)?, user)
    }

    fn read(&self, unit: &Unit) -> Result<Unit, String> {
        let manager = units::connect(unit.user)?;
        match units::read(&*manager, &unit.id()) {
            Ok((read, _)) => Ok(read),
            Err(units::ReadError::Gone) => Err("the unit is gone".into()),
            Err(units::ReadError::Failed(why)) => Err(why),
        }
    }

    fn about(&self, unit: &Unit) -> About {
        let log = log::read(&unit.id(), unit.invocation.as_deref())
            .map(|log| log.lines)
            .map_err(|e| match e {
                log::LogError::NotPermitted => "only your own journal can be read".into(),
                log::LogError::Failed(why) => why,
            });
        About {
            needs: units::about::about(&unit.id()).map(|about| about.needs),
            log,
        }
    }
}

fn scope(user: bool) -> &'static str {
    if user { "yours" } else { "system" }
}

fn row(unit: &Unit, tz: &TimeZone) -> Row {
    Row {
        name: outside(&unit.name),
        scope: scope(unit.user),
        state: unit.active.clone(),
        sub_state: unit.sub.clone(),
        since: unit.since.map(|us| rfc3339(us, tz)),
        main_pid: unit.main_pid,
        memory_bytes: unit.memory,
        boot: unit.file_state.clone(),
        starts: unit
            .file_state
            .as_deref()
            .map(|state| units::starts(state, unit.user).to_owned()),
        description: outside(&unit.description),
        detail: None,
    }
}

fn detail(unit: &Unit, about: About, failed: &[&str], tz: &TimeZone, not_read: &mut Vec<NotRead>) -> Detail {
    let needs = about.needs.unwrap_or_else(|why| {
        let mut missing = NotRead::of_name("what ", &unit.name, outside(&why), unit_named);
        missing.follow(" needs");
        not_read.push(missing);
        Vec::new()
    });
    let mut lines = about.log.unwrap_or_else(|why| {
        not_read.push(NotRead::of_name("log of ", &unit.name, outside(&why), unit_named));
        Vec::new()
    });
    lines.drain(..lines.len().saturating_sub(LINES));
    let result = unit.result.as_deref();
    let exit = unit.exit.map(log::how);
    Detail {
        result: result.map(outside),
        why: result
            .filter(|r| *r != "success")
            .map(|r| outside(&log::why(r, exit.as_deref()))),
        restarts: unit.restarts,
        unit_file: unit.fragment.as_deref().map(outside),
        overrides: unit.drop_ins.iter().map(|p| outside(p)).collect(),
        failed_needs: needs
            .iter()
            .filter(|n| failed.contains(&n.as_str()))
            .map(|n| outside(n))
            .collect(),
        log: lines
            .iter()
            .map(|l| Quoted {
                at: rfc3339(l.t_us, tz),
                quoted: outside(&l.message),
            })
            .collect(),
        see: format!("sysmanctl logs {}", word(&format!("unit:{} boot:0", unit.name))),
    }
}

fn command(options: &Options) -> String {
    let mut out = "sysmanctl services".to_owned();
    for w in &options.words {
        let _ = write!(out, " {}", word(w));
    }
    for (set, flag) in [
        (options.failed, "--failed"),
        (options.all, "--all"),
        (options.user, "--user"),
    ] {
        if set {
            let _ = write!(out, " {flag}");
        }
    }
    out
}

fn data(source: &dyn Source, options: &Options, tz: &TimeZone) -> (Data, bool) {
    let mut not_read = Vec::new();
    let mut all = Vec::new();
    let mut answered = false;
    let managers: &[bool] = if options.user { &[true] } else { &[false, true] };
    for &user in managers {
        match source.list(user) {
            Ok(units) => {
                answered = true;
                all.extend(units);
            }
            Err(why) => {
                let refused = if user {
                    options.here.session_bus_refused
                } else {
                    options.here.system_bus_refused
                };
                let what = if user { "your own services" } else { "system services" };
                let why = if refused { REFUSED.into() } else { outside(&why) };
                not_read.push(NotRead::new(what, why));
            }
        }
    }
    all.sort_by(units::order);
    let services = || all.iter().filter(|u| u.kind == "service");
    let count = |of: fn(&Unit) -> bool| answered.then(|| services().filter(|u| of(u)).count());
    let failed = count(|u| units::rank(u) == 0);
    let running = count(|u| u.sub == "running");
    let complete = not_read.is_empty();

    let exact: Vec<&Unit> = match &options.words[..] {
        [name] => all.iter().filter(|u| u.name == *name).collect(),
        _ => Vec::new(),
    };
    let one = !exact.is_empty();
    let mut listed = if one {
        exact
    } else {
        let words: Vec<String> = options.words.iter().map(|w| w.to_lowercase()).collect();
        services()
            .filter(|u| {
                let held = format!("{}\n{}", u.name, u.description).to_lowercase();
                words.iter().all(|w| held.contains(w))
            })
            .filter(|u| match (options.failed, options.all || !words.is_empty()) {
                (true, _) => units::rank(u) == 0,
                (false, true) => true,
                (false, false) => units::rank(u) <= 2,
            })
            .collect()
    };
    let nothing =
        (answered && !options.words.is_empty() && listed.is_empty()).then_some(match (options.failed, complete) {
            (false, true) => "No service matches.",
            (true, true) => "No failed service matches.",
            (false, false) => "No service matches in what could be read.",
            (true, false) => "No failed service matches in what could be read.",
        });
    let more = common::cut(
        &mut listed,
        options.limit.unwrap_or(LIMIT),
        "services",
        &command(options),
    );
    let rows = listed
        .into_iter()
        .map(|listed| {
            let unit = source.read(listed).unwrap_or_else(|why| {
                not_read.push(NotRead::of_name("details of ", &listed.name, outside(&why), unit_named));
                listed.clone()
            });
            let mut row = row(&unit, tz);
            if one {
                let failed: Vec<&str> = all
                    .iter()
                    .filter(|u| u.user == unit.user && u.active == "failed")
                    .map(|u| u.name.as_str())
                    .collect();
                row.detail = Some(detail(&unit, source.about(&unit), &failed, tz, &mut not_read));
            }
            row
        })
        .collect();
    let data = Data {
        failed,
        running,
        complete,
        nothing,
        services: rows,
        more,
        not_read,
    };
    (data, answered)
}

fn text(data: &Data) -> String {
    let mut out = match (data.failed, data.running) {
        (Some(failed), Some(running)) => {
            let part = if data.complete { "" } else { " in what could be read" };
            format!("{failed} services failed, {running} running{part}.\n")
        }
        _ => "Services could not be read.\n".into(),
    };
    if let Some(nothing) = data.nothing {
        let _ = writeln!(out, "{nothing}");
    }
    let quoted = |text: &str| text.replace('"', "'");
    for s in &data.services {
        let _ = write!(out, "{} ({}): {}", unit_named(&s.name), s.scope, s.state);
        if !s.sub_state.is_empty() && s.sub_state != s.state {
            let _ = write!(out, " ({})", s.sub_state);
        }
        if let Some(since) = &s.since {
            let _ = write!(out, " since {}", short(since));
        }
        if let Some(pid) = s.main_pid {
            let _ = write!(out, ", main PID {pid}");
        }
        if let Some(memory) = s.memory_bytes {
            let _ = write!(out, ", memory {}", bytes(memory as f64));
        }
        if let Some(starts) = &s.starts {
            let _ = write!(out, ", starts by itself: {starts}");
        }
        let _ = writeln!(out, "\n  \"{}\"", quoted(&s.description));
        let Some(d) = &s.detail else { continue };
        match (&d.why, &d.result) {
            (Some(why), _) => {
                let _ = writeln!(out, "  last run: {why}");
            }
            (None, Some(result)) => {
                let _ = writeln!(out, "  last run: {result}");
            }
            (None, None) => {}
        }
        if let Some(n) = d.restarts {
            let _ = writeln!(out, "  restarted by systemd: {n} times");
        }
        if let Some(file) = &d.unit_file {
            let _ = writeln!(out, "  unit file: {}", named(file));
        }
        for file in &d.overrides {
            let _ = writeln!(out, "  override: {}", named(file));
        }
        for need in &d.failed_needs {
            let _ = writeln!(out, "  needs {}, which failed", unit_named(need));
        }
        for line in &d.log {
            let _ = writeln!(out, "  log {}: \"{}\"", short(&line.at), quoted(&line.quoted));
        }
        let _ = writeln!(out, "  {}", common::see(&d.see));
    }
    if let Some(more) = &data.more {
        let _ = writeln!(out, "{}", more.line());
    }
    common::not_read_text(&mut out, &data.not_read);
    out
}

fn report(source: &dyn Source, options: &Options, now_us: u64, tz: &TimeZone) -> Report {
    let (data, answered) = data(source, options, tz);
    Report {
        answered,
        text: common::render(options, "services", (now_us, tz), &data, || text(&data)),
    }
}

pub fn run(options: &Options) -> Report {
    report(&Live, options, common::now_us(), &TimeZone::system())
}

#[cfg(test)]
mod tests {
    use crate::common::tests::{HOSTILE, only_quoted};
    use sysman_data::units::Exit;

    use super::*;
    use crate::common::Format;
    use crate::here::Here;
    use crate::moment::tests::understood;

    struct Fake {
        system: Result<Vec<Unit>, String>,
        user: Result<Vec<Unit>, String>,
    }

    impl Source for Fake {
        fn list(&self, user: bool) -> Result<Vec<Unit>, String> {
            if user { self.user.clone() } else { self.system.clone() }
        }

        fn read(&self, unit: &Unit) -> Result<Unit, String> {
            Ok(unit.clone())
        }

        fn about(&self, _: &Unit) -> About {
            let line = |n: u64| log::Line {
                t_us: n * 1_000_000,
                priority: 3,
                message: format!("line {n} token=s3cretvalue123 \u{1b}[1m\"x\""),
            };
            About {
                needs: Ok(vec!["db.service".into(), "net.service".into()]),
                log: Ok((1..=8).map(line).collect()),
            }
        }
    }

    fn unit(name: &str, user: bool, active: &str, sub: &str) -> Unit {
        Unit {
            name: name.into(),
            user,
            kind: "service".into(),
            active: active.into(),
            sub: sub.into(),
            description: format!("the {name}"),
            file_state: Some("enabled".into()),
            ..Unit::default()
        }
    }

    fn some() -> Fake {
        let mut web = unit("web.service", false, "failed", "failed");
        (web.result, web.exit) = (Some("exit-code".into()), Some(Exit { code: 1, status: 203 }));
        web.drop_ins = vec!["/etc/systemd/system/web.service.d/a.conf".into()];
        Fake {
            system: Ok(vec![
                unit("idle.service", false, "inactive", "dead"),
                unit("web.service", false, "active", "running"),
                unit("db.service", false, "failed", "failed"),
                unit("net.service", false, "active", "running"),
            ]
            .into_iter()
            .map(|u| if u.name == "web.service" { web.clone() } else { u })
            .collect()),
            user: Ok(vec![unit("sync.service", true, "active", "running")]),
        }
    }

    fn shown(source: &Fake, format: Format, set: impl FnOnce(&mut Options)) -> String {
        let mut options = Options {
            format,
            ..Options::default()
        };
        set(&mut options);
        report(source, &options, 0, &TimeZone::UTC).text
    }

    #[test]
    fn failed_ones_come_first_stopped_ones_only_when_asked_and_whose_they_are_is_said() {
        let text = shown(&some(), Format::Text, |_| {});
        assert!(
            text.starts_with("2 services failed, 2 running.\ndb.service (system): failed"),
            "{text}"
        );
        assert!(text.contains("sync.service (yours): active (running)"), "{text}");
        assert!(text.contains("starts by itself: Yes, when you sign in"), "{text}");
        assert!(!text.contains("idle.service"), "{text}");
        let all = shown(&some(), Format::Text, |o| o.all = true);
        assert!(all.contains("idle.service"), "{all}");
        assert!(shown(&some(), Format::Text, |o| o.words = vec!["idle".into()]).contains("idle.service"));
        let failed = shown(&some(), Format::Text, |o| o.failed = true);
        assert!(!failed.contains("net.service"), "{failed}");
        let own = shown(&some(), Format::Text, |o| o.user = true);
        assert!(own.contains("sync.service") && !own.contains("db.service"), "{own}");
    }

    #[test]
    fn a_cut_list_names_a_command_that_is_understood() {
        let text = shown(&some(), Format::Text, |o| (o.limit, o.all) = (Some(1), true));
        let more = text.lines().find(|l| l.contains("Show all: ")).unwrap();
        let again = more.split_once("Show all: ").unwrap().1;
        assert_eq!(again, "sysmanctl services --all --limit 5");
        understood(again);
    }

    #[test]
    fn an_exact_name_tells_why_it_failed_and_quotes_its_last_words_without_secrets() {
        let name = |o: &mut Options| o.words = vec!["web.service".into()];
        let text = shown(&some(), Format::Text, name);
        assert!(text.contains("last run: the program could not be run"), "{text}");
        assert!(
            text.contains("override: \"/etc/systemd/system/web.service.d/a.conf\""),
            "{text}"
        );
        assert!(
            text.contains("needs db.service, which failed") && !text.contains("needs net"),
            "{text}"
        );
        assert!(
            !text.contains("line 3 ") && text.contains("line 4 ") && text.contains("line 8 "),
            "{text}"
        );
        assert!(!text.contains("s3cret") && !text.contains('\u{1b}'), "{text}");
        let see = text.lines().find_map(|l| l.trim().strip_prefix("see: ")).unwrap();
        understood(see);
        let json: serde_json::Value = serde_json::from_str(&shown(&some(), Format::Json, name)).unwrap();
        let detail = &json["services"][0]["detail"];
        assert_eq!(detail["failed_needs"], serde_json::json!(["db.service"]));
        assert_eq!(detail["see"], see);
        let quoted = detail["log"][4]["quoted"].as_str().unwrap();
        assert!(text.contains(&quoted.replace('"', "'")), "{text}");
    }

    #[test]
    fn a_service_that_is_not_there_is_said_to_be_absent_only_where_all_were_read() {
        // the counts alone would leave open whether the word was looked for at all
        let nothing = |source: &Fake| shown(source, Format::Text, |o| o.words = vec!["nosuch".into()]);
        assert_eq!(nothing(&some()), "2 services failed, 2 running.\nNo service matches.");
        let failed = shown(&some(), Format::Text, |o| {
            (o.words, o.failed) = (vec!["net".into()], true)
        });
        assert!(failed.contains("No failed service matches."), "{failed}");
        let fake = Fake {
            user: Err("no bus".into()),
            ..some()
        };
        assert!(nothing(&fake).contains("\nNo service matches in what could be read.\n"));
    }

    #[test]
    fn no_service_is_counted_where_none_could_be_read() {
        // "0 failed" is taken as good news
        let fake = Fake {
            system: Err("no bus".into()),
            user: Err("no bus".into()),
        };
        let text = shown(&fake, Format::Text, |o| o.words = vec!["web".into()]);
        assert!(text.starts_with("Services could not be read.\nNot read:\n"), "{text}");
        let json: serde_json::Value = serde_json::from_str(&shown(&fake, Format::Json, |_| {})).unwrap();
        assert!(json["failed"].is_null() && json["running"].is_null(), "{json}");
        assert_eq!(json["complete"], false);
        let half = Fake {
            user: some().user,
            ..fake
        };
        let text = shown(&half, Format::Text, |_| {});
        assert!(
            text.starts_with("0 services failed, 1 running in what could be read.\n"),
            "{text}"
        );
    }

    #[test]
    fn a_manager_that_cannot_be_asked_is_said_and_a_refused_one_as_refused() {
        let fake = Fake {
            user: Err("no bus".into()),
            ..some()
        };
        assert!(shown(&fake, Format::Text, |_| {}).contains("your own services: no bus"));
        let refused = shown(&fake, Format::Text, |o| {
            o.here = Here {
                limited: true,
                session_bus_refused: true,
                ..Here::default()
            };
        });
        assert!(
            refused.contains("your own services: not allowed from here"),
            "{refused}"
        );
    }

    #[test]
    fn a_hostile_name_stays_inside_its_quotes() {
        let mut bad = unit(HOSTILE, false, "failed", "failed");
        bad.description = HOSTILE.into();
        bad.fragment = Some(HOSTILE.into());
        bad.drop_ins = vec![HOSTILE.into()];
        let source = Fake {
            system: Ok(vec![bad]),
            user: Err("no bus".into()),
        };
        only_quoted(&shown(&source, Format::Text, |_| {}));
        only_quoted(&shown(&source, Format::Text, |o| o.words = vec![HOSTILE.into()]));
    }
}
