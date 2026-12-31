use std::io::{self, Write};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use anyhow::Result;
use gpui::{App, ClipboardItem, Context, Global, IntoElement, ParentElement, Styled, WeakEntity, Window, div};
use gpui_component::button::Button;
use gpui_component::menu::{DropdownMenu, PopupMenu, PopupMenuItem};
use gpui_component::notification::Notification;
use gpui_component::{Disableable, Icon, Sizable, WindowExt};
use gpui_kit_assets::IconName;
use jiff::tz::TimeZone;
use journal::packages::Transaction;
use journal::redact;

use super::list::priority_label;
use super::model::{self, thousands};
use super::{Chosen, Logs, inspector, only};
use crate::data::draft::{self, Draft};
use crate::data::logs::{Of, Read, Stop, now_us};
use crate::ui::ask;
use crate::ui::theme::rem_px;
use crate::ui::widgets::inspector::{action, actions, section};
use crate::ui::widgets::save::{ask_path, csv_cell, saved_note, share_button};
use crate::ui::widgets::text::footnote;

/// Past this many a clipboard is the wrong place, and other programs stall on it.
pub(super) const COPY_MAX: u64 = 10_000;
const TICK: Duration = Duration::from_millis(200);
const TIME: &str = "%Y-%m-%d %H:%M:%S%.3f %:z";
const GONE: &str = "(no longer in the journal)";
pub(super) const SECRETS: &str =
    "Passwords and keys that are recognised are replaced by ***. A log can hold others: read it before you share it.";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Format {
    Text,
    JsonLines,
    Csv,
}

impl Format {
    pub const ALL: [Format; 3] = [Format::Text, Format::JsonLines, Format::Csv];

    pub fn label(self) -> &'static str {
        match self {
            Format::Text => "Save as text…",
            Format::JsonLines => "Save as JSON lines…",
            Format::Csv => "Save as CSV…",
        }
    }

    fn ending(self) -> &'static str {
        match self {
            Format::Text => "log",
            Format::JsonLines => "jsonl",
            Format::Csv => "csv",
        }
    }
}

/// Text of another program made fit to leave: no secrets that are recognised and nothing a terminal would obey.
pub(super) fn clean(text: &str) -> String {
    let plain = model::plain(text);
    let lines = plain
        .trim()
        .lines()
        .map(|l| redact::line(l).replace(char::is_control, " "));
    lines.collect::<Vec<_>>().join("\n")
}

fn clean_field(name: &str, value: &str) -> String {
    let secret = redact::line(&format!("{name}=x")) != format!("{name}=x");
    match secret {
        true => "***".into(),
        false => value.split('\n').map(redact::line).collect::<Vec<_>>().join("\n"),
    }
}

/// The entry as one would paste it into a bug report; a line of its text cannot pass for an entry of its own.
pub(super) fn text_line(time: &str, priority: u8, from: &str, message: &str) -> String {
    let message = clean(message).replace('\n', "\n    ");
    format!("{time} {} {}: {message}", priority_label(priority), clean(from))
}

pub(super) fn message(read: &Read) -> String {
    match &read.of {
        Of::Entry(e) => e.message().to_string(),
        Of::Package(t) => inspector::package_text(t),
        Of::Gone => GONE.into(),
    }
}

pub(super) fn time(us: u64, tz: &TimeZone) -> String {
    model::clock(us, TIME, tz)
}

pub(super) fn as_text(read: &Read, tz: &TimeZone) -> String {
    text_line(
        &time(read.row.t_us, tz),
        read.row.priority,
        &read.source,
        &message(read),
    )
}

fn json(fields: impl Iterator<Item = (String, String)>) -> serde_json::Map<String, serde_json::Value> {
    fields.map(|(k, v)| (k, v.into())).collect()
}

pub(super) fn fields_json(e: &journal::Entry) -> String {
    let fields = e.fields.iter().map(|(k, v)| (k.clone(), clean_field(k, v)));
    serde_json::to_string_pretty(&json(fields)).unwrap_or_default()
}

fn package_fields(source: &str, t: &Transaction) -> Vec<(String, String)> {
    let message = clean(&inspector::package_text(t));
    vec![
        ("SYSLOG_IDENTIFIER".into(), source.to_string()),
        ("MESSAGE".into(), message),
    ]
}

