use std::rc::Rc;

use gpui::SharedString;
use gpui_kit_assets::IconName;
use jiff::{ToSpan, Zoned};

use crate::data::history::Bucket;
use crate::ui::shell::Tab;
use crate::ui::views::View;
use crate::ui::widgets::chain::Part;
use crate::ui::widgets::mark::Tone;
use crate::ui::widgets::permission::{Change, Permission};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scene {
    Well,
    Noticed,
    Sound,
    Slow,
    Outside,
    Agent,
    CardRoot,
    CardForever,
    Fixed,
    NoAgent,
    FirstUse,
    Cases,
}

impl Scene {
    pub const ALL: [(Scene, &str); 12] = [
        (Self::Well, "well"),
        (Self::Noticed, "noticed"),
        (Self::Sound, "sound"),
        (Self::Slow, "slow"),
        (Self::Outside, "outside"),
        (Self::Agent, "agent"),
        (Self::CardRoot, "card-root"),
        (Self::CardForever, "card-forever"),
        (Self::Fixed, "fixed"),
        (Self::NoAgent, "no-agent"),
        (Self::FirstUse, "first-use"),
        (Self::Cases, "cases"),
    ];

    pub fn named(name: &str) -> Option<Self> {
        Self::ALL.iter().find(|(_, n)| *n == name).map(|(scene, _)| *scene)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Topic {
    Sound,
    Slow,
    Internet,
    Disk,
    Moment,
}

pub enum Do {
    /// Runs, then says how it went; `undo` when it can be taken back.
    Run {
        running: &'static str,
        done: &'static str,
        helped: bool,
        undo: bool,
    },
    /// As [`Do::Run`], asked about first because something is lost.
    Stop {
        title: &'static str,
        explain: &'static str,
        action: &'static str,
        done: &'static str,
    },
    Copy(&'static str),
    Open(Tab, View),
    Ask(&'static str, Topic),
}

pub struct Try {
    pub title: &'static str,
    pub detail: &'static str,
    pub act: Option<(&'static str, Do)>,
}

const fn hint(title: &'static str, detail: &'static str) -> Try {
    Try {
        title,
        detail,
        act: None,
    }
}

pub enum Figure {
    None,
    Shares(&'static str, &'static [(&'static str, &'static str, f64)]),
    Chain(&'static str),
}

pub struct LogLine {
    pub at: &'static str,
    pub from: &'static str,
    pub text: &'static str,
    pub tone: Tone,
}

pub struct Answer {
    pub icon: IconName,
    pub tone: Tone,
    pub problem: &'static str,
    pub sure: &'static str,
    pub why: &'static [&'static str],
    pub figure: Figure,
    pub tries: &'static [Try],
    pub chain: &'static [Part],
    pub facts: &'static [(&'static str, &'static str)],
    pub lines: &'static [LogLine],
    pub commands: &'static [(&'static str, &'static str)],
}

const fn part(icon: IconName, name: &'static str, tone: Tone, word: &'static str) -> Part {
    Part {
        icon,
        name: SharedString::new_static(name),
        tone,
        word: SharedString::new_static(word),
        to: None,
    }
}

const fn line(at: &'static str, from: &'static str, text: &'static str, tone: Tone) -> LogLine {
    LogLine { at, from, text, tone }
}

pub const SOUND_LINES: &[LogLine] = &[
    line(
        "19:36:51",
        "dnf",
        "Upgraded: wireplumber-0.5.12-1.fc43.x86_64",
        Tone::Quiet,
    ),
    line(
        "19:38:40",
        "wireplumber",
        "default-routes: cannot read saved state: unexpected value at line 14",
        Tone::Warning,
    ),
    line(
        "19:38:40",
        "systemd",
        "wireplumber.service: Main process exited, code=dumped, status=11/SEGV",
        Tone::Bad,
    ),
    line(
        "19:38:41",
        "systemd",
        "wireplumber.service: Scheduled restart job, restart counter is at 1.",
        Tone::Quiet,
    ),
    line(
        "19:59:12",
        "wireplumber",
        "default-routes: cannot read saved state: unexpected value at line 14",
        Tone::Warning,
    ),
    line(
        "19:59:12",
        "systemd",
        "wireplumber.service: Main process exited, code=dumped, status=11/SEGV",
        Tone::Bad,
    ),
];

static SOUND: Answer = Answer {
    icon: IconName::Volume2,
    tone: Tone::Warning,
    problem: "The program that plays sound keeps stopping.",
    sure: "Very likely",
    why: &[
        "It has stopped and started again 4 times since 19:38. In the 3 months before that, never.",
        "It was updated at 19:36, two minutes before it first stopped.",
        "The speakers and the sound hardware are working.",
    ],
    figure: Figure::None,
    tries: &[
        Try {
            title: "Start the sound program again",
            detail: "Sound is gone for about a second. This helped on October 14.",
            act: Some((
                "Start again",
                Do::Run {
                    running: "Starting it again…",
                    done: "Started again. It stopped once more after 8 seconds, so this was not enough.",
                    helped: false,
                    undo: false,
                },
            )),
        },
        hint(
            "Restart the computer",
            "After an update, some programs still use the old parts until then.",
        ),
        hint(
            "Go back to the version from before the update",
            "This needs an administrator's password. The command is in Details.",
        ),
    ],
    chain: &[
        part(IconName::AppWindow, "Firefox", Tone::Good, "Playing"),
        part(IconName::Volume2, "Sound program", Tone::Bad, "Keeps stopping"),
        part(IconName::CircuitBoard, "Sound hardware", Tone::Good, "Working"),
        part(IconName::Headphones, "Speakers", Tone::Good, "Connected"),
    ],
    facts: &[
        ("Service", "wireplumber.service, version 0.5.12"),
        ("Hardware", "HD Audio Controller, driver snd_hda_intel"),
    ],
    lines: SOUND_LINES,
    commands: &[
        ("Start it again", "systemctl --user restart wireplumber"),
        ("Go back a version", "sudo dnf downgrade wireplumber"),
    ],
};

static SLOW: Answer = Answer {
    icon: IconName::Cpu,
    tone: Tone::Notice,
    problem: "HandBrake is keeping the computer busy.",
    sure: "Certain",
    why: &[
        "It has been converting a video since 19:36. That is heavy work, and other programs have to wait their turn.",
        "The fan is loud for the same reason.",
        "Nothing is broken: memory, disk and temperature are normal.",
    ],
    figure: Figure::Shares(
        "Who uses the processor now",
        &[
            ("HandBrake", "88%", 0.88),
            ("Firefox", "5%", 0.05),
            ("Everything else", "3%", 0.03),
        ],
    ),
    tries: &[
        hint("Leave it be", "The computer is quick again once the video is done."),
        Try {
            title: "Let other programs go first",
            detail: "The video takes longer, and the rest feels normal. You can take this back.",
            act: Some((
                "Let others go first",
                Do::Run {
                    running: "Changing the order…",
                    done: "Other programs go first now.",
                    helped: true,
                    undo: true,
                },
            )),
        },
        Try {
            title: "Stop HandBrake",
            detail: "The new video is lost. The original stays as it is.",
            act: Some((
                "Stop it…",
                Do::Stop {
                    title: "Stop HandBrake?",
                    explain: "The video it is making is lost. The original stays as it is.",
                    action: "Stop HandBrake",
                    done: "HandBrake has stopped. The computer is no longer busy.",
                },
            )),
        },
    ],
    chain: &[],
    facts: &[
        ("Process", "ghb, number 48213, 16 threads"),
        ("Started", "19:35 from the app menu"),
        ("Temperature", "78 °C, normal for this load"),
    ],
    lines: &[],
    commands: &[
        (
            "Let others go first",
            "systemctl --user set-property --runtime app-ghb-48213.scope CPUWeight=20",
        ),
        ("Stop it", "kill 48213"),
    ],
};

static INTERNET: Answer = Answer {
    icon: IconName::Globe,
    tone: Tone::Good,
    problem: "Your computer is fine. The internet is slow outside your home.",
    sure: "Very likely",
    why: &[
        "The Wi-Fi signal is strong and your router answers at once.",
        "The next stop, at your internet provider, has taken almost a second to answer since 19:20. Normal is a tenth \
         of that.",
    ],
    figure: Figure::Chain("Where it gets slow"),
    tries: &[
        hint("Wait a little", "Such a fault is often over within an hour."),
        hint(
            "Turn the router off, wait 10 seconds, and turn it on",
            "If that changes nothing, the fault is not in your home.",
        ),
        Try {
            title: "Tell your internet provider",
            detail: "The report says what was measured, and when.",
            act: Some((
                "Copy report",
                Do::Copy(
                    "Slow internet, measured by sysman\n\
                     Router 192.168.1.1: 3 ms, nothing lost\n\
                     First stop at the provider 100.64.0.1: 840 ms, 12% lost, since 19:20",
                ),
            )),
        },
    ],
    chain: &[
        part(IconName::Laptop, "This computer", Tone::Good, "Working"),
        part(IconName::Wifi, "Wi-Fi", Tone::Good, "Strong"),
        part(IconName::Router, "Router", Tone::Good, "Answers at once"),
        part(IconName::Waypoints, "Provider", Tone::Bad, "Slow since 19:20"),
        part(IconName::Globe, "Internet", Tone::Quiet, "Behind it"),
    ],
    facts: &[
        ("Router", "192.168.1.1, 3 ms, nothing lost"),
        ("Provider", "100.64.0.1, 840 ms, 12% lost"),
        ("Wi-Fi", "−52 dBm on 5 GHz, 866 Mbit/s"),
    ],
    lines: &[],
    commands: &[
        ("Ask the router", "ping -c 5 192.168.1.1"),
        ("See every stop", "tracepath example.org"),
    ],
};

static DISK: Answer = Answer {
    icon: IconName::HardDrive,
    tone: Tone::Warning,
    problem: "The disk is nearly full. 4 GB is left.",
    sure: "Certain",
    why: &[
        "At the pace of the last week it is full on Sunday.",
        "Programs can close or lose work when they cannot save.",
    ],
    figure: Figure::Shares(
        "What takes the most room",
        &[
            ("Games", "186 GB", 0.40),
            ("Videos", "97 GB", 0.21),
            ("Trash", "38 GB", 0.08),
            ("Downloads", "21 GB", 0.05),
        ],
    ),
    tries: &[
        hint(
            "Look in the trash, then empty it",
            "What is in the trash still takes room: 38 GB.",
        ),
        Try {
            title: "See what else is large",
            detail: "Disk Map shows every folder by its size.",
            act: Some(("Open Disk Map", Do::Open(Tab::Disk, View::DiskMap))),
        },
    ],
    chain: &[],
    facts: &[
        ("Disk", "/dev/nvme0n1p3, 465 GB, btrfs"),
        ("Growth", "1.1 GB a day over 7 days"),
    ],
    lines: &[],
    commands: &[("List the trash", "gio trash --list")],
};

static MOMENT: Answer = Answer {
    icon: IconName::Clock,
    tone: Tone::Warning,
    problem: "One thing was odd in the last minute: the sound program stopped.",
    sure: "Certain",
    why: &[
        "It stopped at 19:59 and started again a second later. Sound may have dropped out.",
        "Programs, memory, disks, temperature and network were as usual.",
    ],
    figure: Figure::None,
    tries: &[Try {
        title: "Look at the sound",
        detail: "It was not the first time today.",
        act: Some(("Look at the sound", Do::Ask("Why does the sound stop?", Topic::Sound))),
    }],
    chain: &[],
    facts: &[("Looked at", "19:59:00 to 20:00:00")],
    lines: SOUND_LINES.split_at(4).1,
    commands: &[("The same minute in the log", "journalctl --since 19:59 --until 20:00")],
};

pub fn answer(topic: Topic) -> &'static Answer {
    match topic {
        Topic::Sound => &SOUND,
        Topic::Slow => &SLOW,
        Topic::Internet => &INTERNET,
        Topic::Disk => &DISK,
        Topic::Moment => &MOMENT,
    }
}

const WORDS: [(Topic, &[&str]); 4] = [
    (Topic::Internet, &["internet", "wifi", "wi-fi", "network", "website"]),
    (Topic::Sound, &["sound", "audio", "speaker", "headphone", "music"]),
    (Topic::Disk, &["disk", "full", "space", "storage"]),
    (Topic::Slow, &["slow", "fan", "loud", "hot", "battery", "lag", "stuck"]),
];

pub fn topic_of(text: &str) -> Option<Topic> {
    let text = text.to_lowercase();
    WORDS
        .iter()
        .find(|(_, words)| words.iter().any(|w| text.contains(w)))
        .map(|(topic, _)| *topic)
}

pub const OFTEN: [(IconName, &str); 6] = [
    (IconName::Gauge, "It is slow"),
    (IconName::Volume2, "No sound"),
    (IconName::Globe, "The internet is slow"),
    (IconName::Fan, "The fan is loud"),
    (IconName::Battery, "The battery drains fast"),
    (IconName::HardDrive, "The disk is full"),
];

pub const NOTICED: [(Topic, &str, &str); 2] = [
    (
        Topic::Sound,
        "The program that plays sound keeps stopping",
        "4 times since 19:38. You may hear gaps, or nothing at all.",
    ),
    (
        Topic::Disk,
        "The disk is nearly full",
        "4 GB is left. At this pace it is full on Sunday.",
    ),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Card {
    TestSound,
    PutAside,
    EditLine,
    OlderVersion,
    EmptyTrash,
}

impl Card {
    #[cfg(test)]
    pub const ALL: [Card; 5] = [
        Self::TestSound,
        Self::PutAside,
        Self::EditLine,
        Self::OlderVersion,
        Self::EmptyTrash,
    ];

    pub fn permission(self) -> &'static Permission {
        match self {
            Self::TestSound => &Permission {
                id: "test-sound",
                what: "Play a short test sound",
                why: "This shows whether sound gets as far as the speakers.",
                change: Change::Command("pw-play /usr/share/sounds/freedesktop/stereo/bell.oga"),
                take_back: Ok("Nothing on the computer changes."),
            },
            Self::PutAside => &Permission {
                id: "put-aside",
                what: "Put the sound program's old settings aside, so that it starts with fresh ones",
                why: "The volume and the chosen speaker go back to their first values.",
                change: Change::Command(
                    "mv ~/.local/state/wireplumber ~/.local/state/wireplumber.old\n\
                     systemctl --user restart wireplumber",
                ),
                take_back: Ok("You can take this back. sysman keeps a copy of the old settings first."),
            },
            Self::EditLine => &Permission {
                id: "edit-line",
                what: "Mend the one line that the sound program cannot read",
                why: "Everything else in its settings stays as it is.",
                change: Change::Edit {
                    file: "~/.local/state/wireplumber/default-routes",
                    out: &["analog-output-speaker:volume=nan"],
                    put: &["analog-output-speaker:volume=0.6"],
                },
                take_back: Ok("You can take this back. sysman keeps a copy of the file first."),
            },
            Self::OlderVersion => &Permission {
                id: "older-version",
                what: "Go back to the sound program from before today's update",
                why: "Only an administrator can do this, so it runs in a terminal and not here. The terminal asks for \
                      your password. sysman and Claude never see it.",
                change: Change::Command("sudo dnf downgrade wireplumber"),
                take_back: Ok("You can take this back with: sudo dnf upgrade wireplumber"),
            },
            Self::EmptyTrash => &Permission {
                id: "empty-trash",
                what: "Empty the trash and free 38 GB",
                why: "It holds 1,204 files. The oldest is from March, the newest from yesterday.",
                change: Change::Command("gio trash --empty"),
                take_back: Err("This cannot be taken back. The files are gone for good."),
            },
        }
    }

    pub fn root(self) -> bool {
        self == Self::OlderVersion
    }

    pub fn result(self) -> &'static str {
        match self {
            Self::TestSound => "The sound was played without a fault.",
            Self::PutAside => "The old settings are put aside.",
            Self::EditLine => "The line is mended.",
            Self::OlderVersion => "The older version is in place.",
            Self::EmptyTrash => "The trash is empty.",
        }
    }

    pub fn after_no(self) -> (&'static str, Option<Card>) {
        match self {
            Self::PutAside => (
                "Nothing was changed. There is a smaller step: mend only the line that is wrong.",
                Some(Self::EditLine),
            ),
            Self::EmptyTrash => (
                "Nothing was deleted. Disk Map shows what else is large, if you would rather choose yourself.",
                None,
            ),
            _ => (
                "Nothing was changed. You can write what you would rather do, or stop here.",
                None,
            ),
        }
    }

    /// The problem gone, and what sysman saw when it looked again.
    pub fn solved(self) -> Option<(&'static str, &'static str)> {
        match self {
            Self::TestSound => None,
            Self::EmptyTrash => Some((
                "The disk has room again",
                "sysman looked again: 42 GB is free. At the pace of the last week that is enough for five weeks.",
            )),
            _ => Some((
                "Sound is back",
                "sysman looked again: the sound program has run for 2 minutes without stopping, and sound reaches the \
                 speakers.",
            )),
        }
    }

    pub fn taken_back(self) -> &'static str {
        match self {
            Self::OlderVersion => "The newer version is in use again. The sound may stop again.",
            _ => "The old settings are in use again. The sound may stop again.",
        }
    }
}

pub const LOOKED: [(&str, &str); 4] = [
    ("Read what sysman found", "sysman why wireplumber.service"),
    ("Looked at what changed today", "sysman changes --since today"),
    (
        "Looked at the sound program",
        "systemctl --user status wireplumber\nwpctl status",
    ),
    (
        "Read its last lines in the log",
        "journalctl --user -u wireplumber --since 19:30",
    ),
];

pub const LOOKED_AT_TRASH: [(&str, &str); 2] = [
    ("Read what sysman found", "sysman why /home"),
    (
        "Looked at what is in the trash",
        "gio trash --list\ndu -sh ~/.local/share/Trash",
    ),
];

pub const FOUND: &str = "The update alone is not the cause. The sound program stops each time it reads the settings \
                         it saved before the update, because it no longer understands one of them.";
pub const THEN: &str = "That fits: sound is played, but the program has stopped before it reaches you. The next step \
                        is to let it start without the old settings.";
pub const FOUND_TRASH: &str = "The trash is the quickest way to get room. Nothing in it has been opened since it was \
                               thrown away.";
pub const THEN_VERSION: &str = "The fresh settings did not help, so the fault is in the new version itself. The \
                                version from before today worked for 3 months.";
pub const NO_REPLY: &str = "This is made-up data, so nobody is here to answer. With a real assistant the talk goes on.";

pub const ASSISTANTS: [(&str, &str); 2] = [("Claude", "Anthropic"), ("Codex", "OpenAI")];

/// Today at `h:m` where the reader is, so the axis agrees with the times in the text.
fn at(h: i8, m: i8) -> i64 {
    let day = Zoned::now().start_of_day().expect("a day has a start");
    day.checked_add(i64::from(h).hours().minutes(i64::from(m)))
        .expect("within the day")
        .timestamp()
        .as_second()
}

pub struct Curve {
    pub data: Rc<[Bucket]>,
    pub span: (f64, f64),
    pub width_s: i64,
    pub peaks: Vec<(f64, f64)>,
}

fn curve(from: i64, to: i64, value: impl Fn(i64) -> f64) -> Rc<[Bucket]> {
    (from..to)
        .step_by(STEP as usize)
        .map(|t| {
            let ripple = ((t / STEP) as f64 * 1.7).sin() + ((t / STEP) as f64 * 0.6).cos();
            let avg = value(t) + ripple * 0.7;
            Bucket {
                t,
                min: (avg - 1.).max(0.),
                avg: avg.max(0.2),
                max: avg + 1.5,
            }
        })
        .collect()
}

const STEP: i64 = 20;

pub fn sound_curve() -> Curve {
    let (from, to) = (at(19, 0), at(20, 2));
    let stops = [(19, 38), (19, 46), (19, 53), (19, 59)].map(|(h, m)| at(h, m));
    let data = curve(from, to, |t| {
        let since = stops.iter().filter(|s| t >= **s).map(|s| t - s).min();
        3. + since.map_or(0., |s| 52. * (-(s as f64) / 40.).exp())
    });
    let peaks = stops
        .iter()
        .filter_map(|s| data.iter().find(|b| b.t >= *s))
        .map(|b| (b.t as f64 + STEP as f64 / 2., b.avg))
        .collect();
    Curve {
        data,
        span: (from as f64, to as f64),
        width_s: STEP,
        peaks,
    }
}

pub fn slow_curve() -> Curve {
    let (from, to, start) = (at(19, 0), at(20, 0), at(19, 36));
    let data = curve(from, to, |t| {
        if t < start {
            9.
        } else {
            95. - 60. * (-((t - start) as f64) / 30.).exp()
        }
    });
    Curve {
        data,
        span: (from as f64, to as f64),
        width_s: STEP,
        peaks: vec![],
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum End {
    Watching,
    Fixed,
    CameBack,
    NotTheComputer,
}

impl End {
    pub fn tone(self) -> Tone {
        match self {
            Self::Watching => Tone::Notice,
            Self::Fixed => Tone::Good,
            Self::CameBack => Tone::Warning,
            Self::NotTheComputer => Tone::Quiet,
        }
    }

    pub fn word(self) -> &'static str {
        match self {
            Self::Watching => "Fixed, watching",
            Self::Fixed => "Fixed",
            Self::CameBack => "Came back",
            Self::NotTheComputer => "Not the computer",
        }
    }
}

#[derive(Clone)]
pub struct Case {
    pub day: &'static str,
    pub icon: IconName,
    pub name: &'static str,
    pub end: End,
    pub until: &'static str,
    pub cause: &'static str,
    pub helped: &'static str,
    pub help: &'static str,
    pub change: Option<Card>,
}

pub const CASES: &[Case] = &[
    Case {
        day: "Dec 30",
        icon: IconName::Volume2,
        name: "No sound",
        end: End::Watching,
        until: "until January 6",
        cause: "After an update, the sound program could not read the settings it had saved before, and stopped each \
                time.",
        helped: "Old sound settings put aside",
        help: "Putting the old settings aside, so that it started with fresh ones.",
        change: Some(Card::PutAside),
    },
    Case {
        day: "Dec 21",
        icon: IconName::HardDrive,
        name: "The disk was full",
        end: End::Fixed,
        until: "for 9 days",
        cause: "The trash had not been emptied since March and held 38 GB.",
        helped: "Trash emptied",
        help: "Emptying the trash.",
        change: Some(Card::EmptyTrash),
    },
    Case {
        day: "Dec 12",
        icon: IconName::Wifi,
        name: "Wi-Fi drops every evening",
        end: End::CameBack,
        until: "on December 14",
        cause: "Not found. The signal is strong, and the router is the one that ends the connection.",
        helped: "Nothing yet",
        help: "Nothing so far. Restarting the router helped for two days.",
        change: None,
    },
    Case {
        day: "Nov 30",
        icon: IconName::AppWindow,
        name: "The second screen stays black after the computer wakes up from sleep",
        end: End::Fixed,
        until: "for 30 days",
        cause: "The screen woke up slower than the computer waited for it.",
        helped: "Newer graphics driver",
        help: "The newer graphics driver, which came with the updates of December 1.",
        change: None,
    },
    Case {
        day: "Nov 18",
        icon: IconName::Globe,
        name: "The internet was slow",
        end: End::NotTheComputer,
        until: "over after 2 hours",
        cause: "A fault at the internet provider.",
        helped: "Waiting",
        help: "Waiting. The provider mended it.",
        change: None,
    },
];
