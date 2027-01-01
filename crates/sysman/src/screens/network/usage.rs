use std::cell::RefCell;
use std::cmp::Reverse;
use std::collections::HashMap;
use std::net::IpAddr;
use std::path::Path;
use std::sync::Arc;

use gpui::{
    AnyElement, App, Context, Div, Hsla, InteractiveElement, IntoElement, ParentElement, SharedString, Stateful,
    StatefulInteractiveElement, Styled, Task, Window, div, prelude::FluentBuilder, px,
};
use gpui_base::TestSupportExt as _;
use gpui_component::tooltip::Tooltip;
use gpui_component::{Icon, Sizable};
use gpui_kit_assets::IconName;
use schema::Sample;
use schema::connections::Proto;
use schema::processes::Process;

use super::Network;
use crate::charts::format::{Unit, bytes, plural, thousands};
use crate::data::asn::Owners;
use crate::data::conn_history::{self, Flow, Owner, Problem, Stop, Told, program_name};
use crate::data::connections::{self, network};
use crate::data::desktop::{IconIndex, Program as Look, Who};
use crate::data::helper;
use crate::data::logs::user_name;
use crate::screens::connections::records::{self, Recording, recording, when};
use crate::screens::processes::Icons;
use crate::ui::context::{self, Talked};
use crate::ui::settings;
use crate::ui::shell::navigate;
use crate::ui::theme::sizes::{BODY, line};
use crate::ui::theme::{rem_px, theme};
use crate::ui::views::View;
use crate::ui::widgets::app_icon::{app_icon, who_icon};
use crate::ui::widgets::hint::{helper_hint, hint};
use crate::ui::widgets::layout;
use crate::ui::widgets::legend::square;
use crate::ui::widgets::meter::meter;
use crate::ui::widgets::panel::{caption_label, section, section_with};
use crate::ui::widgets::range::Period;
use crate::ui::widgets::ring::{ring, stop};
use crate::ui::widgets::sidebar_list::more;
use crate::ui::widgets::state::reading;
use crate::ui::widgets::text::{caption, caption_said};

const SHOWN: usize = 8;
/// How many programs that move something now and are not on record yet take the last of those places.
const LATE: usize = 3;
const ICON: f32 = 16.;
/// The least room, at the default text size, for both panels side by side, and for a bar beside its name.
const BESIDE: f32 = 860.;
const WIDE: f32 = 620.;
const AMOUNT: f32 = 5.25 * BODY;
const RATE: f32 = 7. * BODY;
const EVERY_S: i64 = 60;
const USED: &str = "What used the network";
const TALKED: &str = "Who it talked to";
const LIVE: &str = "How fast each program moves data right now needs the privileged helper.";
const UDP: &str = "Totals are of TCP. The kernel counts no bytes for UDP, which calls, games and some web pages use.";

#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct Moved {
    rx: u64,
    tx: u64,
    count: u64,
    udp: bool,
}

impl Moved {
    fn of(f: &Flow) -> Self {
        let udp = f.proto == Proto::Udp;
        let (rx, tx) = if udp { (0, 0) } else { (f.rx, f.tx) };
        let count = f.count;
        Self { rx, tx, count, udp }
    }

    fn add(&mut self, other: Self) {
        self.rx += other.rx;
        self.tx += other.tx;
        self.count += other.count;
        self.udp |= other.udp;
    }

    /// Received and sent; `None` where all there was is UDP, whose bytes nobody counted.
    fn bytes(&self) -> Option<(u64, u64)> {
        (self.rx + self.tx > 0 || !self.udp).then_some((self.rx, self.tx))
    }

    fn most(&self) -> Reverse<(Option<u64>, u64)> {
        Reverse((self.bytes().map(|(rx, tx)| rx + tx), self.count))
    }
}

#[derive(Debug, Clone, PartialEq)]
struct Program {
    app: u64,
    name: SharedString,
    comm: Option<String>,
    unit: Option<String>,
    user: Option<String>,
    moved: Moved,
}

impl Program {
    fn icon(&self, icons: &IconIndex) -> AnyElement {
        let program = self.comm.as_deref().map(|comm| Who::Program(Look::new(comm, "")));
        who_icon(program.or(self.unit.as_deref().map(Who::Unit)), icons, ICON)
    }
}