fn as_json(read: &Read) -> String {
    let fields = match &read.of {
        Of::Entry(e) => {
            let own = |(k, _): &(&String, &String)| !k.starts_with("SYSMAN_") && k.as_str() != "__CURSOR";
            let fields = e.fields.iter().filter(own);
            fields.map(|(k, v)| (k.clone(), clean_field(k, v))).collect()
        }
        Of::Package(t) => package_fields(&read.source, t),
        Of::Gone => vec![
            ("SYSLOG_IDENTIFIER".into(), clean(&read.source)),
            ("_BOOT_ID".into(), read.boot.clone()),
            ("MESSAGE".into(), GONE.into()),
        ],
    };
    let at = ("__REALTIME_TIMESTAMP".to_string(), read.row.t_us.to_string());
    serde_json::Value::Object(json(fields.into_iter().chain([at]))).to_string()
}

const HEAD: &str = "time,priority,source,pid,unit,boot,message";

fn as_csv(read: &Read, tz: &TimeZone) -> String {
    let pid = match read.row.pid {
        0 => String::new(),
        pid => pid.to_string(),
    };
    let cells = [
        model::clock(read.row.t_us, "%Y-%m-%dT%H:%M:%S%.6f%:z", tz),
        priority_label(read.row.priority).to_string(),
        clean(&read.source),
        pid,
        read.unit.clone(),
        read.boot.clone(),
        clean(&message(read)),
    ];
    cells.iter().map(|c| csv_cell(c)).collect::<Vec<_>>().join(",")
}

fn write(
    chosen: &Chosen,
    format: Format,
    tz: &TimeZone,
    out: &mut impl Write,
    stop: &Stop,
    done: &AtomicU64,
) -> Result<()> {
    if format == Format::Csv {
        writeln!(out, "{HEAD}")?;
    }
    chosen.read(format == Format::JsonLines, stop, |read| {
        let line = match format {
            Format::Text => as_text(&read, tz),
            Format::JsonLines => as_json(&read),
            Format::Csv => as_csv(&read, tz),
        };
        writeln!(out, "{line}")?;
        done.fetch_add(1, Ordering::Relaxed);
        #[cfg(debug_assertions)]
        if done.load(Ordering::Relaxed).is_multiple_of(1000) && std::env::var_os("SYSMAN_DEV_LOGS_SLOW").is_some() {
            std::thread::sleep(TICK);
        }
        Ok(())
    })
}

/// Whether the file was written: `false` when it was stopped before the end.
fn save(chosen: &Chosen, format: Format, tz: &TimeZone, job: &Saving) -> Result<bool> {
    let mut draft = Draft::new(&job.path)?;
    write(chosen, format, tz, &mut draft, &job.stop, &job.done)?;
    if job.stop.is_set() {
        return Ok(false);
    }
    draft.keep()?;
    Ok(true)
}

pub(super) fn why(e: &anyhow::Error) -> String {
    match e.downcast_ref::<io::Error>() {
        Some(e) => draft::why(e),
        None => format!("{e:#}"),
    }
}

/// A file being written, which goes on when another screen is opened.
pub(super) struct Saving {
    path: PathBuf,
    total: u64,
    done: AtomicU64,
    stop: Stop,
}

struct Now(Option<Arc<Saving>>);

impl Global for Now {}

pub(super) fn saving(cx: &App) -> Option<&Arc<Saving>> {
    cx.try_global::<Now>()?.0.as_ref()
}

fn file_name(format: Format, tz: &TimeZone) -> String {
    let at = model::clock(now_us(), "%Y%m%d-%H%M%S", tz);
    format!("logs-{at}.{}", format.ending())
}

pub(super) fn entries(n: u64) -> String {
    match n {
        1 => "1 entry".into(),
        n => format!("{} entries", thousands(n)),
    }
}

impl Logs {
    /// What copying and saving are about: what is picked, else everything the list shows.
    pub(super) fn exported(&self) -> (Chosen, u64) {
        match self.several.many() {
            true => (self.chosen(self.several.ids().to_vec()), self.several.entries()),
            false => (self.chosen(only(0..u32::MAX)), self.view.entries),
        }
    }

