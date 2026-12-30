use gpui::{Context, IntoElement, ParentElement, Render, Styled, Window, div};
use gpui_kit_assets::IconName;

use crate::ui::shell::Tab;
use crate::ui::theme::theme;
use crate::ui::views;

pub struct Connections;

impl Render for Connections {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx);
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(
                div()
                    .flex()
                    .px(t.page_padding)
                    .pt(t.page_padding)
                    .children(views::switch(Tab::Network, cx)),
            )
            .child(views::unbuilt(IconName::Waypoints, "Connections", cx))
    }
}
