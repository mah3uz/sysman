use std::net::Ipv6Addr;
use std::sync::atomic::{AtomicU64, Ordering};

use anyhow::{Context, Result};
use libbpf_rs::{Link, MapCore, MapFlags, MapHandle, MapType, Object, ObjectBuilder, OpenObject};
use schema::connections::{Direction, Proto};
use schema::helper::Flow;

use crate::net::{self, Hook};

const OBJECT: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/flows.bpf.o"));

const MAX_FLOWS: u32 = 16_384;
// The kernel's LRU map sets up to 128 free entries aside for each CPU, and evicts while they lie unused.
const SPARE_PER_CPU: u32 = 128;

const TCP: &str = "TCP connections not counted";
const TCP_IN: &str = "incoming TCP connections not counted";
const UDP_IN: &str = "UDP receive not counted";
const UDP6_IN: &str = "UDP over IPv6 receive not counted";

const TCP_STATE: &str = "tcp_state";

const HOOKS: &[Hook] = &[
    Hook {
        prog: TCP_STATE,
        kernel: None,
        lost: TCP,
    },
    Hook {
        prog: "tcp_accept_exit",
        kernel: Some(("inet_csk_accept", 2)),
        lost: TCP_IN,
    },
    Hook {
        prog: "tcp_accept_flags_exit",
        kernel: Some(("inet_csk_accept", 4)),
        lost: TCP_IN,
    },
    Hook {
        prog: "flow_udp_sendmsg_exit",
        kernel: Some(("udp_sendmsg", 3)),
        lost: "UDP send not counted",
    },
    Hook {
        prog: "flow_udpv6_sendmsg_exit",
        kernel: Some(("udpv6_sendmsg", 3)),
        lost: "UDP over IPv6 send not counted",
    },
    Hook {
        prog: "flow_udp_recvmsg_exit",
        kernel: Some(("udp_recvmsg", 4)),
        lost: UDP_IN,
    },
    Hook {
        prog: "flow_udp_recvmsg_addr_len_exit",
        kernel: Some(("udp_recvmsg", 5)),
        lost: UDP_IN,
    },
    Hook {
        prog: "flow_udp_recvmsg_noblock_exit",
        kernel: Some(("udp_recvmsg", 6)),
        lost: UDP_IN,
    },
    Hook {
        prog: "flow_udpv6_recvmsg_exit",
        kernel: Some(("udpv6_recvmsg", 4)),
        lost: UDP6_IN,
    },
    Hook {
        prog: "flow_udpv6_recvmsg_addr_len_exit",
        kernel: Some(("udpv6_recvmsg", 5)),
        lost: UDP6_IN,
    },
    Hook {
        prog: "flow_udpv6_recvmsg_noblock_exit",
        kernel: Some(("udpv6_recvmsg", 6)),
        lost: UDP6_IN,
    },
];

pub struct Flows {
    flows: MapHandle,
    created: MapHandle,
    capacity: u32,
    evicted: AtomicU64,
    ticks_per_second: u64,
    pub missing: Option<String>,
    _links: Vec<Link>,
    _object: Object,
}

impl Flows {
    pub fn load() -> Result<Self> {
        let btf = libbpf_rs::Btf::from_vmlinux().context("reading the kernel's BTF")?;
        let (mut enabled, mut why) = net::choose(HOOKS, &net::arities(HOOKS, &btf));
        let cpus = libbpf_rs::num_possible_cpus().context("counting the CPUs")?;
        let capacity = capacity(cpus);
        let object = match load(&enabled, capacity) {
            Ok(object) => object,
            Err(e) => {
                net::keep_loadable(HOOKS, &mut enabled, &mut why, |prog| load(&[prog], capacity).map(drop));
                if enabled.is_empty() {
                    return Err(e);
                }
                load(&enabled, capacity)?
            }
        };
        // First, and alone: what is accepted while closes go unseen would never leave the table of open connections.
        let state: Vec<_> = enabled.iter().copied().filter(|&p| p == TCP_STATE).collect();
        let mut links = net::attach(&object, HOOKS, &state, &mut why);
        let tcp = !links.is_empty();
        enabled.retain(|&p| p != TCP_STATE && (tcp || !p.starts_with("tcp_accept")));
        links.extend(net::attach(&object, HOOKS, &enabled, &mut why));
        if links.is_empty() {
            anyhow::bail!(net::describe(&why));
        }
        let map = |name: &str| -> Result<MapHandle> {
            let map = object.maps().find(|m| m.name() == name);
            Ok(MapHandle::try_from(&map.with_context(|| format!("no map {name}"))?)?)
        };
        // SAFETY: sysconf only reads a constant of the running system.
        let ticks_per_second = unsafe { libc::sysconf(libc::_SC_CLK_TCK) };
        Ok(Self {
            flows: map("flows")?,
            created: map("created")?,
            capacity,
            evicted: AtomicU64::new(0),
            ticks_per_second: u64::try_from(ticks_per_second).context("clock ticks per second")?,
            missing: (!why.is_empty()).then(|| net::describe(&why)),
            _links: links,
            _object: object,
        })
    }

