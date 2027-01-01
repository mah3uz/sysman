use crate::ui::widgets::mark::ToneColour as _;
use crate::ui::widgets::rows::menu_by_key;
use gpui::{
    AnyElement, AppContext, Context, InteractiveElement, IntoElement, ParentElement, StatefulInteractiveElement,
    Styled, Window, div, prelude::FluentBuilder, px,
};
use gpui_base::TestSupportExt as _;
use gpui_component::input::{InputEvent, InputState};
use gpui_component::menu::{ContextMenuExt, PopupMenuItem};
use gpui_component::{Icon, Sizable};
use gpui_kit_assets::IconName;
use journal::categories::Category;

use super::Logs;
use super::model::{self, SavedFilter, SavedRange, Span, thousands};
use crate::data::logs::{BootEnd, BootSummary};
use crate::ui::theme::{Theme, rem_px, theme};
use crate::ui::widgets::mark::Tone;
use crate::ui::widgets::sidebar_list::{group, item, item_count, item_note, more, naming, remove, sidebar_list};

const RECENT_BOOTS: usize = 5;
const RAIL: f32 = 16.;

pub(super) fn category_icon(c: Category) -> IconName {
    match c {
        Category::Kernel => IconName::Cpu,
        Category::Hardware => IconName::CircuitBoard,
        Category::Services => IconName::Layers,
        Category::Apps => IconName::AppWindow,
        Category::Scheduled => IconName::Timer,
        Category::SignIns => IconName::ShieldCheck,
        Category::BootPower => IconName::Zap,
        Category::Crashes => IconName::Skull,
        Category::Packages => IconName::Blocks,
    }
}

impl Logs {
    pub(super) fn sources(&self, cx: &Context<Self>) -> impl IntoElement {
        let boots = self.boots(cx);
        let saved = self.saved_filters(cx);
        let counts = self.view.counts;
        let status = self.status;
        let note = |c: Option<Category>, n: u64| -> Option<String> {
            match (c?, status?) {
                (Category::Crashes, s) if !s.crash_reports && n == 0 => {
                    Some("Crash reports need systemd-coredump".into())
                }
                (Category::Packages, s) if n == 0 => s.unread_packages.map(Into::into),
                _ => None,
            }
        };
        let categories = std::iter::once(None).chain(Category::ALL.map(Some)).map(|c| {
            let (label, icon, n) = match c {
                None => ("All sources", IconName::List, counts.all),
                Some(c) => (model::category_label(c), category_icon(c), counts.get(c)),
            };
            let row = item(
                format!("logs-cat-{label}"),
                icon,
                label,
                match c {
                    None => self.parsed.only.categories.is_empty() && self.parsed.only.files.is_empty(),
                    Some(c) => self.parsed.only.categories.contains(&c),
                },
                cx,
            )
            .child(item_count(thousands(n), cx))
            .on_click(cx.listener(move |this, _, _, cx| this.set_category(c, cx)));
            div()
                .flex()
                .flex_col()
                .child(row)
                .children(note(c, n).map(|text| item_note(text, cx)))
        });
        sidebar_list("logs-sources", cx)
            .child(group("Sources", cx))
            .children(categories)
            .child(self.log_files(cx))
            .children(self.facets(cx))
            .child(group("Boots", cx))
            .child(boots)
            .child(group("Saved filters", cx))
            .children(saved)
    }

