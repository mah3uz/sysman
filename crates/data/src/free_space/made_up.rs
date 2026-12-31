use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, SystemTime};

use super::hold::{self, Seen, Thrown};
use super::{Disk, Doubt, Event, Group, Item, Level, Place, Removal, Run, Space};

const GB: f64 = (1u64 << 30) as f64;
const DAY: u64 = 86_400;
const HOME: &str = "/home/sam";

/// `SYSMAN_DEV_FREE_SPACE=<scene>`: a computer that isn't there. Nothing is looked at and nothing removed.
pub fn scene() -> Option<String> {
    std::env::var("SYSMAN_DEV_FREE_SPACE").ok()
}

pub fn disk(free: f64) -> Disk {
    let gb = |n: f64| (n * GB) as u64;
    Disk {
        mount: "/".into(),
        fstype: "btrfs".into(),
        source: "/dev/nvme0n1p2".into(),
        space: Some(Space {
            total: gb(500.),
            free: gb(free),
        }),
    }
}

struct Made {
    item: Item,
    known: bool,
}

fn made(id: &str, name: &str, group: Group, gb: f64, days: u64) -> Made {
    let now = SystemTime::now();
    let ago = |days: u64| Some(now - Duration::from_secs(days * DAY + 60));
    let mut item = Item::new(id, name, group);
    item.bytes = Some((gb * GB) as u64);
    item.newest = ago(days);
    item.oldest = ago(days + 200);
    item.disk = Some(disk(18.4));
    let runs = [
        "firefox",
        "docker",
        "podman",
        "flatpak",
        "snap",
        "npm",
        "cargo",
        "pip",
        "snapper",
        "timeshift",
    ];
    let tool = id.rsplit(':').next().unwrap_or(id);
    item.runs = runs.into_iter().find(|name| *name == tool).map(Into::into);
    Made { item, known: false }
}

impl Made {
    fn says(mut self, what: &str, loses: &str) -> Self {
        self.item = self.item.says(what, loses);
        self
    }

    fn by(mut self, removal: Removal) -> Self {
        self.item = self.item.by(removal);
        self
    }

    fn at(mut self, below: &str, place: Place) -> Self {
        self.item.paths.push(Path::new(HOME).join(below));
        self.item.place = Some(place);
        self.item.level = Level::Known;
        self.known = true;
        self
    }

    fn with(mut self, change: impl FnOnce(&mut Item)) -> Self {
        change(&mut self.item);
        self
    }

    fn thrown(self, things: &[(&str, Option<&str>)]) -> Item {
        let mut item = self.done();
        let things = things
            .iter()
            .map(|(name, from)| (*name, from.map(|from| Path::new(HOME).join(from))));
        put_in(&mut item, things.collect());
        item
    }

    fn done(mut self) -> Item {
        if self.known {
            let now = SystemTime::now();
            let seen = self
                .item
                .paths
                .iter()
                .map(|_| Seen::of(Path::new("/"), now, Default::default()));
            self.item.seen = seen.flatten().collect();
            self.item.doubts.push(Doubt::SharedData);
        }
        self.item
    }
}

/// Makes these the things in a made-up Trash, each with where it came from.
pub fn put_in(trash: &mut Item, things: Vec<(&str, Option<PathBuf>)>) {
    for seen in &mut trash.seen {
        let id = &seen.id;
        let things = things.iter().map(|(name, from)| Thrown {
            name: name.into(),
            from: from.clone(),
            id: id.clone(),
        });
        seen.inside = things.collect();
    }
}

fn root(line: &str) -> Removal {
    Removal::Command {
        line: line.into(),
        root: true,
    }
}

const REMADE: &str = "The program downloads or makes them again.";
const REBUILT: &str = "The next build starts from the beginning and takes longer.";

pub fn build(name: &str, gb: f64, days: u64) -> Item {
    let below = format!("Projects/{name}/target");
    let manifest = PathBuf::from(format!("{HOME}/Projects/{name}/Cargo.toml"));
    made(
        &format!("build:{name}"),
        &format!("Build files of {name}"),
        Group::LookFirst,
        gb,
        days,
    )
    .says("What was made when the project was last built.", REBUILT)
    .by(Removal::Tool {
        program: "cargo",
        words: vec!["clean".into(), "--manifest-path".into(), manifest.into()],
    })
    .at(&below, Place::Build)
    .with(|i| i.project = Some(format!("{HOME}/Projects/{name}").into()))
    .done()
}

