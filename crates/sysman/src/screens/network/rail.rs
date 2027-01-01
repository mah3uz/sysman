use std::collections::BTreeSet;
use std::net::IpAddr;
use std::time::{Duration, Instant};

use gpui::{
    AnyElement, App, Context, Div, Hsla, IntoElement, ParentElement, SharedString, StatefulInteractiveElement, Styled,
    Task, div, prelude::FluentBuilder, px,
};
use gpui_base::TestSupportExt as _;
use gpui_component::tooltip::Tooltip;
use gpui_component::{Icon, Sizable};
use gpui_kit_assets::IconName;
use jiff::Timestamp;
use jiff::tz::TimeZone;
use schema::Sample;
use schema::connections::Proto;
use schema::listeners::Listeners;
use schema::netinfo::{Netinfo, Route};
use schema::system::SystemMeta;

use super::{Adapter, Key, Network, PREFIX, adapters, glyph, link_speed, wall_clock};
use crate::charts::format::{Unit, bytes, clock, thousands};
use crate::charts::trend::YScale;
use crate::data::connections::{Client, Problem, Reading, service};
use crate::data::history::{History, db_path};
use crate::data::live::{Conn, socket_path};
use crate::data::net::{
    Kind, carries, connected, counted, host, primary_route, retransmits_high, signal_quality, split_addresses,
};
use crate::data::router::tunnels;
use crate::data::source::matching;
use crate::screens::connections::model::{Port, Ports, Reach};
use crate::screens::connections::table::program_icon;
use crate::screens::processes::Icons;
use crate::ui::context::Subject;
use crate::ui::shell::{Tab, navigate, paused};
use crate::ui::theme::sizes::BODY;
use crate::ui::theme::{rem_px, theme};
use crate::ui::views::View;
use crate::ui::widgets::hint::helper_hint;
use crate::ui::widgets::inspector::{action, copyable, fact_to_select};
use crate::ui::widgets::link_line::link_line_with;
use crate::ui::widgets::panel::{caption_label, expand, section};
use crate::ui::widgets::state::{RESTART, needs_newer, to_copy};
use crate::ui::widgets::text::{body_said, caption, caption_said, footnote_said, pair, said};

const PAUSED_POLL: Duration = Duration::from_millis(250);
const LOOK_EVERY: Duration = Duration::from_secs(5);
const ASK_EVERY: Duration = Duration::from_secs(30);
const READ_EVERY: Duration = Duration::from_secs(300);
const WEEK_S: i64 = 7 * 86400;
const ROWS: usize = 6;
const CHART_HEIGHT: f32 = 72.;
const LABEL: f32 = 7. * BODY;
const AMOUNT: f32 = 6.25 * BODY;
const ICON: f32 = 14.;

#[derive(Debug, Clone, PartialEq)]
struct Amount {
    label: &'static str,
    /// Received and sent, or `None` when the period has no readings.
    bytes: Option<(f64, f64)>,
    since: Option<String>,
}

