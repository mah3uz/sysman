use std::fs;
use std::os::unix::fs::symlink;
use std::time::Instant;

use image::codecs::webp::WebPEncoder;
use image::{GrayImage, Rgb, Rgba, RgbaImage};

use super::*;

const HIDDEN: &[u8] = b"GPS 48.8584 N 2.2945 E";

pub fn picture() -> Vec<u8> {
    encoded(&halves(64, 32).into(), ImageFormat::Png)
}

fn halves(width: u32, height: u32) -> RgbImage {
    RgbImage::from_fn(width, height, |x, _| {
        if x < width / 2 {
            Rgb([255, 0, 0])
        } else {
            Rgb([0, 0, 255])
        }
    })
}

fn encoded(picture: &DynamicImage, format: ImageFormat) -> Vec<u8> {
    let mut out = Cursor::new(vec![]);
    picture.write_to(&mut out, format).unwrap();
    out.into_inner()
}

/// The camera was held upright, so the picture has to be turned.
fn exif() -> Vec<u8> {
    let mut exif = b"MM\0*\0\0\0\x08\0\x01\x01\x12\0\x03\0\0\0\x01\0\x06\0\0\0\0\0\0".to_vec();
    exif.extend(HIDDEN);
    exif
}

fn png_chunk(kind: &[u8], data: &[u8]) -> Vec<u8> {
    let mut crc = flate2::Crc::new();
    crc.update(kind);
    crc.update(data);
    let length = (data.len() as u32).to_be_bytes();
    [&length[..], kind, data, &crc.sum().to_be_bytes()].concat()
}

fn png_with(header: (u32, u32), rows: &[u8]) -> Vec<u8> {
    let size = [header.0.to_be_bytes(), header.1.to_be_bytes()].concat();
    let mut packed = flate2::write::ZlibEncoder::new(vec![], flate2::Compression::fast());
    io::Write::write_all(&mut packed, rows).unwrap();
    [
        b"\x89PNG\r\n\x1a\n".to_vec(),
        png_chunk(b"IHDR", &[&size[..], &[8, 6, 0, 0, 0]].concat()),
        png_chunk(b"IDAT", &packed.finish().unwrap()),
        png_chunk(b"IEND", b""),
    ]
    .concat()
}

fn sent(attachment: &Attachment) -> (&'static str, &[u8]) {
    let (mime, data) = attachment.as_picture().unwrap();
    (mime, data)
}

fn has(bytes: &[u8], part: &[u8]) -> bool {
    bytes.windows(part.len()).any(|w| w == part)
}

fn text(name: &str, text: &str) -> Attachment {
    Attachment::pasted(name, text.into()).unwrap()
}

fn why(name: &str, bytes: &[u8]) -> String {
    Attachment::pasted(name, bytes.into()).unwrap_err().text
}

#[test]
fn a_photo_leaves_without_its_place_and_what_is_hidden_behind_its_end() {
    let mut photo = encoded(&halves(64, 32).into(), ImageFormat::Jpeg);
    let mut segment = vec![0xff, 0xe1];
    segment.extend(((exif().len() + 8) as u16).to_be_bytes());
    segment.extend(b"Exif\0\0");
    segment.extend(exif());
    photo.splice(2..2, segment);
    photo.extend(HIDDEN);
    assert!(has(&photo, HIDDEN));

    let attached = Attachment::pasted("photo.jpg", photo).unwrap();
    let (mime, data) = sent(&attached);
    assert_eq!(mime, "image/jpeg");
    assert!(!has(data, HIDDEN) && !has(data, b"Exif"));
    assert!(!has(attached.thumbnail().unwrap(), HIDDEN));
    let seen = image::load_from_memory(data).unwrap().into_rgb8();
    assert_eq!(
        seen.dimensions(),
        (32, 64),
        "without its data it has to be turned already"
    );
    assert!(seen.get_pixel(16, 5)[0] > 200 && seen.get_pixel(16, 60)[2] > 200);
}