    fn boots(&self, cx: &Context<Self>) -> AnyElement {
        let boots = &self.view.boots;
        if boots.is_empty() {
            let t = theme(cx);
            return div()
                .px(rem_px(8.))
                .text_size(t.caption)
                .text_color(t.text_tertiary)
                .child("Reading boots…")
                .into_any_element();
        }
        let shown = if self.boots_all {
            boots.len()
        } else {
            boots.len().min(RECENT_BOOTS)
        };
        let oldest_shown = boots.len() - shown;
        let mut rows: Vec<AnyElement> = vec![];
        for i in (oldest_shown..boots.len()).rev() {
            rows.push(self.boot(i, cx).into_any_element());
            if i > oldest_shown {
                rows.push(gap_row(&boots[i - 1], &boots[i], theme(cx)).into_any_element());
            }
        }
        let t = theme(cx);
        let column = div()
            .relative()
            .flex()
            .flex_col()
            .gap(rem_px(2.))
            .child(
                div()
                    .absolute()
                    .top(rem_px(14.))
                    .bottom(rem_px(14.))
                    .left(rem_px(8. + RAIL / 2.))
                    .w(px(1.))
                    .bg(t.faint.opacity(0.3)),
            )
            .children(rows);
        let hidden = boots.len() - shown;
        let toggle = (boots.len() > RECENT_BOOTS).then(|| {
            let text = if self.boots_all {
                "Show recent boots only".to_string()
            } else if hidden == 1 {
                "Show 1 earlier boot".to_string()
            } else {
                format!("Show {hidden} earlier boots")
            };
            more("logs-boots-more", text, cx)
                .pl(rem_px(8. + RAIL + 8.))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.boots_all = !this.boots_all;
                    cx.notify();
                }))
        });
        div()
            .flex()
            .flex_col()
            .child(column)
            .children(toggle)
            .into_any_element()
    }

    fn boot(&self, i: usize, cx: &Context<Self>) -> impl IntoElement {
        let t = theme(cx);
        let boots = &self.view.boots;
        let b = &boots[i];
        let selected = match &self.span {
            Span::ThisBoot => b.current,
            Span::Boot(id) => *id == b.id,
            Span::Last(_) | Span::Exact { .. } => false,
        };
        let abrupt = b.end == BootEnd::Abrupt;
        let colour = match b.end {
            _ if b.current => Tone::Good,
            BootEnd::Abrupt => Tone::Bad,
            _ => Tone::Quiet,
        }
        .colour(t);
        let hms = |us| model::clock(us, "%H:%M:%S", &self.tz);
        let end = if b.current { "now".to_string() } else { hms(b.last_us) };
        let last = if b.current {
            crate::data::logs::now_us()
        } else {
            b.last_us
        };
        // the summaries also mark the running boot as covered when a past boot is scanned, though its findings
        // were never read, so only boots inside the scope get an ending and a tally
        let in_scope = match &self.span {
            Span::Boot(id) => *id == b.id,
            Span::ThisBoot => b.current,
            Span::Last(_) => b.last_us >= self.view.range.0,
            Span::Exact { .. } => b.last_us >= self.view.range.0 && b.first_us <= self.view.range.1,
        };
        let state = ending(b.end, in_scope);
        let state_colour = if abrupt { t.red } else { t.text_secondary };
        let own_only = self.own_only();
        let dumps = self.status.is_none_or(|s| s.crash_reports);
        let tally = in_scope.then(|| tally(b, own_only, dumps)).flatten();
        let target = if b.current {
            Span::ThisBoot
        } else {
            Span::Boot(b.id.clone())
        };
        div()
            .id(("logs-boot", i))
            .map(|d| {
                crate::ui::widgets::ring::stop(
                    d,
                    format!(
                        "Start of {}{}",
                        model::clock(b.first_us, "%b %-d %H:%M", &self.tz),
                        state.map_or(String::new(), |s| format!(", {s}"))
                    ),
                    t.blue,
                )
            })
            .aria_selected(selected)
            .flex()
            .flex_row()
            .gap(rem_px(8.))
            .px(rem_px(8.))
            .py(rem_px(6.))
            .rounded(t.sub_radius)
            .cursor_pointer()
            .when(abrupt, |d| {
                d.bg(t.red.opacity(0.07)).border_1().border_color(t.red.opacity(0.25))
            })
            .when(selected && !abrupt, |d| d.bg(t.selection))
            .when(selected && abrupt, |d| d.bg(t.red.opacity(0.14)))
            .when(!selected, |d| d.hover(|d| d.bg(t.card)))
            .on_click(cx.listener(move |this, _, _, cx| this.set_span(target.clone(), cx)))
            .child(
                div()
                    .w(rem_px(RAIL))
                    .flex_shrink_0()
                    .flex()
                    .justify_center()
                    .pt(rem_px(3.))
                    .child(
                        div()
                            .size(rem_px(9.))
                            .rounded_full()
                            .bg(if b.current { colour } else { t.window })
                            .border_2()
                            .border_color(colour),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(1.))
                    .text_size(t.caption)
                    .text_color(t.text_secondary)
                    .font_features(t.numbers.clone())
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(rem_px(6.))
                            .child(
                                div()
                                    .text_size(t.body)
                                    .font_weight(t.weight_semibold)
                                    .text_color(t.text)
                                    .child(model::boot_label(i, boots)),
                            )
                            .child(div().flex_1())
                            .child(model::clock(b.first_us, "%b %-d", &self.tz)),
                    )
                    .child(div().truncate().child(format!(
                        "{} → {end} · {}",
                        hms(b.first_us),
                        model::span(last.saturating_sub(b.first_us))
                    )))
                    .children(state.map(|s| {
                        div()
                            .text_color(t.ink(state_colour))
                            .when(abrupt, |d| d.font_weight(t.weight_medium))
                            .child(s)
                    }))
                    .children(tally.map(|s| div().child(s))),
            )
            .test_support()
    }

    fn saved_filters(&self, cx: &Context<Self>) -> Vec<AnyElement> {
        let t = theme(cx);
        let this = cx.entity().downgrade();
        let mut out: Vec<AnyElement> = self
            .saved
            .iter()
            .enumerate()
            .map(|(i, f)| {
                let SavedFilter { name, query, range } = f.clone();
                let span = range.as_ref().and_then(SavedRange::span);
                let active = self.text.trim() == query.trim() && span.as_ref().is_none_or(|s| *s == self.span);
                let (menu, chosen) = (this.clone(), f.clone());
                let query = match &span {
                    Some(span) => format!("{query} · {}", self.span_name(span)),
                    None => query,
                };
                menu_by_key(item(format!("logs-saved-{i}"), IconName::ListFilter, name, active, cx))
                    .group("logs-saved")
                    .tooltip(move |window, cx| gpui_component::tooltip::Tooltip::new(query.clone()).build(window, cx))
                    .on_click(cx.listener(move |this, _, _, cx| this.use_filter(&chosen, cx)))
                    .child(
                        remove(("logs-saved-delete", i), "logs-saved", "Delete this filter", cx).on_click(cx.listener(
                            move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.delete_filter(i, cx);
                            },
                        )),
                    )
                    .context_menu(move |m, _, _| {
                        let menu = menu.clone();
                        m.item(PopupMenuItem::new("Delete").on_click(move |_, _, cx| {
                            menu.update(cx, |this, cx| this.delete_filter(i, cx)).ok();
                        }))
                    })
                    .into_any_element()
            })
            .collect();
        match &self.naming {
            Some(input) => out.push(naming(input, cx).into_any_element()),
            None => {
                let can = !self.text.trim().is_empty();
                out.push(
                    item("logs-save-current", IconName::Plus, "Save current search", false, cx)
                        .text_color(if can { t.text_secondary } else { t.text_tertiary })
                        .when(!can, |d| d.cursor_default().opacity(0.6))
                        .tooltip(move |window, cx| {
                            gpui_component::tooltip::Tooltip::new(if can {
                                "Keep the search and its range, under a name"
                            } else {
                                "Type a search first"
                            })
                            .build(window, cx)
                        })
                        .on_click(cx.listener(move |this, _, window, cx| {
                            if can {
                                this.start_naming(window, cx);
                            }
                        }))
                        .into_any_element(),
                );
            }
        }
        out
    }

    pub(super) fn use_filter(&mut self, filter: &SavedFilter, cx: &mut Context<Self>) {
        if let Some(span) = filter.range.as_ref().and_then(SavedRange::span) {
            self.set_span(span, cx);
        }
        self.edit(filter.query.clone(), cx);
    }

    fn start_naming(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.text.trim().to_string();
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("Name").default_value(text));
        cx.subscribe(&input, |this, input, event: &InputEvent, cx| match event {
            InputEvent::PressEnter { .. } => {
                let name = input.read(cx).value().trim().to_string();
                if !name.is_empty() {
                    this.saved.push(SavedFilter {
                        name,
                        query: this.text.trim().to_string(),
                        range: SavedRange::of(&this.span),
                    });
                    this.save_filters();
                }
                this.naming = None;
                cx.notify();
            }
            InputEvent::Blur => {
                this.naming = None;
                cx.notify();
            }
            _ => {}
        })
        .detach();
        input.update(cx, |s, cx| s.focus(window, cx));
        self.naming = Some(input);
        cx.notify();
    }

    fn delete_filter(&mut self, i: usize, cx: &mut Context<Self>) {
        if i < self.saved.len() {
            self.saved.remove(i);
            self.save_filters();
            cx.notify();
        }
    }
}

