use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::{
    AnyElement, App, Context, Div, Hsla, IntoElement, ParentElement, Pixels, Rems, SharedString, Styled, Task, div,
    prelude::FluentBuilder, px,
};
use gpui_kit_assets::IconName;
use schema::Sample;

use super::{Key, Network, PREFIX, wall_clock};
use crate::charts::format::{Unit, thousands};
use crate::charts::trend::{ChartState, TrendChart, YScale, clock};
use crate::data::connections::{Client, Problem};
use crate::data::events::Event;
use crate::data::history::{Bucket, History};
use crate::data::link_drops::{self, LinkDrop};
use crate::data::live::{Conn, Live, socket_path};
use crate::data::net::{Delay, Delays, Kind, amount, gained, median, retransmits_high, sent_again};
use crate::data::router::{self, Ping, Pinger, Refusal, Reply, Route, Router, Way};
use crate::data::source::matching;
use crate::ui::shell::paused;
use crate::ui::theme::sizes::AXIS;
use crate::ui::theme::{rem_px, theme};
use crate::ui::widgets::mark::ToneColour as _;
use crate::ui::widgets::mark::{Tone, status};
use crate::ui::widgets::panel::{caption_label, expand, section};
use crate::ui::widgets::range::Period;
use crate::ui::widgets::state::{RESTART, command, needs_newer};
use crate::ui::widgets::text::{caption, footnote};

const NOW_S: f64 = 300.;
const NOW_BUCKET_S: i64 = 5;
const NOW_GAP_S: f64 = 12.;
const ASK_EVERY: Duration = Duration::from_secs(5);
/// Reading every socket of a busy server takes the collector longer, so it is asked at most a tenth of the time.
const ASK_SHARE: u32 = 10;
const PAUSED_POLL: Duration = Duration::from_millis(250);
const JOURNAL_EVERY_S: f64 = 60.;
const JOURNAL_LATE_S: f64 = 10.;
const LATEST_PINGS: usize = 10;
const GONE_PINGS: usize = 5;
const JUDGED_PINGS: usize = 60;
const ENOUGH_PINGS: usize = 20;
/// Below this one or two lost segments make a percent.
const ENOUGH_SEGMENTS: f64 = 1000.;
const CHART: Pixels = px(88.);
const GUTTER: Rems = rem_px(4.5 * AXIS);
const CELL: f32 = 216.;

struct Journal {
    period: Period,
    to: f64,
    found: link_drops::Found,
}

pub(super) struct Health {
    route: Option<Route>,
    pinger: Option<Pinger>,
    pings: VecDeque<Ping>,
    refusal: Option<Refusal>,
    delays: VecDeque<(f64, Delay)>,
    delay: Option<Result<Option<Delay>, Problem>>,
    journal: Option<Journal>,
    scanning: bool,
    drops: Vec<LinkDrop>,
    marks: Rc<[Event]>,
    share: Rc<[Bucket]>,
    errors: Rc<[Bucket]>,
    adapters: bool,
    near: Rc<RefCell<ChartState>>,
    far: Rc<RefCell<ChartState>>,
    again: Rc<RefCell<ChartState>>,
    failed: Rc<RefCell<ChartState>>,
    wire: Rc<RefCell<ChartState>>,
    _watch: Task<()>,
}

impl Health {
    pub(super) fn new(cx: &mut Context<Network>) -> Self {
        let (now, then) = (Rc::new(Cell::new(None)), Rc::new(Cell::new(None)));
        let chart = |cursor: &Rc<Cell<Option<f64>>>| ChartState::with_cursor(cursor.clone());
        Self {
            route: None,
            pinger: None,
            pings: VecDeque::new(),
            refusal: None,
            delays: VecDeque::new(),
            delay: None,
            journal: None,
            scanning: false,
            drops: Vec::new(),
            marks: Rc::default(),
            share: Rc::default(),
            errors: Rc::default(),
            adapters: false,
            near: chart(&now),
            far: chart(&now),
            again: chart(&then),
            failed: chart(&then),
            wire: chart(&then),
            _watch: watch(cx),
        }
    }

    pub(super) fn stop_ping(&mut self) {
        self.pinger = None;
    }

