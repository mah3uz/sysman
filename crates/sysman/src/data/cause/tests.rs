use std::collections::BTreeMap;

use serde::Deserialize;
use toml::{Table, Value};

use super::facts::*;
use super::*;
use crate::data::changes::{self, Change, Changes, Kind, PackageChange, Role, When};

const NOW_US: u64 = 1_760_000_000_000_000;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Case {
    words: Option<String>,
    thing: Option<String>,
    program: Option<String>,
    moment_us: Option<u64>,
    cores: u32,
    unit: Vec<UnitFact>,
    device: Vec<DeviceFact>,
    sound_output: Option<DeviceFact>,
    process: Vec<ProcessFact>,
    volume: Vec<VolumeFact>,
    measure: Vec<FixtureMeasure>,
    #[serde(default)]
    log: Vec<Line>,
    #[serde(default)]
    change: Vec<FixtureChange>,
    #[serde(default)]
    holder: Vec<FixtureHolder>,
    start_up: StartUp,
    #[serde(default)]
    about: Vec<String>,
    restart_needed: Option<Vec<String>>,
    #[serde(default)]
    no_program_traffic: bool,
    #[serde(default)]
    unread: BTreeMap<String, String>,
    no_area: Option<String>,
    expect: Expect,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FixtureMeasure {
    of: String,
    what: What,
    label: String,
    now: f64,
    usual: Option<Usual>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FixtureChange {
    at_us: u64,
    kind: String,
    name: String,
    before: Option<String>,
    after: Option<String>,
    role: Option<String>,
    device: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FixtureHolder {
    node: String,
    pid: u32,
    name: String,
}

#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
struct Expect {
    outcome: Option<String>,
    present: Vec<String>,
    thing: Option<String>,
    sure: Option<String>,
    says: Vec<String>,
    why: Vec<String>,
    results: Vec<String>,
    evidence: Vec<String>,
    tries: Vec<String>,
    unread: Vec<String>,
    outside: Vec<String>,
    looked_at: Vec<String>,
    about: Vec<String>,
    not_about: Vec<String>,
    not_blamed: Vec<String>,
    at_most: Option<usize>,
}

fn thing(text: &str) -> Thing {
    let (kind, name) = text.split_once(':').unwrap_or((text, ""));
    let name = name.to_owned();
    match kind {
        "computer" => Thing::Computer,
        "system" | "user" => Thing::Unit {
            name,
            user: kind == "user",
        },
        "program" => Thing::Program(name),
        "device" => Thing::Device(name),
        "mount" => Thing::Mount(name),
        "process" => Thing::Process {
            pid: name.parse().unwrap(),
            start_time: 0,
        },
        other => panic!("no such thing: {other}"),
    }
}

fn seconds(ago: &str) -> u64 {
    let mut total = 0;
    let mut number = 0;
    for c in ago.chars() {
        match c {
            '0'..='9' => number = number * 10 + u64::from(c as u8 - b'0'),
            _ => {
                total += number
                    * [('s', 1), ('m', 60), ('h', 3600), ('d', 86400)]
                        .iter()
                        .find(|u| u.0 == c)
                        .unwrap()
                        .1;
                number = 0;
            }
        }
    }
    total
}

fn resolve_times(value: &mut Value) {
    match value {
        Value::Array(items) => items.iter_mut().for_each(resolve_times),
        Value::Table(table) => {
            for key in table.keys().cloned().collect::<Vec<_>>() {
                if let Some(stem) = key.strip_suffix("_ago") {
                    let ago = table.remove(&key).unwrap();
                    let us = NOW_US - seconds(ago.as_str().unwrap()) * 1_000_000;
                    table.insert(format!("{stem}_us"), Value::Integer(us as i64));
                } else {
                    resolve_times(table.get_mut(&key).unwrap());
                }
            }
        }
        _ => {}
    }
}

fn key(list: &str, item: &Value) -> Option<String> {
    let text = |k: &str| item.get(k).map(|v| v.to_string().trim_matches('"').to_owned());
    match list {
        "unit" => {
            let user = item.get("user").and_then(Value::as_bool) == Some(true);
            Some(format!("{}:{}", if user { "user" } else { "system" }, text("name")?))
        }
        "device" => Some(format!("device:{}", text("id")?)),
        "process" => Some(format!("process:{}", text("pid")?)),
        "volume" => Some(format!("mount:{}", text("mount")?)),
        "measure" => Some(format!("{}/{}", text("of")?, text("what")?)),
        _ => None,
    }
}

fn case(text: &str) -> Case {
    let mut own: Table = toml::from_str(text).unwrap();
    let mut machine: Table = toml::from_str(match own.remove("machine").as_ref().and_then(Value::as_str) {
        Some("server") => include_str!("machines/server.toml"),
        _ => include_str!("machines/desktop.toml"),
    })
    .unwrap();
    let without = own
        .remove("without")
        .map_or_else(Vec::new, |w| w.as_array().unwrap().clone());
    for (list, items) in &mut machine {
        let Some(items) = items.as_array_mut() else {
            continue;
        };
        let replaced: Vec<_> = own
            .get(list)
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .map(|i| key(list, i))
            .collect();
        items.retain(|i| {
            let k = key(list, i);
            k.is_none() || (!replaced.contains(&k) && !without.iter().any(|w| w.as_str() == k.as_deref()))
        });
    }
    for (name, value) in own {
        match (machine.get_mut(&name), value) {
            (Some(Value::Array(there)), Value::Array(more)) => there.extend(more),
            (Some(Value::Table(there)), Value::Table(more)) if name == "unread" => there.extend(more),
            (_, value) => drop(machine.insert(name, value)),
        }
    }
    let mut all = Value::Table(machine);
    resolve_times(&mut all);
    all.try_into().unwrap()
}

impl Case {
    fn read<T>(&self, source: &str, value: T) -> Read<T> {
        self.unread.get(source).map_or(Ok(value), |why| Err(why.clone()))
    }

    fn start(&self) -> Start {
        let at = |thing| Start::Thing { thing, at_us: None };
        match (&self.words, &self.thing, &self.program, self.moment_us) {
            (Some(words), ..) => Start::Words(words.clone()),
            (_, Some(t), ..) => at(thing(t)),
            (_, _, Some(p), _) => at(Thing::Program(p.clone())),
            (.., Some(us)) => Start::Moment(us),
            _ => panic!("the case asks nothing"),
        }
    }
}

struct Fixture(Case);

impl Machine for Fixture {
    fn now_us(&self) -> u64 {
        NOW_US
    }

    fn cores(&self) -> u32 {
        self.0.cores
    }

    fn units(&self, user: bool) -> Read<Vec<UnitFact>> {
        let source = if user { "user_units" } else { "system_units" };
        self.0
            .read(source, self.0.unit.iter().filter(|u| u.user == user).cloned().collect())
    }

    fn unit(&self, name: &str, user: bool) -> Read<UnitFact> {
        self.units(user)?
            .into_iter()
            .find(|u| u.name == name)
            .ok_or_else(|| "gone".into())
    }

    fn processes(&self) -> (Vec<ProcessFact>, Option<String>) {
        let mut rows = self.0.process.clone();
        let hidden = self.0.no_program_traffic;
        for p in rows.iter_mut().filter(|_| hidden) {
            p.net_bps = None;
        }
        (
            rows,
            hidden.then(|| "What each program sends and receives needs the helper".into()),
        )
    }

    fn devices(&self) -> Read<Vec<DeviceFact>> {
        self.0.read("hardware", self.0.device.clone())
    }

    fn sound_output(&self) -> Read<Option<DeviceFact>> {
        self.0.read("sound", self.0.sound_output.clone())
    }

    fn volumes(&self) -> Read<Vec<VolumeFact>> {
        self.0.read("disks", self.0.volume.clone())
    }

    fn measures(&self) -> (Vec<Measure>, Option<String>) {
        let known = !self.0.unread.contains_key("history");
        let all = self.0.measure.iter().filter(|m| !m.of.starts_with("program:"));
        let measures = all.map(|m| Measure {
            thing: thing(&m.of),
            what: m.what,
            label: m.label.clone(),
            now: m.now,
            usual: m.usual.filter(|_| known),
        });
        (measures.collect(), self.0.unread.get("history").cloned())
    }

    fn usual_of_program(&self, name: &str, what: What) -> Read<Option<Usual>> {
        let of = format!("program:{name}");
        let found = self.0.measure.iter().find(|m| m.of == of && m.what == what);
        self.0.read("history", found.and_then(|m| m.usual))
    }

    fn restart_needed(&self) -> Option<Vec<String>> {
        self.0.restart_needed.clone()
    }

    fn log(&self, from_us: u64, to_us: u64, _: Stop, each: &mut dyn FnMut(Line)) -> Read<LogEnd> {
        let mut lines: Vec<&Line> = self
            .0
            .log
            .iter()
            .filter(|l| (from_us..=to_us).contains(&l.t_us))
            .collect();
        lines.sort_by_key(|l| std::cmp::Reverse(l.t_us));
        self.0.read("log", ())?;
        lines.into_iter().cloned().for_each(each);
        Ok(LogEnd {
            reached_us: from_us,
            unread: None,
        })
    }

    fn changes(&self, from_us: u64, to_us: u64, _: Stop) -> Changes {
        let kind = |k: &str| match k {
            "upgraded" => Kind::Package(PackageChange::Upgraded),
            "device_lost" => Kind::DeviceLost,
            other => panic!("no such change: {other}"),
        };
        let role = |r: &str| match r {
            "kernel" => Role::Kernel,
            "graphics" => Role::Graphics,
            other => panic!("no such role: {other}"),
        };
        let within = self.0.change.iter().filter(|c| (from_us..=to_us).contains(&c.at_us));
        Changes {
            changes: within
                .map(|c| Change {
                    when: When::at(c.at_us),
                    kind: kind(&c.kind),
                    name: c.name.clone(),
                    before: c.before.clone(),
                    after: c.after.clone(),
                    role: c.role.as_deref().map(role),
                    touches: c.device.iter().map(|d| changes::Thing::Device(d.clone())).collect(),
                    more: 0,
                    with_packages: false,
                    source: changes::Source::Journal,
                })
                .collect(),
            ..Changes::default()
        }
    }

    fn start_up(&self) -> Read<StartUp> {
        self.0.read("start_up", self.0.start_up.clone())
    }

    fn holders(&self, node: &str, _: Stop) -> Read<Vec<Holder>> {
        let of = self.0.holder.iter().filter(|h| h.node == node);
        Ok(of
            .map(|h| Holder {
                pid: h.pid,
                name: h.name.clone(),
            })
            .collect())
    }

    fn about(&self, _: u32, _: u64) -> Vec<String> {
        self.0.about.clone()
    }
}

fn tries(cause: &Cause) -> String {
    let texts = cause.tries.iter().map(|t| match t {
        Try::Act { action, says } => match action {
            Action::Restart(id) => format!("restart:{} {says}", id.name),
            Action::Start(id) => format!("start:{} {says}", id.name),
            Action::End { pid, .. } => format!("end:{pid} {says}"),
        },
        Try::Copy { command, says } => format!("{command} {says}"),
        Try::Say(says) => says.clone(),
    });
    texts.collect::<Vec<_>>().join("\n")
}

fn ask(case: Case, areas: &Areas) -> Answer {
    let start = case.start();
    find_with(
        Arc::new(Fixture(case)),
        areas,
        &start,
        &AtomicBool::new(false),
        &mut |_| {},
    )
}

fn check(name: &str, text: &str, areas: &Areas, whole: bool) -> Result<(), String> {
    let mut asked = case(text);
    let expect = std::mem::take(&mut asked.expect);
    if !whole && asked.no_area.is_some() {
        return Ok(());
    }
    let answer = ask(asked, areas);
    let fail = |what: String| Err(format!("{name}: {what}\n{answer:#?}"));
    let outcome = match &answer.outcome {
        Outcome::Found => "found",
        Outcome::NothingUnusual => "nothing",
        Outcome::NotPresent(_) => "not_present",
        Outcome::NotKnown(_) => "not_known",
    };
    let expected = expect.outcome.as_deref().unwrap_or("found");
    if outcome != expected {
        return fail(format!("the outcome is {outcome}, not {expected}"));
    }
    for n in &expect.not_blamed {
        if answer.causes.iter().any(|c| c.thing == thing(n)) {
            return fail(format!("{n} is blamed without a reason"));
        }
    }
    let has = |what: &str, text: &str, parts: &[String]| {
        let missing = parts.iter().find(|p| !text.to_lowercase().contains(&p.to_lowercase()));
        missing.map_or(Ok(()), |p| Err(format!("{name}: {what} lacks {p:?}\n{answer:#?}")))
    };
    if let Outcome::NotPresent(w) | Outcome::NotKnown(w) = &answer.outcome {
        has("what is missing", w, &expect.present)?;
    }
    if answer.causes.len() > expect.at_most.unwrap_or(3) {
        return fail("too many causes".into());
    }
    has("about", &answer.about.join("\n"), &expect.about)?;
    if let Some(n) = expect.not_about.iter().find(|n| answer.about.join("\n").contains(*n)) {
        return fail(format!("{n} is told without having been asked for"));
    }
    let unread: Vec<_> = answer.unread.iter().map(|u| format!("{:?}", u.source)).collect();
    let names: Vec<_> = expect
        .unread
        .iter()
        .map(|u| u.replace("_units", "services").replace('_', ""))
        .collect();
    has("what could not be read", &unread.join("\n"), &names)?;
    for l in &expect.looked_at {
        if !answer.looked_at.iter().any(|x| x.thing == thing(l)) {
            return fail(format!("{l} was not looked at"));
        }
    }
    let Some(first) = answer.causes.first() else {
        let outside = if whole { &expect.outside[..] } else { &[] };
        return has("outside", &answer.outside.join("\n"), outside);
    };
    if expect.thing.as_deref().map(thing).as_ref() != Some(&first.thing) {
        return fail("another thing comes first".into());
    }
    has("the sentence", &first.sentence, &expect.says)?;
    has("the reasons", &first.why.join("\n"), &expect.why)?;
    has("the results", &first.results.join("\n"), &expect.results)?;
    let evidence: Vec<_> = first.evidence.iter().map(|e| e.text.as_str()).collect();
    has("the evidence", &evidence.join("\n"), &expect.evidence)?;
    if whole {
        has(
            "sureness",
            &format!("{:?}", first.sure),
            &expect.sure.into_iter().collect::<Vec<_>>(),
        )?;
        has("what to try", &tries(first), &expect.tries)?;
        has("outside", &answer.outside.join("\n"), &expect.outside)?;
    }
    Ok(())
}

macro_rules! cases {
    ($($name:ident,)*) => {
        const CASES: &[(&str, &str)] = &[$((stringify!($name), include_str!(concat!("cases/", stringify!($name), ".toml")))),*];
        mod asked {
            use super::*;
            $(#[test]
            fn $name() {
                let text = include_str!(concat!("cases/", stringify!($name), ".toml"));
                check(stringify!($name), text, &Areas::built_in(), true).unwrap_or_else(|e| panic!("{e}"));
            })*
        }
    };
}

cases! {
    a_service_the_log_names_only_in_a_message_written_by_another_program,
    a_word_no_thing_here_has,
    it_just_happened_a_disk_was_unplugged,
    it_just_happened_and_only_an_old_fault_is_known,
    no_bluetooth_because_it_is_switched_off,
    no_bluetooth_because_its_service_is_not_running,
    no_bluetooth_in_a_computer_without_an_adapter,
    no_sound_and_nothing_is_wrong_on_the_computer,
    no_sound_and_the_log_could_not_be_read,
    no_sound_and_the_output_is_muted,
    no_sound_because_the_sound_service_stopped_with_an_error,
    no_sound_on_a_server_that_has_no_sound_card,
    no_sound_since_an_update_replaced_the_running_kernel,
    no_sound_where_another_sound_system_is_used,
    the_bluetooth_adapter_went_away_yesterday,
    the_network_link_is_slower_than_it_used_to_be,
    the_printer_nobody_wrote_a_file_for_does_not_print,
    the_screen_goes_black_with_a_message_never_seen_before,
    the_vpn_does_not_connect_because_what_it_needs_failed,
    the_webcam_does_not_work_because_a_program_holds_it,
    the_web_shop_on_a_server_is_down_because_its_database_ran_out_of_memory,
    websites_do_not_open_because_names_are_not_looked_up,
    what_changed_since_yesterday,
    what_fills_the_disk,
    what_is_this_program_and_do_i_need_it,
    what_uses_the_internet,
    what_uses_the_internet_when_programs_cannot_be_counted,
    why_did_start_up_take_long_when_it_was_as_usual,
    why_did_start_up_take_so_long,
    why_did_the_editor_close_when_memory_ran_out,
    why_did_the_game_close,
    why_does_this_app_not_open_since_its_update,
    why_is_it_slow_and_there_is_no_history_to_compare_with,
    why_is_it_slow_now_when_memory_ran_out,
    why_is_it_slow_now_when_nothing_is_unusual,
    why_is_it_slow_now_when_one_program_takes_the_processor,
    why_is_the_battery_draining_so_fast,
    why_is_the_fan_loud,
    wifi_is_slow_because_the_signal_is_weaker_than_usual,
}

#[test]
fn the_same_questions_get_a_useful_answer_when_no_area_file_exists() {
    let failed: Vec<String> = CASES
        .iter()
        .filter_map(|(name, text)| check(name, text, &Areas::default(), false).err())
        .collect();
    assert!(failed.is_empty(), "{}", failed.join("\n\n"));
    let lost = CASES.iter().filter(|(_, text)| case(text).no_area.is_some()).count();
    assert!(
        lost <= 1,
        "{lost} questions lean on an area file; the method itself must answer them"
    );
}

#[test]
#[ignore = "reads this machine's services, hardware, history and journal"]
fn real_answer() {
    let text = std::env::var("ASK").unwrap_or_else(|_| "no sound".into());
    let start = match text.split_once('=') {
        Some(("thing", t)) => Start::Thing {
            thing: thing(t),
            at_us: None,
        },
        Some(("ago", s)) => Start::Moment(crate::data::logs::now_us() - seconds(s) * 1_000_000),
        _ => Start::Words(text.clone()),
    };
    let began = Instant::now();
    let answer = find(&start, &AtomicBool::new(false), &mut |a| {
        println!("{:?}: {:?}, {} causes, reading {:?}", began.elapsed(), a.outcome, a.causes.len(), a.reading);
    });
    println!("{:?} in all\n{answer:#?}", began.elapsed());
}
