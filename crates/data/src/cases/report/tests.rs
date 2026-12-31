use jiff::tz::TimeZone;

use super::{private, report};
use crate::cases::{Case, Note};
use crate::logs::names::Names;

#[track_caller]
fn all(pairs: &[(&str, &str)]) {
    for (text, shown) in pairs {
        assert_eq!(private(text), *shown, "{text}");
    }
}

#[test]
fn the_name_of_a_wireless_network_is_hidden() {
    all(&[
        (
            r#"wlan0: CTRL-EVENT-SSID-TEMP-DISABLED id=0 ssid="Smith Family 5G" auth_failures=2"#,
            r#"wlan0: CTRL-EVENT-SSID-TEMP-DISABLED id=0 ssid="network" auth_failures=2"#,
        ),
        (
            "Trying to associate (SSID='Joe's flat' freq=5180 MHz)",
            "Trying to associate (SSID='network' freq=5180 MHz)",
        ),
        ("SSID: Smith Family 5G", "SSID: network"),
        (
            "join ssid=Smithnet freq=2412 failed",
            "join ssid=network freq=2412 failed",
        ),
        (
            "Config: added 'ssid' value 'Smith 5G'",
            "Config: added 'ssid' value 'network'",
        ),
        (
            "Activation: (wifi) connection 'Smith 5G' has security",
            "Activation: (wifi) connection 'network' has security",
        ),
        ("associate with SSID 'Smith 5G'", "associate with SSID 'network'"),
    ]);
}

#[test]
fn machine_ids_and_serial_numbers_are_hidden() {
    all(&[
        (
            "-- Boot 0123456789abcdef0123456789ABCDEF -- machine",
            "-- Boot id -- machine",
        ),
        (
            "/var/log/journal/00112233445566778899aabbccddeeff/x",
            "/var/log/journal/id/x",
        ),
        (
            "open /dev/disk/by-id/ata-Maker_SSD_1TB_S3Z9NB0K123456X-part2: no",
            "open /dev/disk/by-id/ata-hidden-part2: no",
        ),
        ("usb-Maker_Ultra_4C530001230101-0:0.", "usb-hidden."),
        ("nvme-Maker_970_1TB_S4EWNX0M123456_1 failed", "nvme-hidden failed"),
        (
            "nvme-eui.0025385b11b2c3d4 and wwn-0x5002538e40a1b2c3",
            "nvme-hidden and wwn-hidden",
        ),
        (
            r"dev-disk-by\x2did-usb\x2dMaker_Ultra_4C53\x2d0:0.device: timed out",
            r"dev-disk-by\x2did-usb\x2dhidden.device: timed out",
        ),
        ("usb 1-2: SerialNumber: 4C530001230101", "usb 1-2: SerialNumber: hidden"),
    ]);
}

#[test]
fn what_a_helper_needs_stays() {
    for text in [
        "commit 0123456789abcdef0123456789abcdef01234567",
        "linux 6.12.4-arch1-1, mesa 24.3.1",
        "usb-storage 1-1:1.0: USB Mass Storage device detected",
        "usb-modeswitch@1-2.service failed with result exit-code",
        "New USB device strings: Mfr=1, Product=2, SerialNumber=3",
        "BSSID not found, ssid not set",
    ] {
        assert_eq!(private(text), text);
    }
}

#[test]
fn a_report_hides_them_in_every_part_and_says_what_it_did_not() {
    let case = Case {
        title: "no Wi-Fi network 'Smith 5G'".into(),
        notes: vec![Note {
            at_us: 0,
            by: None,
            text: "boot 0123456789abcdef0123456789abcdef".into(),
        }],
        ..Case::default()
    };
    let text = report(&case, &mut Names::default(), &TimeZone::UTC);
    assert!(!text.contains("Smith") && !text.contains("012345"), "{text}");
    assert!(
        text.contains("Not replaced: web addresses, file names, names of devices."),
        "{text}"
    );
}
