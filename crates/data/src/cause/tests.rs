use serde::Deserialize;
use toml::Table;

use super::facts::*;
use super::made_up::{self, Case, Fixture, thing};
use super::*;
use crate::changes::Changes;

const NOW_US: u64 = 1_760_000_000_000_000;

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
    beside: Vec<String>,
    first_try: Option<String>,
    /// What the answer may hold nowhere.
    silent: Vec<String>,
    not_blamed: Vec<String>,
    at_most: Option<usize>,
}

fn case(text: &str) -> Case {
    made_up::case(text, NOW_US)
}

fn on(case: Case) -> Fixture {
    Fixture {
        case,
        now_us: NOW_US,
        hold: false,
    }
}

fn own(text: &str, key: &str) -> Option<toml::Value> {
    toml::from_str::<Table>(text).unwrap().remove(key)
}

fn tries(cause: &Cause) -> String {
    let texts = cause.tries.iter().map(|t| match t {
        Try::Act { action, says } => match action {
            Action::Restart(id) => format!("restart:{} {says}", id.name),
            Action::Start(id) => format!("start:{} {says}", id.name),
            Action::End { pid, .. } => format!("end:{pid} {says}"),
        },
        Try::Copy { command, says } | Try::Look { command, says } => format!("{command} {says}"),
        Try::Say(says) => says.clone(),
    });
    texts.collect::<Vec<_>>().join("\n")
}

fn ask(case: Case, areas: &Areas) -> Answer {
    let start = case.start();
    find_with(Arc::new(on(case)), areas, &start, &AtomicBool::new(false), &mut |_| {})
}

