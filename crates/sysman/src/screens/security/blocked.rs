use std::collections::{HashMap, HashSet};

use gpui::{App, ClipboardItem, Context, Div, ParentElement, Styled, div};
use gpui_kit_assets::IconName;

use super::Security;
use super::list::{Col, Key, Line, List, exactly, network_label, open_logs, outcome_label, tone, when};
use super::signins::plural;
use crate::charts::format::thousands;
use crate::data::checks::{Guard, Guards};
use crate::data::connections::Network;
use crate::data::security::blocked::{APPARMOR, FIREWALL, OTHERS, SELINUX, SENDERS_MOST, STRAY};
use crate::data::security::{Book, Field, Group, Outcome, Part, Short, Text};
use crate::screens::logs::toolbar::JOIN_GROUP;
use crate::ui::theme::{rem_px, theme};
use crate::ui::widgets::inspector::{action, actions, copyable, fact, facts_card, section, sections, state_line};
use crate::ui::widgets::state::{State, banner, command, state};
use crate::ui::widgets::text::{caption, key_value};

const LABEL: f32 = 76.;
const SOURCES: usize = 10;
const ALL_COLS: f32 = 700.;
const BY_TOO: f32 = 520.;

pub fn cols(room: f32) -> Vec<Col> {
    let mut cols = vec![Col::What];
    if room >= BY_TOO {
        cols.push(Col::Stopper);
    }
    cols.push(Col::Count);
    if room >= ALL_COLS {
        cols.push(Col::First);
    }
    cols.push(Col::Last);
    cols
}

fn other_side(field: Field) -> bool {
    matches!(field, Field::From | Field::To)
}

/// One line per cause: the groups of one differ only in who was on the other side.
pub fn merge(lines: Vec<Line>) -> Vec<Line> {
    let mut at: HashMap<(Outcome, Vec<(Field, Text)>), usize> = HashMap::new();
    let mut out: Vec<Line> = Vec::new();
    for mut line in lines {
        line.values.retain(|(f, _)| !other_side(*f));
        match at.get(&(line.outcome, line.values.clone())) {
            Some(&i) => {
                let into = &mut out[i];
                into.count += line.count;
                into.first_us = into.first_us.min(line.first_us);
                into.last_us = into.last_us.max(line.last_us);
                into.groups.extend(line.groups);
            }
            None => {
                line.key = Key::Group(Part::Blocked, line.values.clone());
                at.insert((line.outcome, line.values.clone()), out.len());
                out.push(line);
            }
        }
    }
    out
}

/// The other sides of a firewall line, and whether they are addresses it came from or went to.
fn sides<'a>(line: &Line, groups: &'a [Group]) -> (&'static str, HashSet<&'a str>) {
    let mut word = "from";
    let mut out = HashSet::new();
    for g in line.groups.iter().map(|&g| &groups[g]) {
        if let Some(to) = g.get(Field::To) {
            word = "to";
            out.insert(&**to);
        } else if let Some(from) = g.get(Field::From) {
            out.insert(&**from);
        }
    }
    (word, out)
}

fn addresses(found: &HashSet<&str>) -> String {
    match found.contains(OTHERS) {
        true => format!("more than {} addresses", thousands(SENDERS_MOST as i64)),
        false => plural(found.len() as u64, "address", "addresses"),
    }
}

pub fn say(line: &Line, groups: &[Group]) -> String {
    let get = |f| line.get(f).map_or("", |v| v);
    let (guard, wanted) = (get(Field::Guard), get(Field::Wanted));
    let would = line.outcome == Outcome::Changed;
    if guard != FIREWALL {
        let (program, rule) = (get(Field::Program), get(Field::Rule));
        let who = match guard {
            SELINUX if program != rule && !program.is_empty() => format!("{rule} ({program})"),
            SELINUX => rule.to_owned(),
            _ => program.to_owned(),
        };
        let stopped = if would { "would have stopped" } else { "stopped" };
        return format!("{guard} {stopped} {who} from {wanted}");
    }
    let done = if line.outcome == Outcome::Refused {
        "blocked"
    } else {
        "noted"
    };
    let n = thousands(line.count as i64);
    let one = line.count == 1;
    let (word, found) = sides(line, groups);
    let what = match wanted {
        STRAY if one => "stray TCP packet".to_owned(),
        STRAY => wanted.to_owned(),
        wanted => format!("{} {wanted}", if one { "try" } else { "tries" }),
    };
    let preposition = match (word, wanted) {
        ("to", STRAY) => "to",
        ("to", _) => "at",
        (word, _) => word,
    };
    format!("The firewall {done} {n} {what} {preposition} {}", addresses(&found))
}

