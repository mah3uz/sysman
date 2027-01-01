use crate::ui::widgets::mark::{ToneColour as _, tipped};
use crate::ui::widgets::ring::press;
use crate::ui::widgets::rows::menu_by_key;
use gpui::{
    AnyElement, Context, Div, InteractiveElement, IntoElement, ParentElement, StatefulInteractiveElement, Styled,
    Window, div, prelude::FluentBuilder, px,
};
use gpui_base::TestSupportExt as _;
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::menu::{ContextMenuExt, PopupMenuItem};
use gpui_component::{Icon, Sizable};
use gpui_kit_assets::IconName;
use journal::findings::FindingKind;

use super::charts::short;
use super::export::report_item;
use super::list::STALE;
use super::toolbar::severity_colour;
use super::{Card, Logs, model, now_us, recorded};
use crate::ui::ask;
use crate::ui::theme::{Theme, rem_px, theme};
use crate::ui::widgets::panel::caption_label;
use crate::ui::widgets::state::spinner;
use crate::ui::widgets::{hairline, hairline_bottom};

const CARD_MIN_WIDTH: f32 = 250.;
const ROWS: usize = 2;
const ROWS_FILTERED: usize = 1;

pub(super) fn kind_icon(kind: FindingKind) -> IconName {
    match kind {
        FindingKind::Crash => IconName::Skull,
        FindingKind::OomKill => IconName::MemoryStick,
        FindingKind::FailedUnit => IconName::CircleX,
        FindingKind::RestartLoop => IconName::RefreshCw,
        FindingKind::BootWithoutShutdown => IconName::TriangleAlert,
        FindingKind::ThermalThrottle => IconName::Thermometer,
        FindingKind::HardwareError => IconName::CircuitBoard,
        FindingKind::FailedSignIns => IconName::Lock,
        FindingKind::SignInAfterFailures => IconName::LogIn,
        FindingKind::PackageChange => IconName::Blocks,
    }
}