struct Open {
    /// With the usual name of each port.
    ports: Vec<(Port, Option<&'static str>)>,
    unseen: Option<String>,
}

pub(super) struct Rail {
    tunnels: BTreeSet<String>,
    open: Option<Result<Open, Problem>>,
    used: Option<Result<[Amount; 2], String>>,
    _watch: [Task<()>; 2],
}

impl Rail {
    pub(super) fn new(cx: &mut Context<Network>) -> Self {
        Icons::want(cx);
        Self {
            tunnels: BTreeSet::new(),
            open: None,
            used: None,
            _watch: [watch_ports(cx), watch_history(cx)],
        }
    }
}

fn watch_ports(cx: &mut Context<Network>) -> Task<()> {
    cx.spawn(async move |this, cx| {
        let mut client = Client::default();
        let mut asked: Option<Instant> = None;
        loop {
            if cx.update(|cx| paused(cx)) {
                cx.background_executor().timer(PAUSED_POLL).await;
                continue;
            }
            let ask = asked.is_none_or(|at| at.elapsed() >= ASK_EVERY);
            let read = cx.background_executor().spawn(async move {
                let found = ask.then(|| client.listeners(socket_path().as_deref()));
                let open = found.map(|found| found.map(|found| listening(&found)));
                (client, tunnels(), open)
            });
            let (found, open);
            (client, found, open) = read.await;
            if open.is_some() {
                asked = Some(Instant::now());
            }
            let told = this.update(cx, |this, cx| {
                let changed = this.rail.tunnels != found || open.is_some();
                this.rail.tunnels = found;
                if open.is_some() {
                    this.rail.open = open;
                }
                if changed {
                    cx.notify();
                }
            });
            if told.is_err() {
                return;
            }
            cx.background_executor().timer(LOOK_EVERY).await;
        }
    })
}

fn watch_history(cx: &mut Context<Network>) -> Task<()> {
    cx.spawn(async move |this, cx| {
        loop {
            let read = cx.background_executor().spawn(async {
                let history = History::complete_to(&db_path(), wall_clock() as i64);
                history
                    .and_then(|h| used(&h, wall_clock() as i64, &TimeZone::system()))
                    .map_err(|e| e.to_string())
            });
            let used = read.await;
            let told = this.update(cx, |this, cx| {
                this.rail.used = Some(used);
                cx.notify();
            });
            if told.is_err() {
                return;
            }
            cx.background_executor().timer(READ_EVERY).await;
            while cx.update(|cx| paused(cx)) {
                cx.background_executor().timer(PAUSED_POLL).await;
            }
        }
    })
}

/// Addresses this computer has for its own containers and virtual machines, which no other device can reach.
fn inner_addresses(netinfo: Option<&Netinfo>) -> Vec<IpAddr> {
    let interfaces = netinfo.into_iter().flat_map(|n| &n.interfaces);
    interfaces
        .filter(|(name, _)| !counted(name))
        .flat_map(|(_, i)| &i.addresses)
        .filter_map(|a| host(a).parse().ok())
        .collect()
}

fn listening(found: &Listeners) -> Open {
    let mut all = Ports::default();
    all.read(&Reading::default(), &found.listeners, found.holders_error.as_deref());
    all.rebuild();
    let in_order = all.lines.iter().map(|&i| &all.all[i]);
    // above these the system's list names ports after programs that hardly anyone runs
    let usual = |p: &Port| service(p.proto, p.port).filter(|_| p.port < 1024);
    Open {
        ports: in_order.map(|p| (p.clone(), usual(p))).collect(),
        unseen: found.holders_error.clone(),
    }
}

/// A bound UDP port is as often a client's, so it is not called open.
fn reachable(p: &Port, inner: &[IpAddr]) -> bool {
    p.proto == Proto::Tcp
        && p.reach() != Reach::Machine
        && p.addresses.iter().any(|a| !a.is_loopback() && !inner.contains(a))
}

fn midnight(now: i64, tz: &TimeZone) -> i64 {
    let day = Timestamp::from_second(now).map(|t| t.to_zoned(tz.clone()).start_of_day());
    day.ok().and_then(Result::ok).map_or(now, |z| z.timestamp().as_second())
}

fn used(history: &History, now: i64, tz: &TimeZone) -> anyhow::Result<[Amount; 2]> {
    let known = history.paths(PREFIX)?;
    let first = history.first_recorded()?;
    let sum = |suffix: &str, from: i64| -> anyhow::Result<Option<(i64, f64)>> {
        let named = |keep: fn(&str) -> bool| matching(known.iter().map(String::as_str), PREFIX, suffix, keep);
        // an adapter can have any name that somebody gives it
        let paths = Some(named(carries)).filter(|p| !p.is_empty());
        let mut total: Option<(i64, f64)> = None;
        for path in paths.unwrap_or_else(|| named(counted)) {
            if let Some((t, bytes)) = history.amount(&path, from, now)? {
                let (first, sum) = total.unwrap_or((t, 0.));
                total = Some((first.min(t), sum + bytes));
            }
        }
        Ok(total)
    };
    let amount = |label, from: i64, pattern: &str| -> anyhow::Result<Amount> {
        let both = sum("/rx_bps", from)?.zip(sum("/tx_bps", from)?);
        // a later start in a longer history is a computer that was off
        let late = first.is_some_and(|t| t > from);
        Ok(Amount {
            label,
            bytes: both.map(|((_, received), (_, sent))| (received, sent)),
            since: both.filter(|_| late).map(|((t, _), _)| clock(t as f64, pattern)),
        })
    };
    Ok([
        amount("Today", midnight(now, tz), "%H:%M")?,
        amount("Last 7 days", now - WEEK_S, "%b %-d %H:%M")?,
    ])
}

/// What is known of the way out, and nothing about how good it is.
fn sentence(name: &str, kind: Kind, state: Option<&str>, mbps: Option<u64>) -> String {
    let mobile = name.starts_with("ww");
    if state.is_some_and(|s| !connected(Some(s), true)) {
        return match kind {
            Kind::Ethernet => "The cable is not connected".into(),
            Kind::Wifi => "Wi-Fi is not connected".into(),
            _ => format!("{name} is not connected"),
        };
    }
    let how = match kind {
        Kind::Ethernet => "Connected by cable".to_owned(),
        Kind::Wifi => "Connected by Wi-Fi".to_owned(),
        _ if mobile => "Connected by mobile network".to_owned(),
        _ => format!("Connected through {name}"),
    };
    match mbps.filter(|&m| m > 0) {
        Some(mbps) => format!("{how} at {}", link_speed(mbps)),
        None => how,
    }
}

fn routes(netinfo: Option<&Netinfo>) -> Vec<(&'static str, String)> {
    let mut routes: Vec<&Route> = netinfo.into_iter().flat_map(|n| &n.default_routes).collect();
    routes.sort_by_key(|r| r.metric.unwrap_or(0));
    let several = routes.len() > 1;
    let say = |(i, r): (usize, &Route)| {
        let label = match (&r.gateway, i) {
            (Some(_), 0) => "Router",
            (Some(_), _) => "Other router",
            (None, 0) => "Route",
            (None, _) => "Other route",
        };
        let through = r.interface.as_ref().filter(|_| several || r.gateway.is_none());
        let mut value = match (&r.gateway, through) {
            (Some(gateway), Some(name)) => format!("{gateway} through {name}"),
            (Some(gateway), None) => gateway.clone(),
            (None, Some(name)) => format!("straight through {name}"),
            (None, None) => "–".into(),
        };
        if let Some(metric) = r.metric.filter(|_| several) {
            value.push_str(&format!(" · metric {metric}"));
        }
        (label, value)
    };
    routes.into_iter().enumerate().map(say).collect()
}

fn dns(server: &str) -> String {
    match server.parse::<IpAddr>() {
        Ok(a) if a.is_loopback() => format!("{server} (on this computer)"),
        _ => server.to_owned(),
    }
}

fn per_sec(v: Option<f64>) -> String {
    v.map_or("–".into(), |v| format!("{v:.0}/s"))
}

/// Caption over a value.
fn stat(label: &str, value: String, color: Hsla, cx: &App) -> impl IntoElement + use<> {
    let t = theme(cx);
    div()
        .flex()
        .flex_col()
        .gap(px(2.))
        .child(caption_label(label, cx))
        .child(
            div()
                .text_size(t.panel_title)
                .font_weight(t.weight_semibold)
                .font_features(t.numbers.clone())
                .text_color(t.ink(color))
                .child(value),
        )
}

impl Network {
    pub(super) fn rail(&self, sample: Option<&Sample>, cx: &App) -> Div {
        div()
            .flex()
            .flex_col()
            .gap(theme(cx).gap)
            .child(self.connection_card(sample, cx))
            .child(self.used_card(cx))
            .child(self.open_card(cx))
            .child(self.tcp_card(sample, cx))
    }

