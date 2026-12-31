#[cfg(test)]
pub(super) mod tests;

use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Cursor, Read};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{FileExt, OpenOptionsExt};
use std::path::Path;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::Duration;

use image::codecs::jpeg::JpegEncoder;
use image::codecs::png::PngEncoder;
use image::imageops::{self, FilterType};
use image::{DynamicImage, ImageDecoder, ImageError, ImageFormat, ImageReader, Limits, RgbImage};
use rustix::fs::{FileType, Mode, OFlags, fstat};
use rustix::io::Errno;

use super::words::Notice;
use crate::charts::format::bytes as size;
use crate::data::agent::message::{masked, masked_settings, plain, unseen};
use crate::data::agent::{Content, Part};

const PICTURES: usize = 4;
const TEXTS: usize = 8;
pub const MOST_FILES: usize = PICTURES + TEXTS;
const TEXT_BYTES: usize = 100 * 1024;
const TEXTS_BYTES: usize = 256 * 1024;

/// More than is kept, so that nothing is cut before it was masked. Text of two bytes a letter shrinks to half.
const READ_BYTES: usize = 2 * (TEXT_BYTES + 64 * 1024);
/// Longer than any single key or password in a line.
const EDGE_BYTES: usize = 4096;
const HEAD_BYTES: usize = 64;

const PICTURE_FILE_BYTES: u64 = 40 << 20;
const PIXELS: u64 = 40_000_000;
const SIDE: u32 = 30_000;
const DECODED_BYTES: u64 = 200 << 20;
const DRAWING_TAKES: Duration = Duration::from_secs(20);

/// Within what the known agents take without making it smaller once more.
const SENT_SIDE: u32 = 2000;
const SENT_PATCHES: u32 = 2500;
const PATCH: u32 = 32;
const SENT_BYTES: usize = 3_500_000;
const QUALITIES: [u8; 3] = [90, 75, 50];
const THUMBNAIL_SIDE: u32 = 320;

const NAME_START: usize = 60;
const NAME_END: usize = 30;

const GONE: &str = "It is not there any more.";
const NOT_ALLOWED: &str = "You may not read it.";
const NOT_READ: &str = "It could not be read.";
const FOLDER: &str = "It is a folder. Add the files in it that matter one by one.";
const NOT_PLAIN: &str = "It is a device or a connection and not an ordinary file.";
const EMPTY: &str = "There is nothing in it that could be sent.";
const NOT_KNOWN: &str = "It is neither plain text nor a PNG, JPEG or WebP picture.";
const BROKEN: &str = "The picture is damaged or not complete.";
const TOO_LARGE: &str = "The picture is too large. A smaller part of it is easier to look at too.";
const TOO_SLOW: &str = "It took too long to open the picture.";

/// Exactly what would be sent. Only made from a file that the user picked or from what they pasted.
#[derive(Clone, PartialEq, Eq)]
pub struct Attachment {
    part: Part,
    thumbnail: Option<Arc<[u8]>>,
}

impl fmt::Debug for Attachment {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.part.fmt(f)
    }
}

impl Attachment {
    /// Blocks: not for the screen's thread. The file is opened once, and what happens to it later does not matter.
    pub fn read(path: &Path) -> Result<Self, Notice> {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        open(path)
            .and_then(|file| {
                // A link can have any name, so the file is shown under its own.
                let real = fs::read_link(opened(&file)).map_err(|e| reason(&e))?;
                Self::from_file(&real.file_name().unwrap_or_default().to_string_lossy(), &file)
            })
            .map_err(|why| refused(&name, why))
    }

    /// Blocks: not for the screen's thread.
    pub fn pasted(name: &str, bytes: Vec<u8>) -> Result<Self, Notice> {
        let head = bytes[..bytes.len().min(HEAD_BYTES)].to_vec();
        let made = match kind(&head) {
            Some(_) if bytes.len() as u64 > PICTURE_FILE_BYTES => Err(TOO_LARGE),
            Some(format) => Self::picture(name, bytes, format),
            None => Self::text(name, &head, bytes.len() as u64, &|from, most| {
                let rest = bytes.get(from as usize..).unwrap_or_default();
                Ok(rest[..rest.len().min(most)].to_vec())
            }),
        };
        made.map_err(|why| refused(name, why))
    }

