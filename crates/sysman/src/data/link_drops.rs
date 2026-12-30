use std::sync::LazyLock;
use std::time::{Duration, Instant};

use journal::Entry;
use journal::reader::{Access, Fields, Filter, Seek};
use regex::Regex;

use super::changes::kernel::link;
use super::events::{Event, Kind};
use super::logs::{access, open_journal};

const FIELDS: &[&str] = &["_TRANSPORT", "_COMM", "MESSAGE"];
const LINES: usize = 20_000;
const TIME_LIMIT: Duration = Duration::from_secs(3);
const MAX_BYTES: usize = 1024;
/// The kernel and the Wi-Fi service each write a line about the same drop.
const SAME_US: u64 = 3_000_000;
/// A link goes down for sleep and comes back after it, which is not a fault.
const SLEEP_S: i64 = 30;

#[derive(Debug, Clone, PartialEq)]
pub struct LinkDrop {
    pub t_us: u64,
    pub interface: String,
    pub wifi: bool,
    pub times: u64,
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Found {
    /// Oldest first.
    pub drops: Vec<LinkDrop>,
    pub unread: Option<String>,
}

pub fn read(from_us: u64, to_us: u64) -> Found {
    if access() == Access::OwnOnly {
        return Found {
            unread: Some("Why Wi-Fi dropped is in the system journal, which this account may not read.".into()),
            ..Found::default()
        };
    }
    scan(from_us, to_us).unwrap_or_else(|e| Found {
        unread: Some(format!("The journal could not be read ({e:#}).")),
        ..Found::default()
    })
}

/// Warnings are left out of the kernel's lines: a firewall may write one for every packet.
fn filter() -> Filter {
    let service = ("_COMM", "wpa_supplicant");
    Filter::default()
        .any([service, ("_TRANSPORT", "kernel")])
        .any([service].into_iter().chain(["3", "5", "6"].map(|p| ("PRIORITY", p))))
}

fn scan(from_us: u64, to_us: u64) -> anyhow::Result<Found> {
    let mut journal = open_journal()?;
    journal.set_data_threshold(MAX_BYTES)?;
    journal.set_filter(&filter())?;
    journal.seek(Seek::Realtime(to_us))?;
    let started = Instant::now();
    let mut found = Vec::new();
    let mut unread = None;
    let mut lines = 0;
    while let Some(e) = journal.previous(Fields::Only(FIELDS))? {
        if e.t_us < from_us {
            break;
        }
        found.extend(drop_of(&e));
        lines += 1;
        if lines >= LINES || started.elapsed() > TIME_LIMIT {
            unread = Some("The journal is too large to look for link drops in all of this time.".into());
            break;
        }
    }
    found.reverse();
    Ok(Found {
        drops: once(found),
        unread,
    })
}

fn drop_of(e: &Entry) -> Option<LinkDrop> {
    let line = e.message();
    let (interface, wifi, reason) = match (e.get("_TRANSPORT"), e.get("_COMM")) {
        (Some("kernel"), _) => match wifi_kernel(line) {
            Some((name, reason)) => (name, true, reason),
            None => (link(line).filter(|(_, speed)| speed.is_none())?.0, false, None),
        },
        (_, Some("wpa_supplicant")) => {
            let (name, reason) = wifi_supplicant(line)?;
            (name, true, reason)
        }
        _ => return None,
    };
    Some(LinkDrop {
        t_us: e.t_us,
        interface,
        wifi,
        times: 1,
        reason,
    })
}

fn wifi_kernel(line: &str) -> Option<(String, Option<String>)> {
    static ENDED: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"^(\S{1,15}): (?:deauthenticated from|disassociated from|deauthenticating from) \S+( by local choice)? \(Reason: (\d+)",
        )
        .expect("valid")
    });
    static LOST: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^(\S{1,15}): Connection to AP \S+ lost").expect("valid"));
    if let Some(m) = ENDED.captures(line) {
        return Some((m[1].to_owned(), reason(m[3].parse().ok()?, m.get(2).is_some())));
    }
    LOST.captures(line).map(|m| (m[1].to_owned(), Some(UNHEARD.to_owned())))
}

fn wifi_supplicant(line: &str) -> Option<(String, Option<String>)> {
    static ENDED: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^(\S{1,15}): CTRL-EVENT-DISCONNECTED .*\breason=(\d+)").expect("valid"));
    let m = ENDED.captures(line)?;
    let local = line.contains("locally_generated=1");
    Some((m[1].to_owned(), reason(m[2].parse().ok()?, local)))
}