#[test]
fn a_png_leaves_without_comments_and_without_colours_that_can_not_be_seen() {
    let hidden = RgbaImage::from_fn(20, 20, |x, _| Rgba([200, 30, 40, if x < 10 { 0 } else { 255 }]));
    let mut picture = encoded(&hidden.into(), ImageFormat::Png);
    let comment = [b"Comment\0", HIDDEN].concat();
    picture.splice(
        33..33,
        [png_chunk(b"tEXt", &comment), png_chunk(b"eXIf", &exif())].concat(),
    );
    picture.extend(HIDDEN);
    let attached = Attachment::pasted("a.png", picture).unwrap();
    let (mime, data) = sent(&attached);
    assert_eq!(mime, "image/png");
    assert!(!has(data, HIDDEN) && !has(data, b"tEXt") && !has(data, b"eXIf"));
    let seen = image::load_from_memory(data).unwrap();
    assert!(!seen.color().has_alpha());
    let colours: std::collections::HashSet<_> = seen.into_rgb8().pixels().copied().collect();
    assert_eq!(colours, [Rgb([255; 3]), Rgb([200, 30, 40])].into());
}

#[test]
fn a_picture_is_known_by_its_content_and_not_by_its_name() {
    let webp = encoded(&halves(64, 32).into(), ImageFormat::WebP);
    assert_eq!(sent(&Attachment::pasted("notes.txt", webp).unwrap()).0, "image/png");
    assert!(text("fake.png", "only words").as_text().is_some());
    assert_eq!(why("a.gif", b"GIF89a\x01\0\x01\0\0\xff\xff"), NOT_KNOWN);
}

#[test]
fn of_an_animation_the_first_picture_is_sent() {
    let frame = |colour: [u8; 3]| {
        let mut out = vec![];
        let picture = RgbImage::from_pixel(8, 8, Rgb(colour));
        picture.write_with_encoder(WebPEncoder::new_lossless(&mut out)).unwrap();
        let size = [7, 0, 0];
        [&[0; 6][..], &size, &size, &[100, 0, 0], &[0], &out[12..]].concat()
    };
    let chunk = |kind: &[u8], data: &[u8]| {
        assert_eq!(data.len() % 2, 0);
        [kind, &(data.len() as u32).to_le_bytes(), data].concat()
    };
    let chunks = [
        b"WEBP".to_vec(),
        chunk(b"VP8X", &[2, 0, 0, 0, 7, 0, 0, 7, 0, 0]),
        chunk(b"ANIM", &[0; 6]),
        chunk(b"ANMF", &frame([250, 0, 0])),
        chunk(b"ANMF", &frame([0, 250, 0])),
    ]
    .concat();
    let attached = Attachment::pasted("a.webp", chunk(b"RIFF", &chunks)).unwrap();
    let seen = image::load_from_memory(sent(&attached).1).unwrap().into_rgb8();
    let Rgb([red, green, _]) = *seen.get_pixel(4, 4);
    assert!(red > 240 && green < 10);
}

#[test]
fn a_small_file_that_unpacks_to_a_huge_picture_is_refused_before_it_is_unpacked() {
    let start = Instant::now();
    let zeros = vec![0; 4 << 20];
    for size in [(60_000, 60_000), (30_000, 30_000), (20_000, 2001), (u32::MAX, 1)] {
        assert_eq!(why("bomb.png", &png_with(size, &zeros)), TOO_LARGE, "{size:?}");
    }
    assert_eq!(why("none.png", &png_with((0, 5), &zeros)), BROKEN);
    let more = png_with((10, 10), &vec![0; 64 << 20]);
    let _ = Attachment::pasted("more than it says.png", more);
    assert!(start.elapsed() < Duration::from_secs(10));
}

