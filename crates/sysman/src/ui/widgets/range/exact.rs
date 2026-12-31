use std::rc::Rc;

use gpui::{
    App, AppContext, Context, Entity, FocusHandle, Focusable, InteractiveElement, IntoElement, ParentElement, Render,
    Styled, Window, div, prelude::FluentBuilder,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::input::{Escape, Input, InputEvent, InputState};
use gpui_component::{Disableable, Sizable};
use jiff::tz::TimeZone;

use super::passed;
#[cfg(debug_assertions)]
use super::pick;
#[cfg(any(test, debug_assertions))]
use super::{LEAST_S, Period, Scope};
use crate::charts::trend::clock;
use crate::data::logs::{now_us, time};
use crate::ui::theme::{rem_px, theme};
use crate::ui::widgets::mark::Tone;
use crate::ui::widgets::mark::ToneColour as _;
use crate::ui::widgets::popover::PRESSING;

const WIDTH: f32 = 300.;
const HINT: &str = "03:00, yesterday 22:00, 2026-12-29 03:00, a pasted timestamp or 2h for two hours ago. \
                    Dragging across a chart picks a time too.";

type Done = Rc<dyn Fn(Option<&Typed>, &mut App)>;

/// The two times of an exact range, as typed. `done` gets `None` where the form is left without one.
pub(crate) struct Form {
    pub(crate) open: bool,
    least_s: i64,
    done: Done,
    from: Entity<InputState>,
    to: Entity<InputState>,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Typed {
    pub(crate) from: i64,
    pub(crate) to: i64,
    pub(crate) notes: Vec<String>,
}

pub(crate) fn typed(from: &str, to: &str, least_s: i64, now_us: u64, tz: &TimeZone) -> Result<Typed, String> {
    let not_a_time = |field: &str, value: &str| match value.trim() {
        "" => format!("{field} needs a time"),
        v => format!("{field}: “{v}” is not a time"),
    };
    let start = time::read(from, now_us, tz).ok_or_else(|| not_a_time("From", from))?;
    let end = match to.trim() {
        "now" => "0s",
        to => to,
    };
    let end = time::read_end(end, start.at, now_us, tz).ok_or_else(|| not_a_time("To", to))?;
    if end.at.us <= start.at.us {
        return Err("From has to be earlier than To".into());
    }
    let second = |us: u64| (us / 1_000_000) as i64;
    let (asked, now) = ((second(start.at.us), second(end.at.us)), second(now_us));
    let (from, to) = passed(asked.0, asked.1, now, least_s).ok_or("That time is still to come")?;
    let mut notes: Vec<String> = start.note.into_iter().chain(end.note).collect();
    if asked.1 > now {
        notes.push("It is not over yet, so it is taken until now".into());
    }
    if asked.1.min(now) - asked.0 < least_s {
        notes.push("A minute is the least that can be shown".into());
    }
    Ok(Typed { from, to, notes })
}

/// Development aid: `SYSMAN_DEV_RANGE` is a preset's label, or two times with a bar between.
#[cfg(debug_assertions)]
pub fn pick_from_env(cx: &mut gpui::App) {
    let Ok(asked) = std::env::var("SYSMAN_DEV_RANGE") else {
        return;
    };
    let period = match asked.split_once('|') {
        Some((from, to)) => typed(from, to, LEAST_S, now_us(), &TimeZone::system())
            .ok()
            .map(|t| Period::Exact(t.from, t.to)),
        None => super::Range::ALL
            .into_iter()
            .find(|r| r.label() == asked)
            .map(Period::Last),
    };
    match period {
        Some(period) => pick(Scope::Dashboard, period, cx),
        None => eprintln!("SYSMAN_DEV_RANGE: {asked:?} is no range"),
    }
}

impl Form {
    pub(crate) fn new(
        least_s: i64,
        done: impl Fn(Option<&Typed>, &mut App) + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut field = |hint: &'static str| {
            let input = cx.new(|cx| InputState::new(window, cx).placeholder(hint));
            cx.subscribe(&input, |this: &mut Self, _, event: &InputEvent, cx| match event {
                InputEvent::Change => cx.notify(),
                InputEvent::PressEnter { .. } => this.show(cx),
                _ => {}
            })
            .detach();
            input
        };
        Self {
            open: false,
            least_s,
            done: Rc::new(done),
            from: field("yesterday 22:00"),
            to: field("06:00"),
        }
    }

    pub(crate) fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.from.focus_handle(cx)
    }

    /// Opens on the range in force, so that one end can be changed alone.
    pub(crate) fn set_open(&mut self, on: Option<(i64, i64)>, window: &mut Window, cx: &mut Context<Self>) {
        self.open = on.is_some();
        if let Some((from, to)) = on {
            let text = |t: i64| clock(t as f64, "%Y-%m-%d %H:%M:%S");
            self.write(&text(from), &text(to), window, cx);
            self.from.focus_handle(cx).focus(window, cx);
        }
        cx.notify();
    }

    pub(crate) fn write(&mut self, from: &str, to: &str, window: &mut Window, cx: &mut Context<Self>) {
        for (input, value) in [(&self.from, from), (&self.to, to)] {
            let value = value.to_string();
            input.update(cx, |s, cx| s.set_value(value, window, cx));
        }
    }

    fn typed(&self, cx: &App) -> Result<Typed, String> {
        let value = |input: &Entity<InputState>| input.read(cx).value().to_string();
        typed(
            &value(&self.from),
            &value(&self.to),
            self.least_s,
            now_us(),
            &TimeZone::system(),
        )
    }

    fn show(&mut self, cx: &mut Context<Self>) {
        if let Ok(t) = self.typed(cx) {
            self.pick(t, cx);
        }
    }

    fn pick(&mut self, t: Typed, cx: &mut Context<Self>) {
        self.open = false;
        (self.done)(Some(&t), cx);
        cx.notify();
    }

    fn shortcut(&mut self, span: Option<(String, String)>, cx: &mut Context<Self>) {
        let read = |(from, to): (String, String)| typed(&from, &to, self.least_s, now_us(), &TimeZone::system());
        if let Some(Ok(t)) = span.map(read) {
            self.pick(t, cx);
        }
    }
}

