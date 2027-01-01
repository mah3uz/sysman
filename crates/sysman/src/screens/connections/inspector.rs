use std::collections::BTreeSet;
use std::net::IpAddr;

use gpui::{
    AnyElement, Context, Div, InteractiveElement, IntoElement, ParentElement, StatefulInteractiveElement, Styled, div,
    prelude::FluentBuilder, px,
};
use gpui_kit_assets::IconName;
use schema::connections::{Direction, Proto};

use super::model::{Key, Named, Phase, Port, PortKey, Row, Sum, TRAIL_S, direction_label, endpoint, open_for};
use super::table::asked_of;
use super::table::{plural, program_icon, round_trip};
use super::{Connections, Show};
use crate::charts::format::{Unit, bytes, thousands};
use crate::charts::trend::{TrendChart, YScale};
use crate::data::connections::{Network, look_up, network, service};
use crate::data::open_files::started_at;
use crate::data::why::{self, unescape};
use crate::screens::processes::unit_logs_query;
use crate::ui::ask;
use crate::ui::context::{Link, Subject};
use crate::ui::settings;
use crate::ui::shell::{Tab, navigate, refresh_interval};
use crate::ui::theme::sizes::BODY;
use crate::ui::theme::{rem_px, theme};
use crate::ui::views::View;
use crate::ui::widgets::app_icon;
use crate::ui::widgets::inspector::{
    action, actions, chart_section, copyable, fact, facts_card, section, sections, state_line, title,
};
use crate::ui::widgets::mark::ToneColour as _;
use crate::ui::widgets::mark::{Tone, status};
use crate::ui::widgets::text::caption;

pub(super) const LABEL: f32 = 7. * BODY;
const CHART_HEIGHT: f32 = 110.;
const LISTED: usize = 40;

#[derive(Debug, Clone, PartialEq)]
pub(super) enum Inspected {
    Talking { key: Key, rows: Vec<Row>, gone: bool },
    Port { port: Port, gone: bool },
}

impl Inspected {
    fn is_port(&self, key: Option<PortKey>) -> bool {
        matches!(self, Self::Port { port, .. } if Some(port.key()) == key)
    }

    fn process(&self) -> Option<(u32, u64)> {
        match self {
            Self::Talking { rows, .. } => {
                let mut all = rows.iter().map(|r| r.c.pid.zip(r.c.start_ticks));
                let first = all.next()??;
                all.all(|p| p == Some(first)).then_some(())?;
                Some((first.0, started_at(first.1)?))
            }
            Self::Port { port, .. } => port.holder.as_ref().map(|h| (h.pid, h.start_time)),
        }
    }

    fn name(&self) -> &str {
        match self {
            Self::Talking { rows, .. } => rows.first().map_or("", |r| &r.name),
            Self::Port { port, .. } => &port.name,
        }
    }

    fn named(&self) -> Named {
        match self {
            Self::Talking { rows, .. } => rows.first().map_or(Named::Nobody, |r| r.named),
            Self::Port { port, .. } => port.named,
        }
    }
}

fn place(row: &Row) -> &'static str {
    if row.within() {
        return Network::Machine.label();
    }
    network(row.c.remote.addr).label()
}

fn state_meaning(state: &str) -> &'static str {
    match state {
        "established" => "both sides can send",
        "syn-sent" => "waiting for the other side to answer",
        "close-wait" => "the other side has closed; this program has not yet",
        "fin-wait-1" | "closing" => "closed here, not yet confirmed by the other side",
        "fin-wait-2" => "closed here, still open on the other side",
        "last-ack" => "waiting for the last confirmation",
        _ => "",
    }
}

fn tone(phase: Phase) -> Tone {
    match phase {
        Phase::Open => Tone::Good,
        Phase::Connecting => Tone::Notice,
        Phase::Closing => Tone::Quiet,
    }
}