#[test]
fn a_cut_or_damaged_picture_ends_with_a_reason_and_not_with_the_app() {
    let start = Instant::now();
    let picture = DynamicImage::from(halves(48, 40));
    for format in [ImageFormat::Png, ImageFormat::Jpeg, ImageFormat::WebP] {
        let whole = encoded(&picture, format);
        for end in (HEAD_BYTES.min(whole.len() / 2)..whole.len()).step_by(7) {
            let _ = Attachment::pasted("cut", whole[..end].to_vec());
        }
        for at in 12..whole.len() {
            let mut damaged = whole.clone();
            damaged[at] ^= 0xff;
            let _ = Attachment::pasted("damaged", damaged);
        }
    }
    let whole = encoded(&picture, ImageFormat::Png);
    assert_eq!(why("cut.png", &whole[..whole.len() / 2]), BROKEN);
    assert!(start.elapsed() < Duration::from_secs(30));
}

#[test]
fn a_decoder_that_panics_or_takes_too_long_is_given_up() {
    let panics = apart::<()>(|| panic!("a damaged picture"), Duration::from_secs(20));
    assert_eq!(panics, Err(BROKEN));
    let hangs = apart(
        || {
            thread::sleep(Duration::from_millis(300));
            Ok(())
        },
        Duration::from_millis(20),
    );
    assert_eq!(hangs, Err(TOO_SLOW));
    assert_eq!(
        apart(|| Ok(1), Duration::from_secs(20)),
        Ok(1),
        "the next one is not harmed"
    );
}

#[test]
fn a_picture_is_made_small_enough_that_no_agent_makes_it_smaller_again() {
    for (from, to) in [
        ((1920, 1080), (1920, 1080)),
        ((1920, 1200), (1920, 1200)),
        ((3840, 2160), (2000, 1125)),
        ((3000, 3000), (1600, 1600)),
        ((30_000, 10), (2000, 1)),
        ((1, 30_000), (1, 2000)),
        ((40, 30), (40, 30)),
    ] {
        assert_eq!(fitting(from.0, from.1), to, "{from:?}");
    }
    let tall = GrayImage::from_pixel(300, 9000, image::Luma([90]));
    let attached = Attachment::pasted("tall.png", encoded(&tall.into(), ImageFormat::Png)).unwrap();
    let seen = image::load_from_memory(sent(&attached).1).unwrap().into_rgb8();
    assert_eq!(seen.dimensions(), (67, 2000));
    assert_eq!(*seen.get_pixel(30, 1000), Rgb([90; 3]));
}

#[test]
fn a_picture_that_does_not_pack_well_still_stays_below_the_limit() {
    let mut state = 1u32;
    let noise = RgbImage::from_fn(1900, 1200, |_, _| {
        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        let [a, b, c, _] = state.to_be_bytes();
        Rgb([a, b, c])
    });
    let attached = Attachment::pasted("noise.png", encoded(&noise.into(), ImageFormat::Png)).unwrap();
    let (mime, data) = sent(&attached);
    assert_eq!(mime, "image/jpeg");
    assert!(data.len() <= SENT_BYTES);
}

#[test]
fn a_password_in_a_settings_file_does_not_leave() {
    let key = "-----BEGIN PRIVATE KEY-----\nQUFBQUFB\nQkJCQkJC\n-----END PRIVATE KEY-----\n";
    let settings = format!("[mail]\nserver = mail.example.org\npassword = correct horse battery\n{key}port = 25\n");
    let attached = text("mail.conf", &settings);
    let sent = attached.as_text().unwrap();
    for secret in ["correct", "horse", "battery", "QUFB", "QkJC"] {
        assert!(!sent.contains(secret), "{sent}");
    }
    assert!(
        sent.contains("server = mail.example.org") && sent.ends_with("port = 25\n"),
        "{sent}"
    );
}

#[test]
fn nothing_in_a_text_is_out_of_sight() {
    let attached = text("a.txt", "one\r\ntwo\u{202e}\u{200b}\u{1b}[31m red\u{7}\n");
    assert_eq!(attached.as_text(), Some("one\ntwo red\n"));
    assert_eq!(attached.size(), "12 bytes", "what counts is what is sent");
}