    pub(super) fn router(&self) -> Option<&Router> {
        match &self.route.as_ref()?.way {
            Way::Router(r) => Some(r),
            _ => None,
        }
    }

    /// What carries the traffic in place of the router's own adapter.
    pub(super) fn around(&self) -> Option<&str> {
        self.route.as_ref()?.around.as_deref()
    }

    /// The adapter of a default route that no router on the local network is at the end of.
    pub(super) fn direct(&self) -> Option<&str> {
        match &self.route.as_ref()?.way {
            Way::Direct(name) => Some(name),
            _ => None,
        }
    }

    pub(super) fn nowhere(&self) -> bool {
        self.route.as_ref().is_some_and(|r| r.way == Way::Nowhere)
    }

    fn follow(&mut self, route: Route) {
        let to = match &route.way {
            Way::Router(r) => Some(r.clone()),
            _ => None,
        };
        if self.router() != to.as_ref() {
            self.pings.clear();
        }
        if self.pinger.as_ref().map(|p| &p.router) != to.as_ref() {
            self.refusal = None;
            self.pinger = to.map(Pinger::start);
        }
        self.route = Some(route);
    }

    fn collect(&mut self) {
        for reply in self.pinger.iter().flat_map(Pinger::replies) {
            match reply {
                Ok(ping) => self.pings.push_back(ping),
                Err(why) => self.refusal = Some(why),
            }
        }
        let from = wall_clock() - NOW_S;
        while self.pings.front().is_some_and(|p| p.t < from) {
            self.pings.pop_front();
        }
        while self.delays.front().is_some_and(|(t, _)| *t < from) {
            self.delays.pop_front();
        }
    }
}

fn watch(cx: &mut Context<Network>) -> Task<()> {
    cx.spawn(async move |this, cx| {
        let (mut client, mut delays) = (Client::default(), Delays::default());
        let mut compared = false;
        loop {
            if cx.update(|cx| paused(cx)) {
                cx.background_executor().timer(PAUSED_POLL).await;
                continue;
            }
            let route = cx.background_executor().spawn(async { router::route() }).await;
            let own = this.update(cx, |this, cx| {
                if !paused(cx) {
                    this.health.follow(route);
                }
                let interfaces = this.netinfo(cx).into_iter().flat_map(|n| n.interfaces.values());
                interfaces.flat_map(|i| i.addresses.clone()).collect::<Vec<String>>()
            });
            let Ok(own) = own else {
                return;
            };
            let asked = Instant::now();
            let ask = cx.background_executor().spawn(async move {
                let table = client.table(socket_path().as_deref());
                let got = table.map(|t| delays.read(&t, own.iter().map(String::as_str)));
                (client, delays, got)
            });
            let got;
            (client, delays, got) = ask.await;
            let told = this.update(cx, |this, cx| {
                if let Ok(Some(delay)) = &got {
                    this.health.delays.push_back((wall_clock(), *delay));
                }
                // the first reading has nothing to compare with, so it cannot say that nothing moved
                if compared || got.is_err() {
                    this.health.delay = Some(got);
                }
                compared = true;
                cx.notify();
            });
            if told.is_err() {
                return;
            }
            let wait = ASK_EVERY.max(asked.elapsed() * ASK_SHARE);
            cx.background_executor().timer(wait).await;
        }
    })
}

/// The escaped names of cable and Wi-Fi adapters: a VPN counts what its peers do not take as errors.
pub(super) fn physical<'a>(known: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    let suffix = "/rx_errors";
    matching(known, PREFIX, suffix, |name| {
        matches!(Kind::of(name, false), Kind::Ethernet | Kind::Wifi)
    })
    .into_iter()
    .map(|p| p[PREFIX.len()..p.len() - suffix.len()].to_owned())
    .collect()
}

fn counted_drop(segment: &str, t: f64, times: f64) -> LinkDrop {
    LinkDrop {
        t_us: (t * 1e6) as u64,
        interface: segment.replace("~1", "/").replace("~0", "~"),
        wifi: Kind::of(segment, false) == Kind::Wifi,
        times: times.round().max(1.) as u64,
        reason: None,
    }
}

