use crate::data::desktop::{Program, Who};
use crate::screens::processes::Icons;
use crate::ui::widgets::app_icon::known_icon;
use crate::ui::widgets::mark::ToneColour as _;
use crate::ui::widgets::ring::stop;
use gpui::{
    AnyElement, Context, Div, InteractiveElement, IntoElement, ParentElement, StatefulInteractiveElement, Styled, div,
    px,
};
use gpui_base::TestSupportExt as _;
use gpui_component::Sizable;
use gpui_component::input::Textarea;
use gpui_component::menu::ContextMenuExt;
use gpui_kit_assets::IconName;
use journal::Entry;
use journal::packages::Transaction;

use gpui_component::Icon;

use super::findings::kind_icon;
use super::list::{priority_label, priority_tone};
use super::menu::choice_menu;
use super::toolbar::severity_colour;
use super::{Inspected, Logs, actions, model};
use crate::data::logs::time::elapsed;
use crate::ui::theme::{rem_px, theme};
use crate::ui::widgets::inspector::{inspector, section, sections, state_line};
use crate::ui::widgets::text::{caption, mono};

const KEY_WIDTH: f32 = 140.;
/// Every entry is sent a little before it is received; from here on the difference can matter.
const LATE_US: u64 = 1000;

/// When the program says it sent the entry, if that is worth telling from when the journal received it.
fn sent_at(e: &Entry) -> Option<u64> {
    let sent: u64 = e.get("_SOURCE_REALTIME_TIMESTAMP")?.parse().ok()?;
    (sent.abs_diff(e.t_us) > LATE_US).then_some(sent)
}

fn late(sent: u64, received: u64) -> String {
    let side = if sent < received { "earlier" } else { "later" };
    format!("{} {side}", elapsed(sent.abs_diff(received)))
}

fn since_boot(us: u64) -> String {
    let (s, rest) = (us / 1_000_000, us % 1_000_000);
    let (h, m, s) = (s / 3600, s / 60 % 60, s % 60);
    match (h, m) {
        (0, 0) => format!("{s}.{rest:06} s"),
        (0, m) => format!("{m}m {s}.{rest:06}s"),
        (h, m) => format!("{h}h {m}m {s}.{rest:06}s"),
    }
}

pub(super) fn package_text(t: &Transaction) -> String {
    let mut lines: Vec<String> = t.command.iter().map(|c| format!("$ {c}")).collect();
    lines.extend(t.changes.iter().map(|c| match (&c.old, &c.new) {
        (Some(old), Some(new)) => format!("{:?} {} {old} → {new}", c.action, c.name),
        (_, Some(v)) | (Some(v), None) => format!("{:?} {} {v}", c.action, c.name),
        (None, None) => format!("{:?} {}", c.action, c.name),
    }));
    lines.extend(t.warnings.iter().map(|w| format!("warning: {w}")));
    lines.join("\n")
}

/// The whole text of the entry, or of the transaction behind a package row.
pub(super) fn full_message(i: &Inspected) -> String {
    if let Some(t) = &i.transaction {
        return package_text(t);
    }
    match (&i.entry, &i.error) {
        (Some(e), _) => model::plain(e.message().trim()),
        (None, Some(err)) => format!("Could not read this entry: {err}"),
        (None, None) => "This entry is no longer in the journal.".into(),
    }
}

/// What the inspector's message field holds: a crash shows only its first line, its trace being a click away, so what
/// sysman recorded stays in view.
pub(super) fn shown_message(i: &Inspected) -> String {
    let text = full_message(i);
    match i.entry.as_deref() {
        Some(e) if actions::is_crash(e) => text.lines().next().unwrap_or_default().to_string(),
        _ => text,
    }
}

