use gpui::{AnyElement, App, Context, Div, IntoElement, ParentElement, Styled, div, prelude::FluentBuilder, px};
use gpui_component::{Icon, Sizable};
use gpui_kit_assets::IconName;

use super::invented::{Answer, Curve, Do, Figure, LogLine, Topic, Try, answer};
use super::{Assistant, Help, Stage};
use crate::charts::trend::{TrendChart, YScale};
use crate::ui::context::{Link, Subject};
use crate::ui::shell::{Tab, navigate};
use crate::ui::theme::{rem_px, theme};
use crate::ui::views::View;
use crate::ui::widgets::button::button;
use crate::ui::widgets::callout::tile;
use crate::ui::widgets::chain::chain;
use crate::ui::widgets::confirm::Confirm;
use crate::ui::widgets::fold::fold;
use crate::ui::widgets::hairline_top;
use crate::ui::widgets::inspector::{action, actions, copyable, fact, facts_card};
use crate::ui::widgets::mark::{Tone, badge, dot, row_mark};
use crate::ui::widgets::panel::{caption_label, frame};
use crate::ui::widgets::rows::cell;
use crate::ui::widgets::state::spinner;
use crate::ui::widgets::text::{body, caption, footnote, mono, proportion};

const CHART_HEIGHT: f32 = 110.;
const FACT_LABEL: f32 = 110.;

pub(super) fn part(label: &str, cx: &App) -> Div {
    div().flex().flex_col().gap(rem_px(8.)).child(caption_label(label, cx))
}

pub(super) fn headline(icon: IconName, tint: gpui::Hsla, text: impl Into<gpui::SharedString>, cx: &App) -> Div {
    let t = theme(cx);
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(rem_px(12.))
        .child(tile(icon, tint))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_size(t.card_value)
                .font_weight(t.weight_semibold)
                .child(text.into()),
        )
}

/// A thing to do or that was done, what it means, and its button at the end.
pub(super) fn step(first: bool, title: &'static str, detail: impl Into<gpui::SharedString>, cx: &App) -> Div {
    let t = theme(cx);
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(rem_px(12.))
        .py(rem_px(8.))
        .when(!first, |d| hairline_top(d, t))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(2.))
                .child(body(title, cx).font_weight(t.weight_medium))
                .child(footnote(detail, cx)),
        )
}

pub(super) fn lines(lines: &'static [LogLine], cx: &App) -> Div {
    let t = theme(cx);
    div()
        .flex()
        .flex_col()
        .gap(rem_px(4.))
        .text_size(t.caption)
        .font_features(t.numbers.clone())
        .children(lines.iter().map(|l| {
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(rem_px(10.))
                .child(row_mark(l.tone, t))
                .child(cell(l.at, 54., cx))
                .child(cell(l.from, 80., cx).truncate())
                .child(mono(l.text, cx).flex_1().min_w_0().truncate())
        }))
}

impl Help {
    pub(super) fn chart(&self, curve: &Curve, colour: gpui::Hsla, label: &'static str, cx: &App) -> TrendChart {
        let t = theme(cx);
        let mut chart = TrendChart::new(self.chart.clone(), 1, curve.span, curve.width_s as f64, 90.)
            .line(curve.data.clone(), colour, label)
            .fill()
            .y(YScale::Fixed(0., 100.))
            .height(px(CHART_HEIGHT));
        for &(at, value) in &curve.peaks {
            chart = chart.marker(at, value, Tone::Warning.colour(t));
        }
        chart
    }

