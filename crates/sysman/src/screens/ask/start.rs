use gpui::{
    AnyElement, App, Context, Div, Global, InteractiveElement, IntoElement, ParentElement, Role,
    StatefulInteractiveElement, Styled, Window, div, prelude::FluentBuilder,
};
use gpui_base::TestSupportExt as _;
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::menu::ContextMenuExt;
use gpui_component::{Icon, Sizable};
use gpui_kit_assets::IconName;
use jiff::tz::TimeZone;

use super::page::column;
use super::{AskScreen, CHANGES, Question};
use crate::data::cases::{Case, writer};
use crate::data::desktop::Behind;
use crate::data::insights::{self, Insight};
use crate::data::logs::now_us;
use crate::data::marks::{self, Mark};
use crate::data::now::{Item, Now, Verdict};
use crate::screens::energy::is_system_battery;
use crate::screens::insights::{destination, kind_icon};
use crate::screens::processes::Icons;
use crate::ui::ask;
use crate::ui::context::{Link, Subject};
use crate::ui::now::ItemLook as _;
use crate::ui::shell::{Tab, navigate};
use crate::ui::theme::{rem_px, theme};
use crate::ui::views::View;
use crate::ui::widgets::answer::part_title;
use crate::ui::widgets::app_icon::known_icon;
use crate::ui::widgets::button::{button, named};
use crate::ui::widgets::callout::callout;
use crate::ui::widgets::fold::fold;
use crate::ui::widgets::layout::stacked_in;
use crate::ui::widgets::mark::Tone;
use crate::ui::widgets::mark::ToneColour as _;
use crate::ui::widgets::now::{Lines, Place, checks, dismiss_button, dismiss_menu, explained, reading, verdict};
use crate::ui::widgets::panel::heading;
use crate::ui::widgets::rows::menu_by_key;
use crate::ui::widgets::text::{footnote_said, said};

const FINDINGS: usize = 2;
const NOTICED: usize = 4;
const MARKS: usize = 5;
const MARK_LABEL: usize = 60;
const OFTEN: [(IconName, &str); 6] = [
    (IconName::Gauge, "It is slow"),
    (IconName::Volume2, "No sound"),
    (IconName::Globe, "The internet is slow"),
    (IconName::Fan, "The fan is loud"),
    (IconName::HardDrive, "The disk is full"),
    (IconName::Timer, "Start-up takes long"),
];
const BATTERY: (IconName, &str) = (IconName::BatteryMedium, "The battery drains fast");

/// Blocking.
pub fn findings(ram: Option<f64>) -> Vec<Insight> {
    let now = now_us() as f64 / 1e6;
    let Ok(recent) = insights::load_recent(now) else {
        return Vec::new();
    };
    let board = insights::growth(&recent.procs, now);
    insights::headline(recent.findings(&board, ram.unwrap_or(0.), now, None), FINDINGS)
}

/// To the right, away from the icon that tells what is wrong.
const CARD: f32 = 22.;
const GROUP: &str = "ask-noticed";

pub struct Noticed {
    pub icon: IconName,
    pub tone: Tone,
    pub title: String,
    pub detail: String,
    pub behind: Option<Behind>,
    pub to: (Tab, Link),
    pub item: Option<Item>,
}

pub fn noticed(now: Option<&Now>, findings: &[Insight]) -> Vec<Noticed> {
    let items = now.into_iter().flat_map(|n| &n.items).map(|item| Noticed {
        icon: item.kind.icon(),
        tone: item.severity.tone(),
        title: item.text.clone(),
        detail: item.means().into(),
        behind: item.who().map(Behind::from),
        to: explained(item),
        item: Some(item.clone()),
    });
    let findings = findings.iter().map(|insight| Noticed {
        icon: kind_icon(insight.kind),
        tone: insight.severity.tone(),
        title: insight.title.clone(),
        detail: insight.detail.clone(),
        behind: insight.target.who().map(Behind::from),
        to: match (&insight.target, destination(insight)) {
            (insights::Target::Process { .. }, (_, link)) => ask::way(link),
            (insights::Target::None, _) => ask::way(Subject::Computer.into()),
            (insights::Target::Gpu, shown) => shown,
        },
        item: None,
    });
    items.chain(findings).collect()
}

