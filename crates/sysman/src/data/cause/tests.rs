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
    unit: Option<String>,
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

fn touches(c: &FixtureChange) -> Vec<changes::Thing> {
    let device = c.device.iter().map(|d| changes::Thing::Device(d.clone()));
    let unit = c.unit.iter().map(|u| changes::Thing::Unit {
        name: u.clone(),
        user: false,
    });
    device.chain(unit).collect()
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
            "began_failing" => Kind::BeganFailing,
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
                    touches: touches(c),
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
        Outcome::NotRead(_) => "not_read",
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
    if let Outcome::NotPresent(w) | Outcome::NotKnown(w) | Outcome::NotRead(w) = &answer.outcome {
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
    it_just_happened_and_what_was_always_so_is_not_blamed,
    what_is_wrong_with_this_computer_when_bluetooth_was_switched_off_on_purpose,
    a_service_that_is_only_named_and_not_installed,
    a_service_that_runs_once_and_ended_is_not_called_broken,
    why_is_it_slow_now_while_a_program_does_its_usual_heavy_work,
    no_sound_when_the_hardware_could_not_be_read,
    what_is_wrong_with_this_computer_when_three_services_report_one_fault,
    it_just_happened_and_a_service_failed_but_runs_again,
    wifi_is_not_blamed_for_what_the_firewall_logs,
    a_crash_of_a_program_with_a_hostile_name,
    slow_network_and_nothing_is_unusual,
    what_is_wrong_with_this_computer_when_a_service_failed_for_weeks,
    what_is_wrong_with_this_computer_when_a_service_began_to_fail_today,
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

fn fixture(name: &str) -> Case {
    case(CASES.iter().find(|c| c.0 == name).unwrap().1)
}

#[test]
fn a_name_from_the_log_or_a_unit_file_never_becomes_part_of_a_command() {
    let areas = Areas::built_in();
    for (name, text) in CASES {
        for broad in [false, true] {
            let mut asked = case(text);
            if broad {
                (asked.words, asked.thing, asked.program) = (None, Some("computer".into()), None);
            }
            for t in ask(asked, &areas).causes.iter().flat_map(|c| &c.tries) {
                if let Try::Copy { command, .. } = t {
                    let odd = command.contains(['$', ';', '`', '|', '&', '#', '(', '\n', '\'', '"', '\\']);
                    assert!(!odd, "{name}: {command:?} would run more than it says");
                }
            }
        }
    }
    let mut hostile = fixture("a_crash_of_a_program_with_a_hostile_name");
    (hostile.words, hostile.thing) = (None, Some("system:x$(reboot).service".into()));
    let answer = ask(hostile, &areas);
    assert_eq!(answer.causes.len(), 1, "{answer:#?}");
    assert!(
        answer.causes[0].tries.is_empty(),
        "no command can be offered for it: {answer:#?}"
    );
}

#[test]
fn sysman_only_offers_to_act_on_what_belongs_to_the_user() {
    let areas = Areas::built_in();
    for (name, text) in CASES {
        let own: Vec<(u32, bool)> = case(text).process.iter().map(|p| (p.pid, p.mine)).collect();
        for t in ask(case(text), &areas).causes.iter().flat_map(|c| &c.tries) {
            let Try::Act { action, .. } = t else { continue };
            match action {
                Action::Restart(id) | Action::Start(id) => assert!(id.user, "{name}: {id:?} needs an administrator"),
                Action::End { pid, .. } => assert!(own.contains(&(*pid, true)), "{name}: {pid} is another user's"),
            }
        }
    }
    let changed = |change: fn(&mut ProcessFact)| {
        let mut other = fixture("why_is_it_slow_now_when_one_program_takes_the_processor");
        other.process.iter_mut().for_each(change);
        ask(other, &areas).causes.remove(0).tries
    };
    let acts = |tries: &[Try]| tries.iter().any(|t| matches!(t, Try::Act { .. }));
    assert!(acts(&changed(|_| {})));
    assert!(!acts(&changed(|p| p.mine = false)));
    let desktop = changed(|p| p.unit = Some("session-2.scope".into()));
    assert!(!acts(&desktop), "ending it could end the whole session: {desktop:?}");
}

struct Slow(Fixture, Duration);

impl Machine for Slow {
    fn now_us(&self) -> u64 {
        self.0.now_us()
    }
    fn cores(&self) -> u32 {
        self.0.cores()
    }
    fn units(&self, user: bool) -> Read<Vec<UnitFact>> {
        self.0.units(user)
    }
    fn unit(&self, name: &str, user: bool) -> Read<UnitFact> {
        self.0.unit(name, user)
    }
    fn processes(&self) -> (Vec<ProcessFact>, Option<String>) {
        self.0.processes()
    }
    fn devices(&self) -> Read<Vec<DeviceFact>> {
        self.0.devices()
    }
    fn sound_output(&self) -> Read<Option<DeviceFact>> {
        self.0.sound_output()
    }
    fn volumes(&self) -> Read<Vec<VolumeFact>> {
        self.0.volumes()
    }
    fn measures(&self) -> (Vec<Measure>, Option<String>) {
        self.0.measures()
    }
    fn usual_of_program(&self, name: &str, what: What) -> Read<Option<Usual>> {
        self.0.usual_of_program(name, what)
    }
    fn restart_needed(&self) -> Option<Vec<String>> {
        self.0.restart_needed()
    }
    fn log(&self, from_us: u64, to_us: u64, stop: Stop, each: &mut dyn FnMut(Line)) -> Read<LogEnd> {
        std::thread::sleep(self.1);
        self.0.log(from_us, to_us, stop, each)
    }
    fn changes(&self, from_us: u64, to_us: u64, stop: Stop) -> Changes {
        self.0.changes(from_us, to_us, stop)
    }
    fn start_up(&self) -> Read<StartUp> {
        self.0.start_up()
    }
    fn holders(&self, node: &str, stop: Stop) -> Read<Vec<Holder>> {
        self.0.holders(node, stop)
    }
    fn about(&self, pid: u32, start_time: u64) -> Vec<String> {
        self.0.about(pid, start_time)
    }
}

#[test]
fn a_slow_source_does_not_hold_back_the_first_answer_and_is_named_as_still_being_read() {
    let case = fixture("no_sound_because_the_sound_service_stopped_with_an_error");
    let start = case.start();
    let began = Instant::now();
    let mut early = None;
    let machine = Arc::new(Slow(Fixture(case), Duration::from_millis(600)));
    let last = find_with(machine, &Areas::built_in(), &start, &AtomicBool::new(false), &mut |a| {
        early.get_or_insert((began.elapsed(), a.clone()));
    });
    let (at, first) = early.expect("an answer comes before the log was read");
    assert!(at < Duration::from_millis(500), "{at:?}");
    assert_eq!(first.outcome, Outcome::Found);
    assert!(first.reading.contains(&Source::Log), "{first:#?}");
    assert!(last.reading.is_empty() && last.read.contains(&Source::Log), "{last:#?}");
}

#[test]
fn a_stopped_search_returns_at_once_and_says_what_it_did_not_read() {
    let case = fixture("no_sound_and_nothing_is_wrong_on_the_computer");
    let start = case.start();
    let cancel = AtomicBool::new(false);
    let machine = Arc::new(Slow(Fixture(case), Duration::from_secs(5)));
    let began = Instant::now();
    let answer = find_with(machine, &Areas::built_in(), &start, &cancel, &mut |_| {
        cancel.store(true, Ordering::Relaxed)
    });
    assert!(began.elapsed() < Duration::from_secs(1), "{:?}", began.elapsed());
    assert!(answer.unread.iter().any(|u| u.source == Source::Log), "{answer:#?}");
}

#[test]
fn an_area_file_only_describes_and_one_that_asks_for_a_command_is_refused() {
    let mut areas = Areas::default();
    areas.add("a.toml", "name = 'Tablets'\nwords = ['tablet']\nrun = 'reboot'");
    assert!(areas.all.is_empty());
    assert_eq!(areas.refused.len(), 1);
    areas.add(
        "b.toml",
        r#"
        name = "Tablets"
        words = ["Tablet"]
        outside = ["Charge\u001b[31m the pen."]
    "#,
    );
    assert_eq!(areas.all.len(), 1, "{:?}", areas.refused);
    assert_eq!(areas.all[0].words, ["tablet"]);
    assert_eq!(areas.all[0].outside, ["Charge [31m the pen."]);
}

#[test]
fn a_users_area_file_replaces_the_built_in_one_of_the_same_name() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("sound.toml"),
        "name = \"Sound\"\nwords = [\"sound\"]\noutside = [\"Press the red button.\"]",
    )
    .unwrap();
    std::fs::write(dir.path().join("notes.txt"), "not an area").unwrap();
    let mut areas = Areas::built_in();
    let before = areas.all.len();
    areas.add_dir(dir.path());
    assert_eq!(areas.all.len(), before);
    assert_eq!(areas.refused, Vec::<String>::new());
    let answer = ask(fixture("no_sound_and_nothing_is_wrong_on_the_computer"), &areas);
    assert_eq!(answer.outside, ["Press the red button."]);
}