#[derive(Debug, Clone, PartialEq)]
struct Peer {
    who: Talked,
    addresses: usize,
    /// The program that moved most with it, as a place in `Answer::programs`.
    mostly: usize,
    moved: Moved,
}

impl Peer {
    fn name(&self) -> SharedString {
        match &self.who {
            Talked::Owner(name) => name.clone().into(),
            Talked::Address(address) => address.to_string().into(),
            _ => "Further addresses".into(),
        }
    }

    fn note(&self) -> Option<String> {
        match self.who {
            Talked::Owner(_) if self.addresses > 1 => Some(plural(self.addresses, "address", "addresses")),
            Talked::Address(address) => {
                let network = network(address);
                (network != connections::Network::Internet).then(|| network.label().to_owned())
            }
            _ => None,
        }
    }
}

#[derive(Default)]
struct Tally(HashMap<Option<IpAddr>, HashMap<u64, (Moved, i64)>>);

impl Tally {
    fn add(&mut self, f: &Flow) {
        let of = self.0.entry(f.remote).or_default().entry(f.app).or_default();
        of.0.add(Moved::of(f));
        of.1 = f.owners.last().copied().unwrap_or(of.1);
    }

    fn sum(self, records: &HashMap<i64, Owner>, table: Option<&Owners>) -> (Vec<Program>, Vec<Peer>) {
        let mut apps: HashMap<u64, (Moved, i64)> = HashMap::new();
        for (app, (moved, owner)) in self.0.values().flatten() {
            let sum = apps.entry(*app).or_insert((Moved::default(), *owner));
            sum.0.add(*moved);
        }
        let mut programs: Vec<Program> = apps
            .into_iter()
            .map(|(app, (moved, owner))| {
                let owner = records.get(&owner).cloned().unwrap_or_default();
                Program {
                    app,
                    name: program_name(owner.comm.as_deref(), owner.unit.as_deref()).0.into(),
                    user: owner.uid.and_then(user_name),
                    comm: owner.comm,
                    unit: owner.unit,
                    moved,
                }
            })
            .collect();
        programs.sort_by(|a, b| (a.moved.most(), &a.name, a.app).cmp(&(b.moved.most(), &b.name, b.app)));

        let mut peers: HashMap<Talked, (usize, HashMap<u64, Moved>)> = HashMap::new();
        for (address, apps) in self.0 {
            let who = address.map_or(Talked::Anyone, |address| {
                let far = network(address) == connections::Network::Internet;
                let owner = table.filter(|_| far).and_then(|t| t.owner(address));
                owner.map_or(Talked::Address(address), |o| Talked::Owner(o.name.to_owned()))
            });
            let peer = peers.entry(who).or_default();
            peer.0 += 1;
            for (app, (moved, _)) in apps {
                peer.1.entry(app).or_default().add(moved);
            }
        }
        let mut peers: Vec<Peer> = peers
            .into_iter()
            .map(|(who, (addresses, apps))| {
                let mut moved = Moved::default();
                apps.values().for_each(|m| moved.add(*m));
                let mostly = programs
                    .iter()
                    .enumerate()
                    .filter_map(|(i, p)| Some((i, apps.get(&p.app)?)))
                    .min_by_key(|(i, m)| (m.most(), *i));
                Peer {
                    who,
                    addresses,
                    mostly: mostly.map_or(0, |(i, _)| i),
                    moved,
                }
            })
            .collect();
        peers.sort_by_cached_key(|p| (p.moved.most(), p.name()));
        (programs, peers)
    }
}

struct Answer {
    period: Period,
    from: i64,
    oldest: Option<i64>,
    addresses: usize,
    recording: Recording,
    sum: Moved,
    programs: Vec<Program>,
    peers: Vec<Peer>,
}