impl Connections {
    pub(super) fn sync(&mut self, cx: &mut Context<Self>) {
        let of = match self.show {
            Show::Talking => (self.version, self.current().read(cx).model.selected, None),
            Show::Listening => (self.version, None, self.listening.read(cx).ports.selected),
        };
        // the tables also tell of every scroll
        if self.synced == Some(of) {
            return;
        }
        self.synced = Some(of);
        let before = self.inspected.take();
        let now = match self.show {
            Show::Talking => {
                let back = self.looking_back();
                let model = &self.current().read(cx).model;
                let key = model.selected;
                let rows: Vec<Row> = key
                    .into_iter()
                    .flat_map(|k| model.covered(k))
                    .filter(|r| r.age != crate::ui::widgets::table::Age::Gone)
                    .cloned()
                    .collect();
                match (key, before) {
                    (Some(key), _) if !rows.is_empty() => Some(Inspected::Talking { key, rows, gone: false }),
                    (key, Some(Inspected::Talking { key: k, rows, .. })) if key == Some(k) && !back => {
                        Some(Inspected::Talking {
                            key: k,
                            rows,
                            gone: true,
                        })
                    }
                    _ => None,
                }
            }
            Show::Listening => {
                let ports = &self.listening.read(cx).ports;
                let key = ports.selected;
                match (key.and_then(|k| ports.find(k)), before) {
                    (Some(port), _) => Some(Inspected::Port {
                        port: port.clone(),
                        gone: false,
                    }),
                    (None, Some(b)) if b.is_port(key) => match b {
                        Inspected::Port { port, .. } => Some(Inspected::Port { port, gone: true }),
                        other => Some(other),
                    },
                    _ => None,
                }
            }
        };
        self.inspected = now;
        self.show_inspector(cx);
        self.explain(cx);
        cx.notify();
    }

