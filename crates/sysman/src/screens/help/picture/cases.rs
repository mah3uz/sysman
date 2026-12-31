use gpui::{
    AnyElement, AppContext, Context, Entity, FocusHandle, InteractiveElement, IntoElement, KeyDownEvent, MouseButton,
    ParentElement, Render, StatefulInteractiveElement, Styled, UniformListScrollHandle, Window, div,
    prelude::FluentBuilder,
};
use gpui_component::button::Button;
use gpui_component::{Icon, Sizable};
use gpui_kit_assets::IconName;

use crate::ui::widgets::mark::ToneColour as _;
use crate::ui::shell::Tab;
use crate::ui::theme::{rem_px, theme};
use crate::ui::views;
use crate::ui::widgets::button::button;
use crate::ui::widgets::confirm::Confirm;
use crate::ui::widgets::fold::fold;
use crate::ui::widgets::inspector::{action, actions, inspector, outcome, section, sections, state_line, title};
use crate::ui::widgets::lines::{lines, numbered};
use crate::ui::widgets::mark::{Tone, row_mark, status};
use crate::ui::widgets::permission::exact;
use crate::ui::widgets::rows::{self, ListKey, cell, list_key, row, rows as list};
use crate::ui::widgets::sidebar::{self, Side, Sidebar, Widths};
use crate::ui::widgets::state::{State, state};
use crate::ui::widgets::text::body;
use crate::ui::widgets::toolbar::{inspector_button, toolbar};

const INSPECTOR: Widths = Widths::new(352., 280., 600.);
/// Below this the list keeps the name and how it ended, and gives up what helped.
const WIDE: f32 = 1000.;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum End {
    Watching,
    Fixed,
    CameBack,
    NotTheComputer,
}

impl End {
    fn tone(self) -> Tone {
        match self {
            Self::Watching => Tone::Notice,
            Self::Fixed => Tone::Good,
            Self::CameBack => Tone::Warning,
            Self::NotTheComputer => Tone::Quiet,
        }
    }

    fn word(self) -> &'static str {
        match self {
            Self::Watching => "Fixed, watching",
            Self::Fixed => "Fixed",
            Self::CameBack => "Came back",
            Self::NotTheComputer => "Not the computer",
        }
    }
}

/// What was done with a yes.
#[derive(Clone, Copy)]
struct Changed {
    result: &'static str,
    command: &'static str,
    /// How it is undone, or what is lost.
    take_back: Result<&'static str, &'static str>,
}

#[derive(Clone)]
struct Case {
    day: &'static str,
    icon: IconName,
    name: &'static str,
    end: End,
    until: &'static str,
    cause: &'static str,
    helped: &'static str,
    help: &'static str,
    change: Option<Changed>,
}

const CASES: &[Case] = &[
    Case {
        day: "Dec 30",
        icon: IconName::Volume2,
        name: "No sound",
        end: End::Watching,
        until: "until January 6",
        cause: "After an update, the sound program could not read the settings it had saved before, and stopped each \
                time.",
        helped: "Old sound settings put aside",
        help: "Putting the old settings aside, so that it started with fresh ones.",
        change: Some(Changed {
            result: "The old settings are put aside.",
            command: "mv ~/.local/state/wireplumber ~/.local/state/wireplumber.old\n\
                      systemctl --user restart wireplumber",
            take_back: Ok("You can take this back."),
        }),
    },
    Case {
        day: "Dec 21",
        icon: IconName::HardDrive,
        name: "The disk was full",
        end: End::Fixed,
        until: "for 9 days",
        cause: "The trash had not been emptied since March and held 38 GB.",
        helped: "Trash emptied",
        help: "Emptying the trash.",
        change: Some(Changed {
            result: "The trash is empty.",
            command: "gio trash --empty",
            take_back: Err("This cannot be taken back. The files are gone for good."),
        }),
    },
    Case {
        day: "Dec 12",
        icon: IconName::Wifi,
        name: "Wi-Fi drops every evening",
        end: End::CameBack,
        until: "on December 14",
        cause: "Not found. The signal is strong, and the router is the one that ends the connection.",
        helped: "Nothing yet",
        help: "Nothing so far. Restarting the router helped for two days.",
        change: None,
    },
    Case {
        day: "Nov 30",
        icon: IconName::AppWindow,
        name: "The second screen stays black after the computer wakes up from sleep",
        end: End::Fixed,
        until: "for 30 days",
        cause: "The screen woke up slower than the computer waited for it.",
        helped: "Newer graphics driver",
        help: "The newer graphics driver, which came with the updates of December 1.",
        change: None,
    },
    Case {
        day: "Nov 18",
        icon: IconName::Globe,
        name: "The internet was slow",
        end: End::NotTheComputer,
        until: "over after 2 hours",
        cause: "A fault at the internet provider.",
        helped: "Waiting",
        help: "Waiting. The provider mended it.",
        change: None,
    },
];

