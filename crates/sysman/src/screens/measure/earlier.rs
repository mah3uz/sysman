use gpui::{
    AnyElement, Context, Div, InteractiveElement, IntoElement, ParentElement, SharedString, StatefulInteractiveElement,
    Styled, Window, div, prelude::FluentBuilder,
};
use gpui_base::TestSupportExt as _;
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::{Disableable, Icon, Sizable};
use gpui_kit_assets::IconName;
use jiff::Zoned;

use super::Measure;
use super::model::{Beside, HIDDEN, beside, short, when};
use crate::charts::format::{plural, span};
use crate::data::find_files::shown;
use crate::data::measure::Ended;
use crate::data::measure::history::{Kept, compare};
use crate::ui::theme::{rem_px, theme};
use crate::ui::widgets::button::{button, named};
use crate::ui::widgets::confirm::Confirm;
use crate::ui::widgets::hairline_top;
use crate::ui::widgets::panel::{frame, section};
use crate::ui::widgets::permission::note;
use crate::ui::widgets::ring::ring;
use crate::ui::widgets::text::{caption, caption_said, footnote_said, mono, proportion, said};
use crate::ui::widgets::tick::tick;

const FEW: usize = 6;

fn took(kept: &Kept) -> String {
    span(kept.time.middle as f64 / 1e6)
}

fn notes(kept: &Kept) -> String {
    let runs = (kept.runs > 1).then(|| format!("{} runs", kept.runs));
    let ended = match kept.ended {
        Ended::Code(0) => None,
        Ended::Code(code) => Some(format!("ended with code {code}")),
        Ended::Signal(signal) => Some(format!("ended by signal {signal}")),
        Ended::OutOfMemory => Some("memory ran out".into()),
        Ended::Stopped => Some("stopped by you".into()),
    };
    runs.into_iter().chain(ended).collect::<Vec<_>>().join(" · ")
}

