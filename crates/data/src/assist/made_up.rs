use std::io::Cursor;
use std::time::Duration;

use image::{ImageFormat, Rgb, RgbImage};

use super::*;
use crate::agent::{State as Step, Trouble};

const MARLO: &str = "Marlo";
const READER: &str = "Marlo Labs";
const STARTS: &str = "systemctl --user restart pipewire pipewire-pulse wireplumber";
const COPIES: &str = "cp -r ~/.local/state/wireplumber ~/Documents/sound-settings-2026-12-31\n\
                      find ~/.local/state/wireplumber ~/.config/wireplumber ~/.config/pipewire -type f -newermt \
                      '2026-12-31 19:30' -printf '%TH:%TM  %s bytes  %p\\n' | sort | head -n 40";
const FOUND: &str = "The update replaced WirePlumber, but PipeWire still runs in its older version, and the two don't \
                     fit. A new start brings both up to date.";
/// With everything that an answer can be made of.
pub const ANSWER: &str = include_str!("made_up/answer.md");
const SPEAKERS: &str = "monitor.alsa.rules = [ {\n  matches = [ { node.name = \"NAME\" } ]\n  actions = { update-props = \
                        { priority.session = 1200 } }\n} ]\n";

pub const SCENES: &[&str] = &[
    "before",
    "starting",
    "talk",
    "command",
    "always",
    "rights",
    "secret",
    "critical",
    "file",
    "told",
    "long",
    "large",
    "several",
    "running",
    "answered",
    "limit",
    "refused",
    "idle",
    "ended",
    "crash",
    "silent",
    "signin",
    "network",
    "left",
    "many",
    "files",
    "no-pictures",
    "files-before",
    "files-reading",
    "files-refused",
    "files-many",
    "files-sent",
    "formatted",
    "writing",
    "turns",
    "book",
];

const SHOT: &str = "Screenshot from 2026-12-31 20-06-12.png";
const HEADSET: &str = "The sound goes to a device that I don't know, and the headset is connected twice. What do your sound \
                       settings show, and does the headset have a program of its own?";

pub fn choices() -> Vec<Choice> {
    let of = |name, maker| Choice {
        name,
        maker: Some(maker),
        launch: Ok(Launch::nowhere()),
    };
    vec![of(MARLO, READER), of("Fennel", "Fennel Works")]
}

/// An invented picture of invented settings, and what an invented program wrote.
pub fn files() -> [Attachment; 2] {
    let line = |n: usize| {
        let said = match n % 4 {
            0 => "output 2 is silent, nothing plays there",
            1 => "asked the headset for its volume: 64",
            2 => "signed in with password=blue-harbour-91",
            _ => "the headset is connected a second time, as output 3",
        };
        format!("20:{:02}:{:02}.{:03} {said}\n", n / 6000, n / 100 % 60, n % 100 * 10)
    };
    let log: String = (0..26_000).map(line).collect();
    let of = |name, bytes| Attachment::pasted(name, bytes).unwrap_or_else(|why| panic!("{why:?}"));
    [
        of(SHOT, settings()),
        of("moss-headset-setup-and-volume-helper.log", log.into_bytes()),
    ]
}

fn settings() -> Vec<u8> {
    const PARTS: [([u32; 4], [u8; 3]); 15] = [
        ([30, 18, 244, 158], [244, 244, 246]),
        ([30, 18, 244, 22], [220, 221, 227]),
        ([257, 24, 10, 10], [169, 171, 181]),
        ([42, 50, 54, 116], [230, 231, 236]),
        ([48, 58, 40, 7], [154, 156, 168]),
        ([48, 74, 40, 7], [61, 123, 224]),
        ([48, 90, 34, 7], [154, 156, 168]),
        ([108, 54, 70, 9], [74, 76, 87]),
        ([108, 74, 154, 24], [201, 202, 210]),
        ([109, 75, 152, 22], [255, 255, 255]),
        ([116, 82, 92, 8], [125, 128, 140]),
        ([108, 116, 154, 5], [201, 202, 210]),
        ([108, 111, 8, 14], [141, 144, 156]),
        ([108, 136, 60, 7], [154, 156, 168]),
        ([108, 150, 96, 7], [154, 156, 168]),
    ];
    const SCALE: u32 = 4;
    let picture = RgbImage::from_fn(304 * SCALE, 192 * SCALE, |x, y| {
        let inside = |[left, top, width, height]: [u32; 4]| {
            (left..left + width).contains(&(x / SCALE)) && (top..top + height).contains(&(y / SCALE))
        };
        let part = PARTS.iter().rev().find(|(part, _)| inside(*part));
        Rgb(part.map_or([59, 74, 107], |(_, colour)| *colour))
    });
    let mut out = Cursor::new(vec![]);
    picture.write_to(&mut out, ImageFormat::Png).ok();
    out.into_inner()
}

