use std::time::Duration;

use gpui::{
    AnyElement, App, AppContext, ClickEvent, Context, Div, Entity, FocusHandle, HighlightStyle, Hsla,
    InteractiveElement, IntoElement, KeyDownEvent, ParentElement, Pixels, Render, Role, ScrollHandle, SharedString,
    Size, StatefulInteractiveElement, Styled, StyledText, Task, Window, canvas, div, point, prelude::FluentBuilder, px,
};
use gpui_base::TestSupportExt as _;
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::scroll::ScrollableElement;
use gpui_component::{Disableable, Icon, Sizable, WindowExt};
use gpui_kit_assets::IconName;

use super::names::{counted, names, promise};
use super::store::{Store, store};
use super::up_to;
use crate::data::free_space::Item;
use crate::data::free_space::clear::{Ask, Does, Plan, Question, Step, Yes};
use crate::ui::theme::{Theme, rem_px, theme};
use crate::ui::widgets::button::{button, labelled, named};
use crate::ui::widgets::callout::callout;
use crate::ui::widgets::hairline;
use crate::ui::widgets::sheet::growing;
use crate::ui::widgets::text::{body_said, footnote, footnote_said, key_value};

const WIDTH: f32 = 720.;
/// What stands around the list, so that the dialog fits into the window.
const AROUND: f32 = 190.;
const LINE: f32 = 40.;
const REST: Duration = Duration::from_secs(1);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stage {
    Steps,
    YourDecision,
    ForGood,
}

/// Which parts of the list were on the screen. A yes counts only once that is all of it.
#[derive(Default)]
struct Sight {
    of: Size<Pixels>,
    parts: Vec<(Pixels, Pixels)>,
}

impl Sight {
    fn see(&mut self, content: Size<Pixels>, from: Pixels, to: Pixels) {
        if self.of != content {
            // laid out anew, so what was where is no longer known
            *self = Self {
                of: content,
                parts: vec![],
            };
        }
        self.parts.push((from, to));
        self.parts
            .sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
        let mut joined: Vec<(Pixels, Pixels)> = Vec::new();
        for (from, to) in self.parts.drain(..) {
            match joined.last_mut() {
                Some(last) if from <= last.1 => last.1 = last.1.max(to),
                _ => joined.push((from, to)),
            }
        }
        self.parts = joined;
    }

    /// The end was seen, and something before it was not.
    fn gaps(&self) -> bool {
        self.parts.len() > 1 && self.parts.last().is_some_and(|l| l.1 >= self.of.height - px(1.))
    }

    fn whole(&self) -> bool {
        let all = |(from, to): &(Pixels, Pixels)| *from <= px(1.) && *to >= self.of.height - px(1.);
        self.of.height > px(0.) && self.parts.first().is_some_and(all)
    }
}

/// The plan, its questions, the clearing and its result, one after the other in one dialog.
pub(super) struct Review {
    pub(super) store: Entity<Store>,
    plan: Option<Plan>,
    stage: Stage,
    said: Vec<(Stage, Yes)>,
    refused: Option<&'static str>,
    sight: Sight,
    /// The list has been in sight for `REST`, so a press is an answer to it and not to what was there before.
    rested: bool,
    _rest: Option<Task<()>>,
    pub(super) scroll: ScrollHandle,
    pub(super) keys: FocusHandle,
}

/// The review of what is ticked; what is already being cleared, or was, is shown instead.
pub(super) fn open(window: &mut Window, cx: &mut App) -> Entity<Review> {
    let store = store(cx);
    let review = cx.new(|cx| {
        let of = store.read(cx);
        let plan = of.work.is_none().then(|| Plan::of(of.ticked()));
        cx.observe(&store, |_, _, cx| cx.notify()).detach();
        Review {
            store: store.clone(),
            plan,
            stage: Stage::Steps,
            said: vec![],
            refused: None,
            sight: Sight::default(),
            rested: false,
            _rest: None,
            scroll: ScrollHandle::new(),
            keys: cx.focus_handle(),
        }
    });
    let shown = review.clone();
    window.open_dialog(cx, move |dialog, window, cx| {
        // its height changes between two questions, so a second press can land beside it
        growing(dialog, shown.clone(), WIDTH, window, cx).overlay_closable(false)
    });
    let keys = review.read(cx).keys.clone();
    // the dialog takes the keys as it opens; the list has them, so that no button does
    window.defer(cx, move |window, cx| keys.focus(window, cx));
    review
}

