use gpui::{
    AnyElement, ClipboardItem, Context, Div, InteractiveElement, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, Window, div, list, prelude::FluentBuilder,
};
use gpui_base::TestSupportExt as _;
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::scroll::ScrollableElement;
use gpui_component::{Icon, Sizable};
use gpui_kit_assets::IconName;

use super::Measure;
use super::desk::{Going, Stopping};
use super::model::{Line, NOT_MEASURED, cores_words, printed_text, why_words};
use crate::charts::format::{bytes, span};
use crate::data::find_files::shown;
use crate::ui::theme::{rem_px, theme};
use crate::ui::widgets::button::{button, named};
use crate::ui::widgets::panel::{caption_label, frame};
use crate::ui::widgets::state::spinner;
use crate::ui::widgets::text::{caption, caption_said, footnote_said, mono, pair};

const OUTPUT: f32 = 170.;
const LINE: f32 = 17.;
const EDGE: f32 = 8.;
const COMMAND: f32 = 66.;
/// Keeps the place of a line that comes with the first reading.
const BLANK: &str = "\u{a0}";

/// The command and its folder, with all of a long one to scroll to.
pub(super) fn what(id: &'static str, command: &str, folder: &std::path::Path, cx: &gpui::App) -> Div {
    let t = theme(cx);
    div()
        .min_w_0()
        .flex()
        .flex_col()
        .gap(rem_px(3.))
        .child(
            div()
                .id(id)
                .max_h(rem_px(COMMAND))
                .overflow_y_scroll()
                .font_family(t.mono.clone())
                .text_size(t.panel_title)
                .child(crate::ui::widgets::text::said(command.to_owned())),
        )
        .child(caption_said(format!("In {}", shown(folder)), cx))
}

fn which(going: &Going) -> String {
    match going {
        going if going.warm_up => "The run first, which isn't counted".into(),
        going if going.of == 1 => "Running".into(),
        going => format!("Run {} of {}", going.run, going.of),
    }
}

