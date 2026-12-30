use std::fmt::Write;
use std::path::Path;
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::Duration;

use zbus::blocking::{Connection, MessageIterator};
use zbus::message::{Message, Type};
use zbus::zvariant::OwnedObjectPath;

use super::{Connect, Listed, Manager, ReadError, Signal, get, kind, which};
use crate::data::why::{Props, binds_to, bus_within, get_all, holds_session};
use crate::screens::processes::sentence_case;

/// Longer than a single property read needs: listing unit files reads the disk.
const TIMEOUT: Duration = Duration::from_secs(5);
const SYSTEMD: &str = "org.freedesktop.systemd1";
const PATH: &str = "/org/freedesktop/systemd1";
const UNIT_PATHS: &str = "/org/freedesktop/systemd1/unit";
const MANAGER: &str = "org.freedesktop.systemd1.Manager";
const UNIT: &str = "org.freedesktop.systemd1.Unit";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";
const QUEUE: usize = 1024;

pub(super) fn connect(user: bool) -> Connect {
    Box::new(move || {
        if !Path::new("/run/systemd/system").is_dir() {
            return Err("This system is not run by systemd.".into());
        }
        // the method time limit does not cover the handshake with a bus that never answers
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || tx.send(bus_within(!user, TIMEOUT)));
        let conn = rx
            .recv_timeout(TIMEOUT)
            .map_err(|_| format!("The {} bus did not answer.", which(!user)))?
            .map_err(|e| format!("{}.", sentence_case(&e)))?;
        Ok(Box::new(Bus { conn, user }) as Box<dyn Manager>)
    })
}

pub(super) fn finished_starting(user: bool) -> Result<Option<u64>, String> {
    let props = get_all(&bus_within(!user, TIMEOUT)?, SYSTEMD, PATH, MANAGER)?;
    Ok(get::<u64>(&props, "FinishTimestamp").filter(|t| *t != 0))
}

struct Bus {
    conn: Connection,
    user: bool,
}

impl Drop for Bus {
    fn drop(&mut self) {
        // ends the signal threads, which hold the connection too
        let _ = self.conn.clone().close();
    }
}

impl Bus {
    fn manager<B>(&self, method: &str, body: &B) -> Result<Message, String>
    where
        B: serde::Serialize + zbus::zvariant::DynamicType,
    {
        self.conn
            .call_method(Some(SYSTEMD), PATH, Some(MANAGER), method, body)
            .map_err(|e| self.reason(&e.to_string()))
    }

    fn reason(&self, error: &str) -> String {
        if error.contains("ServiceUnknown") || error.contains("NameHasNoOwner") {
            format!("There is no {} service manager on the bus.", which(self.user))
        } else {
            format!("The {} manager did not answer ({error}).", which(self.user))
        }
    }

    fn get_all(&self, path: &str, iface: &str) -> Result<Props, ReadError> {
        get_all(&self.conn, SYSTEMD, path, iface).map_err(|e| {
            if e.contains("UnknownObject") || e.contains("NoSuchUnit") {
                ReadError::Gone
            } else {
                ReadError::Failed(self.reason(&e))
            }
        })
    }
}

impl Manager for Bus {
    fn watch(&self, sink: Box<dyn Fn(Signal) -> bool + Send + Sync>) -> Result<(), String> {
        let failed = |e: zbus::Error| self.reason(&e.to_string());
        let rule = || zbus::MatchRule::builder().msg_type(Type::Signal).sender(SYSTEMD);
        let manager = rule()
            .and_then(|r| r.interface(MANAGER))
            .and_then(|r| r.path(PATH))
            .map_err(failed)?
            .build();
        let properties = rule()
            .and_then(|r| r.interface(PROPERTIES))
            .and_then(|r| r.member("PropertiesChanged"))
            .and_then(|r| r.path_namespace(UNIT_PATHS))
            .map_err(failed)?
            .build();
        let sink: Arc<dyn Fn(Signal) -> bool + Send + Sync> = Arc::from(sink);
        for rule in [manager, properties] {
            let messages = MessageIterator::for_match_rule(rule, &self.conn, Some(QUEUE)).map_err(failed)?;
            let (conn, sink) = (self.conn.clone(), sink.clone());
            // its own thread: an undrained signal queue stops the connection from delivering replies too
            thread::Builder::new()
                .name("units-signals".into())
                .spawn(move || forward(&conn, messages, &*sink))
                .map_err(|e| e.to_string())?;
        }
        self.manager("Subscribe", &()).map(|_| ())
    }