fn tally(b: &BootSummary, own_only: bool, crash_reports: bool) -> Option<String> {
    if matches!(b.end, BootEnd::Unknown) {
        return None;
    }
    let parts: Vec<String> = [
        (b.crashes, "crash", "crashes"),
        (b.failed_units, "unit failure", "unit failures"),
        (b.oom_kills, "OOM kill", "OOM kills"),
    ]
    .into_iter()
    .filter(|(n, _, _)| *n > 0)
    .map(|(n, one, many)| format!("{n} {}", if n == 1 { one } else { many }))
    .collect();
    if !parts.is_empty() {
        return Some(parts.join(" · "));
    }
    let mut none = String::from("No problems found");
    if own_only {
        none.push_str(" among your own entries");
    }
    if !crash_reports {
        none.push_str(". Crash reports need systemd-coredump");
    }
    Some(none)
}

/// A start that ended without a shutdown says so even outside the chosen time: its red card claims as much.
fn ending(end: BootEnd, in_scope: bool) -> Option<&'static str> {
    match end {
        BootEnd::Abrupt => Some("Ended without shutdown"),
        _ if !in_scope => None,
        BootEnd::Running => Some("Running"),
        BootEnd::Clean => Some("Clean shutdown"),
        BootEnd::Unknown => None,
    }
}