fn came_back(cases: &[Case]) -> Vec<Noticed> {
    let tz = TimeZone::system();
    let all = cases.iter().filter_map(|case| {
        let (when, _) = case.watch_says(&tz)?;
        let by = case.by.as_deref();
        let by = by.map_or_else(String::new, |_| format!(" Its title is by {}.", writer(by)));
        Some(Noticed {
            icon: IconName::RotateCcw,
            tone: Tone::Warning,
            title: format!("“{}” came back", case.title),
            detail: format!("{when}. The case shows what was seen, and what helped before.{by}"),
            behind: None,
            to: (Tab::Ask, Subject::Case(case.id.clone()).into()),
            item: None,
        })
    });
    all.collect()
}

/// Kept after a mark is deleted, to put it back.
struct Deleted(Mark);

impl Global for Deleted {}

/// Today's marks, each asked about as "It just happened" is, at its own time.
fn marked(cx: &mut Context<AskScreen>) -> Vec<Div> {
    let today = |t: i64| marks::clock(t, "%F");
    let now = today(now_us() as i64 / 1_000_000);
    let all = marks::shown();
    let shown = all.iter().rev().filter(|m| today(m.t) == now).take(MARKS);
    let line = || div().flex().flex_row().items_center().gap(rem_px(6.));
    let mut rows: Vec<Div> = shown
        .enumerate()
        .map(|(i, mark)| {
            let at = marks::clock(mark.t, "%H:%M");
            let words: String = mark.words.chars().take(MARK_LABEL).collect();
            let label = if words.is_empty() {
                format!("Marked at {at}")
            } else {
                format!("{at} · {words}")
            };
            let delete = Button::new(("ask-mark-delete", i))
                .ghost()
                .small()
                .icon(Icon::new(IconName::X));
            let (asked, gone) = (mark.t.max(0) as u64 * 1_000_000, mark.clone());
            line()
                .child(
                    button(("ask-mark", i), label, cx)
                        .icon(Icon::new(IconName::Bookmark))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.ask_link(&Link::at(asked), cx);
                        })),
                )
                .child(
                    named(delete, format!("Delete the mark of {at}")).on_click(cx.listener(move |_, _, _, cx| {
                        if marks::remove(&marks::path(), &gone).is_ok() {
                            cx.set_global(Deleted(gone.clone()));
                        }
                        cx.notify();
                    })),
                )
        })
        .collect();
    if let Some(Deleted(mark)) = cx.try_global::<Deleted>() {
        let mark = mark.clone();
        let said = format!("Deleted the mark of {}.", marks::clock(mark.t, "%H:%M"));
        let undo = button("ask-mark-undo", "Undo", cx).on_click(cx.listener(move |_, _, _, cx| {
            if marks::add(&marks::path(), mark.t, &mark.words).is_ok() {
                cx.remove_global::<Deleted>();
            }
            cx.notify();
        }));
        rows.push(line().child(footnote_said(said, cx)).child(undo));
    }
    rows
}

fn section() -> Div {
    div().flex().flex_col().gap(rem_px(10.))
}

impl AskScreen {
    pub(super) fn start(&self, window: &Window, cx: &mut Context<Self>) -> Div {
        let lately = section()
            .child(part_title("Did it start not long ago?", cx))
            .child(
                self.lately("ask-moment", IconName::Clock, "It just happened", cx, |this, cx| {
                    this.ask_link(&Link::at(now_us()), cx);
                })
                .child(footnote_said("sysman looks at what was unusual in the last minutes.", cx).min_w_0()),
            )
            .children(marked(cx))
            .child(
                self.lately("ask-changes", IconName::Calendar, CHANGES, cx, |this, cx| {
                    this.ask(CHANGES, Question::Changes, None, cx);
                })
                .child(footnote_said("Updates, settings, devices and services.", cx).min_w_0()),
            );
        column(cx)
            .pt(rem_px(if self.alone { 16. } else { 36. }))
            .pb(rem_px(36.))
            .flex()
            .flex_col()
            .gap(rem_px(28.))
            .child(self.known(cx))
            .child(
                section()
                    .child(part_title("Often asked", cx))
                    .child(self.often(window, cx)),
            )
            .child(lately)
    }

    pub(super) fn first_question(&self, window: &Window, cx: &mut Context<Self>) -> Div {
        let t = theme(cx);
        section()
            .child(
                div()
                    .text_size(t.card_value)
                    .font_weight(t.weight_semibold)
                    .child(said("What's wrong?")),
            )
            .child(self.question_field(window, cx))
    }

