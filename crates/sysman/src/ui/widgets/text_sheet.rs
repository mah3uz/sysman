use std::time::Duration;

use gpui::{
    App, AppContext, ClipboardItem, Context, Entity, IntoElement, ParentElement, Render, SharedString, Styled, Task,
    Window, div, prelude::FluentBuilder, px,
};
use gpui_component::button::Button;
use gpui_component::input::{Textarea, TextareaState};
use gpui_component::switch::Switch;
use gpui_component::{Icon, Sizable, WindowExt};
use gpui_kit_assets::IconName;

use super::save::save_as;
use super::sheet::{room, titled};
use super::text::footnote;
use crate::ui::theme::{rem_px, theme};
use crate::ui::widgets::ring::{field_ring, tab_leaves};

const COPIED: Duration = Duration::from_millis(1500);
const WIDTH: f32 = 760.;
const TEXT_HEIGHT: f32 = 440.;
const NOTE_HEIGHT: f32 = 46.;

pub struct Head {
    pub title: &'static str,
    pub subtitle: SharedString,
    pub waiting: &'static str,
}

pub struct Page {
    pub text: String,
    /// The same text with stand-ins for names; shown first where there is one.
    pub without_names: Option<String>,
}

/// What a text that is about to be shared needs beside it.
struct Sharing {
    note: &'static str,
    file: String,
}

/// A long text another program wrote, in a dialog: selectable and copyable, never editable.
struct TextSheet {
    head: Head,
    state: Entity<TextareaState>,
    page: Option<Result<Page, String>>,
    sharing: Option<Sharing>,
    hide_names: bool,
    /// The text changed and the field has yet to be given it, which needs the window a frame has.
    fresh: bool,
    copied: bool,
}

pub fn open(head: Head, text: Task<Result<String, String>>, window: &mut Window, cx: &mut App) {
    let page = cx.background_executor().spawn(async move {
        text.await.map(|text| Page {
            text,
            without_names: None,
        })
    });
    show(head, None, page, window, cx);
}

/// A text to be shared: read before it is copied or saved to `file`, with names hidden unless that is turned off.
pub fn preview(
    head: Head,
    note: &'static str,
    file: String,
    page: Task<Result<Page, String>>,
    window: &mut Window,
    cx: &mut App,
) {
    show(head, Some(Sharing { note, file }), page, window, cx);
}

fn show(head: Head, sharing: Option<Sharing>, page: Task<Result<Page, String>>, window: &mut Window, cx: &mut App) {
    let title = head.title;
    let sheet = cx.new(|cx| {
        let state = cx.new(|cx| {
            let mut s = TextareaState::new(window, cx);
            s.set_readonly(true, cx);
            s
        });
        cx.spawn(async move |this, cx| {
            let page = page.await;
            this.update(cx, |this: &mut TextSheet, cx| {
                this.page = Some(page);
                this.fresh = true;
                cx.notify();
            })
            .ok();
        })
        .detach();
        TextSheet {
            head,
            state,
            page: None,
            sharing,
            hide_names: true,
            fresh: false,
            copied: false,
        }
    });
    window.open_dialog(cx, move |dialog, window, cx| {
        titled(dialog, title, sheet.clone(), WIDTH, window, cx)
    });
}

impl TextSheet {
    fn text(&self) -> Option<&String> {
        let page = self.page.as_ref()?.as_ref().ok()?;
        let hidden = page.without_names.as_ref().filter(|_| self.hide_names);
        Some(hidden.unwrap_or(&page.text))
    }
}