impl Logs {
    /// "Worth a look": the scope's findings as cards, most severe first, in at most two rows unless all are asked
    /// for. The rules need the whole stream, so until the scan has ended it holds the cards it had, dimmed, or a
    /// row of empty ones on the first read.
    pub(super) fn findings(&self, window: &Window, cx: &Context<Self>) -> Option<AnyElement> {
        if super::scan_failed(&self.scan.state()).is_some() || !self.has_journal() {
            return None;
        }
        let t = theme(cx);
        let cards: &[Card] = if self.view.scanned {
            &self.view.cards
        } else {
            self.held.as_deref().unwrap_or_default()
        };
        let first = !self.view.scanned && self.held.is_none();
        let stale = self.stale() || !self.view.scanned;
        let width = window.viewport_size().width - self.left.read(cx).width() - self.right.read(cx).width();
        let rem = f32::from(window.rem_size()) / 16.;
        let cols = ((f32::from(width) - 28.) / (CARD_MIN_WIDTH * rem))
            .floor()
            .clamp(1., 4.) as usize;
        let filtered = !self.parsed.is_empty() || self.controls.window.is_some();
        let outside = if stale { 0 } else { self.view.outside };
        let short = self.charts.open && short(window);
        let rows = match () {
            // the lanes are the tallest of what opens, and would leave the list no room
            _ if short && self.lanes_open() => 0,
            _ if short || filtered => ROWS_FILTERED,
            _ => ROWS,
        };
        let fits = cols * rows;
        let shown = if self.findings_all {
            cards.len()
        } else {
            cards.len().min(fits)
        };
        let collapsed = self.findings_collapsed;
        let caption = match cards.len() {
            _ if stale => format!("Looking for problems in {}…", self.scope_name()),
            0 if outside > 0 => "None inside this filter".to_string(),
            0 if self.own_only() => format!("No problems found among your own entries in {}", self.scope_name()),
            0 => format!("Nothing stands out in {}", self.scope_name()),
            1 => format!("1 finding in {}", self.scope_name()),
            n => format!("{n} findings in {}", self.scope_name()),
        };
        let more = (cards.len() > fits && !collapsed).then(|| {
            press(
                div().id("logs-findings-more"),
                if self.findings_all {
                    "Show fewer findings".to_owned()
                } else {
                    format!("Show all {} findings", cards.len())
                },
                t.blue,
            )
            .flex_shrink_0()
            .text_size(t.body)
            .text_color(t.ink(t.blue))
            .cursor_pointer()
            .hover(|d| d.underline())
            .child(if self.findings_all {
                "Show fewer".to_string()
            } else {
                format!("Show all {}", cards.len())
            })
            .on_click(cx.listener(|this, _, _, cx| {
                this.findings_all = !this.findings_all;
                cx.notify();
            }))
            .test_support()
        });
        let heading = press(
            div().id("logs-findings-heading"),
            if collapsed {
                "Show the findings"
            } else {
                "Hide the findings"
            },
            t.blue,
        )
        .min_w_0()
        .flex()
        .flex_row()
        .items_center()
        .gap(rem_px(7.))
        .cursor_pointer()
        .child(
            Icon::new(if collapsed {
                IconName::ChevronRight
            } else {
                IconName::ChevronDown
            })
            .xsmall()
            .text_color(t.text_tertiary),
        )
        .child(Icon::new(IconName::Sparkles).small().text_color(t.text_secondary))
        .child(
            div()
                .flex_shrink_0()
                .text_size(t.panel_title)
                .font_weight(t.weight_semibold)
                .child("Worth a look"),
        )
        .children(stale.then(|| spinner(cx)))
        .child(
            div()
                .min_w_0()
                .truncate()
                .text_size(t.caption)
                .text_color(t.text_secondary)
                .font_features(t.numbers.clone())
                .child(caption),
        )
        .on_click(cx.listener(move |this, _, _, cx| this.set_findings_collapsed(!collapsed, cx)))
        .test_support();
        let rest = (outside > 0 && !collapsed).then(|| {
            div()
                .flex()
                .flex_row()
                .gap(rem_px(8.))
                .text_size(t.caption)
                .text_color(t.text_secondary)
                .child(format!("{} more outside this filter", model::thousands(outside as u64)))
                .child(
                    press(div().id("logs-findings-outside"), "Clear filters", t.blue)
                        .text_color(t.ink(t.blue))
                        .cursor_pointer()
                        .hover(|d| d.underline())
                        .child("Clear filters")
                        .on_click(cx.listener(|this, _, _, cx| this.clear_filters(cx)))
                        .test_support(),
                )
        });
        let blank = || {
            hairline(card_box(t), t.hairline_width)
                .bg(t.panel)
                .border_color(t.hairline)
                .opacity(0.5)
                .child(div().flex_shrink_0().size(rem_px(22.)))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(1.))
                        .child(div().text_size(t.body).child(" "))
                        .child(div().text_size(t.caption).child(" ")),
                )
        };
        let grid = (!collapsed && (first && rows > 0 || shown > 0)).then(|| {
            div()
                .grid()
                .grid_cols(cols as u16)
                .gap(rem_px(8.))
                .when(stale, |d| d.opacity(STALE))
                .when(first, |d| d.children((0..cols).map(|_| blank())))
                .children(cards[..shown].iter().map(|card| {
                    let colour = severity_colour(card.severity, t);
                    let chosen = self.controls.finding.as_ref();
                    let selected = chosen.is_some_and(|c| card.members.iter().any(|m| c.contains(m)));
                    let members = card.members.clone();
                    let evidence = if card.members.len() > 1 {
                        let pattern = if model::same_day(card.last_us, now_us(), &self.tz) {
                            "%H:%M"
                        } else {
                            "%b %-d %H:%M"
                        };
                        format!(
                            "Latest {} · {}",
                            model::clock(card.last_us, pattern, &self.tz),
                            self.evidence(card)
                        )
                    } else {
                        self.evidence(card)
                    };
                    card_box(t)
                        .id(("logs-finding", card.members[0]))
                        .map(|d| menu_by_key(crate::ui::widgets::ring::stop(d, evidence.clone(), t.blue)))
                        .aria_selected(selected)
                        .map(|d| {
                            if selected {
                                d.bg(colour.opacity(0.10)).border_1().border_color(colour.opacity(0.55))
                            } else {
                                hairline(d, t.hairline_width).bg(t.panel).border_color(t.hairline)
                            }
                        })
                        .when(!stale, |d| {
                            d.cursor_pointer()
                                .when(!selected, |d| d.hover(|d| d.bg(t.card_hover)))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.set_finding((!selected).then(|| members.clone()), cx);
                                }))
                        })
                        .child(
                            div()
                                .flex_shrink_0()
                                .size(rem_px(22.))
                                .rounded(rem_px(6.))
                                .bg(colour.opacity(if selected { 1. } else { 0.14 }))
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(Icon::new(kind_icon(card.kind)).xsmall().text_color(if selected {
                                    gpui::white()
                                } else {
                                    t.ink(colour)
                                })),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .gap(px(1.))
                                .child(
                                    div()
                                        .text_size(t.body)
                                        .font_weight(t.weight_semibold)
                                        .truncate()
                                        .child(self.card_title(card)),
                                )
                                .child(self.evidence_line(card, div().truncate().child(evidence), cx)),
                        )
                        .when(card.count > 1, |d| {
                            let words = format!("{} entries in the log", card.count);
                            let times = div()
                                .flex_shrink_0()
                                .text_size(t.body)
                                .font_weight(t.weight_semibold)
                                .font_features(t.numbers.clone())
                                .text_color(t.ink(colour))
                                .child(format!("×{}", card.count));
                            d.child(tipped(times, words))
                        })
                        .test_support()
                        .context_menu({
                            let (logs, members) = (cx.entity().downgrade(), card.members.clone());
                            // the newest entry of the newest finding says what it was
                            let newest = self
                                .scan
                                .index()
                                .findings()
                                .get(card.members[0])
                                .and_then(|f| f.entries.iter().copied().max());
                            move |menu, _, _| {
                                let (logs, members) = (logs.clone(), members.clone());
                                let asked = logs.clone();
                                let menu = match newest {
                                    Some(row) => {
                                        menu.item(PopupMenuItem::new(ask::LABEL).icon(Icon::new(ask::ICON)).on_click(
                                            move |_, _, cx| {
                                                asked.update(cx, |l, cx| l.ask_row(row as u32, cx)).ok();
                                            },
                                        ))
                                    }
                                    None => menu,
                                };
                                menu.item(report_item(move |window, cx| {
                                    logs.update(cx, |l, cx| l.report_finding(&members, window, cx)).ok();
                                }))
                            }
                        })
                }))
        });
        Some(
            hairline_bottom(
                div()
                    .flex_shrink_0()
                    .flex()
                    .flex_col()
                    .gap(rem_px(8.))
                    .px(rem_px(14.))
                    .pt(rem_px(4.))
                    .pb(rem_px(if grid.is_none() { 8. } else { 12. })),
                t,
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(rem_px(8.))
                    .child(heading)
                    .child(div().flex_1())
                    .children(
                        self.status
                            .filter(|s| !s.crash_reports && !cards.iter().any(|c| c.kind == FindingKind::Crash))
                            .map(|_| {
                                div()
                                    .text_size(t.caption)
                                    .text_color(t.text_tertiary)
                                    .mr(rem_px(12.))
                                    .child("Crash reports need systemd-coredump")
                            }),
                    )
                    .children(more),
            )
            .children(grid)
            .children(rest)
            .into_any_element(),
        )
    }

    /// What a card's second line says, led by the unit's state now where there is one.
    pub(super) fn evidence_line(&self, card: &Card, evidence: Div, cx: &Context<Self>) -> Div {
        let t = theme(cx);
        let now = self.failing(card).and_then(|f| f.now.as_ref());
        div()
            .flex()
            .flex_row()
            .gap(rem_px(5.))
            .text_size(t.caption)
            .text_color(t.text_secondary)
            .children(now.map(|now| {
                div()
                    .flex_shrink_0()
                    .text_color(t.ink(now.tone.colour(t)))
                    .font_weight(t.weight_medium)
                    .child(now.text.clone())
            }))
            .child(evidence.min_w_0())
    }

    /// Above the list while a finding narrows it: what it is, when, and what sysman recorded over its span.
    pub(super) fn finding_header(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let t = theme(cx);
        let card = self.shown_card()?;
        let colour = severity_colour(card.severity, t);
        let pattern = if model::same_day(card.first_us, card.last_us, &self.tz) {
            "%H:%M:%S"
        } else {
            "%b %-d %H:%M"
        };
        let when = if card.last_us > card.first_us {
            format!(
                "{} – {}",
                model::clock(card.first_us, pattern, &self.tz),
                model::clock(card.last_us, pattern, &self.tz)
            )
        } else {
            model::clock(card.first_us, "%b %-d %H:%M:%S", &self.tz)
        };
        let entries = match card.count {
            1 => "1 entry".to_string(),
            n => format!("{n} entries"),
        };
        let members = card.members.clone();
        let recorded = self.finding_rec.as_ref().map(|r| {
            div()
                .flex()
                .flex_col()
                .gap(rem_px(6.))
                .child(caption_label("What sysman recorded", cx))
                .child(recorded::charts("logs-finding-chart", r, true, 28., &self.tz, cx))
        });
        Some(
            hairline_bottom(
                div()
                    .flex_shrink_0()
                    .flex()
                    .flex_col()
                    .gap(rem_px(10.))
                    .px(rem_px(14.))
                    .pt(rem_px(10.))
                    .pb(rem_px(12.)),
                t,
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_start()
                    .gap(rem_px(10.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(3.))
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(rem_px(7.))
                                    .child(Icon::new(kind_icon(card.kind)).small().text_color(t.ink(colour)))
                                    .child(
                                        div()
                                            .min_w_0()
                                            .truncate()
                                            .text_size(t.panel_title)
                                            .font_weight(t.weight_semibold)
                                            .child(self.card_title(card)),
                                    )
                                    .child(
                                        div()
                                            .flex_shrink_0()
                                            .text_size(t.caption)
                                            .text_color(t.text_secondary)
                                            .font_features(t.numbers.clone())
                                            .child(format!("· {entries} · {when}")),
                                    ),
                            )
                            .child(
                                self.evidence_line(card, div().child(self.evidence(card)), cx)
                                    .flex_wrap()
                                    .text_size(t.body),
                            ),
                    )
                    .child(
                        Button::new("logs-finding-report")
                            .ghost()
                            .xsmall()
                            .icon(Icon::new(IconName::ClipboardList))
                            .label("Report")
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.report_finding(&members, window, cx);
                            })),
                    )
                    .child(recorded::open_in_explorer(
                        "logs-finding-explorer",
                        (card.last_us / 1_000_000) as i64,
                        self,
                    ))
                    .child(
                        Button::new("logs-finding-close")
                            .ghost()
                            .xsmall()
                            .icon(Icon::new(IconName::X))
                            .map(|b| crate::ui::widgets::button::named(b, "Show all entries"))
                            .on_click(cx.listener(|this, _, _, cx| this.set_finding(None, cx))),
                    ),
            )
            .children(recorded)
            .into_any_element(),
        )
    }
}