pub(super) fn stored_drops(history: &History, known: &[String], from: i64, to: i64) -> anyhow::Result<Vec<LinkDrop>> {
    let mut out = Vec::new();
    for segment in physical(known.iter().map(String::as_str)) {
        let path = format!("{PREFIX}{segment}/link_drops");
        for b in history.series(&path, from, to, u32::MAX)? {
            out.push(counted_drop(&segment, b.t as f64, b.max));
        }
    }
    Ok(out)
}

pub(super) fn live_drops(live: &Live, physical: &[String]) -> Vec<LinkDrop> {
    let mut out = Vec::new();
    for segment in physical {
        let ring = live.series(&format!("{PREFIX}{segment}/link_drops"));
        out.extend(ring.into_iter().flatten().map(|&(t, n)| counted_drop(segment, t, n)));
    }
    out
}

impl Network {
    pub(super) fn scan_journal(&mut self, now: f64, cx: &mut Context<Self>) {
        if self.health.scanning {
            return;
        }
        let period = self.period;
        let (begin, end) = period.span(now);
        let from = match &self.health.journal {
            Some(j) if j.period == period && (end - j.to < JOURNAL_EVERY_S) => return,
            Some(j) if j.period == period => (j.to - JOURNAL_LATE_S).max(begin),
            _ => begin,
        };
        self.health.scanning = true;
        let task = cx
            .background_executor()
            .spawn(async move { link_drops::read((from * 1e6) as u64, (end * 1e6) as u64) });
        cx.spawn(async move |this, cx| {
            let mut found = task.await;
            this.update(cx, |this, cx| {
                this.health.scanning = false;
                if let Some(old) = this.health.journal.take().filter(|j| j.period == period) {
                    let kept = |d: &LinkDrop| d.t_us >= (begin * 1e6) as u64 && d.t_us < (from * 1e6) as u64;
                    let mut drops: Vec<LinkDrop> = old.found.drops.into_iter().filter(kept).collect();
                    drops.append(&mut found.drops);
                    found.drops = drops;
                    found.unread = found.unread.or(old.found.unread);
                }
                this.health.journal = Some(Journal { period, to: end, found });
                this.refresh(cx);
            })
            .ok();
        })
        .detach();
    }

    pub(super) fn merge_health(&mut self, physical: &[String], live: Vec<LinkDrop>) {
        self.health.collect();
        let errors: Vec<Vec<Bucket>> = physical
            .iter()
            .flat_map(|seg| [Key::RxErrors(seg.clone()), Key::TxErrors(seg.clone())])
            .map(|key| self.data(&key).to_vec())
            .collect();
        self.health.adapters = !physical.is_empty();
        self.health.errors = gained(&errors, self.width_s).into();
        self.health.share = sent_again(&self.data(&Key::Retrans), &self.data(&Key::SegOut), self.width_s).into();

        let stored = self.stored.as_ref().filter(|s| s.period == self.period);
        let (from, to) = ((self.span.0 * 1e6) as u64, (self.span.1 * 1e6) as u64);
        let mut counted = stored.map(|s| s.drops.clone()).unwrap_or_default();
        let first = live.first().map_or(u64::MAX, |d| d.t_us);
        counted.retain(|d| d.t_us + 1_000_000 < first);
        counted.extend(live.into_iter().filter(|d| d.t_us >= from && d.t_us <= to));
        let told = self.health.journal.as_ref().filter(|j| j.period == self.period);
        let told = told.map(|j| j.found.drops.clone()).unwrap_or_default();
        // a stored count carries the start of its minute at best, or of its quarter hour
        let slack = if self.period.span_s() > 6 * 3600 { 960 } else { 65 };
        let sleeps = stored.map(|s| s.sleeps.clone()).unwrap_or_default();
        self.health.drops = link_drops::awake(link_drops::joined(told, counted, slack), &sleeps);
        let mut marks: Vec<Event> = self.health.drops.iter().map(LinkDrop::event).chain(sleeps).collect();
        marks.sort_by_key(|e| e.t);
        self.health.marks = marks.into();
    }