fn gap_row(older: &BootSummary, newer: &BootSummary, t: &Theme) -> impl IntoElement + use<> {
    let lost = older.end == BootEnd::Abrupt;
    let colour = if lost { t.red } else { t.text_tertiary };
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(rem_px(8.))
        .px(rem_px(8.))
        .py(px(1.))
        .child(
            div().w(rem_px(RAIL)).flex_shrink_0().flex().justify_center().child(
                Icon::new(if lost { IconName::TriangleAlert } else { IconName::Pause })
                    .xsmall()
                    .text_color(t.ink(colour)),
            ),
        )
        .child(
            div()
                .min_w_0()
                .truncate()
                .text_size(t.caption)
                .text_color(t.ink(colour))
                .font_features(t.numbers.clone())
                .child(model::off_time(older, newer)),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_start_that_ended_without_shutdown_says_so_outside_the_chosen_time() {
        assert_eq!(ending(BootEnd::Abrupt, false), Some("Ended without shutdown"));
        assert_eq!(ending(BootEnd::Clean, false), None);
    }

    #[test]
    fn a_start_without_crash_reports_does_not_claim_none_happened() {
        let start = BootSummary {
            id: "a".into(),
            first_us: 0,
            last_us: 1,
            current: false,
            end: BootEnd::Clean,
            crashes: 0,
            failed_units: 0,
            oom_kills: 0,
            note: None,
        };
        assert_eq!(tally(&start, false, true).unwrap(), "No problems found");
        assert_eq!(
            tally(&start, false, false).unwrap(),
            "No problems found. Crash reports need systemd-coredump"
        );
    }
}