pub(super) struct Page {
    pub title: String,
    pub under: String,
    pub count: Option<String>,
    pub body: Vec<AnyElement>,
    pub foot: Div,
}

/// A framed list, with a line between its entries.
pub(super) fn frame(rows: Vec<AnyElement>, cx: &App) -> Div {
    let t = theme(cx);
    let rows = rows.into_iter().enumerate().map(|(i, row)| {
        div()
            .when(i > 0, |d| d.border_t_1().border_color(t.hairline))
            .child(row)
    });
    hairline(
        div()
            .flex()
            .flex_col()
            .rounded(t.card_radius)
            .bg(t.card)
            .border_color(t.hairline),
        t.hairline_width,
    )
    .children(rows)
}

/// A line below the name of an entry.
pub(super) enum Line {
    Plain(String),
    /// So many bytes at its start are what matters.
    Strong(usize, String),
    Warning(String, Hsla),
    Mono(String),
}

impl Line {
    fn text(&self) -> &str {
        match self {
            Self::Plain(text) | Self::Strong(_, text) | Self::Warning(text, _) | Self::Mono(text) => text,
        }
    }

    fn draw(self, t: &Theme) -> Div {
        let line = div().text_size(t.caption).text_color(t.text_secondary);
        match self {
            Self::Plain(text) => line.child(text),
            Self::Warning(text, ink) => line.text_color(ink).child(text),
            Self::Mono(text) => line.text_color(t.text).font_family(t.mono.clone()).child(text),
            Self::Strong(to, text) => {
                let strong = HighlightStyle {
                    color: Some(t.text),
                    font_weight: Some(t.weight_semibold),
                    ..HighlightStyle::default()
                };
                line.child(StyledText::new(text).with_highlights([(0..to, strong)]))
            }
        }
    }
}

/// One sentence for a screen reader. Of two amounts the second only explains the first.
pub(super) fn entry<const N: usize>(
    id: String,
    icon: AnyElement,
    name: String,
    lines: Vec<Line>,
    amount: [String; N],
    cx: &App,
) -> AnyElement {
    let t = theme(cx);
    let head = match N {
        0 => name.clone(),
        _ => format!("{name}, {}", amount.join(" ")),
    };
    let told = [head.as_str()].into_iter().chain(lines.iter().map(Line::text));
    let told = told.collect::<Vec<_>>().join(". ").replace(".. ", ". ");
    let amount = amount.into_iter().enumerate().map(|(i, text)| match i {
        0 => div()
            .text_size(t.caption)
            .when(N > 1, |d| d.font_weight(t.weight_semibold))
            .child(text),
        _ => div()
            .text_size(t.small_caption)
            .text_color(t.text_secondary)
            .child(text),
    });
    div()
        .id(SharedString::from(id))
        .role(Role::Group)
        .aria_label(told)
        .flex()
        .flex_row()
        .items_start()
        .gap(rem_px(12.))
        .px(rem_px(14.))
        .py(rem_px(11.))
        .child(div().flex_shrink_0().pt(rem_px(2.)).child(icon))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(rem_px(3.))
                .child(div().text_size(t.panel_title).font_weight(t.weight_medium).child(name))
                .children(lines.into_iter().map(|line| line.draw(t))),
        )
        .child(
            div()
                .flex_shrink_0()
                .flex()
                .flex_col()
                .items_end()
                .gap(rem_px(2.))
                .font_features(t.numbers.clone())
                .children(amount),
        )
        .test_support()
        .into_any_element()
}

pub(super) fn icon(name: IconName, ink: Hsla) -> AnyElement {
    Icon::new(name).size(rem_px(15.)).text_color(ink).into_any_element()
}

fn paths(of: &[std::path::PathBuf]) -> impl Iterator<Item = Line> {
    of.iter().map(|p| Line::Mono(p.display().to_string()))
}