pub const HEAD: [&str; 12] = [
    "what",
    "stopped_by",
    "program",
    "rule",
    "operation",
    "result",
    "count",
    "addresses",
    "first",
    "last",
    "rule_file",
    "log_line",
];

pub fn row(line: &Line, groups: &[Group], stamp: impl Fn(u64) -> String) -> Vec<String> {
    let get = |f| line.get(f).map_or(String::new(), |v| v.to_string());
    let found = sides(line, groups).1;
    let mut found: Vec<&str> = found.into_iter().collect();
    found.sort_unstable();
    vec![
        say(line, groups),
        get(Field::Guard),
        get(Field::Program),
        get(Field::Rule),
        get(Field::Operation),
        outcome_label(line.outcome, Part::Blocked).to_owned(),
        line.count.to_string(),
        found.join(" "),
        stamp(line.first_us),
        stamp(line.last_us),
        get(Field::RuleFile),
        raw(line, groups),
    ]
}

/// The newest of the lines behind this one.
fn raw(line: &Line, groups: &[Group]) -> String {
    let newest = line
        .groups
        .iter()
        .map(|&g| &groups[g])
        .max_by_key(|g| g.times.last().map(|t| t.t_us));
    newest
        .and_then(|g| g.line.as_ref())
        .map_or(String::new(), |l| l.to_string())
}

fn rule_label(guard: &str) -> &'static str {
    match guard {
        APPARMOR => "Profile",
        SELINUX => "Type",
        _ => "Log prefix",
    }
}

fn where_the_rule_is(line: &Line, guards: &Guards) -> String {
    let get = |f| line.get(f).map_or("", |v| v);
    let rule = get(Field::Rule);
    match get(Field::Guard) {
        APPARMOR => match line.get(Field::RuleFile) {
            Some(file) => format!("The rule is in the profile {rule}, in {file}."),
            None => format!("The rule is in the profile {rule}. No file of that name was found."),
        },
        SELINUX => format!("The rule is in the system's SELinux policy, which lists what the type {rule} may do."),
        _ if rule.contains("UFW") => {
            "ufw logged this. Rules added on this computer are in /etc/ufw/user.rules; what no rule allows is \
             refused by default."
                .into()
        }
        _ => match guards.firewall {
            Guard::On { name: "firewalld", .. } => {
                "firewalld logged this: what the zone of that network does not list is refused. Zones changed here \
                 are in /etc/firewalld/zones."
                    .into()
            }
            _ => "The line does not say which rule it was.".into(),
        },
    }
}

fn caveat(line: &Line) -> &'static str {
    if line.outcome == Outcome::Changed {
        "Only noted: AppArmor in complain mode and SELinux in permissive mode let it through."
    } else if line.get(Field::Guard).is_some_and(|g| &**g == FIREWALL) {
        "A firewall logs only some of what it blocks, so the real number is likely higher."
    } else {
        "The kernel drops messages when there are many, so there may have been more."
    }
}

fn mac(guards: &Guards) -> bool {
    guards.apparmor || guards.selinux.is_some()
}

/// What keeps the list from being all there was.
fn gaps(guards: &Guards, firewall_listed: bool) -> Vec<String> {
    let mut out = vec![];
    match guards.firewall {
        Guard::On {
            name,
            logging: Some(false),
        } if !firewall_listed => out.push(format!(
            "Logging is off, so blocks aren't known: {name} is on and does not log what it blocks."
        )),
        Guard::On { name, logging: None } if !firewall_listed => out.push(format!(
            "Whether {name} logs what it blocks isn't known without administrator rights."
        )),
        Guard::Unknown => out.push("Whether a firewall is on isn't known without administrator rights.".into()),
        _ => {}
    }
    if guards.auditd && mac(guards) {
        out.push(
            "auditd keeps AppArmor's and SELinux's messages in /var/log/audit/audit.log, which only an \
             administrator can read, so some may be missing here."
                .into(),
        );
    }
    out
}