fn read(path: &Path, period: Period, now: f64, table: Option<&Owners>, told: &Told) -> Result<Answer, Problem> {
    let (bar_s, range) = conn_history::bars(period.bounds(now), records::offset());
    let tally = RefCell::new(Tally::default());
    // summed here, as the list that comes back leaves out what is beyond its limit
    let keep = |f: &Flow, _: &HashMap<i64, Owner>| {
        tally.borrow_mut().add(f);
        false
    };
    let past = conn_history::read(path, range, bar_s, range, keep, told)?;
    let (programs, peers) = tally.into_inner().sum(&past.owners, table);
    let mut sum = Moved::default();
    programs.iter().for_each(|p| sum.add(p.moved));
    Ok(Answer {
        period,
        from: range.0,
        oldest: past.oldest,
        addresses: past.sums.remotes,
        recording: recording(),
        sum,
        programs,
        peers,
    })
}

#[derive(Default)]
pub(super) struct Usage {
    /// `None` until it was looked for.
    table: Option<Option<Arc<Owners>>>,
    attempt: Option<(Period, f64)>,
    asked: Option<(Stop, Task<()>)>,
    answer: Option<(Period, Result<Answer, Problem>)>,
    table_task: Option<Task<()>>,
}

/// What one program moves in this second, all its processes together.
#[derive(Debug, Clone, Copy)]
struct Moving<'a> {
    process: &'a Process,
    rx: u64,
    tx: u64,
}

fn moving(rows: &[Process]) -> Vec<Moving<'_>> {
    let mut found: Vec<Moving> = Vec::new();
    for process in helper::top_traffic(rows, rows.len()) {
        let (rx, tx) = (process.net_rx_bps.unwrap_or(0), process.net_tx_bps.unwrap_or(0));
        let same = |m: &&mut Moving| (&m.process.comm, &m.process.user) == (&process.comm, &process.user);
        match found.iter_mut().find(same) {
            Some(m) => (m.rx, m.tx) = (m.rx + rx, m.tx + tx),
            None => found.push(Moving { process, rx, tx }),
        }
    }
    found.sort_by_key(|m| Reverse(m.rx + m.tx));
    found
}

#[derive(Debug, Clone, Copy)]
struct Shape {
    recorded: bool,
    helps: bool,
    wide: bool,
}

#[derive(Debug, Clone, Copy)]
struct Line<'a> {
    program: Option<&'a Program>,
    now: Option<Moving<'a>>,
}

/// The programs on record in their order, then those that move something and are not on record yet.
fn lines<'a>(programs: &'a [Program], mut moving: Vec<Moving<'a>>) -> Vec<Line<'a>> {
    let mut lines: Vec<Line> = Vec::new();
    for p in programs {
        let same = |m: &Moving| {
            let user = p.user.is_none() || m.process.user.is_none() || p.user == m.process.user;
            p.comm.as_ref() == Some(&m.process.comm) && user
        };
        let now = moving.iter().position(same).map(|i| moving.remove(i));
        lines.push(Line { program: Some(p), now });
    }
    moving.truncate(if programs.is_empty() { SHOWN } else { LATE });
    lines.truncate(SHOWN - moving.len());
    lines.extend(moving.into_iter().map(|m| Line {
        program: None,
        now: Some(m),
    }));
    lines
}

impl Network {
    /// Read once, and again when another table is chosen in Settings.
    pub(super) fn load_network_owners(&mut self, cx: &mut Context<Self>) {
        let task = cx.background_executor().spawn(async { Owners::found() });
        self.usage.table_task = Some(cx.spawn(async move |this, cx| {
            let table = task.await;
            this.update(cx, |this, cx| {
                this.usage.table = Some(table);
                this.usage.attempt = None;
                this.refresh_usage(cx);
            })
            .ok();
        }));
    }

    pub(super) fn refresh_usage(&mut self, cx: &mut Context<Self>) {
        let Some(table) = self.usage.table.clone() else { return };
        let (period, now) = (self.period, self.now(cx));
        let every = (period.span_s() / 300).max(EVERY_S) as f64;
        if let Some((_, at)) = self.usage.attempt.filter(|(of, _)| *of == period)
            && (self.usage.asked.is_some() || !period.due_unaided(at, now, every))
        {
            return;
        }
        self.usage.attempt = Some((period, now));
        let stop = Stop::default();
        let (told, path) = (stop.told(), records::path());
        let task = cx.spawn(async move |this, cx| {
            let got = cx
                .background_executor()
                .spawn(async move { read(&path, period, now, table.as_deref(), &told) })
                .await;
            this.update(cx, |this, cx| {
                this.usage.asked = None;
                this.usage.answer = Some((period, got));
                cx.notify();
            })
            .ok();
        });
        self.usage.asked = Some((stop, task));
    }