pub struct Cases {
    cases: Vec<Case>,
    selected: Option<usize>,
    details: bool,
    undone: bool,
    right: Entity<Sidebar>,
    scroll: UniformListScrollHandle,
    keys: FocusHandle,
    focused: bool,
}

impl Cases {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let empty = super::scene() == Some("no-cases");
        let cases = if empty { vec![] } else { CASES.to_vec() };
        let mut this = Self {
            selected: None,
            details: false,
            undone: false,
            right: cx.new(|_| Sidebar::on_demand("cases.right", Side::Right, INSPECTOR)),
            scroll: UniformListScrollHandle::new(),
            keys: cx.focus_handle(),
            focused: false,
            cases,
        };
        if !this.cases.is_empty() {
            this.select(Some(0), cx);
        }
        this
    }

    fn select(&mut self, at: Option<usize>, cx: &mut Context<Self>) {
        self.selected = at;
        self.details = false;
        self.undone = false;
        self.right.update(cx, |s, cx| s.set_collapsed(at.is_none(), cx));
        cx.notify();
    }

    fn remove(&mut self, at: usize, cx: &mut Context<Self>) {
        self.cases.remove(at);
        self.select(None, cx);
    }

    fn list(&self, wide: bool, cx: &mut Context<Self>) -> AnyElement {
        if self.cases.is_empty() {
            return state(
                State::Nothing,
                "No cases yet",
                "When a problem is solved in Ask, you can keep it here. If it comes back, sysman shows what helped.",
                cx,
            )
            .into_any_element();
        }
        list(
            "cases-list",
            self.cases.len(),
            &self.scroll,
            cx.processor(move |this: &mut Self, range: std::ops::Range<usize>, _, cx| {
                let t = theme(cx);
                range
                    .map(|i| {
                        let case = &this.cases[i];
                        row(("case", i), this.selected == Some(i), cx)
                            .on_click(cx.listener(move |this, _, _, cx| this.select(Some(i), cx)))
                            .child(row_mark(case.end.tone(), t))
                            .child(cell(case.day, 48., cx))
                            .child(
                                Icon::new(case.icon)
                                    .xsmall()
                                    .text_color(t.text_secondary)
                                    .flex_shrink_0(),
                            )
                            .child(div().flex_1().min_w_0().truncate().child(case.name))
                            .when(wide, |d| d.child(cell(case.helped, 190., cx).truncate()))
                            .child(
                                status(case.end.tone().colour(t), case.end.word())
                                    .w(rem_px(120.))
                                    .flex_shrink_0(),
                            )
                            .into_any_element()
                    })
                    .collect()
            }),
            cx,
        )
        .into_any_element()
    }

    fn inspector(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let at = self.selected?;
        let case = self.cases.get(at)?;
        let t = theme(cx);
        let this = cx.entity().downgrade();
        let (close, delete, name) = (this.clone(), this.clone(), case.name);
        let change_section = case.change.map(|p| {
            let undo = match (p.take_back, self.undone) {
                (Err(text), _) => body(text, cx).text_color(t.text_secondary).into_any_element(),
                (Ok(_), true) => {
                    outcome(crate::ui::widgets::inspector::Outcome::Done("Taken back".into()), cx).into_any_element()
                }
                (Ok(_), false) => div()
                    .flex()
                    .child(
                        button("case-undo", "Take back", cx)
                            .icon(Icon::new(IconName::Undo2))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.undone = true;
                                cx.notify();
                            })),
                    )
                    .into_any_element(),
            };
            section(IconName::PencilLine, "What was changed", cx)
                .child(body(p.result, cx))
                .child(undo)
                .child(fold("case-details", "Details", self.details, move |_, cx| {
                    this.update(cx, |this, cx| {
                        this.details = !this.details;
                        cx.notify();
                    })
                    .ok();
                }))
                .when(self.details, |d| {
                    d.child(exact("What ran", None, cx).child(lines(&numbered(p.command), cx)))
                })
        });
        let watching = case.end == End::Watching;
        Some(
            inspector("case-inspector", cx)
                .child(
                    sections()
                        .child(title(
                            Icon::new(case.icon).text_color(t.text_secondary),
                            case.name,
                            format!("Asked on {}", case.day),
                            move |_, cx| {
                                close.update(cx, |this, cx| this.select(None, cx)).ok();
                            },
                            cx,
                        ))
                        .child(state_line(
                            case.end.tone().colour(t),
                            case.end.word(),
                            case.until,
                            "",
                            cx,
                        ))
                        .child(section(IconName::Search, "What was wrong", cx).child(body(case.cause, cx)))
                        .child(section(IconName::CircleCheck, "What helped", cx).child(body(case.help, cx)))
                        .children(change_section)
                        .child(
                            actions()
                                .when(watching, |d| {
                                    d.child(action("case-watch", IconName::EyeOff, "Stop watching").on_click(
                                        cx.listener(move |this, _, _, cx| {
                                            this.cases[at].end = End::Fixed;
                                            this.cases[at].until = "today";
                                            cx.notify();
                                        }),
                                    ))
                                })
                                .child(action("case-copy", IconName::Copy, "Copy report").on_click({
                                    let text = format!("{}\n{}\n{}", case.name, case.cause, case.help);
                                    move |_, _, cx| cx.write_to_clipboard(gpui::ClipboardItem::new_string(text.clone()))
                                }))
                                .child(action("case-delete", IconName::Trash, "Delete case").on_click(
                                    move |_, window, cx| {
                                        let this = delete.clone();
                                        Confirm {
                                            title: format!("Delete “{name}”?").into(),
                                            explain: "What helped is forgotten too. This cannot be taken back.".into(),
                                            action: "Delete case",
                                            danger: true,
                                        }
                                        .ask(
                                            move |_, cx| {
                                                this.update(cx, |this, cx| this.remove(at, cx)).ok();
                                            },
                                            window,
                                            cx,
                                        )
                                    },
                                )),
                        ),
                )
                .into_any_element(),
        )
    }
}