    fn connection_card(&self, sample: Option<&Sample>, cx: &App) -> Div {
        let gone = self.live.read(cx).conn == Conn::Waiting && matches!(self.rail.open, Some(Err(Problem::NoDaemon)));
        let netinfo = self.netinfo(cx);
        let router = self.health.router();
        // the kernel's own tables are newer than what the collector reads once a minute
        let current = netinfo.filter(|_| !self.health.nowhere());
        let first = current.and_then(|n| {
            let own = |r: &&Route| r.interface.as_ref().is_none_or(|i| !self.rail.tunnels.contains(i));
            let own: Vec<Route> = n.default_routes.iter().filter(own).cloned().collect();
            let route = primary_route(&own).or_else(|| primary_route(&n.default_routes));
            route.and_then(|r| r.interface.clone())
        });
        let direct = || self.health.direct().map(str::to_owned);
        let name = router.map(|r| r.interface.clone()).or(first).or_else(direct);
        let list = adapters(sample.and_then(|s| s.net.as_ref()), netinfo, name.as_deref());
        let routed = name.is_some();
        let adapter = list
            .into_iter()
            .next()
            .filter(|a| a.primary || (!routed && a.connected && matches!(a.kind, Kind::Ethernet | Kind::Wifi)));
        let kind = match (&adapter, &name) {
            (Some(a), _) => a.kind,
            (None, Some(name)) => Kind::of(name, false),
            (None, None) => Kind::Ethernet,
        };
        let card = section(glyph(kind), "Your connection", cx);
        let says = match (&name, &adapter) {
            (Some(name), a) => {
                let live = a.as_ref().and_then(|a| a.live);
                let state = live.and_then(|l| l.state.as_deref());
                sentence(name, kind, state, live.and_then(|l| l.link_mbps))
            }
            (None, _) if netinfo.is_some() || self.health.nowhere() => "No route to the internet".into(),
            (None, _) => return card.child(caption_said("Reading…", cx)),
        };

        let fact = |label: &str, value: String| fact_to_select(label.to_owned(), value, LABEL, cx).into_any_element();
        let mut facts: Vec<AnyElement> = Vec::new();
        facts.extend(
            adapter
                .as_ref()
                .map(|a| a.name.to_owned())
                .or(name)
                .map(|n| fact("Adapter", n)),
        );
        if let Some(dbm) = adapter.as_ref().and_then(|a| a.live).and_then(|l| l.signal_dbm) {
            facts.push(fact("Wi-Fi signal", format!("{}, {dbm:.0} dBm", signal_quality(dbm))));
        }
        let known = routes(current.filter(|_| !gone));
        match router.filter(|_| known.is_empty()) {
            Some(r) => facts.push(fact("Router", r.address.to_string())),
            None => facts.extend(known.into_iter().map(|(label, value)| fact(label, value))),
        }
        if let Some(n) = netinfo {
            let servers: Vec<String> = n.dns.iter().map(|d| dns(d)).collect();
            let servers = Some(servers.join(", ")).filter(|s| !s.is_empty());
            facts.push(fact("DNS servers", servers.unwrap_or_else(|| "None set".into())));
        }
        facts.extend(self.host(cx).map(|host| fact("Host name", host)));
        facts.extend(self.tunnels(netinfo).into_iter().map(|t| fact("VPN or tunnel", t)));

        let note = match (gone, netinfo) {
            (true, Some(_)) => {
                Some("The collector is not running. The addresses and DNS servers are the last it recorded.")
            }
            (true, None) => Some("The collector is not running, so the addresses and DNS servers are not known."),
            _ => None,
        };
        card.child(body_said(says, cx))
            .children(adapter.as_ref().filter(|a| a.info.is_some()).map(|a| addresses(a, cx)))
            .child(div().flex().flex_col().gap(rem_px(7.)).children(facts))
            .children(note.map(|note| footnote_said(note, cx)))
    }