    pub(super) fn usage_panels(&self, sample: Option<&Sample>, window: &Window, cx: &App) -> Div {
        let t = theme(cx);
        let room = layout::page_room(window, cx);
        let rems = |width: f32| rem_px(width).to_pixels(window.rem_size());
        let beside = room >= rems(BESIDE);
        let inner = |panels: f32| (room - t.gap * (panels - 1.)) / panels - t.panel_padding * 2.;
        let wide = |panels: f32| inner(panels) >= rems(WIDE);
        let pair = |left: Div, right: Div| {
            div()
                .flex()
                .gap(t.gap)
                .map(|d| if beside { d.flex_row() } else { d.flex_col() })
                .children([left, right].map(|p| if beside { p.flex_1().min_w_0() } else { p }))
        };
        let wide = wide(if beside { 2. } else { 1. });

        let live = self.period.live();
        let missing = live && helper::missing(self.live.read(cx));
        let helps = live && helper::running(sample);
        let shape = |recorded| Shape { recorded, helps, wide };
        let rows = self.feed.read(cx).table().map_or(&[][..], |t| t.rows.as_slice());
        let moving = if helps { moving(rows) } else { Vec::new() };
        let hint = || missing.then(|| helper_hint("per-app-enable", LIVE, cx));
        let used = || section(IconName::AppWindow, USED, cx);
        let talked = || section(IconName::Waypoints, TALKED, cx);

        let answer = match self.usage.answer.as_ref().filter(|(of, _)| *of == self.period) {
            None => {
                let wait = || holder(wide).child(reading("Reading past connections…", cx));
                return pair(used().child(wait()).children(hint()), talked().child(wait()));
            }
            Some((_, answer)) => answer,
        };
        let nothing = match answer {
            Ok(a) if !a.programs.is_empty() => {
                let used = self.used(a, moving, shape(true), cx).children(hint());
                return pair(used, self.talked(a, wide, cx));
            }
            Ok(a) => match a.oldest {
                None => records::empty(a.recording, cx),
                Some(oldest) => records::none_then(format!("No connections {}", a.period.within()), oldest, cx),
            },
            Err(problem) => records::problem(problem, cx),
        };
        if !helps {
            let nothing = div().flex().py(rem_px(16.)).child(nothing);
            return div().child(used().child(nothing).children(hint()));
        }
        let idle = moving.is_empty();
        let shape = shape(false);
        let now = list(cx)
            .child(program_head(shape, cx))
            .when(idle, |d| {
                d.child(caption_said("No program is sending or receiving", cx))
            })
            .children(self.program_rows(&lines(&[], moving), 0, shape, cx));
        pair(
            used().child(holder(wide).child(now)),
            talked().child(holder(wide).child(nothing)),
        )
    }

    fn used(&self, a: &Answer, moving: Vec<Moving>, shape: Shape, cx: &App) -> Div {
        let lines = lines(&a.programs, moving);
        let left = a.programs.len() - lines.iter().filter(|l| l.program.is_some()).count();
        let over = upper(&a.period.within());
        let sum = format!("{over} · {} received · {} sent", size(a.sum.rx), size(a.sum.tx));
        let since = a.oldest.filter(|t| *t > a.from).map(|t| {
            let text = format!("On record since {}, which is not all of this time.", when(t));
            caption_said(text, cx)
        });
        let off = (!a.recording.on).then(|| {
            let open = settings::open_connections;
            hint("usage-stopped", IconName::Info, records::STOPPED, "Settings…", open, cx)
        });
        let list =
            list(cx)
                .child(program_head(shape, cx))
                .children(self.program_rows(&lines, a.sum.rx + a.sum.tx, shape, cx));
        section_with(IconName::AppWindow, USED, sum, cx)
            .child(
                holder(shape.wide)
                    .child(list)
                    .children(rest("usage-more-programs", left, a.period, cx)),
            )
            .child(caption_said(UDP, cx))
            .children(since)
            .children(off)
    }