/// Looks as if it ran. There is no agent, and nothing that is pressed in it does anything.
pub fn talk(scene: &str, first: &str, attached: &Attachments) -> Assist {
    let step = |text: &str| {
        Body::Step(StepItem::made_up(
            text,
            "journalctl --user -u wireplumber --since 19:30 --no-pager",
        ))
    };
    let looked = || {
        [
            step("Read what sysman found"),
            step("Looked at what was updated today"),
            step("Compared the versions that are running"),
            words(FOUND),
        ]
    };
    let ended = |notice: Notice, said: Option<&str>| {
        ending(Some(Notice {
            details: said.map(str::to_owned),
            ..notice
        }))
    };
    let mut items = vec![Body::Sent {
        text: first.to_owned(),
        by_user: true,
        attached: names(attached),
    }];
    let begun = !matches!(scene, "starting" | "signin" | "network" | "silent");
    items.extend(looked().into_iter().filter(|_| begun));
    let mut state = State::Idle;
    match scene {
        "starting" => state = State::Starting,
        "idle" => {}
        "signin" => {
            let notice = words::not_signed_in(MARLO, Some("marlo login"));
            state = ended(notice, Some("Authentication required"));
        }
        "network" => state = ending(Some(words::no_network(MARLO))),
        "silent" => {
            let took = Trouble::Silent(Duration::from_secs(180));
            state = ending(Some(words::notice(&took, MARLO)));
        }
        "ended" => state = ending(None),
        "crash" | "left" => {
            let mut closed = command("pw-play /usr/share/sounds/freedesktop/stereo/bell.oga", None);
            closed.state = CardState::Closed;
            items.push(Body::Card(closed));
            let said = "marlo: the answer was longer than 65536 parts, giving up";
            state = ended(
                Notice::new(
                    format!("{MARLO} ended unexpectedly"),
                    "What was found so far stays here. You can start again.",
                ),
                Some(said),
            );
            if let State::Ended(ending) = &mut state {
                ending.gone = scene != "left";
            }
        }
        "limit" => items.push(Body::Notice(
            Notice::new(
                format!("{MARLO} reached a limit of its own"),
                "Write “go on” if you want it to continue.",
            )
            .about(Matter::Limit),
        )),
        "refused" => items.push(Body::Notice(Notice::new(
            format!("{MARLO} does not want to answer this"),
            "It may help to ask in other words.",
        ))),
        "many" => {
            for n in 0..125 {
                items.push(step(&format!("Looked at part {n} of the log")));
                items.push(words(&format!("{n}. {FOUND}")));
                let mut done = command(STARTS, None);
                (done.id, done.state) = (n + 100, CardState::Allowed);
                items.push(Body::Card(done));
                items.push(Body::Sent {
                    text: "And after that?".into(),
                    by_user: true,
                    attached: vec![],
                });
            }
            items.push(Body::Card(command(STARTS, Some("Starts the sound programs again."))));
        }
        "answered" => {
            items.push(Body::Card(command(COPIES, None)));
            let cards = [
                (STARTS, CardState::Allowed),
                ("systemctl --user enable wireplumber.service", CardState::AllowedAlways),
                ("rm -r ~/.local/state/wireplumber", CardState::Refused),
            ];
            for (n, (text, state)) in cards.into_iter().enumerate() {
                let mut card = command(text, None);
                (card.id, card.state) = (n as u64 + 1, state);
                items.insert(items.len() - 1, Body::Card(card));
            }
            if let Some(Body::Card(last)) = items.last_mut() {
                (last.id, last.state) = (9, CardState::Closed);
            }
        }
        "files" | "no-pictures" | "files-reading" | "files-refused" | "files-many" | "files-sent" => {
            let mut done = command(STARTS, None);
            done.state = CardState::Allowed;
            items.push(Body::Card(done));
            items.push(step("Looked at both programs again"));
            items.push(words(
                "Both now run in the new version and have not stopped since. Do you hear something?",
            ));
            let said = |text: &str, attached| Body::Sent {
                text: text.into(),
                by_user: true,
                attached,
            };
            items.push(said("No, still nothing. The headset is silent too", vec![]));
            items.push(step("Looked at where the sound goes, and at the headset"));
            items.push(words(HEADSET));
            if scene == "files-sent" {
                let mut all = Attachments::default();
                let fit = files().into_iter().all(|file| all.add(file).is_ok());
                debug_assert!(fit);
                let text = "This is what the settings show, and what the headset's program wrote";
                items.push(said(text, names(&all)));
                items.push(step("Read what the headset's program wrote"));
                items.push(words(
                    "The settings show “No output device”. The headset's program connects it a second time, as output 3.",
                ));
            }
        }
        "formatted" => items.extend([step("Read the notes of the new version"), words(ANSWER)]),
        "writing" => {
            items.push(words(&ANSWER[..ANSWER.find("**before**").map_or(0, |at| at + 6)]));
            state = State::Working;
        }
        "turns" => {
            for n in 0..200 {
                items.push(Body::Sent {
                    text: format!("And what about part {n}?"),
                    by_user: true,
                    attached: vec![],
                });
                items.push(step(&format!("Looked at part {n} of the log")));
                items.push(words(if n % 10 == 0 { ANSWER } else { FOUND }));
            }
        }
        "book" => items.push(words(&ANSWER.repeat(100_000 / ANSWER.len() + 1))),
        "running" => {
            let mut card = command(COPIES, None);
            card.state = CardState::Allowed;
            items.push(Body::Card(card));
            let mut runs = StepItem::made_up("Running a command", COPIES);
            (runs.state, runs.output) = (Step::Running, String::new());
            items.push(Body::Step(runs));
        }
        _ => items.extend(waiting(scene).into_iter().map(Body::Card)),
    }
    assist(items, state)
}