impl Measure {
    pub(super) fn earlier(&self, cx: &Context<Self>) -> Div {
        let desk = self.desk.read(cx);
        let now = Zoned::now();
        let trouble = desk.trouble.clone();
        let (same, others): (Vec<&Kept>, Vec<&Kept>) = desk.earlier.iter().partition(|kept| desk.is_same(kept));
        let all = same.len() + others.len();
        let few = if self.all_earlier { usize::MAX } else { FEW };
        let hidden = same.len().saturating_sub(few) + others.len().saturating_sub(few);
        let undo = desk.deleted.as_ref().map(|(_, kept)| {
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(rem_px(8.))
                .child(
                    footnote_said(format!("Deleted: {}, {}", when(kept.id, &now), took(kept)), cx)
                        .flex_1()
                        .min_w_0(),
                )
                .child(
                    button("measure-undo", "Undo", cx)
                        .xsmall()
                        .on_click(cx.listener(|this, _, _, cx| this.desk.update(cx, |desk, cx| desk.undo(cx)))),
                )
        });
        let hint = match (all, desk.chosen.len()) {
            (0, _) => "What you measure is kept here, for you alone, to compare with later.",
            (1, _) => "Run it again to compare the two.",
            (_, 1) => "Tick another one to compare the two.",
            _ => "Tick two to see them side by side.",
        };
        let group = |title: Option<&'static str>, kept: Vec<&Kept>, with_command: bool| {
            (!kept.is_empty()).then(|| {
                let rows = kept.into_iter().take(few);
                div()
                    .flex()
                    .flex_col()
                    .children(title.map(|title| caption_said(title, cx).pb(rem_px(2.))))
                    .children(rows.map(|kept| self.run_row(kept, with_command, &now, cx)))
            })
        };
        let alone = same.is_empty();
        section(IconName::Clock, "Earlier runs", cx)
            .gap(rem_px(10.))
            .child(footnote_said(hint, cx))
            .children(trouble.map(|why| note(IconName::TriangleAlert, Some(theme(cx).orange), why, cx)))
            .children(undo)
            .children(group(Some("The same command"), same, false))
            .children(group((!alone).then_some("Other commands"), others, true))
            .when(all > 0, |d| {
                d.child(
                    div()
                        .flex()
                        .flex_row()
                        .flex_wrap()
                        .items_center()
                        .ml(rem_px(-6.))
                        .when(hidden > 0 || self.all_earlier, |d| {
                            let label = if self.all_earlier {
                                "Show fewer".into()
                            } else {
                                format!("Show {hidden} more")
                            };
                            d.child(
                                Button::new("measure-more")
                                    .ghost()
                                    .xsmall()
                                    .label(label)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.all_earlier = !this.all_earlier;
                                        cx.notify();
                                    })),
                            )
                        })
                        .child(div().flex_1())
                        .child(
                            Button::new("measure-delete-all")
                                .ghost()
                                .xsmall()
                                .label("Delete all…")
                                .on_click(cx.listener(|this, _, window, cx| this.ask_delete_all(window, cx))),
                        ),
                )
            })
    }

    fn run_row(&self, kept: &Kept, with_command: bool, now: &Zoned, cx: &Context<Self>) -> Div {
        let t = theme(cx);
        let desk = self.desk.read(cx);
        let id = kept.id;
        let (at, took) = (when(id, now), took(kept));
        let of = if with_command {
            format!("{}, {at}, {took}", short(&kept.command))
        } else {
            format!("{at}, {took}")
        };
        let on = desk.chosen.contains(&id);
        let tick = ring(tick(("measure-compare", id), format!("Compare {of}"), on, cx), t.blue)
            .rounded(rem_px(6.))
            .on_click(cx.listener(move |this, _, _, cx| this.desk.update(cx, |desk, cx| desk.choose(id, !on, cx))))
            .test_support();
        let free = desk.going.is_none();
        let again = named(
            Button::new(("measure-again", id)),
            match (kept.whole, free) {
                (false, _) => format!("Can't be run again from here: {of}"),
                (_, false) => format!("Once the command has ended, fill in again: {of}"),
                _ => format!("Fill in again, without running it: {of}"),
            },
        )
        .ghost()
        .xsmall()
        .icon(Icon::new(IconName::PencilLine))
        .disabled(!kept.whole || !free)
        .tab_stop(kept.whole && free)
        .on_click(cx.listener(move |this, _, _, cx| this.desk.update(cx, |desk, cx| desk.again(id, cx))));
        let delete = named(Button::new(("measure-delete", id)), format!("Delete {of}"))
            .ghost()
            .xsmall()
            .icon(Icon::new(IconName::X))
            .on_click(cx.listener(move |this, _, _, cx| this.desk.update(cx, |desk, cx| desk.delete(id, cx))));
        let (shown_now, notes) = (desk.is_result(kept), notes(kept));
        let what = div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_baseline()
                    .gap(rem_px(8.))
                    .font_features(t.numbers.clone())
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_size(t.panel_title)
                            .font_weight(t.weight_semibold)
                            .child(said(took)),
                    )
                    .child(
                        caption_said(if shown_now { "Just now".to_owned() } else { at }, cx)
                            .min_w_0()
                            .truncate(),
                    ),
            )
            .when(with_command, |d| {
                d.child(mono(short(&kept.command), cx).truncate())
                    .child(caption(shown(&kept.folder), cx).truncate())
            })
            .when(!notes.is_empty(), |d| d.child(caption_said(notes, cx)))
            .when(!kept.whole, |d| d.child(caption_said(HIDDEN, cx)));
        hairline_top(div(), t)
            .flex()
            .flex_row()
            .items_start()
            .gap(rem_px(8.))
            .py(rem_px(7.))
            .child(div().child(tick))
            .child(what)
            .child(div().flex().flex_row().flex_shrink_0().child(again).child(delete))
    }

    fn ask_delete_all(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let desk = self.desk.clone();
        let all = desk.read(cx).earlier.len();
        Confirm {
            title: "Delete all earlier runs?".into(),
            explain: format!(
                "{} of every command, with their times and numbers. This can't be undone.",
                plural(all, "run", "runs")
            )
            .into(),
            action: "Delete All",
            danger: true,
        }
        .ask(move |_, cx| desk.update(cx, |desk, cx| desk.delete_all(cx)), window, cx);
    }

    pub(super) fn comparison(&self, cx: &Context<Self>) -> Option<Div> {
        let t = theme(cx);
        let desk = self.desk.read(cx);
        let [before, after] = desk.compared()?;
        let found = compare(after, before);
        let now = Zoned::now();
        let close = named(Button::new("measure-compare-close"), "Close the comparison")
            .ghost()
            .xsmall()
            .icon(Icon::new(IconName::X))
            .on_click(cx.listener(|this, _, _, cx| {
                this.desk.update(cx, |desk, cx| {
                    desk.chosen.clear();
                    cx.notify();
                })
            }));
        let one = before.same_command(after);
        let head = |kept: &Kept| {
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .child(
                    div()
                        .text_size(t.caption)
                        .font_weight(t.weight_semibold)
                        .child(said(when(kept.id, &now))),
                )
                .when(!one, |d| d.child(mono(short(&kept.command), cx).truncate()))
                .child(caption_said(
                    match kept.runs {
                        1 => "One run".into(),
                        n => format!("The middle of {n} runs"),
                    },
                    cx,
                ))
        };
        let row = || {
            div()
                .flex()
                .flex_row()
                .items_start()
                .gap(rem_px(14.))
                .text_size(t.caption)
        };
        let label = || div().w(rem_px(112.)).flex_shrink_0();
        let change = || div().w(rem_px(130.)).flex_shrink_0();
        let rows = beside(before, after, &found.differences).into_iter().map(|line| {
            let Beside {
                what,
                values,
                shares,
                change: says,
            } = line;
            let known = shares.is_some();
            let [older, newer] = [0, 1].map(|i| {
                let colour = if i == 0 { t.text_tertiary } else { t.blue };
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(rem_px(4.))
                    .font_features(t.numbers.clone())
                    .child(said(values[i].clone()))
                    .children(shares.map(|shares| proportion(shares[i], colour, cx)))
            });
            let cells = row()
                .child(label().text_color(t.text_secondary).child(said(what)))
                .child(older)
                .child(newer)
                .when(known, |d| {
                    d.child(change().font_weight(t.weight_semibold).child(said(says.clone())))
                });
            div()
                .id(SharedString::from(what))
                .flex()
                .flex_col()
                .gap(rem_px(4.))
                .child(if known { cells } else { cells.child(change()) })
                .when(!known, |d| d.child(caption_said(says, cx)))
                .into_any_element()
        });
        let rows: Vec<AnyElement> = rows.collect();
        let cautions = found
            .cautions
            .into_iter()
            .map(|text| note(IconName::Info, None, text, cx));
        let title = section_title(close, cx);
        Some(
            frame(cx)
                .child(title)
                .when(one, |d| d.child(mono(short(&after.command), cx).truncate()))
                .child(
                    row()
                        .child(label())
                        .child(head(before))
                        .child(head(after))
                        .child(change()),
                )
                .children(rows)
                .children(cautions),
        )
    }
}

fn section_title(close: Button, cx: &gpui::App) -> impl IntoElement {
    crate::ui::widgets::panel::heading(IconName::Columns3, "Side by side", cx)
        .child(div().flex_1())
        .child(close)
}
