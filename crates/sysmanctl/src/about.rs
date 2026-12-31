use std::fmt::Write;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

use jiff::tz::TimeZone;
use serde::Serialize;
use sysman_data::checks::{self, Guard};
use sysman_data::format::bytes;
use sysman_data::hardware::{self, Inventory};
use sysman_data::now::{Space, TIME_SERVICES, ejectable, spaces, watched};
use sysman_data::socket::connect;
use sysman_data::units::{self, Listed};

use crate::common::{self, More, NotRead, Options, Report, named, outside, unit_named};
use crate::here::{COLLECTOR_TAKES, Here, REFUSED};

pub const HELP: &str = "sysmanctl about [--limit N] [--json]
What this computer is: system, hardware, disks, network, and which programs do which job.
Your own notes in ~/.config/sysman/notes.md are added at the end.
Example: sysmanctl about";

pub const LIMIT: usize = 20;
const NOTES_BYTES: u64 = 64 * 1024;
const MANAGERS: [(&str, &str); 10] = [
    ("pacman", "pacman"),
    ("apt-get", "apt"),
    ("dnf", "dnf"),
    ("zypper", "zypper"),
    ("apk", "apk"),
    ("xbps-install", "xbps"),
    ("emerge", "portage"),
    ("nix", "nix"),
    ("flatpak", "flatpak"),
    ("snap", "snap"),
];

#[derive(Debug, Clone, Serialize)]
pub struct Graphics {
    pub name: String,
    pub driver: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Disk {
    pub mount: String,
    pub file_system: String,
    pub total_bytes: u64,
    pub free_bytes: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct Interface {
    /// Left out where one line stands for several.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub kind: String,
    pub state: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub count: Option<usize>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Job {
    pub job: &'static str,
    pub program: String,
}

#[derive(Debug, Default, Serialize)]
pub struct Data {
    pub system: Option<String>,
    pub architecture: &'static str,
    pub kernel: Option<String>,
    pub machine: Option<String>,
    pub desktop: Option<String>,
    pub session: Option<String>,
    pub processor: Option<String>,
    pub processor_threads: Option<usize>,
    pub memory_total_bytes: Option<u64>,
    pub memory_available_bytes: Option<u64>,
    pub swap_total_bytes: Option<u64>,
    pub graphics: Vec<Graphics>,
    pub disks: Vec<Disk>,
    pub network: Vec<Interface>,
    pub package_managers: Vec<&'static str>,
    pub init: Option<String>,
    pub jobs: Vec<Job>,
    pub collector: Option<&'static str>,
    pub helper: Option<&'static str>,
    pub sysman_version: &'static str,
    pub user_notes: Vec<String>,
    pub more: Vec<More>,
    pub not_read: Vec<NotRead>,
}

fn file(path: &str) -> Option<String> {
    let text = fs::read_to_string(path).ok()?;
    Some(text.trim().to_owned()).filter(|t| !t.is_empty())
}

fn field<'a>(text: &'a str, key: &str) -> Option<&'a str> {
    let line = text
        .lines()
        .find(|l| l.split(':').next().is_some_and(|k| k.trim() == key))?;
    Some(line.split_once(':')?.1.trim())
}

fn memory(meminfo: &str, key: &str) -> Option<u64> {
    let kib: u64 = field(meminfo, key)?.split_whitespace().next()?.parse().ok()?;
    Some(kib * 1024)
}

fn env(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.is_empty()).map(|v| outside(&v))
}

fn graphics(inventory: &Inventory) -> Vec<Graphics> {
    inventory
        .pci
        .iter()
        .filter(|d| d.class >> 16 == 3)
        .map(|d| {
            let name = hardware::gpu_name(None, Some(d));
            let name = [d.vendor.clone(), name]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>()
                .join(" ");
            Graphics {
                name: if name.is_empty() {
                    format!("display controller {:04x}:{:04x}", d.vendor_id, d.device_id)
                } else {
                    name
                },
                driver: d.driver.clone(),
            }
        })
        .collect()
}

