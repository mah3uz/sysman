use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};
use std::io::{BufRead, BufReader, ErrorKind, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::Duration;

use gpui::{
    AnyElement, App, Context, ElementId, Entity, InteractiveElement, IntoElement, ParentElement, Role, SharedString,
    StatefulInteractiveElement, Styled, div, px,
};
use gpui_base::TestSupportExt as _;
use gpui_component::Disableable;
use jiff::Timestamp;
use jiff::tz::TimeZone;
use schema::quiet::{AppCrash, CrashState, Entry};
use serde::Deserialize;
use serde_json::{Value, json};
use toml_edit::Item;

use super::super::note_row;
use super::CollectorForm;
use crate::data::live::{self, Conn, Live};
use crate::ui::theme::{rem_px, theme};
use crate::ui::widgets::button::button;
use crate::ui::widgets::text::said;

/// The collector writes the list to the disk before it answers.
const TIMEOUT: Duration = Duration::from_secs(10);
const EMPTY: &str = "Nothing. Choose \"Don't tell me again\" on an alert and it shows here.";
const MUTED: &str = "It is in the list of muted disks above";

#[derive(Debug, Clone, PartialEq)]
enum Problem {
    NotRunning,
    TooOld,
    Failed(String),
}

#[derive(Debug, Deserialize)]
struct Answer {
    quiet: Vec<Entry>,
    app_crash: Option<AppCrash>,
}

fn ask(socket: Option<&Path>, request: &Value) -> Result<Value, Problem> {
    let mut stream = socket
        .and_then(|path| UnixStream::connect(path).ok())
        .ok_or(Problem::NotRunning)?;
    let mut line = String::new();
    stream
        .set_read_timeout(Some(TIMEOUT))
        .and_then(|()| stream.write_all(format!("{request}\n").as_bytes()))
        .and_then(|()| BufReader::new(stream).read_line(&mut line))
        .map_err(|e| match e.kind() {
            ErrorKind::BrokenPipe => Problem::NotRunning,
            ErrorKind::WouldBlock | ErrorKind::TimedOut => Problem::Failed("the collector did not answer".into()),
            _ => Problem::Failed(e.to_string()),
        })?;
    let reply: Value = serde_json::from_str(&line).map_err(|_| garbled())?;
    match reply["error"].as_str() {
        Some(e) if e.starts_with("unknown command") => Err(Problem::TooOld),
        Some(e) => Err(Problem::Failed(e.into())),
        None => Ok(reply),
    }
}

fn garbled() -> Problem {
    Problem::Failed("the collector sent an answer this version does not understand".into())
}

#[cfg(test)]
struct TestSocket(PathBuf);

#[cfg(test)]
impl gpui::Global for TestSocket {}

fn socket(_cx: &App) -> Option<PathBuf> {
    #[cfg(test)]
    if let Some(test) = _cx.try_global::<TestSocket>() {
        return Some(test.0.clone());
    }
    live::socket_path()
}

/// What the collector holds back and says of crashes; it lives as long as the Alerts tab is shown.
pub struct QuietList {
    socket: Option<PathBuf>,
    conn: Conn,
    read: Option<Result<Answer, Problem>>,
    /// Only the newest request's answer counts, so an older one cannot bring back what was just undone.
    asked: u64,
    undoing: HashSet<u64>,
    errors: HashMap<u64, SharedString>,
}

impl QuietList {
    pub fn new(live: &Entity<Live>, cx: &mut Context<Self>) -> Self {
        cx.observe(live, |this: &mut Self, live, cx| {
            let conn = live.read(cx).conn;
            if std::mem::replace(&mut this.conn, conn) != conn && conn == Conn::Connected {
                this.refresh(cx);
            }
        })
        .detach();
        let mut this = Self {
            socket: socket(cx),
            conn: live.read(cx).conn,
            read: None,
            asked: 0,
            undoing: HashSet::new(),
            errors: HashMap::new(),
        };
        this.refresh(cx);
        this
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        self.asked += 1;
        let (asked, socket) = (self.asked, self.socket.clone());
        let task = cx.background_executor().spawn(async move {
            let reply = ask(socket.as_deref(), &json!({"cmd": "quiet_list"}))?;
            serde_json::from_value::<Answer>(reply).map_err(|_| garbled())
        });
        cx.spawn(async move |this, cx| {
            let read = task.await;
            this.update(cx, |this, cx| {
                if this.asked == asked {
                    this.read = Some(read);
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    fn undo(&mut self, id: u64, cx: &mut Context<Self>) {
        if !self.undoing.insert(id) {
            return;
        }
        self.errors.remove(&id);
        cx.notify();
        let socket = self.socket.clone();
        let task = cx
            .background_executor()
            .spawn(async move { ask(socket.as_deref(), &json!({"cmd": "unquiet", "id": id})) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.undoing.remove(&id);
                let error = match result {
                    Err(Problem::Failed(e)) if !e.starts_with("nothing with the id") => {
                        Some(format!("Not undone: {}.", e.trim_end_matches('.')))
                    }
                    Err(Problem::NotRunning) => Some("Not undone: the collector is not running.".into()),
                    Err(Problem::TooOld) => Some("Not undone: the running collector is too old.".into()),
                    _ => None,
                };
                match error {
                    Some(error) => {
                        this.errors.insert(id, error.into());
                    }
                    None => {
                        if let Some(Ok(answer)) = &mut this.read {
                            answer.quiet.retain(|e| e.id != Some(id));
                        }
                        this.refresh(cx);
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn crash(&self) -> Option<&AppCrash> {
        self.read.as_ref()?.as_ref().ok()?.app_crash.as_ref()
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Setting {
    Never,
    Alone,
    Always,
}

fn setting(item: Option<&Item>) -> Setting {
    match item {
        Some(i) if i.as_bool() == Some(false) => Setting::Never,
        Some(i) if i.as_str() == Some("always") => Setting::Always,
        _ => Setting::Alone,
    }
}

/// What the button under the sentence writes.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Offer {
    Anyway,
    OnlyAlone,
}

/// Said of who else tells of crashes: by the file as it is edited here, and what the running collector found.
fn crash_line(setting: Setting, answer: Option<&AppCrash>) -> Option<(String, Option<Offer>)> {
    let answer = answer.filter(|_| setting != Setting::Never)?;
    match answer.state {
        CrashState::Off => None,
        CrashState::Unseen => {
            let why = answer.why.as_deref().map(|why| format!(": {why}")).unwrap_or_default();
            Some((format!("sysman cannot see crashes on this computer{why}."), None))
        }
        CrashState::Told | CrashState::Quiet => {
            let by = answer.by.as_deref()?;
            Some(if setting == Setting::Always {
                (format!("sysman tells you too, besides {by}."), Some(Offer::OnlyAlone))
            } else {
                let by = if by == "another program" { "Another program" } else { by };
                (
                    format!("{by} already tells you of crashes, so sysman doesn't."),
                    Some(Offer::Anyway),
                )
            })
        }
    }
}

fn lasts(e: &Entry, now: i64) -> bool {
    e.until.is_none_or(|until| until > now)
}

/// Those still in force, newest first; what the settings file mutes has no time and comes last.
fn shown(entries: &[Entry], now: i64) -> Vec<&Entry> {
    let mut shown: Vec<&Entry> = entries.iter().filter(|e| lasts(e, now)).collect();
    shown.sort_by_key(|e| Reverse(e.since));
    shown
}

fn how_long(e: &Entry, now: i64, tz: &TimeZone) -> String {
    let at = |t| Some(Timestamp::from_second(t).ok()?.to_zoned(tz.clone()));
    let mut text = if e.id.is_none() {
        MUTED.to_owned()
    } else if let Some((until, today)) = e.until.and_then(at).zip(at(now).map(|now| now.date())) {
        let day = if until.date() == today {
            "today".to_owned()
        } else if today.tomorrow().is_ok_and(|d| d == until.date()) {
            "tomorrow".to_owned()
        } else {
            until.strftime("%b %-d").to_string()
        };
        format!("Until {day}, {}", until.strftime("%H:%M"))
    } else {
        "Until you undo it".to_owned()
    };
    if e.until_restart {
        text.push_str(", or until the collector starts again");
    }
    if e.critical {
        text.push_str(" · also when it is critical");
    }
    text
}

impl CollectorForm {
    pub(super) fn crash_state(
        &self,
        list: &Entity<QuietList>,
        off: bool,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let item = self.draft().and_then(|d| d.get(&["alerts", "app_crash"]));
        let (text, offer) = crash_line(setting(item), list.read(cx).crash())?;
        let t = theme(cx);
        let control = offer.map(|offer| {
            let (id, label, value) = match offer {
                Offer::Anyway => ("crash-always", "Tell me anyway", toml_edit::Value::from("always")),
                Offer::OnlyAlone => ("crash-alone", "Only when nothing else does", true.into()),
            };
            button(id, label, cx)
                .disabled(off)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.edit(&["alerts".into(), "app_crash".into()], Some(value.clone()), cx);
                }))
        });
        Some(
            div()
                .pt(rem_px(4.))
                .flex()
                .flex_col()
                .items_start()
                .gap(rem_px(4.))
                .child(div().text_size(t.caption).child(line(text)))
                .children(control)
                .into_any_element(),
        )
    }

    pub(super) fn quiet_rows(&self, list: &Entity<QuietList>, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let state = list.read(cx);
        let entries = match &state.read {
            None => return vec![note_row("Reading…", cx)],
            Some(Err(Problem::NotRunning)) => {
                return vec![note_row("The collector is not running, so this cannot be read.", cx)];
            }
            Some(Err(Problem::TooOld)) => {
                return vec![note_row(
                    "The running collector is too old for this. Restart it, or update sysman if that does not help.",
                    cx,
                )];
            }
            Some(Err(Problem::Failed(e))) => {
                let text = format!("This could not be read: {}.", e.trim_end_matches('.'));
                return vec![quiet_note(text, cx)];
            }
            Some(Ok(answer)) => &answer.quiet,
        };
        let now = Timestamp::now().as_second();
        let tz = TimeZone::system();
        let t = theme(cx);
        let rows: Vec<AnyElement> =
            shown(entries, now)
                .into_iter()
                .enumerate()
                .map(|(i, e)| {
                    let title = SharedString::from(&e.title);
                    let undo = e.id.map(|id| {
                        let list = list.clone();
                        button(("unquiet", id), "Undo", cx)
                            .accessibility_label(format!("Undo: {title}"))
                            .disabled(state.undoing.contains(&id))
                            .on_click(move |_, _, cx| list.update(cx, |list, cx| list.undo(id, cx)))
                    });
                    div()
                        .id(("quiet", i))
                        .role(Role::Group)
                        .aria_label(title.clone())
                        .px(rem_px(12.))
                        .py(rem_px(7.))
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(rem_px(12.))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .gap(px(2.))
                                .child(div().text_size(t.panel_title).child(said(title)))
                                .child(
                                    div()
                                        .text_size(t.caption)
                                        .text_color(t.text_secondary)
                                        .font_features(t.numbers.clone())
                                        .child(line(how_long(e, now, &tz))),
                                )
                                .children(e.id.and_then(|id| state.errors.get(&id).cloned()).map(|error| {
                                    div().text_size(t.caption).text_color(t.ink(t.red)).child(line(error))
                                })),
                        )
                        .children(undo)
                        .into_any_element()
                })
                .collect();
        if rows.is_empty() {
            return vec![quiet_note(EMPTY.into(), cx)];
        }
        rows
    }
}

/// Read out like `said`, and found by the tests too.
fn line(text: impl Into<SharedString>) -> impl IntoElement {
    let text = text.into();
    let id = ElementId::Name(text.clone());
    div()
        .id(id)
        .role(Role::Label)
        .aria_label(text.clone())
        .test_support()
        .child(text)
}

fn quiet_note(text: String, cx: &App) -> AnyElement {
    let t = theme(cx);
    div()
        .px(rem_px(12.))
        .py(rem_px(7.))
        .text_size(t.caption)
        .text_color(t.text_secondary)
        .child(line(text))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use std::os::unix::net::UnixListener;
    use std::sync::{Arc, Mutex};
    use std::thread;

    use gpui::{AppContext, Modifiers, Render, TestAppContext, VisualTestContext, Window};
    use sysman_config::Config;
    use sysman_config::edit::Draft;

    use super::*;
    use crate::data::live::Event;
    use crate::data::systemd::{Ran, Runner};
    use crate::ui::shell::settle;
    use crate::ui::theme::{Appearance, TextSize};
    use crate::ui::widgets::{met, nameless};

    struct NoRunner;

    impl Runner for NoRunner {
        fn run(&self, _: &str, _: &[&str]) -> std::io::Result<Ran> {
            Err(ErrorKind::Unsupported.into())
        }
    }

    struct Collector {
        dir: tempfile::TempDir,
        asked: Arc<Mutex<Vec<Value>>>,
        list: Arc<Mutex<Value>>,
        undo: Arc<Mutex<Value>>,
    }

    impl Collector {
        fn new(list: Value) -> Self {
            let dir = tempfile::tempdir().unwrap();
            let listener = UnixListener::bind(dir.path().join("sysman.sock")).unwrap();
            let asked = Arc::<Mutex<Vec<Value>>>::default();
            let list = Arc::new(Mutex::new(list));
            let undo = Arc::new(Mutex::new(json!({"type": "unquiet"})));
            let (seen, lists, undoes) = (asked.clone(), list.clone(), undo.clone());
            thread::spawn(move || {
                for stream in listener.incoming() {
                    let mut stream = stream.unwrap();
                    let mut line = String::new();
                    BufReader::new(stream.try_clone().unwrap())
                        .read_line(&mut line)
                        .unwrap();
                    let request: Value = serde_json::from_str(&line).unwrap();
                    let reply = if request["cmd"] == "quiet_list" {
                        &lists
                    } else {
                        &undoes
                    };
                    let reply = reply.lock().unwrap().clone();
                    seen.lock().unwrap().push(request);
                    writeln!(stream, "{reply}").unwrap();
                }
            });
            Self { dir, asked, list, undo }
        }

        fn sent(&self, cmd: &str) -> Vec<Value> {
            let asked = self.asked.lock().unwrap();
            asked.iter().filter(|r| r["cmd"] == cmd).cloned().collect()
        }
    }

    struct Page(Entity<CollectorForm>);

    impl Render for Page {
        fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let tab = self.0.update(cx, |form, cx| form.alerts_tab(window, cx));
            div().flex().flex_col().children(tab)
        }
    }

    fn page<'a>(
        collector: &Collector,
        file: &str,
        cx: &'a mut TestAppContext,
    ) -> (Entity<CollectorForm>, Entity<Live>, &'a mut VisualTestContext) {
        let path = collector.dir.path().join("config.toml");
        std::fs::write(&path, file).unwrap();
        let socket = collector.dir.path().join("sysman.sock");
        let (live, form) = cx.update(|cx| {
            gpui_component::init(cx);
            crate::ui::theme::install(Appearance::Dark, TextSize::default(), cx);
            cx.set_global(TestSocket(socket));
            let live = cx.new(|_| Live::default());
            let form = cx.new(|cx| CollectorForm::new(path, live.clone(), Arc::new(NoRunner), cx));
            (live, form)
        });
        let shown = form.clone();
        let (_, cx) = cx.add_window_view(|_, _| Page(shown));
        cx.simulate_resize(gpui::size(px(560.), px(2000.)));
        settle(cx);
        (form, live, cx)
    }

    fn labels(cx: &mut VisualTestContext) -> Vec<String> {
        met(cx).iter().filter_map(|e| e.label().map(str::to_owned)).collect()
    }

    fn says(text: &str, cx: &mut VisualTestContext) -> bool {
        labels(cx).iter().any(|l| l == text)
    }

    fn click(label: &str, cx: &mut VisualTestContext) {
        let all = met(cx);
        let found = all.iter().find(|e| e.label() == Some(label));
        let at = found.unwrap_or_else(|| panic!("no {label}: {:?}", labels(cx))).bounds();
        cx.simulate_click(at.center(), Modifiers::default());
        settle(cx);
    }

    fn entry(id: Option<u64>, title: &str, since: Option<i64>, until: Option<i64>) -> Value {
        json!({"id": id, "source": if id.is_some() { "user" } else { "config" }, "rule": null,
               "entity": null, "title": title, "since": since, "until": until,
               "until_restart": false, "critical": false})
    }

    fn list(entries: &[Value], app_crash: Value) -> Value {
        json!({"type": "quiet_list", "quiet": entries, "app_crash": app_crash})
    }

    fn told() -> Value {
        json!({"state": "told", "by": null, "why": null})
    }

    #[test]
    fn a_file_that_says_nothing_has_both_notices_on_as_the_collector_does() {
        // a switch shown off would let someone believe they will not hear of a crash, or turn it on for nothing
        let draft = Draft::parse("").unwrap();
        let defaults = Config::parse("").unwrap().alerts;
        assert!(defaults.power_loss && defaults.app_crash == sysman_config::AppCrash::On);
        for key in ["app_crash", "power_loss"] {
            assert!(super::super::alerts::switched_on(Some(&draft), key), "{key}");
        }
        let always = Draft::parse("[alerts]\napp_crash = \"always\"").unwrap();
        assert!(super::super::alerts::switched_on(Some(&always), "app_crash"));
    }

    #[gpui::test]
    fn always_is_still_there_after_another_switch_is_turned(cx: &mut TestAppContext) {
        // the user chose to be told twice; touching something else must not take that back
        let collector = Collector::new(list(&[], told()));
        let file = "[alerts]\n# tell me\napp_crash = \"always\"\n";
        let (form, _, cx) = page(&collector, file, cx);
        click("The computer went off without shutting down", cx);
        let text = form.read_with(cx, |form, _| form.draft().unwrap().text());
        for kept in ["# tell me", "app_crash = \"always\"", "power_loss = false"] {
            assert!(text.contains(kept), "{kept}: {text}");
        }
        assert_eq!(nameless(&met(cx)), Vec::<String>::new());
    }

    #[test]
    fn each_state_says_who_tells_and_offers_only_what_helps() {
        // a wrong sentence here makes someone think crashes are told when they are not
        let line = |setting, state: &str, by: Option<&str>, why: Option<&str>| {
            let answer = serde_json::from_value(json!({"state": state, "by": by, "why": why})).unwrap();
            crash_line(setting, Some(&answer))
        };
        assert_eq!(line(Setting::Alone, "told", None, None), None);
        assert_eq!(line(Setting::Alone, "off", None, None), None);
        assert_eq!(line(Setting::Never, "quiet", Some("ABRT"), None), None);
        assert_eq!(crash_line(Setting::Alone, None), None, "an older collector");
        assert_eq!(
            line(Setting::Alone, "quiet", Some("ABRT"), None),
            Some((
                "ABRT already tells you of crashes, so sysman doesn't.".into(),
                Some(Offer::Anyway)
            ))
        );
        assert_eq!(
            line(Setting::Alone, "quiet", Some("another program"), None).unwrap().0,
            "Another program already tells you of crashes, so sysman doesn't."
        );
        assert_eq!(
            line(Setting::Always, "told", Some("ABRT"), None),
            Some(("sysman tells you too, besides ABRT.".into(), Some(Offer::OnlyAlone)))
        );
        assert_eq!(
            line(
                Setting::Alone,
                "unseen",
                None,
                Some("the kernel writes crashes to files and the journal has none")
            ),
            Some((
                "sysman cannot see crashes on this computer: the kernel writes crashes to files and the journal has none."
                    .into(),
                None
            ))
        );
    }

    #[gpui::test]
    fn tell_me_anyway_writes_always_and_the_way_back_writes_true(cx: &mut TestAppContext) {
        let quiet = json!({"state": "quiet", "by": "ABRT", "why": "x"});
        let collector = Collector::new(list(&[], quiet));
        let (form, _, cx) = page(&collector, "", cx);
        let text = |cx: &mut VisualTestContext| form.read_with(cx, |form, _| form.draft().unwrap().text());
        click("Tell me anyway", cx);
        assert!(text(cx).contains("app_crash = \"always\""), "{}", text(cx));
        assert!(says("sysman tells you too, besides ABRT.", cx));
        click("Only when nothing else does", cx);
        assert!(text(cx).contains("app_crash = true"), "{}", text(cx));
    }

    #[gpui::test]
    fn undo_sends_its_id_and_only_an_entry_with_an_id_has_it(cx: &mut TestAppContext) {
        // what comes from the settings file can only be taken out there
        let entries = [
            entry(None, "Everything about /mnt/a", None, None),
            entry(Some(7), "Disk /home is almost full", Some(20), None),
        ];
        let collector = Collector::new(list(&entries, told()));
        let (_, _, cx) = page(&collector, "", cx);
        let undo = "Undo: Disk /home is almost full";
        assert!(!says("Undo: Everything about /mnt/a", cx));
        assert!(says("It is in the list of muted disks above", cx));
        assert!(says("Until you undo it", cx));
        assert_eq!(nameless(&met(cx)), Vec::<String>::new());
        *collector.list.lock().unwrap() = list(&entries[..1], told());
        click(undo, cx);
        assert_eq!(collector.sent("unquiet"), [json!({"cmd": "unquiet", "id": 7})]);
        assert!(!says(undo, cx));
        assert_eq!(collector.sent("quiet_list").len(), 2, "on opening and after the undo");
    }

    #[gpui::test]
    fn two_quick_presses_send_one_request(cx: &mut TestAppContext) {
        // a second would be answered with an error about something that worked
        let collector = Collector::new(list(&[], told()));
        let socket = collector.dir.path().join("sysman.sock");
        let quiet = cx.update(|cx| {
            cx.set_global(TestSocket(socket));
            let live = cx.new(|_| Live::default());
            cx.new(|cx| QuietList::new(&live, cx))
        });
        quiet.update(cx, |quiet, cx| {
            quiet.undo(7, cx);
            quiet.undo(7, cx);
        });
        cx.run_until_parked();
        assert_eq!(collector.sent("unquiet"), [json!({"cmd": "unquiet", "id": 7})]);
    }

    #[gpui::test]
    fn a_failed_undo_stays_at_its_row_and_one_already_gone_is_no_error(cx: &mut TestAppContext) {
        // the entry is still held back, so hiding the row would promise notifications that do not come
        let entries = [entry(Some(3), "Memory is running out", Some(1), None)];
        let collector = Collector::new(list(&entries, told()));
        let (_, _, cx) = page(&collector, "", cx);
        *collector.undo.lock().unwrap() = json!({"error": "the disk is full"});
        click("Undo: Memory is running out", cx);
        assert!(says("Not undone: the disk is full.", cx));
        assert!(says("Undo: Memory is running out", cx));
        *collector.undo.lock().unwrap() =
            json!({"error": "nothing with the id 3 is quiet; it has ended or was undone before"});
        *collector.list.lock().unwrap() = list(&[], told());
        click("Undo: Memory is running out", cx);
        assert!(says(EMPTY, cx));
        assert!(!labels(cx).iter().any(|l| l.starts_with("Not undone")));
    }

    #[gpui::test]
    fn the_list_is_read_again_only_when_the_collector_is_back(cx: &mut TestAppContext) {
        let collector = Collector::new(list(&[], told()));
        let (_, live, cx) = page(&collector, "", cx);
        let tell = |conn, cx: &mut VisualTestContext| {
            live.update(cx, |live, cx| {
                live.apply(Event::Conn(conn));
                cx.notify();
            });
            settle(cx);
        };
        tell(Conn::Connected, cx);
        tell(Conn::Connected, cx);
        assert_eq!(collector.sent("quiet_list").len(), 2);
        tell(Conn::Waiting, cx);
        tell(Conn::Connected, cx);
        assert_eq!(collector.sent("quiet_list").len(), 3);
    }

    #[gpui::test]
    fn an_older_collector_or_none_is_said_calmly(cx: &mut TestAppContext) {
        // nothing is broken for the user, and an error here would look like it
        let collector = Collector::new(json!({"error": "unknown command \"quiet_list\"; known: meta"}));
        let (_, _, cx) = page(&collector, "", cx);
        assert!(labels(cx).iter().all(|l| !l.contains("unknown command")));
        assert_eq!(nameless(&met(cx)), Vec::<String>::new());
    }

    #[test]
    fn an_answer_without_the_crash_field_is_still_a_list() {
        let answer: Answer = serde_json::from_value(json!({"type": "quiet_list", "quiet": []})).unwrap();
        assert!(answer.app_crash.is_none());
    }

    #[test]
    fn ended_entries_are_left_out_and_the_newest_comes_first() {
        // an ended entry holds nothing back any more
        let entries: Vec<Entry> = serde_json::from_value(json!([
            entry(None, "file", None, None),
            entry(Some(1), "old", Some(10), None),
            entry(Some(2), "ended", Some(20), Some(100)),
            entry(Some(3), "new", Some(30), Some(101)),
        ]))
        .unwrap();
        let titles: Vec<&str> = shown(&entries, 100).iter().map(|e| e.title.as_str()).collect();
        assert_eq!(titles, ["new", "old", "file"]);
    }

    #[test]
    fn the_end_is_said_by_the_day_it_falls_on() {
        let tz = TimeZone::UTC;
        let at = |text: &str| text.parse::<jiff::Timestamp>().unwrap().as_second();
        let now = at("2026-12-31T14:00:00Z");
        let said = |until: Option<&str>, restart, critical| {
            let mut e: Entry = serde_json::from_value(entry(Some(1), "x", Some(1), until.map(at))).unwrap();
            (e.until_restart, e.critical) = (restart, critical);
            how_long(&e, now, &tz)
        };
        assert_eq!(
            said(Some("2027-01-01T00:00:00Z"), false, false),
            "Until tomorrow, 00:00"
        );
        assert_eq!(said(Some("2026-12-31T20:05:00Z"), false, false), "Until today, 20:05");
        assert_eq!(said(Some("2027-01-03T09:00:00Z"), false, false), "Until Jan 3, 09:00");
        assert_eq!(said(None, false, true), "Until you undo it · also when it is critical");
        assert_eq!(
            said(Some("2027-01-01T00:00:00Z"), true, false),
            "Until tomorrow, 00:00, or until the collector starts again"
        );
    }
}