impl Render for TextSheet {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if std::mem::take(&mut self.fresh)
            && let Some(text) = self.text().cloned()
        {
            self.state.update(cx, |s, cx| s.set_value(text, window, cx));
        }
        let t = theme(cx);
        let copy = self.text().cloned();
        let save = self.sharing.as_ref().map(|s| s.file.clone()).zip(copy.clone());
        let names = self.page.as_ref().and_then(|p| p.as_ref().ok()?.without_names.as_ref());
        let names = names.map(|_| {
            div().flex_shrink_0().child(
                Switch::new("text-sheet-names")
                    .small()
                    .color(t.blue)
                    .label("Hide names")
                    .checked(self.hide_names)
                    .on_click(cx.listener(|this, on: &bool, _, cx| {
                        this.hide_names = *on;
                        this.fresh = true;
                        this.copied = false;
                        cx.notify();
                    })),
            )
        });
        let header = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(rem_px(8.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(t.caption)
                    .text_color(t.text_secondary)
                    .truncate()
                    .child(self.head.subtitle.clone()),
            )
            .children(names)
            .children(save.map(|(file, text)| {
                Button::new("text-sheet-save")
                    .small()
                    .icon(Icon::new(IconName::FileText))
                    .label("Save as…")
                    .on_click(cx.listener(move |_, _, window, cx| save_as(file.clone(), text.clone(), window, cx)))
            }))
            .children(copy.map(|text| {
                Button::new("text-sheet-copy")
                    .small()
                    .icon(Icon::new(if self.copied { IconName::Check } else { IconName::Copy }))
                    .label(if self.copied { "Copied" } else { "Copy" })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
                        this.copied = true;
                        cx.notify();
                        cx.spawn(async move |this, cx| {
                            cx.background_executor().timer(COPIED).await;
                            this.update(cx, |this, cx| {
                                this.copied = false;
                                cx.notify();
                            })
                            .ok();
                        })
                        .detach();
                    }))
            }));
        let note = if self.sharing.is_some() { NOTE_HEIGHT } else { 0. };
        let body = tab_leaves(div())
            .relative()
            .h(room(TEXT_HEIGHT, note, window))
            .rounded(t.card_radius)
            .border_1()
            .border_color(t.hairline)
            .bg(t.card)
            .p(rem_px(10.))
            .when_some(self.page.as_ref(), |d, r| match r {
                Ok(_) => d
                    .font_family(t.mono.clone())
                    .child(
                        Textarea::new(&self.state)
                            .appearance(false)
                            .small()
                            .p_0()
                            .h_full()
                            .text_size(rem_px(12.)),
                    )
                    .child(field_ring(&self.state, rem_px(8.))),
                Err(e) => d.text_size(t.caption).text_color(t.ink(t.red)).child(e.clone()),
            })
            .when(self.page.is_none(), |d| {
                d.text_size(t.caption)
                    .text_color(t.text_secondary)
                    .child(self.head.waiting)
            });
        div()
            .flex()
            .flex_col()
            .gap(rem_px(10.))
            .pb(px(4.))
            .child(header)
            .children(self.sharing.as_ref().map(|s| footnote(s.note, cx)))
            .child(body)
    }
}

#[cfg(test)]
mod tests {
    use gpui::{Task, TestAppContext};
    use gpui_component::WindowExt as _;

    use super::*;
    use crate::ui::shell::{settle, test_window};
    use crate::ui::widgets::press;

    #[gpui::test]
    fn tab_goes_round_the_dialog_and_is_never_held_by_the_text(cx: &mut TestAppContext) {
        let (_, cx) = test_window(cx);
        cx.update(|window, _| window.activate_window());
        let head = Head {
            title: "Log",
            subtitle: "a unit".into(),
            waiting: "Reading…",
        };
        cx.update(|window, cx| open(head, Task::ready(Ok("one\ntwo".into())), window, cx));
        settle(cx);
        assert!(cx.update(|window, cx| window.has_active_dialog(cx)));
        let mut before = cx.update(|window, cx| window.focused(cx));
        for i in 0..8 {
            press("tab", cx);
            let now = cx.update(|window, cx| window.focused(cx));
            assert!(now != before, "press {i} of Tab moved nothing");
            before = now;
        }
    }
}