fn disks(
    mountinfo: &str,
    ask: impl Fn(&[String]) -> Vec<std::io::Result<Space>>,
    not_read: &mut Vec<NotRead>,
) -> Vec<Disk> {
    let mut mounts = watched(mountinfo, |device| ejectable("/", device));
    // ZFS has no device to group by, and a container's root is no disk at all
    let zfs = mountinfo.lines().filter(|l| l.contains(" - zfs "));
    mounts.extend(zfs.filter_map(|l| l.split_whitespace().nth(4)).map(str::to_owned));
    if mounts.is_empty() {
        mounts.push("/".into());
    }
    let spaces = ask(&mounts);
    mounts
        .into_iter()
        .zip(spaces)
        .filter_map(|(mount, space)| {
            let space = space
                .map_err(|e| not_read.push(NotRead::of_name("disk ", &mount, outside(&e.to_string()), named)))
                .ok()
                .filter(|s| s.total > 0)?;
            let kind = mountinfo.lines().rev().find_map(|l| {
                let (before, after) = l.split_once(" - ")?;
                let at = before.split_whitespace().nth(4)?.replace("\\040", " ");
                (at == mount).then(|| after.split_whitespace().next()).flatten()
            });
            Some(Disk {
                file_system: kind.unwrap_or("unknown").to_owned(),
                total_bytes: space.total,
                free_bytes: space.available,
                mount: outside(&mount),
            })
        })
        .collect()
}

/// An interface named after its hardware address would give the address away.
fn interface_name(name: &str) -> String {
    let address = name.len() == 15 && name[3..].bytes().all(|b| b.is_ascii_hexdigit());
    match name.get(..3) {
        Some(prefix @ ("enx" | "wlx" | "wwx")) if address => format!("{prefix}(address left out)"),
        _ => outside(name),
    }
}

fn interfaces(net: &Path) -> Vec<Interface> {
    let mut out: Vec<Interface> = fs::read_dir(net)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().into_owned();
            let uevent = fs::read_to_string(path.join("uevent")).unwrap_or_default();
            let device = uevent.lines().find_map(|l| l.strip_prefix("DEVTYPE="));
            let kind = if path.join("wireless").exists() || path.join("phy80211").exists() {
                "wireless"
            } else if let Some(kind) = device {
                kind
            } else if path.join("tun_flags").exists() {
                "tunnel"
            } else if path.join("device").exists() {
                "wired"
            } else {
                "virtual"
            };
            (name != "lo").then(|| Interface {
                name: Some(interface_name(&name)),
                kind: kind.to_owned(),
                state: fs::read_to_string(path.join("operstate"))
                    .ok()
                    .map(|s| s.trim().to_owned()),
                count: None,
            })
        })
        .collect();
    let rank = |i: &Interface| {
        (
            !matches!(i.kind.as_str(), "wired" | "wireless"),
            i.state.as_deref() != Some("up"),
        )
    };
    out.sort_by(|a, b| (rank(a), &a.name).cmp(&(rank(b), &b.name)));
    folded(out, |name| !net.join(name).join("device").exists())
}

/// Containers make dozens of virtual interfaces, which say no more one by one than as a number.
fn folded(all: Vec<Interface>, is_virtual: impl Fn(&str) -> bool) -> Vec<Interface> {
    let mut out: Vec<Interface> = Vec::new();
    for one in all {
        let folds = |i: &Interface| {
            !matches!(i.kind.as_str(), "wired" | "wireless" | "bridge" | "tunnel")
                && i.name.as_deref().is_none_or(&is_virtual)
        };
        let same = out
            .iter_mut()
            .find(|i| folds(&one) && folds(i) && (&i.kind, &i.state) == (&one.kind, &one.state));
        match same {
            Some(same) => {
                same.name = None;
                same.count = Some(same.count.unwrap_or(1) + 1);
            }
            None => out.push(one),
        }
    }
    out
}

fn on_path(program: &str) -> bool {
    std::env::var_os("PATH").is_some_and(|p| std::env::split_paths(&p).any(|d| d.join(program).is_file()))
}