    pub(super) fn answer(
        &self,
        i: usize,
        topic: Topic,
        tried: Option<(usize, Stage)>,
        open: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let a = answer(topic);
        let t = theme(cx);
        let tint = a.tone.colour(t);
        let head = headline(a.icon, tint, a.problem, cx).child(badge(a.sure, t.text_secondary, cx).flex_shrink_0());
        let why = part("Why sysman thinks so", cx).children(a.why.iter().map(|line| {
            div()
                .flex()
                .flex_row()
                .items_start()
                .gap(rem_px(9.))
                .child(dot(t.text_tertiary, 4.).mt(rem_px(8.)))
                .child(body(*line, cx).min_w_0())
        }));
        let tries = part("What to try", cx).gap(px(2.)).children(
            a.tries
                .iter()
                .enumerate()
                .map(|(n, t)| self.attempt(n, t, tried.filter(|(at, _)| *at == n).map(|(_, s)| s), cx)),
        );
        let this = cx.entity().downgrade();
        let details = div()
            .flex()
            .flex_col()
            .gap(rem_px(12.))
            .child(fold(("help-details", i), "Details", open, move |_, cx| {
                this.update(cx, |this, cx| this.toggle(i, cx)).ok();
            }))
            .when(open, |d| d.child(details(a, cx)));
        frame(cx)
            .gap(rem_px(14.))
            .child(head)
            .child(why)
            .children(self.figure(a, topic, cx))
            .child(tries)
            .child(details)
    }

    fn figure(&self, a: &'static Answer, topic: Topic, cx: &App) -> Option<Div> {
        let t = theme(cx);
        match a.figure {
            Figure::None => None,
            Figure::Chain(label) => Some(part(label, cx).child(chain(a.chain, cx))),
            Figure::Shares(label, shares) => {
                let shares =
                    div()
                        .flex()
                        .flex_row()
                        .flex_wrap()
                        .gap(rem_px(16.))
                        .children(shares.iter().enumerate().map(|(n, &(name, value, share))| {
                            let colour = if n == 0 { a.tone.colour(t) } else { t.text_tertiary };
                            div()
                                .flex_1()
                                .min_w(rem_px(130.))
                                .flex()
                                .flex_col()
                                .gap(rem_px(5.))
                                .child(
                                    div()
                                        .flex()
                                        .flex_row()
                                        .gap(rem_px(8.))
                                        .text_size(t.caption)
                                        .child(div().flex_1().min_w_0().truncate().child(name))
                                        .child(
                                            div()
                                                .font_weight(t.weight_semibold)
                                                .font_features(t.numbers.clone())
                                                .child(value),
                                        ),
                                )
                                .child(proportion(share, colour, cx))
                        }));
                let chart = (topic == Topic::Slow).then(|| {
                    part("Processor in use, last hour", cx).child(self.chart(&self.curves.1, t.green, "Processor", cx))
                });
                Some(
                    div()
                        .flex()
                        .flex_col()
                        .gap(rem_px(18.))
                        .child(part(label, cx).child(shares))
                        .children(chart),
                )
            }
        }
    }

    fn attempt(&self, n: usize, t: &'static Try, stage: Option<Stage>, cx: &mut Context<Self>) -> AnyElement {
        let row = step(n == 0, t.title, t.detail, cx);
        let Some((label, act)) = &t.act else {
            return row.into_any_element();
        };
        let go = || button(("help-try", n), *label, cx);
        let row = match act {
            Do::Run { .. } => {
                row.child(go().on_click(cx.listener(move |this, _, _, cx| this.change(cx, |talk| talk.try_out(n)))))
            }
            Do::Stop {
                title, explain, action, ..
            } => {
                let this = cx.entity().downgrade();
                row.child(go().on_click(move |_, window, cx| {
                    let this = this.clone();
                    Confirm {
                        title: (*title).into(),
                        explain: (*explain).into(),
                        action,
                        danger: true,
                    }
                    .ask(
                        move |_, cx| {
                            this.update(cx, |this, cx| this.change(cx, |talk| talk.try_out(n))).ok();
                        },
                        window,
                        cx,
                    )
                }))
            }
            Do::Copy(text) => row.child(go().icon(Icon::new(IconName::Copy)).on_click(cx.listener(
                move |this, _, _, cx| {
                    cx.write_to_clipboard(gpui::ClipboardItem::new_string((*text).into()));
                    this.change(cx, |talk| talk.try_out(n));
                    this.change(cx, |talk| talk.advance());
                },
            ))),
            Do::Open(tab, view) => row.child(go().on_click(move |_, _, cx| navigate(*tab, *view, Link::default(), cx))),
            Do::Ask(text, topic) => {
                row.child(go().on_click(cx.listener(move |this, _, _, cx| this.ask(text, Some(*topic), cx))))
            }
        };
        let outcome = stage.and_then(|stage| self.outcome(n, act, stage, cx));
        div().child(row).children(outcome).into_any_element()
    }