fn does_icon(does: &Does, t: &Theme) -> AnyElement {
    match does {
        Does::Trash => icon(IconName::Trash, t.text_secondary),
        Does::Tool { .. } => icon(IconName::SquareTerminal, t.text_secondary),
        Does::Empty => icon(IconName::Trash, t.ink(t.orange)),
        Does::Delete => icon(IconName::CircleX, t.ink(t.red)),
    }
}

fn step_row(step: &Step, cx: &App) -> AnyElement {
    let text = format!("{} {}", step.promise(), step.text());
    let mut lines = vec![match step.undo() {
        true => Line::Plain(text),
        false => Line::Strong(step.promise().len(), text),
    }];
    match step.command() {
        Some(line) => lines.push(Line::Mono(line)),
        None => lines.extend(paths(&step.paths)),
    }
    let (id, icon) = (format!("step-{}", step.id), does_icon(&step.does, theme(cx)));
    entry(id, icon, step.name.clone(), lines, [up_to(step.bytes)], cx)
}

fn ask_row(ask: &Ask, step: Option<&Step>, colour: Hsla, cx: &App) -> AnyElement {
    let ink = theme(cx).ink(colour);
    let warnings = ask.warnings.iter().map(|w| Line::Warning(w.clone(), ink));
    let because = ask.because.iter().map(|why| Line::Plain(why.clone()));
    let loses = step.map(|step| match step.undo() {
        true => Line::Plain(format!("{} {}", step.promise(), step.loses)),
        false => Line::Strong(step.promise().len(), format!("{} {}", step.promise(), step.loses)),
    });
    let count = ask
        .thrown
        .iter()
        .map(|all| Line::Plain(format!("{} in it:", counted(all.len()))));
    let lines = warnings
        .chain(loses)
        .chain(because)
        .chain(paths(&ask.paths))
        .chain(count);
    let (id, icon) = (format!("ask-{}", ask.id), icon(IconName::TriangleAlert, ink));
    entry(id, icon, ask.name.clone(), lines.collect(), [up_to(ask.bytes)], cx)
}

/// What deleting for good is called: emptying a Trash, removing folders, or both.
fn for_good(asks: &[Ask]) -> String {
    let (emptied, deleted): (Vec<_>, Vec<_>) = asks.iter().partition(|a| a.thrown.is_some());
    let empty = match &emptied[..] {
        [] => None,
        [one] => Some(format!("Empty the {}", one.name)),
        all => Some(format!("Empty {} Trash folders", all.len())),
    };
    match (empty, deleted.len()) {
        (None, n) => format!("Delete {} for good", these(n)),
        (Some(empty), 0) => format!("{empty} for good"),
        (Some(empty), n) => format!("{empty} and delete {} for good", these(n)),
    }
}

fn these(n: usize) -> String {
    if n == 1 {
        "this one".into()
    } else {
        format!("these {n}")
    }
}

impl Review {
    fn stages(plan: &Plan) -> Vec<Stage> {
        let asked = [
            (Stage::Steps, true),
            (Stage::YourDecision, plan.your_decision().is_some()),
            (Stage::ForGood, plan.for_good().is_some()),
        ];
        asked.into_iter().filter(|s| s.1).map(|s| s.0).collect()
    }

    fn question(&self) -> Option<Question> {
        let plan = self.plan.as_ref()?;
        match self.stage {
            Stage::Steps => None,
            Stage::YourDecision => plan.your_decision(),
            Stage::ForGood => plan.for_good(),
        }
    }

    fn turn_to(&mut self, stage: Stage, window: &mut Window, cx: &mut Context<Self>) {
        self.stage = stage;
        self.sight = Sight::default();
        (self.rested, self._rest) = (false, None);
        self.refused = None;
        self.scroll.set_offset(point(px(0.), px(0.)));
        self.keys.focus(window, cx);
        cx.notify();
    }

    /// A new plan with new questions.
    pub(super) fn offer(&mut self, items: Vec<Item>, window: &mut Window, cx: &mut Context<Self>) {
        self.plan = Some(Plan::of(&items));
        self.said.clear();
        self.turn_to(Stage::Steps, window, cx);
    }

