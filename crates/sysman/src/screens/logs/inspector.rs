use gpui::{
    AnyElement, Context, ElementId, InteractiveElement, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, div, prelude::FluentBuilder, px,
};
use gpui_component::Sizable;
use gpui_component::input::Textarea;
use gpui_component::menu::ContextMenuExt;
use journal::Entry;
use journal::categories::source;

use gpui_component::Icon;

use super::findings::kind_icon;
use super::list::{priority_label, priority_tone};
use super::menu::choice_menu;
use super::toolbar::severity_colour;
use super::{Inspected, Logs, actions, model};
use crate::ui::theme::{rem_px, theme};
use crate::ui::widgets::inspector::{inspector, sections, state_line};
use crate::ui::widgets::mark::row_mark;
use crate::ui::widgets::panel::caption_label;
use crate::ui::widgets::text::mono;

const KEY_WIDTH: f32 = 140.;

/// The whole text of the entry, or of the transaction behind a package row.
pub(super) fn full_message(i: &Inspected) -> String {
    if let Some(t) = &i.transaction {
        let mut lines: Vec<String> = t.command.iter().map(|c| format!("$ {c}")).collect();
        lines.extend(t.changes.iter().map(|c| match (&c.old, &c.new) {
            (Some(old), Some(new)) => format!("{:?} {} {old} → {new}", c.action, c.name),
            (_, Some(v)) | (Some(v), None) => format!("{:?} {} {v}", c.action, c.name),
            (None, None) => format!("{:?} {}", c.action, c.name),
        }));
        lines.extend(t.warnings.iter().map(|w| format!("warning: {w}")));
        return lines.join("\n");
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
        let header = state_line(
            priority_tone(priority).colour(t),
            priority_label(priority),
            from,
            model::clock(t_us, "%b %-d %H:%M:%S%.3f", &self.tz),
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
        let around = inspected
            .filter(|i| i.entry.is_some())
            .map(|i| self.around(i, cx))
            .map(IntoElement::into_any_element);
        let fields = inspected
            .and_then(|i| i.entry.as_deref())
            .map(|e| self.fields(row, e, cx).into_any_element());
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
                            .child(header)
                            .child(message)
                            .children(actions),
                    )
                    .children(recorded)
                    .children(around)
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
            div()
                .id("logs-member")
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
                                .child(card.title.clone()),
                        )
                        .child(
                            div()
                                .text_size(t.small_caption)
                                .text_color(t.text_secondary)
                                .child(self.evidence(card)),
                        )
                        .child(
                            div()
                                .pt(px(2.))
                                .text_size(t.small_caption)
                                .text_color(t.blue)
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

    /// The entries just before and after, unfiltered, with this one in its place.
    fn around(&self, i: &Inspected, cx: &Context<Self>) -> impl IntoElement + use<> {
        let t = theme(cx);
        let line = |id: ElementId, e: &Entry, me: bool| {
            let message: String = model::plain(e.message())
                .lines()
                .next()
                .unwrap_or("")
                .chars()
                .take(200)
                .collect();
            div()
                .id(id)
                .flex()
                .flex_row()
                .items_center()
                .gap(rem_px(7.))
                .h(rem_px(19.))
                .px(rem_px(4.))
                .rounded(rem_px(4.))
                .text_size(t.small_caption)
                .when(me, |d| d.bg(t.row_selected))
                .child(row_mark(priority_tone(e.priority()), t).h(rem_px(10.)))
                .child(
                    div()
                        .flex_shrink_0()
                        .text_color(t.text_secondary)
                        .font_features(t.numbers.clone())
                        .child(model::clock(e.t_us, "%H:%M:%S", &self.tz)),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .font_family(t.mono.clone())
                        .text_color(if e.priority() >= 6 && !me {
                            t.text.opacity(0.72)
                        } else {
                            t.text
                        })
                        .child(message),
                )
                .tooltip({
                    let tip = SharedString::from(format!("{} · {}", source(e), e.message()));
                    move |window, cx| gpui_component::tooltip::Tooltip::new(tip.clone()).build(window, cx)
                })
        };
        let me = i.entry.as_deref();
        div()
            .id("logs-around")
            .flex()
            .flex_col()
            .gap(px(1.))
            .child(div().pb(rem_px(4.)).child(caption_label("Around this entry", cx)))
            .children(
                i.around
                    .before
                    .iter()
                    .enumerate()
                    .map(|(n, e)| line(("before", n).into(), e, false)),
            )
            .children(me.map(|e| line("this".into(), e, true)))
            .children(
                i.around
                    .after
                    .iter()
                    .enumerate()
                    .map(|(n, e)| line(("after", n).into(), e, false)),
            )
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
        let rows = e.fields.iter().filter(|(k, _)| k.as_str() != "MESSAGE");
        let rows: Vec<AnyElement> = rows.enumerate().map(line).collect();
        div()
            .flex()
            .flex_col()
            .gap(rem_px(4.))
            .child(div().pb(rem_px(2.)).child(caption_label("Fields", cx)))
            .children(rows)
    }
}
