use gpui::{Context, IntoElement, ParentElement, Render, Styled, Window, div};
use gpui_kit_assets::IconName;

use crate::ui::views;

pub struct Services;

impl Render for Services {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(views::unbuilt(IconName::Layers, "Services", cx))
    }
}
