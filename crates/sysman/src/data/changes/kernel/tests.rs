use super::*;

const DAY: u64 = 86_400_000_000;
const MIN: u64 = 60_000_000;

fn boot(first_us: u64, last_us: u64, lines: &[(u64, &str)]) -> Boot {
    let mut boot = Boot {
        first_us,
        last_us,
        ended: true,
        ..Boot::default()
    };
    for (after, line) in lines {
        boot.note(first_us + after, *after, line);
    }
    boot
}

const MOUSE: &str = "usb 1-2: New USB device found, idVendor=046D, idProduct=c08b, bcdDevice=27.03";
const VERSION: &str = "Linux version 6.1.0-1 (build@host) (gcc) #1 SMP";
const NEWER: &str = "Linux version 6.2.0-1 (build@host) (gcc) #1 SMP";

fn all(from: u64, to: u64) -> Range {
    Range { from, to }
}

fn short(changes: &[Change]) -> Vec<(Kind, &str, When)> {
    changes.iter().map(|c| (c.kind, c.name.as_str(), c.when)).collect()
}

#[test]
fn kernel_and_firmware_versions_are_compared_from_one_start_to_the_next() {
    let boots = [
        boot(
            DAY,
            2 * DAY,
            &[(0, VERSION), (1, "DMI: Maker Board/X, BIOS F5 01/02/2025")],
        ),
        boot(
            3 * DAY,
            4 * DAY,
            &[(0, NEWER), (1, "DMI: Maker Board/X, BIOS F5 01/02/2025")],
        ),
        boot(
            5 * DAY,
            6 * DAY,
            &[(0, NEWER), (1, "DMI: Maker Board/X, BIOS F6 05/02/2026")],
        ),
    ];
    let found = versions(&boots, all(DAY, 6 * DAY));
    assert_eq!(
        short(&found),
        [
            (Kind::Kernel, "Linux", When::between(2 * DAY, 3 * DAY)),
            (Kind::Firmware, "BIOS", When::between(4 * DAY, 5 * DAY)),
        ]
    );
    assert_eq!(found[0].before.as_deref(), Some("6.1.0-1"));
    assert_eq!(found[1].after.as_deref(), Some("F6 05/02/2026"));
    assert!(
        versions(&boots, all(5 * DAY + 1, 6 * DAY)).is_empty(),
        "before the range"
    );
}

#[test]
fn a_clock_that_was_wrong_at_start_does_not_give_a_time_before_the_last_boot_ended() {
    let boots = [
        boot(2 * DAY, 3 * DAY, &[(0, VERSION)]),
        boot(DAY, 4 * DAY, &[(0, NEWER)]),
    ];
    assert_eq!(versions(&boots, all(0, 5 * DAY))[0].when, When::at(3 * DAY));
}

#[test]
fn a_device_that_went_and_came_back_is_no_change() {
    let boots = [
        boot(DAY, 2 * DAY, &[(0, VERSION), (1, MOUSE)]),
        boot(3 * DAY, 4 * DAY, &[(0, VERSION)]),
        boot(
            5 * DAY,
            6 * DAY,
            &[
                (0, VERSION),
                (1, &MOUSE.replace("1-2", "3-4")),
                (30 * MIN, "usb 3-4: USB disconnect, device number 5"),
                (31 * MIN, MOUSE),
            ],
        ),
    ];
    assert_eq!(
        devices(&boots, all(2 * DAY, 6 * DAY)),
        [],
        "another port is the same mouse"
    );
    assert_eq!(
        short(&devices(&boots[..2], all(2 * DAY, 4 * DAY))),
        [(Kind::DeviceLost, "usb 046d:c08b", When::between(2 * DAY, 3 * DAY))],
        "asked before it came back, it was gone"
    );
}

#[test]
fn a_device_is_lost_between_the_boot_that_had_it_and_the_one_that_did_not() {
    let lines = [
        (0, VERSION),
        (1, MOUSE),
        (2, "usb 1-2: Product: G502 Mouse"),
        (3, "usb 1-2: Manufacturer: Logitech"),
    ];
    let boots = [
        boot(DAY, 2 * DAY, &lines),
        boot(3 * DAY, 4 * DAY, &[(0, VERSION)]),
        boot(5 * DAY, 6 * DAY, &[(0, VERSION)]),
    ];
    let found = devices(&boots, all(DAY + MIN, 6 * DAY));
    assert_eq!(
        short(&found),
        [(Kind::DeviceLost, "Logitech G502 Mouse", When::between(2 * DAY, 3 * DAY))]
    );
    assert_eq!(found[0].touches, [Thing::Device("usb 046d:c08b".into())]);
}