fn check(name: &str, text: &str, areas: &Areas, whole: bool) -> Result<(), String> {
    let asked = case(text);
    let expect: Expect = own(text, "expect").map_or_else(Expect::default, |e| e.try_into().unwrap());
    if !whole && own(text, "no_area").is_some() {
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
        Outcome::NotExplained => "not_explained",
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
    let beside: Vec<_> = answer.beside.iter().map(|b| b.text.as_str()).collect();
    has("what stands beside it", &beside.join("\n"), &expect.beside)?;
    let whole_text = format!("{:?}{:?}{:?}", answer.causes, answer.about, answer.beside).to_lowercase();
    let whole_text = answer
        .causes
        .iter()
        .flat_map(|c| &c.evidence)
        .fold(whole_text, |text, e| {
            // what the log holds is quoted; it must not be claimed
            text.replace(&format!("{:?}", e.text).to_lowercase(), "")
        });
    if let Some(n) = expect.silent.iter().find(|n| whole_text.contains(&n.to_lowercase())) {
        return fail(format!("{n:?} is said without a reason"));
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
        let tried = tries(first);
        has(
            "the first try",
            tried.lines().next().unwrap_or_default(),
            expect.first_try.as_slice(),
        )?;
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
    a_web_server_does_not_start_because_another_holds_its_port,
    a_mail_server_may_not_read_its_key,
    a_service_misses_a_file_its_package_brings,
    a_service_whose_program_is_not_there,
    a_service_fails_since_an_update_of_its_package,
    a_service_is_held_back_by_one_it_needs,
    a_service_speaks_another_language,
    a_stranger_writes_a_reason_into_the_log_of_a_service_that_crashed,
    a_service_did_not_find_a_file_that_is_there_now,
    a_task_at_start_up_fails_every_time_and_nothing_needs_it,
    a_line_of_the_log_that_names_a_port,
    a_line_of_the_log_nobody_knows,
    a_line_of_the_log_and_another_service_that_failed_then,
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
    why_did_the_computer_turn_off_by_itself,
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
    let lost = CASES.iter().filter(|(_, text)| own(text, "no_area").is_some()).count();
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
                if let Try::Copy { command, .. } | Try::Look { command, .. } = t {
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

#[test]
fn the_way_from_the_question_to_the_cause_can_be_shown() {
    let chain = |name| {
        let answer = ask(fixture(name), &Areas::built_in());
        let things: Vec<String> = answer.causes[0].chain.iter().map(|l| l.label.clone()).collect();
        things
    };
    let vpn = chain("the_vpn_does_not_connect_because_what_it_needs_failed");
    assert!(
        vpn.len() >= 2,
        "a failure elsewhere needs a word on what it has to do with this: {vpn:?}"
    );
    let web = chain("what_is_wrong_with_this_computer_when_three_services_report_one_fault");
    assert!(
        !web.contains(&"This computer".to_owned()),
        "that everything is part of it says nothing: {web:?}"
    );
}

#[test]
fn the_whole_computer_can_be_asked_about_in_words() {
    for words in [
        "What is wrong with this computer?",
        "something is wrong",
        "is anything broken",
    ] {
        let mut asked = fixture("what_is_wrong_with_this_computer_when_a_service_began_to_fail_today");
        (asked.words, asked.thing) = (Some(words.into()), None);
        let answer = ask(asked, &Areas::built_in());
        let first = answer.causes.first().map(|c| c.label.as_str());
        assert_eq!(first, Some("night-copy.service"), "{words}: {answer:#?}");
    }
}

#[test]
fn a_service_that_failed_long_before_is_not_what_just_happened() {
    let mut asked = fixture("what_is_wrong_with_this_computer_when_a_service_began_to_fail_today");
    let started = asked.unit.iter().filter_map(|u| u.since_us).max().unwrap();
    let began = asked
        .change
        .iter_mut()
        .find(|c| c.name == "night-copy.service")
        .unwrap();
    began.at_us = started - 5 * 86_400_000_000;
    let world = on(asked);
    let answer = find_with(
        Arc::new(world),
        &Areas::built_in(),
        &Start::Moment(started),
        &AtomicBool::new(false),
        &mut |_| {},
    );
    assert!(answer.causes.is_empty(), "it fails at every start: {answer:#?}");
}

#[test]
fn no_service_or_program_is_blamed_for_a_computer_that_went_off() {
    for words in [
        "why did the computer turn off by itself",
        "my pc crashed",
        "there was a power cut",
        "it rebooted",
        "the laptop died",
        "what is wrong with this computer",
    ] {
        let mut asked = fixture("why_did_the_computer_turn_off_by_itself");
        asked.words = Some(words.into());
        let answer = ask(asked, &Areas::built_in());
        let first = answer.causes.first().map(|c| &c.thing);
        assert_eq!(first, Some(&Thing::Computer), "{words}: {answer:#?}");
    }
}

#[test]
fn a_password_in_the_log_is_not_shown() {
    let mut case = fixture("no_sound_because_the_sound_service_stopped_with_an_error");
    case.log.last_mut().unwrap().text = "login failed: password=hunter2".into();
    let answer = ask(case, &Areas::built_in());
    let text = format!("{answer:?}");
    assert!(text.contains("login failed") && !text.contains("hunter2"), "{text}");
}

#[test]
fn only_a_question_about_nothing_else_is_answered_by_the_list_of_changes() {
    for all in ["What changed since yesterday?", "what has changed", "changes"] {
        assert!(only_changes(all), "{all}");
    }
    for other in ["no sound since yesterday", "what changed in firefox", "it is slow", ""] {
        assert!(!only_changes(other), "{other}");
    }
}

#[test]
fn what_faults_come_from_is_told_before_what_programs_write_themselves() {
    let changes = |kind, name, source| Change {
        source,
        ..Fixture {
            case: case(&format!(
                "change = [{{ at_ago = '1h', kind = '{kind}', name = '{name}' }}]\nwords = 'x'"
            )),
            now_us: NOW_US,
            hold: false,
        }
        .changes(
            0,
            NOW_US,
            Stop {
                cancel: &AtomicBool::new(false),
                deadline: Instant::now(),
            },
        )
        .changes
        .pop()
        .unwrap()
    };
    let all = [
        changes("upgraded", "notepad", changes::Source::PacmanLog),
        changes("began_failing", "shop.service", changes::Source::Journal),
        changes("file_written", "/home/me/.config/player", changes::Source::FileTimes),
        changes("file_written", "/etc/hosts", changes::Source::FileTimes),
    ];
    let told = told(all.iter());
    let names = |part: &[&Change]| part.iter().map(|c| c.name.clone()).collect::<Vec<_>>();
    assert_eq!(names(&told.first), ["shop.service"]);
    assert_eq!(names(&told.rest), ["notepad", "/etc/hosts"]);
    assert_eq!(told.settings, 1);
}

#[test]
fn a_thing_is_only_called_gone_where_all_was_read_that_would_know_it() {
    // whoever is told that a mount or a service is gone starts to put another in its place
    let outcome = |thing: Thing, unread: &[(&str, &str)]| {
        let mut asked = fixture("what_fills_the_disk");
        asked.unread = unread.iter().map(|(k, v)| ((*k).into(), (*v).into())).collect();
        let start = Start::Thing { thing, at_us: None };
        let never = AtomicBool::new(false);
        find_with(Arc::new(on(asked)), &Areas::built_in(), &start, &never, &mut |_| {}).outcome
    };
    let unit = |user| Thing::Unit {
        name: "nosuch.service".into(),
        user,
    };
    let mount = || Thing::Mount("/mnt/nosuch".into());
    for (thing, source, other) in [
        (unit(false), "system_units", "user_units"),
        (unit(true), "user_units", "system_units"),
        (mount(), "disks", "system_units"),
    ] {
        let name = name_of(&thing);
        assert_eq!(outcome(thing.clone(), &[]), Outcome::NotPresent(name.clone()));
        assert_eq!(
            outcome(thing.clone(), &[(other, "no")]),
            Outcome::NotPresent(name.clone())
        );
        assert_eq!(outcome(thing, &[(source, "no")]), Outcome::NotRead(name));
    }
    let hung = outcome(mount(), &[("disks", "/mnt/nosuch: it took too long")]);
    assert_eq!(
        hung,
        Outcome::NotRead("/mnt/nosuch".into()),
        "the other disks were read"
    );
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
    fn volumes(&self) -> (Vec<VolumeFact>, Option<String>) {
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
    fn about(&self, pid: u32, start_time: u64) -> (Vec<String>, Vec<String>) {
        self.0.about(pid, start_time)
    }
    fn failed_run(&self, unit: &UnitFact, at_us: Option<u64>) -> Read<Option<crate::units::log::Failed>> {
        self.0.failed_run(unit, at_us)
    }
    fn path(&self, path: &str) -> PathFact {
        self.0.path(path)
    }
    fn port(&self, port: u16) -> Read<PortFact> {
        self.0.port(port)
    }
    fn package_of(&self, path: &str) -> Option<String> {
        self.0.package_of(path)
    }
    fn common(&self, line: &AskedLine, stop: Stop) -> Read<Common> {
        self.0.common(line, stop)
    }
}

#[test]
fn a_slow_source_does_not_hold_back_the_first_answer_and_is_named_as_still_being_read() {
    let case = fixture("no_sound_because_the_sound_service_stopped_with_an_error");
    let start = case.start();
    let began = Instant::now();
    let mut early = None;
    let machine = Arc::new(Slow(on(case), Duration::from_millis(600)));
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
    let machine = Arc::new(Slow(on(case), Duration::from_secs(5)));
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
    use crate::hardware::{Bluetooth, Inventory, PciDevice};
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

#[test]
fn how_a_service_ended_is_told_in_words_and_only_a_crash_is_called_one() {
    use super::failed::ended;
    let says = |result, status, step: &str| ended(result, Some(status), step);
    assert!(says("signal", libc::SIGSEGV, "").contains("crashed"));
    for (n, word) in [
        (libc::SIGKILL, "by force"),
        (libc::SIGTERM, "told to end"),
        (libc::SIGSYS, "forbid"),
    ] {
        let text = says("signal", n, "");
        assert!(text.contains(word) && !text.contains("crashed"), "{text}");
    }
    assert!(says("exit-code", 203, "ExecStart").contains("could not be run"));
    assert!(says("exit-code", 127, "ExecStart").contains("was not found"));
    assert!(says("exit-code", 217, "ExecStart").contains("user"));
    assert!(says("exit-code", 1, "ExecStartPre").contains("a command before its start ended with error 1"));
    assert!(says("oom-kill", 9, "").contains("memory"));
    assert!(says("timeout", 15, "").contains("too long"));
}

// Whoever can write to a log must not be able to write the commands sysman tells people to copy.
#[test]
fn a_file_or_package_with_an_odd_name_is_told_but_never_put_into_a_command() {
    for name in ["/etc/x;reboot", "/etc/$(reboot)", "/etc/a b", "/etc/`reboot`", "/etc/ä"] {
        let mut asked = fixture("a_mail_server_may_not_read_its_key");
        asked.path[0].path = name.into();
        asked.run[0].ended.said[0].text = format!("open \"{name}\": permission denied");
        let cause = ask(asked, &Areas::built_in()).causes.remove(0);
        let told = format!("{} {}", cause.sentence, cause.why.join(" "));
        assert!(told.contains("no permission"), "{cause:?}");
        assert!(!tries(&cause).contains("ls -ld"), "{cause:?}");
    }
    let mut asked = fixture("a_service_misses_a_file_its_package_brings");
    asked.path[0].package = Some("cups; reboot".into());
    let cause = ask(asked, &Areas::built_in()).causes.remove(0);
    assert!(!tries(&cause).contains("pacman -S"), "{cause:?}");
}

#[test]
fn a_service_that_failed_then_and_runs_now_is_told_why_and_not_to_be_restarted() {
    let mut asked = fixture("a_task_at_start_up_fails_every_time_and_nothing_needs_it");
    let unit = asked
        .unit
        .iter_mut()
        .find(|u| u.name == "measure-product.service")
        .unwrap();
    (unit.active, unit.sub, unit.result) = ("active".into(), "running".into(), Some("success".into()));
    unit.since_us = Some(NOW_US - 60_000_000);
    let cause = ask(asked, &Areas::built_in()).causes.remove(0);
    assert!(cause.sentence.contains("ended with error 1"), "{cause:?}");
    assert!(cause.why.iter().any(|w| w.contains("It runs again")), "{cause:?}");
    assert!(!tries(&cause).contains("systemctl restart"), "{cause:?}");
    assert!(tries(&cause).starts_with("Nothing has to be done now"), "{cause:?}");
}

#[test]
fn another_failure_in_the_same_minute_is_only_a_possible_cause() {
    let mut asked = fixture("a_line_of_the_log_and_another_service_that_failed_then");
    asked.line = None;
    let mut web = fixture("a_web_server_does_not_start_because_another_holds_its_port");
    asked.unit.append(&mut web.unit);
    asked.run.append(&mut web.run);
    asked.thing = web.thing;
    asked.moment_us = Some(NOW_US - 6 * 60_000_000);
    asked.change.iter_mut().for_each(|c| c.at_us = NOW_US - 6 * 60_000_000);
    let causes = ask(asked, &Areas::built_in()).causes;
    let sure = |name: &str| causes.iter().find(|c| c.label == name).map(|c| c.sure);
    assert_eq!(sure("nginx.service"), Some(Sure::Likely), "{causes:?}");
    assert_eq!(sure("backup.service"), Some(Sure::Possible), "{causes:?}");
}

#[test]
fn a_reason_is_only_very_likely_when_it_was_the_last_word_before_the_end() {
    let says = |change: fn(&mut crate::units::log::Failed)| {
        let mut asked = fixture("a_web_server_does_not_start_because_another_holds_its_port");
        change(&mut asked.run[0].ended);
        let cause = ask(asked, &Areas::built_in()).causes.remove(0);
        (cause.sentence, cause.why.join(" "))
    };
    assert!(says(|_| {}).0.contains("port 80"));
    let killed = says(|f| (f.result, f.status) = ("signal".into(), Some(15)));
    assert!(
        !killed.0.contains("port 80") && killed.1.contains("That may be why"),
        "{killed:?}"
    );
    let earlier = says(|f| f.said.iter_mut().for_each(|s| s.t_us -= 3_600_000_000));
    assert!(
        !earlier.0.contains("port 80") && !earlier.1.contains("port 80"),
        "{earlier:?}"
    );
    let other = says(|f| (f.said[1].priority, f.said[1].text) = (3, "the settings are broken".into()));
    assert!(!other.0.contains("port 80"), "a later error weighs more: {other:?}");
}

fn asked_in(start: Start) -> Answer {
    let machine = Arc::new(on(fixture("no_sound_and_nothing_is_wrong_on_the_computer")));
    find_with(
        machine,
        &Areas::built_in(),
        &start,
        &AtomicBool::new(false),
        &mut |_| {},
    )
}

// Split into words, `-phunter2` or `:hunter2@` looks like any other word, and the answer repeats what it does not know.
#[test]
fn a_secret_in_a_question_is_in_no_part_of_its_answer() {
    for question in [
        "my wifi password is hunter2",
        "I ran this: mysql -u root -phunter2",
        "$ mysql -u root -phunter2",
        "mysql -u root \\\n  -phunter2",
        "why does this fail: curl -u me:hunter2 https://nas.example",
        "password=hunter2",
        "token: hunter2abc in my nextcloud",
        "sshpass -p hunter2 ssh nas",
        "postgres://me:hunter2@db/x does not answer",
        "smb mount with username=me,password=hunter2 fails",
        "Authorization: Bearer hunter2hunter2hunter2",
        "export AWS_SECRET_ACCESS_KEY=hunter2hunter2",
        "restic -r x with --password hunter2 is slow",
        "What does this mean: login password=hunter2 failed",
    ] {
        let answer = asked_in(Start::Words(question.into()));
        let said = format!("{answer:?} {:?}", summed_up(&answer));
        assert!(!said.contains("hunter2"), "{question}: {said}");
    }
}

#[test]
fn a_question_that_only_speaks_of_a_password_is_understood_as_before() {
    for (question, unknown) in [
        ("I forgot my password", Some("forgot password")),
        ("why does my password not work", Some("password")),
        ("the password vault keepassxc", Some("password vault keepassxc")),
        ("the token of nextcloud expired", Some("token nextcloud expired")),
        ("ssh asks for a key and a passphrase", Some("ssh asks key passphrase")),
        ("no sound since I changed my password", None),
    ] {
        let start = Start::Words(question.into());
        assert_eq!(safe(&start), start, "a word was taken for a secret");
        let answer = asked_in(start);
        match unknown {
            Some(words) => assert_eq!(answer.outcome, Outcome::NotKnown(words.into()), "{question}"),
            None => assert!(
                !matches!(answer.outcome, Outcome::NotKnown(_)),
                "{question}: {answer:?}"
            ),
        }
    }
}

#[test]
fn what_a_command_printed_is_understood_but_not_said_again() {
    let words = "no sound here\nmarmalade tuesday";
    let same = |start| {
        let mut answer = asked_in(start);
        answer
            .about
            .retain(|line| !line.contains("known") && !line.contains("called"));
        (answer.outcome, answer.looked_at, answer.about)
    };
    assert_eq!(same(Start::Output(words.into())), same(Start::Words(words.into())));
    for output in [words, "marmalade tuesday", "marmalade tuesday\nit is slow"] {
        let answer = asked_in(Start::Output(output.into()));
        let said = format!("{answer:?} {:?}", summed_up(&answer));
        assert!(!said.contains("marmalade"), "{output}: {said}");
    }
}

#[test]
fn a_line_copied_from_a_terminal_can_be_asked_about() {
    let line = |text: &str| super::asked_line::of(&Start::Words(text.into()));
    let asked = line("What does this mean: Dec 31 12:23:05 arch nginx[1030]: bind() to 0.0.0.0:80 failed").unwrap();
    assert_eq!(
        (asked.source.as_str(), asked.text.as_str()),
        ("nginx", "bind() to 0.0.0.0:80 failed")
    );
    let asked = line("what does this mean? Permission denied").unwrap();
    assert_eq!((asked.source.as_str(), asked.text.as_str()), ("", "Permission denied"));
    assert_eq!(line("What does this mean"), None);
    assert_eq!(line("why is it slow"), None);
}