    fn host(&self, cx: &App) -> Option<String> {
        let meta = self.live.read(cx).meta.as_ref()?;
        let info = meta.modules.get("system")?.info.clone()?;
        serde_json::from_value::<SystemMeta>(info).ok()?.host
    }

    fn tunnels(&self, netinfo: Option<&Netinfo>) -> Vec<String> {
        let around = self.health.around();
        let up = netinfo.into_iter().flat_map(|n| &n.interfaces).filter(|(name, i)| {
            self.rail.tunnels.contains(*name) && connected(i.state.as_deref(), !i.addresses.is_empty())
        });
        up.map(|(name, i)| {
            let (v4, v6) = split_addresses(&i.addresses);
            let address = v4.first().or(v6.first()).map(|a| format!(" · {a}")).unwrap_or_default();
            let carries = if around == Some(name) {
                ", carries your internet traffic"
            } else {
                ""
            };
            format!("{name}{address}{carries}")
        })
        .collect()
    }

    fn used_card(&self, cx: &App) -> Div {
        let t = theme(cx);
        let card = section(IconName::ArrowDownUp, "Data used", cx);
        let used = match &self.rail.used {
            None => return card.child(caption_said("Reading…", cx)),
            Some(Err(_)) => {
                return card.child(caption_said(
                    "The recorded history could not be read, so this is not known.",
                    cx,
                ));
            }
            Some(Ok(used)) => used,
        };
        let column = || div().w(rem_px(AMOUNT)).flex().flex_row().justify_end();
        let heading = |icon: IconName, colour: Hsla, label: &str| {
            column()
                .items_center()
                .gap(rem_px(4.))
                .child(Icon::new(icon).xsmall().text_color(t.ink(colour)))
                .child(caption(label.to_owned(), cx))
        };
        let value = |bytes_used: Option<f64>| {
            column()
                .text_size(t.panel_title)
                .font_weight(t.weight_semibold)
                .font_features(t.numbers.clone())
                .child(bytes_used.map_or("–".to_owned(), bytes))
        };
        let row = |a: &Amount| {
            let spoken = match a.bytes {
                Some((received, sent)) => format!("{} received, {} sent", bytes(received), bytes(sent)),
                None => "not recorded".into(),
            };
            let under = match (&a.bytes, &a.since) {
                (None, _) => Some("not recorded".to_owned()),
                (_, since) => since.as_ref().map(|s| format!("since {s}")),
            };
            pair(a.label, &spoken)
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_baseline()
                        .child(div().flex_1().min_w_0().text_size(t.body).child(a.label))
                        .child(value(a.bytes.map(|b| b.0)))
                        .child(value(a.bytes.map(|b| b.1))),
                )
                .children(under.map(|u| caption(u, cx)))
        };
        card.child(
            div()
                .flex()
                .flex_col()
                .gap(rem_px(8.))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .child(div().flex_1())
                        .child(heading(IconName::ArrowDown, t.green, "Received"))
                        .child(heading(IconName::ArrowUp, t.red, "Sent")),
                )
                .children(used.iter().map(row)),
        )
        .child(footnote_said(
            "Everything this computer received and sent while the collector ran, on your local network too.",
            cx,
        ))
    }

    fn open_card(&self, cx: &App) -> Div {
        let t = theme(cx);
        let card = section(IconName::DoorOpen, "Open to the network", cx);
        let open = match &self.rail.open {
            None if paused(cx) => return card.child(caption_said("Not read while sysman is paused.", cx)),
            None => return card.child(caption_said("Reading…", cx)),
            Some(Err(Problem::NoDaemon)) => {
                return card.child(caption_said(
                    "The collector is not running, so the open ports are not known.",
                    cx,
                ));
            }
            Some(Err(Problem::TooOld)) => {
                return card
                    .child(caption_said(needs_newer("The open ports"), cx))
                    .child(to_copy(RESTART, cx));
            }
            Some(Err(Problem::Failed(why))) => {
                return card.child(caption_said(format!("The open ports could not be read: {why}"), cx));
            }
            Some(Ok(open)) => open,
        };
        let icons = Icons::index(cx);
        let row = |i: usize, p: &Port, usual: Option<&'static str>| {
            let name: SharedString = format!("{}, port {} {}", p.name, p.port, usual.unwrap_or_default()).into();
            let words = div()
                .flex()
                .flex_row()
                .gap(rem_px(8.))
                .child(div().flex_1().min_w_0().truncate().child(p.name.clone()))
                .children(usual.map(|u| div().flex_shrink_0().text_color(t.text_tertiary).child(u)))
                .child(
                    div()
                        .min_w(rem_px(3. * BODY))
                        .flex_shrink_0()
                        .text_right()
                        .font_features(t.numbers.clone())
                        .child(p.port.to_string()),
                );
            let (port, tip) = (p.port, format!("{}. Show in Connections", p.reach_label()));
            link_line_with(
                ("open-port", i),
                [program_icon(&p.name, p.named, None, &icons, ICON)],
                name,
                words,
                cx,
            )
            .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
            .on_click(move |_, _, cx| navigate(Tab::Network, View::Connections, Subject::Port(port).into(), cx))
            .test_support()
        };
        let inner = inner_addresses(self.netinfo(cx));
        let ports: Vec<_> = open.ports.iter().filter(|(p, _)| reachable(p, &inner)).collect();
        let more = ports.len().saturating_sub(ROWS);
        let unseen = open
            .unseen
            .as_ref()
            .filter(|_| ports.iter().any(|(p, _)| p.holder.is_none()));
        let rows = ports.iter().take(ROWS).enumerate();
        if ports.is_empty() {
            return card.child(caption_said(
                "No program waits for other devices to connect to it over TCP.",
                cx,
            ));
        }
        card.child(
            div()
                .flex()
                .flex_col()
                .items_stretch()
                // a line's padding would indent it from the text around it
                .mx(rem_px(-6.))
                .children(rows.map(|(i, (p, usual))| row(i, p, *usual)))
                .when(more > 0, |d| {
                    d.child(
                        div().flex().child(
                            action(
                                "open-more",
                                IconName::ArrowRight,
                                format!("{} more", thousands(more as i64)),
                            )
                            .on_click(|_, _, cx| {
                                navigate(Tab::Network, View::Connections, Subject::Listening.into(), cx)
                            }),
                        ),
                    )
                }),
        )
        .children(unseen.map(|why| helper_hint("open-enable", format!("Some programs cannot be named: {why}"), cx)))
        .child(footnote_said(
            "TCP ports other devices can try to connect to. A firewall may still block them.",
            cx,
        ))
    }

    fn tcp_card(&self, sample: Option<&Sample>, cx: &App) -> Div {
        let t = theme(cx);
        let net = sample.and_then(|s| s.net.as_ref());
        let tcp = net.map(|n| &n.tcp);
        let seg_in = tcp.and_then(|t| t.tcp_in_segments_ps);
        let seg_out = tcp.and_then(|t| t.tcp_out_segments_ps);
        let retrans = tcp.and_then(|t| t.tcp_retransmits_ps);
        let high = matches!((retrans, seg_out), (Some(r), Some(o)) if retransmits_high(r, o));
        let retrans_text = match (retrans, seg_out) {
            (Some(r), Some(o)) if o > 0. => format!("{r:.1}/s · {:.1}%", r / o * 100.),
            (Some(r), _) => format!("{r:.1}/s"),
            _ => "–".into(),
        };
        let sockets = net.map(|n| &n.sockets);
        let count = |v: Option<u64>| v.map_or("–".into(), |v| v.to_string());
        let row = || {
            div()
                .flex()
                .flex_row()
                .flex_wrap()
                .gap_x(rem_px(20.))
                .gap_y(rem_px(10.))
        };
        let part = |id: &'static str, title: &str, key: Key| {
            div()
                .flex()
                .flex_row()
                .items_center()
                .text_size(t.body)
                .font_weight(t.weight_medium)
                .child(said(title.to_owned()))
                .child(div().flex_1())
                .child(expand(id, self.expand(key), cx).aria_label(format!("Larger view of {title}")))
        };
        let established = tcp.and_then(|t| t.established).map_or("–".into(), |e| e.to_string());
        section(IconName::ArrowLeftRight, "TCP and sockets", cx)
            .child(part("expand-TCP", "TCP", Key::SegIn))
            .child(
                row()
                    .child(stat("Established", established, t.text, cx))
                    .child(stat("Segments in", per_sec(seg_in), t.blue, cx))
                    .child(stat("Segments out", per_sec(seg_out), t.teal, cx))
                    .child(stat(
                        "Retransmits",
                        retrans_text,
                        if high { t.orange } else { t.text },
                        cx,
                    )),
            )
            .child(
                self.chart(&self.charts.tcp)
                    .line(self.data(&Key::SegIn), t.blue, "Segments in")
                    .line(self.data(&Key::SegOut), t.teal, "Segments out")
                    .line(self.data(&Key::Retrans), t.orange, "Retransmits")
                    .unit(Unit::Index)
                    .y(YScale::Zero)
                    .height(px(CHART_HEIGHT)),
            )
            .child(caption(
                "Retransmits turn orange above 1% of segments sent, a sign of loss on the path.",
                cx,
            ))
            .child(part("expand-Sockets", "Sockets", Key::TcpSockets))
            .child(
                row()
                    .child(stat(
                        "TCP in use",
                        count(sockets.and_then(|s| s.tcp_in_use)),
                        t.text,
                        cx,
                    ))
                    .child(stat(
                        "UDP in use",
                        count(sockets.and_then(|s| s.udp_in_use)),
                        t.text,
                        cx,
                    )),
            )
    }
}