#[test]
fn nothing_is_called_unusual_when_only_minutes_of_history_exist() {
    let hour = 3_600;
    assert_eq!(live::usual(vec![5.; 500], 48, hour), None);
    assert_eq!(live::usual(vec![5.; 10], 48, 5 * 86_400), None);
    let u = live::usual((0..100).map(f64::from).collect(), 48, 5 * 86_400).unwrap();
    assert_eq!((u.low, u.typical, u.high, u.days), (5., 50., 94., 5.));
}

fn entry(fields: &[(&str, &str)]) -> journal::Entry {
    journal::Entry {
        t_us: 1,
        fields: fields.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect(),
    }
}

#[test]
fn a_program_cannot_blame_a_service_or_fake_a_crash_by_writing_so_in_the_log() {
    let crash = |uid, unit| {
        entry(&[
            ("MESSAGE_ID", journal::categories::ids::COREDUMP),
            ("MESSAGE", "Process 7 (x) dumped core"),
            ("COREDUMP_COMM", "x"),
            ("COREDUMP_PID", "7"),
            ("_UID", uid),
            ("_SYSTEMD_UNIT", unit),
            ("PRIORITY", "2"),
        ])
    };
    let kind = |e: journal::Entry| live::line_of(&e, 1000).unwrap().kind;
    assert_eq!(kind(crash("1000", "session-1.scope")), LineKind::Message);
    assert_eq!(kind(crash("0", "systemd-coredump@1.service")), LineKind::Crash);

    let claims = |pid: &str, uid: &str| {
        let e = entry(&[
            ("MESSAGE", "ssh.service: Failed"),
            ("UNIT", "ssh.service"),
            ("_PID", pid),
            ("_UID", uid),
            ("_COMM", "x"),
            ("PRIORITY", "3"),
        ]);
        live::line_of(&e, 1000).unwrap().unit
    };
    assert_eq!(claims("4242", "1000"), None);
    assert_eq!(claims("1", "0").as_deref(), Some("ssh.service"));
}