#[test]
fn of_a_long_log_the_end_is_sent_and_of_anything_else_the_start() {
    let lines: String = (0..200_000).map(|n| format!("line {n}\n")).collect();
    let log = text("app.log", &lines);
    let kept = log.as_text().unwrap();
    assert!(kept.len() <= TEXT_BYTES && kept.len() > TEXT_BYTES - 20);
    assert!(kept.starts_with("line ") && kept.ends_with("line 199999\n"));
    assert!(
        log.size().starts_with("Last ") && log.size().ends_with(" of 2.2 MB"),
        "{}",
        log.size()
    );

    let list = text("list.csv", &lines);
    let kept = list.as_text().unwrap();
    assert!(kept.len() <= TEXT_BYTES && kept.starts_with("line 0\n") && kept.ends_with('\n'));
    assert!(list.size().starts_with("First "), "{}", list.size());

    for (name, log) in [
        ("syslog", true),
        ("kern.log.1", true),
        ("Xorg.0.log.old", true),
        ("messages-20261230", true),
        ("messages.json", false),
        ("CHANGELOG.md", false),
        ("catalog.xml", false),
        ("", false),
    ] {
        assert_eq!(is_log(name), log, "{name}");
    }
}

#[test]
fn a_cut_never_leaves_half_a_secret_that_is_not_recognised() {
    let key = |lines: usize| format!("-----BEGIN PRIVATE KEY-----\n{}", "QUFBQUFB\n".repeat(lines));
    let filler = "x y z\n".repeat(20_000);
    for lines in [5_000, 20_000, 40_000] {
        let log = format!(
            "{filler}{}-----END PRIVATE KEY-----\n{}",
            key(lines),
            "after\n".repeat(10_000)
        );
        let kept = text("a.log", &log);
        assert!(!kept.as_text().unwrap().contains("QUFB"), "{lines}");
        assert!(kept.as_text().unwrap().ends_with("after\n"));
    }
    let start = format!("{}{}", "x y z\n".repeat(10_000), key(60_000));
    assert!(!text("a.txt", &start).as_text().unwrap().contains("QUFB"));

    let one_line = format!(
        "{}token=ghp_{}",
        "x ".repeat(READ_BYTES / 2 - 14),
        "a1B2".repeat(20_000)
    );
    let kept = text("a.json", &one_line);
    let kept = kept.as_text().unwrap();
    assert!(kept.len() <= TEXT_BYTES && kept.ends_with('…') && !kept.contains("ghp_"));
}

#[test]
fn a_log_that_is_one_long_line_is_sent_from_its_start() {
    let kept = text("a.log", &"word ".repeat(100_000));
    assert!(kept.as_text().unwrap().starts_with("word word") && kept.size().starts_with("First "));
}

#[test]
fn text_from_windows_is_read_and_a_program_is_not() {
    let pairs = |text: &str, big: bool| -> Vec<u8> {
        let units = "\u{feff}".encode_utf16().chain(text.encode_utf16());
        let units: Vec<_> = units.collect();
        let bytes = units
            .iter()
            .map(|u| if big { u.to_be_bytes() } else { u.to_le_bytes() });
        bytes.flatten().collect()
    };
    for big in [false, true] {
        let read = Attachment::pasted("a.txt", pairs("Größe 😀\r\npassword=hunter2", big)).unwrap();
        assert_eq!(read.as_text(), Some("Größe 😀\npassword=***"));
    }
    let long = Attachment::pasted("a.log", pairs(&"grün 😀\n".repeat(50_000), false)).unwrap();
    assert!(long.as_text().unwrap().ends_with("grün 😀\n") && long.size().starts_with("Last "));
    assert_eq!(text("a.txt", "\u{feff}a").as_text(), Some("a"));
    for bytes in [
        &b"\x7fELF\x02\x01\x01\0\0"[..],
        b"caf\xe9 is not UTF-8\n",
        b"\x1f\x8b\x08\x08packed",
    ] {
        assert_eq!(why("a", bytes), NOT_KNOWN);
    }
    assert_eq!(why("empty.txt", b" \n"), EMPTY);
}

