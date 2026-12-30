use gpui::{Context, Div, InteractiveElement, ParentElement, StatefulInteractiveElement, Styled, div};
use gpui_component::{Icon, Sizable};
use gpui_kit_assets::IconName;

use super::invented::{NOTICED, OFTEN, Topic, topic_of};
use super::{Help, column};
use crate::ui::theme::{rem_px, theme};
use crate::ui::widgets::button::button;
use crate::ui::widgets::callout::callout;
use crate::ui::widgets::mark::Tone;
use crate::ui::widgets::panel::{caption_label, heading};
use crate::ui::widgets::text::footnote;

impl Help {
    pub(super) fn start(&self, cx: &mut Context<Self>) -> Div {
        let t = theme(cx);
        let ask = div()
            .flex()
            .flex_col()
            .gap(rem_px(10.))
            .child(
                div()
                    .text_size(t.card_value)
                    .font_weight(t.weight_semibold)
                    .child("What's wrong?"),
            )
            .child(self.field("Ask", cx));
        let section = || div().flex().flex_col().gap(rem_px(10.));
        let known = if self.talk.noticed {
            section()
                .child(heading(IconName::Sparkles, "sysman noticed", cx))
                .children(NOTICED.into_iter().enumerate().map(|(i, (topic, title, detail))| {
                    let tint = Tone::Warning.colour(t);
                    let icon = super::invented::answer(topic).icon;
                    callout(icon, tint, title, detail, cx)
                        .id(("help-noticed", i))
                        .cursor_pointer()
                        .tab_index(0)
                        .hover(|d| d.bg(tint.opacity(0.13)))
                        .focus_visible(|d| d.border_color(t.blue))
                        .on_click(cx.listener(move |this, _, _, cx| this.ask(title, Some(topic), cx)))
                        .child(
                            Icon::new(IconName::ChevronRight)
                                .small()
                                .text_color(t.text_secondary)
                                .flex_shrink_0()
                                .my_auto(),
                        )
                }))
        } else {
            section().child(callout(
                IconName::CircleCheck,
                Tone::Good.colour(t),
                "All is well",
                "sysman saw nothing unusual in the last 24 hours. It looked at programs, memory, disks, temperature, \
                 the network and updates.",
                cx,
            ))
        };
        let often = section().child(caption_label("Often asked", cx)).child(self.often(cx));
        let moment = section()
            .child(caption_label("Did something odd just happen?", cx))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(rem_px(12.))
                    .child(
                        button("help-moment", "It just happened", cx)
                            .icon(Icon::new(IconName::Clock))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.ask("Something odd just happened", Some(Topic::Moment), cx)
                            })),
                    )
                    .child(footnote("sysman looks at what was unusual in the last minute.", cx).min_w_0()),
            );
        column(cx)
            .py(rem_px(36.))
            .flex()
            .flex_col()
            .gap(rem_px(28.))
            .child(ask)
            .child(known)
            .child(often)
            .child(moment)
    }
    pub(super) fn often(&self, cx: &mut Context<Self>) -> Div {
        div()
            .grid()
            .grid_cols(3)
            .gap(rem_px(8.))
            .children(OFTEN.into_iter().map(|(icon, text)| {
                button(text, text, cx)
                    .icon(Icon::new(icon))
                    .on_click(cx.listener(move |this, _, _, cx| this.ask(text, topic_of(text), cx)))
            }))
    }
}