impl Measure {
    pub(super) fn running(&self, _: &Window, cx: &Context<Self>) -> Div {
        let t = theme(cx);
        let desk = self.desk.read(cx);
        let Some(going) = &desk.going else { return div() };
        let time = span(going.took().as_secs_f64());
        let number = |label: &'static str, value: String, means: String| {
            pair(label, &format!("{value}. {means}"))
                .flex_1()
                .min_w(rem_px(120.))
                .flex()
                .flex_col()
                .gap(rem_px(3.))
                .child(caption_label(label, cx))
                .child(
                    div()
                        .text_size(t.card_value)
                        .font_weight(t.weight_semibold)
                        .font_features(t.numbers.clone())
                        .child(value),
                )
                .child(caption(means, cx))
                .test_support()
        };
        let numbers = going.now.as_ref();
        let processor = numbers.map(|n| n.user_us.and_then(|user| Ok(user + n.system_us?)));
        let processor = match processor {
            None => ("–".into(), BLANK.into()),
            Some(Err(why)) => (NOT_MEASURED.into(), why_words(why)),
            Some(Ok(us)) => {
                let cores = us as f64 / going.time.as_micros().max(1) as f64;
                (span(us as f64 / 1e6), cores_words(cores))
            }
        };
        let memory = match numbers.map(|n| n.memory) {
            None => ("–".into(), BLANK.into()),
            Some(Err(why)) => (NOT_MEASURED.into(), why_words(why)),
            Some(Ok(b)) => (bytes(b as f64), "At this moment, of all that runs".into()),
        };
        let figure = pair("Time", &time)
            .flex_shrink_0()
            .min_w(rem_px(150.))
            .flex()
            .flex_col()
            .gap(rem_px(2.))
            .child(caption_label("Time", cx))
            .child(
                div()
                    .text_size(t.figure)
                    .line_height(gpui::relative(1.1))
                    .font_weight(t.weight_semibold)
                    .font_features(t.numbers.clone())
                    .child(time),
            );
        let done = (!going.done.is_empty()).then(|| {
            let times: Vec<String> = going.done.iter().map(|d| span(d.as_secs_f64())).collect();
            caption_said(format!("So far: {}", times.join(", ")), cx).font_features(t.numbers.clone())
        });
        let head = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(rem_px(8.))
            .child(spinner(cx))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(t.panel_title)
                    .font_weight(t.weight_semibold)
                    .child(crate::ui::widgets::text::said(which(going))),
            );
        frame(cx)
            .child(head)
            .child(what("measure-running-command", &going.command, &going.folder, cx))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .items_start()
                    .gap_x(rem_px(20.))
                    .gap_y(rem_px(12.))
                    .child(figure)
                    .child(number("Processor time", processor.0, processor.1))
                    .child(number("Memory", memory.0, memory.1)),
            )
            .children(done)
            .child(self.stopping(going.stopping, cx))
            .child(self.output(true, cx))
    }

    fn stopping(&self, stopping: Stopping, cx: &Context<Self>) -> Div {
        let row = |button: AnyElement, means: &'static str| {
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(rem_px(10.))
                .child(button)
                .child(footnote_said(means, cx).flex_1().min_w_0())
        };
        match stopping {
            Stopping::No => row(
                button("measure-stop", "Stop", cx)
                    .icon(Icon::new(IconName::CircleStop))
                    .on_click(cx.listener(|this, _, _, cx| this.desk.update(cx, |desk, cx| desk.stop(cx))))
                    .into_any_element(),
                "Asks it and all it started to end, so that they can still save what they have.",
            ),
            Stopping::Asked => row(
                spinner(cx),
                "Asked to end. What is still there after five seconds is ended at once.",
            ),
            Stopping::Late => row(
                button("measure-stop-now", "Stop Now", cx)
                    .icon(Icon::new(IconName::CircleStop))
                    .on_click(cx.listener(|this, _, _, cx| this.desk.update(cx, |desk, _| desk.stop_now())))
                    .into_any_element(),
                "It is still busy with ending. This ends it at once, and what it has not saved is lost.",
            ),
        }
    }

    pub(super) fn copy_output(&self, cx: &Context<Self>) -> Button {
        named(Button::new("measure-copy-output"), "Copy what it printed")
            .ghost()
            .xsmall()
            .icon(Icon::new(IconName::Copy))
            .on_click(cx.listener(|this, _, _, cx| {
                let text = printed_text(&this.desk.read(cx).printed.shown);
                cx.write_to_clipboard(ClipboardItem::new_string(text));
            }))
    }

    /// What the command prints, newest at the end.
    pub(super) fn output(&self, live: bool, cx: &Context<Self>) -> Div {
        let t = theme(cx);
        let printed = &self.desk.read(cx).printed;
        let lines = printed.lines.clone();
        let nothing = lines.is_empty();
        let follow = live.then(|| {
            let follows = printed.follows;
            let (label, does) = if follows {
                ("Stop following", "Stays where it is while more is printed")
            } else {
                ("Follow", "Goes to the end, and stays there while more is printed")
            };
            Button::new("measure-follow")
                .ghost()
                .xsmall()
                .label(label)
                .tooltip(does)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.desk.update(cx, |desk, cx| {
                        desk.printed.follow(!follows);
                        cx.notify();
                    })
                }))
        });
        let head = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(rem_px(6.))
            .min_h(rem_px(20.))
            .child(caption_said("What it prints", cx).flex_1())
            .children(follow.filter(|_| !nothing))
            .when(!nothing, |d| d.child(self.copy_output(cx)));
        let height = match live {
            true => OUTPUT,
            false => (lines.len() as f32 * LINE + 2. * EDGE).min(OUTPUT),
        };
        let row = move |i: usize, _: &mut Window, cx: &mut gpui::App| {
            let t = theme(cx);
            let text = |text: &SharedString| match text.is_empty() {
                true => " ".into(),
                false => text.clone(),
            };
            let row = match lines.get(i) {
                Some(Line::Text(line)) => mono(text(line), cx),
                Some(Line::LeftOut(line)) => mono(line.clone(), cx)
                    .py(rem_px(4.))
                    .text_color(t.text_secondary)
                    .italic(),
                None => div(),
            };
            row.w_full()
                .px(rem_px(10.))
                .line_height(rem_px(LINE))
                .into_any_element()
        };
        let list = printed.list.clone();
        let area = div()
            .relative()
            .h(rem_px(height))
            .py(rem_px(EDGE))
            .rounded(t.sub_radius)
            .bg(t.card)
            .map(|d| match nothing {
                true => d.px(rem_px(10.)).child(caption_said("Nothing yet", cx)),
                false => d.child(list_of(&list, row)).vertical_scrollbar(&list),
            });
        div()
            .flex()
            .flex_col()
            .gap(rem_px(4.))
            .when(live, |d| d.child(head))
            .child(area)
    }
}

fn list_of(
    state: &gpui::ListState,
    row: impl FnMut(usize, &mut Window, &mut gpui::App) -> AnyElement + 'static,
) -> impl IntoElement {
    list(state.clone(), row).size_full()
}
