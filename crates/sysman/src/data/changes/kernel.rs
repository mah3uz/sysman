use std::collections::{BTreeMap, HashSet};
use std::sync::LazyLock;

use journal::reader::{Fields, Filter, Journal, Seek};
use regex::Regex;

use super::{Change, Changes, JournalState, Kind, Range, Role, Source, Stop, Subject, Thing, When, clean};
use crate::data::hardware::Ids;
use crate::data::logs::{current_boot_id, open_journal};

const FIELDS: &[&str] = &["_BOOT_ID", "_SOURCE_MONOTONIC_TIMESTAMP", "MESSAGE"];
const MAX_BOOTS: usize = 500;
const MAX_BYTES: usize = 4096;
// A firewall may log every packet: past the first limit only the lines of these parts of the kernel are read.
const LINES_ALL: usize = 20_000;
const LINES_DEVICES: usize = 50_000;
const DEVICE_PARTS: [&str; 7] = ["usb", "pci", "scsi", "ata_device", "ata_port", "net", "mmc"];
const SETTLE_US: u64 = 120_000_000;
const SHUTDOWN_US: u64 = 30_000_000;
const LINK_HOLDS_US: u64 = 60_000_000;
const CUT: &str = "The journal was too large or slow to read it all";
const LATE: &str = "The journal begins after the start of this time";

#[derive(Debug, Clone, PartialEq, Eq)]
struct Device {
    id: String,
    name: Option<String>,
    role: Option<Role>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Event {
    On(String, Device),
    Off(String),
    Link(String, Option<u32>),
}

#[derive(Debug, Default)]
struct Boot {
    first_us: u64,
    last_us: u64,
    ended: bool,
    kernel: Option<String>,
    bios: Option<String>,
    events: Vec<(u64, u64, Event)>,
    usb_hosts: HashSet<String>,
}

impl Boot {
    // without its first line the start was overwritten or deleted, and the devices found then with it
    fn whole(&self) -> bool {
        self.kernel.is_some()
    }

    fn going_down(&self, t_us: u64) -> bool {
        self.ended && t_us + SHUTDOWN_US > self.last_us
    }

    fn note(&mut self, t_us: u64, since_boot_us: u64, line: &str) {
        if self.kernel.is_none()
            && let Some(rest) = line.strip_prefix("Linux version ")
        {
            self.kernel = rest.split_whitespace().next().map(clean);
        } else if let Some(rest) = line.strip_prefix("DMI: ") {
            if let Some((_, bios)) = rest.rsplit_once(", BIOS ").filter(|(_, b)| !b.trim().is_empty()) {
                self.bios = Some(clean(bios.trim()));
            }
        } else if let Some(host) = line.strip_prefix("scsi host") {
            if let Some((host, driver)) = host.split_once(": ")
                && (driver.starts_with("usb-storage") || driver.starts_with("uas"))
            {
                self.usb_hosts.insert(host.to_owned());
            }
        } else if let Some((slot, text)) = line.strip_prefix("usb ").and_then(|l| l.split_once(": ")) {
            self.usb(t_us, since_boot_us, slot, text);
        } else if let Some(event) = pci(line)
            .or_else(|| ata(line))
            .or_else(|| self.scsi(line))
            .or_else(|| card(line))
            .or_else(|| link(line).map(|(name, speed)| Event::Link(name, speed)))
        {
            self.events.push((t_us, since_boot_us, event));
        }
    }