impl Logs {
    pub(super) fn inspector(&self, cx: &Context<Self>) -> AnyElement {
        if self.several.many() {
            return self.several_panel(cx);
        }
        let t = theme(cx);
        let frame = inspector("logs-inspector", cx);
        let Some(row) = self.selected else {
            return frame.into_any_element();
        };
        let (t_us, priority, from) = {
            let index = self.scan.index();
            index
                .row(row)
                .map(|r| (r.t_us, r.priority, index.name(r.source).to_string()))
                .unwrap_or_default()
        };
        let inspected = self.inspected.as_ref().filter(|i| i.row == row);
        let who = match from.ends_with(".service") {
            true => Who::Unit(&from),
            false => Who::Program(Program::new(&from, "")),
        };
        let card = known_icon(who, &Icons::index(cx), 18.);
        let header = state_line(
            priority_tone(priority).colour(t),
            priority_label(priority),
            from,
            model::clock(t_us, "%b %-d %H:%M:%S", &self.tz),
            cx,
        );
        let message = match (inspected, &self.message) {
            (Some(_), Some(state)) => div()
                .font_family(t.mono.clone())
                .child(
                    Textarea::new(state)
                        .appearance(false)
                        .small()
                        .p_0()
                        .text_size(rem_px(12.)),
                )
                .into_any_element(),
            _ => div()
                .flex()
                .flex_col()
                .gap(rem_px(6.))
                .child(div().w_full().h(rem_px(10.)).rounded(rem_px(4.)).bg(t.card))
                .child(div().w(rem_px(180.)).h(rem_px(10.)).rounded(rem_px(4.)).bg(t.card))
                .into_any_element(),
        };
        let actions = inspected
            .filter(|_| self.message.is_some())
            .map(|i| self.actions(i, cx).into_any_element());
        let finding = inspected.and_then(|i| self.member_card(i, cx));
        let recorded = self.recorded_section(cx);
        let entry = inspected.and_then(|i| i.entry.as_deref());
        let times = entry.map(|e| self.times(e, cx));
        let now = entry.and_then(|_| self.state_now(cx));
        let explanation = inspected
            .and_then(|i| i.explanation.as_ref())
            .map(|x| self.explanation(x, cx));
        let mark = self.mark_section(cx);
        let around = inspected.and_then(|i| self.around_section(i, cx));
        let run = inspected.and_then(|i| self.run_section(i, cx));
        let session = inspected.and_then(|i| self.session_section(i, cx));
        let file = entry.and_then(|e| self.file_section(e, cx));
        let fields = entry.map(|e| self.fields(row, e, cx).into_any_element());
        frame
            .child(
                sections()
                    .p(rem_px(14.))
                    .children(finding)
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(rem_px(8.))
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(rem_px(8.))
                                    .children(card)
                                    .child(header.flex_1().min_w_0()),
                            )
                            .child(message)
                            .children(times)
                            .children(now)
                            .children(actions),
                    )
                    .children(mark)
                    .children(file)
                    .children(around)
                    .children(explanation)
                    .children(run)
                    .children(session)
                    .children(recorded)
                    .children(fields),
            )
            .into_any_element()
    }

    /// The finding the entry is part of; clicking it narrows the list to that finding.
    fn member_card(&self, i: &Inspected, cx: &Context<Self>) -> Option<AnyElement> {
        let t = theme(cx);
        let index = i.finding?;
        let card = self.view.singles.get(index)?;
        let colour = severity_colour(card.severity, t);
        let shown = self.controls.finding.as_deref() == Some(&[index]);
        Some(
            stop(
                div().id("logs-member"),
                format!("Part of a finding: {}", self.evidence(card)),
                t.blue,
            )
            .flex()
            .flex_row()
            .items_start()
            .gap(rem_px(9.))
            .px(rem_px(10.))
            .py(rem_px(9.))
            .rounded(t.card_radius)
            .border_1()
            .border_color(colour.opacity(0.35))
            .bg(colour.opacity(0.08))
            .cursor_pointer()
            .hover(|d| d.bg(colour.opacity(0.13)))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.set_finding(if shown { None } else { Some(vec![index]) }, cx);
            }))
            .test_support()
            .child(
                div()
                    .flex_shrink_0()
                    .size(rem_px(22.))
                    .rounded(rem_px(6.))
                    .bg(colour)
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(Icon::new(kind_icon(card.kind)).xsmall().text_color(gpui::white())),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(
                        div()
                            .text_size(t.caption)
                            .font_weight(t.weight_semibold)
                            .line_clamp(3)
                            .child(self.card_title(card)),
                    )
                    .child(
                        self.evidence_line(card, div().child(self.evidence(card)), cx)
                            .flex_wrap(),
                    )
                    .child(
                        div()
                            .pt(px(2.))
                            .text_size(t.small_caption)
                            .text_color(t.ink(t.blue))
                            .child(if shown {
                                "Showing its entries · click to show all".to_string()
                            } else if card.count > 1 {
                                format!("Show its {} entries", card.count)
                            } else {
                                "Show it on its own".to_string()
                            }),
                    ),
            )
            .into_any_element(),
        )
    }

    fn times(&self, e: &Entry, cx: &Context<Self>) -> Div {
        let exact = |us| model::clock(us, "%b %-d %Y %H:%M:%S%.6f", &self.tz);
        let at = match sent_at(e) {
            Some(sent) => format!(
                "Received {} · sent {}, {}",
                exact(e.t_us),
                exact(sent),
                late(sent, e.t_us)
            ),
            None => exact(e.t_us),
        };
        let boot = e
            .monotonic_us()
            .map(|us| format!(" · {} after the boot", since_boot(us)));
        caption(format!("{at}{}", boot.unwrap_or_default()), cx).font_features(theme(cx).numbers.clone())
    }

    fn fields(&self, row: u32, e: &Entry, cx: &Context<Self>) -> impl IntoElement + use<> {
        let t = theme(cx);
        let line = |(i, (k, v)): (usize, (&String, &String))| {
            let choice = (!k.starts_with("__")).then(|| self.field_choice(row, k, v));
            let logs = cx.entity().downgrade();
            let line = div()
                .id(("logs-field", i))
                .group("logs-field")
                .relative()
                .flex()
                .flex_row()
                .gap(rem_px(10.))
                .rounded(rem_px(4.))
                .hover(|d| d.bg(t.card))
                .text_size(t.small_caption)
                .child(
                    mono(k.clone(), cx)
                        .text_size(t.small_caption)
                        .w(rem_px(KEY_WIDTH))
                        .flex_shrink_0()
                        .truncate()
                        .text_color(t.text_secondary),
                )
                .child(
                    mono(v.clone(), cx)
                        .text_size(t.small_caption)
                        .flex_1()
                        .min_w_0()
                        .truncate(),
                );
            match choice {
                None => line.into_any_element(),
                Some(c) => line
                    .child(
                        div()
                            .absolute()
                            .right_0()
                            .top_0()
                            .bottom_0()
                            .flex()
                            .items_center()
                            .rounded(rem_px(4.))
                            .bg(t.tooltip)
                            .opacity(0.)
                            .group_hover("logs-field", |d| d.opacity(1.))
                            .child(self.choice_buttons(i, &c, cx)),
                    )
                    .context_menu(move |menu, window, cx| choice_menu(menu, &logs, |_| vec![c.clone()], window, cx))
                    .into_any_element(),
            }
        };
        let rows = e
            .fields
            .iter()
            .filter(|(k, _)| k.as_str() != "MESSAGE" && !k.starts_with("SYSMAN_"));
        let rows: Vec<AnyElement> = rows.enumerate().map(line).collect();
        section(IconName::List, "Fields", cx).gap(rem_px(4.)).children(rows)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(t_us: u64, sent: &str) -> Entry {
        Entry {
            t_us,
            fields: [("_SOURCE_REALTIME_TIMESTAMP".to_string(), sent.to_string())].into(),
        }
    }

    #[test]
    fn an_entry_that_waited_shows_both_its_times_and_an_ordinary_one_shows_one() {
        assert_eq!(
            sent_at(&entry(5_000_000, "4999100")),
            None,
            "under a millisecond is how it always is"
        );
        let sent = sent_at(&entry(5_000_000, "3796000"));
        assert_eq!(sent, Some(3_796_000));
        assert_eq!(late(3_796_000, 5_000_000), "1.204 s earlier");
    }

    #[test]
    fn the_time_since_boot_keeps_its_microseconds() {
        assert_eq!(since_boot(11_045_204_311), "3h 4m 5.204311s");
        assert_eq!(since_boot(1_800_000), "1.800000 s");
    }

    #[gpui::test]
    fn tab_leaves_the_message_so_the_keyboard_is_not_held_in_it(cx: &mut gpui::TestAppContext) {
        use gpui::Focusable as _;

        use crate::screens::logs::testing::{entries, open};
        use crate::ui::shell::settle;
        use crate::ui::widgets::press;

        let (logs, cx) = open(entries(), cx);
        logs.update(cx, |logs, cx| logs.select(Some(0), cx));
        settle(cx);
        let message = cx.update(|_, cx| logs.read(cx).message.as_ref().expect("made").focus_handle(cx));
        for key in ["tab", "shift-tab"] {
            cx.update(|window, cx| message.focus(window, cx));
            cx.run_until_parked();
            press(key, cx);
            let still = cx.update(|window, _| message.is_focused(window));
            assert!(!still, "{key} stayed in the message");
        }
    }
}