fn card_box(t: &Theme) -> gpui::Div {
    div()
        .min_w_0()
        .flex()
        .flex_row()
        .items_start()
        .gap(rem_px(9.))
        .px(rem_px(10.))
        .py(rem_px(8.))
        .rounded(t.card_radius)
}

#[cfg(test)]
mod tests {
    use gpui::TestAppContext;
    use journal::categories::ids;

    use super::super::model::{SavedFilter, SavedRange, Span};
    use super::super::testing::{entries, open, shown};
    use crate::data::logs::fake;
    use crate::ui::widgets::range::Range;

    #[gpui::test]
    fn findings_follow_the_query_and_the_slice(cx: &mut TestAppContext) {
        let mut all = entries();
        let crash = |i: usize, comm| {
            let extra = [("MESSAGE_ID", ids::COREDUMP), ("COREDUMP_COMM", comm), ("_COMM", comm)];
            fake::entry(all[i].t_us + 1, 2, "systemd-coredump", "dumped core", &extra)
        };
        let (old, new) = (crash(2, "old"), crash(8, "new"));
        let between = all[5].t_us;
        all.extend([old, new]);
        all.sort_by_key(|e| e.t_us);
        let (logs, cx) = open(all, cx);
        let seen = |cx: &mut gpui::VisualTestContext| {
            shown(&logs, cx);
            logs.read_with(cx, |l, _| (l.view.cards.len(), l.view.outside))
        };
        assert_eq!(seen(cx), (2, 0));
        logs.update(cx, |l, cx| l.edit("app:new".into(), cx));
        assert_eq!(seen(cx), (1, 1), "a finding the filter hides is still counted");
        logs.update(cx, |l, cx| {
            l.edit(String::new(), cx);
            l.set_controls(|c| c.window = Some((0, between)), cx);
        });
        assert_eq!(seen(cx), (1, 1), "a slice of time is a filter too");
        logs.update(cx, |l, cx| {
            let members = l.view.cards[0].members.clone();
            l.set_finding(Some(members), cx);
        });
        assert_eq!(shown(&logs, cx), 1);
        logs.update(cx, |l, cx| l.edit("app:new".into(), cx));
        assert_eq!(shown(&logs, cx), 0);
        logs.read_with(cx, |l, _| {
            assert!(l.shown_card().is_some(), "the choice stands until it is taken back");
        });
    }

    #[gpui::test]
    fn a_saved_filter_brings_back_its_range(cx: &mut TestAppContext) {
        let (logs, cx) = open(entries(), cx);
        let filter = |query: &str, range| SavedFilter {
            name: "n".into(),
            query: query.into(),
            range,
        };
        let six = SavedRange::of(&Span::Last(Range::H6));
        logs.update(cx, |l, cx| l.edit("app:db since:1h".into(), cx));
        shown(&logs, cx);
        logs.update(cx, |l, cx| l.use_filter(&filter("app:web", six), cx));
        assert_eq!(shown(&logs, cx), 7);
        logs.read_with(cx, |l, _| {
            assert_eq!((l.text.as_str(), &l.span), ("app:web", &Span::Last(Range::H6)));
        });
        logs.update(cx, |l, cx| l.use_filter(&filter("app:db", None), cx));
        assert_eq!(shown(&logs, cx), 4);
        logs.read_with(cx, |l, _| {
            assert_eq!(l.span, Span::Last(Range::H6), "an older filter leaves the range alone");
        });
    }
}