    pub(super) fn health_panel(&self, sample: Option<&Sample>, cx: &App) -> impl IntoElement + use<> {
        let t = theme(cx);
        let row = || div().flex().flex_row().flex_wrap().gap(t.gap);
        let older = self.needs_newer(sample);
        section(IconName::HeartPulse, "Is it slow, and where?", cx)
            .child(caption_label("Now · the last 5 minutes, while this page is open", cx))
            .child(row().child(self.router_cell(cx)).child(self.internet_cell(cx)))
            .child(caption_label(&format!("Over {}", self.period.label()), cx))
            .child(
                row()
                    .child(self.again_cell(sample, cx))
                    .child(self.failed_cell(sample, cx))
                    .child(self.wire_cell(cx)),
            )
            .children(self.drops_line(cx))
            .when(older, |d| {
                d.child(
                    div()
                        .flex()
                        .flex_row()
                        .flex_wrap()
                        .items_center()
                        .child(footnote(needs_newer("The empty charts"), cx))
                        .children(command(RESTART, cx)),
                )
            })
    }

    fn needs_newer(&self, sample: Option<&Sample>) -> bool {
        self.health.delay == Some(Err(Problem::TooOld)) || (older(sample) && self.data(&Key::Failed).is_empty())
    }

    fn now_chart(&self, state: &Rc<RefCell<ChartState>>, data: Vec<Bucket>, color: Hsla, label: &str) -> TrendChart {
        let to = wall_clock();
        let span = (to - NOW_S, to);
        TrendChart::new(state.clone(), self.version, span, NOW_BUCKET_S as f64, NOW_GAP_S)
            .line(data.into(), color, label.to_owned())
            .events(self.health.marks.clone())
            .unit(Unit::Millis)
            .relative_axis()
            .compact_axis(GUTTER, |v| format!("{} ms", Unit::Count.format(v)))
            .height(CHART)
    }

    fn range_chart(&self, state: &Rc<RefCell<ChartState>>, label: fn(f64) -> String) -> TrendChart {
        self.chart(state)
            .events(self.health.marks.clone())
            .y(YScale::Zero)
            .compact_axis(GUTTER, label)
            .height(CHART)
    }

    fn router_cell(&self, cx: &App) -> Div {
        let t = theme(cx);
        let h = &self.health;
        let wifi = h
            .router()
            .is_some_and(|r| Kind::of(&r.interface, self.signal(&r.interface, cx)) == Kind::Wifi);
        let normal = if wifi {
            "Normal: under 30 ms on Wi-Fi, with a jump now and then."
        } else {
            "Normal: under 5 ms by cable."
        };
        let title = match h.router() {
            Some(r) => format!("Delay to your router, {}", r.address),
            None => "Delay to your router".into(),
        };
        let pings: Vec<Ping> = h.pings.iter().copied().collect();
        let (body, value, says) = match (&h.route, &h.refusal) {
            (None, _) => (Err("Reading…".to_owned()), None, None),
            (Some(Route { way: Way::Nowhere, .. }), _) => (
                Err("This computer has no route to the internet, so there is no router to ask.".into()),
                None,
                None,
            ),
            (
                Some(Route {
                    way: Way::Direct(name), ..
                }),
                _,
            ) => (
                Err(format!(
                    "Traffic leaves through {name}, with no router on the local network to ask."
                )),
                None,
                None,
            ),
            (_, Some(Refusal::NotAllowed)) => (
                Err(
                    "This system does not let apps ping, so the delay cannot be measured. The setting is \
                     net.ipv4.ping_group_range."
                        .into(),
                ),
                None,
                None,
            ),
            (_, Some(Refusal::Failed(why))) => (Err(format!("The router could not be asked: {why}.")), None, None),
            _ => match judge(&pings, wifi) {
                Answer::Waiting => (Err("Reading…".into()), None, None),
                Answer::Gone => (
                    Err(
                        "Nothing on this network has the router's address now. The cable, the Wi-Fi or the router \
                         itself may be off."
                            .into(),
                    ),
                    None,
                    None,
                ),
                Answer::Never => (
                    Err("No answer. Many routers ignore pings, so this says nothing about your connection.".into()),
                    None,
                    None,
                ),
                Answer::Delay { ms, tone, says } => (
                    Ok(self.now_chart(
                        &h.near,
                        in_buckets(pings.iter().filter_map(|p| Some((p.t, p.ms()?)))),
                        t.teal,
                        "",
                    )),
                    Some(ms.map_or("No answer".to_owned(), |ms| Unit::Millis.format(ms))),
                    says.map(|says| (tone, says)),
                ),
            },
        };
        let says = says.map(|(tone, says)| status(tone.colour(t), says));
        cell(title, None, big(value, cx), says, body, normal, cx)
    }