fn jobs(units: Option<&[Listed]>, not_read: &mut Vec<NotRead>) -> Vec<Job> {
    let mut jobs = Vec::new();
    let mut job = |job, program: &str| {
        jobs.push(Job {
            job,
            program: outside(program),
        });
    };
    if let Ok(link) = fs::read_link("/etc/systemd/system/display-manager.service")
        && let Some(name) = link.file_stem()
    {
        job("Sign-in screen", &name.to_string_lossy());
    }
    for name in TIME_SERVICES.split_whitespace().filter_map(|u| u.strip_prefix("unit:")) {
        let unit = format!("{name}.service");
        if units.is_some_and(|all| all.iter().any(|u| u.name == unit && u.active == "active")) {
            job("Time service", name);
        }
    }
    let guards = checks::guards();
    match guards.firewall {
        Guard::On { name, .. } => job("Firewall", name),
        Guard::Off => job("Firewall", "none running"),
        Guard::Unknown => not_read.push(NotRead::new("firewall", "which one is in force could not be told")),
    }
    if guards.apparmor {
        job("Program confinement", "AppArmor");
    }
    if let Some(enforcing) = guards.selinux {
        job(
            "Program confinement",
            if enforcing {
                "SELinux"
            } else {
                "SELinux (not enforcing)"
            },
        );
    }
    jobs
}

fn notes(path: &PathBuf, not_read: &mut Vec<NotRead>) -> Vec<String> {
    let read = || -> std::io::Result<String> {
        // a pipe would block for ever
        if !fs::metadata(path)?.is_file() {
            return Err(std::io::Error::other("not a regular file"));
        }
        let mut bytes = Vec::new();
        fs::File::open(path)?.take(NOTES_BYTES).read_to_end(&mut bytes)?;
        Ok(String::from_utf8_lossy(&bytes).into_owned())
    };
    match read() {
        Ok(text) => text.trim_end().lines().map(outside).collect(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(e) => {
            not_read.push(NotRead::new("your notes", e.to_string()));
            Vec::new()
        }
    }
}

fn collector(socket: Option<PathBuf>, not_read: &mut Vec<NotRead>) -> Option<&'static str> {
    let Some(socket) = socket else {
        let why = "XDG_RUNTIME_DIR is not set, so its socket cannot be found";
        not_read.push(NotRead::new("collector", why));
        return None;
    };
    match connect(&socket, COLLECTOR_TAKES) {
        Ok(_) => Some("running"),
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
            not_read.push(NotRead::new("collector", REFUSED));
            None
        }
        Err(e) if e.kind() == std::io::ErrorKind::TimedOut => {
            not_read.push(NotRead::new("collector", outside(&e.to_string())));
            None
        }
        Err(_) => Some("not running"),
    }
}

