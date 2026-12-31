use gpui::{
    App, Bounds, Hsla, IntoElement, Pixels, SharedString, Styled, TransformationMatrix, Window, canvas, point, px, size,
};

use crate::ui::theme::{Theme, rem_px, theme};

const BACK: &str = r#"<path d="M0 3.4A3.4 3.4 0 0 1 3.4 0H10.6C12.2 0 13 .4 14 1.3L14.7 1.9C15.5 2.6 16.2 2.8 17.4 2.8H28.6A3.4 3.4 0 0 1 32 6.2V14H0Z"/>"#;
const FRONT: &str = r#"<rect y="6.2" width="32" height="19.8" rx="3.2"/>"#;
const LIGHT: &str = r#"<linearGradient id="a" x2="0" y2="1"><stop stop-opacity="0"/><stop offset="1" stop-opacity=".22"/></linearGradient>
<rect y="6.2" width="32" height="19.8" rx="3.2" fill="url(#a)"/>
<path d="M0 9.4A3.2 3.2 0 0 1 3.2 6.2H28.8A3.2 3.2 0 0 1 32 9.4V10.1A3.2 3.2 0 0 0 28.8 6.9H3.2A3.2 3.2 0 0 0 0 10.1Z" fill-opacity=".45"/>"#;
const SHADE: &str = r#"<linearGradient id="a" x2="0" y2="1"><stop stop-opacity="0"/><stop offset="1" stop-opacity=".22"/></linearGradient>
<linearGradient id="b" x2="0" y2="1"><stop stop-opacity=".12"/><stop offset=".3" stop-opacity=".05"/><stop offset="1" stop-opacity=".14"/></linearGradient>
<path d="M0 3.4H32V9.4A3.2 3.2 0 0 0 28.8 6.2H3.2A3.2 3.2 0 0 0 0 9.4Z" fill="url(#a)"/>
<path d="M0 22.7H32V22.8A3.2 3.2 0 0 1 28.8 26H3.2A3.2 3.2 0 0 1 0 22.8Z" fill="url(#b)"/>"#;
/// How high a folder is for its width.
const SHAPE: f32 = 26. / 32.;
/// How much of its square a folder is wide, so that it looks as large as the glyphs of files beside it.
const WIDE: f32 = 0.94;

/// A folder in a list or in details, in the colour of what is in it, or grey.
pub fn folder(colour: Option<Hsla>, side: f32) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, cx| paint(bounds, colour, 1., window, cx),
    )
    .size(rem_px(side))
    .flex_shrink_0()
}

/// As [`folder`] in the middle of the square `within`, for what is drawn by hand.
pub fn paint(within: Bounds<Pixels>, colour: Option<Hsla>, alpha: f32, window: &mut Window, cx: &App) {
    let scale = window.scale_factor();
    let [w, h] = pixels(f32::from(within.size.width) * scale);
    let whole = |middle: Pixels, side: u32| px((f32::from(middle) * scale - side as f32 / 2.).round() / scale);
    let middle = within.center();
    let at = Bounds::new(
        point(whole(middle.x, w), whole(middle.y, h)),
        size(px(w as f32 / scale), px(h as f32 / scale)),
    );
    let [back, front] = colours(colour, theme(cx));
    for (name, part, ink) in [
        ("folder-back", BACK, back),
        ("folder-front", FRONT, front),
        ("folder-light", LIGHT, gpui::white()),
        ("folder-shade", SHADE, gpui::black()),
    ] {
        let svg = format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="{w}" height="{h}" viewBox="0 0 32 26" preserveAspectRatio="none">{part}</svg>"#
        );
        let (name, turned) = (SharedString::from(name), TransformationMatrix::unit());
        window
            .paint_svg(at, name, Some(svg.as_bytes()), turned, ink.opacity(alpha), cx)
            .ok();
    }
}

/// Across and down on the screen: only eight sizes from one to its double, as each that was shown is kept.
fn pixels(side: f32) -> [u32; 2] {
    let wide = (side * WIDE).round().max(1.) as u32;
    let step = 1 << wide.ilog2().saturating_sub(3);
    let wide = (wide + step / 2) / step * step;
    [wide, (wide as f32 * SHAPE).round().max(1.) as u32]
}

fn colours(of: Option<Hsla>, t: &Theme) -> [Hsla; 2] {
    let quiet = if t.mode.is_dark() {
        t.text_secondary
    } else {
        t.faint.opacity(0.75)
    };
    let c = of.unwrap_or_else(|| t.window.blend(quiet));
    let back = Hsla {
        l: c.l * 0.76,
        s: c.s * 0.72,
        ..c
    };
    let front = Hsla {
        l: c.l + (1. - c.l) * 0.08,
        ..c
    };
    [back, front]
}

#[cfg(test)]
mod tests {
    use gpui::rgb;

    use super::*;
    use crate::ui::theme::TextSize;

    #[test]
    fn a_window_made_larger_bit_by_bit_leaves_few_sizes_behind() {
        let mut kept: Vec<u32> = (90..1760).map(|side| pixels(side as f32 / 10.)[0]).collect();
        kept.dedup();
        assert!(kept.len() < 40, "{} drawings of each part", kept.len());
        assert!(kept.is_sorted());
    }

    #[test]
    fn a_folder_is_never_larger_than_its_place() {
        for side in 9..400 {
            let [w, h] = pixels(side as f32);
            assert!(w <= side && h < w, "{w} by {h} in {side}");
            assert!(w as f32 >= side as f32 * 0.8, "{w} looks lost in {side}");
        }
    }

    #[test]
    fn both_parts_keep_the_hue_the_legend_explains() {
        let blue: Hsla = rgb(0x4F8DF7).into();
        for t in [Theme::dark(), Theme::light_at(TextSize::default())] {
            let [back, front] = colours(Some(blue), &t);
            assert!(back.h == blue.h && front.h == blue.h);
            assert!(back.l < front.l, "or the two parts are one patch");
            let [back, front] = colours(None, &t);
            assert!(back.a == 1. && front.a == 1., "the back must not shine through");
            assert!(front.s < 0.1, "grey, as it is of no kind");
        }
    }
}