    pub(super) fn from_file(name: &str, file: &File) -> Result<Self, &'static str> {
        let length = file.metadata().map_err(|e| reason(&e))?.len();
        let read = |from: u64, most: usize| {
            let mut bytes = vec![0; most];
            let mut filled = 0;
            while filled < most {
                match file.read_at(&mut bytes[filled..], from + filled as u64)? {
                    0 => break,
                    n => filled += n,
                }
            }
            bytes.truncate(filled);
            Ok(bytes)
        };
        let head = read(0, HEAD_BYTES).map_err(|e| reason(&e))?;
        let Some(format) = kind(&head) else {
            return Self::text(name, &head, length, &read);
        };
        let mut bytes = vec![];
        let mut all = file.take(PICTURE_FILE_BYTES + 1);
        all.read_to_end(&mut bytes).map_err(|e| reason(&e))?;
        if bytes.len() as u64 > PICTURE_FILE_BYTES {
            return Err(TOO_LARGE);
        }
        Self::picture(name, bytes, format)
    }

    fn picture(name: &str, bytes: Vec<u8>, format: ImageFormat) -> Result<Self, &'static str> {
        let drawn = apart(move || draw(&bytes, format), DRAWING_TAKES)?;
        Ok(Self {
            part: Part {
                name: clean(name, "picture"),
                size: size(drawn.data.len() as f64),
                content: Content::Picture {
                    mime: drawn.mime,
                    data: drawn.data.into(),
                },
            },
            thumbnail: Some(drawn.thumbnail.into()),
        })
    }

    fn text(name: &str, head: &[u8], length: u64, read: Reads<'_>) -> Result<Self, &'static str> {
        let end = is_log(name);
        let kept = match keep(head, length, read, end)? {
            Some(kept) => kept,
            None => keep(head, length, read, false)?.ok_or(EMPTY)?,
        };
        let sent = size(kept.text.len() as f64);
        let size = match kept.cut {
            None => sent,
            Some(Cut::Front) => format!("Last {sent} of {}", size(length as f64)),
            Some(Cut::Back) if length == 0 => format!("First {sent}"),
            Some(Cut::Back) => format!("First {sent} of {}", size(length as f64)),
        };
        Ok(Self {
            part: Part {
                name: clean(name, "text"),
                size,
                content: Content::Text(kept.text.into()),
            },
            thumbnail: None,
        })
    }

    /// Without its folder and without what can't be seen.
    pub fn name(&self) -> &str {
        &self.part.name
    }

    /// Of what is sent: “184.0 KB”, or “Last 99.9 KB of 1.4 MB”.
    pub fn size(&self) -> &str {
        &self.part.size
    }

    pub fn is_picture(&self) -> bool {
        self.part.is_picture()
    }

    /// The text as it is sent, without the passwords that sysman could recognise.
    pub fn as_text(&self) -> Option<&str> {
        match &self.part.content {
            Content::Text(text) => Some(text),
            Content::Picture { .. } => None,
        }
    }

    /// The picture as it is sent, with its media type.
    pub fn as_picture(&self) -> Option<(&'static str, &Arc<[u8]>)> {
        match &self.part.content {
            Content::Picture { mime, data } => Some((mime, data)),
            Content::Text(_) => None,
        }
    }

    pub fn thumbnail(&self) -> Option<&Arc<[u8]>> {
        self.thumbnail.as_ref()
    }

    pub(super) fn bytes(&self) -> usize {
        let sent = match &self.part.content {
            Content::Picture { data, .. } => data.len(),
            Content::Text(text) => text.len(),
        };
        sent + self.thumbnail.as_ref().map_or(0, |small| small.len())
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Attachments(Vec<Attachment>);

impl Attachments {
    pub fn add(&mut self, new: Attachment) -> Result<(), Notice> {
        let (most, what) = if new.is_picture() {
            (PICTURES, "pictures")
        } else {
            (TEXTS, "text files")
        };
        if self.0.iter().filter(|a| a.is_picture() == new.is_picture()).count() >= most {
            let title = format!("{} was not added", new.name());
            return Err(Notice::new(title, format!("A message can have {most} {what}.")));
        }
        let texts = self.0.iter().chain([&new]).filter_map(Attachment::as_text);
        if texts.map(str::len).sum::<usize>() > TEXTS_BYTES {
            let title = format!("{} was not added", new.name());
            let most = size(TEXTS_BYTES as f64);
            return Err(Notice::new(
                title,
                format!("The text files of a message can have {most} together."),
            ));
        }
        self.0.push(new);
        Ok(())
    }

    pub fn remove(&mut self, at: usize) {
        if at < self.0.len() {
            self.0.remove(at);
        }
    }

    pub fn remove_pictures(&mut self) {
        self.0.retain(|a| !a.is_picture());
    }

    pub fn iter(&self) -> impl ExactSizeIterator<Item = &Attachment> {
        self.0.iter()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn has_pictures(&self) -> bool {
        self.0.iter().any(Attachment::is_picture)
    }

    pub(super) fn bytes(&self) -> usize {
        self.0.iter().map(Attachment::bytes).sum()
    }

    pub(super) fn parts(&self) -> Vec<Part> {
        self.0.iter().map(|a| a.part.clone()).collect()
    }
}

fn refused(name: &str, why: &str) -> Notice {
    Notice::new(format!("{} can't be added", clean(name, "This")), why)
}

fn reason(error: &io::Error) -> &'static str {
    match error.kind() {
        io::ErrorKind::NotFound => GONE,
        io::ErrorKind::PermissionDenied => NOT_ALLOWED,
        _ => NOT_READ,
    }
}

/// Looks before it opens: opening some devices already does something, and a pipe waits for the other side.
pub(super) fn open(path: &Path) -> Result<File, &'static str> {
    let failed = |e: Errno| reason(&e.into());
    let found = rustix::fs::open(path, OFlags::PATH | OFlags::CLOEXEC, Mode::empty()).map_err(failed)?;
    match FileType::from_raw_mode(fstat(&found).map_err(failed)?.st_mode) {
        FileType::RegularFile => {}
        FileType::Directory => return Err(FOLDER),
        _ => return Err(NOT_PLAIN),
    }
    OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK | libc::O_NOCTTY)
        .open(opened(&found))
        .map_err(|e| reason(&e))
}

