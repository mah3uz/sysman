use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use serde::Deserialize;

use super::Thing;
use crate::data::changes::Changes;

pub type Read<T> = Result<T, String>;

#[derive(Clone, Copy)]
pub struct Stop<'a> {
    pub cancel: &'a AtomicBool,
    pub deadline: Instant,
}

impl Stop<'_> {
    pub fn now(&self) -> bool {
        self.cancel.load(Ordering::Relaxed) || Instant::now() >= self.deadline
    }
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct UnitFact {
    pub name: String,
    pub user: bool,
    pub description: String,
    pub load: String,
    pub active: String,
    pub sub: String,
    pub file_state: Option<String>,
    pub result: Option<String>,
    pub exit_status: Option<i32>,
    pub restarts: u32,
    pub since_us: Option<u64>,
    pub main_pid: Option<u32>,
    pub needs: Vec<String>,
    pub triggered_by: Vec<String>,
    pub one_shot: bool,
    pub skipped: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ProcessFact {
    pub pid: u32,
    pub ppid: u32,
    pub start_time: u64,
    pub name: String,
    pub command: String,
    pub state: String,
    pub cpu_pct: Option<f64>,
    pub memory: u64,
    pub write_bps: Option<u64>,
    pub net_bps: Option<u64>,
    pub mine: bool,
    pub unit: Option<String>,
    pub user_unit: bool,
    pub replaced: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct DeviceFact {
    pub id: String,
    pub label: String,
    pub kind: String,
    pub names: Vec<String>,
    pub driver: Option<String>,
    pub needs_driver: bool,
    pub off: Option<String>,
    pub turn_on: Option<String>,
    pub down: Option<String>,
    pub parent: Option<String>,
    pub node: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct VolumeFact {
    pub mount: String,
    pub total: u64,
    pub used: u64,
    pub available: u64,
    pub days_until_full: Option<f64>,
    pub grew_day: Option<f64>,
    pub usual_growth_day: Option<f64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum What {
    Cpu,
    Memory,
    MemoryAvailablePct,
    MemoryStall,
    DiskStall,
    Temperature,
    LinkSpeed,
    Signal,
    StartUp,
}

#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Usual {
    pub low: f64,
    pub typical: f64,
    pub high: f64,
    pub days: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Measure {
    pub thing: Thing,
    pub what: What,
    pub label: String,
    pub now: f64,
    pub usual: Option<Usual>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LineKind {
    #[default]
    Message,
    Crash,
    OutOfMemory,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Line {
    pub t_us: u64,
    pub kind: LineKind,
    pub kernel: bool,
    pub starting: bool,
    pub unit: Option<String>,
    pub user: bool,
    pub program: String,
    pub pid: Option<u32>,
    pub priority: u8,
    pub text: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LogEnd {
    pub reached_us: u64,
    pub unread: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct StartUp {
    pub total_s: f64,
    pub usual_s: Option<f64>,
    pub longest_usual_s: Option<f64>,
    pub starts: u32,
    pub units: Vec<Activation>,
    pub unread: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Activation {
    pub name: String,
    pub took_s: f64,
    pub on_path: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Holder {
    pub pid: u32,
    pub name: String,
}

pub trait Machine: Send + Sync {
    fn now_us(&self) -> u64;
    fn cores(&self) -> u32;
    fn units(&self, user: bool) -> Read<Vec<UnitFact>>;
    fn unit(&self, name: &str, user: bool) -> Read<UnitFact>;
    fn processes(&self) -> (Vec<ProcessFact>, Option<String>);
    fn devices(&self) -> Read<Vec<DeviceFact>>;
    fn sound_output(&self) -> Read<Option<DeviceFact>>;
    fn volumes(&self) -> Read<Vec<VolumeFact>>;
    fn measures(&self) -> (Vec<Measure>, Option<String>);
    fn usual_of_program(&self, name: &str, what: What) -> Read<Option<Usual>>;
    fn restart_needed(&self) -> Option<Vec<String>>;
    fn log(&self, from_us: u64, to_us: u64, stop: Stop, each: &mut dyn FnMut(Line)) -> Read<LogEnd>;
    fn changes(&self, from_us: u64, to_us: u64, stop: Stop) -> Changes;
    fn start_up(&self) -> Read<StartUp>;
    fn holders(&self, node: &str, stop: Stop) -> Read<Vec<Holder>>;
    fn about(&self, pid: u32, start_time: u64) -> Vec<String>;
}