    fn signal(&self, name: &str, cx: &App) -> bool {
        let live = self.live.read(cx).latest.as_ref().and_then(|s| s.net.as_ref());
        live.and_then(|n| n.interfaces.get(name))
            .is_some_and(|i| i.signal_dbm.is_some())
    }

    fn internet_cell(&self, cx: &App) -> Div {
        let t = theme(cx);
        let h = &self.health;
        let latest = h.delay.as_ref().and_then(|d| d.as_ref().ok().copied().flatten());
        let body = match &h.delay {
            None => Err("Reading…".to_owned()),
            Some(Err(Problem::NoDaemon)) => Err("The collector is not running.".into()),
            Some(Err(Problem::TooOld)) => Err("Needs a newer collector.".into()),
            Some(Err(Problem::Failed(why))) => Err(why.clone()),
            Some(Ok(None)) if h.delays.is_empty() => {
                Err("No open connection to the internet moved data in the last minute.".into())
            }
            Some(Ok(_)) => {
                let points = h.delays.iter().map(|(t, d)| (*t, d.ms));
                Ok(self.now_chart(&h.far, in_buckets(points), t.blue, ""))
            }
        };
        let says = latest.map(|d| match d.connections {
            1 => caption("of the one connection in use", cx),
            n => caption(format!("middle of {n} connections in use"), cx),
        });
        let around = h.route.as_ref().and_then(|r| r.around.as_ref());
        let normal = match around {
            Some(name) => format!("Normal: 10 to 100 ms to nearby servers. This includes the way through {name}."),
            None => "Normal: 10 to 100 ms to nearby servers, up to 300 ms across the world.".into(),
        };
        let value = latest.map(|d| Unit::Millis.format(d.ms));
        cell("Delay to the internet", None, big(value, cx), says, body, normal, cx)
    }

    fn again_cell(&self, sample: Option<&Sample>, cx: &App) -> Div {
        let t = theme(cx);
        let (again, sent) = (self.data(&Key::Retrans), self.data(&Key::SegOut));
        let to = self.span.1;
        let (again, sent) = (amount(&again, self.width_s, to), amount(&sent, self.width_s, to));
        let unknown = self.data(&Key::Retrans).is_empty();
        let body = if unknown {
            Err(self.nothing(sample, "This system does not count what is sent again.", cx))
        } else if sent < ENOUGH_SEGMENTS || self.health.share.is_empty() {
            Err("Too little was sent in this time to judge.".into())
        } else {
            Ok(self
                .range_chart(&self.health.again, |v| format!("{}%", Unit::Count.format(v)))
                .line(self.health.share.clone(), t.orange, "")
                .unit(Unit::SmallPercent)
                .rule(1., "", t.orange))
        };
        let judged = body.is_ok();
        let says = judged.then(|| match retransmits_high(again, sent) {
            true => status(Tone::Warning.colour(t), "High"),
            false => status(Tone::Good.colour(t), "Normal"),
        });
        let value = judged.then(|| Unit::SmallPercent.format(again / sent * 100.));
        let normal = "Normal: under 1%. More means data is lost on the way: weak Wi-Fi, a bad cable or a full line.";
        let larger = expand("again-expand", self.expand(Key::SegIn), cx).into_any_element();
        cell(
            "Lost and sent again",
            (!unknown).then_some(larger),
            big(value, cx),
            says,
            body,
            normal,
            cx,
        )
    }

