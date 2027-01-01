use std::cell::RefCell;
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::path::PathBuf;
use std::sync::Arc;

use appmarks::{CARD_RADIUS_OVER_H, CARD_W_OVER_H, Look, card_svg_of};
use gpui::{
    AnyElement, App, Asset, DevicePixels, Div, InteractiveElement, IntoElement, ParentElement, Pixels, RenderImage,
    RenderOnce, Styled, SvgRenderer, SvgSize, Window, div, img, px, size, swap_rgba_pa_to_bgra,
};
use gpui_component::Icon;
use gpui_kit_assets::IconName;
use image::imageops::{FilterType, resize};
use image::{Frame, RgbaImage};

use crate::data::desktop::{IconIndex, Program, Who};
use crate::screens::processes::Icons;
use crate::ui::looks::Looks as _;
use crate::ui::looks::Shown;
use crate::ui::theme::{rem_px, theme};

/// The size a card is drawn for; any other is a scaled one, so that its edge stays in proportion.
const CARD: [f32; 2] = [24., 18.];

/// How high an icon is on its card; one with a ground of its own needs more than a mark to look as large.
const ICON: f32 = 0.78;

/// How high a card is above the details of what it stands for.
pub const TITLE: f32 = 28.;

/// The looks of a list's rows by their keys, each found once and not at every drawing.
pub struct RowLooks<K>(RefCell<(Arc<IconIndex>, HashMap<K, Shown>)>);

impl<K> Default for RowLooks<K> {
    fn default() -> Self {
        Self(RefCell::new((Arc::default(), HashMap::new())))
    }
}

impl<K: Eq + Hash> RowLooks<K> {
    pub fn of(&self, key: K, who: Who, icons: &Arc<IconIndex>) -> Shown {
        let mut known = self.0.borrow_mut();
        if !Arc::ptr_eq(&known.0, icons) {
            *known = (icons.clone(), HashMap::new());
        }
        known.1.entry(key).or_insert_with(|| icons.who(who)).clone()
    }
}

/// What stands beside a program's name, `height` high: its card, else its app's icon or a glyph on a plain card.
pub fn app_icon(program: Program, icons: &IconIndex, height: f32) -> AnyElement {
    let glyph = if program.kernel {
        IconName::Cpu
    } else {
        IconName::AppWindow
    };
    card(icons.program(program), glyph, height)
}

/// As [`app_icon`] for a unit such as `cups.service`, with the glyph of its kind.
pub fn service_icon(unit: &str, glyph: IconName, icons: &IconIndex, height: f32) -> AnyElement {
    card(icons.service(unit), glyph, height)
}

/// As [`app_icon`] where the name may be of either; `None` where nobody knows whose it is.
pub fn who_icon(who: Option<Who>, icons: &IconIndex, height: f32) -> AnyElement {
    match who {
        Some(Who::Program(program)) => app_icon(program, icons, height),
        Some(Who::Unit(unit)) => service_icon(unit, IconName::Layers, icons, height),
        None => no_app_icon(IconName::CircleSlash, height),
    }
}

/// Above the details of a program or service, instead of `kind`, the icon of what sort of thing it is.
pub fn title_icon(who: Option<Who>, kind: IconName, cx: &App) -> AnyElement {
    match who {
        Some(who) => card(Icons::index(cx).who(who), kind, TITLE),
        None => {
            let kind = Icon::new(kind).size_6().flex_shrink_0();
            kind.text_color(theme(cx).text_secondary).into_any_element()
        }
    }
}

/// Beside an icon that tells a state, where a card with only a glyph on it would say nothing.
pub fn known_icon(who: Who, icons: &IconIndex, height: f32) -> Option<AnyElement> {
    let look = icons.who(who);
    (look != Shown::Nothing).then(|| card(look, IconName::AppWindow, height))
}

/// Where there is no program or it isn't known.
pub fn no_app_icon(glyph: IconName, height: f32) -> AnyElement {
    card(Shown::Nothing, glyph, height)
}

/// As [`app_icon`] for a look already found.
pub fn card(shown: Shown, glyph: IconName, height: f32) -> AnyElement {
    AppIcon { shown, glyph, height }.into_any_element()
}

/// An icon of sysman's own, in its full colours.
#[derive(Clone, Copy, PartialEq, Eq, Hash, IntoElement)]
pub enum Own {
    Sysman(u8),
    Ask(u8),
}