pub fn items() -> Vec<Item> {
    let libraries = "The project stops working until they are installed again, which needs its package list, lock file \
                     and the internet.";
    vec![
        made("firefox", "Firefox cache", Group::ComesBack, 4.2, 0)
            .says(
                "Copies of web pages and pictures you visited. Passwords and history are not in it.",
                "Pages load from the internet again, which is slower the first time.",
            )
            .by(Removal::InProgram("Firefox".into()))
            .done(),
        made("kestrel", "Cache of kestrel", Group::ComesBack, 2.9, 0)
            .says("Files the program keeps to be faster.", REMADE)
            .at(".cache/kestrel", Place::Cache)
            .with(|i| {
                i.running = true;
                i.program = Some("kestrel".into());
            })
            .done(),
        made("packages", "Downloaded packages", Group::ComesBack, 2.0, 2)
            .says(
                "Installers of software and updates, kept after they were installed.",
                "They are downloaded again if ever needed; a version no longer published cannot be.",
            )
            .by(root("paccache -rk2"))
            .done(),
        made("maps", "Cache of harbour-maps", Group::ComesBack, 1.9, 0)
            .says("Files the program keeps to be faster.", REMADE)
            .at(".cache/harbour-maps", Place::Cache)
            .done(),
        made("previews", "Picture previews", Group::ComesBack, 0.8, 1)
            .says(
                "Small copies of your pictures and videos, shown by the file manager.",
                "They are made again when you next open those folders, which is slower the first time.",
            )
            .at(".cache/thumbnails", Place::Thumbnails)
            .done(),
        made("journal", "Old system logs", Group::LosesPast, 3.0, 14)
            .says(
                "The system's record of what happened, older than two weeks.",
                "You can no longer look up what happened before then, for example when a problem began.",
            )
            .by(root("journalctl --vacuum-time=2weeks"))
            .done(),
        made("crashes", "Crash records", Group::LosesPast, 0.4, 6)
            .says(
                "A copy of each crashed program's memory, used to find out why it crashed.",
                "Those crashes can no longer be examined.",
            )
            .by(Removal::ByItself {
                when: "By itself, after about 2 weeks".into(),
                text: "The system removes them by itself, usually after about two weeks.".into(),
            })
            .done(),
        build("weather-station", 31.2, 120),
        build("harbour-engine", 18.6, 0),
        made(
            "build:photo-wall",
            "Installed JavaScript libraries of photo-wall",
            Group::LookFirst,
            10.2,
            240,
        )
        .says("Libraries the project downloaded to run and build.", libraries)
        .at("Projects/photo-wall/node_modules", Place::Libraries)
        .with(|i| i.project = Some(format!("{HOME}/Projects/photo-wall").into()))
        .done(),
        made("cache:notes", "Cache of harbour-notes", Group::LookFirst, 1.4, 34)
            .says(
                "Files this program keeps in the cache folder.",
                "The program loses what it kept there.",
            )
            .at(".cache/harbour-notes", Place::Unknown)
            .with(|i| {
                i.decide(
                    "sysman does not know this program. Most programs make such files again; some also keep history \
                     or files not sent yet in here.",
                )
            })
            .done(),
        made("models", "Downloaded AI models (Whisper)", Group::LookFirst, 6.1, 75)
            .says(
                "AI models that programs downloaded.",
                "They are large to download again, and some may no longer be offered.",
            )
            .at(".cache/whisper", Place::Cache)
            .with(|i| {
                i.removal = Removal::Delete {
                    why: hold::ELSEWHERE.into(),
                }
            })
            .done(),
        made("docker", "Unused container data (Docker)", Group::LookFirst, 7.0, 0)
            .says(
                "Downloaded images, stopped containers and build leftovers that nothing running uses.",
                "Stopped containers and images you built yourself cannot be downloaded again. Volumes are kept.",
            )
            .by(Removal::Command {
                line: "docker system prune -a".into(),
                root: false,
            })
            .with(|i| (i.newest, i.oldest) = (None, None))
            .done(),
        made("trash", "Trash", Group::LookFirst, 4.6, 21)
            .says(
                "Files you moved to the Trash.",
                "They are gone for good and cannot be brought back.",
            )
            .by(Removal::Empty)
            .at(".local/share/Trash", Place::Trash)
            .thrown(&[
                ("harbour at dusk.jpg", Some("Pictures/2025/harbour at dusk.jpg")),
                ("invoices", Some("Documents/invoices")),
                ("talk.2.odp", Some("Documents/talks/spring/talk.odp")),
                ("fonts.zip", Some("Downloads/fonts.zip")),
                ("photo-wall-export", None),
                (
                    "holiday.mp4",
                    Some("Videos/two weeks along the coast with everybody, first cut without music.mp4"),
                ),
            ]),
        made("cache:mirror", "Cache of mirror", Group::LookFirst, 0.6, 9)
            .says("Files this program keeps in the cache folder.", REMADE)
            .at(".cache/mirror", Place::Unknown)
            .with(|i| {
                i.level = Level::Never;
                i.refused = Some("Another disk is attached there.".into());
            })
            .done(),
        made("timeshift", "System snapshots (Timeshift)", Group::LookFirst, 0., 0)
            .says(
                "Earlier states of this computer, kept so you can go back after something breaks.",
                "You can no longer go back to the states you remove.",
            )
            .by(Removal::InProgram("Timeshift".into()))
            .with(|i| (i.newest, i.oldest) = (None, None))
            .done()
            .cant_tell("Timeshift is set up here; only it can say how much they take"),
    ]
}