fn addresses(a: &Adapter, cx: &App) -> Div {
    let all = a.info.map_or(&[][..], |i| i.addresses.as_slice());
    let (v4, mut v6) = split_addresses(all);
    let local = v6.iter().all(|a| a.starts_with("fe80:")) && !v6.is_empty();
    if local {
        v6.clear();
    }
    let none = if local {
        "None, apart from one for the local network"
    } else {
        "None"
    };
    let more = v4.len().saturating_sub(1) + v6.len().saturating_sub(1);
    let first = |found: &[&str]| found.first().map(|a| (*a).to_owned());
    div()
        .flex()
        .flex_col()
        .gap(rem_px(7.))
        .child(copyable("copy-ipv4", "IPv4 address", first(&v4), "None", cx))
        .child(copyable("copy-ipv6", "IPv6 address", first(&v6), none, cx))
        .when(more > 0, |d| {
            d.child(caption(format!("{more} more under Adapters"), cx))
        })
}

#[cfg(test)]
mod tests {
    use rusqlite::Connection;
    use schema::listeners::{Listener, Protocol};

    use super::*;

    const HOUR: i64 = 3600;

    fn listener(protocol: Protocol, address: &str, port: u16) -> Listener {
        Listener {
            protocol,
            address: address.parse().unwrap(),
            port,
            uid: 0,
            inode: u64::from(port),
            holders: Vec::new(),
        }
    }