impl Render for Form {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx);
        let labelled = |label: &'static str, input: &Entity<InputState>| {
            div()
                .flex()
                .flex_col()
                .gap(rem_px(3.))
                .child(
                    div()
                        .text_size(t.small_caption)
                        .text_color(t.text_secondary)
                        .child(label),
                )
                .child(
                    Input::new(input)
                        .small()
                        .when(!input.focus_handle(cx).is_focused(window), |i| {
                            i.border_color(t.control_border)
                        }),
                )
        };
        let short = |id: &'static str, label: &'static str| Button::new(id).outline().xsmall().label(label);
        let typed = self.typed(cx);
        let ready = typed.is_ok();
        let says = div().flex().flex_col().gap(rem_px(3.)).text_size(t.caption);
        let says = match typed {
            Ok(typed) => {
                let shown = |s: i64| clock(s as f64, "%a %-d %b %Y %H:%M:%S");
                says.child(format!("{} to {}", shown(typed.from), shown(typed.to)))
                    .children(
                        typed
                            .notes
                            .into_iter()
                            .map(|n| div().text_color(t.ink(Tone::Warning.colour(t))).child(n)),
                    )
            }
            Err(why) => says.child(div().text_color(t.ink(Tone::Bad.colour(t))).child(why)),
        };
        div()
            .w(rem_px(WIDTH))
            .key_context(PRESSING)
            .flex()
            .flex_col()
            .gap(rem_px(10.))
            // closing the form is all this Escape does: the range stays as it was
            .on_action(cx.listener(|this, _: &Escape, window, cx| {
                this.set_open(None, window, cx);
                (this.done)(None, cx);
            }))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap(rem_px(6.))
                    .child(short("last-night", "Last night").on_click(
                        cx.listener(|this, _, _, cx| {
                            this.shortcut(time::last_night(now_us(), &TimeZone::system()), cx)
                        }),
                    ))
                    .child(short("yesterday", "Yesterday").on_click(
                        cx.listener(|this, _, _, cx| this.shortcut(time::yesterday(now_us(), &TimeZone::system()), cx)),
                    )),
            )
            .child(labelled("From", &self.from))
            .child(labelled("To", &self.to))
            .child(says)
            .child(div().text_size(t.small_caption).text_color(t.text_tertiary).child(HINT))
            .child(
                div().flex().flex_row().justify_end().child(
                    Button::new("show-exact")
                        .primary()
                        .small()
                        .label("Show")
                        .disabled(!ready)
                        .on_click(cx.listener(|this, _, _, cx| this.show(cx))),
                ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: u64 = 1_798_632_000_000_000;

    fn read(from: &str, to: &str) -> Result<Typed, String> {
        let tz = TimeZone::get("Europe/Berlin").expect("these tests need the zone database");
        typed(from, to, LEAST_S, NOW, &tz)
    }

    #[test]
    fn the_times_a_person_types_give_the_seconds_the_history_is_read_by() {
        let night = read("yesterday 22:00", "06:00").unwrap();
        assert_eq!(
            (night.from, night.to),
            (1_798_578_000, 1_798_606_800),
            "it ends after it begins"
        );
        let now = (NOW / 1_000_000) as i64;
        let last = read("2h", "now").unwrap();
        assert_eq!((last.from, last.to), (now - 7200, now));
        assert_eq!(last.notes, Vec::<String>::new());
    }

    #[test]
    fn what_was_asked_and_what_is_shown_never_differ_in_silence() {
        let open = read("today 10:00", "today 23:00").unwrap();
        assert_eq!(open.to, (NOW / 1_000_000) as i64);
        assert!(open.notes[0].contains("until now"), "{:?}", open.notes);
        let moment = read("today 10:00:00", "today 10:00:05").unwrap();
        assert_eq!(moment.to - moment.from, LEAST_S);
        assert!(moment.notes[0].contains("A minute"), "{:?}", moment.notes);
        assert!(read("2026-10-25 02:30", "2026-10-25 09:00").unwrap().notes[0].contains("came twice"));
    }

    #[test]
    fn a_time_that_cannot_be_shown_says_why() {
        for (from, to, why) in [
            ("noon", "06:00", "From: “noon” is not a time"),
            ("03:00", "", "To needs a time"),
            ("2026-12-29 03:00", "2026-12-28 03:00", "From has to be earlier than To"),
            ("2027-02-01 03:00", "2027-02-01 04:00", "That time is still to come"),
        ] {
            assert_eq!(read(from, to), Err(why.into()), "{from} to {to}");
        }
    }

    #[gpui::test]
    fn a_shortcut_of_the_form_is_pressed_by_enter_and_picks_its_range(cx: &mut gpui::TestAppContext) {
        use crate::ui::widgets::press;
        use crate::ui::widgets::range::{period, range_picker};

        struct Shown;
        impl Render for Shown {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div().child(range_picker(Scope::Dashboard))
            }
        }
        cx.update(|cx| {
            gpui_component::init(cx);
            crate::ui::theme::install(Default::default(), Default::default(), cx);
            crate::ui::actions::install(cx);
        });
        let (_, cx) = cx.add_window_view(|window, cx| {
            let view = cx.new(|_| Shown);
            gpui_component::Root::new(view, window, cx)
        });
        cx.update(|window, _| window.activate_window());
        cx.run_until_parked();
        // Tab only moves from something that has the keys
        cx.update(|window, cx| window.focus_next(cx));
        // the link toggle and the six presets stand before the button that opens the form
        for _ in 0..7 {
            press("tab", cx);
        }
        press("enter", cx);
        // the form opens in its first field, after the two shortcuts
        press("shift-tab", cx);
        press("enter", cx);
        let picked = cx.update(|_, cx| period(Scope::Dashboard, cx));
        assert!(
            matches!(picked, Period::Exact(..)),
            "Enter only closed the form: {picked:?}"
        );
    }
}
