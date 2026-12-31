use gpui::{
    AnyElement, App, Context, Div, ElementId, IntoElement, ParentElement, Stateful, StatefulInteractiveElement, Styled,
    Window, div, prelude::FluentBuilder,
};
use gpui_kit_assets::IconName;

use super::super::frame::Framed;
use super::super::inspector::FACT_LABEL;
use super::Boot;
use super::list::{Axis, display_name, kind};
use super::said::{is_last, noun, time};
use crate::data::boot::Activation;
use crate::data::desktop::Who;
use crate::data::why::unescape;
use crate::screens::processes::Icons;
use crate::screens::processes::unit_logs_query;
use crate::ui::context::{Link, Subject};
use crate::ui::shell::{Tab, navigate};
use crate::ui::theme::{rem_px, theme};
use crate::ui::views::View;
use crate::ui::widgets::app_icon::{service_icon, title_icon};
use crate::ui::widgets::inspector::{action, actions, fact, facts_card, section, sections, state_line, title};
use crate::ui::widgets::link_line::link_line_of;
use crate::ui::widgets::text::{caption, caption_said, footnote_said};

const CHAIN: &str = "What the end of the start waited for, one after the other. Each came after the one above it.";

pub fn sentence(u: &Activation, axis: &Axis) -> String {
    let began = format!("Began {} into the start", axis.since(u.start_us));
    let took = match u.length_us {
        None => format!("{began} and is not finished."),
        Some(0) => format!("{began} and was ready at once."),
        Some(us) => format!("{began} and took {}.", time(us)),
    };
    match &u.waited_for {
        Some(after) => format!("{took} Started right after {}.", unescape(after)),
        None => took,
    }
}

impl Boot {
    /// The log around the moment it began, known only while the log's last start is this one.
    pub(super) fn logs(&self, u: &Activation) -> Link {
        let query = Subject::LogQuery(unit_logs_query(&u.name));
        let boot = self.boot.as_ref().and_then(|b| b.as_ref().ok());
        let boots = self.trend.as_ref().and_then(|t| t.as_ref().ok());
        let at_us = boot
            .zip(boots)
            .filter(|(boot, boots)| is_last(boots, boot))
            .and_then(|(boot, boots)| {
                let end = boot.phases.last()?;
                let before = end.start_us + end.length_us? as i64 - u.start_us;
                boots.last()?.finished_us.checked_sub(u64::try_from(before).ok()?)
            });
        Link { at_us, ..query.into() }
    }

    pub(super) fn inspector(&self, cx: &mut Context<Self>) -> AnyElement {
        let this = cx.entity().downgrade();
        let body = sections();
        let rows = self.rows(cx);
        let Some(name) = rows.selected.clone() else {
            return body.into_any_element();
        };
        let t = theme(cx);
        let icon = title_icon(Some(Who::Unit(&name)), kind(&name).icon(), cx);
        let close = move |_: &mut Window, cx: &mut App| {
            this.update(cx, |this, cx| this.select(None, cx)).ok();
        };
        let head = title(icon, display_name(&name), unescape(&name), close, cx);
        let Some(u) = rows.get(&name).cloned() else {
            let text = if self.boot.is_none() {
                "Reading…"
            } else {
                "It was not started while this computer started, or it was started again since. \
                 systemd keeps only the latest start."
            };
            return body.child(head).child(footnote_said(text, cx)).into_any_element();
        };
        let axis = rows.axis;
        let word = match u.length_us {
            None => "Not finished",
            _ if rows.in_chain(&name) => "In the critical chain",
            _ => "Not in the critical chain",
        };
        let chained = rows.in_chain(&name);
        let colour = rows.colour(&u, t);
        let ready = u.length_us.map(|us| axis.since(u.start_us.saturating_add(us as i64)));
        let facts = facts_card(cx)
            .child(fact("Began at", axis.since(u.start_us), FACT_LABEL, cx))
            .children(ready.map(|at| fact("Ready at", at, FACT_LABEL, cx)))
            .children(u.length_us.map(|us| fact("Took", time(us), FACT_LABEL, cx)))
            .child(caption_said("Counted from the beginning of the start", cx));
        body.child(head)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(rem_px(8.))
                    .when(!rows.chain.is_empty() || u.length_us.is_none(), |d| {
                        d.child(state_line(colour, word, noun(&name), String::new(), cx))
                    })
                    .child(div().text_size(t.caption).child(sentence(&u, &axis)))
                    .child(self.buttons(&u)),
            )
            .child(facts)
            .children(u.waited_for.as_ref().filter(|_| !chained).map(|after| {
                section(IconName::ArrowUp, "Started right after", cx).child(self.to_unit("boot-after", after, cx))
            }))
            .children(chained.then(|| self.chain(cx)))
            .into_any_element()
    }

    fn buttons(&self, u: &Activation) -> Div {
        let logs = self.logs(u);
        let unit = Subject::Unit {
            name: u.name.clone(),
            user: false,
        };
        actions()
            .child(
                action("boot-logs", IconName::FileText, "Logs")
                    .on_click(move |_, _, cx| navigate(Tab::Logs, View::Main, logs.clone(), cx)),
            )
            .child(
                action("boot-unit", IconName::Layers, "In Services")
                    .on_click(move |_, _, cx| navigate(Tab::Services, View::Main, unit.clone().into(), cx)),
            )
    }

    fn to_unit(&self, id: impl Into<ElementId>, name: &str, cx: &mut Context<Self>) -> Stateful<Div> {
        let t = theme(cx);
        let rows = self.rows(cx);
        let selected = rows.selected.as_deref() == Some(name);
        let took = rows.get(name).and_then(|u| u.length_us).filter(|us| *us > 0).map(time);
        let to = name.to_owned();
        let name_said = match &took {
            Some(took) => format!("{}, took {took}", display_name(name)),
            None => display_name(name),
        };
        let card = service_icon(name, kind(name).icon(), &Icons::index(cx), 16.);
        link_line_of(id, [card], display_name(name), cx)
            .aria_label(name_said)
            .aria_selected(selected)
            .when(selected, |d| d.bg(t.row_selected))
            .children(took.map(|took| caption(took, cx).flex_shrink_0().font_features(t.numbers.clone())))
            .on_click(cx.listener(move |this, _, window, cx| this.go_to(to.clone(), window, cx)))
    }

    fn chain(&self, cx: &mut Context<Self>) -> Div {
        let names: Vec<String> = self.rows(cx).chain.iter().rev().map(|l| l.name.clone()).collect();
        let lines: Vec<_> = names
            .iter()
            .enumerate()
            .map(|(i, name)| self.to_unit(("boot-chain", i), name, cx))
            .collect();
        section(IconName::Waypoints, "Critical chain", cx)
            .child(caption_said(CHAIN, cx))
            .child(div().flex().flex_col().children(lines))
    }
}
