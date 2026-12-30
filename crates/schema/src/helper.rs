use std::collections::BTreeMap;
use std::net::IpAddr;

use serde::{Deserialize, Serialize};

use crate::connections::{Direction, Proto};

/// Whether the privileged helper is reachable, as seen by sysmand.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Helper {
    /// `running`, `stopped` (no socket: not enabled or not installed) or `error`.
    pub state: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// `rapl`, `proc_io`, `smart`, `net` → whether that source works on this machine. `proc_io` also covers
    /// `sockets` and `connections`, which read the same `/proc/<pid>/fd` under the same permission. `flows` is
    /// absent until the first `flows` request, which starts it.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub features: BTreeMap<String, bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// A request to `sysman-helper`, one JSON object per line.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "lowercase")]
pub enum Request {
    Status,
    Read,
    Sockets,
    Connections,
    Flows,
    Startup,
}

/// The helper's answer to `status`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Status {
    pub version: String,
    /// Same keys as [`Helper::features`].
    pub features: BTreeMap<String, bool>,
    /// Feature → why it is off or partial.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub errors: BTreeMap<String, String>,
}

/// The helper's answer to `read`: cumulative counters; rates are computed by the reader.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Reading {
    /// Keyed by powercap zone directory (`intel-rapl:0`).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub rapl: BTreeMap<String, RaplZone>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub processes: Vec<ProcCounters>,
    /// Keyed by block device name, as in `storage.smart`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub smart: BTreeMap<String, crate::storage::Smart>,
}

/// The helper's answer to `sockets`, inodes of listening sockets, and to `connections`, inodes of connected ones;
/// never the other kind, a unix socket or another open file.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Sockets {
    /// Only processes holding at least one such socket.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub processes: Vec<ProcSockets>,
    /// How many inodes there were, a shared one counted for each holder; only when `connections` was cut.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total: Option<u64>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ProcSockets {
    pub pid: u32,
    /// As in [`ProcCounters::start_ticks`].
    pub start_ticks: u64,
    /// The `N` of each `socket:[N]` link in `/proc/<pid>/fd` whose socket is, in PID 1's network namespace, listening
    /// TCP or bound, unconnected UDP (`sockets`) or TCP or UDP with a remote peer (`connections`); sorted, each once.
    pub inodes: Vec<u64>,
}

/// The helper's answer to `flows`: who talked to whom, loopback excluded, in every network namespace. Counting starts
/// with the helper's first `flows` request; a TCP connection older than that is never in it.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Flows {
    /// At most 16,384; one of the least recently used makes room for a new one.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub flows: Vec<Flow>,
    /// Flows dropped to make room since counting started. What one counted after it was last read is lost.
    pub evicted: u64,
}

/// Counters of one process, user, protocol, direction, remote and service port since `since_ns`. They outlive the
/// process, and any number of clients may read them.
///
/// A dropped flow that is used again starts from zero with a new `since_ns`. A reader therefore adds the difference to
/// what it last saw only while `since_ns` is the same, and the whole value when it is not; that also covers a restart
/// of the helper.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Flow {
    /// The process that connected or accepted (TCP), or that sent or received (UDP).
    pub pid: u32,
    /// As in [`ProcCounters::start_ticks`].
    pub start_ticks: u64,
    /// The process's name when the flow was first seen; it may have exited since.
    pub comm: String,
    pub uid: u32,
    pub proto: Proto,
    /// Never `unknown`. UDP is `in` only on a port the program chose itself, with a peer that was seen to speak first.
    pub direction: Direction,
    /// Unspecified (`0.0.0.0` or `::`) for UDP received by a program that did not ask who sent it.
    pub remote: IpAddr,
    /// The remote port of an outgoing flow and the local port of an incoming one.
    pub port: u16,
    /// TCP connections made or accepted, `failed` included; 0 for UDP, which has none.
    pub connections: u64,
    /// Those that have ended. Bytes of a TCP connection are added when it ends, so with fewer `closed` than
    /// `connections` some are still to come, or in rare cases were missed.
    pub closed: u64,
    /// Those that ended before the remote answered: refused, timed out, or given up by the program.
    pub failed: u64,
    pub rx_bytes: u64,
    pub tx_bytes: u64,
    /// When this flow's counters started from zero, in nanoseconds on the kernel's monotonic clock.
    pub since_ns: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RaplZone {
    /// The zone's own name (`package-0`, `core`).
    pub name: String,
    pub energy_uj: u64,
    /// `energy_uj` wraps to zero after this value.
    pub max_energy_range_uj: u64,
}

/// Cumulative counters of one process instance; a field is absent when its source is off or unreadable.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ProcCounters {
    pub pid: u32,
    /// Field 22 of `/proc/<pid>/stat`: clock ticks after boot. With `pid` it identifies the instance.
    pub start_ticks: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub read_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub write_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fds: Option<u64>,
    /// TCP and UDP bytes, loopback excluded, since the helper started.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub net_rx_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub net_tx_bytes: Option<u64>,
}