    fn failed_cell(&self, sample: Option<&Sample>, cx: &App) -> Div {
        let t = theme(cx);
        let lines = [
            (Key::Failed, "not opened", t.orange, true),
            (Key::CutOff, "cut off", t.red, true),
            (Key::TurnedAway, "turned away here", t.purple, false),
        ];
        let mut value = Vec::new();
        let mut chart = self
            .range_chart(&self.health.failed, |v| format!("{}/min", Unit::Count.format(v)))
            .unit(Unit::Count);
        for (key, label, color, always) in lines {
            let data = self.data(&key);
            let n = whole(amount(&data, self.width_s, self.span.1));
            if data.is_empty() || (n == 0 && !always) {
                continue;
            }
            chart = chart.line(a_minute(&data), color, format!("{label}, a minute"));
            // summed from averages, so only none is exact
            let about = if n == 0 {
                "0".into()
            } else {
                format!("~{}", thousands(n as i64))
            };
            value.push(tally(about, label, color, cx));
        }
        let body = if value.is_empty() {
            Err(match older(sample) {
                true => "Needs a newer collector.".into(),
                false => self.nothing(sample, "This system does not count failed connections.", cx),
            })
        } else {
            Ok(chart)
        };
        let normal =
            "Normal: a few now and then. A steady stream means a server, a firewall or a local service says no.";
        let larger = expand("failed-expand", self.expand(Key::Failed), cx).into_any_element();
        cell(
            "Failed connections",
            body.is_ok().then_some(larger),
            value,
            None,
            body,
            normal,
            cx,
        )
    }

    fn wire_cell(&self, cx: &App) -> Div {
        let t = theme(cx);
        let h = &self.health;
        let errors = whole(h.errors.iter().map(|b| b.avg).sum::<f64>() * self.width_s as f64 / 60.);
        let drops: u64 = h.drops.iter().map(|d| d.times).sum();
        let body = if h.errors.is_empty() {
            Err(if h.adapters {
                "Reading…".to_owned()
            } else {
                "No cable or Wi-Fi adapter was seen in this time.".into()
            })
        } else {
            Ok(self
                .range_chart(&h.wire, |v| format!("{}/min", Unit::Count.format(v)))
                .line(h.errors.clone(), t.purple, "Errors, a minute")
                .unit(Unit::Count))
        };
        let value = if body.is_ok() {
            vec![
                tally(
                    thousands(errors as i64),
                    if errors == 1 { "error" } else { "errors" },
                    t.purple,
                    cx,
                ),
                tally(
                    thousands(drops as i64),
                    if drops == 1 { "link drop" } else { "link drops" },
                    t.orange,
                    cx,
                ),
            ]
        } else {
            Vec::new()
        };
        let normal = "Normal: none. A number that grows points to the cable, the port or the Wi-Fi signal.";
        cell("Cable and Wi-Fi errors", None, value, None, body, normal, cx)
    }

    fn nothing(&self, sample: Option<&Sample>, never: &str, cx: &App) -> String {
        if sample.is_some_and(|s| s.net.is_some()) {
            never.to_owned()
        } else if self.live.read(cx).conn == Conn::Waiting {
            "The collector is not running.".into()
        } else {
            "Reading…".into()
        }
    }

    fn drops_line(&self, cx: &App) -> Option<Div> {
        let h = &self.health;
        let last = h.drops.last().map(|d| {
            let day = if self.period.span_s() > 6 * 3600 {
                "%a %H:%M"
            } else {
                "%H:%M"
            };
            format!("Latest link drop: {}, {}.", clock(d.t_us as f64 / 1e6, day), d.says())
        });
        let unread = h.journal.as_ref().and_then(|j| j.found.unread.clone());
        let text: Vec<String> = last.into_iter().chain(unread).collect();
        (!text.is_empty()).then(|| footnote(text.join(" "), cx))
    }
}

/// The running collector counts retransmits but not failures, which the kernel tells in the same line.
fn older(sample: Option<&Sample>) -> bool {
    let tcp = sample.and_then(|s| s.net.as_ref()).map(|n| &n.tcp);
    tcp.is_some_and(|t| t.tcp_retransmits_ps.is_some() && t.tcp_failed_connects_ps.is_none())
}

#[derive(Debug, PartialEq)]
enum Answer {
    Waiting,
    Never,
    Gone,
    Delay {
        ms: Option<f64>,
        tone: Tone,
        says: Option<String>,
    },
}

