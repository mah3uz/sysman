use std::collections::VecDeque;

use anyhow::Result;
use gpui::{Context, Window};
use jiff::tz::TimeZone;

use super::export::{as_text, entries, time, why};
use super::model::{self, thousands};
use super::recorded::{self, Ask};
use super::{Card, Chosen, Logs, only, secs};
use crate::data::logs::names::Names;
use crate::data::logs::time::elapsed;
use crate::data::logs::{BootEnd, BootSummary, Of, Query, Read, Stop};
use crate::ui::widgets::text_sheet::{self, Head, Page};

/// Read from each end of what was asked for.
const AT_ENDS: usize = 250;
/// Issue trackers refuse a text past 65,536 characters.
const LOG_MAX: usize = 55_000;
/// One stack trace must not push out every other entry.
const MESSAGE_LINES: usize = 60;
const TITLE_MAX: usize = 100;
const BOOTS: usize = 3;
pub(super) const NOTE: &str = "Passwords and keys that are recognised are replaced by ***. A log can hold others, and names no rule \
                    knows, such as those of networks and files: read it before you share it.";

/// What a report is about, taken from the screen; the rest is read in the background.
pub(super) struct About {
    pub chosen: Chosen,
    /// The finding it is about, by what its card says.
    pub finding: Option<(String, String)>,
    /// The cards of all findings, in the order of the index's.
    pub singles: Vec<(String, String)>,
    pub filter: String,
    pub boots: Vec<BootSummary>,
    pub pid: Option<u32>,
    pub tz: TimeZone,
}

#[derive(Debug, Default, Clone, PartialEq)]
struct Report {
    title: String,
    evidence: String,
    when: String,
    boots: Vec<String>,
    computer: String,
    system: String,
    filter: String,
    findings: Vec<(String, String)>,
    recorded: Vec<String>,
    lines: Vec<String>,
    total: u64,
    /// After how many of the lines entries are missing, and how many.
    left_out: Option<(usize, u64)>,
}

impl Report {
    /// The same report with every text put through `f`.
    fn map(&self, mut f: impl FnMut(&str) -> String) -> Report {
        let mut each = |all: &[String]| all.iter().map(|s| f(s)).collect::<Vec<_>>();
        let head = [&self.title, &self.evidence, &self.computer, &self.system, &self.filter].map(String::clone);
        let [title, evidence, computer, system, filter] = each(&head).try_into().expect("as many as went in");
        let boots = each(&self.boots);
        let (titles, evidences): (Vec<_>, Vec<_>) = self.findings.iter().cloned().unzip();
        Report {
            title,
            evidence,
            computer,
            system,
            filter,
            boots,
            findings: each(&titles).into_iter().zip(each(&evidences)).collect(),
            recorded: each(&self.recorded),
            lines: each(&self.lines),
            when: self.when.clone(),
            ..*self
        }
    }

    fn markdown(&self, hidden: bool) -> String {
        let mut out = vec![format!("# {}", plain(&self.title)), String::new()];
        if !self.evidence.is_empty() {
            out.extend([plain(&self.evidence), String::new()]);
        }
        let mut fact = |name: &str, value: String| {
            if !value.is_empty() {
                out.push(format!("- **{name}:** {value}"));
            }
        };
        fact("When", self.when.clone());
        for boot in &self.boots {
            fact("Boot", boot.clone());
        }
        fact("Computer", plain(&self.computer));
        fact("System now", plain(&self.system));
        fact("Filter", code(&self.filter));
        fact("Entries", thousands(self.total));
        if hidden {
            out.push("- Names and addresses are replaced by stand-ins: user1, host1, ip1, mac1.".into());
        }
        if !self.findings.is_empty() {
            out.extend([String::new(), "## Findings".into(), String::new()]);
            let line = |(title, evidence): &(String, String)| format!("- **{}** {}", plain(title), plain(evidence));
            out.extend(self.findings.iter().map(line));
        }
        if !self.recorded.is_empty() {
            out.extend([String::new(), "## What sysman recorded".into(), String::new()]);
            out.extend(self.recorded.iter().map(|l| format!("- {}", plain(l))));
        }
        out.extend([String::new(), "## Log".into(), String::new()]);
        let (first, last) = self
            .lines
            .split_at(self.left_out.map_or(self.lines.len(), |(at, _)| at));
        fence(first, &mut out);
        if let Some((_, n)) = self.left_out {
            out.extend([String::new(), format!("*{} left out here*", entries(n)), String::new()]);
            fence(last, &mut out);
        }
        out.join("\n") + "\n"
    }
}

