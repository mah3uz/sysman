use std::time::Duration;

use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, AppContext, Context, Div, Entity, Focusable, InteractiveElement, IntoElement, MouseButton,
    ParentElement, StatefulInteractiveElement, Styled, Window, deferred, div, relative,
};
use gpui_base::TestSupportExt as _;
use gpui_component::input::{Enter, Escape, InputEvent, InputState, MoveDown, MoveUp};

use super::{Activity, MOST, words};
use crate::charts::format::plural;
use crate::data::activity::{self as data, Subject as Whose, Suggestion};
use crate::data::logs::{Stop, now_us, user_id};
use crate::screens::processes::Icons;
use crate::ui::theme::sizes::BODY;
use crate::ui::theme::{rem_px, theme};
use crate::ui::widgets::app_icon::{room, who_icon};
use crate::ui::widgets::chip::{chip, words as said};
use crate::ui::widgets::popover::{dropdown, option};
use crate::ui::widgets::text::caption;
use crate::ui::widgets::toolbar::search_field;

const KIND: f32 = 5.75 * BODY;
const ICON: f32 = 16.;
const IN_CHIP: f32 = 14.;
/// Typing goes on; asking for every letter would read the history as often.
const PAUSE: Duration = Duration::from_millis(80);

#[derive(Default)]
pub struct Field {
    pub input: Option<Entity<InputState>>,
    everything: bool,
    open: bool,
    at: Option<usize>,
    /// For the text it was asked for.
    pub(super) offers: Option<(String, Vec<Suggestion>)>,
    stop: Stop,
    asked: u64,
}

impl Drop for Field {
    fn drop(&mut self) {
        self.stop.set();
    }
}

impl Activity {
    pub(super) fn ensure_field(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let everything = self.whose == Whose::Everything;
        let hint = match everything {
            true => "Everything · find a user, program, service or session",
            false => "Find another",
        };
        let input = match &self.field.input {
            Some(input) => input.clone(),
            None => {
                let input = cx.new(|cx| InputState::new(window, cx).placeholder(hint));
                cx.subscribe_in(
                    &input,
                    window,
                    |this, input, event: &InputEvent, window, cx| match event {
                        InputEvent::Change | InputEvent::Focus => {
                            let text = input.read(cx).value().trim().to_owned();
                            let shown = matches!(event, InputEvent::Focus)
                                || input.read(cx).focus_handle(cx).is_focused(window);
                            this.field.open = shown;
                            this.field.at = None;
                            this.find(text, cx);
                        }
                        InputEvent::Blur => this.close_offers(cx),
                        InputEvent::PressEnter { .. } => {}
                    },
                )
                .detach();
                self.field.everything = everything;
                self.field.input.insert(input).clone()
            }
        };
        if self.field.everything != everything {
            self.field.everything = everything;
            input.update(cx, |i, cx| i.set_placeholder(hint, window, cx));
        }
    }

    pub(super) fn typing(&self, window: &Window, cx: &gpui::App) -> bool {
        let input = self.field.input.as_ref();
        input.is_some_and(|i| i.read(cx).focus_handle(cx).contains_focused(window, cx))
    }

    fn typed(&self, cx: &gpui::App) -> String {
        let input = self.field.input.as_ref();
        input.map_or_else(String::new, |i| i.read(cx).value().trim().to_owned())
    }