const UNHEARD: &str = "the access point was no longer heard";

/// The reason codes of IEEE 802.11 in plain words; `None` for "unspecified".
fn reason(code: u16, local: bool) -> Option<String> {
    Some(
        match (code, local) {
            (0 | 1, _) => return None,
            (3, true) => "this computer left the network",
            (4, true) => UNHEARD,
            (2, _) => "the sign-in had expired",
            (3 | 8, _) => "the access point ended it",
            (4, _) => "the access point heard nothing from here",
            (5, _) => "the access point was full",
            (6 | 7, _) => "the access point forgot this computer",
            (14, _) => "the encryption check failed",
            (15, _) => "the password was wrong or not confirmed",
            (16, _) => "the encryption key was not renewed",
            (23, _) => "the network refused the sign-in",
            (34, _) => "weak signal or interference",
            _ => return Some(format!("reason {code} of the Wi-Fi standard")),
        }
        .to_owned(),
    )
}

fn once(found: Vec<LinkDrop>) -> Vec<LinkDrop> {
    let mut out: Vec<LinkDrop> = Vec::new();
    for d in found {
        let same = out
            .iter_mut()
            .rev()
            .take_while(|o| d.t_us - o.t_us <= SAME_US)
            .find(|o| o.interface == d.interface);
        match same {
            Some(o) => {
                o.wifi |= d.wifi;
                o.reason = o.reason.take().or(d.reason);
            }
            None => out.push(d),
        }
    }
    out
}

/// The journal's drops, and those only the adapter's counter saw. `counted` may be as old as `slack_s` before its time.
pub fn joined(mut drops: Vec<LinkDrop>, counted: Vec<LinkDrop>, slack_s: u64) -> Vec<LinkDrop> {
    let slack = slack_s * 1_000_000;
    let told = drops.len();
    for c in counted {
        let near = drops[..told]
            .iter()
            .any(|d| d.interface == c.interface && d.t_us.abs_diff(c.t_us) <= slack);
        if !near {
            drops.push(c);
        }
    }
    drops.sort_by_key(|d| d.t_us);
    drops
}

/// Without the drops around a sleep; `events` hold when the machine slept and woke.
pub fn awake(drops: Vec<LinkDrop>, events: &[Event]) -> Vec<LinkDrop> {
    let mut asleep = None;
    let mut sleeps = Vec::new();
    for e in events {
        match e.kind {
            Kind::Suspend => asleep = Some(e.t),
            Kind::Resume => sleeps.push((asleep.take().unwrap_or(e.t), e.t)),
            _ => {}
        }
    }
    sleeps.extend(asleep.map(|t| (t, i64::MAX - SLEEP_S)));
    drops
        .into_iter()
        .filter(|d| {
            let t = (d.t_us / 1_000_000) as i64;
            !sleeps
                .iter()
                .any(|(from, to)| (from - SLEEP_S..=to + SLEEP_S).contains(&t))
        })
        .collect()
}

impl LinkDrop {
    pub fn says(&self) -> String {
        self.told(": ")
    }

    fn told(&self, because: &str) -> String {
        let what = if self.wifi { "lost Wi-Fi" } else { "lost its link" };
        let times = if self.times > 1 {
            format!(" {} times", self.times)
        } else {
            String::new()
        };
        let why = self
            .reason
            .as_ref()
            .map(|r| format!("{because}{r}"))
            .unwrap_or_default();
        format!("{} {what}{times}{why}", self.interface)
    }