/// Text of a log as text: nothing in it becomes a heading, a link or a picture.
pub(super) fn plain(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '\n' => out.push(' '),
            '\\' | '`' | '*' | '_' | '[' | ']' | '<' | '>' | '#' | '~' | '|' | '!' => out.extend(['\\', c]),
            c => out.push(c),
        }
    }
    out
}

fn longest_run(text: &str) -> usize {
    text.split(|c| c != '`').map(str::len).max().unwrap_or(0)
}

fn code(text: &str) -> String {
    match longest_run(text) {
        _ if text.is_empty() => String::new(),
        0 => format!("`{text}`"),
        n => format!("{0} {text} {0}", "`".repeat(n + 1)),
    }
}

pub(super) fn fence(lines: &[String], out: &mut Vec<String>) {
    if lines.is_empty() {
        return;
    }
    let longest = lines.iter().map(|l| longest_run(l)).max().unwrap_or(0);
    let mark = "`".repeat(longest.max(2) + 1);
    out.push(format!("{mark}text"));
    out.extend(lines.iter().cloned());
    out.push(mark);
}

fn shortened(line: String) -> String {
    let n = line.lines().count();
    if n <= MESSAGE_LINES {
        return line;
    }
    let first: Vec<&str> = line.lines().take(MESSAGE_LINES).collect();
    format!("{}\n    … {} more lines", first.join("\n"), n - MESSAGE_LINES)
}

/// As many of both ends as `room` holds, with how many from the front; the first line is always kept.
fn both_ends(lines: &[String], room: usize) -> (usize, usize) {
    let (mut front, mut back, mut used) = (0, 0, 0);
    while front + back < lines.len() {
        let next = match front <= back {
            true => &lines[front],
            false => &lines[lines.len() - 1 - back],
        };
        used += next.len() + 1;
        if used > room && front > 0 {
            break;
        }
        match front <= back {
            true => front += 1,
            false => back += 1,
        }
    }
    (front, back)
}

/// The first and the last rows of what was asked for, and how many there are.
fn ends(chosen: &Chosen) -> (Vec<u32>, usize, u64) {
    let (mut first, mut last, mut n) = (vec![], VecDeque::new(), 0);
    chosen.each_id(|id| {
        n += 1;
        if first.len() < AT_ENDS {
            first.push(id);
            return;
        }
        if last.len() == AT_ENDS {
            last.pop_front();
        }
        last.push_back(id);
    });
    let front = first.len();
    first.extend(last);
    (first, front, n)
}

fn title(reads: &[Read], total: u64) -> String {
    let mut from: Vec<&str> = vec![];
    for r in reads {
        if !from.contains(&r.source.as_str()) {
            from.push(&r.source);
        }
    }
    if let [one] = reads {
        let message = super::export::message(one);
        let message = super::export::clean(message.lines().next().unwrap_or_default());
        let title = format!("{}: {message}", one.source);
        return match title.char_indices().nth(TITLE_MAX) {
            Some((at, _)) => format!("{}…", &title[..at]),
            None => title,
        };
    }
    let names = match from[..] {
        [] => String::new(),
        [a] => format!(" from {a}"),
        [a, b] => format!(" from {a} and {b}"),
        [a, b, ref more @ ..] => format!(" from {a}, {b} and {} more", more.len()),
    };
    format!("{}{names}", entries(total))
}