    pub(super) fn copy_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.several.many() {
            return self.copy(window, cx);
        }
        if let Some(row) = self.selected {
            self.copy_rows(self.chosen_row(row), 1, window, cx);
        }
    }

    pub(super) fn chosen_row(&self, row: u32) -> Chosen {
        self.chosen(only(row..row + 1))
    }

    pub(super) fn copy(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (chosen, n) = self.exported();
        self.copy_rows(chosen, n, window, cx);
    }

    pub(super) fn copy_rows(&mut self, chosen: Chosen, n: u64, window: &mut Window, cx: &mut Context<Self>) {
        if n > COPY_MAX {
            let text = format!("{} are too many to copy. Save them as a file instead.", entries(n));
            return window.push_notification(Notification::warning(text), cx);
        }
        let tz = self.tz.clone();
        let task = cx.background_executor().spawn(async move {
            let mut lines = vec![];
            let each = |read: Read| {
                lines.push(as_text(&read, &tz));
                Ok(())
            };
            chosen.read(false, &Stop::default(), each).map(|()| lines)
        });
        cx.spawn_in(window, async move |_, cx| {
            let read = task.await;
            cx.update(|window, cx| {
                let note = match read {
                    Ok(lines) => {
                        cx.write_to_clipboard(ClipboardItem::new_string(lines.join("\n")));
                        Notification::success(format!("Copied {}", entries(lines.len() as u64)))
                    }
                    Err(e) => Notification::error(format!("Nothing was copied: {}", why(&e))),
                };
                window.push_notification(note, cx);
            })
            .ok();
        })
        .detach();
    }

    pub(super) fn save(&mut self, format: Format, window: &mut Window, cx: &mut Context<Self>) {
        if saving(cx).is_some() {
            return;
        }
        let (chosen, total) = self.exported();
        let asked = ask_path(&file_name(format, &self.tz), cx);
        let this = cx.weak_entity();
        cx.spawn_in(window, async move |_, cx| {
            if let Some(path) = asked.await {
                cx.update(|window, cx| start_saving(chosen, total, format, path, this, window, cx))
                    .ok();
            }
        })
        .detach();
    }

    /// Draws the progress while a file is written, by this screen or by the one that was open before.
    pub(super) fn watch_saving(&self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            loop {
                let on = this.update(cx, |_, cx| {
                    cx.notify();
                    saving(cx).is_some()
                });
                if !on.unwrap_or(false) {
                    return;
                }
                cx.background_executor().timer(TICK).await;
            }
        })
        .detach();
    }

    pub(super) fn saving_line(&self, cx: &Context<Self>) -> Option<impl IntoElement + use<>> {
        let job = saving(cx)?.clone();
        let (done, total) = (job.done.load(Ordering::Relaxed), job.total.max(1));
        let text = format!(
            "Saving {} of {} · {}%",
            thousands(done),
            entries(job.total),
            (done * 100 / total).min(100)
        );
        Some(
            div()
                .flex()
                .flex_row()
                .flex_shrink_0()
                .items_center()
                .gap(rem_px(8.))
                .child(text)
                .child(
                    Button::new("logs-save-cancel")
                        .outline()
                        .xsmall()
                        .label("Cancel")
                        .on_click(move |_, _, _| job.stop.set()),
                ),
        )
    }

    pub(super) fn export_menu(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let logs = cx.weak_entity();
        share_button("logs-export").dropdown_menu_with_anchor(gpui::Anchor::TopRight, move |menu, _, cx| {
            let Some(l) = logs.upgrade() else { return menu };
            let (several, n) = {
                let l = l.read(cx);
                (l.several.many(), l.exported().1)
            };
            let what = match several {
                true => format!("{} selected", entries(n)),
                false => format!("{} in the list", entries(n)),
            };
            export_items(menu.label(what), &logs, n, cx)
        })
    }

    pub(super) fn several_menu(menu: PopupMenu, logs: &WeakEntity<Logs>, cx: &App) -> PopupMenu {
        let n = logs.upgrade().map_or(0, |l| l.read(cx).several.entries());
        export_items(menu.label(format!("{} selected", entries(n))), logs, n, cx)
    }

    pub(super) fn entry_items(menu: PopupMenu, logs: &WeakEntity<Logs>, row: u32) -> PopupMenu {
        let logs = logs.clone();
        let copy = PopupMenuItem::new("Copy").icon(Icon::new(IconName::Copy));
        let reported = logs.clone();
        let asked = logs.clone();
        let ask = PopupMenuItem::new(ask::LABEL).icon(Icon::new(ask::ICON));
        menu.item(ask.on_click(move |_, _, cx| {
            asked.update(cx, |l, cx| l.ask_row(row, cx)).ok();
        }))
        .item(copy.on_click(move |_, window, cx| {
            logs.update(cx, |l, cx| l.copy_rows(l.chosen_row(row), 1, window, cx))
                .ok();
        }))
        .item(report_item(move |window, cx| {
            reported.update(cx, |l, cx| l.report_row(row, window, cx)).ok();
        }))
    }

    pub(super) fn export_section(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let copy = (self.several.entries() <= COPY_MAX).then(|| {
            action("logs-several-copy", IconName::Copy, "Copy")
                .on_click(cx.listener(|this, _, window, cx| this.copy(window, cx)))
        });
        let report = action("logs-several-report", IconName::ClipboardList, "Report")
            .on_click(cx.listener(|this, _, window, cx| this.report_shown(window, cx)));
        let mark = action("logs-several-bookmark", IconName::Bookmark, "Bookmark")
            .on_click(cx.listener(|this, _, window, cx| this.toggle_mark(window, cx)));
        let busy = saving(cx).is_some() || !self.whole();
        let logs = cx.weak_entity();
        let save = action("logs-several-save", IconName::FileText, "Save as")
            .dropdown_caret(true)
            .disabled(busy)
            .dropdown_menu(move |menu, _, cx| save_items(menu, &logs, true, cx));
        section(IconName::Share, "Copy or save", cx)
            .gap(rem_px(4.))
            .child(actions().children(copy).child(save).child(report).child(mark))
            .child(footnote(SECRETS, cx))
    }

    /// While rows are still being read, the oldest can make room for newer ones, and what is saved would shift.
    fn whole(&self) -> bool {
        self.view.key.settled && !self.stale()
    }
}