    /// The only place a question is answered with yes: by its own button, once all of its list was in sight.
    fn agree(&mut self, e: &ClickEvent, window: &mut Window, cx: &mut Context<Self>) {
        let by_enter = matches!(e, ClickEvent::Keyboard(k) if k.button == gpui::KeyboardButton::Enter);
        // the second press of a double click would land on the button that has just come
        if by_enter || e.click_count() > 1 || !self.rested || !self.sight.whole() {
            return;
        }
        let Some(plan) = &self.plan else { return };
        let stages = Self::stages(plan);
        let next = stages.iter().skip_while(|s| **s != self.stage).nth(1).copied();
        if let Some(question) = self.question() {
            self.said.push((self.stage, question.yes()));
        }
        if let Some(next) = next {
            return self.turn_to(next, window, cx);
        }
        let (Some(plan), said) = (self.plan.take(), std::mem::take(&mut self.said)) else {
            return;
        };
        let said = said.into_iter().map(|s| s.1).collect();
        let window_handle = window.window_handle();
        let began = self.store.update(cx, |s, cx| s.begin(plan, said, window_handle, cx));
        if let Err(not) = began {
            self.plan = Some(not.plan);
            self.turn_to(Stage::Steps, window, cx);
            self.refused = Some(not.why);
        }
        self.keys.focus(window, cx);
        cx.notify();
    }

