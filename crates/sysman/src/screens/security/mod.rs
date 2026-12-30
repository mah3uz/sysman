use gpui::{Context, IntoElement, ParentElement, Render, Styled, Window, div};
use gpui_kit_assets::IconName;

use crate::screens::logs::toolbar::bar;
use crate::ui::shell::Tab;
use crate::ui::views;

pub struct Security;

impl Render for Security {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(bar(cx).children(views::switch(Tab::Logs, cx)))
            .child(views::unbuilt(IconName::ShieldCheck, "Security", cx))
    }
}
