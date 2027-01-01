mod said;
#[cfg(test)]
mod tests;

use std::collections::HashSet;
use std::rc::Rc;

use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, App, Context, Div, InteractiveElement, IntoElement, KeyDownEvent, ParentElement, Stateful,
    StatefulInteractiveElement, Styled, Window, div, px,
};
use gpui_component::button::Button;
use gpui_component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_component::tooltip::Tooltip;
use gpui_component::{Disableable, Icon, Sizable};
use gpui_kit_assets::IconName;

use self::said::{alike, change, date, device, failed, headline, unit};
use super::said::{parts, phase, time};
use super::{Boot, colours, lane, phase_colour, second_ticks};
use crate::data::boot::Recorded;
use crate::data::boot::compare::{self, Comparison, How, Reading, Said, Start, Unfinished, UnitTime, Which, With};
use crate::data::changes::{Change, Kind as Changed};
use crate::data::desktop::Who;
use crate::screens::processes::Icons;
use crate::screens::processes::unit_logs_query;
use crate::ui::context::{Link, Subject};
use crate::ui::shell::{Tab, navigate};
use crate::ui::theme::sizes::BODY;
use crate::ui::theme::{rem_px, theme};
use crate::ui::views::{self, View};
use crate::ui::widgets::app_icon::known_icon;
use crate::ui::widgets::fold::fold;
use crate::ui::widgets::link_line::{glyph, link_line_of};
use crate::ui::widgets::mark::Tone;
use crate::ui::widgets::mark::ToneColour as _;
use crate::ui::widgets::panel;
use crate::ui::widgets::rows::{ListKey, list_key};
use crate::ui::widgets::state::{State, banner, reading, state};
use crate::ui::widgets::text::{body, caption_said, footnote_said};
use crate::ui::widgets::timeline::{self, Span};
use crate::ui::widgets::toolbar::toolbar;

const FIRST: usize = 6;
const MOST: usize = 100;
const LABEL: f32 = 17. * BODY;
const UNFINISHED: usize = 10;

pub(super) type Found = Result<Comparison, String>;

#[cfg(test)]
thread_local! {
    pub(super) static FOUND: std::cell::RefCell<Option<Found>> = const { std::cell::RefCell::new(None) };
}

fn find(job: impl FnOnce() -> Found) -> Found {
    #[cfg(test)]
    return FOUND.with_borrow(|f| f.clone()).unwrap_or_else(job);
    #[cfg(all(debug_assertions, not(test)))]
    return super::dev::found(job());
    #[cfg(not(any(test, debug_assertions)))]
    job()
}

#[derive(Debug, Clone, PartialEq)]
pub struct Compared {
    with: With,
    found: Option<Rc<Comparison>>,
    opened: HashSet<&'static str>,
}

impl Compared {
    pub fn of(with: With) -> Self {
        Self {
            with,
            found: None,
            opened: HashSet::new(),
        }
    }
}

pub struct Comparing {
    with: With,
    found: Option<Result<Rc<Comparison>, String>>,
    opened: HashSet<&'static str>,
    reading: Option<Reading>,
}

impl Comparing {
    pub fn kept(&self) -> Compared {
        Compared {
            with: self.with.clone(),
            found: self.found.as_ref().and_then(|f| f.as_ref().ok()).cloned(),
            opened: self.opened.clone(),
        }
    }
}

