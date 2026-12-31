use std::fmt::Write;

use jiff::tz::TimeZone;
use serde::Serialize;
use sysman_data::boot::compare::said::{alike, failed, headline, small, unit};
use sysman_data::boot::compare::{self, Comparison, Failed, How, Reading, Which, With};
use sysman_data::boot::said;
use sysman_data::boot::{self, Boot, PhaseKind, Recorded};

use crate::changes::said as change_said;
use crate::common::{self, More, NotRead, Options, Report, named, naming, outside, rfc3339, short, unit_named, word};
use crate::here::REFUSED;

pub const HELP: &str = "sysmanctl boot [--compare] [--limit N] [--json]
How long the last start took and its phases, the slowest services on the chain that held it up,
and what failed at start. --compare: beside earlier starts, what got slower and what changed
before it. Needs systemd.
Example: sysmanctl boot --compare";

pub const LIMIT: usize = 5;
const CHANGES: usize = 10;

#[derive(Debug, Serialize)]
pub struct Phase {
    pub phase: &'static str,
    pub seconds: Option<f64>,
}

#[derive(Debug, Serialize)]
pub struct Slow {
    pub unit: String,
    pub seconds: f64,
    pub waited_for: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct Broke {
    pub unit: String,
    pub why: String,
    pub recovered: bool,
    pub said: String,
    #[serde(skip)]
    shown: String,
    /// "this" start or the "earlier" one.
    pub start: &'static str,
}

#[derive(Debug, Serialize)]
pub struct Apart {
    pub unit: String,
    pub how: &'static str,
    pub said: String,
}

#[derive(Debug, Serialize)]
pub struct Changed {
    pub what: String,
    pub at: String,
    /// It touches what differs, so it is the first to look at.
    pub near: bool,
    #[serde(skip)]
    shown: String,
}

#[derive(Debug, Serialize)]
pub struct Message {
    pub source: String,
    pub quoted: String,
    pub times: u64,
    pub start: &'static str,
}

#[derive(Debug, Serialize)]
pub struct Compared {
    pub headline: String,
    pub with: String,
    pub usual: Option<String>,
    pub units: Vec<Apart>,
    pub alike: Option<String>,
    pub failed: Vec<Broke>,
    pub devices: Vec<String>,
    #[serde(skip)]
    shown_devices: Vec<String>,
    #[serde(skip)]
    shown_headline: String,
    pub messages: Vec<Message>,
    pub changes: Vec<Changed>,
    pub not_compared: Vec<String>,
}

#[derive(Debug, Default, Serialize)]
pub struct Data {
    pub summary: String,
    pub starting: bool,
    pub total_seconds: Option<f64>,
    pub missing: Option<&'static str>,
    pub phases: Vec<Phase>,
    pub slowest_on_chain: Vec<Slow>,
    /// Null when it could not be read.
    pub failed_at_start: Option<Vec<Broke>>,
    pub comparison: Option<Compared>,
    pub see: Vec<String>,
    pub more: Vec<More>,
    pub not_read: Vec<NotRead>,
}

trait Source {
    fn read(&self) -> Result<Boot, String>;
    fn failed(&self) -> Result<Vec<Failed>, String>;
    fn trend(&self) -> Result<Vec<Recorded>, String>;
    fn this_start(&self) -> String;
    fn compare(&self, with: With) -> Result<Comparison, String>;
}

struct Live;

impl Source for Live {
    fn read(&self) -> Result<Boot, String> {
        boot::read()
    }

    fn failed(&self) -> Result<Vec<Failed>, String> {
        compare::failed_at_start()
    }

    fn trend(&self) -> Result<Vec<Recorded>, String> {
        boot::read_trend()
    }

    fn this_start(&self) -> String {
        sysman_data::logs::current_boot_id()
    }

    fn compare(&self, with: With) -> Result<Comparison, String> {
        Reading::default().job(with)()
    }
}

fn phase_name(kind: PhaseKind) -> &'static str {
    match kind {
        PhaseKind::Firmware => "firmware",
        PhaseKind::Loader => "loader",
        PhaseKind::Kernel => "kernel",
        PhaseKind::Initrd => "initrd",
        PhaseKind::Userspace => "services",
    }
}

fn which_name(which: Which) -> &'static str {
    match which {
        Which::This => "this",
        Which::Earlier => "earlier",
    }
}

fn how_name(how: How) -> &'static str {
    match how {
        How::Longer => "longer",
        How::New => "new",
        How::Missing => "missing",
        How::Shorter => "shorter",
    }
}

fn seconds(us: u64) -> f64 {
    (us as f64 / 1e5).round() / 10.
}

