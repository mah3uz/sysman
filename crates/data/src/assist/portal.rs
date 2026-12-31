use std::collections::HashMap;
use std::ffi::OsString;
use std::os::unix::ffi::OsStringExt;
use std::os::unix::fs::MetadataExt;
use std::path::PathBuf;
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use zbus::blocking::{Connection, MessageIterator};
use zbus::message::Type;
use zbus::zvariant::{OwnedObjectPath, OwnedValue, Value};

use super::attach::{self, Attachment};
use super::words::Notice;
use crate::why::{bus_within, take};

const PORTAL: &str = "org.freedesktop.portal.Desktop";
const PATH: &str = "/org/freedesktop/portal/desktop";
const SCREENSHOT: &str = "org.freedesktop.portal.Screenshot";
const REQUEST: &str = "org.freedesktop.portal.Request";
const ANSWER_TAKES: Duration = Duration::from_secs(25);
const CHOICE_TAKES: Duration = Duration::from_secs(600);

/// The desktop's own window for screenshots, in which the user chooses what is on it.
pub trait Portal {
    /// Blocks. Without one there is nothing to offer.
    fn is_there(&self) -> bool;

    /// Blocks until the user has chosen. The address of the file, or `None` when nothing was taken.
    fn screenshot(&self) -> Result<Option<String>, String>;
}

pub struct Shot {
    pub attachment: Attachment,
    /// The desktop saved it here, and here it stays.
    pub left_at: PathBuf,
}

/// Blocks: not for the screen's thread. `None` when the user took none, which needs no words.
pub fn take_screenshot(portal: &dyn Portal) -> Result<Option<Shot>, Notice> {
    let failed = |why: &str| Notice::new("No screenshot was taken", why);
    let address = portal.screenshot().map_err(|why| Notice {
        details: Some(why),
        ..failed("The desktop did not answer.")
    })?;
    let Some(address) = address else {
        return Ok(None);
    };
    let left_at = local(&address).ok_or_else(|| failed("The desktop did not say where it is."))?;
    let file = attach::open(&left_at).map_err(failed)?;
    // Some desktops use one name in /tmp, where another user can put something in its place.
    let own = file
        .metadata()
        .is_ok_and(|m| m.uid() == rustix::process::getuid().as_raw());
    if !own {
        return Err(failed("The file with it belongs to somebody else."));
    }
    let name = left_at.file_name().unwrap_or_default().to_string_lossy();
    let attachment = Attachment::from_file(&name, &file).map_err(failed)?;
    if !attachment.is_picture() {
        return Err(failed("The file with it is not a picture."));
    }
    Ok(Some(Shot { attachment, left_at }))
}

/// Where a `file://` address leads on this computer.
pub fn local(address: &str) -> Option<PathBuf> {
    let path = address.strip_prefix("file://").filter(|path| path.starts_with('/'))?;
    let mut bytes = path.bytes();
    let mut out = vec![];
    while let Some(b) = bytes.next() {
        out.push(if b == b'%' {
            let mut digit = || char::from(bytes.next()?).to_digit(16);
            (digit()? * 16 + digit()?) as u8
        } else {
            b
        });
    }
    Some(OsString::from_vec(out).into())
}

pub struct DesktopPortal;

impl Portal for DesktopPortal {
    fn is_there(&self) -> bool {
        // unlike a reading, this may start it
        let properties = Some("org.freedesktop.DBus.Properties");
        bus_within(false, ANSWER_TAKES).is_ok_and(|bus| {
            bus.call_method(Some(PORTAL), PATH, properties, "GetAll", &(SCREENSHOT,))
                .is_ok()
        })
    }

    fn screenshot(&self) -> Result<Option<String>, String> {
        ask(&bus_within(false, ANSWER_TAKES)?, CHOICE_TAKES)
    }
}