fn boot_line(id: &str, about: &About) -> Option<String> {
    let i = about.boots.iter().position(|b| b.id == id)?;
    let boot = &about.boots[i];
    let label = model::boot_label(i, &about.boots);
    let end = match boot.end {
        _ if boot.current => String::new(),
        BootEnd::Abrupt => format!(", ended without shutdown {}", time(boot.last_us, &about.tz)),
        _ => format!(", ended {}", time(boot.last_us, &about.tz)),
    };
    Some(format!("{label}, started {}{end}", time(boot.first_us, &about.tz)))
}

fn system() -> String {
    let read = |path: &str| std::fs::read_to_string(path).unwrap_or_default();
    let os = [read("/etc/os-release"), read("/usr/lib/os-release")];
    let name = os
        .iter()
        .flat_map(|t| t.lines())
        .find_map(|l| l.strip_prefix("PRETTY_NAME="));
    let kernel = read("/proc/sys/kernel/osrelease");
    let kernel = (!kernel.is_empty()).then(|| format!("Linux {}", kernel.trim()));
    let parts = name.map(|n| n.trim_matches('"').to_string()).into_iter().chain(kernel);
    parts.collect::<Vec<_>>().join(", ")
}

/// Every text of the report, and the names and accounts its entries carry beside them.
fn gather(about: &About) -> Result<(Report, Names)> {
    let (ids, front, total) = ends(&about.chosen);
    let mut names = Names::of_this_computer();
    let mut reads = vec![];
    let of = |ids: &[u32]| Chosen {
        scan: about.chosen.scan.clone(),
        query: Query::default(),
        hits: None,
        ids: ids.iter().flat_map(|&id| only(id..id + 1)).collect(),
    };
    of(&ids).read(true, &Stop::default(), |read| {
        reads.push(read);
        Ok(())
    })?;
    anyhow::ensure!(!reads.is_empty(), "there is no entry left to report");
    let field = |r: &Read, name: &str| match &r.of {
        Of::Entry(e) => e.get(name).map(str::to_string),
        _ => None,
    };
    let mut computers: Vec<String> = vec![];
    for r in &reads {
        for uid in ["_UID", "_AUDIT_LOGINUID", "OBJECT_UID"] {
            field(r, uid)
                .and_then(|u| u.parse().ok())
                .inspect(|&u| names.account(u));
        }
        if let Some(host) = field(r, "_HOSTNAME").filter(|h| !computers.contains(h)) {
            names.host(&host);
            computers.push(host);
        }
    }
    if computers.is_empty() {
        computers.extend(std::fs::read_to_string("/proc/sys/kernel/hostname").map(|h| h.trim().to_string()));
    }
    let lines: Vec<String> = reads.iter().map(|r| shortened(as_text(r, &about.tz))).collect();
    let (start, end) = both_ends(&lines, LOG_MAX);
    let start = start.min(front);
    let kept = [&lines[..start], &lines[lines.len() - end..]].concat();
    let missing = total - kept.len() as u64;
    let (from, to) = {
        let times = || reads.iter().map(|r| r.row.t_us);
        (times().min().unwrap_or(0), times().max().unwrap_or(0))
    };
    let mut boots: Vec<&str> = vec![];
    for r in &reads {
        if !boots.contains(&r.boot.as_str()) {
            boots.push(&r.boot);
        }
    }
    let mut boot_lines: Vec<String> = boots.iter().filter_map(|b| boot_line(b, about)).collect();
    let more = boot_lines.len().saturating_sub(BOOTS);
    boot_lines.truncate(BOOTS);
    if more > 0 {
        boot_lines.push(format!("and {more} more"));
    }
    let findings = {
        let index = about.chosen.scan.index();
        let inside = |f: &journal::findings::Finding| ids.iter().any(|&id| f.entries.contains(&(id as usize)));
        let found = index.findings().iter().zip(&about.singles);
        found.filter(|(f, _)| inside(f)).map(|(_, card)| card.clone()).collect()
    };
    let when = match to > from {
        true => format!(
            "{} to {} ({})",
            time(from, &about.tz),
            time(to, &about.tz),
            elapsed(to - from)
        ),
        false => time(from, &about.tz),
    };
    let ask = Ask::over(secs(from), secs(to), about.pid);
    let (heading, evidence) = match &about.finding {
        Some(finding) => finding.clone(),
        None => (title(&reads, total), String::new()),
    };
    let report = Report {
        title: heading,
        evidence,
        when,
        boots: boot_lines,
        computer: computers.join(", "),
        system: system(),
        filter: about.filter.clone(),
        findings: if about.finding.is_some() { vec![] } else { findings },
        recorded: recorded::read(&ask).lines(&ask, &about.tz),
        lines: kept,
        total,
        left_out: (missing > 0).then_some((start, missing)),
    };
    Ok((report, names))
}