pub(super) fn export_items(menu: PopupMenu, logs: &WeakEntity<Logs>, n: u64, cx: &App) -> PopupMenu {
    let copy = {
        let logs = logs.clone();
        let label = match n > COPY_MAX {
            true => format!("Copy (up to {})", entries(COPY_MAX)),
            false => "Copy as text".to_string(),
        };
        PopupMenuItem::new(label)
            .icon(Icon::new(IconName::Copy))
            .disabled(n > COPY_MAX || n == 0)
            .on_click(move |_, window, cx| {
                logs.update(cx, |l, cx| l.copy(window, cx)).ok();
            })
    };
    let report = {
        let logs = logs.clone();
        report_item(move |window, cx| {
            logs.update(cx, |l, cx| l.report_shown(window, cx)).ok();
        })
    };
    let menu = menu.item(copy).item(report.disabled(n == 0));
    save_items(menu.separator(), logs, n > 0, cx)
}

pub(super) fn report_item(make: impl Fn(&mut Window, &mut App) + 'static) -> PopupMenuItem {
    PopupMenuItem::new("Report…")
        .icon(Icon::new(IconName::ClipboardList))
        .on_click(move |_, window, cx| make(window, cx))
}

fn save_items(menu: PopupMenu, logs: &WeakEntity<Logs>, any: bool, cx: &App) -> PopupMenu {
    let whole = logs.upgrade().is_some_and(|l| l.read(cx).whole());
    let ready = any && whole && saving(cx).is_none();
    Format::ALL.into_iter().fold(menu, |menu, format| {
        let logs = logs.clone();
        let item = PopupMenuItem::new(format.label()).disabled(!ready);
        menu.item(item.on_click(move |_, window, cx| {
            logs.update(cx, |l, cx| l.save(format, window, cx)).ok();
        }))
    })
}