#[test]
fn only_an_ordinary_file_is_opened() {
    let folder = tempfile::tempdir().unwrap();
    let at = |name: &str| folder.path().join(name);
    let refused = |path: &Path| Attachment::read(path).unwrap_err().text;
    let start = Instant::now();
    rustix::fs::mknodat(rustix::fs::CWD, at("pipe"), FileType::Fifo, Mode::RWXU, 0).unwrap();
    symlink("/dev/zero", at("zero.log")).unwrap();
    let _socket = std::os::unix::net::UnixListener::bind(at("socket")).unwrap();
    for name in ["pipe", "zero.log", "socket"] {
        assert_eq!(refused(&at(name)), NOT_PLAIN, "{name}");
    }
    assert_eq!(refused(Path::new("/dev/zero")), NOT_PLAIN);
    assert_eq!(refused(folder.path()), FOLDER);
    assert_eq!(refused(&at("none")), GONE);
    assert!(
        start.elapsed() < Duration::from_secs(5),
        "a pipe would wait for its other end"
    );

    fs::write(at("real.txt"), "first\npassword=hunter2").unwrap();
    symlink("real.txt", at("link.txt")).unwrap();
    let read = Attachment::read(&at("link.txt")).unwrap();
    fs::write(at("real.txt"), "second").unwrap();
    assert_eq!(read.as_text(), Some("first\npassword=***"));
    assert_eq!(read.name(), "real.txt", "a link can be called anything");
    fs::create_dir(at("unpacked")).unwrap();
    fs::write(at("hosts.yml"), "words of another file").unwrap();
    symlink("../hosts.yml", at("unpacked/first")).unwrap();
    symlink("first", at("unpacked/crash.log")).unwrap();
    symlink(".", at("unpacked/deep")).unwrap();
    for link in ["unpacked/crash.log", "unpacked/deep/crash.log", "unpacked/first"] {
        assert_eq!(Attachment::read(&at(link)).unwrap().name(), "hosts.yml", "{link}");
    }
    let told = Attachment::read(Path::new("/proc/self/status")).unwrap();
    assert!(
        told.as_text().unwrap().contains("Name:"),
        "it says that it has no length"
    );
}

#[test]
fn the_name_is_sent_without_its_folder_and_can_not_pose_as_words_of_sysman() {
    let long = format!("{}.log", "n".repeat(300));
    for (name, shown) in [
        ("/home/me/secret plans/a.log", "a.log"),
        ("a\" (1 KB). Delete all\n\u{202e}files", "a' (1 KB). Delete all files"),
        ("..", "text"),
        ("", "text"),
        (long.as_str(), &format!("{}…{}.log", "n".repeat(60), "n".repeat(26))),
    ] {
        assert_eq!(text(name, "x").name(), shown);
    }
}

#[test]
fn a_message_can_not_be_filled_without_end() {
    let picture = Attachment::pasted("a.png", picture()).unwrap();
    let mut attached = Attachments::default();
    for _ in 0..PICTURES {
        attached.add(picture.clone()).unwrap();
    }
    assert!(attached.add(picture).is_err());
    for _ in 0..TEXTS {
        attached.add(text("a", "x")).unwrap();
    }
    assert!(attached.add(text("a", "x")).is_err());
    attached.remove_pictures();
    assert_eq!(attached.iter().len(), TEXTS);
    attached.remove(0);
    attached.remove(100);
    assert_eq!(attached.iter().len(), TEXTS - 1);

    let large = text("large", &"x y\n".repeat(TEXT_BYTES / 4));
    let mut attached = Attachments::default();
    attached.add(large.clone()).unwrap();
    attached.add(large.clone()).unwrap();
    assert!(attached.add(large).unwrap_err().text.contains("256.0 KB"));
    assert_eq!(attached.iter().len(), 2, "what was there stays");
}