    fn back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(plan) = &self.plan else { return };
        let stages = Self::stages(plan);
        let before = stages.iter().take_while(|s| **s != self.stage).last().copied();
        match before {
            None => window.close_dialog(cx),
            Some(before) => {
                self.said.retain(|s| s.0 != self.stage && s.0 != before);
                self.turn_to(before, window, cx);
            }
        }
    }

    fn page(&self, plan: &Plan, cx: &Context<Self>) -> Page {
        let t = theme(cx);
        let stages = Self::stages(plan);
        let (at, last) = (
            stages.iter().position(|s| *s == self.stage).unwrap_or(0),
            stages.last() == Some(&self.stage),
        );
        let question = self.question();
        let count = question.as_ref().map_or(plan.steps().len(), |q| q.asks().len());
        let them = these(count);
        let good = question.as_ref().map_or(String::new(), |q| for_good(q.asks()));
        let (title, under, yes) = match self.stage {
            Stage::Steps if count == 0 => (
                "Nothing to clear".into(),
                "What was ticked can no longer be cleared.".into(),
                String::new(),
            ),
            Stage::Steps => (
                format!("Clear {them}?"),
                "sysman does exactly this, in this order, and nothing else.".into(),
                if last {
                    format!("Clear {them}")
                } else {
                    "Go on…".into()
                },
            ),
            Stage::YourDecision => (
                format!("Your decision: may {them} go?"),
                question.as_ref().map_or(String::new(), Question::text),
                format!("Yes, {them} may go"),
            ),
            Stage::ForGood => (
                format!("{good}?"),
                question.as_ref().map_or(String::new(), Question::text),
                good.clone(),
            ),
        };
        let mut body = Vec::new();
        if let Some(q) = &question {
            let colour = if self.stage == Stage::ForGood { t.red } else { t.orange };
            let step = |ask: &Ask| plan.steps().iter().find(|s| s.id == ask.id);
            let store = self.store.read(cx);
            if let Some(text) = promise(q.asks(), store) {
                let title = "sysman moved some of this here";
                body.push(callout(IconName::TriangleAlert, t.orange, title, text, cx).into_any_element());
            }
            let rows = q.asks().iter().flat_map(|a| {
                let all = a.thrown.clone().map(|all| names(&a.id, all, store).into_any_element());
                [Some(ask_row(a, step(a), colour, cx)), all]
            });
            body.push(frame(rows.flatten().collect(), cx).into_any_element());
            let sum = format!("Together {}.", up_to(q.bytes()));
            body.push(footnote_said(sum, cx).into_any_element());
        } else {
            body.extend(self.steps(plan, stages.len() - 1, cx));
        }
        let left = match (&self.refused, self.sight.whole()) {
            (Some(why), _) => footnote_said(*why, cx).text_color(t.ink(t.red)),
            (_, false) if count > 0 => {
                let text = match self.sight.gaps() {
                    true => "Part of it was passed over. The button works once you have seen all of it.",
                    false => "Scroll to the end: the button works once you have seen all of it.",
                };
                footnote_said(text, cx)
            }
            _ if at > 0 => footnote_said(format!("Question {at} of {}", stages.len() - 1), cx),
            _ => div(),
        };
        let id = match self.stage {
            Stage::Steps => "free-space-clear",
            Stage::YourDecision => "free-space-yes",
            Stage::ForGood => "free-space-for-good",
        };
        let go = Button::new(id).small().map(|b| match self.stage {
            Stage::ForGood => b.danger(),
            _ => b.primary(),
        });
        let go = labelled(go, yes, cx)
            .flex_shrink_0()
            .disabled(!self.rested)
            .on_click(cx.listener(|this, e, window, cx| this.agree(e, window, cx)));
        let back =
            button("free-space-back", "Go back", cx).on_click(cx.listener(|this, _, window, cx| this.back(window, cx)));
        let go = (count > 0).then(|| go.into_any_element());
        let left = left.flex_1().min_w_0();
        // two presses on one spot never answer two questions, as a yes is never where the last one was
        let foot = match at % 2 {
            1 => div().children(go).child(back).child(left),
            _ => div().child(left).child(back).children(go),
        };
        let count = question.as_ref().map(|q| {
            let one = |a: &Ask| a.thrown.as_ref().map_or(1, |all| all.len());
            counted(q.asks().iter().map(one).sum())
        });
        Page {
            title,
            under,
            count,
            body,
            foot,
        }
    }

    fn steps(&self, plan: &Plan, questions: usize, cx: &App) -> Vec<AnyElement> {
        let t = theme(cx);
        let mut out = Vec::new();
        if !plan.steps().is_empty() {
            let rows = plan.steps().iter().map(|s| step_row(s, cx)).collect();
            out.push(frame(rows, cx).into_any_element());
            let sums = [
                ("Comes free at once", plan.at_once()),
                ("Comes free when you empty the Trash", plan.in_trash()),
            ];
            let sums = sums.into_iter().filter(|s| s.1 > 0);
            let sums = sums.map(|(name, n)| key_value(name, up_to(n), t.text, cx));
            let card = div().flex().flex_col().gap(rem_px(6.)).px(rem_px(14.)).py(rem_px(10.));
            out.push(frame(vec![card.children(sums).into_any_element()], cx).into_any_element());
        }
        if !plan.left_out().is_empty() {
            let rows = plan.left_out().iter().map(|(name, why)| {
                let icon = icon(IconName::CircleSlash, t.text_secondary);
                let lines = vec![Line::Plain(why.clone())];
                entry(format!("left-{name}"), icon, name.clone(), lines, [], cx)
            });
            out.push(
                body_said("Left out", cx)
                    .font_weight(t.weight_semibold)
                    .into_any_element(),
            );
            out.push(frame(rows.collect(), cx).into_any_element());
        }
        let asks = match questions {
            0 => None,
            1 if plan.your_decision().is_none() => Some("One question of its own follows. Nothing goes before it."),
            1 => Some("Not all of this is sure, so one question of its own follows. Nothing goes before it."),
            _ => Some("Not all of this is sure, so two questions of their own follow. Nothing goes before them."),
        };
        let moves = plan.steps().iter().any(Step::undo);
        let parts = |s: &Step| matches!(s.does, Does::Empty | Does::Delete);
        let again = [
            (
                true,
                "sysman checks each one again right before it goes, and leaves it if something else has taken its place.",
            ),
            (moves, "A folder moves to the Trash as it is then."),
            (
                plan.steps().iter().any(parts),
                "Of what is deleted for good, what has changed since is left, and the rest goes.",
            ),
        ];
        let again = again.into_iter().filter(|a| a.0).map(|a| a.1);
        let again = again.collect::<Vec<_>>().join(" ");
        out.extend(
            asks.map(String::from)
                .into_iter()
                .chain([again])
                .map(|text| footnote_said(text, cx).into_any_element()),
        );
        out
    }

    fn scroll_by_key(&mut self, e: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let page = self.scroll.bounds().size.height * 0.9;
        let by = match e.keystroke.key.as_str() {
            "up" => -rem_px(LINE).to_pixels(window.rem_size()),
            "down" => rem_px(LINE).to_pixels(window.rem_size()),
            "pageup" => -page,
            "pagedown" => page,
            "home" => -self.scroll.max_offset().y,
            "end" => self.scroll.max_offset().y,
            _ => return,
        };
        let y = (self.scroll.offset().y - by).clamp(-self.scroll.max_offset().y, px(0.));
        self.scroll.set_offset(point(px(0.), y));
        cx.stop_propagation();
        cx.notify();
    }

    fn rest(&mut self, cx: &mut Context<Self>) {
        self.rested = false;
        self._rest = self.sight.whole().then(|| {
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(REST).await;
                this.update(cx, |this, cx| {
                    this.rested = true;
                    cx.notify();
                })
                .ok();
            })
        });
    }

    /// Notes what each frame really shows of the list.
    fn watched(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let (scroll, this, stage) = (self.scroll.clone(), cx.entity().downgrade(), self.stage);
        canvas(
            |_, _, _| {},
            move |_, (), _, cx| {
                let (view, from) = (scroll.bounds().size, -scroll.offset().y);
                let content = Size {
                    width: view.width,
                    height: view.height + scroll.max_offset().y,
                };
                cx.defer(move |cx| {
                    this.update(cx, |this, cx| {
                        let before = this.sight.whole();
                        if this.stage == stage && this.plan.is_some() {
                            this.sight.see(content, from, from + view.height);
                        }
                        if this.sight.whole() != before {
                            this.rest(cx);
                            cx.notify();
                        }
                    })
                    .ok();
                });
            },
        )
        .absolute()
        .size_full()
    }
}