    #[test]
    fn only_ports_that_another_device_can_reach_are_open() {
        let found = Listeners {
            listeners: vec![
                listener(Protocol::Tcp, "127.0.0.1", 631),
                listener(Protocol::Tcp6, "::1", 631),
                listener(Protocol::Tcp, "172.17.0.1", 53),
                listener(Protocol::Udp, "0.0.0.0", 5353),
                listener(Protocol::Tcp6, "::", 22),
                listener(Protocol::Tcp, "127.0.0.1", 8080),
                listener(Protocol::Tcp, "192.168.1.5", 8080),
            ],
            holders_error: None,
        };
        let inner = ["172.17.0.1".parse().unwrap()];
        let open = listening(&found).ports;
        let open: Vec<u16> = open
            .iter()
            .filter(|(p, _)| reachable(p, &inner))
            .map(|(p, _)| p.port)
            .collect();
        assert_eq!(open, [22, 8080]);
    }

    #[test]
    fn today_begins_at_local_midnight_also_when_the_clocks_change() {
        let tz = TimeZone::posix("CET-1CEST,M3.5.0,M10.5.0/3").unwrap();
        let at = |text: &str| text.parse::<Timestamp>().unwrap().as_second();
        assert_eq!(midnight(at("2026-06-10T22:30:00Z"), &tz), at("2026-06-10T22:00:00Z"));
        assert_eq!(midnight(at("2026-06-10T21:30:00Z"), &tz), at("2026-06-09T22:00:00Z"));
        assert_eq!(
            midnight(at("2026-03-29T10:00:00Z"), &tz),
            at("2026-03-28T23:00:00Z"),
            "a day of 23 hours"
        );
    }

