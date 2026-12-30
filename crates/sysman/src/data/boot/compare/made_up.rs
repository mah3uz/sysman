use journal::packages::{self, Action};

use super::*;
use crate::data::boot::{Activation, Boot, Phase, PhaseKind};
use crate::data::changes::{Check, PackageChange, Source, Subject};
use crate::data::logs::now_us;

const MS: u64 = 1_000;
const DAY: u64 = 86_400 * SECOND;
const OLD_KERNEL: &str = "6.17.1-arch1-1";
const NEW_KERNEL: &str = "6.17.2-arch1-1";
const UNITS: [(&str, u64, u64); 12] = [
    ("systemd-udevd.service", 4_100, 90),
    ("boot.mount", 4_600, 40),
    ("home.mount", 4_610, 60),
    ("systemd-tmpfiles-setup.service", 4_800, 110),
    ("dbus-broker.service", 5_200, 80),
    ("NetworkManager.service", 5_400, 700),
    ("bluetooth.service", 5_500, 300),
    ("NetworkManager-wait-online.service", 6_100, 2_300),
    ("docker.service", 8_500, 1_900),
    ("cups.service", 6_200, 200),
    ("shadow.timer", 5_000, 0),
    ("gdm.service", 6_300, 400),
];
const OWN_UNITS: [&str; 3] = ["pipewire.service", "wireplumber.service", "xdg-desktop-portal.service"];
const DEVICES: [&str; 8] = [
    "pci 0000:01:00.0: [10de:2684] type 00 class 0x030000 PCIe Legacy Endpoint",
    "pci 0000:0b:00.0: [8086:2725] type 00 class 0x028000 PCIe Endpoint",
    "pci 0000:0c:00.0: [1022:1487] type 00 class 0x040300 PCIe Endpoint",
    "usb 1-2: New USB device found, idVendor=046d, idProduct=c08b, bcdDevice=27.03",
    "usb 1-2: Product: G502 HERO Gaming Mouse",
    "usb 1-6: New USB device found, idVendor=8087, idProduct=0032, bcdDevice= 0.00",
    "usb 1-6: Product: AX210 Bluetooth",
    "usb 1-6: Manufacturer: Intel",
];

pub struct Made(Side);

impl Made {
    pub fn start(at_us: u64, kernel: &str) -> Self {
        let mut made = Self(Side {
            at_us,
            to_us: WITHIN_US,
            ..Side::default()
        });
        made.kernel(0, 5, &format!("Linux version {kernel} (linux@archlinux) (gcc) #1 SMP"));
        made
    }

    pub fn usual(at_us: u64, kernel: &str) -> Self {
        let mut made = Self::start(at_us, kernel);
        made.kernel(1, 6, "DMI: Maker Board/X670, BIOS F31 09/02/2026");
        for (i, line) in DEVICES.iter().enumerate() {
            made.kernel(900 + 10 * i as u64, 6, line);
        }
        let seed = at_us / SECOND % 900;
        made.kernel(2_100, 4, &format!("nvidia: module license taints kernel {seed}."));
        for (name, began, took) in UNITS {
            made.unit(name, false, began + seed / 4, took);
        }
        made.line(
            5_900,
            4,
            "NetworkManager.service",
            &format!("<warn>  [{seed}.01] ifcfg: no connection {seed}"),
        );
        made.finish(5_200, 12_400);
        for name in OWN_UNITS {
            made.unit(name, true, 21_000, 150);
        }
        made.sign_in(21_400);
        made
    }

    fn entry(&self, since_ms: u64, fields: &[(&str, &str)]) -> Entry {
        let mut fields: BTreeMap<String, String> = fields.iter().map(|&(k, v)| (k.into(), v.into())).collect();
        fields.insert(MONOTONIC.into(), (since_ms * MS).to_string());
        Entry {
            t_us: self.0.at_us + since_ms * MS,
            fields,
        }
    }

    pub fn kernel(&mut self, since_ms: u64, priority: u8, text: &str) {
        self.0.kernel.note(self.0.at_us + since_ms * MS, since_ms * MS, text);
        let priority = priority.to_string();
        let e = self.entry(
            since_ms,
            &[("_TRANSPORT", "kernel"), ("PRIORITY", &priority), ("MESSAGE", text)],
        );
        self.0.note_line(&e, since_ms * MS);
    }

    pub fn line(&mut self, since_ms: u64, priority: u8, unit: &str, text: &str) {
        let priority = priority.to_string();
        let e = self.entry(
            since_ms,
            &[("_SYSTEMD_UNIT", unit), ("PRIORITY", &priority), ("MESSAGE", text)],
        );
        self.0.note_line(&e, since_ms * MS);
    }

