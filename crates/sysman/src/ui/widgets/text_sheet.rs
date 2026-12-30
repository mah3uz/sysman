use std::time::Duration;

use gpui::{
    App, AppContext, ClipboardItem, Context, Entity, IntoElement, ParentElement, Render, SharedString, Styled, Task,
    Window, div, prelude::FluentBuilder, px,
};
use gpui_component::button::Button;
use gpui_component::input::{Textarea, TextareaState};
use gpui_component::{Icon, Sizable, WindowExt};
use gpui_kit_assets::IconName;

use crate::ui::theme::{rem_px, theme};

const COPIED: Duration = Duration::from_millis(1500);
const WIDTH: f32 = 760.;
const TEXT_HEIGHT: f32 = 440.;

pub struct Head {
    pub title: &'static str,
    pub subtitle: SharedString,
    pub waiting: &'static str,
}

/// A long text another program wrote, in a dialog: selectable and copyable, never editable.
struct TextSheet {
    head: Head,
    state: Entity<TextareaState>,
    text: Option<Result<String, String>>,
    /// The text changed and the field has yet to be given it, which needs the window a frame has.
    fresh: bool,
    copied: bool,
}

pub fn open(head: Head, text: Task<Result<String, String>>, window: &mut Window, cx: &mut App) {
    let title = head.title;
    let sheet = cx.new(|cx| {
        let state = cx.new(|cx| {
            let mut s = TextareaState::new(window, cx);
            s.set_readonly(true, cx);
            s
        });
        cx.spawn(async move |this, cx| {
            let text = text.await;
            this.update(cx, |this: &mut TextSheet, cx| {
                this.text = Some(text);
                this.fresh = true;
                cx.notify();
            })
            .ok();
        })
        .detach();
        TextSheet {
            head,
            state,
            text: None,
            fresh: false,
            copied: false,
        }
    });
    window.open_dialog(cx, move |dialog, window, cx| {
        let t = theme(cx);
        let rem = window.rem_size();
        dialog
            .title(title)
            .w(rem_px(WIDTH).to_pixels(rem))
            .margin_top(rem_px(40.).to_pixels(rem))
            .bg(t.window)
            .border_color(t.control_border)
            .rounded(rem_px(12.))
            .child(sheet.clone())
    });
}

impl Render for TextSheet {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if std::mem::take(&mut self.fresh)
            && let Some(Ok(text)) = &self.text
        {
            let text = text.clone();
            self.state.update(cx, |s, cx| s.set_value(text, window, cx));
        }
        let t = theme(cx);
        let copy = self.text.as_ref().and_then(|r| r.as_ref().ok()).cloned();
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
        let body = div()
            .h(rem_px(TEXT_HEIGHT))
            .rounded(t.card_radius)
            .border_1()
            .border_color(t.hairline)
            .bg(t.card)
            .p(rem_px(10.))
            .when_some(self.text.as_ref(), |d, r| match r {
                Ok(_) => d.font_family(t.mono.clone()).child(
                    Textarea::new(&self.state)
                        .appearance(false)
                        .small()
                        .p_0()
                        .h_full()
                        .text_size(rem_px(12.)),
                ),
                Err(e) => d.text_size(t.caption).text_color(t.red).child(e.clone()),
            })
            .when(self.text.is_none(), |d| {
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
            .child(body)
    }
}