pub fn gather(here: &Here) -> Data {
    let mut not_read = Vec::new();
    let inventory = hardware::read_inventory();
    let cpu = fs::read_to_string("/proc/cpuinfo").unwrap_or_default();
    let meminfo = fs::read_to_string("/proc/meminfo").unwrap_or_default();
    let units = units::connect(false)
        .and_then(|m| m.list_units())
        .map_err(|why| {
            let why = if here.system_bus_refused {
                REFUSED.into()
            } else {
                outside(&why)
            };
            not_read.push(NotRead::new("services", why));
        })
        .ok();
    let collector = collector(sysman_config::socket_path(), &mut not_read);
    let helper = units.as_ref().map(|all| {
        let on = |u: &Listed| u.name == sysman_data::systemd::HELPER.name && u.active == "active";
        if all.iter().any(on) { "running" } else { "not running" }
    });
    if helper.is_none() {
        not_read.push(NotRead::new("helper", "systemd could not be asked"));
    }
    let chassis = inventory
        .dmi
        .get("chassis_type")
        .and_then(|k| k.parse().ok())
        .map(hardware::chassis);
    let machine = [
        hardware::product_title(&inventory.dmi),
        chassis.map(|c| format!("({c})")),
    ];
    let machine: Vec<String> = machine.into_iter().flatten().collect();
    let mountinfo = fs::read_to_string("/proc/self/mountinfo").unwrap_or_else(|e| {
        not_read.push(NotRead::new("disks", e.to_string()));
        String::new()
    });
    let disks = disks(&mountinfo, spaces, &mut not_read);
    let jobs = jobs(units.as_deref(), &mut not_read);
    if here.own_processes {
        not_read.push(NotRead::new("init", "not seen from here"));
    }
    let user_notes = notes(&sysman_data::prefs::config_dir().join("notes.md"), &mut not_read);
    Data {
        system: inventory.os.as_deref().map(outside),
        architecture: std::env::consts::ARCH,
        kernel: file("/proc/sys/kernel/osrelease"),
        machine: (!machine.is_empty()).then(|| outside(&machine.join(" "))),
        desktop: env("XDG_CURRENT_DESKTOP"),
        session: env("XDG_SESSION_TYPE"),
        processor: field(&cpu, "model name").map(outside),
        processor_threads: Some(cpu.lines().filter(|l| l.starts_with("processor")).count()).filter(|n| *n > 0),
        memory_total_bytes: memory(&meminfo, "MemTotal"),
        memory_available_bytes: memory(&meminfo, "MemAvailable"),
        swap_total_bytes: memory(&meminfo, "SwapTotal"),
        graphics: graphics(&inventory),
        disks,
        network: interfaces(Path::new("/sys/class/net")),
        package_managers: MANAGERS.iter().filter(|m| on_path(m.0)).map(|m| m.1).collect(),
        init: file("/proc/1/comm")
            .filter(|_| !here.own_processes)
            .map(|c| outside(&c)),
        jobs,
        collector,
        helper,
        sysman_version: env!("CARGO_PKG_VERSION"),
        user_notes,
        more: Vec::new(),
        not_read,
    }
}

fn limited(mut data: Data, limit: usize) -> Data {
    const COMMAND: &str = "sysmanctl about";
    let more = [
        common::cut(&mut data.graphics, limit, "graphics cards", COMMAND),
        common::cut(&mut data.disks, limit, "disks", COMMAND),
        common::cut(&mut data.network, limit, "network interfaces", COMMAND),
        common::cut(&mut data.user_notes, limit, "lines of your notes", COMMAND),
    ];
    data.more = more.into_iter().flatten().collect();
    data
}

fn text(data: &Data) -> String {
    let mut out = String::new();
    let size = |b: u64| bytes(b as f64);
    let mut line = |label: &str, value: Option<String>| {
        if let Some(value) = value {
            let _ = writeln!(out, "{label}: {value}");
        }
    };
    line(
        "System",
        data.system.as_ref().map(|s| format!("{s}, {}", data.architecture)),
    );
    line("Kernel", data.kernel.clone());
    line("Machine", data.machine.clone());
    let session = data.session.as_ref().map_or_else(String::new, |s| format!(" ({s})"));
    line(
        "Desktop",
        Some(format!(
            "{}{session}",
            data.desktop.as_deref().unwrap_or("none in this session")
        )),
    );
    let threads = data
        .processor_threads
        .map_or_else(String::new, |n| format!(", {n} threads"));
    line("Processor", data.processor.as_ref().map(|p| format!("{p}{threads}")));
    line(
        "Memory",
        data.memory_total_bytes.map(|total| {
            let free = data
                .memory_available_bytes
                .map_or_else(String::new, |b| format!(", {} available", size(b)));
            let swap = data
                .swap_total_bytes
                .map_or_else(String::new, |b| format!(", swap {}", size(b)));
            format!("{}{free}{swap}", size(total))
        }),
    );
    for g in &data.graphics {
        let driver = g.driver.as_ref().map_or_else(String::new, |d| format!(", driver {d}"));
        line("Graphics", Some(format!("{}{driver}", g.name)));
    }
    for d in &data.disks {
        let room = format!("{} free of {}", size(d.free_bytes), size(d.total_bytes));
        let file_system = unit_named(&d.file_system);
        line("Disk", Some(format!("{} {file_system}, {room}", named(&d.mount))));
    }
    for i in &data.network {
        let state = i.state.as_ref().map_or_else(String::new, |s| format!(", {s}"));
        let which = match (&i.name, i.count) {
            // that one is this program's words
            (Some(name), _) if name.ends_with("(address left out)") => format!(" {name}"),
            (Some(name), _) => format!(" {}", unit_named(name)),
            (None, count) => format!(", {} of them", count.unwrap_or(1)),
        };
        line("Network", Some(format!("{}{which}{state}", i.kind)));
    }
    let managers = data.package_managers.join(", ");
    line("Packages", (!managers.is_empty()).then_some(managers));
    line("Init", data.init.clone());
    for j in &data.jobs {
        line(j.job, Some(j.program.clone()));
    }
    line("sysman", Some(data.sysman_version.to_owned()));
    line("Collector", data.collector.map(str::to_owned));
    line("Helper", data.helper.map(str::to_owned));
    for more in &data.more {
        let _ = writeln!(out, "{}", more.line());
    }
    common::not_read_text(&mut out, &data.not_read);
    if !data.user_notes.is_empty() {
        out.push_str("Notes written by the user (notes.md):\n");
        for note in &data.user_notes {
            let _ = match note.trim() {
                "" => writeln!(out),
                _ => writeln!(out, "  {}", named(note)),
            };
        }
    }
    out
}