    fn program_rows(
        &self,
        lines: &[Line],
        whole: u64,
        Shape { recorded, helps, wide }: Shape,
        cx: &App,
    ) -> Vec<AnyElement> {
        let t = theme(cx);
        let icons = Icons::index(cx);
        let arrow = |arrow: IconName, colour: Hsla, bps: u64| {
            end(RATE, cx)
                .gap(px(4.))
                .child(Icon::new(arrow).xsmall().text_color(t.ink(colour)))
                .child(rate(bps))
        };
        let row = |(i, l): (usize, &Line)| {
            let name: SharedString = match (l.program, l.now) {
                (Some(p), _) => p.name.clone(),
                (None, now) => now.map(|m| m.process.comm.clone()).unwrap_or_default().into(),
            };
            let alike = |other: &Line| other.program.is_some_and(|o| o.name == name);
            let twice = l.program.is_some() && lines.iter().filter(|l| alike(l)).count() > 1;
            let note = l.program.filter(|_| twice).and_then(|p| p.user.clone());
            let moved = l.program.map(|p| p.moved);
            let said = [
                Some(name.to_string()),
                moved.map(|m| told(m, whole)),
                (recorded && moved.is_none()).then(|| "not on record yet".to_owned()),
                l.now.map(|m| format!("now {} down and {} up", rate(m.rx), rate(m.tx))),
            ];
            let said = said.into_iter().flatten().collect::<Vec<_>>().join(", ");
            let (tab, view, link) = match (l.program, l.now) {
                (Some(p), _) => {
                    let (name, app) = (p.name.to_string(), p.app);
                    context::talked(Talked::Program { name, app }, self.period)
                }
                (None, Some(m)) => {
                    let p = m.process;
                    let (tab, link) = context::app_connections(&p.comm, (p.pid, p.start_time));
                    (tab, View::Connections, link)
                }
                (None, None) => context::talked(Talked::Anyone, self.period),
            };
            let icon = match (l.program, l.now) {
                (_, Some(m)) => app_icon(m.process.into(), &icons, ICON),
                (Some(p), None) => p.icon(&icons),
                (None, None) => who_icon(None, &icons, ICON),
            };
            line_row(("usage-program", i), said, wide, cx)
                .on_click(move |_, _, cx| navigate(tab, view, link.clone(), cx))
                .child(icon)
                .child(named(
                    name,
                    note,
                    13. * BODY,
                    moved.filter(|_| recorded),
                    whole,
                    wide,
                    cx,
                ))
                .when(recorded, |d| {
                    let bytes = moved.and_then(|m| m.bytes());
                    d.child(amount(bytes.map(|b| b.0), cx))
                        .child(amount(bytes.map(|b| b.1), cx))
                })
                .when(helps, |d| match l.now {
                    Some(m) if wide => {
                        d.child(arrow(IconName::ArrowDown, t.green, m.rx))
                            .child(arrow(IconName::ArrowUp, t.red, m.tx))
                    }
                    now => d
                        .child(end(RATE, cx).children(now.map(|m| rate(m.rx + m.tx))))
                        .when(wide, |d| d.child(end(RATE, cx))),
                })
                .test_support()
                .into_any_element()
        };
        lines.iter().enumerate().map(row).collect()
    }