    fn explain(&mut self, cx: &mut Context<Self>) {
        let process = self.inspected.as_ref().and_then(Inspected::process);
        if self.why.as_ref().map(|(p, _)| *p) == process {
            return;
        }
        self.why = process.map(|p| (p, None));
        let Some((pid, start)) = process else { return };
        let task = cx
            .background_executor()
            .spawn(async move { why::explain(pid, start, &[]) });
        cx.spawn(async move |this, cx| {
            let why = task.await;
            this.update(cx, |this, cx| {
                if let Some((p, slot)) = &mut this.why
                    && *p == (pid, start)
                {
                    *slot = Some(why);
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    fn look_up(&mut self, address: IpAddr, cx: &mut Context<Self>) {
        self.names.insert(address, None);
        let task = cx.background_executor().spawn(async move { look_up(address) });
        cx.spawn(async move |this, cx| {
            let name = task.await;
            this.update(cx, |this, cx| {
                this.names.insert(address, Some(name));
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    pub(super) fn inspector(&self, cx: &Context<Self>) -> AnyElement {
        let Some(inspected) = &self.inspected else {
            return sections().into_any_element();
        };
        let close = cx.entity().downgrade();
        let talking = self.talking.read(cx);
        let icon = match inspected {
            Inspected::Talking { rows, .. } if !rows.is_empty() => talking.icon(&rows[0], app_icon::TITLE),
            _ => program_icon(
                inspected.name(),
                inspected.named(),
                None,
                &talking.icons,
                app_icon::TITLE,
            ),
        };
        let body = sections().child(title(
            icon,
            inspected.name().to_owned(),
            self.identity(inspected),
            move |_, cx| {
                close.update(cx, |this, cx| this.deselect(cx)).ok();
            },
            cx,
        ));
        match inspected {
            Inspected::Talking { key, rows, gone } => self.about_rows(body, *key, rows, *gone, inspected, cx),
            Inspected::Port { port, gone } => self.about_port(body, port, *gone, inspected, cx),
        }
        .into_any_element()
    }

    fn identity(&self, inspected: &Inspected) -> String {
        let rows = match inspected {
            Inspected::Port { port, .. } => {
                return port
                    .holder
                    .as_ref()
                    .map_or_else(|| "No program to show".into(), |h| format!("PID {}", h.pid));
            }
            Inspected::Talking { rows, .. } => rows,
        };
        let pids: BTreeSet<u32> = rows.iter().filter_map(|r| r.c.pid).collect();
        match (pids.len(), inspected.named()) {
            (0, _) if rows.iter().any(|r| r.past.is_some()) => {
                let exe = rows[0].past.as_ref().and_then(|p| p.exe.clone());
                exe.unwrap_or_else(|| "Its program is not known".into())
            }
            (0, Named::Unit) => "Service; its program is not known".into(),
            (0, _) => "Its program is not known".into(),
            (1, _) => format!("PID {}", pids.first().expect("one")),
            (n, _) => format!("{n} processes"),
        }
    }

    fn unknown_program(&self, row: &Row) -> Option<String> {
        if row.named == Named::Process {
            return None;
        }
        Some(match &self.unseen {
            _ if row.c.user.is_none() => {
                "Its program has already let go of it; the kernel is finishing the connection.".into()
            }
            Some(why) => format!("Its program cannot be seen: {why}."),
            None => "No program could be matched to it; it may have just ended.".into(),
        })
    }

    fn about_rows(
        &self,
        body: Div,
        key: Key,
        rows: &[Row],
        gone: bool,
        inspected: &Inspected,
        cx: &Context<Self>,
    ) -> Div {
        let t = theme(cx);
        let Some(first) = rows.first() else { return body };
        if first.past.is_some() {
            return self
                .about_past(body, key, rows, cx)
                .child(self.links(inspected, first.c.unit.as_deref()))
                .children(self.siblings(key, first, cx));
        }
        let now = self.talking.read(cx).model.now;
        let sum = Sum::of(rows.iter());
        let oldest = rows.iter().min_by_key(|r| r.seen).unwrap_or(first);
        let single = rows.len() == 1;
        let at = open_for(oldest.seen, oldest.before, now);
        let line = match key {
            _ if gone => state_line(Tone::Quiet.colour(t), "Closed", "its last values are shown", "", cx),
            _ if single => state_line(
                tone(first.phase).colour(t),
                first.phase.label(),
                format!(
                    "{}, {}",
                    first.c.proto.name().to_uppercase(),
                    match first.c.direction {
                        Direction::Unknown => "direction unclear".into(),
                        d => direction_label(d).to_lowercase(),
                    }
                ),
                at,
                cx,
            ),
            _ => {
                let addresses = plural(sum.remotes, "address", "addresses");
                let word = plural(rows.len(), "connection", "connections");
                state_line(Tone::Good.colour(t), word, addresses, at, cx)
            }
        };
        let kv = |label: &'static str, value: String| fact(label, value, LABEL, cx);
        let counted = |v: Option<u64>| v.map_or_else(|| "Not counted for UDP".into(), |v| bytes(v as f64));
        let c = &first.c;
        let remote = (single || !matches!(key, Key::App(_))).then(|| self.remote_card(first, single, cx));
        let facts = facts_card(cx)
            .child(kv("User", first.user()))
            .children(c.unit.as_deref().map(|u| {
                let label = if u.ends_with(".service") { "Service" } else { "Unit" };
                kv(label, unescape(u))
            }))
            .child(kv("Received", counted(sum.received)))
            .child(kv("Sent", counted(sum.sent)))
            .when(single, |d| {
                let meaning = state_meaning(&c.state);
                d.children(c.rtt_us.map(|us| kv("Round trip", round_trip(us))))
                    .children(c.retransmits.map(|n| kv("Resent", format!("{n} packets"))))
                    .when(c.proto == Proto::Tcp, |d| {
                        d.child(kv("State", format!("{} · {meaning}", c.state)))
                    })
            })
            .when(single && c.direction == Direction::Unknown, |d| {
                d.child(kv(
                    "Direction",
                    "Unclear: both ends use a port that something listens on".into(),
                ))
            });
        let mixed = (sum.uncounted > 0 && sum.uncounted < rows.len()).then(|| {
            caption(
                format!(
                    "Without {} over UDP, whose bytes the kernel does not count.",
                    plural(sum.uncounted, "connection", "connections")
                ),
                cx,
            )
        });
        body.child(line)
            .children(self.unknown_program(first).map(|why| caption(why, cx)))
            .children(remote)
            .child(div().flex().flex_col().gap(rem_px(6.)).child(facts).children(mixed))
            .children((sum.uncounted < rows.len()).then(|| self.rate_chart(key, now, cx)))
            .children(self.why_section(inspected, cx))
            .child(self.links(inspected, c.unit.as_deref()))
            .children(self.siblings(key, first, cx))
    }

    pub(super) fn remote_card(&self, row: &Row, single: bool, cx: &Context<Self>) -> Div {
        let address = row.c.remote.addr;
        let kv = |label: &'static str, value: String| fact(label, value, LABEL, cx);
        let port = |port: u16| match service(row.c.proto, port) {
            Some(name) => format!("{port} · {name}"),
            None => port.to_string(),
        };
        let far = place(row) == Network::Internet.label();
        let owners = self.talking.read(cx).model.owners();
        let owner = owners.filter(|_| far).map(|o| match o.owner(address) {
            Some(o) => format!("{} · AS{}", o.name, o.number),
            None => "Not in the table of network owners".into(),
        });
        let name = match self.names.get(&address) {
            None => actions()
                .child(
                    action("connection-name", IconName::Globe, "Look up name")
                        .tooltip("Asks your DNS server which name this address has")
                        .on_click(cx.listener(move |this, _, _, cx| this.look_up(address, cx))),
                )
                .when(far && owners.is_none(), |d| {
                    d.child(
                        action("connection-owners", IconName::Building2, "Name its owner…")
                            .tooltip("Whose network an address is in, from a file on this machine. Opens Settings")
                            .on_click(|_, _, cx| settings::open_connections(cx)),
                    )
                })
                .into_any_element(),
            Some(answer) => {
                let text = match answer {
                    None => "Asking…".to_owned(),
                    Some(Ok(Some(name))) => name.clone(),
                    Some(Ok(None)) => "DNS has no name for it".into(),
                    Some(Err(e)) => format!("Could not be asked: {e}"),
                };
                kv("Name", text).into_any_element()
            }
        };
        facts_card(cx)
            .child(copyable(
                "copy-remote",
                "Remote address",
                Some(address.to_string()),
                "",
                cx,
            ))
            .child(kv("Where", place(row).into()))
            .children(owner.map(|o| kv("Owner", o)))
            .children((single && row.past.is_some()).then(|| {
                let label = match row.c.direction {
                    Direction::In => "Port here",
                    _ => "Port",
                };
                kv(
                    label,
                    format!("{} {}", row.c.proto.name().to_uppercase(), port(row.c.remote.port)),
                )
            }))
            .when(single && row.past.is_none(), |d| {
                d.child(kv("Port", port(row.c.remote.port))).child(kv("From here", {
                    let local = endpoint(row.c.local);
                    match (row.c.direction, service(row.c.proto, row.c.local.port)) {
                        (Direction::In, Some(name)) => format!("{local} · {name}"),
                        _ => local,
                    }
                }))
            })
            .child(name)
    }

    fn rate_chart(&self, key: Key, now: f64, cx: &Context<Self>) -> Div {
        let t = theme(cx);
        let (down, up) = self.talking.read(cx).model.trail(key);
        let step = refresh_interval().as_secs_f64();
        let chart = TrendChart::new(self.chart.clone(), self.version, (now - TRAIL_S, now), step, step * 2.5)
            .relative_axis()
            .y(YScale::Zero)
            .unit(Unit::BytesPerSec)
            .height(px(CHART_HEIGHT))
            .line(down, t.green, "Down")
            .line(up, t.red, "Up");
        let legend = div()
            .flex()
            .flex_row()
            .gap(rem_px(10.))
            .text_size(t.body)
            .text_color(t.text_secondary)
            .child(status(t.green, "Down"))
            .child(status(t.red, "Up"));
        chart_section(
            IconName::ChartLine,
            "Traffic",
            chart,
            Some(legend.into_any_element()),
            "Measured while this page is open.",
            cx,
        )
    }

    fn why_section(&self, inspected: &Inspected, cx: &Context<Self>) -> Option<Div> {
        let t = theme(cx);
        let process = inspected.process()?;
        let why = self.why.as_ref().filter(|(p, _)| *p == process)?.1.as_ref();
        let section = section(IconName::Waypoints, "Why it's running", cx);
        Some(match why {
            None => section.child(caption("Reading…", cx)),
            Some(why) => section
                .child(div().text_size(t.body).child(why.sentence.clone()))
                .children(why.facts.iter().map(|f| caption(f.clone(), cx))),
        })
    }

    fn links(&self, inspected: &Inspected, unit: Option<&str>) -> Div {
        let process = inspected.process();
        let why = self.why.as_ref().and_then(|(_, why)| why.as_ref());
        let known = why.and_then(|w| Some((w.actions.unit.clone()?, w.actions.user)));
        // without its process nothing says whose manager runs it, and those we cannot see are the system's
        let unit = known.or_else(|| unit.filter(|_| process.is_none()).map(|u| (u.to_owned(), false)));
        let go = |tab: Tab, subject: Subject| {
            let link = Link::from(subject);
            move |_: &gpui::ClickEvent, _: &mut gpui::Window, cx: &mut gpui::App| {
                navigate(tab, View::Main, link.clone(), cx)
            }
        };
        let logs = match (&unit, process) {
            (Some((name, _)), _) => Some(unit_logs_query(name)),
            (None, Some((pid, _))) => Some(format!("pid:{pid}")),
            _ => None,
        };
        let service = unit.filter(|(name, _)| name.ends_with(".service")).map(|(name, user)| {
            action("connection-service", IconName::Layers, "Service")
                .on_click(go(Tab::Services, Subject::Unit { name, user }))
        });
        let stuck = match inspected {
            Inspected::Talking { rows, gone: false, .. } => rows.iter().find(|r| r.phase == Phase::Connecting),
            _ => None,
        };
        actions()
            .children(stuck.map(|r| ask::action("connection-ask", asked_of(r), None)))
            .children(process.map(|instance| {
                let comm = inspected.name().to_owned();
                let subject = Subject::Process {
                    comm,
                    instance: Some(instance),
                };
                action("connection-process", IconName::List, "Process").on_click(go(Tab::Processes, subject))
            }))
            .children(service)
            .children(logs.map(|query| {
                action("connection-logs", IconName::FileText, "Logs").on_click(go(Tab::Logs, Subject::LogQuery(query)))
            }))
    }

    fn siblings(&self, key: Key, of: &Row, cx: &Context<Self>) -> Option<Div> {
        let mut rows: Vec<&Row> = self.current().read(cx).model.covered(Key::App(of.app)).collect();
        if rows.len() < 2 {
            return None;
        }
        rows.sort_by_key(|r| (std::cmp::Reverse(r.total()), r.id().0));
        let more = rows.len().saturating_sub(LISTED);
        let lines = rows.into_iter().take(LISTED).enumerate().map(|(i, r)| {
            let (id, here) = (r.id(), key == Key::Connection(r.id()));
            let value = r.total().map_or_else(|| "UDP".into(), |n| bytes(n as f64));
            let folded = r.past.as_ref().is_some_and(|p| p.folded);
            let far = match r.c.direction {
                _ if folded => "Further addresses".into(),
                Direction::In | Direction::Unknown if r.past.is_some() => r.c.remote.addr.to_string(),
                _ => endpoint(r.c.remote),
            };
            peer(("connection-sibling", i), far, value, here, cx)
                .cursor_pointer()
                .on_click(cx.listener(move |this, _, _, cx| this.select(id, cx)))
        });
        Some(
            section(IconName::ArrowLeftRight, "All its connections", cx)
                .child(facts_card(cx).children(lines))
                .when(more > 0, |d| {
                    d.child(caption(
                        format!(
                            "And {} more, listed when you filter by its name.",
                            thousands(more as i64)
                        ),
                        cx,
                    ))
                }),
        )
    }

    fn about_port(&self, body: Div, port: &Port, gone: bool, inspected: &Inspected, cx: &Context<Self>) -> Div {
        let t = theme(cx);
        let now = self.talking.read(cx).model.now;
        let kv = |label: &'static str, value: String| fact(label, value, LABEL, cx);
        let proto = port.proto.name().to_uppercase();
        let (tone, word) = match (gone, port.proto) {
            (true, _) => (Tone::Quiet, "Closed"),
            (false, Proto::Tcp) => (Tone::Good, "Listening"),
            (false, Proto::Udp) => (Tone::Good, "Can receive"),
        };
        let addresses: Vec<String> = port.addresses.iter().map(IpAddr::to_string).collect();
        let facts = facts_card(cx)
            .children(service(port.proto, port.port).map(|s| kv("Usual use", s.into())))
            .child(kv("Reachable", port.reach_label()))
            .child(kv("Bound to", addresses.join(", ")))
            .child(kv("User", port.user.clone()));
        let firewall = (port.reach() != super::Reach::Machine)
            .then(|| caption("A firewall may still keep others out; that is not read here.", cx));
        let udp = (port.proto == Proto::Udp).then(|| {
            caption(
                "A program also opens a UDP port to send and wait for answers, so this need not be a service.",
                cx,
            )
        });
        let clients = section(IconName::ArrowLeftRight, "Connected now", cx).child(if port.clients.is_empty() {
            caption(
                if port.proto == Proto::Udp {
                    "UDP has no connections to count here."
                } else {
                    "Nobody."
                },
                cx,
            )
        } else {
            let lines = port.clients.iter().take(LISTED).enumerate();
            let more = port.clients.len().saturating_sub(LISTED);
            facts_card(cx)
                .children(lines.map(|(i, c)| {
                    let open = open_for(c.seen, c.before, now);
                    peer(("port-client", i), c.label(), open, false, cx)
                }))
                .when(more > 0, |d| {
                    d.child(caption(format!("And {} more.", thousands(more as i64)), cx))
                })
        });
        body.child(state_line(
            tone.colour(t),
            word,
            format!("{proto} port {}", port.port),
            "",
            cx,
        ))
        .children(port.note.clone().map(|n| caption(n, cx)))
        .child(
            div()
                .flex()
                .flex_col()
                .gap(rem_px(6.))
                .child(facts)
                .children(firewall)
                .children(udp),
        )
        .when(port.proto == Proto::Tcp, |d| d.child(clients))
        .children(self.why_section(inspected, cx))
        .child(self.links(inspected, None))
    }
}

fn peer(id: (&'static str, usize), remote: String, value: String, here: bool, cx: &gpui::App) -> gpui::Stateful<Div> {
    let t = theme(cx);
    div()
        .id(id)
        .flex()
        .flex_row()
        .gap(rem_px(8.))
        .text_size(t.body)
        .font_features(t.numbers.clone())
        .when(here, |d| d.font_weight(t.weight_semibold))
        .hover(|d| d.text_color(t.ink(t.blue)))
        .child(div().flex_1().min_w_0().truncate().child(remote))
        .child(div().flex_shrink_0().text_color(t.text_secondary).child(value))
}