fn report(data: Data, options: &Options, now_us: u64) -> Report {
    let data = limited(data, options.limit.unwrap_or(LIMIT));
    Report {
        answered: true,
        text: common::render(options, "about", (now_us, &TimeZone::system()), &data, || text(&data)),
    }
}

pub fn run(options: &Options) -> Report {
    report(gather(&options.here), options, common::now_us())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::common::Format;
    use crate::common::tests::{HOSTILE, only_quoted};

    #[test]
    fn a_disk_that_does_not_answer_is_named_and_not_left_out() {
        // without a word, a failing disk would look like one that was never there
        let line = |dev: &str, at: &str| format!("1 1 {dev} / {at} rw - ext4 /dev/sd{dev} rw\n");
        let mounts = line("8:1", "/") + &line("8:2", "/data");
        let ask = |mounts: &[String]| {
            let space = Space {
                total: 10,
                used: 4,
                available: 5,
            };
            let of = |m: &String| match m.as_str() {
                "/" => Ok(space),
                _ => Err(std::io::Error::other("it took too long")),
            };
            mounts.iter().map(of).collect()
        };
        let mut not_read = Vec::new();
        let disks = disks(&mounts, ask, &mut not_read);
        assert_eq!((disks.len(), disks[0].free_bytes), (1, 5));
        let missed = NotRead::of_name("disk ", "/data", "it took too long", named);
        assert_eq!(not_read, [missed]);
    }

    fn made_up() -> Data {
        let disk = |mount: &str| Disk {
            mount: mount.into(),
            file_system: "ext4".into(),
            total_bytes: 2 << 30,
            free_bytes: 1 << 30,
        };
        Data {
            system: Some("Made Up Linux".into()),
            architecture: "x86_64",
            disks: vec![disk("/"), disk("/var")],
            collector: Some("not running"),
            user_notes: vec!["the backup disk is in the drawer".into()],
            not_read: vec![NotRead::new("services", "no systemd")],
            sysman_version: "0.0.0",
            ..Data::default()
        }
    }

    fn shown(format: Format, limit: usize) -> String {
        let options = Options {
            format,
            limit: Some(limit),
            since: None,
            ..Options::default()
        };
        report(made_up(), &options, 0).text
    }

    #[test]
    fn a_sandbox_is_said_first_in_text_and_as_its_own_field_in_json() {
        let here = Here {
            limited: true,
            ..Here::default()
        };
        let asked = |format| {
            let options = Options {
                format,
                here,
                ..Options::default()
            };
            report(made_up(), &options, 0).text
        };
        let text = asked(Format::Text);
        assert!(
            text.starts_with(&format!("{}\nSystem: ", crate::here::LIMITED)),
            "{text}"
        );
        let json: serde_json::Value = serde_json::from_str(&asked(Format::Json)).unwrap();
        assert_eq!(json["limited"], crate::here::LIMITED);
        assert!(!shown(Format::Text, 1).contains("sandbox"));
        assert!(!shown(Format::Json, 1).contains("limited"));
    }

    #[test]
    fn text_and_json_tell_the_same_and_the_users_words_are_marked_as_theirs() {
        let text = shown(Format::Text, 1);
        assert!(text.contains("Disk: \"/\" ext4, 1.0 GB free of 2.0 GB\n"), "{text}");
        assert!(
            text.contains("1 more of the disks. Show all: sysmanctl about --limit 2"),
            "{text}"
        );
        assert!(text.contains("Not read:\n  services: no systemd"), "{text}");
        assert!(
            text.ends_with("Notes written by the user (notes.md):\n  \"the backup disk is in the drawer\""),
            "{text}"
        );
        let json: serde_json::Value = serde_json::from_str(&shown(Format::Json, 1)).unwrap();
        assert_eq!(json["command"], "about");
        assert_eq!(json["disks"][0]["total_bytes"], 2u64 << 30);
        assert_eq!(json["disks"].as_array().unwrap().len(), 1);
        assert_eq!(json["user_notes"][0], "the backup disk is in the drawer");
        assert_eq!(json["not_read"][0]["why"], "no systemd");
    }

    #[test]
    fn a_socket_that_refuses_is_not_told_as_a_collector_that_does_not_run() {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("sysman.sock");
        let asked = |socket: &Path| {
            let mut not_read = Vec::new();
            (collector(Some(socket.into()), &mut not_read), not_read)
        };
        assert_eq!(asked(&socket), (Some("not running"), Vec::new()));
        let _listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
        fs::set_permissions(&socket, std::os::unix::fs::PermissionsExt::from_mode(0o000)).unwrap();
        // root may open anything
        if !rustix::process::getuid().is_root() {
            assert_eq!(asked(&socket), (None, vec![NotRead::new("collector", REFUSED)]));
        }
    }

    #[test]
    fn dozens_of_container_interfaces_are_one_line_and_real_ones_stay_named() {
        let one = |name: &str, kind: &str| Interface {
            name: Some(name.into()),
            kind: kind.into(),
            state: Some("up".into()),
            count: None,
        };
        let all = vec![
            one("enp3s0", "wired"),
            one("br-a", "bridge"),
            one("br-b", "bridge"),
            one("veth1", "virtual"),
            one("veth2", "virtual"),
            one("veth3", "virtual"),
        ];
        let data = Data {
            network: folded(all, |name| name.starts_with("veth")),
            ..made_up()
        };
        let options = Options {
            format: Format::Text,
            limit: None,
            since: None,
            ..Options::default()
        };
        let text = report(data, &options, 0).text;
        assert!(
            text.contains("Network: wired enp3s0, up\nNetwork: bridge br-a, up\nNetwork: bridge br-b, up\nNetwork: virtual, 3 of them, up\n"),
            "{text}"
        );
    }

    #[test]
    fn an_interface_named_after_its_address_does_not_give_it_away() {
        assert_eq!(interface_name("enx001122aabbcc"), "enx(address left out)");
        assert_eq!(interface_name("enp3s0"), "enp3s0");
    }

    #[test]
    fn a_hostile_name_stays_inside_its_quotes() {
        let mut data = made_up();
        data.disks[0].mount = HOSTILE.into();
        data.disks[0].file_system = HOSTILE.into();
        data.network = vec![Interface {
            name: Some(HOSTILE.into()),
            kind: "virtual".into(),
            state: None,
            count: None,
        }];
        data.user_notes = vec![HOSTILE.into()];
        data.not_read = vec![NotRead::of_name("disk ", HOSTILE, "it took too long", named)];
        only_quoted(&text(&data));
    }
}
