use std::time::{Duration, Instant};

use gpui::{
    AppContext, Context, Entity, FocusHandle, InteractiveElement, IntoElement, KeyDownEvent, ParentElement, Pixels,
    Render, Size, Styled, Subscription, Task, Window, div, px, size,
};
use gpui_component::Icon;
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::input::Escape;
use gpui_kit_assets::IconName;

use crate::data::live::{self, Live};
use crate::data::prefs::prefs;
use crate::screens::help::Help;
use crate::ui::context::Link;
use crate::ui::shell::{
    self, CONTROL_HEIGHT, Idle, PauseAfter, TITLE_BAR_HEIGHT, Tab, TitlebarDrag, drag_area, navigate, pill,
    title_controls,
};
use crate::ui::theme::{self, rem_px, theme};
use crate::ui::views::View;
use crate::ui::widgets::button::{labelled, named};
use crate::ui::widgets::toolbar::sidebar_button;
use crate::ui::windows::{self, Which};

pub const TITLE: &str = "Ask Sysman";
pub const LEAST: Size<Pixels> = size(px(380.), px(480.));
const USUAL: Size<Pixels> = size(px(460.), px(640.));
const SIZE: &str = "ask.size";
/// Narrower than this, the words of a button would push the title out.
const ROOMY: f32 = 400.;
const DRAIN_EVERY: Duration = Duration::from_millis(250);

pub fn remembered() -> Size<Pixels> {
    fits(prefs().lock().ok().and_then(|p| p.get(SIZE)))
}

fn fits(stored: Option<(f32, f32)>) -> Size<Pixels> {
    let stored = stored.filter(|(w, h)| w.is_finite() && h.is_finite());
    stored.map_or(USUAL, |(w, h)| size(px(w), px(h)).max(&LEAST))
}

pub struct AskWindow {
    help: Entity<Help>,
    body: FocusHandle,
    size: Option<Size<Pixels>>,
    idle: Idle,
    /// Until nobody has used the window for long enough.
    unused: Option<Task<()>>,
    _watching: [Subscription; 6],
}

impl AskWindow {
    pub fn new(link: &Link, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let live = cx.new(|_| Live::default());
        cx.observe(&live, |_, _, cx| cx.notify()).detach();
        read_once(&live, cx);
        let help = cx.new(|cx| Help::in_own_window(live, link, cx));
        windows::ask_opened(&help, window, cx);
        theme::window_appearance(window.appearance(), cx);
        cx.set_global(shell::AskUnused(false));
        Self {
            help,
            body: cx.focus_handle(),
            size: None,
            idle: Idle::new(PauseAfter::load().time()),
            unused: None,
            _watching: [
                cx.observe_window_bounds(window, |this, window, _| {
                    if !shell::laid_out(window) {
                        // without the shadow around it, or it would grow with every opening
                        this.size = Some(window.inner_window_bounds().get_bounds().size);
                    }
                }),
                cx.observe_window_activation(window, |this, window, cx| {
                    this.idle.focus(window.is_window_active(), Instant::now());
                    this.watch_use(cx);
                }),
                cx.observe_window_visibility(window, |this, visibility, _, cx| {
                    this.idle.show(visibility.is_visible());
                    this.watch_use(cx);
                }),
                cx.observe_window_appearance(window, |_, window, cx| {
                    theme::window_appearance(window.appearance(), cx);
                }),
                cx.on_focus_lost(window, |this, window, cx| this.focus(window, cx)),
                cx.on_release(|this, _| this.remember()),
            ],
        }
    }

    fn remember(&self) {
        if let (Some(size), Ok(mut p)) = (self.size, prefs().lock()) {
            p.set(SIZE, &(f32::from(size.width), f32::from(size.height)));
        }
    }