fn waiting(scene: &str) -> Vec<Card> {
    let change = || {
        let speakers = |name: &str| SPEAKERS.replace("NAME", name);
        file(
            Some(speakers("alsa_output.pci-0000_00_1f.3.analog-stereo")),
            speakers("alsa_output.pci-0000_00_1f.3-platform-skl_hda_dsp_generic.HiFi__Speaker__sink"),
        )
    };
    match scene {
        "command" => vec![command(
            COPIES,
            Some("Copies your sound settings to Documents, then lists which of them changed since the update."),
        )],
        "always" => vec![Card {
            always: vec!["Always allow systemctl --user".into()],
            ..command(
                "systemctl --user enable --now wireplumber.service",
                Some("Makes the sound program start with your desktop again."),
            )
        }],
        "rights" => vec![command(
            "pkexec dnf downgrade wireplumber",
            Some("Goes back to the version from before today's update."),
        )],
        "secret" => vec![Card {
            why: Some("This reads ~/.config/marlo/.env, which can hold passwords or keys.".into()),
            ..command(
                "cat ~/.config/marlo/.env",
                Some("Looks which sound server your player is told to use."),
            )
        }],
        "critical" => {
            let text = "systemctl reboot";
            vec![Card {
                critical: critical::of_command(&shell::read(text)),
                ..command(text, Some("Starts the computer with the new kernel."))
            }]
        }
        "file" => vec![change()],
        "told" => vec![Card {
            what: Arc::new(What::Told {
                title: "Create an issue".into(),
                input: Some("{\n  \"project\": \"wireplumber\",\n  \"title\": \"No sound after the update\"\n}".into()),
                files: vec![],
                changes: vec![],
            }),
            ..command("", Some("Tells the makers of the sound program about it."))
        }],
        "large" => {
            let old: String = (0..3000).map(|n| format!("rule {n} = keep\n")).collect();
            vec![file(Some(old.clone()), old.replace("7 = keep", "7 = drop"))]
        }
        "long" => {
            let lines = (1..=60).map(|n| format!("cp ~/.config/pipewire/part-{n}.conf ~/Documents/part-{n}.conf"));
            vec![command(
                &lines.collect::<Vec<_>>().join("\n"),
                Some("Copies each of your sound settings to Documents."),
            )]
        }
        "several" => (0..3)
            .map(|n| Card {
                id: n,
                ..command(STARTS, Some("Starts the sound programs again."))
            })
            .collect(),
        _ => vec![command(
            STARTS,
            Some("Starts the sound programs again. A call may drop."),
        )],
    }
}

fn assist(items: Vec<Body>, state: State) -> Assist {
    let (teller, news) = mpsc::sync_channel(1);
    let mut assist = Assist {
        name: MARLO.into(),
        state,
        items: VecDeque::new(),
        left_out: false,
        next_key: 0,
        talk: None,
        closed: Arc::default(),
        news,
        teller,
        first: None,
        ahead: VecDeque::new(),
        returned: vec![],
        stopped: false,
        untold: vec![],
        about: Start::Words(String::new()),
        look: |_, _| Answer::default(),
        looking: None,
    };
    for mut body in items {
        if let Body::Card(card) = &mut body
            && card.state != CardState::Open
        {
            card.mask = Mask::Done;
        }
        assist.push(body);
    }
    assist
}

fn ending(notice: Option<Notice>) -> State {
    State::Ended(Ending { notice, gone: true })
}

fn words(text: &str) -> Body {
    Body::Words(Words {
        text: text.into(),
        sure: text.len(),
        paragraph: 0,
    })
}

fn command(text: &str, note: Option<&str>) -> Card {
    Card {
        id: 7,
        note: note.map(str::to_owned),
        what: Arc::new(What::Command {
            text: text.into(),
            lines: text.lines().count(),
            input: None,
        }),
        why: None,
        critical: None,
        once: true,
        always: vec![],
        state: CardState::Open,
        step: String::new(),
        mask: Mask::No,
    }
}

fn file(before: Option<String>, after: String) -> Card {
    Card {
        what: Arc::new(What::Files(vec![FileChange {
            file: "~/.config/wireplumber/wireplumber.conf.d/51-speakers.conf".into(),
            before,
            after,
        }])),
        ..command(
            "",
            Some("Your speakers were set to a name that the new version no longer uses."),
        )
    }
}

impl StepItem {
    fn made_up(text: &str, command: &str) -> Self {
        Self {
            id: text.into(),
            text: text.into(),
            state: Step::Done,
            title: text.into(),
            command: Some(command.into()),
            files: vec![],
            changes: vec![],
            input: None,
            output: "19:38:40 pipewire answers as version 1.4.9, need 1.6".into(),
        }
    }
}