impl RenderOnce for Own {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let (Self::Sysman(height) | Self::Ask(height)) = self;
        let scale = window.scale_factor();
        let side = (f32::from(rem_px(height.into()).to_pixels(window.rem_size())) * scale).round();
        let drawn = window.use_asset::<Drawn>(&Drawing(What::Own(self), [side as u32; 2]), cx);
        div()
            .flex_shrink_0()
            .size(px(side / scale))
            .children(drawn.flatten().map(|drawn| img(drawn).size_full()))
    }
}

/// How wide a card of this height is drawn, which is in whole pixels of the screen.
pub fn card_width(height: f32, window: &Window) -> Pixels {
    let (_, width) = in_pixels(height, window);
    px(width / window.scale_factor())
}

fn in_pixels(height: f32, window: &Window) -> (f32, f32) {
    let height = (f32::from(rem_px(height).to_pixels(window.rem_size())) * window.scale_factor()).round();
    (height, (height * CARD_W_OVER_H).round())
}

/// As wide as a card, before a name in a list of names with cards that is of no program.
pub fn room(height: f32) -> Div {
    div().flex_shrink_0().w(rem_px(height * CARD_W_OVER_H))
}

#[derive(IntoElement)]
struct AppIcon {
    shown: Shown,
    glyph: IconName,
    height: f32,
}

impl RenderOnce for AppIcon {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let scale = window.scale_factor();
        // whole pixels of the screen, or the drawing is smeared over the ones beside it
        let (height, width) = in_pixels(self.height, window);
        let inner = (height * ICON).round();
        let place = |w: f32, h: f32| div().flex_shrink_0().w(px(w / scale)).h(px(h / scale));
        let card = || place(width, height).debug_selector(|| "app-icon".into());
        let mut draw = |what, w, h| window.use_asset::<Drawn>(&Drawing(what, [w as u32, h as u32]), cx);
        let inside = match self.shown {
            Shown::Card(look) => {
                let drawn = draw(What::Card(look), width, height).flatten();
                return card().children(drawn.map(|drawn| img(drawn).size_full()));
            }
            Shown::Icon(path) => match draw(What::Icon(path), inner, inner) {
                Some(None) => None,
                drawn => Some(place(inner, inner).children(drawn.flatten().map(|drawn| img(drawn).size_full()))),
            },
            Shown::Nothing => None,
        };
        let t = theme(cx);
        let glyph = || {
            Icon::new(self.glyph)
                .size(px(inner / scale))
                .text_color(t.faint)
                .into_any_element()
        };
        card()
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(height * CARD_RADIUS_OVER_H / scale))
            .bg(t.control)
            .border_1()
            .border_color(t.control_border)
            .child(inside.map_or_else(glyph, IntoElement::into_any_element))
    }
}

#[derive(Clone, PartialEq)]
enum What {
    Card(Look),
    Icon(PathBuf),
    Own(Own),
}

/// One look at one size in the screen's pixels, across and down.
#[derive(Clone, PartialEq)]
struct Drawing(What, [u32; 2]);

impl Hash for Drawing {
    fn hash<H: Hasher>(&self, state: &mut H) {
        match &self.0 {
            What::Card(look) => (look.mark, look.colour, look.full_colour).hash(state),
            What::Icon(path) => path.hash(state),
            What::Own(own) => own.hash(state),
        }
        self.1.hash(state);
    }
}

/// Draws each once, away from the UI thread, and keeps it.
enum Drawn {}

impl Asset for Drawn {
    type Source = Drawing;
    type Output = Option<Arc<RenderImage>>;

    fn load(Drawing(what, size): Drawing, cx: &mut App) -> impl Future<Output = Self::Output> + Send + 'static {
        let svg = cx.svg_renderer();
        async move {
            match what {
                What::Card(look) => vector(&svg, card_svg_of(look, CARD[0], CARD[1])?.as_bytes(), size),
                What::Own(Own::Sysman(_)) => vector(&svg, include_bytes!("../../../../../assets/logo.svg"), size),
                What::Own(Own::Ask(_)) => vector(&svg, include_bytes!("../../../../../assets/logo-ask.svg"), size),
                What::Icon(path) => {
                    let bytes = std::fs::read(path).ok()?;
                    match image::load_from_memory(&bytes) {
                        Ok(picture) => Some(raster(picture.to_rgba8(), size)),
                        Err(_) => vector(&svg, &bytes, size),
                    }
                }
            }
        }
    }
}