/// The title and the words of an empty list.
fn nothing(guards: &Guards, read: &str) -> (&'static str, String) {
    if !mac(guards) && guards.firewall == Guard::Off {
        let none = "AppArmor and SELinux are not on, and no firewall was found.";
        return ("Nothing here stops programs or connections", format!("{none} {read}"));
    }
    let mut on = vec![];
    if guards.apparmor {
        on.push("AppArmor is on.".to_owned());
    }
    match guards.selinux {
        Some(true) => on.push("SELinux is on.".into()),
        Some(false) => on.push("SELinux is on in permissive mode, so it stops nothing.".into()),
        None => {}
    }
    if let Guard::On {
        name,
        logging: Some(true),
    } = guards.firewall
    {
        on.push(format!("{name} logs what it blocks."));
    }
    let gaps = gaps(guards, false);
    let title = match (gaps.is_empty(), mac(guards), guards.firewall) {
        (
            false,
            false,
            Guard::On {
                logging: Some(false), ..
            },
        ) => "Logging is off, so blocks aren't known",
        (false, ..) => "No blocks are known in this time",
        (true, ..) => "Nothing was blocked in this time",
    };
    on.extend(gaps);
    on.push(read.to_owned());
    (title, on.join(" "))
}

impl Security {
    pub(super) fn blocked_banners(&self, book: &Book, cx: &App) -> Option<Div> {
        let looked = &book.blocked;
        let list = self.list.read(cx);
        let own = self.own_only().then(|| {
            let text = "Showing only your own entries; AppArmor, SELinux and the firewall write as the kernel, which \
                        needs the system journal. To read it, join the systemd-journal group and sign in again:";
            banner(IconName::Lock, text, cx).children(command(JOIN_GROUP, cx))
        });
        let mut notes = vec![];
        if looked.short == Some(Short::TooMany) {
            notes.push(format!(
                "There are more lines than are read at once. Nothing before {} is shown; choose a shorter range to \
                 see all of it.",
                when(looked.from_us)
            ));
        }
        if looked.left_out > 0 {
            notes.push(format!(
                "Too many different causes to list: {} are left out.",
                plural(looked.left_out, "older stop", "older stops")
            ));
        }
        let listed = list.groups.iter().filter(|g| g.part == Part::Blocked);
        let (mut any, mut firewall) = (false, false);
        for g in listed {
            any = true;
            firewall |= g.get(Field::Guard).is_some_and(|v| &**v == FIREWALL);
        }
        // an empty list says these itself
        if any {
            notes.extend(gaps(&looked.guards, firewall));
        }
        let failed = self.error.as_ref();
        notes.extend(failed.map(|e| format!("The journal could not be read again: {e}")));
        let notes = notes.into_iter().map(|text| banner(IconName::Info, text, cx));
        let shown: Vec<Div> = own.into_iter().chain(notes).collect();
        (!shown.is_empty()).then(|| div().flex().flex_col().flex_shrink_0().children(shown))
    }

    pub(super) fn blocked_empty(&self, book: &Book, cx: &App) -> Div {
        let (title, detail) = nothing(&book.blocked.guards, &self.looked_at(book, Part::Blocked));
        state(State::Nothing, title, detail, cx)
    }