    fn usb(&mut self, t_us: u64, since_boot_us: u64, slot: &str, text: &str) {
        let slot = format!("usb {slot}");
        let field = |key: &str| {
            let (_, rest) = text.split_once(key)?;
            rest.get(..4)
                .filter(|id| id.bytes().all(|b| b.is_ascii_hexdigit()))
                .map(str::to_lowercase)
        };
        if text.starts_with("New USB device found") {
            // the kernel's own hubs
            let (Some(vendor), Some(product)) = (field("idVendor=").filter(|v| v != "1d6b"), field("idProduct="))
            else {
                return;
            };
            let device = Device {
                id: format!("usb {vendor}:{product}"),
                name: None,
                role: None,
            };
            self.events.push((t_us, since_boot_us, Event::On(slot, device)));
        } else if text.starts_with("USB disconnect") {
            self.events.push((t_us, since_boot_us, Event::Off(slot)));
        } else if let Some((key @ ("Product" | "Manufacturer"), value)) = text.split_once(": ") {
            let device = self.events.iter_mut().rev().find_map(|(_, _, e)| match e {
                Event::On(s, d) if *s == slot => Some(d),
                _ => None,
            });
            let value = clean(value.trim());
            if let Some(device) = device.filter(|_| !value.is_empty()) {
                device.name = match device.name.take() {
                    Some(name) if key == "Manufacturer" && !name.starts_with(&value) => Some(format!("{value} {name}")),
                    Some(name) if key == "Manufacturer" => Some(name),
                    _ => Some(value),
                };
            }
        }
    }

    fn scsi(&self, line: &str) -> Option<Event> {
        let (slot, rest) = line.strip_prefix("scsi ")?.split_once(": Direct-Access")?;
        let host = slot.split(':').next()?;
        let words: Vec<&str> = rest.split_once(" PQ:")?.0.split_whitespace().collect();
        // named better by the lines of their own bus
        if self.usb_hosts.contains(host) || words.first() == Some(&"ATA") {
            return None;
        }
        let (_, model) = words.split_last()?;
        drive(format!("scsi {slot}"), &model.join(" "))
    }
}

fn drive(slot: String, model: &str) -> Option<Event> {
    let model = clean(model.trim());
    (!model.is_empty()).then(|| {
        let device = Device {
            id: format!("drive {model}"),
            name: Some(model),
            role: Some(Role::Storage),
        };
        Event::On(slot, device)
    })
}

fn pci(line: &str) -> Option<Event> {
    let (slot, rest) = line.strip_prefix("pci ")?.split_once(": [")?;
    let (id, rest) = rest.split_once("] type ")?;
    let class = rest.split_once("class 0x")?.1;
    let role = match class.get(..2)? {
        "01" => Role::Storage,
        "02" | "0d" => Role::Network,
        "03" => Role::Graphics,
        "04" => Role::Sound,
        _ => return None,
    };
    let device = Device {
        id: format!("pci {}", clean(id)),
        name: None,
        role: Some(role),
    };
    Some(Event::On(format!("pci {slot}"), device))
}

fn ata(line: &str) -> Option<Event> {
    let (slot, rest) = line.split_once(": ")?;
    if !slot.starts_with("ata") || !slot.contains('.') {
        return None;
    }
    if rest.starts_with("disable device") || rest == "disabled" {
        return Some(Event::Off(slot.to_owned()));
    }
    let (kind, model) = rest.split_once(": ")?;
    let known = kind.starts_with("ATA-") || kind.starts_with("ATAPI");
    drive(slot.to_owned(), model.split(", ").next().filter(|_| known)?)
}

fn card(line: &str) -> Option<Event> {
    if let Some((host, _)) = line.split_once(": card ").filter(|(_, r)| r.ends_with(" removed")) {
        return host.starts_with("mmc").then(|| Event::Off(host.to_owned()));
    }
    let (block, rest) = line.split_once(": ")?;
    let number = block.strip_prefix("mmcblk")?;
    let mut words = rest.split_whitespace();
    let (host, _) = words.next()?.split_once(':')?;
    let model = words.next()?;
    if number.is_empty() || !number.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    drive(host.to_owned(), model)
}

pub(in crate::data) fn link(line: &str) -> Option<(String, Option<u32>)> {
    static UP: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)\b(?:link (?:is )?|nic )up\b[^\d]{0,16}(\d+(?:\.\d+)?) ?([gm])b(?:ps|it)").expect("valid")
    });
    static DOWN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\blink (?:is )?down\b").expect("valid"));
    static CHANGED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"link change old \d+ new (\d+)").expect("valid"));
    static BY_NIC: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?:^|[ :])([A-Za-z][\w.\-]{0,14}) NIC ").expect("valid"));
    static NAMED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?:^| )([A-Za-z][\w.\-]{0,14}):").expect("valid"));
    let speed = if let Some(up) = UP.captures(line) {
        let scale = if up[2].eq_ignore_ascii_case("g") { 1000. } else { 1. };
        Some((up[1].parse::<f64>().ok()? * scale) as u32)
    } else if let Some(new) = CHANGED.captures(line) {
        new[1].parse().ok().filter(|s| *s > 0)
    } else if DOWN.is_match(line) {
        None
    } else {
        return None;
    };
    let name = &BY_NIC.captures(line).or_else(|| NAMED.captures(line))?[1];
    // disks and expansion slots have links too
    let other = ["ata", "pcie", "pci", "nvme", "usb"]
        .iter()
        .any(|p| name.starts_with(p));
    (!other).then(|| (name.to_owned(), speed))
}