fn vector(svg: &SvgRenderer, bytes: &[u8], [w, h]: [u32; 2]) -> Option<Arc<RenderImage>> {
    let exact = SvgSize::ExactSize(size(DevicePixels(w as i32), DevicePixels(h as i32)));
    svg.render_parsed(&svg.parse_svg(bytes).ok()?, exact).ok()
}

fn raster(mut picture: RgbaImage, [w, h]: [u32; 2]) -> Arc<RenderImage> {
    // the colour of what is transparent must not bleed into the edge
    for p in picture.pixels_mut() {
        let a = u16::from(p[3]);
        for c in &mut p.0[..3] {
            *c = (u16::from(*c) * a / 255) as u8;
        }
    }
    let fit = (w as f32 / picture.width() as f32).min(h as f32 / picture.height() as f32);
    let side = |v: u32| ((v as f32 * fit).round() as u32).max(1);
    let mut small = resize(
        &picture,
        side(picture.width()),
        side(picture.height()),
        FilterType::Lanczos3,
    );
    small.pixels_mut().for_each(|p| swap_rgba_pa_to_bgra(&mut p.0));
    Arc::new(RenderImage::new(vec![Frame::new(small)]))
}

#[cfg(test)]
mod tests {
    use gpui::{Context, Render, TestAppContext, VisualTestContext};

    use super::*;
    use crate::ui::theme::{Appearance, TextSize, install};

    struct Rows(IconIndex);

    impl Render for Rows {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let row = |name| app_icon(Program::new(name, name), &self.0, 18.);
            div().children(["git", "git", "docker", "own-tool"].map(row))
        }
    }

    fn drawn(mark: &str, size: [u32; 2], cx: &mut VisualTestContext) -> Option<Arc<RenderImage>> {
        let what = What::Card(appmarks::look(mark).unwrap());
        let drawing = Drawing(what, size);
        cx.update(|_, cx| {
            let known = cx.has_asset::<Drawn>(&drawing);
            known.then(|| cx.fetch_asset::<Drawn>(&drawing).flatten()).flatten()
        })
    }

    #[gpui::test]
    fn a_look_is_drawn_once_for_its_size_on_the_screen_and_kept(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_component::init(cx);
            install(Appearance::Dark, TextSize::default(), cx);
        });
        let (rows, cx) = cx.add_window_view(|_, _| Rows(IconIndex::default()));
        cx.run_until_parked();
        let first = drawn("git", [48, 36], cx).expect("the test window has two pixels for each");
        assert_eq!(
            first.size(0),
            size(DevicePixels(48), DevicePixels(36)),
            "not one it is scaled from"
        );
        assert!(drawn("docker", [48, 36], cx).is_some());
        for _ in 0..3 {
            rows.update(cx, |_, cx| cx.notify());
            cx.run_until_parked();
        }
        let again = drawn("git", [48, 36], cx).unwrap();
        assert!(
            Arc::ptr_eq(&first, &again),
            "drawing it for each frame would make scrolling stutter"
        );

        for (scale, size) in [(1., [24, 18]), (1.25, [31, 23]), (1.5, [36, 27])] {
            cx.simulate_scale_factor_change(scale);
            cx.run_until_parked();
            assert!(drawn("git", size, cx).is_some(), "whole pixels at {scale}");
        }
    }

    #[test]
    fn a_rows_look_is_found_once_until_the_icons_are_read() {
        // a list draws all its rows again at every step of scrolling
        let (looks, icons) = (RowLooks::default(), Arc::default());
        let of = |name, icons| looks.of(7, Who::Program(Program::new(name, "")), icons);
        let git = of("git", &icons);
        assert_eq!(of("docker", &icons), git, "not looked for again");
        assert_ne!(of("docker", &Arc::default()), git, "what the icons add must show");
    }

    #[test]
    fn a_transparent_picture_keeps_its_colour_to_the_edge_when_made_smaller() {
        let mut picture = RgbaImage::from_pixel(64, 32, image::Rgba([0, 0, 0, 0]));
        for (x, _, p) in picture.enumerate_pixels_mut() {
            if x < 30 {
                *p = image::Rgba([200, 100, 40, 255]);
            }
        }
        let small = raster(picture, [12, 12]);
        assert_eq!(
            small.size(0),
            size(DevicePixels(12), DevicePixels(6)),
            "it is not stretched"
        );
        let seen = small
            .as_bytes(0)
            .unwrap()
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|p| p[3] > 60);
        for p in seen {
            assert!(p[2] > 190 && p[1] > 92, "darker at its edge: {p:?}");
        }
    }
}