pub(super) fn start_saving(
    chosen: Chosen,
    total: u64,
    format: Format,
    path: PathBuf,
    logs: WeakEntity<Logs>,
    window: &mut Window,
    cx: &mut App,
) {
    if saving(cx).is_some() {
        let note = Notification::warning("Another file is still being saved. Try again once it is done.");
        return window.push_notification(note, cx);
    }
    let job = Arc::new(Saving {
        path,
        total,
        done: AtomicU64::new(0),
        stop: Stop::default(),
    });
    cx.set_global(Now(Some(job.clone())));
    logs.update(cx, |l, cx| l.watch_saving(cx)).ok();
    let tz = TimeZone::system();
    let task = {
        let job = job.clone();
        cx.background_executor()
            .spawn(async move { save(&chosen, format, &tz, &job) })
    };
    let done = async move |cx: &mut gpui::AsyncWindowContext| {
        let result = task.await;
        cx.update(|window, cx| {
            cx.set_global(Now(None));
            let what = format!("{} to ", entries(job.done.load(Ordering::Relaxed)));
            let note = match result {
                Ok(true) => saved_note(&job.path, &what, Ok(())),
                Ok(false) => Notification::info("Stopped. No file was left."),
                Err(e) => saved_note(&job.path, &what, Err(why(&e))),
            };
            window.push_notification(note, cx);
        })
        .ok();
    };
    window.spawn(cx, done).detach();
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    use journal::Entry;
    use journal::packages::{Action, Change, Manager};

    use super::*;
    use crate::data::logs::files::Files;
    use crate::data::logs::{Query, Scan, Scope, fake, made_up, only};

    fn read(of: Of) -> Read {
        let entry = fake::entry(1_760_000_000_123_456, 3, "web", "x", &[("_PID", "42")]);
        fake::install(vec![entry]);
        let scan = Scan::start(Scope::since(0));
        let row = scan.index().rows()[0];
        Read {
            row,
            source: "web".into(),
            unit: "web.service".into(),
            boot: "b0".into(),
            of,
        }
    }

    fn entry(fields: &[(&str, &str)]) -> Of {
        let fields = fields.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        Of::Entry(Entry { t_us: 0, fields })
    }

    #[test]
    fn no_way_out_carries_a_password_that_is_recognised() {
        let read = read(entry(&[
            (
                "MESSAGE",
                "connecting to postgres://shop:hunter2@db/shop\nretry with --password=hunter2",
            ),
            ("_CMDLINE", "/usr/bin/web --password hunter2"),
            ("DB_PASSWORD", "hunter2 and more"),
        ]));
        for text in [
            as_text(&read, &TimeZone::UTC),
            as_json(&read),
            as_csv(&read, &TimeZone::UTC),
        ] {
            assert!(!text.contains("hunter2") && text.contains("***"), "{text}");
            assert!(
                !text.contains("and more"),
                "a field named so is a secret as a whole: {text}"
            );
        }
        let Of::Entry(e) = &read.of else { unreachable!() };
        assert!(!fields_json(e).contains("hunter2"));
    }

    #[test]
    fn a_line_of_a_message_cannot_pass_for_an_entry_nor_steer_a_terminal() {
        let read = read(entry(&[("MESSAGE", "one\n2026-01-01 sshd: \u{1b}[2Jaccepted\u{7}")]));
        let text = as_text(&read, &TimeZone::UTC);
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines[0], "2025-10-09 08:53:20.123 +00:00 Error web: one");
        assert_eq!(lines[1], "    2026-01-01 sshd: accepted ");
    }

    #[test]
    fn a_spreadsheet_gets_columns_and_never_a_formula() {
        let read = read(entry(&[("MESSAGE", "=cmd|' /C calc'!A0")]));
        assert_eq!(
            as_csv(&read, &TimeZone::UTC),
            "\"2025-10-09T08:53:20.123456+00:00\",\"Error\",\"web\",\"42\",\"web.service\",\"b0\",\"'=cmd|' /C calc'!A0\""
        );
        assert_eq!(HEAD.split(',').count(), 7);
    }

    #[test]
    fn packages_and_what_is_gone_are_told_too() {
        let change = Change {
            action: Action::Upgraded,
            name: "mesa".into(),
            old: Some("1".into()),
            new: Some("2".into()),
        };
        let package = read(Of::Package(Transaction {
            manager: Manager::Pacman,
            start_us: 0,
            end_us: 0,
            command: Some("pacman -Syu".into()),
            requested_by: None,
            changes: vec![change],
            warnings: vec![],
        }));
        assert!(as_text(&package, &TimeZone::UTC).ends_with("$ pacman -Syu\n    Upgraded mesa 1 → 2"));
        let json: serde_json::Value = serde_json::from_str(&as_json(&package)).unwrap();
        assert_eq!(json["__REALTIME_TIMESTAMP"], "1760000000123456");
        assert!(
            as_text(&read(Of::Gone), &TimeZone::UTC).ends_with(GONE),
            "never left out in silence"
        );
    }

    fn of_a_file(dir: &std::path::Path) -> Chosen {
        let path = dir.join("shop.log");
        let lines = (0..9).map(|i| format!("2025-10-09 08:53:0{i} ERROR order {i} failed\n"));
        fs::write(&path, lines.collect::<String>()).unwrap();
        fake::install(vec![]);
        let files = Files::asked(&[path.to_string_lossy().into_owned()], 1);
        let scan = Scan::start(Scope::since(0).with_files(files));
        assert_eq!(scan.index().len(), 9);
        Chosen {
            scan,
            query: Query::default(),
            hits: None,
            ids: only(0..u32::MAX),
        }
    }

    fn job(path: PathBuf) -> Saving {
        Saving {
            path,
            total: 9,
            done: AtomicU64::new(0),
            stop: Stop::default(),
        }
    }

    #[test]
    fn a_log_files_lines_are_saved_for_their_owner_alone() {
        let dir = tempfile::tempdir().unwrap();
        let chosen = of_a_file(dir.path());
        let job = job(dir.path().join("out.log"));
        assert!(save(&chosen, Format::Text, &TimeZone::UTC, &job).unwrap());
        let text = fs::read_to_string(&job.path).unwrap();
        assert_eq!(text.lines().count(), 9);
        assert!(text.contains("order 8 failed"));
        assert_eq!(fs::metadata(&job.path).unwrap().permissions().mode() & 0o777, 0o600);
        assert_eq!(job.done.load(Ordering::Relaxed), 9);
    }

    #[test]
    fn a_save_that_is_stopped_leaves_no_file() {
        let dir = tempfile::tempdir().unwrap();
        let chosen = of_a_file(dir.path());
        let job = job(dir.path().join("out.log"));
        job.stop.set();
        assert!(!save(&chosen, Format::Text, &TimeZone::UTC, &job).unwrap());
        assert_eq!(
            fs::read_dir(dir.path()).unwrap().count(),
            1,
            "only the log that was read"
        );
    }

    #[test]
    #[ignore = "writes a journal of a million entries; run with --release and --nocapture"]
    fn measure_saving_a_million_rows() {
        let dir = tempfile::tempdir().unwrap();
        let n = 1_000_000;
        let from = now_us() - n * 1000 - 60_000_000;
        // a journal file is closed at 128 MB
        let part = n / 10;
        let paths: Vec<PathBuf> = (0..10).map(|i| dir.path().join(format!("{i}.journal"))).collect();
        for (i, path) in (0..).zip(&paths) {
            made_up::journal(path, part, from + i * part * 1000, 1000);
        }
        made_up::read_instead(&paths);
        let scan = Scan::start(Scope::range(from, from + n * 1000));
        while scan.state().is_running() {
            std::thread::sleep(Duration::from_millis(20));
        }
        println!("{} rows indexed in {:?}", scan.index().len(), scan.elapsed());
        for (format, text) in Format::ALL
            .map(|f| (f, ""))
            .into_iter()
            .chain([(Format::Text, "prio:err")])
        {
            let chosen = Chosen {
                scan: scan.clone(),
                query: Query::parse(text, now_us(), &TimeZone::UTC),
                hits: None,
                ids: only(0..u32::MAX),
            };
            let job = job(dir.path().join("out"));
            let t = std::time::Instant::now();
            assert!(save(&chosen, format, &TimeZone::UTC, &job).unwrap());
            let (took, size) = (t.elapsed(), fs::metadata(&job.path).unwrap().len() >> 20);
            let gone = fs::read_to_string(&job.path).unwrap().matches(GONE).count();
            assert_eq!(gone, 0, "every entry is there");
            let done = job.done.load(Ordering::Relaxed);
            println!("{format:?} {text:?}: {done} rows, {size} MiB in {took:?}");
        }
    }

    #[test]
    fn a_full_disk_is_said_in_words() {
        let dir = tempfile::tempdir().unwrap();
        let chosen = of_a_file(dir.path());
        let mut full = fs::OpenOptions::new().write(true).open("/dev/full").unwrap();
        let done = AtomicU64::new(0);
        let e = write(&chosen, Format::Csv, &TimeZone::UTC, &mut full, &Stop::default(), &done).unwrap_err();
        assert_eq!(why(&e), "the disk is full");
        let e = save(&chosen, Format::Csv, &TimeZone::UTC, &job("/dev/null/out.csv".into())).unwrap_err();
        assert!(!why(&e).is_empty());
    }
}