fn judge(pings: &[Ping], wifi: bool) -> Answer {
    // the kernel looks for the router's address every few seconds, so only some of the pings are told
    let recent = &pings[pings.len().saturating_sub(GONE_PINGS)..];
    let gone = recent.iter().all(|p| p.ms().is_none()) && recent.iter().any(|p| p.reply == Reply::Unreachable);
    let last = &pings[pings.len().saturating_sub(JUDGED_PINGS)..];
    let answered = pings.iter().filter(|p| p.ms().is_some()).count();
    if gone && answered == 0 {
        return Answer::Gone;
    }
    if answered == 0 {
        return if pings.len() < 3 {
            Answer::Waiting
        } else {
            Answer::Never
        };
    }
    let latest = &pings[pings.len().saturating_sub(LATEST_PINGS)..];
    let ms = median(&mut latest.iter().filter_map(Ping::ms).collect::<Vec<_>>());
    let lost = last.iter().filter(|p| p.ms().is_none()).count();
    let slow = if wifi { 50. } else { 20. };
    let (tone, says) = if gone {
        (Tone::Bad, Some("Not on this network now".into()))
    } else if last.len() < ENOUGH_PINGS {
        (Tone::Quiet, None)
    } else if lost * 10 >= last.len() {
        (Tone::Warning, Some(format!("{lost} of {} not answered", last.len())))
    } else if ms.is_some_and(|ms| ms > slow) {
        (Tone::Warning, Some("Slow".into()))
    } else {
        (Tone::Good, Some("Normal".into()))
    };
    Answer::Delay { ms, tone, says }
}

fn in_buckets(points: impl Iterator<Item = (f64, f64)>) -> Vec<Bucket> {
    let ms = points.map(|(t, v)| ((t * 1000.) as i64, v));
    crate::data::source::top_up(&[], 0., ms, (0, i64::MAX), NOW_BUCKET_S)
}

/// Averages alone: one failure within two seconds is not "30 a minute".
fn a_minute(rates: &[Bucket]) -> Rc<[Bucket]> {
    let flat = |b: &Bucket| {
        let v = b.avg * 60.;
        Bucket {
            t: b.t,
            min: v,
            avg: v,
            max: v,
        }
    };
    rates.iter().map(flat).collect()
}

/// Something that happened is never rounded away.
fn whole(n: f64) -> u64 {
    if n > 0.05 { n.round().max(1.) as u64 } else { 0 }
}

fn number(text: impl Into<SharedString>, cx: &App) -> Div {
    let t = theme(cx);
    div()
        .text_size(t.card_value)
        .font_weight(t.weight_semibold)
        .font_features(t.numbers.clone())
        .child(text.into())
}

fn big(value: Option<String>, cx: &App) -> Vec<AnyElement> {
    value.into_iter().map(|v| number(v, cx).into_any_element()).collect()
}

fn tally(n: impl Into<SharedString>, label: &str, color: Hsla, cx: &App) -> AnyElement {
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(rem_px(5.))
        .child(number(n, cx))
        .child(caption(label.to_owned(), cx).text_color(theme(cx).ink(color)))
        .into_any_element()
}

