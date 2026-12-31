use std::sync::Arc;

use gpui::{
    AppContext, Context, Image, ImageFormat, IntoElement, ObjectFit, ParentElement, Render, RenderImage, Styled,
    StyledImage, Window, div, img,
};

use crate::ui::widgets::state::spinner;
use crate::ui::widgets::text::footnote_said;

/// A picture that is unpacked off the screen's thread, and whose memory is given back with it.
pub struct Picture {
    /// Whether it is cut to fill its place, or seen as a whole.
    fills: bool,
    drawn: Option<Result<Arc<RenderImage>, ()>>,
}

impl Picture {
    pub fn new(mime: &'static str, bytes: Arc<[u8]>, fills: bool, cx: &mut Context<Self>) -> Self {
        let svg = cx.svg_renderer();
        let drawn = cx.background_spawn(async move {
            let format = ImageFormat::from_mime_type(mime).ok_or(())?;
            Image::from_bytes(format, bytes.to_vec())
                .to_image_data(svg)
                .map_err(drop)
        });
        cx.spawn(async move |this, cx| {
            let drawn = drawn.await;
            this.update(cx, |this, cx| {
                this.drawn = Some(drawn);
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.on_release(|this, cx| {
            if let Some(Ok(drawn)) = this.drawn.take() {
                cx.drop_image(drawn, None);
            }
        })
        .detach();
        Self { fills, drawn: None }
    }
}

impl Render for Picture {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let all = div().size_full().flex().items_center().justify_center();
        match &self.drawn {
            None => all.child(spinner(cx)),
            Some(Ok(drawn)) => all.child(img(drawn.clone()).size_full().object_fit(if self.fills {
                ObjectFit::Cover
            } else {
                ObjectFit::Contain
            })),
            Some(Err(())) => all.child(footnote_said("It can't be shown.", cx)),
        }
    }
}