    pub fn read(&self) -> Result<schema::helper::Flows> {
        // read first, so a flow created meanwhile is never taken for a dropped one
        let created = self
            .created
            .lookup(&0u32.to_ne_bytes(), MapFlags::ANY)?
            .and_then(|v| Some(u64::from_ne_bytes(v.try_into().ok()?)))
            .context("reading the number of flows")?;
        // one batch of the map's full size, because the iterator takes a shorter one for the last
        let flows: Vec<Flow> = self
            .flows
            .lookup_batch(self.capacity, MapFlags::ANY, MapFlags::ANY)?
            .filter_map(|(k, v)| parse_flow(&k, &v, self.ticks_per_second))
            .collect();
        // nothing deletes a flow, so an empty table that had some is one the iterator could not read
        anyhow::ensure!(created == 0 || !flows.is_empty(), "the kernel did not return the flows");
        let gone = created.saturating_sub(flows.len() as u64);
        let evicted = self.evicted.fetch_max(gone, Ordering::Relaxed).max(gone);
        Ok(schema::helper::Flows { flows, evicted })
    }
}

fn capacity(cpus: usize) -> u32 {
    MAX_FLOWS + SPARE_PER_CPU * cpus as u32
}

fn load(enabled: &[&str], capacity: u32) -> Result<Object> {
    open(enabled, capacity)?.load().context("loading")
}

fn open(enabled: &[&str], capacity: u32) -> Result<OpenObject> {
    let mut open = ObjectBuilder::default().open_memory(OBJECT).context("opening")?;
    for mut prog in open.progs_mut() {
        let on = prog.name().to_str().is_some_and(|name| enabled.contains(&name));
        prog.set_autoload(on);
    }
    for mut map in open.maps_mut().filter(|m| m.map_type() == MapType::LruHash) {
        map.set_max_entries(capacity).context("sizing the maps")?;
    }
    Ok(open)
}

fn parse_flow(k: &[u8], v: &[u8], ticks_per_second: u64) -> Option<Flow> {
    let key_u32 = |at: usize| Some(u32::from_ne_bytes(k.get(at..at + 4)?.try_into().ok()?));
    let count = |i: usize| Some(u64::from_ne_bytes(v.get(i * 8..i * 8 + 8)?.try_into().ok()?));
    let start_ns = u64::from_ne_bytes(k.get(0..8)?.try_into().ok()?);
    let remote: [u8; 16] = k.get(16..32)?.try_into().ok()?;
    let comm = v.get(48..64)?.split(|&b| b == 0).next()?;
    Some(Flow {
        pid: key_u32(8)?,
        // as the kernel rounds it for /proc/<pid>/stat
        start_ticks: start_ns / (1_000_000_000 / ticks_per_second),
        comm: String::from_utf8_lossy(comm).into_owned(),
        uid: key_u32(12)?,
        proto: match k.get(34)? {
            6 => Proto::Tcp,
            17 => Proto::Udp,
            _ => return None,
        },
        direction: if *k.get(35)? == 0 {
            Direction::Out
        } else {
            Direction::In
        },
        remote: Ipv6Addr::from(remote).to_canonical(),
        port: u16::from_ne_bytes(k.get(32..34)?.try_into().ok()?),
        connections: count(1)?,
        closed: count(2)?,
        failed: count(3)?,
        rx_bytes: count(4)?,
        tx_bytes: count(5)?,
        since_ns: count(0)?,
    })
}

#[cfg(test)]
mod tests {
    use std::collections::{HashMap, HashSet};

    use super::*;