fn cell(
    title: impl Into<SharedString>,
    larger: Option<AnyElement>,
    value: Vec<AnyElement>,
    says: Option<Div>,
    body: Result<TrendChart, String>,
    normal: impl Into<SharedString>,
    cx: &App,
) -> Div {
    let t = theme(cx);
    div()
        .flex_1()
        .min_w(rem_px(CELL))
        .flex()
        .flex_col()
        .gap(rem_px(6.))
        .child(
            div()
                .min_h(rem_px(20.))
                .flex()
                .flex_row()
                .items_center()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(t.body)
                        .font_weight(t.weight_medium)
                        .truncate()
                        .child(title.into()),
                )
                .children(larger),
        )
        .map(|d| match body {
            Ok(chart) => d
                .child(
                    div()
                        .min_h(rem_px(22.))
                        .flex()
                        .flex_row()
                        .flex_wrap()
                        .items_center()
                        .gap_x(rem_px(12.))
                        .children(value)
                        .children(says.map(|s| s.text_size(t.caption).text_color(t.text_secondary))),
                )
                .child(chart)
                .child(caption(normal, cx)),
            Err(why) => d.child(
                div()
                    .flex_1()
                    .min_h(CHART)
                    .p(rem_px(12.))
                    .flex()
                    .items_center()
                    .rounded(t.sub_radius)
                    .bg(t.card)
                    .child(footnote(why, cx).min_w_0()),
            ),
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pings(ms: impl IntoIterator<Item = Option<f64>>) -> Vec<Ping> {
        ms.into_iter()
            .enumerate()
            .map(|(i, ms)| Ping {
                t: i as f64,
                reply: ms.map_or(Reply::Silent, Reply::Took),
            })
            .collect()
    }

    fn says(pings: &[Ping], wifi: bool) -> (Option<f64>, Option<String>) {
        match judge(pings, wifi) {
            Answer::Delay { ms, says, .. } => (ms, says),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_router_that_ignores_pings_is_not_called_slow_or_broken() {
        assert_eq!(judge(&pings([None, None]), false), Answer::Waiting);
        assert_eq!(judge(&pings(vec![None; 300]), false), Answer::Never);
    }

    #[test]
    fn a_router_that_used_to_answer_and_stopped_is_told_apart_from_one_that_never_did() {
        let stopped = pings([vec![Some(1.); 100], vec![None; 60]].concat());
        assert_eq!(says(&stopped, false), (None, Some("60 of 60 not answered".into())));
    }

    #[test]
    fn a_router_that_is_not_there_is_told_apart_from_one_that_keeps_silent() {
        let gone = |n: usize| {
            (0..n).map(|i| Ping {
                t: 100. + i as f64,
                reply: if i % 3 == 2 { Reply::Unreachable } else { Reply::Silent },
            })
        };
        assert_eq!(judge(&gone(5).collect::<Vec<_>>(), false), Answer::Gone);
        let mut unplugged = pings(vec![Some(1.); 40]);
        unplugged.extend(gone(10));
        assert_eq!(says(&unplugged, false).1.as_deref(), Some("Not on this network now"));
    }

    #[test]
    fn a_few_replies_are_not_enough_to_judge_by() {
        assert_eq!(says(&pings(vec![Some(400.); 19]), false), (Some(400.), None));
        assert_eq!(
            says(&pings(vec![Some(400.); 20]), false),
            (Some(400.), Some("Slow".into()))
        );
    }

    #[test]
    fn what_is_slow_by_cable_is_ordinary_on_wifi_and_one_jump_is_nothing() {
        let steady = pings(vec![Some(30.); 60]);
        assert_eq!(says(&steady, false).1.as_deref(), Some("Slow"));
        assert_eq!(says(&steady, true).1.as_deref(), Some("Normal"));
        let mut jump = vec![Some(1.); 60];
        (jump[58], jump[59]) = (Some(300.), None);
        assert_eq!(says(&pings(jump), false), (Some(1.), Some("Normal".into())));
    }

    #[test]
    fn a_ping_without_an_answer_leaves_no_point_at_zero() {
        let points = pings([Some(2.), None, None, Some(4.)]);
        let drawn = in_buckets(points.iter().filter_map(|p| Some((p.t, p.ms()?))));
        assert_eq!((drawn.len(), drawn[0].min, drawn[0].avg, drawn[0].max), (1, 2., 3., 4.));
    }

    #[test]
    fn one_event_in_a_week_is_still_one() {
        assert_eq!((whole(0.), whole(0.3), whole(2.4)), (0, 1, 2));
    }

    #[test]
    fn only_cables_and_wifi_have_errors_worth_showing() {
        let known = [
            "/net/interfaces/enp3s0/rx_errors",
            "/net/interfaces/wlan0/rx_errors",
            "/net/interfaces/tailscale0/rx_errors",
            "/net/interfaces/docker0/rx_errors",
            "/net/interfaces/enp3s0/rx_bps",
        ];
        assert_eq!(physical(known), ["enp3s0", "wlan0"]);
    }

    #[test]
    fn an_older_collector_is_told_from_a_kernel_that_does_not_count() {
        let sample = |tcp: serde_json::Value| -> Sample {
            serde_json::from_value(serde_json::json!({
                "schema": 3, "t": 1.0, "time": "x",
                "net": {"interfaces": {}, "sockets": {}, "tcp": tcp},
            }))
            .unwrap()
        };
        assert!(older(Some(&sample(
            serde_json::json!({"tcp_retransmits_ps": 0.0, "established": 1})
        ))));
        assert!(!older(Some(&sample(serde_json::json!({"established": null})))));
        assert!(!older(Some(&sample(
            serde_json::json!({"tcp_retransmits_ps": 0.0, "tcp_failed_connects_ps": 0.0, "established": 1})
        ))));
        assert!(!older(None), "nothing has arrived yet");
    }
}
