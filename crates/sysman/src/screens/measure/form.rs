use gpui::{
    Context, Div, Focusable, IntoElement, ParentElement, StatefulInteractiveElement, Styled, Window, div,
    prelude::FluentBuilder,
};
use gpui_base::TestSupportExt as _;
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::input::{Input, Textarea};
use gpui_component::notification::Notification;
use gpui_component::tooltip::Tooltip;
use gpui_component::{Disableable, Icon, Sizable, WindowExt};
use gpui_kit_assets::IconName;

use super::Measure;
use super::model::{EXAMPLES, Form, OFTEN};
use crate::data::measure::{advice, as_command};
use crate::ui::theme::{rem_px, theme};
use crate::ui::widgets::button::{labelled, named};
use crate::ui::widgets::keys::keys;
use crate::ui::widgets::panel::frame;
use crate::ui::widgets::permission::warning;
use crate::ui::widgets::ring::{field_ring, ring, tab_leaves};
use crate::ui::widgets::segmented::segmented;
use crate::ui::widgets::start_card::start_card;
use crate::ui::widgets::text::{body_said, footnote, footnote_said};
use crate::ui::widgets::tick::tick;
use crate::ui::widgets::toolbar::field;

const WARM_UP: &str =
    "The first run is often slower, as Linux has to read from the disk what the others find in memory";

fn line() -> Div {
    div()
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap_x(rem_px(14.))
        .gap_y(rem_px(8.))
}

/// What the user should know of every command that is run here.
fn as_you(form: &Form) -> String {
    let times = form.how_often().unwrap_or(1) + u32::from(form.warm_up);
    let often = match times {
        1 => String::new(),
        n => format!(" It runs {n} times, one after the other, and so does all that it changes."),
    };
    format!(
        "It runs as you and with your rights, as in a terminal, but nobody can answer when it asks something.{often}"
    )
}

impl Measure {
    pub(super) fn form(&self, window: &Window, cx: &Context<Self>) -> Div {
        let t = theme(cx);
        let desk = self.desk.read(cx);
        let form = &desk.form;
        let fields = self.fields.as_ref();
        let radius = rem_px(8.);
        let command = div()
            .relative()
            .flex()
            .flex_row()
            .items_start()
            .gap(rem_px(4.))
            .pl(rem_px(9.))
            .pr(rem_px(2.))
            .py(rem_px(4.))
            .rounded(radius)
            .bg(if t.mode.is_dark() { t.card } else { t.panel })
            .border_1()
            .border_color(t.control_border)
            .child(
                Icon::new(IconName::SquareTerminal)
                    .small()
                    .flex_shrink_0()
                    .mt(rem_px(6.))
                    .text_color(t.text_secondary),
            )
            .children(fields.map(|fields| {
                tab_leaves(div()).flex_1().min_w_0().child(
                    Textarea::new(&fields.command)
                        .appearance(false)
                        .small()
                        .font_family(t.mono.clone())
                        .aria_label("The command to run and measure"),
                )
            }))
            .children(fields.map(|fields| field_ring(&fields.command, radius)));
        let choose = named(Button::new("measure-folder"), "Choose the folder")
            .ghost()
            .xsmall()
            .icon(Icon::new(IconName::Ellipsis))
            .on_click(cx.listener(|this, _, window, cx| this.choose_folder(window, cx)));
        let folder = field(
            IconName::Folder,
            fields.map(|fields| &fields.folder),
            Vec::new(),
            Some(choose.into_any_element()),
            cx,
        );
        let this = cx.entity().downgrade();
        let often = OFTEN.map(|n| (Some(n), n.to_string()));
        let often = segmented(
            "measure-often",
            often.into_iter().chain([(None, "Other".into())]),
            &form.runs,
            move |runs, _, cx| {
                this.update(cx, |this, cx| this.edit(|desk| desk.form.runs = runs, cx))
                    .ok();
            },
            cx,
        );
        let typed = fields.filter(|_| form.runs.is_none()).map(|fields| {
            div().w(rem_px(64.)).child(
                Input::new(&fields.typed)
                    .small()
                    .when(!fields.typed.focus_handle(cx).is_focused(window), |i| {
                        i.border_color(t.control_border)
                    })
                    .aria_label("How often, from 1 to 20"),
            )
        });
        let often = line()
            .gap_x(rem_px(8.))
            .child(footnote("How often", cx))
            .child(often.flex_shrink_0())
            .children(typed);
        let warm_up = form.warm_up;
        let label = "One run first that isn't counted";
        let warm_up = ring(tick("measure-warm-up", label, warm_up, cx), t.blue)
            .w_auto()
            .gap(rem_px(6.))
            .px(rem_px(4.))
            .rounded(rem_px(6.))
            .child(footnote(label, cx))
            .tooltip(|window, cx| Tooltip::new(WARM_UP).build(window, cx))
            .on_click(cx.listener(move |this, _, _, cx| this.edit(|desk| desk.form.warm_up = !warm_up, cx)))
            .test_support();
        let ready = !form.empty();
        let copy = labelled(
            Button::new("measure-copy-command").ghost().small(),
            "Copy as command",
            cx,
        )
        .icon(Icon::new(IconName::Copy))
        .tooltip("A line for a terminal that measures the same without sysman")
        .disabled(!ready)
        .tab_stop(ready)
        .on_click(cx.listener(|this, _, window, cx| this.copy_command(window, cx)));
        let start = labelled(Button::new("measure-start").small().primary(), "Run and Measure", cx)
            .disabled(!ready)
            .tab_stop(ready)
            .on_click(cx.listener(|this, _, _, cx| this.start(cx)));
        let key = if form.several_lines() { "ctrl-enter" } else { "enter" };
        let advice = advice(&form.command).map(|text| warning(text, cx));
        let problem = desk.problem.clone().map(|text| warning(text, cx));
        frame(cx)
            .gap(rem_px(10.))
            .child(command)
            .children(advice)
            .child(line().child(folder.max_w_full()).child(often).child(warm_up))
            .children(problem)
            .child(
                line()
                    .items_end()
                    .child(footnote_said(as_you(form), cx).flex_1().min_w(rem_px(220.)))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .flex_shrink_0()
                            .ml_auto()
                            .items_center()
                            .gap(rem_px(8.))
                            .child(copy)
                            .when(ready, |d| d.child(keys(key, cx)))
                            .child(start),
                    ),
            )
    }

    fn copy_command(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let form = &self.desk.read(cx).form;
        match form.place() {
            Ok(folder) => {
                let text = as_command(&form.command, &folder);
                cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
                window.push_notification(Notification::success("Copied, to paste into a terminal"), cx);
            }
            Err(why) => self.desk.update(cx, |desk, cx| {
                desk.problem = Some(why.into());
                cx.notify();
            }),
        }
    }

    pub(super) fn examples(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let t = theme(cx);
        let cards = EXAMPLES.iter().enumerate().map(|(i, example)| {
            start_card(("measure-example", i), example.icon, example.title, example.detail, cx)
                .on_click(cx.listener(move |this, _, _, cx| this.desk.update(cx, |desk, cx| desk.begin(example, cx))))
        });
        div()
            .w_full()
            .max_w(rem_px(520.))
            .mx_auto()
            .py(rem_px(12.))
            .flex()
            .flex_col()
            .gap(rem_px(8.))
            .child(
                body_said("See how long a command takes, and what it and all it starts use", cx)
                    .text_center()
                    .font_weight(t.weight_semibold),
            )
            .child(
                footnote_said("Type one above, or take one of these, which change nothing:", cx)
                    .text_center()
                    .pb(rem_px(6.)),
            )
            .children(cards)
    }
}