#[test]
fn the_sound_output_in_use_is_read_and_not_another_one() {
    let list = "Sink #1\n\tName: hdmi\n\tDescription: Screen\n\tMute: yes\n\tVolume: front-left: 0 / 0% / -inf dB\n\
                \nSink #2\n\tName: desk\n\tDescription: Desk speakers\n\tMute: no\n\tVolume: front-left: 26214 /  40% / -23.88 dB\n\
                \tPorts:\n\t\tout: Line Out (type: Line, priority: 100, not available)\n\tActive Port: out\n";
    let desk = live::parse_sinks("Default Sink: desk\n", list).unwrap();
    assert_eq!((desk.label.as_str(), &desk.off), ("Desk speakers", &None));
    assert_eq!(desk.down.as_deref(), Some("nothing is plugged into it"));
    let hdmi = live::parse_sinks("Default Sink: hdmi\n", list).unwrap();
    assert_eq!(hdmi.off.as_deref(), Some("it is muted"));
    let none = live::parse_sinks("Default Sink: auto_null\n", list).unwrap();
    assert!(none.off.is_some(), "a dummy output plays nothing");
    assert_eq!(live::parse_sinks("Server Name: x\n", list), None);
}

#[test]
fn only_devices_that_are_useless_without_a_driver_are_said_to_lack_one() {
    use crate::data::hardware::{Bluetooth, Inventory, PciDevice};
    let pci = |slot: &str, class: u32| PciDevice {
        slot: slot.into(),
        class,
        vendor_id: 1,
        device_id: 1,
        vendor: Some("Acme".into()),
        device: Some("Part".into()),
        class_name: Some("RAM memory".into()),
        subsystem: None,
        driver: None,
        revision: None,
        link: None,
        max_link: None,
        power_state: None,
        parent: None,
    };
    let inv = Inventory {
        pci: vec![pci("a", 0x050000), pci("b", 0x040300)],
        bluetooth: vec![Bluetooth {
            name: "hci0".into(),
            radio: Some("Off (hard blocked)".into()),
            bus: None,
            chip: None,
            connections: 0,
        }],
        ..Inventory::default()
    };
    let devices = live::devices_of(&inv, &[]);
    let needs: Vec<_> = devices
        .iter()
        .filter(|d| d.needs_driver)
        .map(|d| d.id.as_str())
        .collect();
    assert_eq!(needs, ["pci:b"]);
    let radio = devices.iter().find(|d| d.id == "bt:hci0").unwrap();
    assert!(
        radio.off.is_some() && radio.turn_on.is_none(),
        "no command lifts a hardware switch: {radio:?}"
    );
}