    fn lately(
        &self,
        id: &'static str,
        icon: IconName,
        label: &'static str,
        cx: &mut Context<Self>,
        ask: fn(&mut Self, &mut Context<Self>),
    ) -> Div {
        div()
            .flex()
            .flex_row()
            .flex_wrap()
            .items_center()
            .gap(rem_px(12.))
            .child(
                button(id, label, cx)
                    .icon(Icon::new(icon))
                    .on_click(cx.listener(move |this, _, _, cx| ask(this, cx))),
            )
    }

    fn known(&self, cx: &mut Context<Self>) -> Div {
        let now = self.watch.read(cx).now().cloned();
        let dismissed = now.as_ref().and_then(|now| self.dismissed(now, cx));
        let mut all = came_back(&self.returned.read(cx).cases);
        all.extend(noticed(now.as_ref(), &self.findings));
        if all.is_empty() {
            let Some(now) = now else {
                return section().child(reading(cx));
            };
            let (icon, tone, title) = verdict(now.verdict());
            let (title, detail) = match now.verdict() {
                Verdict::Fine if !now.dismissed.is_empty() => {
                    (title, "sysman found nothing to do, apart from what you dismissed.")
                }
                Verdict::Fine => (
                    "All is well",
                    "sysman looked at the things below and found nothing to do.",
                ),
                Verdict::Unknown => (title, "You can still ask: a question reads what it needs by itself."),
                _ => (title, "That is true for what could be read; see below."),
            };
            return section()
                .child(callout(icon, tone.colour(theme(cx)), title, detail, cx))
                .children(dismissed)
                .child(checks(&now, cx));
        }
        let more = all.len().saturating_sub(NOTICED);
        let shown = if self.more_noticed { all.len() } else { NOTICED };
        let last = all.iter().rposition(|n| n.item.is_some());
        let this = cx.entity().downgrade();
        let label = if self.more_noticed {
            "Show less".to_owned()
        } else {
            format!("{more} more")
        };
        section()
            .child(heading(IconName::Search, "sysman noticed", cx))
            .children(
                all.into_iter()
                    .take(shown)
                    .enumerate()
                    .map(|(i, n)| self.thing(i, n, last == Some(i), cx)),
            )
            .when(more > 0, |d| {
                d.child(fold("ask-more-noticed", label, self.more_noticed, move |_, cx| {
                    this.update(cx, |this, cx| {
                        this.more_noticed = !this.more_noticed;
                        cx.notify();
                    })
                    .ok();
                }))
            })
            .children(dismissed)
    }

    fn dismissed(&self, now: &Now, cx: &mut Context<Self>) -> Option<Div> {
        let this = cx.entity().downgrade();
        let toggle = move |_: &mut Window, cx: &mut App| {
            this.update(cx, |this, cx| {
                this.show_dismissed = !this.show_dismissed;
                cx.notify();
            })
            .ok();
        };
        let lines = Lines {
            to: explained,
            filled: false,
            inner: None,
        };
        lines.dismissed("ask-dismissed", now, self.show_dismissed, toggle, cx)
    }

    fn thing(&self, i: usize, n: Noticed, last: bool, cx: &mut Context<Self>) -> AnyElement {
        let t = theme(cx);
        let tint = n.tone.colour(t);
        let icons = Icons::index(cx);
        let card = n.behind.as_ref().and_then(|b| known_icon(b.who(), &icons, CARD));
        let (tab, link) = n.to;
        let detail = if ask::asks(tab) {
            n.detail
        } else {
            format!("{} Opens {}.", n.detail, tab.label())
        };
        let name = match n.tone.word() {
            Some(word) => format!("{word}: {}. {detail}", n.title),
            None => format!("{}. {detail}", n.title),
        };
        let place = Place {
            aside: false,
            stop: true,
            last,
        };
        let dismiss = n.item.as_ref().map(|item| dismiss_button(item, place, GROUP, cx));
        let thing = callout(n.icon, tint, n.title, detail, cx)
            .id(("ask-noticed", i))
            .group(GROUP)
            .debug_selector(move || format!("ask-noticed-{i}"))
            .role(Role::Button)
            .aria_label(name)
            .cursor_pointer()
            .tab_index(0)
            .hover(|d| d.bg(tint.opacity(0.13)))
            .focus_visible(|d| d.border_color(t.blue))
            .on_click(cx.listener(move |this, _, _, cx| {
                if matches!(link.subject, Some(Subject::Case(_))) {
                    navigate(tab, View::Cases, link.clone(), cx);
                } else if ask::asks(tab) {
                    this.ask_link(&link, cx);
                } else {
                    navigate(tab, View::Main, link.clone(), cx);
                }
            }))
            .children(card.map(|card| div().my_auto().child(card)))
            .children(dismiss.map(|dismiss| div().my_auto().child(dismiss)))
            .child(
                Icon::new(IconName::ChevronRight)
                    .small()
                    .text_color(t.text_secondary)
                    .flex_shrink_0()
                    .my_auto(),
            );
        match n.item {
            Some(item) => menu_by_key(thing)
                .test_support()
                .context_menu(move |menu, _, _| dismiss_menu(menu, &item, false))
                .into_any_element(),
            None => thing.test_support().into_any_element(),
        }
    }