    fn talked(&self, a: &Answer, wide: bool, cx: &App) -> Div {
        let t = theme(cx);
        let icons = Icons::index(cx);
        let whole = a.sum.rx + a.sum.tx;
        let width = if wide { 11. } else { 9.75 } * BODY;
        let row = |(i, p): (usize, &Peer)| {
            let mostly = a.programs.get(p.mostly);
            let by = mostly.map_or_else(SharedString::default, |p| p.name.clone());
            let note = p.note();
            // beside a long name there is no room for the count, which the tooltip has
            let owned = matches!(p.who, Talked::Owner(_));
            let words = note.as_ref().map(|n| format!(" ({n})")).unwrap_or_default();
            let said = format!("{}{words}, {}, mostly by {by}", p.name(), told(p.moved, whole));
            let (tab, view, link) = context::talked(p.who.clone(), a.period);
            let bytes = p.moved.bytes().map(|(rx, tx)| rx + tx);
            line_row(("usage-peer", i), said, wide, cx)
                .on_click(move |_, _, cx| navigate(tab, view, link.clone(), cx))
                .child(named(
                    p.name(),
                    note.filter(|_| wide || !owned),
                    25. * BODY,
                    Some(p.moved),
                    whole,
                    wide,
                    cx,
                ))
                .child(
                    div()
                        .flex_shrink_0()
                        .w(rem_px(width))
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(rem_px(6.))
                        .text_color(t.text_secondary)
                        .children(mostly.map(|p| p.icon(&icons)))
                        .child(div().min_w_0().truncate().child(by)),
                )
                .child(amount(bytes, cx))
                .test_support()
        };
        let head = head(cx)
            .child(div().flex_1().child(caption_label("Who", cx)))
            .child(div().w(rem_px(width)).child(caption_label("Mostly by", cx)))
            .child(end(AMOUNT, cx).child(caption_label("Total", cx)));
        let left = a.peers.len().saturating_sub(SHOWN);
        let unnamed = matches!(self.usage.table, Some(None))
            && a.peers
                .iter()
                .any(|p| matches!(p.who, Talked::Address(a) if network(a) == connections::Network::Internet));
        let over = upper(&a.period.within());
        let sum = format!("{over} · {}", plural(a.addresses, "address", "addresses"));
        section_with(IconName::Waypoints, TALKED, sum, cx)
            .child(
                holder(wide)
                    .child(
                        list(cx)
                            .child(head)
                            .children(a.peers.iter().take(SHOWN).enumerate().map(row)),
                    )
                    .children(rest("usage-more-peers", left, a.period, cx)),
            )
            .children(unnamed.then(|| {
                let text = "Whose network an address is in can be told from a file on this computer.";
                let open = settings::open_connections;
                hint("usage-owners", IconName::Building2, text, "Choose…", open, cx)
            }))
    }
}

fn rate(bps: u64) -> String {
    Unit::BytesPerSec.format(bps as f64)
}

fn size(n: u64) -> String {
    bytes(n as f64)
}

fn upper(text: &str) -> String {
    let mut rest = text.chars();
    rest.next()
        .into_iter()
        .flat_map(char::to_uppercase)
        .chain(rest)
        .collect()
}

fn told(moved: Moved, whole: u64) -> String {
    let Some((rx, tx)) = moved.bytes() else {
        return "bytes not counted, as it was UDP".into();
    };
    let share = match (rx + tx) as f64 * 100. / whole.max(1) as f64 {
        s if s > 0. && s < 1. => "under 1%".to_owned(),
        s => format!("{s:.0}%"),
    };
    format!("{} received and {} sent, {share} of all", size(rx), size(tx))
}

/// A bar below its name has to stay nearer to it than to the next one.
fn height(wide: bool) -> f32 {
    line(BODY) + if wide { 15. } else { 23. }
}

fn holder(wide: bool) -> Div {
    div().flex().flex_col().min_h(rem_px((SHOWN + 1) as f32 * height(wide)))
}

fn list(cx: &App) -> Div {
    let t = theme(cx);
    div()
        .flex()
        .flex_col()
        .text_size(t.body)
        .font_features(t.numbers.clone())
}

fn cells(cx: &App) -> Div {
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(rem_px(8.))
        .text_color(theme(cx).text)
}

fn head(cx: &App) -> Div {
    cells(cx).pb(rem_px(4.))
}

fn program_head(Shape { recorded, helps, wide }: Shape, cx: &App) -> Div {
    let t = theme(cx);
    let label = |width: f32, text: &str| end(width, cx).child(caption_label(text, cx));
    let keyed = |fill: Hsla, text: &str| {
        end(AMOUNT, cx)
            .gap(rem_px(5.))
            .child(square(fill))
            .child(caption_label(text, cx))
    };
    head(cx)
        .child(div().flex_1().child(caption_label("Program", cx)))
        .when(recorded, |d| {
            d.child(keyed(t.green, "Received")).child(keyed(t.red, "Sent"))
        })
        .when(helps && wide, |d| {
            d.child(label(RATE, "Down now")).child(label(RATE, "Up now"))
        })
        .when(helps && !wide, |d| d.child(label(RATE, "Now")))
}