    #[test]
    fn data_used_is_unknown_and_not_zero_without_readings_and_says_since_when() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("history.db");
        let db = Connection::open(&path).unwrap();
        db.execute_batch(schema::db::PLAIN).unwrap();
        db.execute_batch(schema::db::SCHEMA).unwrap();
        let now = 1_800_000_000 / (24 * HOUR) * (24 * HOUR) + 12 * HOUR;
        let names = ["enp5s0/rx_bps", "enp5s0/tx_bps", "wg0/rx_bps", "wg0/tx_bps"];
        for (id, name) in names.iter().enumerate() {
            db.execute(
                "INSERT INTO series (id, path) VALUES (?1, ?2)",
                (id as i64, format!("{PREFIX}{name}")),
            )
            .unwrap();
        }
        let read = || used(&History::open(&path).unwrap(), now, &TimeZone::UTC).unwrap();
        assert!(read().iter().all(|a| a.bytes.is_none() && a.since.is_none()));

        let yesterday = now - 20 * HOUR;
        for id in 0..names.len() as i64 {
            db.execute("INSERT INTO rollup_1m VALUES (?1, ?2, 5, 5, 5, 30)", (id, yesterday))
                .unwrap();
        }
        db.execute(
            "INSERT INTO rollup_15m VALUES (0, ?1, 5, 5, 5, 30)",
            [yesterday / 900 * 900],
        )
        .unwrap();
        let [today, week] = read();
        assert_eq!(today.bytes, None);
        assert_eq!(
            week.bytes,
            Some((300., 300.)),
            "what the VPN counts went through the cable"
        );
        assert!(today.since.is_none() && week.since.is_some());
    }

    #[test]
    fn the_first_sentence_claims_nothing_that_was_not_reported() {
        let cable = |state, mbps| sentence("enp5s0", Kind::Ethernet, state, mbps);
        assert_eq!(cable(Some("up"), Some(2500)), "Connected by cable at 2.5 Gb/s");
        assert_eq!(cable(None, None), "Connected by cable");
        assert_eq!(cable(Some("down"), Some(1000)), "The cable is not connected");
        assert_eq!(
            sentence("wwan0", Kind::Virtual, None, None),
            "Connected by mobile network"
        );
    }

    #[test]
    fn every_way_out_is_listed_with_the_preferred_one_first() {
        let route = |gateway: Option<&str>, interface: &str, metric| Route {
            gateway: gateway.map(str::to_owned),
            interface: Some(interface.into()),
            metric,
        };
        let netinfo = |default_routes| Netinfo {
            interfaces: Default::default(),
            default_routes,
            dns: Vec::new(),
        };
        let one = netinfo(vec![route(Some("10.0.0.1"), "enp5s0", Some(100))]);
        assert_eq!(routes(Some(&one)), [("Router", "10.0.0.1".to_owned())]);
        let three = netinfo(vec![
            route(Some("10.0.0.1"), "wlan0", Some(600)),
            route(None, "wg0", None),
            route(Some("10.0.0.1"), "enp5s0", Some(100)),
        ]);
        let expected = [
            ("Route", "straight through wg0"),
            ("Other router", "10.0.0.1 through enp5s0 · metric 100"),
            ("Other router", "10.0.0.1 through wlan0 · metric 600"),
        ];
        assert_eq!(routes(Some(&three)), expected.map(|(l, v)| (l, v.to_owned())));
    }
}