impl Render for Review {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let page = match &self.plan {
            Some(plan) => self.page(plan, cx),
            None => self.work(cx),
        };
        let t = theme(cx);
        let first = page.under.split_inclusive(". ").next().unwrap_or_default().trim();
        let count = page.count.as_ref().map(|n| format!(" {n}."));
        let told = format!("{}{} {first}", page.title, count.unwrap_or_default());
        // another id for each, so that a screen reader is told of what comes as something new
        let id = match (&self.plan, self.stage) {
            (None, _) => "free-space-work",
            (_, Stage::Steps) => "free-space-steps",
            (_, Stage::YourDecision) => "free-space-your-decision",
            (_, Stage::ForGood) => "free-space-question-for-good",
        };
        let room = window.viewport_size().height - rem_px(AROUND).to_pixels(window.rem_size());
        let head = div()
            .flex()
            .flex_row()
            .items_start()
            .gap(rem_px(12.))
            .px(rem_px(20.))
            .pt(rem_px(18.))
            .pb(rem_px(12.))
            .child(
                div()
                    .id("free-space-title")
                    .role(Role::Heading)
                    .aria_label(format!(
                        "{}{} {}",
                        page.title,
                        if page.title.ends_with('?') { "" } else { "." },
                        page.under
                    ))
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(rem_px(2.))
                    .child(
                        div()
                            .text_size(t.card_value)
                            .font_weight(t.weight_semibold)
                            .child(page.title),
                    )
                    .when(!page.under.is_empty(), |d| d.child(footnote(page.under, cx)))
                    .test_support(),
            )
            .child(
                named(Button::new("free-space-close"), "Close (Esc)")
                    .ghost()
                    .small()
                    .icon(Icon::new(IconName::X))
                    .on_click(|_, window, cx| window.close_dialog(cx)),
            );
        div()
            .flex()
            .flex_col()
            .w_full()
            .child(head)
            .child(
                div()
                    .id(id)
                    .role(Role::Dialog)
                    .aria_label(told)
                    .relative()
                    .test_support()
                    .track_focus(&self.keys)
                    .on_key_down(cx.listener(Self::scroll_by_key))
                    .child(
                        div()
                            .id("free-space-review-list")
                            .max_h(room)
                            .overflow_y_scroll()
                            .track_scroll(&self.scroll)
                            .flex()
                            .flex_col()
                            .gap(rem_px(12.))
                            .px(rem_px(20.))
                            .pb(rem_px(14.))
                            // a flex child would be squeezed instead of scrolled
                            .children(page.body.into_iter().map(|b| div().flex_shrink_0().child(b))),
                    )
                    .child(self.watched(cx))
                    .vertical_scrollbar(&self.scroll),
            )
            .child(
                page.foot
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(rem_px(8.))
                    .px(rem_px(20.))
                    .py(rem_px(12.))
                    .border_t_1()
                    .border_color(t.hairline),
            )
    }
}