fn ask(bus: &Connection, within: Duration) -> Result<Option<String>, String> {
    let failed = |e: zbus::Error| e.to_string();
    let rule = zbus::MatchRule::builder()
        .msg_type(Type::Signal)
        .interface(REQUEST)
        .and_then(|rule| rule.member("Response"))
        .map_err(failed)?
        .build();
    // Before asking, since the answer can come before the reply.
    let answers = MessageIterator::for_match_rule(rule, bus, None).map_err(failed)?;
    let options = HashMap::from([("interactive", Value::from(true))]);
    let reply = bus
        .call_method(Some(PORTAL), PATH, Some(SCREENSHOT), "Screenshot", &("", options))
        .map_err(failed)?;
    let request: OwnedObjectPath = reply.body().deserialize().map_err(failed)?;
    let (tx, rx) = mpsc::channel();
    let answer = thread::Builder::new().name("screenshot".into()).spawn(move || {
        let portal = reply.header().sender().map(ToString::to_string);
        for answer in answers.flatten() {
            let header = answer.header();
            let theirs = header.sender().map(ToString::to_string) == portal;
            if theirs && header.path().is_some_and(|path| path.as_str() == request.as_str()) {
                tx.send(answer.body().deserialize::<(u32, HashMap<String, OwnedValue>)>())
                    .ok();
                return;
            }
        }
    });
    answer.map_err(|e| e.to_string())?;
    let answer = rx.recv_timeout(within);
    // Takes back what is still open, and ends the thread.
    bus.clone().close().ok();
    match answer {
        // Some desktops say 2, an error, when the user only closed the window.
        Ok(Ok((0, mut results))) => Ok(take(&mut results, "uri")),
        Ok(Ok(_)) | Err(_) => Ok(None),
        Ok(Err(e)) => Err(e.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::net::UnixStream;

    use super::*;
    use crate::assist::attach::tests::picture;

    struct Fake(Result<Option<String>, String>);

    impl Portal for Fake {
        fn is_there(&self) -> bool {
            true
        }

        fn screenshot(&self) -> Result<Option<String>, String> {
            self.0.clone()
        }
    }

    #[test]
    fn a_screenshot_is_attached_and_stays_where_the_desktop_put_it() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("Screenshot 1.png");
        std::fs::write(&file, picture()).unwrap();
        let address = format!("file://{}/Screenshot%201.png", folder.path().display());
        let shot = take_screenshot(&Fake(Ok(Some(address)))).unwrap().unwrap();
        assert!(shot.attachment.is_picture());
        assert_eq!(shot.attachment.name(), "Screenshot 1.png");
        assert_eq!(shot.left_at, file);
        assert!(file.exists());
    }

    #[test]
    fn no_screenshot_is_no_error_and_anything_but_an_own_picture_is_refused() {
        assert!(take_screenshot(&Fake(Ok(None))).unwrap().is_none());
        let folder = tempfile::tempdir().unwrap();
        std::fs::write(folder.path().join("words"), "words").unwrap();
        let words = format!("file://{}/words", folder.path().display());
        for address in [
            &words,
            "https://example.org/a.png",
            "file://host/a.png",
            "file:///etc/passwd",
            "file:///%4",
        ] {
            assert!(take_screenshot(&Fake(Ok(Some(address.into())))).is_err(), "{address}");
        }
        assert!(take_screenshot(&Fake(Err("no answer".into()))).is_err());
        if !rustix::process::getuid().is_root() {
            let theirs = take_screenshot(&Fake(Ok(Some("file:///etc/passwd".into()))))
                .err()
                .unwrap();
            assert!(theirs.text.contains("somebody else"));
        }
    }

    fn asked(code: u32, results: HashMap<&'static str, Value<'static>>) -> Result<Option<String>, String> {
        let (ours, theirs) = UnixStream::pair().unwrap();
        let (listens, listening) = mpsc::channel();
        let desktop = thread::spawn(move || {
            let guid = zbus::Guid::generate();
            let builder = zbus::blocking::connection::Builder::async_io_unix_stream(theirs);
            let bus = builder.server(guid).unwrap().p2p().build().unwrap();
            let calls = MessageIterator::from(&bus);
            listens.send(()).unwrap();
            let call = calls.flatten().find(|m| m.message_type() == Type::MethodCall).unwrap();
            let (_, options): (String, HashMap<String, OwnedValue>) = call.body().deserialize().unwrap();
            assert_eq!(
                options["interactive"],
                OwnedValue::from(true),
                "the user chooses what is on it"
            );
            let answer = |path: &str, code: u32, results: &HashMap<&str, Value>| {
                bus.emit_signal(None::<&str>, path, REQUEST, "Response", &(code, results))
                    .unwrap();
            };
            let other = HashMap::from([("uri", Value::from("file:///other"))]);
            answer("/another/request", 0, &other);
            answer("/this/request", code, &results);
            let path = OwnedObjectPath::try_from("/this/request").unwrap();
            bus.reply(&call.header(), &path).unwrap();
            bus
        });
        let bus = zbus::blocking::connection::Builder::async_io_unix_stream(ours)
            .p2p()
            .build()
            .unwrap();
        listening.recv().unwrap();
        let answer = ask(&bus, Duration::from_secs(20));
        drop(desktop.join().unwrap());
        answer
    }

    #[test]
    fn only_the_answer_to_this_request_counts_and_a_closed_window_is_no_error() {
        let uri = HashMap::from([("uri", Value::from("file:///shot.png"))]);
        assert_eq!(asked(0, uri.clone()), Ok(Some("file:///shot.png".into())));
        assert_eq!(asked(1, uri.clone()), Ok(None));
        assert_eq!(asked(2, HashMap::new()), Ok(None));
    }
}
