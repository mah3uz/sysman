use std::net::{IpAddr, SocketAddr};

use gpui::{App, Div, InteractiveElement, ParentElement, SharedString, StatefulInteractiveElement, Styled, div};
use gpui_component::tooltip::Tooltip;
use schema::listeners::{Listener, Protocol};

use crate::ui::theme::{rem_px, theme};
use crate::ui::widgets::inspector::facts_card;

/// A bound UDP socket is often a client's (DNS, QUIC), so it is not called a service.
pub fn reach(protocol: Protocol, address: IpAddr) -> &'static str {
    if address.to_canonical().is_loopback() {
        "this machine only"
    } else if is_tcp(protocol) {
        "reachable from the network"
    } else {
        "can receive from the network"
    }
}

pub fn is_tcp(protocol: Protocol) -> bool {
    matches!(protocol, Protocol::Tcp | Protocol::Tcp6)
}

/// By port; sockets that read the same (one per interface, or IPv4 in both tables) are listed once.
pub fn in_order(held: &mut Vec<&Listener>) {
    held.sort_by_key(|s| (s.port, !is_tcp(s.protocol), s.address));
    held.dedup_by_key(|s| (s.port, is_tcp(s.protocol), s.address));
}

pub fn sockets(held: Vec<&Listener>, cx: &App) -> Div {
    let rows = held.into_iter().map(|s| {
        let protocol = if is_tcp(s.protocol) { "TCP" } else { "UDP" };
        let address = SocketAddr::new(s.address, s.port).to_string();
        socket(protocol, address, reach(s.protocol, s.address), cx)
    });
    facts_card(cx).children(rows)
}

pub fn socket(kind: impl Into<SharedString>, address: impl Into<SharedString>, note: &'static str, cx: &App) -> Div {
    let t = theme(cx);
    let address = address.into();
    let tip = address.clone();
    div()
        .flex()
        .flex_row()
        .items_baseline()
        .gap(rem_px(8.))
        .text_size(t.caption)
        .child(
            div()
                .min_w(rem_px(30.))
                .flex_shrink_0()
                .text_color(t.text_secondary)
                .child(kind.into()),
        )
        .child(
            div()
                .id(gpui::ElementId::Name(format!("socket-{address}").into()))
                .flex_1()
                .min_w_0()
                .truncate()
                .font_family(t.mono.clone())
                .child(address)
                .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx)),
        )
        .child(div().flex_shrink_0().text_color(t.text_secondary).child(note))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loopback_stays_on_this_machine_and_udp_is_never_called_a_service() {
        let ip = |s: &str| s.parse::<IpAddr>().unwrap();
        for local in ["127.0.0.1", "127.0.0.53", "::1", "::ffff:127.0.0.1"] {
            assert_eq!(reach(Protocol::Tcp6, ip(local)), "this machine only", "{local}");
            assert_eq!(reach(Protocol::Udp6, ip(local)), "this machine only", "{local}");
        }
        for open in ["0.0.0.0", "::", "192.168.1.5", "::ffff:192.168.1.5", "fe80::1"] {
            assert_eq!(reach(Protocol::Tcp, ip(open)), "reachable from the network", "{open}");
        }
        // a DNS or QUIC client's ephemeral socket is bound like a server's: say only what the address allows
        assert_eq!(reach(Protocol::Udp, ip("0.0.0.0")), "can receive from the network");
    }
}