fn hidden(report: &Report, names: &mut Names) -> Report {
    report.map(|s| {
        names.learn(s);
        String::new()
    });
    report.map(|s| names.hide(s))
}

fn page(about: &About) -> Result<Page> {
    let (report, mut names) = gather(about)?;
    let other = hidden(&report, &mut names);
    Ok(Page {
        text: report.markdown(false),
        without_names: Some(other.markdown(other != report)),
    })
}

impl Logs {
    fn report(&self, about: About, window: &mut Window, cx: &mut Context<Self>) {
        let head = Head {
            title: "Report",
            subtitle: "Markdown, for an issue or a message".into(),
            waiting: "Reading the entries…",
        };
        let name = format!(
            "report-{}.md",
            model::clock(crate::data::logs::now_us(), "%Y%m%d-%H%M%S", &self.tz)
        );
        let task = cx
            .background_executor()
            .spawn(async move { page(&about).map_err(|e| format!("The report could not be made: {}", why(&e))) });
        text_sheet::preview(head, NOTE, name, task, window, cx);
    }

    fn about(&self, chosen: Chosen) -> About {
        let said = |c: &Card| (self.card_title(c), self.evidence(c));
        About {
            chosen,
            finding: None,
            singles: self.view.singles.iter().map(said).collect(),
            filter: String::new(),
            boots: self.view.boots.to_vec(),
            pid: None,
            tz: self.tz.clone(),
        }
    }

    /// Of what copying and saving are about, too.
    pub(super) fn report_shown(&self, window: &mut Window, cx: &mut Context<Self>) {
        let about = About {
            filter: self.query.to_text(&self.tz),
            ..self.about(self.exported().0)
        };
        self.report(about, window, cx);
    }

    pub(super) fn report_row(&self, row: u32, window: &mut Window, cx: &mut Context<Self>) {
        let pid = self.inspected.as_ref().filter(|i| i.row == row).and_then(|i| i.pid);
        let about = About {
            pid,
            ..self.about(self.chosen_row(row))
        };
        self.report(about, window, cx);
    }