fn line_row(id: (&'static str, usize), said: String, wide: bool, cx: &App) -> Stateful<Div> {
    let t = theme(cx);
    let words = said.clone();
    stop(cells(cx).id(id), said, t.blue)
        .h(rem_px(height(wide)))
        .flex_shrink_0()
        .rounded(rem_px(4.))
        .cursor_pointer()
        .hover(|d| d.bg(t.card_hover))
        .tooltip(move |window, cx| Tooltip::new(words.clone()).build(window, cx))
}

fn named(
    name: SharedString,
    note: Option<String>,
    width: f32,
    moved: Option<Moved>,
    whole: u64,
    wide: bool,
    cx: &App,
) -> Div {
    let t = theme(cx);
    let words = div()
        .flex()
        .flex_row()
        .items_baseline()
        .min_w_0()
        .gap(rem_px(7.))
        .child(div().flex_shrink_0().max_w_full().truncate().child(name))
        .children(note.map(|n| caption(n, cx).min_w_0().truncate().text_color(t.text_tertiary)));
    let bar = moved
        .filter(|m| m.bytes().is_some())
        .map(|m| meter([(t.green, m.rx), (t.red, m.tx)], whole, cx));
    let both = div().flex_1().min_w_0().flex();
    if wide {
        both.flex_row()
            .items_center()
            .gap(rem_px(12.))
            .child(words.w(rem_px(width)).flex_shrink_0())
            .children(bar.map(|b| div().flex_1().child(b)))
    } else {
        both.flex_col().gap(rem_px(4.)).child(words).children(bar)
    }
}

fn end(width: f32, cx: &App) -> Div {
    div()
        .flex_shrink_0()
        .w(rem_px(width))
        .flex()
        .flex_row()
        .items_center()
        .justify_end()
        .whitespace_nowrap()
        .text_color(theme(cx).text_secondary)
}

/// A dash where nobody counted, since that is not a zero.
fn amount(n: Option<u64>, cx: &App) -> Div {
    match n {
        Some(n) => end(AMOUNT, cx).text_color(theme(cx).text).child(size(n)),
        None => end(AMOUNT, cx).text_color(theme(cx).text_tertiary).child("–"),
    }
}

fn rest(id: &'static str, left: usize, over: Period, cx: &App) -> Option<impl IntoElement + use<>> {
    let (tab, view, link) = context::talked(Talked::Anyone, over);
    let text = format!("{} more in Connections", thousands(left as i64));
    (left > 0).then(|| {
        ring(more(id, text, cx), theme(cx).blue)
            .self_start()
            .px_0()
            .rounded(rem_px(4.))
            .on_click(move |_, _, cx| navigate(tab, view, link.clone(), cx))
            .test_support()
    })
}

#[cfg(test)]
mod tests {
    use schema::connections::Direction;

    use super::*;
    use crate::data::conn_history::tests::Recorded;
    use crate::ui::widgets::range::Range;

    fn flow(app: u64, proto: Proto, remote: &str, rx: u64) -> Flow {
        Flow {
            app,
            dir: Direction::Out,
            proto,
            remote: remote.parse().ok(),
            port: 443,
            count: 1,
            failed: 0,
            rx,
            tx: 0,
            retransmits: 0,
            rtt_min_us: None,
            first: 0,
            last: 0,
            owners: vec![app as i64],
        }
    }

    fn sum(flows: &[Flow]) -> (Vec<Program>, Vec<Peer>) {
        let mut tally = Tally::default();
        flows.iter().for_each(|f| tally.add(f));
        let owner = |name: &str| Owner::new(None, None, Some((format!("/usr/bin/{name}"), name.to_owned())));
        let records = [(1, owner("fox")), (2, owner("sync")), (3, owner("call"))].into();
        tally.sum(&records, None)
    }

    fn process(comm: &str, pid: u32, rx: u64) -> Process {
        Process {
            pid,
            comm: comm.into(),
            net_rx_bps: Some(rx),
            ..Process::default()
        }
    }

    fn names<'a>(lines: &[Line<'a>]) -> Vec<&'a str> {
        let name = |l: &Line<'a>| match (l.program, l.now) {
            (Some(p), _) => &*p.name,
            (None, Some(m)) => &m.process.comm,
            (None, None) => "",
        };
        lines.iter().map(name).collect()
    }

    #[test]
    fn what_moved_most_over_the_time_is_first_whatever_moves_now() {
        let (programs, _) = sum(&[
            flow(2, Proto::Tcp, "192.0.2.1", 10),
            flow(1, Proto::Tcp, "192.0.2.1", 900),
        ]);
        let rows = [
            process("sync", 7, 5_000_000),
            process("sync", 8, 1),
            process("curl", 9, 20),
        ];
        let lines = lines(&programs, moving(&rows));
        assert_eq!(names(&lines), ["fox", "sync", "curl"]);
        assert!(lines[0].now.is_none());
        assert_eq!(lines[1].now.map(|m| m.rx), Some(5_000_001), "all its processes");
        assert!(lines[2].program.is_none(), "a download just begun is not left out");
    }

    #[test]
    fn a_program_just_begun_has_a_place_in_a_full_list() {
        let (mut programs, _) = sum(&[flow(1, Proto::Tcp, "192.0.2.1", 900)]);
        programs = vec![programs[0].clone(); 20];
        let rows = [process("curl", 9, 20)];
        let lines = lines(&programs, moving(&rows));
        assert_eq!((lines.len(), names(&lines)[SHOWN - 1]), (SHOWN, "curl"));
    }

    #[test]
    fn what_nobody_counted_is_never_a_zero() {
        let (programs, peers) = sum(&[
            flow(3, Proto::Udp, "192.0.2.9", 0),
            flow(1, Proto::Tcp, "192.0.2.1", 0),
            flow(1, Proto::Udp, "192.0.2.1", 0),
            flow(2, Proto::Tcp, "192.0.2.2", 0),
            flow(2, Proto::Udp, "192.0.2.3", 0),
            flow(2, Proto::Tcp, "192.0.2.3", 5),
        ]);
        let bytes: HashMap<_, _> = programs.iter().map(|p| (&*p.name, p.moved.bytes())).collect();
        assert_eq!(bytes, [("call", None), ("fox", None), ("sync", Some((5, 0)))].into());
        let bytes: HashMap<_, _> = peers.iter().map(|p| (p.name().to_string(), p.moved.bytes())).collect();
        assert_eq!(bytes["192.0.2.9"], None);
        assert_eq!(bytes["192.0.2.2"], Some((0, 0)), "TCP is counted, and it moved nothing");
        assert!(told(programs[2].moved, 5).contains("not counted"));
    }

    #[test]
    fn an_address_names_the_program_that_moved_most_with_it_and_the_network_near_it() {
        let (programs, peers) = sum(&[
            flow(1, Proto::Tcp, "192.168.1.40", 10),
            flow(2, Proto::Tcp, "192.168.1.40", 30),
            flow(1, Proto::Tcp, "192.0.2.1", 900),
        ]);
        let of = |p: &Peer| (p.name().to_string(), p.note(), programs[p.mostly].name.to_string());
        let near = Some("Local network".to_owned());
        assert_eq!(of(&peers[0]), ("192.0.2.1".into(), None, "fox".into()));
        assert_eq!(of(&peers[1]), ("192.168.1.40".into(), near, "sync".into()));
    }

    #[test]
    fn a_program_started_twice_is_one_line_with_the_bytes_of_both() {
        let (db, now) = (Recorded::new(), jiff::Timestamp::now().as_second());
        db.add(now - 3000, 1, "out", "192.0.2.7", 400)
            .add(now - 120, 2, "out", "192.0.2.1", 500)
            .add(now - 120, 3, "out", "192.0.2.1", 700);
        let stop = Stop::default();
        let answer = read(&db.path(), Period::Last(Range::H1), now as f64, None, &stop.told()).unwrap();
        let rows: Vec<_> = answer.programs.iter().map(|p| (&*p.name, p.moved.rx)).collect();
        assert_eq!(rows, [("fox", 900), ("sync", 700)]);
        assert_eq!((answer.addresses, answer.sum.rx), (2, 1600));
    }
}