impl Render for Cases {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !std::mem::replace(&mut self.focused, true) {
            self.keys.focus(window, cx);
        }
        let open = !self.right.read(cx).collapsed();
        let wide = !open || window.viewport_size().width >= rem_px(WIDE).to_pixels(window.rem_size());
        let list = self.list(wide, cx);
        let content = sidebar::showing(&self.right, cx).then(|| self.inspector(cx)).flatten();
        let right = sidebar::sidebar(&self.right, content, window, cx);
        let sidebar = self.right.clone();
        let keys = self.keys.clone();
        div()
            .size_full()
            .flex()
            .flex_col()
            .track_focus(&self.keys)
            .on_key_down(cx.listener(|this, e: &KeyDownEvent, _, cx| {
                match list_key(e) {
                    Some(ListKey::Close) if this.selected.is_some() => this.select(None, cx),
                    Some(ListKey::Step(by)) => {
                        this.select(rows::step(this.selected, this.cases.len(), by, |_| true), cx)
                    }
                    _ => return,
                }
                cx.stop_propagation();
            }))
            .child(
                toolbar(cx)
                    .children(views::switch(Tab::Help, cx))
                    .child(div().flex_1())
                    .child(
                        inspector_button(
                            Button::new("cases-inspector").small(),
                            "case",
                            self.selected.is_some(),
                            open,
                        )
                        .on_click(move |_, _, cx| sidebar.update(cx, |s, cx| s.toggle(cx))),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_1()
                    .min_h_0()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .pt(rem_px(6.))
                            .on_mouse_down(MouseButton::Left, move |_, window, cx| keys.focus(window, cx))
                            .child(list),
                    )
                    .child(right),
            )
    }
}