fn broke(f: &Failed) -> Broke {
    let whole = failed(f);
    let name = said::display_name(&f.name);
    let shown = match whole.strip_prefix(&name) {
        Some(rest) => format!("{}{}", unit_named(&name), outside(rest)),
        None => named(&whole),
    };
    Broke {
        shown,
        unit: outside(&f.name),
        why: outside(&f.why),
        recovered: f.recovered,
        said: outside(&whole),
        start: which_name(f.which),
    }
}

fn of_start(boot: &Boot, limit: usize, command: &str, data: &mut Data) {
    data.summary = said::headline(boot);
    data.starting = boot.starting;
    data.total_seconds = said::total(boot).map(seconds);
    data.missing = said::missing(boot);
    data.phases = boot
        .phases
        .iter()
        .map(|p| Phase {
            phase: phase_name(p.kind),
            seconds: p.length_us.map(seconds),
        })
        .collect();
    let mut chain: Vec<Slow> = boot
        .chain
        .iter()
        .filter(|l| !l.name.ends_with(".target"))
        .filter_map(|l| {
            let took = l.length_us.filter(|us| *us >= 100_000)?;
            Some(Slow {
                unit: outside(&l.name),
                seconds: seconds(took),
                waited_for: l.waited_for.as_deref().map(outside),
            })
        })
        .collect();
    chain.sort_by(|a, b| b.seconds.total_cmp(&a.seconds).then_with(|| a.unit.cmp(&b.unit)));
    data.more
        .extend(common::cut(&mut chain, limit, "units on the chain", command));
    if let Some(slow) = chain.iter().find(|s| s.unit.ends_with(".service")) {
        data.see.push(format!("sysmanctl services {}", word(&slow.unit)));
    }
    data.see.push("systemd-analyze critical-chain".into());
    data.slowest_on_chain = chain;
}

fn compared(source: &dyn Source, boot: &Boot, options: &Options, tz: &TimeZone, data: &mut Data) {
    let boots = source.trend().unwrap_or_else(|why| {
        data.not_read.push(NotRead::new("earlier starts", outside(&why)));
        Vec::new()
    });
    let before = compare::before(&boots, Some(boot), &source.this_start());
    let found = match source.compare(compare::with(before)) {
        Ok(found) => found,
        Err(why) => {
            data.not_read.push(NotRead::new("comparison", outside(&why)));
            return;
        }
    };
    let command = "sysmanctl boot --compare";
    let limit = options.limit.unwrap_or(LIMIT);
    let mut units: Vec<Apart> = found
        .units
        .iter()
        .map(|u| Apart {
            unit: outside(&u.name),
            how: how_name(u.how),
            said: unit(u),
        })
        .collect();
    data.more
        .extend(common::cut(&mut units, limit, "differing units", command));
    let mut messages: Vec<Message> = found
        .said
        .iter()
        .filter(|s| !s.passing)
        .map(|s| Message {
            source: outside(&s.source),
            quoted: outside(&s.text),
            times: s.times,
            start: which_name(s.which),
        })
        .collect();
    data.more
        .extend(common::cut(&mut messages, limit, "new messages", command));
    let mut changes: Vec<Changed> = found
        .changes
        .iter()
        .enumerate()
        .map(|(i, c)| Changed {
            what: outside(&sysman_data::boot::compare::said::changed(c)),
            shown: change_said(c),
            at: rfc3339(c.when.to_us, tz),
            near: i < found.near,
        })
        .collect();
    data.more.extend(common::cut(
        &mut changes,
        options.limit.unwrap_or(CHANGES),
        "changes",
        command,
    ));
    if let Some(why) = &found.changes_unread {
        data.not_read.push(NotRead::new("changes", outside(why)));
    }
    let told = outside(&headline(&found));
    let held: Vec<String> = found
        .devices
        .iter()
        .map(|d| outside(&d.name))
        .chain(found.failed.iter().map(|f| outside(&said::display_name(&f.name))))
        .chain(found.units.iter().map(|u| outside(&said::display_name(&u.name))))
        .collect();
    data.comparison = Some(Compared {
        shown_headline: naming(&told, &held),
        shown_devices: found
            .devices
            .iter()
            .map(|d| format!("{} {}", named(&d.name), outside(&d.what())))
            .collect(),
        headline: told,
        with: outside(&alike(&found)),
        usual: said::compared(&boots, boot),
        units,
        alike: small(&found),
        failed: found.failed.iter().map(broke).collect(),
        devices: found
            .devices
            .iter()
            .map(|d| outside(&format!("{} {}", d.name, d.what())))
            .collect(),
        messages,
        changes,
        not_compared: found.not_compared.iter().map(|n| outside(n)).collect(),
    });
}