    fn find(&mut self, text: String, cx: &mut Context<Self>) {
        cx.notify();
        self.field.stop.set();
        let stop = Stop::default();
        self.field.stop = stop.clone();
        self.field.asked += 1;
        let (asked, path) = (self.field.asked, self.db.clone());
        let (from, to) = self.period.bounds((now_us() / words::US as u64) as f64);
        let wait = cx.background_executor().timer(PAUSE);
        let task = cx.background_executor().spawn({
            let text = text.clone();
            async move {
                wait.await;
                if stop.is_set() {
                    return Vec::new();
                }
                data::subjects(&path, &text, from, to, MOST, &stop).unwrap_or_default()
            }
        });
        cx.spawn(async move |this, cx| {
            let offers = task.await;
            this.update(cx, |this, cx| {
                if this.field.asked == asked {
                    this.field.offers = Some((text, offers));
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    fn offers(&self, cx: &gpui::App) -> Vec<Suggestion> {
        let typed = self.typed(cx);
        let everything = (typed.is_empty() && self.whose != Whose::Everything).then(|| Suggestion {
            subject: Whose::Everything,
            label: "Everything".into(),
            starts: 0,
        });
        let found = self.field.offers.iter().flat_map(|(_, found)| found.iter().cloned());
        everything.into_iter().chain(found).collect()
    }

    pub(super) fn close_offers(&mut self, cx: &mut Context<Self>) {
        self.field.open = false;
        self.field.at = None;
        cx.notify();
    }

    fn step_offer(&mut self, by: isize, cx: &mut Context<Self>) {
        let n = self.offers(cx).len();
        if !self.field.open {
            self.field.open = true;
            self.find(self.typed(cx), cx);
        } else if n > 0 {
            let at = self.field.at.map_or(0, |i| i + 1) as isize + by;
            self.field.at = (at.rem_euclid(n as isize + 1) as usize).checked_sub(1);
        }
        cx.notify();
    }

    fn take(&mut self, offer: &Suggestion, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(input) = self.field.input.clone() {
            input.update(cx, |i, cx| i.set_value("", window, cx));
        }
        self.close_offers(cx);
        self.choose(offer.subject.clone(), cx);
    }

    /// Enter: the chosen one, else the first that fits, else what was typed as it stands.
    fn take_typed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let typed = self.typed(cx);
        let offers = self.offers(cx);
        let current = self.field.offers.as_ref().is_some_and(|(of, _)| *of == typed);
        let at = self.field.at.or((current && !typed.is_empty()).then_some(0));
        if let Some(offer) = at.and_then(|i| offers.get(i)).cloned() {
            return self.take(&offer, window, cx);
        }
        if typed.is_empty() {
            return self.close_offers(cx);
        }
        let name = typed.clone();
        let task = cx.background_executor().spawn(async move { user_id(&name) });
        cx.spawn_in(window, async move |this, cx| {
            let subject = match task.await {
                Some(uid) => Whose::User(uid),
                None if [".service", ".scope", ".socket", ".timer"]
                    .iter()
                    .any(|e| typed.ends_with(e)) =>
                {
                    Whose::Unit(typed.clone())
                }
                None => Whose::Program(typed.clone()),
            };
            let offer = Suggestion {
                label: typed.clone(),
                subject,
                starts: 0,
            };
            this.update_in(cx, |this, window, cx| {
                if this.typed(cx) == typed {
                    this.take(&offer, window, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    pub(super) fn subject_field(&self, window: &Window, cx: &Context<Self>) -> Div {
        let t = theme(cx);
        let mut chips = Vec::new();
        if self.whose != Whose::Everything {
            let (kind, name) = words::whose(&self.whose, self.name.as_deref());
            let who = words::who(&self.whose, self.name.as_deref());
            let card = who.map(|who| who_icon(Some(who), &Icons::index(cx), IN_CHIP));
            let what = div().flex().flex_row().items_center().gap(rem_px(5.)).children(card);
            let remove = cx.listener(|this, _, _, cx| this.choose(Whose::Everything, cx));
            chips.push(
                chip(
                    "activity-subject",
                    t.selection,
                    what.child(said(kind, name, cx).min_w_0()),
                    "Show everything",
                    remove,
                    cx,
                )
                .into_any_element(),
            );
        }
        search_field(self.field.input.as_ref(), chips, None, cx)
            .capture_action(cx.listener(|this, _: &MoveUp, _, cx| {
                this.step_offer(-1, cx);
                cx.stop_propagation();
            }))
            .capture_action(cx.listener(|this, _: &MoveDown, _, cx| {
                this.step_offer(1, cx);
                cx.stop_propagation();
            }))
            .capture_action(cx.listener(|this, _: &Enter, window, cx| {
                this.take_typed(window, cx);
                cx.stop_propagation();
            }))
            .capture_action(cx.listener(|this, _: &Escape, _, cx| {
                if this.field.open {
                    this.close_offers(cx);
                    cx.stop_propagation();
                }
            }))
            .children(self.offered(window, cx))
    }

    fn offered(&self, window: &Window, cx: &Context<Self>) -> Option<AnyElement> {
        if !self.field.open || !self.typing(window, cx) {
            return None;
        }
        let t = theme(cx);
        let typed = self.typed(cx);
        let offers = self.offers(cx);
        let none = offers.is_empty();
        let marked = offers.iter().any(|o| words::who(&o.subject, None).is_some());
        let icons = Icons::index(cx);
        let rows = offers.into_iter().enumerate().map(|(i, offer)| {
            let (kind, _) = words::whose(&offer.subject, None);
            let starts = (offer.starts > 0).then(|| plural(offer.starts as usize, "start", "starts"));
            let name = [kind.to_owned(), offer.label.clone()].join(" ");
            let picked = offer.clone();
            option(("activity-offer", i), self.field.at == Some(i), cx)
                .aria_label(match &starts {
                    Some(starts) => format!("{name}, {starts}"),
                    None => name,
                })
                .when(!kind.is_empty(), |d| {
                    let kind = div()
                        .flex_shrink_0()
                        .w(rem_px(KIND))
                        .text_color(t.text_secondary)
                        .child(kind);
                    d.child(kind)
                })
                .when(marked, |d| {
                    d.child(match words::who(&offer.subject, None) {
                        who @ Some(_) => who_icon(who, &icons, ICON),
                        None => room(ICON).into_any_element(),
                    })
                })
                .child(div().flex_1().min_w_0().truncate().child(offer.label.clone()))
                .children(starts.map(|n| {
                    div()
                        .flex_shrink_0()
                        .text_color(t.text_secondary)
                        .font_features(t.numbers.clone())
                        .child(n)
                }))
                .on_click(cx.listener(move |this, _, window, cx| this.take(&picked, window, cx)))
                .test_support()
        });
        let read = self.field.offers.as_ref().is_some_and(|(of, _)| *of == typed);
        let foot = match (none, read) {
            (_, false) => Some("Reading what was recorded…".to_owned()),
            (true, true) if typed.is_empty() => Some("No programs were recorded in this time".into()),
            (true, true) => Some(format!(
                "None recorded in this time. Enter looks for \u{201c}{typed}\u{201d} anyway"
            )),
            _ => None,
        };
        let list = dropdown(t)
            // a press here must not take the focus from the field
            .on_mouse_down(MouseButton::Left, |_, window, cx| {
                window.prevent_default();
                cx.stop_propagation();
            })
            .children(rows)
            .children(foot.map(|text| caption(text, cx).px(rem_px(8.)).py(rem_px(4.))));
        let under = div().absolute().top(relative(1.)).left_0().right_0().pt(rem_px(4.));
        Some(under.child(deferred(list).with_priority(1)).into_any_element())
    }
}
