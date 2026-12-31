use std::ops::Range;

use gpui::{
    AnyElement, App, ContentMask, Context, Div, InteractiveElement, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, UnderlineStyle, Window, canvas, div, point, prelude::FluentBuilder, px,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::input::{Backspace, Enter, Escape, IndentInline, MoveDown, MoveUp};
use gpui_component::{Disableable, Icon, Selectable, Sizable};
use gpui_kit_assets::IconName;
use journal::findings::{FindingKind, Severity};
use journal::reader::{Access, Backend};

use super::{Logs, model};
use crate::data::logs::Problem;
use crate::ui::shell::Tab;
use crate::ui::theme::{Theme, rem_px, theme};
use crate::ui::views;
use crate::ui::widgets::chip::{chip, remove_button};
use crate::ui::widgets::mark::{Tone, dot, status};
use crate::ui::widgets::segmented::segmented;
use crate::ui::widgets::state::{banner, command};
use crate::ui::widgets::toolbar::{inspector_button, search_field, sidebar_button, toolbar};
use crate::ui::widgets::{hairline_bottom, hairline_top};

const STATUS_HEIGHT: f32 = 26.;
const PROBLEMS_SHOWN: usize = 3;
pub(crate) const JOIN_GROUP: &str = "sudo usermod -aG systemd-journal $USER";

pub(super) fn severity_colour(s: Severity, t: &Theme) -> gpui::Hsla {
    match s {
        Severity::High => Tone::Bad,
        Severity::Medium => Tone::Warning,
        Severity::Low => Tone::Notice,
    }
    .colour(t)
}

impl Logs {
    pub(super) fn toolbar(&self, window: &Window, cx: &Context<Self>) -> impl IntoElement {
        let t = theme(cx);
        let (selected, open) = (self.has_details(), self.inspector_open());
        let follows = self.span.reaches_now();
        let title = || {
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(rem_px(7.))
                .mr(rem_px(6.))
                .text_size(t.panel_title)
                .font_weight(t.weight_semibold)
                .child(Icon::new(IconName::FileText).size_4().text_color(t.text_secondary))
                .child("Logs")
                .into_any_element()
        };
        let views = views::switch(Tab::Logs, cx).map(IntoElement::into_any_element);
        toolbar(cx)
            .child(views.unwrap_or_else(title))
            .child(sidebar_button(&self.left, cx))
            .child(self.search(window, cx))
            .child(segmented(
                "logs-level",
                model::Level::ALL,
                &self.level(),
                {
                    let this = cx.entity().downgrade();
                    move |level, _, cx| {
                        this.update(cx, |this, cx| this.set_level(level, cx)).ok();
                    }
                },
                cx,
            ))
            .child(
                Button::new("logs-follow")
                    .ghost()
                    .small()
                    .icon(Icon::new(if self.following() {
                        IconName::Pause
                    } else {
                        IconName::Play
                    }))
                    .label(if self.following() { "Following" } else { "Follow" })
                    .selected(self.following())
                    .disabled(!follows || self.follow_capped())
                    .tooltip(match (follows, self.following()) {
                        (false, _) => "This range has ended; following needs one that reaches now",
                        _ if self.follow_capped() => {
                            "Stopped: the list holds as many entries as it keeps; narrow the range"
                        }
                        (true, true) => "Stop adding new entries as they arrive",
                        (true, false) => "Add new entries as they arrive",
                    })
                    .on_click(cx.listener(|this, _, _, cx| this.set_follow(!this.follow, cx))),
            )
            .child(self.marks_button(cx).ml_auto())
            .child(self.export_menu(cx))
            .child(
                inspector_button(Button::new("logs-inspector").small(), "entry", selected, open)
                    .selected(open)
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_inspector(cx))),
            )
    }

    /// Over the list, as it says what the list shows.
    pub(super) fn view_switch(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let this = cx.entity().downgrade();
        segmented(
            "logs-view",
            [(false, "Lines"), (true, "Similar")],
            &self.similar.on,
            move |similar, _, cx| {
                this.update(cx, |this, cx| this.show_similar(similar, cx)).ok();
            },
            cx,
        )
        .flex_shrink_0()
    }

    fn search(&self, window: &Window, cx: &Context<Self>) -> Div {
        let mut chips: Vec<AnyElement> = self.finding_chip(cx).into_iter().collect();
        chips.extend(self.chips(cx));
        let clear = (!chips.is_empty()).then(|| {
            remove_button("logs-clear", "Clear the search and every filter", cx)
                .mr(rem_px(6.))
                .on_click(cx.listener(|this, _, _, cx| this.clear_filters(cx)))
                .into_any_element()
        });
        search_field(self.input.as_ref(), chips, clear, cx)
            .on_action(cx.listener(|this, _: &Backspace, window, cx| this.edit_last_chip(window, cx)))
            .capture_action(cx.listener(|this, _: &MoveUp, _, cx| {
                if this.step_suggestion(-1, cx) {
                    cx.stop_propagation();
                }
            }))
            .capture_action(cx.listener(|this, _: &MoveDown, _, cx| {
                if !this.suggesting() {
                    this.open_suggestions(true, cx);
                } else if this.step_suggestion(1, cx) {
                    cx.stop_propagation();
                }
            }))
            .capture_action(cx.listener(|this, _: &IndentInline, window, cx| {
                if this.take_suggestion(true, window, cx) {
                    cx.stop_propagation();
                }
            }))
            .capture_action(cx.listener(|this, _: &Enter, window, cx| {
                if this.take_suggestion(false, window, cx) {
                    cx.stop_propagation();
                }
            }))
            .capture_action(cx.listener(|this, _: &Escape, _, cx| {
                if this.suggesting() {
                    this.open_suggestions(false, cx);
                    cx.stop_propagation();
                }
            }))
            .child(self.underlines(cx))
            .children(self.suggestions(window, cx))
    }

    /// Under the parts of the field that filter nothing.
    fn underlines(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let shift = self.text.len() - self.draft.len();
        let inside = |p: &Problem| Some(p.at.start.checked_sub(shift)?..p.at.end.checked_sub(shift)?);
        let ranges: Vec<Range<usize>> = self.problems().filter_map(inside).collect();
        let (input, colour) = (self.input.clone(), Tone::Bad.colour(theme(cx)));
        let paint = move |_, _, window: &mut Window, cx: &mut App| {
            let Some(input) = &input else { return };
            let input = input.read(cx);
            let style = UnderlineStyle {
                thickness: px(1.),
                color: Some(colour),
                wavy: true,
            };
            let mask = ContentMask {
                bounds: input.input_bounds(),
            };
            window.with_content_mask(Some(mask), |window| {
                for b in ranges.iter().filter_map(|r| input.range_to_bounds(r)) {
                    let at = point(b.left(), b.bottom() - px(3.));
                    window.paint_underline(at, b.size.width, &style);
                }
            });
        };
        canvas(|_, _, _| {}, paint).absolute().size_0()
    }

    /// What of the text cannot be used, except a value that is still to be typed.
    fn problems(&self) -> impl Iterator<Item = &Problem> {
        let typing = |p: &Problem| self.suggesting() && p.at.end == self.text.len() && p.text.ends_with([':', '=']);
        self.parsed.problems.iter().filter(move |p| !typing(p))
    }

    fn finding_chip(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let t = theme(cx);
        self.shown_card().map(|card| {
            let colour = severity_colour(card.severity, t);
            let content = div()
                .flex()
                .flex_row()
                .items_center()
                .gap(rem_px(4.))
                .child(dot(colour, 6.))
                .child(div().min_w_0().truncate().child(self.card_title(card)));
            chip(
                "logs-finding-chip",
                colour.opacity(0.14),
                content,
                "Show every entry again",
                cx.listener(|this, _, _, cx| this.set_finding(None, cx)),
                cx,
            )
            .into_any_element()
        })
    }

    /// What was not understood, and what was taken or is missing where the answer differs from what was asked.
    pub(super) fn problem_line(&self, cx: &Context<Self>) -> Option<Div> {
        let t = theme(cx);
        let starts = self.view.starts_us.filter(|_| self.has_journal()).map(|us| {
            let at = model::clock(us, "%-d %b %Y %H:%M:%S", &self.tz);
            format!("The journal starts at {at}, after this range begins")
        });
        let problems = self.problems().chain(&self.view.unknown).take(PROBLEMS_SHOWN);
        let notes: Vec<SharedString> = problems
            .map(|p| p.why.clone().into())
            .chain(
                self.parsed
                    .time_notes()
                    .iter()
                    .chain(&self.picked)
                    .map(|n| n.clone().into()),
            )
            .chain(self.nearest.clone())
            .chain(self.file_notes().into_iter().map(Into::into))
            .chain(starts.map(Into::into))
            .collect();
        let line = div()
            .flex()
            .flex_col()
            .flex_shrink_0()
            .px(rem_px(14.))
            .py(rem_px(4.))
            .text_size(t.caption)
            .text_color(t.text_secondary);
        (!notes.is_empty()).then(|| hairline_bottom(line, t).children(notes))
    }

    /// The access banner, or the note that no journal reader works, and the note that the list holds only the
    /// newest entries.
    pub(super) fn banner(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let capped = self.scan.index().dropped() > 0;
        let cap = capped.then(|| self.cap_banner(cx));
        let further = self.further_banner(cx);
        let below = (cap.is_some() || further.is_some()).then(|| div().children(cap).children(further));
        let status = self.status.filter(|_| self.has_journal());
        let own_only = status.is_some_and(|s| s.access == Access::OwnOnly);
        let (icon, text) = match status.map(|s| (s.backend, own_only)) {
            Some((None, _)) => (
                IconName::TriangleAlert,
                "The journal cannot be read: neither libsystemd nor journalctl is available.",
            ),
            Some((Some(_), true)) => (
                IconName::Lock,
                "Showing only your own entries; how boots ended needs the system journal. To read it, join the \
                 systemd-journal group and sign in again:",
            ),
            _ => return below.map(IntoElement::into_any_element),
        };
        let access = banner(icon, text, cx).when(own_only, |d| d.children(command(JOIN_GROUP, cx)));
        Some(div().flex().flex_col().child(access).children(below).into_any_element())
    }

    fn cap_banner(&self, cx: &Context<Self>) -> Div {
        let text = format!(
            "Showing the latest {} entries. For older ones, narrow the range.",
            model::thousands(self.scan.row_cap() as u64)
        );
        let around = self.hour_around().map(|us| {
            let at = model::clock(us, "%b %-d %H:%M", &self.tz);
            Button::new("logs-cap-hour")
                .outline()
                .xsmall()
                .flex_shrink_0()
                .label(format!("Show the hour around {at}"))
                .on_click(cx.listener(move |this, _, _, cx| this.show_hour_around(us, cx)))
        });
        banner(IconName::Info, text, cx).children(around).child(
            Button::new("logs-cap-custom")
                .outline()
                .xsmall()
                .flex_shrink_0()
                .label("Custom range…")
                .on_click(cx.listener(|this, _, window, cx| this.open_picker(window, cx))),
        )
    }

    pub(super) fn status_bar(&self, cx: &Context<Self>) -> impl IntoElement {
        let t = theme(cx);
        let state = self.scan.state();
        let (tone, summary) = if self.reading().state().is_running() || self.stale() {
            (Tone::Notice, format!("Reading {}", self.sources_name()))
        } else if let Some(e) = super::scan_failed(&state) {
            (Tone::Bad, format!("Could not read the journal: {e}"))
        } else if self.following() && state.is_following() {
            (Tone::Good, format!("Following {}", self.scope_name()))
        } else if self.follow_capped() {
            (
                Tone::Warning,
                format!(
                    "Stopped following at {} entries",
                    model::thousands(self.scan.row_cap() as u64)
                ),
            )
        } else {
            (Tone::Quiet, format!("Paused on {}", self.scope_name()))
        };
        let tallies = self.view.tallies.iter().take(5).map(|&(kind, n, units)| {
            let colour = severity_colour(kind.severity(), t);
            let colour = if kind == FindingKind::PackageChange {
                t.text_tertiary
            } else {
                colour
            };
            status(colour, model::tally_label(kind, n, units))
        });
        let saving = self.saving_line(cx);
        let idle = saving.is_none();
        let tallies = tallies.filter(|_| idle);
        let backend = match (self.scan.backend(), self.status.and_then(|s| s.backend)) {
            (Some(Backend::Journalctl), _) | (None, Some(Backend::Journalctl)) => "Journal through journalctl",
            _ => "Journal",
        };
        let beside = self.view.packages.map(str::to_string).into_iter();
        let named = self
            .has_journal()
            .then(|| backend.to_string())
            .into_iter()
            .chain(beside);
        let mut source = named.chain(self.files_name()).collect::<Vec<_>>().join(" and ");
        let took = self.scan.elapsed();
        if !took.is_zero() {
            source.push_str(&format!(" · read {:.2} s", took.as_secs_f64()));
        }
        hairline_top(
            div()
                .flex()
                .flex_row()
                .items_center()
                .flex_shrink_0()
                .gap(rem_px(14.))
                .h(rem_px(STATUS_HEIGHT))
                .px(rem_px(14.))
                .text_size(t.small_caption)
                .text_color(t.text_secondary)
                .font_features(t.numbers.clone()),
            t,
        )
        .child(status(tone.colour(t), summary).min_w_0().truncate())
        .children(saving)
        .children(tallies)
        .child(div().flex_1())
        .child(div().flex_shrink_0().child(source))
    }
}