fn text(data: &Data) -> String {
    let mut out = format!("{}\n", data.summary);
    if !data.phases.is_empty() {
        let phases: Vec<String> = data
            .phases
            .iter()
            .map(|p| match p.seconds {
                Some(s) => format!("{} {s:.1} s", p.phase),
                None => format!("{} not finished", p.phase),
            })
            .collect();
        let _ = writeln!(out, "Phases: {}.", phases.join(", "));
    }
    if let Some(missing) = data.missing {
        let _ = writeln!(out, "{missing}");
    }
    if !data.slowest_on_chain.is_empty() {
        out.push_str("Slowest on the chain that held the start up:\n");
        for s in &data.slowest_on_chain {
            let after = s
                .waited_for
                .as_ref()
                .map(|w| format!(", after {}", unit_named(w)))
                .unwrap_or_default();
            let _ = writeln!(out, "  {:.1} s  {}{after}", s.seconds, unit_named(&s.unit));
        }
    }
    match &data.failed_at_start {
        Some(failed) if failed.is_empty() => out.push_str("Nothing failed at this start.\n"),
        Some(list) => {
            out.push_str("Failed at this start:\n");
            for f in list {
                let _ = writeln!(out, "  {}", f.shown);
            }
        }
        None => {}
    }
    if let Some(c) = &data.comparison {
        let _ = writeln!(out, "Compared: {}", c.shown_headline);
        let _ = writeln!(out, "{}", c.with);
        if let Some(usual) = &c.usual {
            let _ = writeln!(out, "{usual}");
        }
        for u in &c.units {
            let _ = writeln!(out, "  {}: {}", unit_named(&u.unit), u.said);
        }
        if let Some(alike) = &c.alike {
            let _ = writeln!(out, "  {alike}");
        }
        for f in &c.failed {
            let start = if f.start == "this" { "this" } else { "the earlier" };
            let _ = writeln!(out, "  failed at {start} start only: {}", f.shown);
        }
        for d in &c.shown_devices {
            let _ = writeln!(out, "  device: {d}");
        }
        for m in &c.messages {
            let _ = writeln!(
                out,
                "  new at the {} start, {}x {}: \"{}\"",
                m.start,
                m.times,
                named(&m.source),
                m.quoted.replace('"', "'")
            );
        }
        if !c.changes.is_empty() {
            out.push_str("Changed between the two, what touches the difference marked *:\n");
        }
        for change in &c.changes {
            let near = if change.near { "*" } else { " " };
            let _ = writeln!(out, "  {near} {}  {}", short(&change.at), change.shown);
        }
        for n in &c.not_compared {
            let _ = writeln!(out, "{n}");
        }
    }
    for more in &data.more {
        let _ = writeln!(out, "{}", more.line());
    }
    for see in &data.see {
        let _ = writeln!(out, "{}", common::see(see));
    }
    common::not_read_text(&mut out, &data.not_read);
    out
}

fn report(source: &dyn Source, options: &Options, now_us: u64, tz: &TimeZone) -> Report {
    let mut data = Data::default();
    let answered = match source.read() {
        Ok(boot) => {
            let command = if options.compare {
                "sysmanctl boot --compare"
            } else {
                "sysmanctl boot"
            };
            of_start(&boot, options.limit.unwrap_or(LIMIT), command, &mut data);
            match source.failed() {
                Ok(list) => data.failed_at_start = Some(list.iter().map(broke).collect()),
                Err(why) => data.not_read.push(NotRead::new("what failed at start", outside(&why))),
            }
            if options.compare {
                compared(source, &boot, options, tz, &mut data);
            }
            true
        }
        Err(why) => {
            let why = if options.here.system_bus_refused {
                REFUSED.into()
            } else {
                outside(&why)
            };
            data.summary = "How this computer started could not be read.".into();
            data.not_read.push(NotRead::new("start", why));
            false
        }
    };
    Report {
        answered,
        text: common::render(options, "boot", (now_us, tz), &data, || text(&data)),
    }
}

pub fn run(options: &Options) -> Report {
    report(&Live, options, common::now_us(), &TimeZone::system())
}

#[cfg(test)]
mod tests {
    use crate::common::tests::{HOSTILE, only_quoted};
    use sysman_data::boot::Link;
    use sysman_data::boot::compare::made_up;

    use super::*;
    use crate::common::Format;
    use crate::here::Here;
    use crate::moment::tests::understood;

    struct Fake {
        systemd: bool,
        journal: bool,
    }

    impl Source for Fake {
        fn read(&self) -> Result<Boot, String> {
            if !self.systemd {
                return Err("This system is not run by systemd.".into());
            }
            let link = |name: &str, took: u64| Link {
                name: name.into(),
                active_us: 0,
                length_us: Some(took * 1_000_000),
                waited_for: None,
            };
            let mut boot = made_up::boot(70_100);
            boot.chain = vec![
                link("graphical.target", 90),
                link("docker.service", 8),
                link("NetworkManager-wait-online.service", 60),
            ];
            Ok(boot)
        }

