use gpui::{Entity, ParentElement, Pixels, Render, Styled, Window, px};
use gpui_component::dialog::Dialog;

use crate::ui::theme::{rem_px, theme};
use crate::ui::widgets::text::said;

/// What the dialog's title and margins take beside its text.
const AROUND: f32 = 150.;

/// The height of a view in a [`titled`] dialog, `wanted` where the window has it; `more` is what else is in it.
pub fn room(wanted: f32, more: f32, window: &Window) -> Pixels {
    let rem = window.rem_size();
    let left = window.viewport_size().height - rem_px(AROUND + more).to_pixels(rem);
    left.min(rem_px(wanted).to_pixels(rem))
}

/// A dialog with a title and a button to close it.
pub fn titled(
    dialog: Dialog,
    title: &'static str,
    view: Entity<impl Render>,
    width: f32,
    window: &Window,
    cx: &gpui::App,
) -> Dialog {
    let (t, rem) = (theme(cx), window.rem_size());
    dialog
        .title(said(title))
        .w(rem_px(width).to_pixels(rem))
        .margin_top(rem_px(40.).to_pixels(rem))
        .bg(t.window)
        .border_color(t.control_border)
        .rounded(rem_px(12.))
        .child(view)
}

/// A dialog that is one view from edge to edge, as high as the view is; the view keeps itself within the window.
pub fn growing(dialog: Dialog, view: Entity<impl Render>, width: f32, window: &Window, cx: &gpui::App) -> Dialog {
    let (t, rem) = (theme(cx), window.rem_size());
    dialog
        .w(rem_px(width).to_pixels(rem))
        .margin_top(rem_px(40.).to_pixels(rem))
        .close_button(false)
        // the library takes Enter for a yes, wherever the focus is
        .on_ok(|_, _, _| false)
        .p_0()
        .gap_0()
        .bg(t.window)
        .border_color(t.control_border)
        .rounded(rem_px(12.))
        .content(move |content, _, _| content.child(view.clone()))
}

/// A dialog that is one view from edge to edge, in the middle of the window and never larger than it.
pub fn sheet(
    dialog: Dialog,
    view: Entity<impl Render>,
    (width, height): (f32, f32),
    window: &Window,
    cx: &gpui::App,
) -> Dialog {
    let t = theme(cx);
    let (rem, room) = (window.rem_size(), window.viewport_size().height);
    let height = rem_px(height).to_pixels(rem).min(room - px(32.));
    let width = rem_px(width).to_pixels(rem).min(window.viewport_size().width - px(32.));
    dialog
        .w(width)
        .h(height)
        .margin_top(((room - height) / 2.).max(px(16.)))
        .close_button(false)
        // Enter in a field is that field's; it must not also close the dialog
        .on_ok(|_, _, _| false)
        .p_0()
        .gap_0()
        .bg(t.window)
        .border_color(t.control_border)
        .rounded(rem_px(12.))
        .content(move |content, _, _| content.min_h_0().child(view.clone()))
}