    pub(super) fn often(&self, window: &Window, cx: &mut Context<Self>) -> Div {
        let power = self.live.read(cx).latest.as_ref().and_then(|s| s.power.as_ref());
        let battery = power.is_some_and(|p| p.values().any(is_system_battery));
        let last = OFTEN.len() - 1;
        let shown = OFTEN
            .into_iter()
            .enumerate()
            .map(move |(i, often)| if battery && i == last { BATTERY } else { often });
        div()
            .grid()
            .grid_cols(if stacked_in(self.across, window) { 2 } else { 3 })
            .gap(rem_px(8.))
            .children(shown.map(|(icon, text)| {
                button(text, text, cx)
                    .icon(Icon::new(icon))
                    .on_click(cx.listener(move |this, _, _, cx| this.ask_words(text, cx)))
            }))
    }
}

#[cfg(test)]
mod tests {
    use gpui::{Entity, Modifiers, TestAppContext, VisualTestContext};

    use super::*;
    use crate::data::cause::Start;
    use crate::ui::shell::{Shell, settle, test_window};
    use crate::ui::widgets::met;

    #[track_caller]
    fn click(label: &str, cx: &mut VisualTestContext) {
        let found = met(cx).into_iter().find(|e| e.label() == Some(label));
        let at = found.unwrap_or_else(|| panic!("no {label:?}")).bounds().center();
        cx.simulate_click(at, Modifiers::default());
        settle(cx);
    }

    fn shown(label: &str, cx: &mut VisualTestContext) -> bool {
        met(cx).iter().any(|e| e.label() == Some(label))
    }

    fn asked_about(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> Vec<u64> {
        let screen = shell.read_with(cx, |shell, _| shell.screen::<AskScreen>()).unwrap();
        screen.read_with(cx, |screen, cx| {
            let moment = |a: &super::super::Asked| match a.question {
                Question::Cause(Start::Moment(at_us)) => Some(at_us),
                _ => None,
            };
            screen.assistant.read(cx).talk.asked.iter().filter_map(moment).collect()
        })
    }

    // the mark is worth keeping only if it can later be asked about at its own time, and dropped by mistake, got back
    #[gpui::test]
    fn a_mark_of_today_is_asked_about_at_its_time_and_can_be_deleted_and_put_back(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("marks.json");
        marks::INSTEAD.set(path.clone());
        let now = now_us() as i64 / 1_000_000;
        marks::add(&path, now - 3 * 86_400, "last week").unwrap();
        let mark = marks::add(&path, now, "froze").unwrap();
        let (shell, cx) = test_window(cx);
        cx.update(|_, cx| navigate(Tab::Ask, View::Main, Link::default(), cx));
        settle(cx);
        let label = format!("{} · froze", marks::clock(now, "%H:%M"));
        let delete = format!("Delete the mark of {}", marks::clock(now, "%H:%M"));
        assert!(
            !met(cx)
                .iter()
                .any(|e| e.label().is_some_and(|l| l.contains("last week")))
        );

        click(&delete, cx);
        assert!(!shown(&label, cx));
        assert_eq!(marks::read(&path).len(), 1, "the older one stays");
        click("Undo", cx);
        assert_eq!(marks::read(&path)[1], mark);

        click(&label, cx);
        assert_eq!(asked_about(&shell, cx), [now as u64 * 1_000_000]);
    }
}