    fn focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        // the page may have nothing to type in, and the keys still have to arrive
        self.body.focus(window, cx);
        self.help.update(cx, |help, cx| help.focus_field(window, cx));
    }

    fn watch_use(&mut self, cx: &mut Context<Self>) {
        let unused = self.idle.paused(Instant::now());
        if unused != cx.global::<shell::AskUnused>().0 {
            cx.set_global(shell::AskUnused(unused));
            cx.notify();
        }
        self.unused = self.idle.left(Instant::now()).map(|left| {
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(left).await;
                this.update(cx, |this, cx| this.watch_use(cx)).ok();
            })
        });
    }

    fn escape(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self
            .help
            .update(cx, |help, cx| help.lower_history(cx) || help.clear_typed(cx))
        {
            windows::close(Which::Ask, window, cx);
        }
    }

    fn title_bar(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx);
        let started = self.help.read(cx).started(cx);
        let left = self.help.read(cx).sidebar(cx);
        let roomy = window.viewport_size().width >= rem_px(ROOMY).to_pixels(window.rem_size());
        let round = |id: &'static str, icon, name: &'static str| {
            named(pill(Button::new(id).ghost().icon(Icon::new(icon)), t), name)
                .w(CONTROL_HEIGHT)
                .debug_selector(move || id.into())
        };
        let new = (started && !left.read(cx).open()).then(|| {
            const NEW: &str = "New question";
            let button = pill(Button::new("ask-new").ghost().icon(Icon::new(IconName::Plus)), t);
            let button = match roomy {
                true => labelled(button, NEW, cx).px(rem_px(12.)),
                false => named(button, NEW).w(CONTROL_HEIGHT),
            };
            button
                .debug_selector(|| "ask-new".into())
                .on_click(cx.listener(|this, _, _, cx| this.help.update(cx, |help, cx| help.start_over(cx))))
        });
        let controls = title_controls("ask-controls")
            .children(new)
            .child(
                round("ask-open", IconName::ExternalLink, "Open in sysman").on_click(|_, window, cx| {
                    navigate(Tab::Help, View::Main, Link::default(), cx);
                    // once sysman shows the talk, this window can go without ending it
                    window.defer(cx, |window, cx| windows::close(Which::Ask, window, cx));
                }),
            )
            .child(
                round("ask-close", IconName::X, "Close")
                    .on_click(|_, window, cx| windows::close(Which::Ask, window, cx)),
            );
        drag_area("ask-drag", TitlebarDrag::load())
            .w_full()
            .flex_none()
            .h(TITLE_BAR_HEIGHT)
            .flex()
            .flex_row()
            .items_center()
            .gap(rem_px(8.))
            .px(rem_px(14.))
            .child(title_controls("ask-left").child(pill(sidebar_button(&left, cx).ghost(), t).w(CONTROL_HEIGHT)))
            .child(
                Icon::new(Tab::Help.icon())
                    .size_4()
                    .flex_shrink_0()
                    .text_color(t.text_secondary),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(t.panel_title)
                    .font_weight(t.weight_semibold)
                    .child(TITLE),
            )
            .child(controls)
    }
}

/// What it says of this computer's parts is enough once; the charts are in the main window.
fn read_once(live: &Entity<Live>, cx: &mut Context<AskWindow>) {
    let Some(events) = live::socket_path().map(live::spawn) else {
        return;
    };
    let live = live.downgrade();
    cx.spawn(async move |_, cx| {
        loop {
            cx.background_executor().timer(DRAIN_EVERY).await;
            let read = live.update(cx, |live, cx| {
                events.try_iter().for_each(|event| live.apply(event));
                live.latest.is_some().then(|| cx.notify()).is_some()
            });
            if read.unwrap_or(true) {
                return;
            }
        }
    })
    .detach();
}

impl Render for AskWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let bar = self.title_bar(window, cx).into_any_element();
        let t = theme(cx);
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(t.window)
            .text_color(t.text)
            .font_family(t.font.clone())
            .font_weight(t.weight_body)
            .track_focus(&self.body)
            .on_action(cx.listener(|this, _: &Escape, window, cx| this.escape(window, cx)))
            .on_key_down(cx.listener(|this, e: &KeyDownEvent, window, cx| {
                if e.keystroke.key == "escape" && !e.keystroke.modifiers.modified() {
                    cx.stop_propagation();
                    this.escape(window, cx);
                }
            }))
            .child(bar)
            .child(div().flex_1().min_h_0().child(self.help.clone()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // A file edited by hand, or one from another version, must not give a window that cannot be used.
    #[test]
    fn a_kept_size_is_never_smaller_than_what_fits_a_card() {
        assert_eq!(fits(None), USUAL);
        assert_eq!(fits(Some((700., 900.))), size(px(700.), px(900.)));
        assert_eq!(fits(Some((10., 900.))), size(LEAST.width, px(900.)));
        assert_eq!(fits(Some((f32::NAN, 900.))), USUAL);
    }
}