    pub fn event(&self) -> Event {
        Event {
            t: (self.t_us / 1_000_000) as i64,
            kind: Kind::LinkDrop,
            summary: self.told("\n").into(),
            alert: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(t_s: u64, fields: &[(&str, &str)]) -> Entry {
        Entry {
            t_us: t_s * 1_000_000,
            fields: fields.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(),
        }
    }

    fn kernel(t_s: u64, line: &str) -> Option<LinkDrop> {
        drop_of(&entry(t_s, &[("_TRANSPORT", "kernel"), ("MESSAGE", line)]))
    }

    fn supplicant(t_s: u64, line: &str) -> Option<LinkDrop> {
        drop_of(&entry(
            t_s,
            &[("_TRANSPORT", "syslog"), ("_COMM", "wpa_supplicant"), ("MESSAGE", line)],
        ))
    }

    #[test]
    fn a_wifi_drop_says_why_in_words() {
        for (line, says) in [
            (
                "wlp9s0: deauthenticated from aa:bb:cc:dd:ee:ff (Reason: 4=DISASSOC_DUE_TO_INACTIVITY)",
                "wlp9s0 lost Wi-Fi: the access point heard nothing from here",
            ),
            (
                "wlan0: disassociated from aa:bb:cc:dd:ee:ff (Reason: 1=UNSPECIFIED)",
                "wlan0 lost Wi-Fi",
            ),
            (
                "wlan0: deauthenticating from aa:bb:cc:dd:ee:ff by local choice (Reason: 3=DEAUTH_LEAVING)",
                "wlan0 lost Wi-Fi: this computer left the network",
            ),
            (
                "wlan0: Connection to AP aa:bb:cc:dd:ee:ff lost",
                "wlan0 lost Wi-Fi: the access point was no longer heard",
            ),
            (
                "wlan0: deauthenticated from aa:bb:cc:dd:ee:ff (Reason: 77=<unknown>)",
                "wlan0 lost Wi-Fi: reason 77 of the Wi-Fi standard",
            ),
        ] {
            assert_eq!(kernel(1, line).map(|d| d.says()).as_deref(), Some(says), "{line}");
        }
        // drivers such as Broadcom's print nothing, so the service's line is all there is
        let line = "wlan0: CTRL-EVENT-DISCONNECTED bssid=aa:bb:cc:dd:ee:ff reason=4 locally_generated=1";
        assert_eq!(
            supplicant(1, line).unwrap().says(),
            "wlan0 lost Wi-Fi: the access point was no longer heard"
        );
    }

    #[test]
    fn a_change_of_access_point_or_a_link_that_comes_up_is_no_drop() {
        for line in [
            "wlan0: disconnect from AP aa:bb:cc:dd:ee:ff for new auth to 11:22:33:44:55:66",
            "wlan0: authenticated",
            "r8169 0000:05:00.0 enp5s0: Link is Up - 1Gbps/Full - flow control off",
            "ata1: SATA link down (SStatus 0 SControl 300)",
        ] {
            assert_eq!(kernel(1, line), None, "{line}");
        }
        let cable = kernel(1, "r8169 0000:05:00.0 enp5s0: Link is Down").unwrap();
        assert_eq!((cable.says().as_str(), cable.wifi), ("enp5s0 lost its link", false));
    }

    #[test]
    fn any_program_may_write_such_a_line_but_only_the_kernel_and_the_wifi_service_are_believed() {
        let line = "wlan0: deauthenticated from aa:bb:cc:dd:ee:ff (Reason: 23=IEEE8021X_FAILED)";
        assert_eq!(drop_of(&entry(1, &[("_TRANSPORT", "syslog"), ("MESSAGE", line)])), None);
    }

    #[test]
    fn one_drop_told_by_the_kernel_the_service_and_the_counter_is_one_mark_with_its_reason() {
        let told = once(vec![
            kernel(100, "wlan0: Connection to AP aa:bb:cc:dd:ee:ff lost").unwrap(),
            supplicant(101, "wlan0: CTRL-EVENT-DISCONNECTED bssid=aa:bb:cc:dd:ee:ff reason=1").unwrap(),
        ]);
        assert_eq!(told.len(), 1);
        let counted = |t: u64, name: &str| LinkDrop {
            t_us: t * 1_000_000,
            interface: name.into(),
            wifi: false,
            times: 1,
            reason: None,
        };
        let all = joined(
            told,
            vec![counted(102, "wlan0"), counted(102, "eth0"), counted(500, "wlan0")],
            10,
        );
        let says: Vec<_> = all.iter().map(LinkDrop::says).collect();
        assert_eq!(
            says,
            [
                "wlan0 lost Wi-Fi: the access point was no longer heard",
                "eth0 lost its link",
                "wlan0 lost its link"
            ]
        );
    }

    #[test]
    fn a_laptop_that_sleeps_does_not_lose_its_link() {
        let at = |t, kind| Event {
            t,
            kind,
            summary: "".into(),
            alert: None,
        };
        let drop = |t: u64| kernel(t, "igc 0000:0a:00.0 eth0: NIC Link is Down").unwrap();
        let events = [at(1000, Kind::Suspend), at(5000, Kind::Resume)];
        let kept = awake(vec![drop(500), drop(998), drop(5004), drop(6000)], &events);
        assert_eq!(kept.iter().map(|d| d.t_us / 1_000_000).collect::<Vec<_>>(), [500, 6000]);
    }
}