    pub(super) fn blocked_line(&self, line: &Line, cx: &Context<Self>) -> Div {
        let t = theme(cx);
        let list = self.list.read(cx);
        let guards = self.book.as_ref().map(|b| b.blocked.guards.clone()).unwrap_or_default();
        let guard = line.get(Field::Guard).map_or("", |v| v).to_owned();
        let name = line
            .get(Field::Program)
            .map_or_else(|| "The firewall".to_owned(), |v| v.to_string());
        let sentence = say(line, &list.groups);
        let detail = format!("{}: {guard}", outcome_label(line.outcome, Part::Blocked));
        let shown = [
            (rule_label(&guard), Field::Rule),
            ("Operation", Field::Operation),
            ("Access", Field::Mask),
            ("Of type", Field::Object),
        ];
        let facts = shown
            .into_iter()
            .filter_map(|(label, field)| Some(fact(label, line.get(field)?.to_string(), LABEL, cx)));
        let network = line
            .groups
            .first()
            .filter(|_| line.groups.len() == 1)
            .and_then(|&g| list.groups[g].network);
        let network = network.filter(|n| *n != Network::Machine);
        let span = [("First", line.first_us), ("Last", line.last_us)];
        let raw = raw(line, &list.groups);
        let query = list.logs_query(line);
        let copied = list.copied(line);
        sections()
            .child(self.head(IconName::Hand, name, detail, cx))
            .child(state_line(
                tone(line.outcome).colour(t),
                outcome_label(line.outcome, Part::Blocked),
                plural(line.count, "time", "times"),
                when(line.last_us),
                cx,
            ))
            .child(div().child(sentence))
            .child(
                facts_card(cx)
                    .children(facts)
                    .children(network.map(|n| fact("Network", network_label(n), LABEL, cx)))
                    .children(span.map(|(label, us)| fact(label, exactly(us), LABEL, cx))),
            )
            .child(caption(where_the_rule_is(line, &guards), cx))
            .child(caption(caveat(line), cx))
            .child(copyable("security-line", "Log line", Some(raw), "", cx))
            .child(
                actions()
                    .child(
                        action("security-logs", IconName::FileText, "Show in Logs")
                            .on_click(move |_, _, cx| open_logs(query.clone(), cx)),
                    )
                    .child(
                        action("security-copy", IconName::Copy, "Copy details").on_click(move |_, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(copied.clone()));
                        }),
                    ),
            )
            .children(self.only(line, Part::Blocked, cx))
            .children((guard == FIREWALL).then(|| self.addresses(line, list, cx)))
            .child(self.times(line, cx))
    }

    fn addresses(&self, line: &Line, list: &List, cx: &Context<Self>) -> Div {
        let mut counts: HashMap<&str, u64> = HashMap::new();
        let (from, to) = (line.first_us, line.last_us);
        let mut word = "Most often from";
        for g in line.groups.iter().map(|&g| &list.groups[g]) {
            let other = g.get(Field::From).or_else(|| {
                word = "Most often to";
                g.get(Field::To)
            });
            let n = g.times.iter().filter(|t| (from..=to).contains(&t.t_us));
            *counts.entry(other.map_or("", |v| v)).or_default() += n.map(|t| u64::from(t.n)).sum::<u64>();
        }
        let mut counts: Vec<(&str, u64)> = counts.into_iter().collect();
        counts.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(b.0)));
        let colour = theme(cx).text_secondary;
        section(IconName::Globe, word, cx).child(
            div().flex().flex_col().gap(rem_px(4.)).children(
                counts
                    .iter()
                    .take(SOURCES)
                    .map(|(a, n)| key_value(a.to_string(), plural(*n, "time", "times"), colour, cx)),
            ),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn guards(apparmor: bool, firewall: Guard) -> Guards {
        Guards {
            apparmor,
            firewall,
            ..Guards::default()
        }
    }

    // "nothing was blocked" from a firewall that logs nothing would be taken as safety
    #[test]
    fn an_empty_list_never_claims_more_than_is_known() {
        let wall = |logging| Guard::On { name: "ufw", logging };
        let title = |g: &Guards| nothing(g, "").0;
        assert_eq!(
            title(&guards(false, wall(Some(false)))),
            "Logging is off, so blocks aren't known"
        );
        assert_eq!(
            title(&guards(true, wall(Some(false)))),
            "No blocks are known in this time"
        );
        assert_eq!(title(&guards(false, wall(None))), "No blocks are known in this time");
        assert_eq!(
            title(&guards(false, Guard::Unknown)),
            "No blocks are known in this time"
        );
        assert_eq!(
            title(&guards(true, wall(Some(true)))),
            "Nothing was blocked in this time"
        );
        assert_eq!(
            title(&guards(false, Guard::Off)),
            "Nothing here stops programs or connections"
        );
        let mut audited = guards(true, Guard::Off);
        audited.auditd = true;
        let (title, words) = nothing(&audited, "");
        assert_eq!(title, "No blocks are known in this time");
        assert!(words.contains("audit.log"), "{words}");
    }
}