    fn outcome(&self, n: usize, act: &'static Do, stage: Stage, cx: &mut Context<Self>) -> Option<Div> {
        let (running, done, helped, undo) = match act {
            Do::Run {
                running,
                done,
                helped,
                undo,
            } => (*running, *done, *helped, *undo),
            Do::Stop { done, .. } => ("Stopping it…", *done, true, false),
            Do::Copy(_) => ("", "Copied. You can paste it into a message.", true, false),
            Do::Open(..) | Do::Ask(..) => return None,
        };
        let t = theme(cx);
        let line = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(rem_px(7.))
            .pb(rem_px(10.))
            .text_size(t.caption);
        Some(match stage {
            Stage::Running => line.child(spinner(cx)).child(running),
            Stage::Undone => line.text_color(t.text_secondary).child("Taken back."),
            Stage::Done => {
                let (icon, tone) = if helped {
                    (IconName::Check, Tone::Good)
                } else {
                    (IconName::CircleAlert, Tone::Warning)
                };
                let colour = tone.colour(t);
                line.child(Icon::new(icon).small().text_color(colour).flex_shrink_0())
                    .child(div().min_w_0().child(done))
                    .when(undo, |d| {
                        d.child(
                            action("help-try-undo", IconName::Undo2, "Take back").on_click(cx.listener(
                                move |this, _, _, cx| {
                                    this.change(cx, |talk| {
                                        if let Some(tried) = talk.tried() {
                                            *tried = Some((n, Stage::Undone));
                                        }
                                    })
                                },
                            )),
                        )
                    })
            }
        })
    }

    /// Under the newest answer: the way on when it was not enough.
    pub(super) fn not_solved(&self, cx: &mut Context<Self>) -> Div {
        let t = theme(cx);
        let label = match self.talk.assistant {
            Assistant::Missing => "Get more help".to_owned(),
            _ => format!("Continue with {}", self.talk.chosen),
        };
        let note = match self.talk.assistant {
            Assistant::Missing => "sysman has looked at everything it can by itself.",
            _ => "It starts from what sysman found. Nothing is sent before you have seen it.",
        };
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap(rem_px(12.))
            .pt(rem_px(12.))
            .px(t.panel_padding)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(body("Was this not enough?", cx).font_weight(t.weight_medium))
                    .child(footnote(note, cx)),
            )
            .child(
                button("help-go-on", label, cx)
                    .on_click(cx.listener(|this, _, _, cx| this.change(cx, |talk| talk.go_on()))),
            )
    }
}

fn details(a: &'static Answer, cx: &App) -> Div {
    let chained = !a.chain.is_empty() && !matches!(a.figure, Figure::Chain(_));
    div()
        .flex()
        .flex_col()
        .gap(rem_px(16.))
        .when(chained, |d| {
            d.child(part("What depends on what", cx).child(chain(a.chain, cx)))
        })
        .when(!a.lines.is_empty(), |d| {
            d.child(
                part("From the log", cx)
                    .child(lines(a.lines, cx))
                    .child(open_in_logs("help-details-log")),
            )
        })
        .child(facts_card(cx).children(a.facts.iter().map(|&(label, value)| fact(label, value, FACT_LABEL, cx))))
        .children(
            a.commands.iter().map(|&(label, command)| {
                facts_card(cx).child(copyable(label, label, Some(command.to_owned()), "", cx))
            }),
        )
}

pub(super) fn open_in_logs(id: &'static str) -> Div {
    actions().child(action(id, IconName::FileText, "Open in Logs").on_click(|_, _, cx| {
        let query = Subject::LogQuery("unit:wireplumber".into());
        navigate(Tab::Logs, View::Main, query.into(), cx)
    }))
}

pub(super) fn short(a: &'static Answer, cx: &App) -> Div {
    let t = theme(cx);
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(rem_px(8.))
        .child(Icon::new(a.icon).small().text_color(a.tone.colour(t)).flex_shrink_0())
        .child(body(a.problem, cx).min_w_0())
        .child(caption(a.sure, cx).flex_shrink_0())
}