#[test]
fn plugging_and_unplugging_while_running_have_their_own_time_but_shutting_down_is_no_loss() {
    let boots = [
        boot(
            DAY,
            2 * DAY,
            &[
                (0, VERSION),
                (1, MOUSE),
                (60 * MIN, "usb 1-7: New USB device found, idVendor=0bda, idProduct=1111"),
                (DAY - 1, "usb 1-2: USB disconnect, device number 3"),
            ],
        ),
        boot(
            3 * DAY,
            4 * DAY,
            &[
                (0, VERSION),
                (1, MOUSE),
                (10 * MIN, "usb 1-7: New USB device found, idVendor=0bda, idProduct=1111"),
            ],
        ),
    ];
    let found = devices(&boots[..1], all(DAY + MIN, 2 * DAY));
    assert_eq!(
        short(&found),
        [(Kind::DeviceAdded, "usb 0bda:1111", When::at(DAY + 60 * MIN))]
    );
    assert_eq!(
        short(&devices(&boots, all(DAY + MIN, 4 * DAY))),
        [(Kind::DeviceAdded, "usb 0bda:1111", When::at(3 * DAY + 10 * MIN))]
    );
}

#[test]
fn one_of_two_equal_drives_can_be_lost() {
    let drive = "ata1.00: ATA-11: Example SSD 1TB, RVT04B6Q, max UDMA/133";
    let boots = [
        boot(
            DAY,
            2 * DAY,
            &[(0, VERSION), (1, drive), (2, &drive.replace("ata1", "ata2"))],
        ),
        boot(3 * DAY, 4 * DAY, &[(0, VERSION), (1, drive)]),
    ];
    let found = devices(&boots, all(DAY + MIN, 4 * DAY));
    assert_eq!(
        short(&found),
        [(Kind::DeviceLost, "Example SSD 1TB", When::between(2 * DAY, 3 * DAY))]
    );
    assert_eq!(found[0].role, Some(Role::Storage));
}

#[test]
fn a_boot_whose_first_lines_are_gone_proves_no_loss_and_is_said() {
    let boots = [
        boot(DAY, 2 * DAY, &[(0, VERSION), (1, MOUSE)]),
        boot(3 * DAY, 4 * DAY, &[(0, "audit: a line that is not the first")]),
    ];
    assert_eq!(devices(&boots, all(DAY + MIN, 4 * DAY)), []);
    let (kernel, devices) = unread(&boots, all(DAY + MIN, 4 * DAY), false);
    assert_eq!(kernel, devices);
    assert!(kernel[0].contains("1 of 2 starts"), "{kernel:?}");
}

#[test]
fn an_empty_or_late_journal_is_said() {
    let range = all(DAY, 4 * DAY);
    assert_eq!(unread(&[], range, false).0.len(), 1);
    let late = [boot(2 * DAY, 3 * DAY, &[(0, VERSION), (1, MOUSE)])];
    assert_eq!(unread(&late, range, false).1, [LATE]);
    assert_eq!(devices(&late, range), [], "nothing before it to compare with");
    assert_eq!(unread(&late, all(2 * DAY, 4 * DAY), true).1, [CUT]);
}

#[test]
fn drives_cards_and_boards_are_found_whatever_their_bus() {
    let found = |lines: &[&str]| {
        let lines: Vec<(u64, &str)> = lines.iter().map(|l| (0, *l)).collect();
        boot(0, 0, &lines)
            .events
            .into_iter()
            .map(|(_, _, e)| match e {
                Event::On(slot, device) => (slot, device.id),
                other => panic!("{other:?}"),
            })
            .collect::<Vec<_>>()
    };
    let one = |slot: &str, id: &str| vec![(slot.to_owned(), id.to_owned())];
    assert_eq!(
        found(&["pci 0000:01:00.0: [144d:a80c] type 00 class 0x010802 PCIe Endpoint"]),
        one("pci 0000:01:00.0", "pci 144d:a80c")
    );
    assert_eq!(
        found(&["pci 0000:00:18.3: [1022:14e3] type 00 class 0x060000"]),
        [],
        "bridges and the board's own parts are not devices a person knows"
    );
    assert_eq!(
        found(&["scsi 2:0:0:0: Direct-Access     SEAGATE  ST8000NM001A     E002 PQ: 0 ANSI: 7"]),
        one("scsi 2:0:0:0", "drive SEAGATE ST8000NM001A")
    );
    assert_eq!(
        found(&["scsi 0:0:0:0: Direct-Access     ATA      Example SSD      4B6Q PQ: 0 ANSI: 5"]),
        [],
        "its ata line has the full name"
    );
    assert_eq!(
        found(&[
            "scsi host6: uas",
            "scsi 6:0:0:0: Direct-Access     Vendor   Stick            1.00 PQ: 0 ANSI: 6"
        ]),
        [],
        "its usb line is there already"
    );
    assert_eq!(
        found(&["mmcblk0: mmc0:0001 DG4064 58.2 GiB"]),
        one("mmc0", "drive DG4064")
    );
    assert_eq!(
        found(&["usb usb1: New USB device found, idVendor=1d6b, idProduct=0002"]),
        []
    );
    assert_eq!(
        found(&[
            "usb 1-1: New USB device found, idVendor=é",
            "pci ",
            "ata1.00: ",
            "mmcblk: x"
        ]),
        []
    );
}