    /// All its entries, whatever the filter hides of them.
    pub(super) fn report_finding(&self, members: &[usize], window: &mut Window, cx: &mut Context<Self>) {
        let cards = self
            .view
            .cards
            .iter()
            .chain(&self.view.dismissed)
            .chain(&self.view.singles);
        let Some(card) = cards.into_iter().find(|c| c.members == members) else {
            return;
        };
        let mut query = Query::default();
        query.findings = Some(members.to_vec());
        let chosen = Chosen {
            query,
            hits: None,
            ..self.chosen(only(0..u32::MAX))
        };
        let about = About {
            finding: Some((self.card_title(card), self.evidence(card))),
            pid: card.pid,
            ..self.about(chosen)
        };
        self.report(about, window, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::logs::files::Files;
    use crate::data::logs::{Scan, Scope, fake};

    fn report() -> Report {
        Report {
            title: "web of oscar_b crashed".into(),
            evidence: "Process 12 of user 1000 dumped core".into(),
            when: "2026-10-15 20:00:00.000 +06:00".into(),
            computer: "tower.home.arpa".into(),
            filter: "user:oscar_b".into(),
            recorded: vec!["CPU use: 12% at 20:00".into()],
            lines: vec![
                "20:00 Info sudo: oscar_b : TTY=pts/1 ; PWD=/home/oscar_b ; USER=root ; COMMAND=ls".into(),
                "20:01 Error web: # not a heading ``` nor the end of the log, from 192.168.7.7".into(),
            ],
            total: 2,
            ..Report::default()
        }
    }

    #[test]
    fn names_are_hidden_in_every_part_of_a_report_and_not_only_in_its_lines() {
        let mut names = Names::default();
        names.host("tower.home.arpa");
        let text = hidden(&report(), &mut names).markdown(true);
        for name in ["oscar", "tower", "192.168"] {
            assert!(!text.contains(name), "{name} is left in:\n{text}");
        }
        assert!(text.contains("# web of user1 crashed"), "{text}");
        assert!(text.contains("- **Filter:** `user:user1`"));
        assert!(text.contains("are replaced by stand-ins"));
        assert!(text.contains("PWD=/home/user1 ; USER=root"));
    }

    #[test]
    fn a_log_line_cannot_break_out_of_the_log() {
        let text = report().markdown(false);
        let fences: Vec<&str> = text.lines().filter(|l| l.starts_with("````")).collect();
        assert_eq!(fences, ["````text", "````"], "longer than any run of them inside");
        assert!(text.starts_with("# web of oscar\\_b crashed\n"));
        assert!(!text.contains("stand-ins"), "said only where it is so");
    }

    #[test]
    fn a_long_log_keeps_both_its_ends_and_says_what_is_missing() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("shop.log");
        let line = |i| format!("2025-10-09 08:{:02}:{:02} INFO order {i} was sent\n", i / 60, i % 60);
        std::fs::write(&path, (0..900).map(line).collect::<String>()).unwrap();
        fake::install(vec![]);
        let files = Files::asked(&[path.to_string_lossy().into_owned()], 1);
        let scan = Scan::start(Scope::since(0).with_files(files));
        let about = About {
            chosen: Chosen {
                scan,
                query: Query::default(),
                hits: None,
                ids: only(0..u32::MAX),
            },
            finding: None,
            singles: vec![],
            filter: String::new(),
            boots: vec![],
            pid: None,
            tz: TimeZone::UTC,
        };
        let (report, _) = gather(&about).unwrap();
        assert_eq!((report.total, report.left_out), (900, Some((250, 400))));
        assert_eq!(report.title, "900 entries from shop");
        let text = report.markdown(false);
        let place = |s: &str| text.find(s).unwrap_or_else(|| panic!("no {s} in:\n{text}"));
        assert!(place("order 249 ") < place("400 entries left out here"));
        assert!(place("400 entries left out here") < place("order 650 "));
        assert!(!text.contains("order 250 ") && text.contains("order 899 "));
        assert!(!text.contains("Filter"), "nothing is said of what was not set");
    }

    #[test]
    fn a_report_fits_where_it_is_pasted() {
        let lines: Vec<String> = (0..100).map(|i| format!("{i} {}", "x".repeat(1000))).collect();
        let (front, back) = both_ends(&lines, LOG_MAX);
        let size: usize = lines[..front]
            .iter()
            .chain(&lines[100 - back..])
            .map(|l| l.len() + 1)
            .sum();
        assert!(size <= LOG_MAX && front + back > 40 && front.abs_diff(back) <= 1);
        assert_eq!(
            both_ends(&["x".repeat(LOG_MAX * 2)], LOG_MAX),
            (1, 0),
            "never an empty log"
        );
        assert!(shortened("frame\n".repeat(200)).ends_with("… 140 more lines"));
    }
}