impl Boot {
    /// The starts there are to compare this one with.
    pub(super) fn before<'a>(&self, boots: &'a [Recorded]) -> &'a [Recorded] {
        let boot = self.boot.as_ref().and_then(|b| b.as_ref().ok());
        compare::before(boots, boot, &self.this_boot)
    }

    pub(super) fn compare_button(&self, cx: &mut Context<Self>) -> Option<Button> {
        let boots = self.trend.as_ref()?.as_deref().unwrap_or_default();
        let with = compare::with(self.before(boots));
        let label = match with {
            With::Usual(_) => "Compare with a usual start",
            _ => "Compare with the start before",
        };
        Some(
            Button::new("boot-compare")
                .small()
                .flex_shrink_0()
                .icon(Icon::new(IconName::ArrowLeftRight))
                .label(label)
                .on_click(cx.listener(move |this, _, window, cx| this.compare(with.clone(), window, cx))),
        )
    }

    /// Those have no times, so no column of the chart stands for them.
    pub(super) fn unfinished_button(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        if self.unfinished.is_empty() {
            return None;
        }
        let this = cx.entity().downgrade();
        let starts: Vec<(String, String)> = self
            .unfinished
            .iter()
            .take(UNFINISHED)
            .map(|u| (u.id.clone(), unfinished_label(u)))
            .collect();
        Some(
            Button::new("boot-compare-unfinished")
                .small()
                .flex_shrink_0()
                .label("Compare with an unfinished start")
                .dropdown_caret(true)
                .dropdown_menu(move |mut menu, _, _| {
                    for (id, label) in &starts {
                        let (with, this) = (With::Start(id.clone()), this.clone());
                        menu = menu.item(PopupMenuItem::new(label.clone()).on_click(move |_, window, cx| {
                            this.update(cx, |this, cx| this.compare(with.clone(), window, cx)).ok();
                        }));
                    }
                    menu
                }),
        )
    }

    pub(super) fn compare(&mut self, with: With, window: &mut Window, cx: &mut Context<Self>) {
        self.frame.keys.focus(window, cx);
        self.resume(Compared::of(with), cx);
    }

    pub(super) fn resume(&mut self, compared: Compared, cx: &mut Context<Self>) {
        let Compared { with, found, opened } = compared;
        let read = found.is_none();
        self.comparing = Some(Comparing {
            with,
            found: found.map(Ok),
            opened,
            reading: None,
        });
        if read {
            self.read_both(cx);
        }
        cx.notify();
    }

    fn read_both(&mut self, cx: &mut Context<Self>) {
        let Some(comparing) = &mut self.comparing else { return };
        let reading = Reading::default();
        let asked = comparing.with.clone();
        let job = reading.job(asked.clone());
        (comparing.found, comparing.reading) = (None, Some(reading));
        let found = cx.background_executor().spawn(async { find(job) });
        cx.spawn(async move |this, cx| {
            let found = found.await;
            this.update(cx, |this, cx| {
                let Some(comparing) = this.comparing.as_mut().filter(|c| c.with == asked) else {
                    return;
                };
                (comparing.found, comparing.reading) = (Some(found.map(Rc::new)), None);
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn leave(&mut self, cx: &mut Context<Self>) {
        self.comparing = None;
        cx.notify();
    }

    fn toggle(&mut self, id: &'static str, cx: &mut Context<Self>) {
        if let Some(c) = &mut self.comparing
            && !c.opened.remove(id)
        {
            c.opened.insert(id);
        }
        cx.notify();
    }

    pub(super) fn comparison(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let keys = self.frame.keys.clone();
        let found = self.comparing.as_ref().and_then(|c| c.found.clone());
        let bar = toolbar(cx)
            .children(views::switch(Tab::Services, cx))
            .child(
                Button::new("compare-back")
                    .small()
                    .icon(Icon::new(IconName::ChevronLeft))
                    .label("Back to this start")
                    .tooltip("Close the comparison (Esc)")
                    .on_click(cx.listener(|this, _, _, cx| this.leave(cx))),
            )
            .child(
                Button::new("compare-read")
                    .small()
                    .icon(Icon::new(IconName::RefreshCw))
                    .disabled(found.is_none())
                    .map(|b| crate::ui::widgets::button::named(b, "Read both again"))
                    .ml_auto()
                    .on_click(cx.listener(|this, _, _, cx| this.read_both(cx))),
            );
        let shown = match &found {
            None => vec![reading("Reading both starts from the log…", cx).into_any_element()],
            Some(Err(e)) => {
                vec![state(State::Unavailable, "The starts can't be compared", e.clone(), cx).into_any_element()]
            }
            Some(Ok(found)) => {
                let limits = found.not_compared.join(" ");
                let limits = (!limits.is_empty()).then(|| banner(IconName::Info, limits, cx).into_any_element());
                limits
                    .into_iter()
                    .chain([self.differences(found, window, cx)])
                    .collect()
            }
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .track_focus(&keys)
            .on_key_down(cx.listener(|this, e: &KeyDownEvent, _, cx| {
                if list_key(e) == Some(ListKey::Close) {
                    this.leave(cx);
                    cx.stop_propagation();
                }
            }))
            .child(bar)
            .children(shown)
    }

    fn differences(&self, c: &Comparison, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let t = theme(cx);
        let (padding, gap, semibold) = (t.page_padding, t.gap, t.weight_semibold);
        let head = div()
            .flex()
            .flex_col()
            .gap(rem_px(3.))
            .child(body(headline(c), cx).font_weight(semibold))
            .child(footnote_said(alike(c), cx));
        let sections = [
            self.changes(c, cx),
            self.times(c, window, cx),
            self.failures(c, cx),
            self.messages(c, cx),
            self.devices(c, cx),
        ];
        div()
            .id("boot-comparison")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(gap)
                    .p(padding)
                    .child(head)
                    .children(sections.into_iter().flatten()),
            )
            .into_any_element()
    }

    /// The first of a list, and the rest behind a line that opens it.
    fn listed(
        &self,
        id: &'static str,
        mut lines: impl ExactSizeIterator<Item = Stateful<Div>>,
        first: usize,
        rest: impl FnOnce(usize) -> String,
        cx: &Context<Self>,
    ) -> Div {
        let this = cx.entity().downgrade();
        let open = self.comparing.as_ref().is_some_and(|c| c.opened.contains(id));
        let shown: Vec<_> = lines.by_ref().take(first).collect();
        let more = lines.len();
        let line = (more > 0).then(|| {
            fold(id, rest(more), open, move |_, cx| {
                this.update(cx, |this, cx| this.toggle(id, cx)).ok();
            })
            .ml(px(0.))
        });
        let opened = open.then(|| lines.by_ref().take(MOST).collect::<Vec<_>>());
        let left = (open && more > MOST).then(|| {
            caption_said(format!("The first {MOST} of them are shown. The rest are in Logs."), cx).px(rem_px(6.))
        });
        div()
            .flex()
            .flex_col()
            .mx(rem_px(-6.))
            .children(shown)
            .children(line)
            .children(opened.into_iter().flatten())
            .children(left)
    }

    fn changes(&self, c: &Comparison, cx: &mut Context<Self>) -> Option<Div> {
        let lines = c
            .changes
            .iter()
            .enumerate()
            .map(|(i, change)| change_line(i, change, cx));
        let near = c.near.min(FIRST);
        let note = match (c.changes.len(), c.near) {
            (0, _) => "No package, kernel or start-up file was changed between the two starts.",
            (_, 0) => "Nothing that has to do with starting the computer was changed between them.",
            _ => {
                "These were changed between the two starts too. That alone does not say that they made the difference."
            }
        };
        let rest = move |n: usize| {
            let kind = if near == 0 { "other" } else { "more" };
            format!("{n} {kind} {}", if n == 1 { "change" } else { "changes" })
        };
        let list = (lines.len() > 0).then(|| self.listed("compare-changes", lines, near, rest, cx));
        Some(
            panel::section(IconName::PencilLine, "Also changed", cx)
                .gap(rem_px(8.))
                .child(footnote_said(note, cx))
                .children(list)
                .children(c.changes_unread.clone().map(|text| caption_said(text, cx))),
        )
    }

    fn times(&self, c: &Comparison, window: &Window, cx: &mut Context<Self>) -> Option<Div> {
        let timed = [&c.this, &c.earlier].into_iter().filter_map(|s| s.timed.as_ref());
        let longest = timed.map(Recorded::total_us).max().unwrap_or(0);
        if longest == 0 && c.units.is_empty() && c.minor.is_empty() {
            return None;
        }
        let em = f32::from(window.rem_size()) / 16.;
        let room = f32::from(window.viewport_size().width) / em - LABEL;
        let edges = (LABEL * em, 0.);
        let bars = (longest > 0).then(|| {
            let ticks = second_ticks(0., longest as f64 / 1e6, room);
            let lanes = div()
                .flex()
                .flex_col()
                .ml(rem_px(-12.))
                .child(start_lane(
                    "compare-this",
                    "This start".into(),
                    &c.this,
                    longest,
                    edges,
                    cx,
                ))
                .child(start_lane("compare-earlier", date(c), &c.earlier, longest, edges, cx))
                .child(timeline::ticks(ticks, cx).ml(px(edges.0)).mt(rem_px(2.)));
            div()
                .flex()
                .flex_col()
                .gap(rem_px(5.))
                .child(lanes)
                .child(legend(c, cx))
        });
        let shown = c.units.len();
        let units: Vec<&UnitTime> = c.units.iter().chain(&c.minor).collect();
        let lines = units.into_iter().enumerate().map(|(i, u)| unit_line(i, u, cx));
        let first = if shown > FIRST { FIRST } else { shown };
        let rest = move |n: usize| match shown > FIRST {
            true => format!("{n} more"),
            false => format!("{n} of one start only that timers, sockets or chance start"),
        };
        let list = (lines.len() > 0).then(|| self.listed("compare-units", lines, first, rest, cx));
        Some(
            panel::section(IconName::Clock, "Time", cx)
                .gap(rem_px(8.))
                .children(bars)
                .children(list)
                .children(said::small(c).map(|text| caption_said(text, cx))),
        )
    }

    fn failures(&self, c: &Comparison, cx: &mut Context<Self>) -> Option<Div> {
        let t = theme(cx);
        let lines = c.failed.iter().enumerate().map(|(i, f)| {
            let tone = match f.which {
                Which::This if !f.recovered => Tone::Bad,
                Which::This => Tone::Warning,
                Which::Earlier => Tone::Quiet,
            };
            let card = known_icon(Who::Unit(&f.name), &Icons::index(cx), 16.);
            let to = at(unit_logs_query(&f.name), f.at_us);
            line(
                ("compare-failed", i),
                [glyph(IconName::CircleX, tone.colour(t), cx)].into_iter().chain(card),
                failed(f),
                only(f.which),
                to,
                cx,
            )
        });
        (lines.len() > 0).then(|| {
            panel::section(IconName::CircleX, "Failed at one of them only", cx)
                .gap(rem_px(8.))
                .child(self.listed("compare-failures", lines, FIRST, |n| format!("{n} more"), cx))
        })
    }

    fn messages(&self, c: &Comparison, cx: &mut Context<Self>) -> Option<Div> {
        let (passing, new): (Vec<&Said>, Vec<&Said>) = c.said.iter().partition(|s| s.passing);
        if c.said.is_empty() {
            return None;
        }
        let note = match new.is_empty() {
            true => "No warning or error of the kernel or a service is new at this start.",
            false => {
                "Warnings and errors of the kernel and of services. Numbers, addresses and names in them are ignored."
            }
        };
        let first = new.len().min(FIRST);
        let ordinary = new.len() <= FIRST;
        let all: Vec<&Said> = new.into_iter().chain(passing).collect();
        let lines = all.into_iter().enumerate().map(|(i, s)| said_line(i, s, cx));
        let rest = move |n: usize| match ordinary {
            true => format!("{n} that starts before them had now and then"),
            false => format!("{n} more"),
        };
        Some(
            panel::section(IconName::FileText, "Messages of one start only", cx)
                .gap(rem_px(8.))
                .child(footnote_said(note, cx))
                .child(self.listed("compare-said", lines, first, rest, cx)),
        )
    }

    fn devices(&self, c: &Comparison, cx: &mut Context<Self>) -> Option<Div> {
        let t = theme(cx);
        let lines = c.devices.iter().enumerate().map(|(i, d)| {
            let (which, colour) = match d.kind {
                Changed::DeviceLost => (Which::Earlier, t.orange),
                _ => (Which::This, t.text_secondary),
            };
            let to = at("unit:kernel".into(), d.when.to_us);
            let (icon, text) = device(d);
            line(
                ("compare-device", i),
                [glyph(icon, colour, cx)],
                text,
                only(which),
                to,
                cx,
            )
        });
        (lines.len() > 0).then(|| {
            panel::section(IconName::Usb, "Devices of one start only", cx)
                .gap(rem_px(8.))
                .child(self.listed("compare-devices", lines, FIRST, |n| format!("{n} more"), cx))
        })
    }
}

fn unfinished_label(u: &Unfinished) -> String {
    format!("{} · did not finish", said::moment(u.began_us))
}

fn at(query: String, us: u64) -> Link {
    Link {
        at_us: Some(us),
        ..Subject::LogQuery(query).into()
    }
}

fn only(which: Which) -> String {
    match which {
        Which::This => "only at this start",
        Which::Earlier => "only at the earlier start",
    }
    .into()
}

fn line(
    id: (&'static str, usize),
    front: impl IntoIterator<Item = AnyElement>,
    text: String,
    note: String,
    to: Link,
    cx: &App,
) -> Stateful<Div> {
    let whole = text.clone();
    let said = format!("{text}, {note}");
    link_line_of(id, front, text, cx)
        .aria_label(said)
        .truncate()
        .child(
            caption_said(note, cx)
                .flex_shrink_0()
                .font_features(theme(cx).numbers.clone()),
        )
        .tooltip(move |window, cx| Tooltip::new(whole.clone()).build(window, cx))
        .on_click(move |_, _, cx| navigate(Tab::Logs, View::Main, to.clone(), cx))
}

fn change_line(i: usize, c: &Change, cx: &App) -> Stateful<Div> {
    let (icon, text) = change(c);
    let to = match c.kind {
        Changed::Package(_) => at("cat:packages".into(), c.when.to_us),
        Changed::Kernel | Changed::Firmware => at("unit:kernel".into(), c.when.to_us),
        _ => Link::at(c.when.to_us),
    };
    let when = match c.kind {
        Changed::Kernel | Changed::Firmware => String::new(),
        _ => said::moment(c.when.to_us),
    };
    line(
        ("compare-change", i),
        [glyph(icon, theme(cx).text_secondary, cx)],
        text,
        when,
        to,
        cx,
    )
}

fn unit_line(i: usize, u: &UnitTime, cx: &App) -> Stateful<Div> {
    let t = theme(cx);
    let tint = match u.how {
        How::Longer => t.orange,
        _ => t.text_secondary,
    };
    let icon = super::list::kind(&u.name).icon();
    let card = known_icon(Who::Unit(&u.name), &Icons::index(cx), 16.);
    let to = at(unit_logs_query(&u.name), u.at_us);
    line(
        ("compare-unit", i),
        [glyph(icon, tint, cx)].into_iter().chain(card),
        super::list::display_name(&u.name),
        unit(u),
        to,
        cx,
    )
}

fn said_line(i: usize, s: &Said, cx: &App) -> Stateful<Div> {
    let t = theme(cx);
    let tone = match (s.which, s.priority) {
        (Which::Earlier, _) => Tone::Quiet,
        (_, ..=3) => Tone::Bad,
        _ => Tone::Warning,
    };
    let times = match s.times {
        1 => only(s.which),
        n => format!("{}, {n} times", only(s.which)),
    };
    let to = match s.source.contains(char::is_whitespace) {
        true => Link::at(s.at_us),
        false => at(format!("unit:{}", s.source), s.at_us),
    };
    let text = format!("{}: {}", s.source, s.text);
    line(
        ("compare-said-line", i),
        [glyph(IconName::TriangleAlert, tone.colour(t), cx)],
        text,
        times,
        to,
        cx,
    )
}

fn start_lane(id: &str, label: String, start: &Start, longest: u64, edges: (f32, f32), cx: &App) -> Div {
    let t = theme(cx);
    let mut from = 0;
    let timed = start.timed.iter().flat_map(parts);
    let bars = timed.filter_map(|(kind, us)| {
        let us = us?;
        let bar = Span {
            from: from as f32 / longest as f32,
            to: (from + us) as f32 / longest as f32,
            colour: phase_colour(kind, t),
            tip: format!("{}: {}", phase(kind), time(us)).into(),
        };
        from += us;
        Some(bar)
    });
    let bars: Vec<Span> = bars.collect();
    let length = start
        .timed
        .as_ref()
        .map_or_else(|| "no times".into(), |r| time(r.total_us()));
    lane(id, label, length, bars, edges, cx)
}

fn legend(c: &Comparison, cx: &App) -> Div {
    let t = theme(cx);
    let of = |s: &Start| s.timed.as_ref().map(|r| parts(r).map(|(_, us)| us));
    let (this, earlier) = (of(&c.this), of(&c.earlier));
    let kinds = c.this.timed.as_ref().or(c.earlier.timed.as_ref()).map(parts);
    let of = kinds.into_iter().flatten().enumerate().filter_map(|(i, (kind, _))| {
        let us = |parts: &Option<[Option<u64>; 5]>| parts.and_then(|p| p[i]);
        let words = match (us(&this), us(&earlier)) {
            (Some(a), Some(b)) if time(a) == time(b) => format!("{} {} at both", phase(kind), time(a)),
            (Some(a), Some(b)) => format!("{} {}, earlier {}", phase(kind), time(a), time(b)),
            (Some(us), None) | (None, Some(us)) => format!("{} {}", phase(kind), time(us)),
            (None, None) => return None,
        };
        Some((phase_colour(kind, t), words))
    });
    colours(of, cx)
}