    fn told(&mut self, since_ms: u64, unit: &str, user: bool, more: &[(&str, &str)]) {
        let field = if user { "USER_UNIT" } else { "UNIT" };
        let fields: Vec<(&str, &str)> = more.iter().copied().chain([(field, unit)]).collect();
        let e = self.entry(since_ms, &fields);
        self.0.note_unit(&e);
    }

    pub fn unit(&mut self, name: &str, user: bool, began_ms: u64, took_ms: u64) {
        self.forget(name);
        self.told(began_ms, name, user, &[("MESSAGE_ID", STARTING)]);
        self.told(
            began_ms + took_ms,
            name,
            user,
            &[("MESSAGE_ID", STARTED), ("JOB_RESULT", "done")],
        );
    }

    pub fn fail(&mut self, name: &str, user: bool, since_ms: u64, result: &str) {
        self.forget(name);
        self.told(
            since_ms,
            name,
            user,
            &[("MESSAGE_ID", ids::UNIT_FAILURE), ("UNIT_RESULT", result)],
        );
        self.told(
            since_ms,
            name,
            user,
            &[("MESSAGE_ID", START_FAILED), ("JOB_RESULT", "failed")],
        );
    }

    pub fn forget(&mut self, name: &str) {
        self.0.units.retain(|key, _| key.name != name);
    }

    pub fn without_device(&mut self, slot: &str) {
        let at = self.0.at_us;
        let version = self.0.kernel.version().unwrap_or_default().to_owned();
        self.0.kernel = Lines::default();
        self.kernel(0, 5, &format!("Linux version {version} (linux@archlinux)"));
        self.kernel(1, 6, "DMI: Maker Board/X670, BIOS F31 09/02/2026");
        for (i, line) in DEVICES.iter().filter(|l| !l.starts_with(slot)).enumerate() {
            let since = (900 + 10 * i as u64) * MS;
            self.0.kernel.note(at + since, since, line);
        }
    }

    pub fn finish(&mut self, kernel_ms: u64, userspace_ms: u64) {
        let (kernel, userspace) = ((kernel_ms * MS).to_string(), (userspace_ms * MS).to_string());
        let text = format!(
            "Startup finished in 14.219s (firmware) + 5.357s (loader) + {kernel_ms}ms (kernel) + {userspace_ms}ms (userspace) = 1min."
        );
        let e = self.entry(
            kernel_ms + userspace_ms,
            &[
                ("MESSAGE_ID", STARTUP_FINISHED),
                ("_PID", "1"),
                ("_UID", "0"),
                ("_BOOT_ID", "a3c94e1f27d84b6e9f0c5d7a1b2e3f40"),
                ("KERNEL_USEC", &kernel),
                ("USERSPACE_USEC", &userspace),
                ("MESSAGE", &text),
            ],
        );
        (self.0.finished, self.0.timed) = (None, None);
        self.0.note_unit(&e);
    }

    pub fn sign_in(&mut self, since_ms: u64) {
        self.0.user_finished = Some(since_ms * MS);
    }

    pub fn ends(&mut self, since_ms: u64) {
        self.0.to_us = since_ms * MS;
    }

    pub fn unfinished(&mut self) {
        (self.0.finished, self.0.timed, self.0.user_finished) = (None, None, None);
    }

    pub fn side(self) -> Side {
        self.0
    }
}

pub fn package(name: &str, before: &str, after: &str, role: Option<Role>, us: u64) -> Change {
    Change {
        when: When::at(us),
        kind: Kind::Package(PackageChange::Upgraded),
        name: name.into(),
        before: Some(before.into()),
        after: Some(after.into()),
        role,
        touches: vec![Thing::Package(name.into())],
        more: 0,
        with_packages: false,
        source: Source::PacmanLog,
    }
}

pub fn file(path: &str, us: u64) -> Change {
    Change {
        kind: Kind::FileWritten,
        name: path.into(),
        before: None,
        after: None,
        touches: vec![Thing::Path(path.into())],
        source: Source::FileTimes,
        ..package(path, "", "", None, us)
    }
}

pub fn changes(changes: Vec<Change>) -> Changes {
    Changes {
        changes,
        checked: vec![Check {
            subject: Subject::Packages,
            unread: None,
        }],
        ..Changes::default()
    }
}

fn update(us: u64) -> Vec<Change> {
    vec![
        package("linux", "6.17.1.arch1-1", "6.17.2.arch1-1", Some(Role::Kernel), us),
        package("networkmanager", "1.54.1-1", "1.54.2-1", Some(Role::Network), us),
        package("mesa", "1:26.2.4-1", "1:26.2.5-1", Some(Role::Graphics), us),
        package("firefox", "148.0-1", "148.0.1-1", None, us),
        package("ripgrep", "15.0.0-1", "15.1.0-1", None, us),
        package("thunderbird", "146.0-1", "146.0.1-1", None, us),
        file("/etc/NetworkManager/conf.d/20-dns.conf", us + 3_600 * SECOND),
        file("/home/alex/.config/btop/btop.conf", us + 4_000 * SECOND),
    ]
}