fn opened(file: &impl AsRawFd) -> String {
    format!("/proc/self/fd/{}", file.as_raw_fd())
}

fn clean(name: &str, without: &str) -> String {
    let name = name.rsplit('/').next().unwrap_or_default();
    let name = masked(&plain(name).replace('\n', " "));
    let name: String = name
        .chars()
        .filter(|&c| !unseen(c))
        .map(|c| if c == '"' { '\'' } else { c })
        .collect();
    let name = name.trim();
    let length = name.chars().count();
    match name {
        "" | "." | ".." => without.to_owned(),
        _ if length > NAME_START + NAME_END => {
            let start: String = name.chars().take(NAME_START).collect();
            let end: String = name.chars().skip(length - NAME_END).collect();
            format!("{start}…{end}")
        }
        _ => name.to_owned(),
    }
}

fn kind(head: &[u8]) -> Option<ImageFormat> {
    image::guess_format(head)
        .ok()
        .filter(|format| matches!(format, ImageFormat::Png | ImageFormat::Jpeg | ImageFormat::WebP))
}

struct Drawn {
    mime: &'static str,
    data: Vec<u8>,
    thumbnail: Vec<u8>,
}

/// One at a time, so that many pictures at once don't take many times the memory. A decoder that panics ends only this.
fn apart<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, &'static str> + Send + 'static,
    within: Duration,
) -> Result<T, &'static str> {
    static ONE: Mutex<()> = Mutex::new(());
    let (tx, rx) = mpsc::channel();
    let start = thread::Builder::new().name("picture".into()).spawn(move || {
        let _one = ONE.lock().unwrap_or_else(PoisonError::into_inner);
        tx.send(work()).ok();
    });
    start.map_err(|_| NOT_READ)?;
    rx.recv_timeout(within).unwrap_or_else(|e| match e {
        RecvTimeoutError::Timeout => Err(TOO_SLOW),
        RecvTimeoutError::Disconnected => Err(BROKEN),
    })
}