    fn kernel(accept: usize, recvmsg: usize) -> HashMap<&'static str, usize> {
        HashMap::from([
            ("inet_csk_accept", accept),
            ("udp_sendmsg", 3),
            ("udpv6_sendmsg", 3),
            ("udp_recvmsg", recvmsg),
            ("udpv6_recvmsg", recvmsg),
        ])
    }

    #[test]
    fn a_flow_is_read_as_the_program_wrote_it() {
        let mut k = 2_345_678_901u64.to_ne_bytes().to_vec();
        k.extend(812u32.to_ne_bytes());
        k.extend(1000u32.to_ne_bytes());
        k.extend("::ffff:192.0.2.7".parse::<Ipv6Addr>().unwrap().octets());
        k.extend(443u16.to_ne_bytes());
        k.extend([6, 1, 0, 0, 0, 0]);
        let mut v: Vec<u8> = [77u64, 5, 4, 3, 2, 1].iter().flat_map(|n| n.to_ne_bytes()).collect();
        v.extend(b"nginx\0\0\0\0\0\0\0\0\0\0\0");
        let flow = Flow {
            pid: 812,
            start_ticks: 234,
            comm: "nginx".into(),
            uid: 1000,
            proto: Proto::Tcp,
            direction: Direction::In,
            remote: "192.0.2.7".parse().unwrap(),
            port: 443,
            connections: 5,
            closed: 4,
            failed: 3,
            rx_bytes: 2,
            tx_bytes: 1,
            since_ns: 77,
        };
        assert_eq!(parse_flow(&k, &v, 100), Some(flow.clone()));
        k[34..36].copy_from_slice(&[17, 0]);
        k[16..32].copy_from_slice(&"2001:db8::1".parse::<Ipv6Addr>().unwrap().octets());
        let udp = Flow {
            proto: Proto::Udp,
            direction: Direction::Out,
            remote: "2001:db8::1".parse().unwrap(),
            ..flow
        };
        assert_eq!(parse_flow(&k, &v, 100), Some(udp));
        assert_eq!(parse_flow(&k[..35], &v, 100), None);
        assert_eq!(parse_flow(&k, &v[..63], 100), None);
    }

    #[test]
    fn one_variant_of_each_hook_follows_the_kernels_argument_count() {
        for (accept, recvmsg, chosen) in [
            (
                2,
                4,
                ["tcp_accept_exit", "flow_udp_recvmsg_exit", "flow_udpv6_recvmsg_exit"],
            ),
            (
                4,
                5,
                [
                    "tcp_accept_flags_exit",
                    "flow_udp_recvmsg_addr_len_exit",
                    "flow_udpv6_recvmsg_addr_len_exit",
                ],
            ),
            (
                4,
                6,
                [
                    "tcp_accept_flags_exit",
                    "flow_udp_recvmsg_noblock_exit",
                    "flow_udpv6_recvmsg_noblock_exit",
                ],
            ),
        ] {
            let (enabled, why) = net::choose(HOOKS, &kernel(accept, recvmsg));
            assert!(why.is_empty(), "{why:?}");
            let variants: Vec<_> = enabled
                .iter()
                .copied()
                .filter(|p| p.contains("accept") || p.contains("recvmsg"))
                .collect();
            assert_eq!(variants, chosen);
            assert!(enabled.contains(&TCP_STATE));
        }
        let (enabled, why) = net::choose(HOOKS, &kernel(3, 4));
        assert_eq!(why[TCP_IN], "inet_csk_accept takes 3 arguments");
        assert_eq!(why.len(), 1, "the rest still counts: {why:?}");
        assert!(enabled.contains(&TCP_STATE) && enabled.contains(&"flow_udp_recvmsg_exit"));
    }

    #[test]
    fn the_object_matches_its_hooks_and_size_and_this_kernel() {
        let mut open = open(&[], capacity(64)).unwrap();
        let progs: HashSet<String> = open
            .progs_mut()
            .map(|p| p.name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(progs, HOOKS.iter().map(|h| h.prog.to_string()).collect());
        for name in ["flows", "conns"] {
            let map = open.maps_mut().find(|m| m.name() == name).unwrap();
            assert_eq!(
                map.max_entries(),
                24_576,
                "{name} holds 16,384 beside what 64 CPUs set aside"
            );
        }

        let btf = libbpf_rs::Btf::from_vmlinux().expect("reading /sys/kernel/btf/vmlinux");
        let (_, why) = net::choose(HOOKS, &net::arities(HOOKS, &btf));
        assert!(why.is_empty(), "{why:?}");
    }
}