fn small() -> Vec<Item> {
    let mut items = items();
    items.retain(|i| ["previews", "trash"].contains(&i.id.as_str()));
    items.iter_mut().for_each(|i| i.bytes = Some(20 << 20));
    items
}

fn many() -> Vec<Item> {
    let more = (1..=57).map(|n| build(&format!("project-{n:02}"), 0.2 * n as f64, n * 3));
    let mut items = items();
    if let Some(trash) = items.iter_mut().find(|i| i.id == "trash") {
        let names: Vec<_> = (1..=140).map(|n| format!("harbour {n:03}.jpg")).collect();
        let from = |name: &str| Some(Path::new(HOME).join("Pictures/2025").join(name));
        put_in(trash, names.iter().map(|n| (n.as_str(), from(n))).collect());
    }
    items.into_iter().chain(more).collect()
}

/// What `cache:notes` leaves in the Trash is already there.
fn again() -> Vec<Item> {
    let mut items = items();
    if let Some(trash) = items.iter_mut().find(|i| i.id == "trash") {
        let from = |below: &str| Some(Path::new(HOME).join(below));
        let things = vec![
            ("harbour-notes", from(".cache/harbour-notes")),
            ("fonts.zip", from("Downloads/fonts.zip")),
        ];
        put_in(trash, things);
    }
    items
}

pub fn look(scene: &str) -> Run {
    match scene {
        "again" => run(disk(18.4), again(), true),
        "nothing" => run(disk(212.6), small(), true),
        "many" => run(disk(18.4), many(), true),
        "looking" => run(disk(18.4), items().into_iter().take(5).collect(), false),
        _ => run(disk(18.4), items(), true),
    }
}

/// With `ends` off it goes on until it is stopped.
pub fn run(home: Disk, items: Vec<Item>, ends: bool) -> Run {
    let (tx, events) = mpsc::channel();
    let cancel = Arc::new(AtomicBool::new(false));
    let all = [Event::Home(home)]
        .into_iter()
        .chain(items.into_iter().map(|i| Event::Item(Box::new(i))));
    for event in all.chain(ends.then_some(Event::Done)) {
        tx.send(event).ok();
    }
    if !ends {
        let stop = cancel.clone();
        thread::spawn(move || {
            while !stop.load(Ordering::Relaxed) {
                thread::sleep(Duration::from_millis(20));
            }
            tx.send(Event::Done).ok();
        });
    }
    Run { events, cancel }
}