fn speed(mbps: u32) -> String {
    if mbps >= 1000 {
        format!("{} Gb/s", f64::from(mbps) / 1000.)
    } else {
        format!("{mbps} Mb/s")
    }
}

fn gap(last: &Boot, next: &Boot) -> When {
    When::between(last.last_us, next.first_us)
}

fn versions(boots: &[Boot], range: Range) -> Vec<Change> {
    let mut out = Vec::new();
    type Version = fn(&Boot) -> Option<&String>;
    let kinds: [(Kind, Role, &str, Version); 2] = [
        (Kind::Kernel, Role::Kernel, "Linux", |b| b.kernel.as_ref()),
        (Kind::Firmware, Role::Firmware, "BIOS", |b| b.bios.as_ref()),
    ];
    for (kind, role, name, version) in kinds {
        let known: Vec<(&Boot, &String)> = boots.iter().filter_map(|b| Some((b, version(b)?))).collect();
        for pair in known.windows(2) {
            let ((last, old), (next, new)) = (pair[0], pair[1]);
            let when = gap(last, next);
            if old != new && when.touches(range.from, range.to) {
                let mut change = Change::new(when, kind, name, Source::Journal).versions(Some(old), Some(new));
                change.role = Some(role);
                out.push(change);
            }
        }
    }
    out
}

#[derive(Default)]
struct Present<'a> {
    counts: BTreeMap<&'a str, usize>,
    changed: BTreeMap<&'a str, When>,
    devices: BTreeMap<&'a str, &'a Device>,
}

impl<'a> Present<'a> {
    fn set(&mut self, slots: &BTreeMap<&'a str, &'a Device>, when: Option<When>) {
        let mut counts: BTreeMap<&'a str, usize> = BTreeMap::new();
        for device in slots.values() {
            *counts.entry(&device.id).or_default() += 1;
            let known = self.devices.entry(&device.id).or_insert(device);
            if known.name.is_none() {
                *known = device;
            }
        }
        if let Some(when) = when {
            for id in self.counts.keys().chain(counts.keys()) {
                if self.counts.get(id) != counts.get(id) {
                    self.changed.insert(id, when);
                }
            }
        }
        self.counts = counts;
    }
}

fn devices(boots: &[Boot], range: Range) -> Vec<Change> {
    let mut present = Present::default();
    let mut before: Option<BTreeMap<&str, usize>> = None;
    let mut last: Option<&Boot> = None;
    for boot in boots.iter().filter(|b| b.whole()) {
        let mut slots: BTreeMap<&str, &Device> = BTreeMap::new();
        let (early, later): (Vec<_>, Vec<_>) = boot
            .events
            .iter()
            .filter(|(t, _, _)| !boot.going_down(*t))
            .partition(|(_, since_boot, _)| *since_boot <= SETTLE_US);
        for (_, _, event) in early {
            apply(&mut slots, event);
        }
        if last.is_some() && before.is_none() && boot.first_us > range.from {
            before = Some(present.counts.clone());
        }
        present.set(&slots, last.map(|l| gap(l, boot)));
        for (t, _, event) in later {
            if !apply(&mut slots, event) {
                continue;
            }
            if before.is_none() && *t > range.from {
                before = Some(present.counts.clone());
            }
            present.set(&slots, Some(When::at(*t)));
        }
        last = Some(boot);
    }
    let Some(before) = before else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for (id, when) in &present.changed {
        let (was, is) = (before.get(id).unwrap_or(&0), present.counts.get(id).unwrap_or(&0));
        let kind = match is.cmp(was) {
            std::cmp::Ordering::Greater => Kind::DeviceAdded,
            std::cmp::Ordering::Less => Kind::DeviceLost,
            std::cmp::Ordering::Equal => continue,
        };
        let device = present.devices[id];
        let name = device.name.as_deref().unwrap_or(id);
        let mut change = Change::new(*when, kind, name, Source::Journal).touching(Thing::Device((*id).to_owned()));
        change.role = device.role;
        out.push(change);
    }
    out
}

