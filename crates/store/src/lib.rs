mod codec;
mod convert;
mod erase;
mod pack;
mod read;
mod rows;

pub use codec::{decode, encode};
pub use convert::{convert_step, converting, set_aside};
pub use erase::{Erase, Step, strike_packed, strike_recent};
pub use pack::{ROWS_A_STEP, add_quarters, append, oldest_span, oldest_time, pack_step, prune, set_alive, stored};
pub use read::{Ids, Reader};
pub use rows::{Cell, Readings, merge};

use anyhow::{Result, bail};
use rusqlite::Connection;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Kind {
    Points,
    Minute,
    Quarter,
    ProcPoints,
    ProcMinute,
    Alive,
}

pub const KINDS: [Kind; 5] = [
    Kind::Points,
    Kind::Minute,
    Kind::Quarter,
    Kind::ProcPoints,
    Kind::ProcMinute,
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Column {
    Int,
    Real,
    /// Never above column `.0` in the same row.
    Below(usize),
    /// An average over column `count` readings, never above column `max`.
    Mean {
        count: usize,
        max: Option<usize>,
    },
}

pub(crate) struct Shape {
    pub plain: &'static str,
    pub packed: &'static str,
    pub key: &'static str,
    /// In the order they are stored in a block, which a reference to an earlier column needs.
    pub columns: &'static [(&'static str, Column)],
    pub span: i64,
    /// Whether two rows of the same time add up, rather than the later one replacing the earlier.
    pub adds: bool,
}

pub mod minute {
    pub const COUNT: usize = 0;
    pub const MAX: usize = 1;
    pub const MIN: usize = 2;
    pub const AVG: usize = 3;
}

pub mod proc {
    pub const CPU: usize = 0;
    pub const RSS: usize = 1;
    pub const THREADS: usize = 2;
    pub const FDS: usize = 3;
    pub const READ: usize = 4;
    pub const WRITE: usize = 5;
}

pub mod proc_minute {
    pub const COUNT: usize = 0;
    pub const CPU_MAX: usize = 1;
    pub const CPU_AVG: usize = 2;
    pub const RSS_MAX: usize = 3;
    pub const RSS_AVG: usize = 4;
    pub const THREADS_MAX: usize = 5;
    pub const FDS_MAX: usize = 6;
    pub const READ_AVG: usize = 7;
    pub const WRITE_AVG: usize = 8;
}

const ROLLUP: &[(&str, Column)] = &[
    ("count", Column::Int),
    ("max", Column::Real),
    ("min", Column::Below(minute::MAX)),
    (
        "avg",
        Column::Mean {
            count: minute::COUNT,
            max: Some(minute::MAX),
        },
    ),
];

impl Kind {
    pub(crate) fn shape(self) -> &'static Shape {
        match self {
            Self::Points => &Shape {
                plain: "points",
                packed: "packed_points",
                key: "series_id",
                columns: &[("value", Column::Real)],
                span: 3600,
                adds: false,
            },
            Self::Minute => &Shape {
                plain: "rollup_1m",
                packed: "packed_rollup_1m",
                key: "series_id",
                columns: ROLLUP,
                span: 6 * 3600,
                adds: true,
            },
            Self::Quarter => &Shape {
                plain: "rollup_15m",
                packed: "packed_rollup_15m",
                key: "series_id",
                columns: ROLLUP,
                span: 86400,
                adds: true,
            },
            Self::ProcPoints => &Shape {
                plain: "proc_points",
                packed: "packed_proc_points",
                key: "proc_id",
                columns: &[
                    ("cpu_pct", Column::Real),
                    ("rss_bytes", Column::Int),
                    ("threads", Column::Int),
                    ("fds", Column::Int),
                    ("read_bps", Column::Real),
                    ("write_bps", Column::Real),
                ],
                span: 3600,
                adds: false,
            },
            Self::ProcMinute => &Shape {
                plain: "proc_rollup_1m",
                packed: "packed_proc_rollup_1m",
                key: "proc_id",
                columns: &[
                    ("count", Column::Int),
                    ("cpu_max", Column::Real),
                    (
                        "cpu_avg",
                        Column::Mean {
                            count: proc_minute::COUNT,
                            max: Some(proc_minute::CPU_MAX),
                        },
                    ),
                    ("rss_max", Column::Int),
                    (
                        "rss_avg",
                        Column::Mean {
                            count: proc_minute::COUNT,
                            max: Some(proc_minute::RSS_MAX),
                        },
                    ),
                    ("threads_max", Column::Int),
                    ("fds_max", Column::Int),
                    (
                        "read_bps_avg",
                        Column::Mean {
                            count: proc_minute::COUNT,
                            max: None,
                        },
                    ),
                    (
                        "write_bps_avg",
                        Column::Mean {
                            count: proc_minute::COUNT,
                            max: None,
                        },
                    ),
                ],
                span: 6 * 3600,
                adds: false,
            },
            Self::Alive => &Shape {
                plain: "",
                packed: "",
                key: "",
                columns: &[],
                span: 3600,
                adds: false,
            },
        }
    }

    pub(crate) fn number(self) -> u8 {
        self as u8
    }

    pub(crate) fn slot(self, t: i64) -> i64 {
        t.div_euclid(self.shape().span)
    }
}

/// Series or processes to a block: few enough to read one alone, enough for their likeness to compress.
pub(crate) const GROUP: i64 = 16;

pub(crate) fn group(id: i64) -> i64 {
    id.div_euclid(GROUP)
}

/// Orders blocks by time, so that new ones are appended and old ones deleted together.
pub(crate) fn block_key(slot: i64, group: i64) -> i64 {
    slot.saturating_mul(1 << 32).saturating_add(group)
}

pub(crate) fn split_key(key: i64) -> (i64, i64) {
    (key >> 32, key & 0xffff_ffff)
}

pub(crate) const TABLES: &str = "
CREATE TABLE IF NOT EXISTS recent (
    n INTEGER PRIMARY KEY, kind INTEGER NOT NULL, first_t INTEGER NOT NULL, last_t INTEGER NOT NULL,
    data BLOB NOT NULL);
CREATE TABLE IF NOT EXISTS packed_points (key INTEGER PRIMARY KEY, data BLOB NOT NULL);
CREATE TABLE IF NOT EXISTS packed_rollup_1m (key INTEGER PRIMARY KEY, data BLOB NOT NULL);
CREATE TABLE IF NOT EXISTS packed_rollup_15m (key INTEGER PRIMARY KEY, data BLOB NOT NULL);
CREATE TABLE IF NOT EXISTS packed_proc_points (key INTEGER PRIMARY KEY, data BLOB NOT NULL);
CREATE TABLE IF NOT EXISTS packed_proc_rollup_1m (key INTEGER PRIMARY KEY, data BLOB NOT NULL);
CREATE TABLE IF NOT EXISTS packing (
    kind INTEGER PRIMARY KEY, upto_n INTEGER NOT NULL, before_t INTEGER NOT NULL, next_group INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS converting (kind INTEGER PRIMARY KEY, next_key INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS alive (one INTEGER PRIMARY KEY CHECK (one = 1), data BLOB NOT NULL);
";

const VERSION: i64 = 1;

pub fn check_version(conn: &Connection) -> Result<()> {
    let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if version > VERSION {
        bail!("a newer sysman wrote this history; update sysman to read it");
    }
    Ok(())
}