        fn failed(&self) -> Result<Vec<Failed>, String> {
            if !self.journal {
                return Err("the journal may not be read".into());
            }
            Ok(vec![Failed {
                name: "bluetooth.service".into(),
                which: Which::This,
                why: "exit \u{1b}[1mpassword=hunter2".into(),
                recovered: false,
                at_us: 0,
            }])
        }

        fn trend(&self) -> Result<Vec<Recorded>, String> {
            Ok(made_up::trend(70_100))
        }

        fn this_start(&self) -> String {
            "unknown".into()
        }

        fn compare(&self, with: With) -> Result<Comparison, String> {
            assert!(matches!(with, With::Usual(_)), "{with:?}");
            Ok(made_up::case("slow").unwrap())
        }
    }

    const ALL: Fake = Fake {
        systemd: true,
        journal: true,
    };

    fn shown(source: &Fake, format: Format, compare: bool) -> Report {
        let options = Options {
            format,
            compare,
            here: Here::default(),
            ..Options::default()
        };
        report(source, &options, 0, &TimeZone::UTC)
    }

    #[test]
    fn the_slowest_on_the_chain_come_first_and_what_failed_is_shown_without_secrets() {
        let text = shown(&ALL, Format::Text, false).text;
        let slow = text
            .find("60.0 s  NetworkManager-wait-online.service")
            .expect("slowest");
        assert!(slow < text.find("8.0 s  docker.service").unwrap(), "{text}");
        assert!(!text.contains("graphical.target"), "a target only groups: {text}");
        assert!(text.contains("Failed at this start:\n  bluetooth: exit"), "{text}");
        assert!(!text.contains("hunter2") && !text.contains('\u{1b}'), "{text}");
        let json: serde_json::Value = serde_json::from_str(&shown(&ALL, Format::Json, false).text).unwrap();
        assert_eq!(
            json["slowest_on_chain"][0]["unit"],
            "NetworkManager-wait-online.service"
        );
        assert_eq!(json["failed_at_start"][0]["unit"], "bluetooth.service");
        assert!(json["comparison"].is_null());
        understood(json["see"][0].as_str().unwrap());
    }

    #[test]
    fn a_comparison_says_what_got_slower_and_what_changed_before_it() {
        let text = shown(&ALL, Format::Text, true).text;
        assert!(text.contains("Compared: This start took 57.8 s longer"), "{text}");
        assert!(
            text.contains("docker.service: 1 min 6 s instead of") || text.contains("docker.service: "),
            "{text}"
        );
        assert!(text.contains("* ") && text.contains("linux"), "{text}");
        let json: serde_json::Value = serde_json::from_str(&shown(&ALL, Format::Json, true).text).unwrap();
        let headline = json["comparison"]["headline"].as_str().unwrap();
        assert!(text.contains(headline), "{text}");
    }

    #[test]
    fn what_cannot_be_read_is_said_and_without_systemd_there_is_no_answer() {
        let no_journal = shown(
            &Fake {
                systemd: true,
                journal: false,
            },
            Format::Text,
            false,
        );
        assert!(no_journal.answered);
        assert!(!no_journal.text.contains("Nothing failed"), "{}", no_journal.text);
        assert!(
            no_journal
                .text
                .contains("what failed at start: the journal may not be read")
        );
        let none = shown(
            &Fake {
                systemd: false,
                journal: true,
            },
            Format::Text,
            false,
        );
        assert!(!none.answered);
        assert!(
            none.text.contains("This system is not run by systemd."),
            "{}",
            none.text
        );
    }

    #[test]
    fn a_hostile_name_stays_inside_its_quotes() {
        let failed = Failed {
            name: HOSTILE.into(),
            which: Which::This,
            why: "exit".into(),
            recovered: false,
            at_us: 0,
        };
        let data = Data {
            slowest_on_chain: vec![Slow {
                unit: HOSTILE.into(),
                seconds: 1.,
                waited_for: Some(HOSTILE.into()),
            }],
            failed_at_start: Some(vec![broke(&failed)]),
            comparison: Some(Compared {
                headline: String::new(),
                shown_headline: naming(&format!("{HOSTILE} failed."), &[HOSTILE.into()]),
                with: String::new(),
                usual: None,
                units: vec![Apart {
                    unit: HOSTILE.into(),
                    how: "new",
                    said: "only at this start".into(),
                }],
                alike: None,
                failed: vec![broke(&failed)],
                devices: Vec::new(),
                shown_devices: vec![format!("{} was lost", named(HOSTILE))],
                messages: vec![Message {
                    source: HOSTILE.into(),
                    quoted: HOSTILE.into(),
                    times: 1,
                    start: "this",
                }],
                changes: Vec::new(),
                not_compared: Vec::new(),
            }),
            ..Data::default()
        };
        only_quoted(&text(&data));
    }
}