    fn list_units(&self) -> Result<Vec<Listed>, String> {
        type Row = (
            String,
            String,
            String,
            String,
            String,
            String,
            OwnedObjectPath,
            u32,
            String,
            OwnedObjectPath,
        );
        let rows: Vec<Row> = self
            .manager("ListUnits", &())?
            .body()
            .deserialize()
            .map_err(|e| self.reason(&e.to_string()))?;
        Ok(rows
            .into_iter()
            .map(|r| Listed {
                name: r.0,
                description: r.1,
                load: r.2,
                active: r.3,
                sub: r.4,
            })
            .collect())
    }

    fn list_unit_files(&self) -> Result<Vec<(String, String)>, String> {
        self.manager("ListUnitFiles", &())?
            .body()
            .deserialize()
            .map_err(|e| self.reason(&e.to_string()))
    }

    fn properties(&self, name: &str) -> Result<Props, ReadError> {
        let path = unit_path(name);
        let mut props = self.get_all(&path, UNIT)?;
        let Some(interface) = interface(kind(name)) else {
            return Ok(props);
        };
        props.extend(self.get_all(&path, &format!("{SYSTEMD}.{interface}"))?);
        Ok(props)
    }

    fn holds_session(&self, name: &str) -> Result<bool, String> {
        let mut props = self.get_all(&unit_path(name), UNIT).map_err(|e| match e {
            ReadError::Gone => "the unit is gone".to_owned(),
            ReadError::Failed(e) => e,
        })?;
        let stopped_with: Vec<String> = ["RequiredBy", "BoundBy"]
            .iter()
            .flat_map(|k| {
                props
                    .remove(*k)
                    .and_then(|v| Vec::<String>::try_from(v).ok())
                    .unwrap_or_default()
            })
            .collect();
        Ok(holds_session(&stopped_with, |n| binds_to(&self.conn, n)))
    }
}

fn interface(kind: &str) -> Option<&'static str> {
    Some(match kind {
        "service" => "Service",
        "socket" => "Socket",
        "mount" => "Mount",
        "automount" => "Automount",
        "swap" => "Swap",
        "slice" => "Slice",
        "scope" => "Scope",
        "timer" => "Timer",
        "path" => "Path",
        _ => return None,
    })
}

fn forward(conn: &Connection, messages: MessageIterator, sink: &(dyn Fn(Signal) -> bool + Send + Sync)) {
    let owner = || -> Option<String> {
        conn.call_method(
            Some("org.freedesktop.DBus"),
            "/org/freedesktop/DBus",
            Some("org.freedesktop.DBus"),
            "GetNameOwner",
            &(SYSTEMD,),
        )
        .ok()?
        .body()
        .deserialize()
        .ok()
    };
    let mut systemd = owner();
    for message in messages {
        let Ok(message) = message else {
            break;
        };
        // a signal sent to us directly skips the bus's filter, and systemd's name changes when it re-executes
        let sender = message.header().sender().map(|s| s.to_string());
        if sender != systemd {
            systemd = owner();
            if sender != systemd {
                continue;
            }
        }
        if let Some(signal) = parse(&message)
            && !sink(signal)
        {
            return;
        }
    }
    sink(Signal::Closed);
}

fn parse(message: &Message) -> Option<Signal> {
    let header = message.header();
    match header.member()?.as_str() {
        "PropertiesChanged" => {
            let name = unit_name(header.path()?.as_str())?;
            let body = message.body();
            let (_, props, _): (String, Props, Vec<String>) = body.deserialize().ok()?;
            Some(Signal::Properties { name, props })
        }
        "UnitNew" | "UnitRemoved" | "JobRemoved" => Some(Signal::Units),
        "UnitFilesChanged" => Some(Signal::Files),
        "Reloading" => message.body().deserialize().ok().map(Signal::Reloading),
        _ => None,
    }
}

pub(super) fn unit_path(name: &str) -> String {
    let mut path = format!("{UNIT_PATHS}/");
    for (i, b) in name.bytes().enumerate() {
        if b.is_ascii_alphabetic() || (i > 0 && b.is_ascii_digit()) {
            path.push(b as char);
        } else {
            let _ = write!(path, "_{b:02x}");
        }
    }
    path
}

pub(super) fn unit_name(path: &str) -> Option<String> {
    let label = path.strip_prefix(UNIT_PATHS)?.strip_prefix('/')?;
    let mut bytes = label.bytes();
    let mut out = Vec::with_capacity(label.len());
    while let Some(b) = bytes.next() {
        if b != b'_' {
            out.push(b);
            continue;
        }
        let hex = [bytes.next()?, bytes.next()?];
        out.push(u8::from_str_radix(std::str::from_utf8(&hex).ok()?, 16).ok()?);
    }
    String::from_utf8(out).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_automounts_result_is_read_like_a_mounts() {
        assert_eq!(interface(kind("proc-sys-fs-binfmt_misc.automount")), Some("Automount"));
        assert_eq!(interface(kind("sysinit.target")), None);
    }
}