fn apply<'a>(slots: &mut BTreeMap<&'a str, &'a Device>, event: &'a Event) -> bool {
    match event {
        Event::On(slot, device) => slots.insert(slot, device).is_none_or(|old| old.id != device.id),
        Event::Off(slot) => slots.remove(slot.as_str()).is_some(),
        Event::Link(..) => false,
    }
}

fn links(boots: &[Boot], range: Range) -> Vec<Change> {
    let mut states: BTreeMap<&str, Vec<(u64, Option<u32>)>> = BTreeMap::new();
    for boot in boots {
        for (t, _, event) in boot.events.iter().filter(|(t, _, _)| !boot.going_down(*t)) {
            if let Event::Link(name, speed) = event {
                states.entry(name).or_default().push((*t, *speed));
            }
        }
    }
    let mut out = Vec::new();
    for (name, states) in states {
        let mut last: Option<u32> = None;
        for (i, &(t, state)) in states.iter().enumerate() {
            let next = states.get(i + 1);
            // a card tries lower speeds while it connects, and when the computer goes to sleep
            if next.is_some_and(|n| n.0.saturating_sub(t) < LINK_HOLDS_US) {
                continue;
            }
            let mut found = |kind, after: Option<String>| {
                if let Some(old) = last.filter(|_| range.holds(t)) {
                    let mut change = Change::new(When::at(t), kind, name, Source::Journal)
                        .versions(Some(&speed(old)), after.as_deref())
                        .touching(Thing::Device(format!("net {name}")));
                    change.role = Some(Role::Network);
                    out.push(change);
                }
            };
            match state {
                Some(new) if last != Some(new) => found(Kind::LinkSpeed, Some(speed(new))),
                None if next.is_none() => found(Kind::LinkLost, None),
                _ => {}
            }
            last = state.or(last);
        }
    }
    out
}

pub(super) fn load(out: &mut Changes, range: Range, stop: &Stop) {
    let state = JournalState::read();
    out.check(
        Subject::Bluetooth,
        vec!["Only adapters are compared: the kernel does not log which headsets and keyboards are paired".into()],
    );
    out.check(
        Subject::Displays,
        vec!["Only graphics cards are compared: the kernel does not log monitors".into()],
    );
    let read = match state.unread() {
        Some(why) => Err(why),
        None => boots(range, stop).map_err(|e| format!("The journal could not be read ({e})")),
    };
    let (boots, cut) = match read {
        Ok(read) => read,
        Err(why) => {
            out.check(Subject::Kernel, vec![why.clone()]);
            out.check(Subject::Devices, vec![why]);
            return;
        }
    };
    let mut found = versions(&boots, range);
    found.extend(links(&boots, range));
    // a part that was not read may hold the return of a device that seems lost
    if !cut {
        let mut devices = devices(&boots, range);
        name(&mut devices);
        found.extend(devices);
    }
    out.add(found);
    let (kernel, devices) = unread(&boots, range, cut);
    out.check(Subject::Kernel, kernel);
    out.check(Subject::Devices, devices);
}

fn unread(boots: &[Boot], range: Range, cut: bool) -> (Vec<String>, Vec<String>) {
    let mut both: Vec<String> = Vec::new();
    match boots.first() {
        None => both.push("The journal holds no kernel messages from this time".into()),
        Some(first) if first.first_us > range.from => both.push(LATE.into()),
        _ => {}
    }
    if cut {
        both.push(CUT.into());
    }
    let partial = boots.iter().filter(|b| !b.whole()).count();
    if partial > 0 {
        both.push(format!(
            "The first messages of {partial} of {} starts are missing, so those were not compared",
            boots.len()
        ));
    }
    (both.clone(), both)
}

