use std::rc::Rc;

use gpui::{App, SharedString, Window};
use gpui_component::WindowExt;
use gpui_component::button::ButtonVariant;

use crate::ui::widgets::text::said;

pub struct Confirm {
    pub title: SharedString,
    pub explain: SharedString,
    pub action: &'static str,
    pub danger: bool,
}

impl Confirm {
    pub fn ask(self, on_ok: impl Fn(&mut Window, &mut App) + 'static, window: &mut Window, cx: &mut App) {
        let on_ok = Rc::new(on_ok);
        window.open_alert_dialog(cx, move |alert, _, _| {
            let on_ok = on_ok.clone();
            alert
                .title(said(self.title.clone()))
                .description(said(self.explain.clone()))
                .ok_text(self.action)
                .ok_variant(if self.danger {
                    ButtonVariant::Danger
                } else {
                    ButtonVariant::Primary
                })
                .show_cancel(true)
                .on_ok(move |_, window, cx| {
                    on_ok(window, cx);
                    true
                })
        });
    }
}