fn draw(bytes: &[u8], format: ImageFormat) -> Result<Drawn, &'static str> {
    let failed = |e: ImageError| match e {
        ImageError::Limits(_) => TOO_LARGE,
        _ => BROKEN,
    };
    let mut limits = Limits::default();
    limits.max_image_width = Some(SIDE);
    limits.max_image_height = Some(SIDE);
    limits.max_alloc = Some(DECODED_BYTES);
    let mut reader = ImageReader::with_format(Cursor::new(bytes), format);
    reader.limits(limits);
    let mut decoder = reader.into_decoder().map_err(failed)?;
    let (width, height) = decoder.dimensions();
    if u64::from(width) * u64::from(height) > PIXELS || decoder.total_bytes() > DECODED_BYTES {
        return Err(TOO_LARGE);
    }
    if width == 0 || height == 0 {
        return Err(BROKEN);
    }
    let turned = decoder.orientation().map_err(failed)?;
    let mut picture = shrink(DynamicImage::from_decoder(decoder).map_err(failed)?);
    picture.apply_orientation(turned);
    let picture = picture.into_rgb8();

    let (width, height) = picture.dimensions();
    let (width, height) = scaled(width, height, THUMBNAIL_SIDE.min(width.max(height)));
    let thumbnail = png(&imageops::thumbnail(&picture, width, height))?;
    if format != ImageFormat::Jpeg {
        let data = png(&picture)?;
        if data.len() <= SENT_BYTES {
            return Ok(Drawn {
                mime: "image/png",
                data,
                thumbnail,
            });
        }
    }
    for quality in QUALITIES {
        let mut data = vec![];
        let encoder = JpegEncoder::new_with_quality(&mut data, quality);
        picture.write_with_encoder(encoder).map_err(|_| BROKEN)?;
        if data.len() <= SENT_BYTES {
            return Ok(Drawn {
                mime: "image/jpeg",
                data,
                thumbnail,
            });
        }
    }
    Err(TOO_LARGE)
}

fn png(picture: &RgbImage) -> Result<Vec<u8>, &'static str> {
    let mut data = vec![];
    picture
        .write_with_encoder(PngEncoder::new(&mut data))
        .map_err(|_| BROKEN)?;
    Ok(data)
}

fn shrink(picture: DynamicImage) -> DynamicImage {
    let picture = match picture {
        DynamicImage::ImageRgb8(_) | DynamicImage::ImageLuma8(_) => picture,
        other => {
            // Colours under full transparency are not seen in the preview, but an agent could get them.
            let mut picture = other.into_rgba8();
            for pixel in picture.pixels_mut() {
                let [colours @ .., alpha] = &mut pixel.0;
                let seen = u32::from(*alpha);
                for colour in colours {
                    *colour = ((u32::from(*colour) * seen + 255 * (255 - seen) + 127) / 255) as u8;
                }
                *alpha = 255;
            }
            picture.into()
        }
    };
    let (width, height) = fitting(picture.width(), picture.height());
    if (width, height) == (picture.width(), picture.height()) {
        return picture;
    }
    // The fine filter keeps the whole width in floating point.
    let picture = if picture.width() > 2 * width || picture.height() > 2 * height {
        picture.thumbnail_exact(2 * width, 2 * height)
    } else {
        picture
    };
    picture.resize_exact(width, height, FilterType::Lanczos3)
}

fn fitting(width: u32, height: u32) -> (u32, u32) {
    let mut side = width.max(height).min(SENT_SIDE);
    loop {
        let (w, h) = scaled(width, height, side);
        if w.div_ceil(PATCH) * h.div_ceil(PATCH) <= SENT_PATCHES {
            return (w, h);
        }
        side -= 1;
    }
}

fn scaled(width: u32, height: u32, side: u32) -> (u32, u32) {
    let long = u64::from(width.max(height));
    let part = |of: u32| ((u64::from(of) * u64::from(side) + long / 2) / long).max(1) as u32;
    (part(width), part(height))
}

type Reads<'a> = &'a dyn Fn(u64, usize) -> io::Result<Vec<u8>>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Cut {
    Front,
    Back,
}

struct Kept {
    text: String,
    cut: Option<Cut>,
}

/// Of a log the end tells what went wrong; of anything else the start tells what it is.
fn is_log(name: &str) -> bool {
    let name = name.rsplit('/').next().unwrap_or_default().to_lowercase();
    let mut parts = name.split(|c: char| !c.is_alphanumeric());
    let old_messages = |rest: &str| rest.chars().all(|c| !c.is_alphabetic());
    name.strip_prefix("messages").is_some_and(old_messages)
        || parts.any(|part| matches!(part, "log" | "logs" | "syslog" | "dmesg" | "journal" | "out" | "err"))
}

#[derive(Clone, Copy)]
enum Letters {
    Bytes,
    Pairs(fn([u8; 2]) -> u16),
}