fn name(devices: &mut [Change]) {
    let unnamed = |c: &Change| matches!(c.touches.first(), Some(Thing::Device(id)) if *id == c.name);
    if !devices.iter().any(unnamed) {
        return;
    }
    let known = [("pci ", Ids::load("pci.ids")), ("usb ", Ids::load("usb.ids"))];
    for change in devices.iter_mut().filter(|c| unnamed(c)) {
        let found = known.iter().find_map(|(bus, ids)| {
            let (vendor, device) = change.name.strip_prefix(bus)?.split_once(':')?;
            let (v, d) = (
                u16::from_str_radix(vendor, 16).ok()?,
                u16::from_str_radix(device, 16).ok()?,
            );
            let vendor = ids.vendor(v)?;
            Some(format!("{vendor} {}", ids.device(v, d).unwrap_or(device)))
        });
        if let Some(name) = found {
            change.name = clean(&name);
        }
    }
}

/// The kernel's lines of one start.
#[derive(Debug, Default)]
pub(in crate::data) struct Lines(Boot);

/// The most of a device that were there at one time, and when it was first seen.
struct Seen<'a> {
    device: &'a Device,
    most: usize,
    t_us: u64,
    since_us: u64,
}

impl Lines {
    pub fn read(journal: &mut Journal, id: &str, within_us: u64, stop: &Stop) -> anyhow::Result<(Lines, bool)> {
        let all = Range { from: 0, to: u64::MAX };
        journal.set_data_threshold(MAX_BYTES)?;
        let (boot, read) = boot(journal, id, all, within_us, stop)?;
        Ok((Lines(boot), read))
    }

    pub fn note(&mut self, t_us: u64, since_us: u64, line: &str) {
        self.0.note(t_us, since_us, line);
    }

    pub fn whole(&self) -> bool {
        self.0.whole()
    }

    pub fn version(&self) -> Option<&str> {
        self.0.kernel.as_deref()
    }

    fn seen(&self) -> BTreeMap<&str, Seen<'_>> {
        let mut slots = BTreeMap::new();
        let mut seen: BTreeMap<&str, Seen> = BTreeMap::new();
        for (t_us, since_us, event) in &self.0.events {
            apply(&mut slots, event);
            let Event::On(_, device) = event else { continue };
            let count = slots.values().filter(|d: &&&Device| d.id == device.id).count();
            let known = seen.entry(&device.id).or_insert(Seen {
                device,
                most: 0,
                t_us: *t_us,
                since_us: *since_us,
            });
            known.most = known.most.max(count);
            if known.device.name.is_none() {
                known.device = device;
            }
        }
        seen
    }

    pub fn versions_since(&self, before: &Lines, at: When) -> Vec<Change> {
        let kinds = [
            (Kind::Kernel, Role::Kernel, "Linux", &before.0.kernel, &self.0.kernel),
            (Kind::Firmware, Role::Firmware, "BIOS", &before.0.bios, &self.0.bios),
        ];
        let differ = kinds.into_iter().filter_map(|(kind, role, name, old, new)| {
            let (old, new) = (old.as_ref()?, new.as_ref()?);
            (old != new).then(|| {
                let mut change = Change::new(at, kind, name, Source::Journal).versions(Some(old), Some(new));
                change.role = Some(role);
                change
            })
        });
        differ.collect()
    }

    /// Devices one start saw and the other did not, each at the moment it was seen. `told` says whether the start
    /// without it (this one or the one before) was read far enough to know.
    pub fn devices_since(&self, before: &Lines, told: impl Fn(Kind, u64) -> bool) -> Vec<Change> {
        let (was, is) = (before.seen(), self.seen());
        let mut out = Vec::new();
        for (kind, has, lacks) in [(Kind::DeviceLost, &was, &is), (Kind::DeviceAdded, &is, &was)] {
            for (id, seen) in has {
                if lacks.get(id).is_some_and(|l| l.most >= seen.most) || !told(kind, seen.since_us) {
                    continue;
                }
                let name = seen.device.name.as_deref().unwrap_or(id);
                let mut change = Change::new(When::at(seen.t_us), kind, name, Source::Journal);
                change.role = seen.device.role;
                out.push(change.touching(Thing::Device((*id).to_owned())));
            }
        }
        name(&mut out);
        out
    }
}