#[test]
fn link_speed_lines_of_different_drivers_are_understood() {
    for (line, expected) in [
        (
            "r8169 0000:05:00.0 enp5s0: Link is Up - 1Gbps/Full - flow control rx/tx",
            Some(("enp5s0", Some(1000))),
        ),
        (
            "e1000e 0000:00:1f.6 eno1: NIC Link is Up 100 Mbps Full Duplex, Flow Control: None",
            Some(("eno1", Some(100))),
        ),
        (
            "igb 0000:04:00.0 enp4s0: igb: enp4s0 NIC Link is Up 1000 Mbps Full Duplex, Flow Control: RX",
            Some(("enp4s0", Some(1000))),
        ),
        (
            "e1000e: eno1 NIC Link is Up 1000 Mbps Full Duplex",
            Some(("eno1", Some(1000))),
        ),
        (
            "tg3 0000:02:00.0 eth0: Link is up at 1000 Mbps, full duplex",
            Some(("eth0", Some(1000))),
        ),
        (
            "i40e 0000:01:00.0 ens1: NIC Link is Up, 10 Gbps Full Duplex, Flow Control: None",
            Some(("ens1", Some(10000))),
        ),
        (
            "atlantic 0000:0b:00.0 enp11s0: atlantic: link change old 0 new 2500",
            Some(("enp11s0", Some(2500))),
        ),
        (
            "alx 0000:03:00.0 enp3s0: NIC Up: 1 Gbps Full",
            Some(("enp3s0", Some(1000))),
        ),
        ("igc 0000:0a:00.0 enp10s0: NIC Link is Down", Some(("enp10s0", None))),
        ("ata1: SATA link up 6.0 Gbps (SStatus 133 SControl 300)", None),
        ("pcieport 0000:00:1c.0: pciehp: Slot(3): Link Down", None),
        ("mlx5_core 0000:01:00.0 ens2: Link up", None),
    ] {
        let expected = expected.map(|(name, speed): (&str, Option<u32>)| Event::Link(name.into(), speed));
        assert_eq!(link(line), expected, "{line}");
    }
}

const UP: &str = "r8169 0000:05:00.0 enp5s0: Link is Up - 1Gbps/Full - flow control off";
const SLOW: &str = "r8169 0000:05:00.0 enp5s0: Link is Up - 100Mbps/Full - flow control off";
const DOWN: &str = "r8169 0000:05:00.0 enp5s0: Link is Down";

#[test]
fn a_link_that_stays_slower_is_a_change_and_one_that_passes_through_is_not() {
    let boots = [boot(
        DAY,
        3 * DAY,
        &[
            (5, UP),
            (10 * MIN, DOWN),
            (10 * MIN + 5, SLOW),
            (10 * MIN + 9, UP),
            (60 * MIN, DOWN),
            (60 * MIN + 5, SLOW),
        ],
    )];
    let found = links(&boots, all(DAY + 1, 3 * DAY));
    assert_eq!(
        short(&found),
        [(Kind::LinkSpeed, "enp5s0", When::at(DAY + 60 * MIN + 5))]
    );
    assert_eq!(
        (found[0].before.as_deref(), found[0].after.as_deref()),
        (Some("1 Gb/s"), Some("100 Mb/s"))
    );
}

#[test]
fn a_link_is_lost_only_while_the_computer_runs_on_without_it() {
    let mut now = boot(DAY, 2 * DAY, &[(5, UP), (60 * MIN, DOWN)]);
    now.ended = false;
    assert_eq!(
        short(&links(&[now], all(DAY + 1, 2 * DAY))),
        [(Kind::LinkLost, "enp5s0", When::at(DAY + 60 * MIN))]
    );
    let off = boot(DAY, DAY + 60 * MIN + 1, &[(5, UP), (60 * MIN, DOWN)]);
    assert_eq!(links(&[off], all(DAY + 1, 2 * DAY)), []);
}

#[test]
fn names_a_device_gives_itself_cannot_carry_control_characters() {
    let boots = [
        boot(DAY, 2 * DAY, &[(0, VERSION)]),
        boot(
            3 * DAY,
            4 * DAY,
            &[
                (0, VERSION),
                (1, MOUSE),
                (2, "usb 1-2: Product: Bad\u{1b}[31m\u{202e}Name"),
            ],
        ),
    ];
    let found = devices(&boots, all(DAY + MIN, 4 * DAY));
    assert_eq!(found[0].name, "Bad [31m Name");
}
