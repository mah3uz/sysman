use std::collections::BTreeMap;

use crate::ui::widgets::mark::{ToneColour as _, tipped};
use crate::ui::widgets::ring::press;
use crate::ui::widgets::rows::menu_by_key;
use gpui::{
    AnyElement, ClickEvent, Context, Div, InteractiveElement, IntoElement, ParentElement, StatefulInteractiveElement,
    Styled, Window, div, prelude::FluentBuilder, px,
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
use crate::data::dismissed::{Dismissed, Until};
use crate::ui::ask;
use crate::ui::theme::{Theme, rem_px, theme};
use crate::ui::widgets::chip::button_on_hover;
use crate::ui::widgets::panel::caption_label;
use crate::ui::widgets::state::spinner;
use crate::ui::widgets::{hairline, hairline_bottom};

const CARD_MIN_WIDTH: f32 = 250.;
const ROWS: usize = 2;
const ROWS_FILTERED: usize = 1;
const CARD_GROUP: &str = "logs-finding";
/// What the dismiss button takes from the end of a card's second line.
const BUTTON: f32 = 20.;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Dismiss {
    /// What has happened so far.
    UntilNext,
    Never,
    TakeBack,
}

impl Dismiss {
    fn label(self) -> &'static str {
        match self {
            Dismiss::UntilNext => "Dismiss until it happens again",
            Dismiss::Never => "Never show this again",
            Dismiss::TakeBack => "Show again",
        }
    }

    fn icon(self) -> IconName {
        match self {
            Dismiss::UntilNext => IconName::X,
            Dismiss::Never => IconName::EyeOff,
            Dismiss::TakeBack => IconName::Undo2,
        }
    }
}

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
    fn dismiss(&mut self, subjects: &BTreeMap<String, Until>, how: Dismiss, cx: &mut Context<Self>) {
        self.dismissed = Dismissed::change(now_us(), |all| {
            for (key, seen) in subjects {
                match how {
                    Dismiss::UntilNext => all.set(key, seen.clone()),
                    Dismiss::Never => all.set(key, Until::Never),
                    Dismiss::TakeBack => all.restore(key),
                }
            }
        });
        self.dismissals += 1;
        let about = |c: &Card| c.subjects.keys().any(|key| subjects.contains_key(key));
        if how != Dismiss::TakeBack && self.shown_card().is_some_and(about) {
            self.set_finding(None, cx);
        }
        self.recompute(cx);
        cx.notify();
    }

    fn set_aside(&mut self, aside: bool, cx: &mut Context<Self>) {
        self.aside = aside;
        self.read_readings(cx);
        self.read_failing(cx);
        cx.notify();
    }

    /// "Worth a look": the scope's findings as cards, most severe first, in at most two rows unless all are asked
    /// for. The rules need the whole stream, so until the scan has ended it holds the cards it had, dimmed, or a
    /// row of empty ones on the first read.
    pub(super) fn findings(&self, window: &Window, cx: &Context<Self>) -> Option<AnyElement> {
        if super::scan_failed(&self.scan.state()).is_some() || !self.has_journal() {
            return None;
        }
        let t = theme(cx);
        let cards: &[Card] = if self.view.scanned {
            self.listed()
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
        let aside = self.aside;
        let outside = if stale || aside { 0 } else { self.view.outside };
        let dismissed = if stale { 0 } else { self.view.dismissed.len() };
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
            n if aside => format!("{n} dismissed in {}", self.scope_name()),
            0 if dismissed > 1 => format!("All {dismissed} dismissed"),
            0 if dismissed == 1 => "1 finding, dismissed".to_string(),
            0 if outside > 0 => "None inside this filter".to_string(),
            0 if self.own_only() => format!("No problems found among your own entries in {}", self.scope_name()),
            0 => format!("Nothing stands out in {}", self.scope_name()),
            1 => format!("1 finding in {}", self.scope_name()),
            n => format!("{n} findings in {}", self.scope_name()),
        };
        let link = |id: &'static str, name: String, words: String| {
            press(div().id(id), name, t.blue)
                .flex_shrink_0()
                .text_size(t.body)
                .text_color(t.ink(t.blue))
                .cursor_pointer()
                .hover(|d| d.underline())
                .child(words)
        };
        let set_aside = (dismissed > 0 && !collapsed).then(|| {
            let (name, words) = match aside {
                true => ("Back to findings".to_owned(), "Back to findings".to_owned()),
                false if cards.is_empty() => ("Show the dismissed findings".to_owned(), "Show them".to_owned()),
                false => (
                    format!("Show the dismissed findings, {dismissed}"),
                    format!("{dismissed} dismissed"),
                ),
            };
            link("logs-findings-dismissed", name, words)
                .on_click(cx.listener(move |this, _, _, cx| this.set_aside(!aside, cx)))
                .test_support()
        });
        let more = (cards.len() > fits && !collapsed).then(|| {
            let (name, words) = match self.findings_all {
                true => ("Show fewer findings".to_owned(), "Show fewer".to_owned()),
                false => (
                    format!("Show all {} findings", cards.len()),
                    format!("Show all {}", cards.len()),
                ),
            };
            link("logs-findings-more", name, words)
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
        let any_crash = {
            let mut all = cards.iter().chain(&self.view.dismissed);
            all.any(|c| c.kind == FindingKind::Crash)
        };
        let grid = (!collapsed && (first && rows > 0 || shown > 0)).then(|| {
            div()
                .grid()
                .grid_cols(cols as u16)
                .gap(rem_px(8.))
                .when(stale, |d| d.opacity(STALE))
                .when(first, |d| d.children((0..cols).map(|_| blank())))
                .children(cards[..shown].iter().map(|card| {
                    let colour = if aside {
                        t.text_tertiary
                    } else {
                        severity_colour(card.severity, t)
                    };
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
                        .group(CARD_GROUP)
                        .map(|d| menu_by_key(crate::ui::widgets::ring::stop(d, evidence.clone(), t.blue)))
                        .aria_selected(selected)
                        .map(|d| {
                            if selected {
                                d.bg(colour.opacity(0.10)).border_1().border_color(colour.opacity(0.55))
                            } else {
                                hairline(d, t.hairline_width)
                                    .when(!aside, |d| d.bg(t.panel))
                                    .border_color(t.hairline)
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
                                        .flex()
                                        .flex_row()
                                        .gap(rem_px(9.))
                                        .text_size(t.body)
                                        .child(
                                            div()
                                                .flex_1()
                                                .min_w_0()
                                                .when(!aside, |d| d.font_weight(t.weight_semibold))
                                                .when(aside, |d| d.text_color(t.text_secondary))
                                                .truncate()
                                                .child(self.card_title(card)),
                                        )
                                        .when(card.count > 1, |d| {
                                            let words = format!("{} entries in the log", card.count);
                                            let times = div()
                                                .flex_shrink_0()
                                                .font_weight(t.weight_semibold)
                                                .font_features(t.numbers.clone())
                                                .text_color(t.ink(colour))
                                                .child(format!("×{}", card.count));
                                            d.child(tipped(times, words))
                                        }),
                                )
                                .child(
                                    self.evidence_line(card, div().truncate().child(evidence), cx)
                                        .pr(rem_px(BUTTON)),
                                ),
                        )
                        .when(!stale, |d| {
                            let (how, name) = match aside {
                                true => (Dismiss::TakeBack, Dismiss::TakeBack.label()),
                                false => (Dismiss::UntilNext, "Dismiss"),
                            };
                            let subjects = card.subjects.clone();
                            d.child(
                                button_on_hover("logs-finding-dismiss", how.icon(), name, CARD_GROUP, cx)
                                    .absolute()
                                    .right(rem_px(6.))
                                    .bottom(rem_px(8.))
                                    .on_click(cx.listener(move |this, e: &ClickEvent, window, cx| {
                                        cx.stop_propagation();
                                        if e.is_keyboard() {
                                            // the card takes its button along, and the keys would have no place
                                            window.focus_next(cx);
                                        }
                                        this.dismiss(&subjects, how, cx);
                                    }))
                                    .test_support(),
                            )
                        })
                        .test_support()
                        .context_menu({
                            let (logs, members) = (cx.entity().downgrade(), card.members.clone());
                            let subjects = card.subjects.clone();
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
                                let reported = logs.clone();
                                let menu = menu.item(report_item(move |window, cx| {
                                    reported.update(cx, |l, cx| l.report_finding(&members, window, cx)).ok();
                                }));
                                let offered: &[Dismiss] = match aside {
                                    _ if stale => return menu,
                                    true => &[Dismiss::TakeBack],
                                    false => &[Dismiss::UntilNext, Dismiss::Never],
                                };
                                offered.iter().fold(menu.separator(), |menu, &how| {
                                    let (logs, subjects) = (logs.clone(), subjects.clone());
                                    let item = PopupMenuItem::new(how.label()).icon(Icon::new(how.icon()));
                                    menu.item(item.on_click(move |_, _, cx| {
                                        logs.update(cx, |l, cx| l.dismiss(&subjects, how, cx)).ok();
                                    }))
                                })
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
                    .children(self.status.filter(|s| !s.crash_reports && !any_crash).map(|_| {
                        div()
                            .text_size(t.caption)
                            .text_color(t.text_tertiary)
                            .mr(rem_px(12.))
                            .child("Crash reports need systemd-coredump")
                    }))
                    .children(set_aside.map(|link| link.when(more.is_some(), |d| d.mr(rem_px(8.)))))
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
    use gpui::{Entity, Modifiers, TestAppContext, VisualTestContext};
    use journal::Entry;
    use journal::categories::ids;

    use super::super::Logs;
    use super::super::model::{SavedFilter, SavedRange, Span};
    use super::super::testing::{crashing, entries, open, shown};
    use super::Dismiss;
    use crate::data::logs::fake;
    use crate::ui::shell::{Shell, Tab, navigate, settle};
    use crate::ui::views::View;
    use crate::ui::widgets::range::Range;
    use crate::ui::widgets::{met, press};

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

    /// The program of each card and how many crashes it holds: what asks for attention, then what was dismissed.
    type Programs = Vec<(String, usize)>;

    fn programs(logs: &Entity<Logs>, cx: &mut VisualTestContext) -> (Programs, Programs) {
        shown(logs, cx);
        logs.read_with(cx, |l, _| {
            let index = l.scan.index();
            let of = |cards: &[super::Card]| {
                let of = |c: &super::Card| (index.findings()[c.members[0]].data["comm"].clone(), c.members.len());
                cards.iter().map(of).collect()
            };
            (of(&l.view.cards), of(&l.view.dismissed))
        })
    }

    fn dismiss(logs: &Entity<Logs>, program: &str, how: Dismiss, cx: &mut VisualTestContext) {
        logs.update(cx, |l, cx| {
            let mut cards = l.view.cards.iter().chain(&l.view.dismissed);
            let about = |c: &&super::Card| c.subjects.keys().any(|key| key.ends_with(program));
            let subjects = cards.find(about).expect("a card of it").subjects.clone();
            l.dismiss(&subjects, how, cx);
        });
    }

    fn crash_again(mut all: Vec<Entry>, comm: &str) -> Vec<Entry> {
        let extra = [("MESSAGE_ID", ids::COREDUMP), ("COREDUMP_COMM", comm), ("_COMM", comm)];
        let after = all.last().unwrap().t_us + 5_000_000;
        all.push(fake::entry(after, 2, "systemd-coredump", "dumped core", &extra));
        all
    }

    /// Leaves the page and comes back to a journal that has gone on.
    fn reopen(all: Vec<Entry>, cx: &mut VisualTestContext) -> Entity<Logs> {
        fake::install(all);
        for tab in [Tab::Disk, Tab::Logs] {
            cx.update(|_, cx| navigate(tab, View::Main, Default::default(), cx));
            settle(cx);
        }
        let root = cx.update(|window, _| {
            window
                .root::<gpui_component::Root>()
                .flatten()
                .expect("the window's root")
        });
        let shell = root.read_with(cx, |root, _| {
            root.view().clone().downcast::<Shell>().expect("the shell")
        });
        shell.read_with(cx, |shell, _| shell.screen().expect("Logs is open"))
    }

    fn one(program: &str, crashes: usize) -> (String, usize) {
        (program.to_owned(), crashes)
    }

    #[gpui::test]
    fn what_was_dealt_with_asks_no_more_but_its_lines_stay_in_the_log(cx: &mut TestAppContext) {
        let (logs, cx) = open(crashing(), cx);
        let lines = shown(&logs, cx);
        let bars = |cx: &mut VisualTestContext| logs.read_with(cx, |l, _| l.view.tallies.clone());
        let tallies = bars(cx);
        dismiss(&logs, "new", Dismiss::UntilNext, cx);
        assert_eq!(programs(&logs, cx), (vec![one("old", 1)], vec![one("new", 1)]));
        assert_eq!(
            (shown(&logs, cx), bars(cx)),
            (lines, tallies),
            "only the cards ask for attention"
        );
    }

    #[gpui::test]
    fn the_next_crash_of_a_dismissed_program_is_news_and_an_unwanted_one_never(cx: &mut TestAppContext) {
        let (logs, cx) = open(crashing(), cx);
        shown(&logs, cx);
        dismiss(&logs, "new", Dismiss::UntilNext, cx);
        dismiss(&logs, "old", Dismiss::Never, cx);
        let logs = reopen(crash_again(crash_again(crashing(), "new"), "old"), cx);
        let (cards, dismissed) = programs(&logs, cx);
        assert_eq!(cards, [one("new", 1)], "without the crash that was dealt with");
        assert_eq!(dismissed, [one("old", 2), one("new", 1)]);
    }

    #[gpui::test]
    fn show_again_brings_back_either_kind_and_the_page_goes_back_to_the_findings(cx: &mut TestAppContext) {
        let (logs, cx) = open(crashing(), cx);
        shown(&logs, cx);
        dismiss(&logs, "new", Dismiss::UntilNext, cx);
        dismiss(&logs, "old", Dismiss::Never, cx);
        assert_eq!(programs(&logs, cx).0, []);
        assert!(met(cx).iter().any(|e| e.label() == Some("Show the dismissed findings")));
        logs.update(cx, |l, cx| l.set_aside(true, cx));
        dismiss(&logs, "new", Dismiss::TakeBack, cx);
        assert_eq!(programs(&logs, cx), (vec![one("new", 1)], vec![one("old", 1)]));
        assert!(logs.read_with(cx, |l, _| l.aside), "the other one may be wanted too");
        dismiss(&logs, "old", Dismiss::TakeBack, cx);
        assert_eq!(programs(&logs, cx).1, []);
        assert!(!logs.read_with(cx, |l, _| l.aside), "an empty list is no place to stay");
    }

    #[gpui::test]
    fn the_button_dismisses_without_narrowing_the_list(cx: &mut TestAppContext) {
        let (logs, cx) = open(crashing(), cx);
        let lines = shown(&logs, cx);
        let found = met(cx).into_iter().find(|e| e.label() == Some("Dismiss"));
        let at = found.expect("a button with a name").bounds().center();
        cx.simulate_click(at, Modifiers::default());
        assert_eq!(programs(&logs, cx).1.len(), 1);
        assert_eq!(shown(&logs, cx), lines);
        assert_eq!(logs.read_with(cx, |l, _| l.controls.finding.clone()), None);
    }

    #[gpui::test]
    fn the_keys_reach_the_button_and_go_on_to_the_next_card(cx: &mut TestAppContext) {
        let (logs, cx) = open(crashing(), cx);
        shown(&logs, cx);
        // a stop of Tab does not tell tests that it has the keys, but only a card's menu offers this
        let on_card = |cx: &mut VisualTestContext| {
            press("tab", cx);
            press("shift-f10", cx);
            let offered = met(cx).iter().any(|e| e.label() == Some(Dismiss::Never.label()));
            if met(cx).iter().any(|e| e.path().last() == Some(&"popup-menu".into())) {
                press("escape", cx);
            }
            offered
        };
        assert!((0..80).any(|_| on_card(cx)));
        press("tab", cx);
        press("enter", cx);
        assert_eq!(programs(&logs, cx).1.len(), 1);
        assert_eq!(logs.read_with(cx, |l, _| l.controls.finding.clone()), None);
        press("tab", cx);
        press("enter", cx);
        assert_eq!(
            programs(&logs, cx).0,
            [],
            "the next card had the keys, not the start of the window"
        );
    }

    #[gpui::test]
    fn dismissing_what_the_list_is_narrowed_to_shows_all_entries_again(cx: &mut TestAppContext) {
        let (logs, cx) = open(crashing(), cx);
        let lines = shown(&logs, cx);
        logs.update(cx, |l, cx| {
            let members = l.view.cards[0].members.clone();
            l.set_finding(Some(members), cx);
        });
        assert_eq!(shown(&logs, cx), 1);
        let program = programs(&logs, cx).0.remove(0).0;
        dismiss(&logs, &program, Dismiss::UntilNext, cx);
        assert_eq!(shown(&logs, cx), lines);
    }
}