/// `None` when nothing but a part of one line would be left. `length` is 0 for files that don't tell theirs.
fn keep(head: &[u8], length: u64, read: Reads<'_>, end: bool) -> Result<Option<Kept>, &'static str> {
    let (letters, mark) = match head {
        [0xef, 0xbb, 0xbf, ..] => (Letters::Bytes, 3),
        [0xff, 0xfe, ..] => (Letters::Pairs(u16::from_le_bytes), 2),
        [0xfe, 0xff, ..] => (Letters::Pairs(u16::from_be_bytes), 2),
        _ => (Letters::Bytes, 0),
    };
    let front = end && length > mark + READ_BYTES as u64;
    let from = match letters {
        _ if !front => mark,
        Letters::Bytes => length - READ_BYTES as u64,
        Letters::Pairs(_) => (length - READ_BYTES as u64) & !1,
    };
    let most = if length == 0 {
        READ_BYTES
    } else {
        (length - mark.min(length)).min(READ_BYTES as u64) as usize
    };
    let bytes = read(from, most).map_err(|e| reason(&e))?;
    let back = !front && bytes.len() == READ_BYTES && (length == 0 || from + (most as u64) < length);
    let text = plain(&decoded(&bytes, letters, front).ok_or(NOT_KNOWN)?);

    let mut whole = text.as_str();
    if front {
        whole = after_the_cut(whole);
    }
    let last = whole.rfind('\n').filter(|_| back);
    if let Some(last) = last {
        whole = &whole[..=last];
    }
    let mut text = masked_settings(whole);
    if back && last.is_none() {
        text.truncate(text.floor_char_boundary(text.len().saturating_sub(EDGE_BYTES)));
    }
    if text.trim().is_empty() {
        return Ok(None);
    }
    let mut cut = front.then_some(Cut::Front).or(back.then_some(Cut::Back));
    if text.len() > TEXT_BYTES {
        if end {
            let from = text.ceil_char_boundary(text.len() - TEXT_BYTES);
            let whole_line = text.as_bytes()[from - 1] == b'\n';
            let from = if whole_line {
                from
            } else {
                match text[from..].find('\n') {
                    Some(line) if from + line + 1 < text.len() => from + line + 1,
                    _ => return Ok(None),
                }
            };
            text.drain(..from);
            cut = Some(Cut::Front);
        } else {
            let most = text.floor_char_boundary(TEXT_BYTES - '…'.len_utf8());
            match text[..most].rfind('\n') {
                Some(line) => text.truncate(line + 1),
                None => {
                    text.truncate(most);
                    text.push('…');
                }
            }
            cut = Some(Cut::Back);
        }
    }
    Ok(Some(Kept { text, cut }))
}

fn decoded(bytes: &[u8], letters: Letters, front: bool) -> Option<String> {
    let text = match letters {
        Letters::Bytes => {
            let half = bytes.iter().take(3).take_while(|&&b| front && b & 0xc0 == 0x80).count();
            let bytes = &bytes[half..];
            let whole = match std::str::from_utf8(bytes) {
                Ok(_) => bytes.len(),
                // Only the last letter is not complete.
                Err(e) if e.error_len().is_none() => e.valid_up_to(),
                Err(_) => return None,
            };
            std::str::from_utf8(&bytes[..whole]).ok()?.to_owned()
        }
        Letters::Pairs(pair) => {
            let pairs = bytes.as_chunks().0.iter().map(|&b| pair(b));
            let letters: Vec<_> = char::decode_utf16(pairs).collect();
            let half = |at: usize| front && at == 0 || at + 1 == letters.len();
            letters
                .iter()
                .enumerate()
                .filter(|(at, letter)| letter.is_ok() || !half(*at))
                .map(|(_, letter)| letter.as_ref().ok().copied())
                .collect::<Option<String>>()?
        }
    };
    (!text.contains('\0')).then_some(text)
}

/// Half a line or half a key would not be recognised as one.
fn after_the_cut(text: &str) -> &str {
    let whole = text.split_once('\n').map_or("", |(_, rest)| rest);
    let key_end = whole
        .find("-----END ")
        .filter(|&end| whole.find("-----BEGIN ").is_none_or(|begin| begin > end));
    let from = key_end.map_or(0, |end| {
        whole[end..].find('\n').map_or(whole.len(), |line| end + line + 1)
    });
    &whole[from..]
}