pub(in crate::data) fn version_of(journal: &mut Journal, id: &str) -> anyhow::Result<Option<String>> {
    const FIRST_LINES: usize = 20;
    let start = Filter::default()
        .any([("_BOOT_ID", id)])
        .any([("_TRANSPORT", "kernel")]);
    journal.set_filter(&start)?;
    journal.seek(Seek::Head)?;
    let mut lines = Lines::default();
    for _ in 0..FIRST_LINES {
        let Some(e) = journal.next(Fields::Only(FIELDS))? else {
            break;
        };
        lines.note(e.t_us, 0, e.message());
        if lines.whole() {
            break;
        }
    }
    Ok(lines.0.kernel)
}

fn boots(range: Range, stop: &Stop) -> anyhow::Result<(Vec<Boot>, bool)> {
    let current = current_boot_id();
    let kernel = Filter::default().any([("_TRANSPORT", "kernel")]);
    let mut journal = open_journal()?;
    journal.set_data_threshold(MAX_BYTES)?;
    journal.set_filter(&kernel)?;
    journal.seek(Seek::Realtime(range.from))?;
    let mut next = journal.previous(Fields::Only(FIELDS))?;
    if next.is_none() {
        journal.seek(Seek::Realtime(range.from))?;
        next = journal.next(Fields::Only(FIELDS))?;
    }
    let mut seen = HashSet::new();
    let mut boots = Vec::new();
    while let Some(e) = next.take() {
        if e.t_us > range.to {
            break;
        }
        if boots.len() == MAX_BOOTS || stop.now() {
            return Ok((boots, true));
        }
        let id = e.get("_BOOT_ID").unwrap_or_default().to_owned();
        let (mut boot, whole) = boot(&mut journal, &id, range, u64::MAX, stop)?;
        boot.ended = id != current;
        let end = boot.last_us;
        boots.push(boot);
        if !whole {
            return Ok((boots, true));
        }
        seen.insert(id);
        journal.set_filter(&kernel)?;
        journal.seek(Seek::Realtime(end + 1))?;
        while let Some(e) = journal.next(Fields::Only(FIELDS))? {
            if stop.now() {
                return Ok((boots, true));
            }
            if e.get("_BOOT_ID").is_some_and(|id| !seen.contains(id)) {
                next = Some(e);
                break;
            }
        }
    }
    Ok((boots, false))
}

fn boot(journal: &mut Journal, id: &str, range: Range, within_us: u64, stop: &Stop) -> anyhow::Result<(Boot, bool)> {
    let own = Filter::default().any([("_BOOT_ID", id)]);
    let mut boot = Boot::default();
    journal.set_filter(&own)?;
    journal.seek(Seek::Tail)?;
    if let Some(e) = journal.previous(Fields::Only(FIELDS))? {
        boot.last_us = e.t_us;
    }
    let all = own.any([("_TRANSPORT", "kernel")]);
    let devices = all.clone().any(DEVICE_PARTS.map(|p| ("_KERNEL_SUBSYSTEM", p)));
    let mut at = Seek::Head;
    for (filter, limit) in [(all, LINES_ALL), (devices, LINES_DEVICES)] {
        journal.set_filter(&filter)?;
        journal.seek(at)?;
        let mut last = 0;
        let mut lines = 0;
        while lines < limit {
            let Some(e) = journal.next(Fields::Only(FIELDS))? else {
                return Ok((boot, true));
            };
            if e.t_us > range.to {
                return Ok((boot, true));
            }
            if stop.now() {
                return Ok((boot, false));
            }
            if boot.first_us == 0 {
                boot.first_us = e.t_us;
            }
            let since_boot = e
                .get("_SOURCE_MONOTONIC_TIMESTAMP")
                .and_then(|m| m.parse().ok())
                .unwrap_or(e.t_us.saturating_sub(boot.first_us));
            if since_boot > within_us {
                return Ok((boot, true));
            }
            boot.note(e.t_us, since_boot, e.message());
            last = e.t_us;
            lines += 1;
        }
        at = Seek::Realtime(last);
    }
    Ok((boot, false))
}

#[cfg(test)]
mod tests;