pub fn trend(userspace_ms: u64) -> Vec<Recorded> {
    let now = now_us();
    let days = 24u64;
    let boots = (0..=days).map(|i| {
        let last = i == days;
        let ago = (days - i) * DAY + if last { 5 * 60 * SECOND } else { i % 5 * 3_000 * SECOND };
        let mut start = Made::usual(now - ago, OLD_KERNEL);
        start.finish(
            5_200 + i % 4 * 120,
            if last { userspace_ms } else { 12_400 + i % 7 * 310 },
        );
        let mut boot = start.side().timed.expect("finished");
        boot.id = format!("{i:032x}");
        if i % 9 == 4 || (last && userspace_ms > 20_000) {
            let change = |name: &str| packages::Change {
                action: Action::Upgraded,
                name: name.into(),
                old: None,
                new: None,
            };
            boot.changes = ["linux", "networkmanager", "mesa", "firefox", "ripgrep"]
                .map(change)
                .into();
        }
        boot
    });
    boots.collect()
}

pub fn case(what: &str) -> Option<Comparison> {
    let now = now_us() - 5 * 60 * SECOND;
    let then = now - DAY - 3 * 3_600 * SECOND;
    let between = then + 8 * 3_600 * SECOND;
    let mut earlier = Made::usual(then, OLD_KERNEL);
    let mut this = Made::usual(now, OLD_KERNEL);
    let changed = match what {
        "slow" => {
            this = Made::usual(now, NEW_KERNEL);
            this.unit("NetworkManager-wait-online.service", false, 6_100, 60_000);
            this.unit("docker.service", false, 66_200, 8_400);
            this.unit("tailscaled.service", false, 7_000, 900);
            this.forget("cups.service");
            this.finish(5_300, 70_100);
            this.sign_in(80_000);
            this.kernel(
                6_300,
                4,
                "igc 0000:0a:00.0 enp10s0: PCIe link lost, device now detached",
            );
            this.line(
                12_000,
                4,
                "NetworkManager.service",
                "<warn>  [1798.4] dhcp4 (enp10s0): request timed out",
            );
            this.line(
                24_000,
                4,
                "NetworkManager.service",
                "<warn>  [1810.4] dhcp4 (enp10s0): request timed out",
            );
            update(between)
        }
        "device" => {
            this.without_device("usb 1-6");
            this.fail("bluetooth.service", false, 9_000, "exit-code");
            this.fail("wireplumber.service", true, 21_300, "timeout");
            this.kernel(3_000, 3, "usb 1-6: device descriptor read/64, error -71");
            this.kernel(3_400, 3, "usb 1-6: device not accepting address 7, error -71");
            this.line(
                9_000,
                3,
                "bluetooth.service",
                "Failed to start: no adapter was found on this computer",
            );
            vec![
                package("bluez", "5.84-1", "5.85-1", Some(Role::Bluetooth), between),
                package("firefox", "148.0-1", "148.0.1-1", None, between),
                file("/home/alex/.config/btop/btop.conf", between),
            ]
        }
        "same" => vec![package("ripgrep", "15.0.0-1", "15.1.0-1", None, between)],
        "incomplete" => {
            earlier.unfinished();
            earlier.ends(14_000);
            earlier.kernel(12_500, 2, "mce: [Hardware Error]: Machine check events logged");
            this.fail("docker.service", false, 9_000, "exit-code");
            update(between)
        }
        _ => return None,
    };
    Some(compare(
        &this.side(),
        &earlier.side(),
        &Habit::default(),
        changes(changed),
    ))
}

pub fn boot(userspace_ms: u64) -> Boot {
    let phases = [
        (PhaseKind::Firmware, -19_576, 14_219),
        (PhaseKind::Loader, -5_357, 5_357),
        (PhaseKind::Kernel, 0, 5_200),
        (PhaseKind::Userspace, 5_200, userspace_ms),
    ];
    let slow = userspace_ms > 20_000;
    let units = UNITS.iter().map(|&(name, began, took)| Activation {
        name: name.into(),
        start_us: (began * MS) as i64,
        length_us: Some(if slow && name.contains("wait-online") {
            60_000 * MS
        } else {
            took * MS
        }),
        waited_for: None,
    });
    Boot {
        phases: phases
            .map(|(kind, start, length)| Phase {
                kind,
                start_us: start * MS as i64,
                length_us: Some(length * MS),
            })
            .into(),
        starting: false,
        units: units.collect(),
        chain: Vec::new(),
    }
}
