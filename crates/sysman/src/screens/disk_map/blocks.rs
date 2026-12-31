use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

use gpui::{
    App, BorderStyle, Bounds, ContentMask, Context, DispatchPhase, FocusHandle, Font, Hitbox, HitboxBehavior, Hsla,
    IntoElement, MouseButton, MouseDownEvent, MouseMoveEvent, ParentElement, Pixels, SharedString, Styled, TextAlign,
    WeakEntity, Window, canvas, div, fill, outline, point, px, rgb, size,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::menu::{DropdownMenu, PopupMenuItem};
use gpui_component::{Icon, Sizable};
use gpui_kit_assets::IconName;

use super::kinds::kind_colour;
use super::{DiskMap, compact, now_s, tree_key};
use crate::charts::format::bytes;
use crate::charts::trend::shape;
use crate::data::diskmap::{DIR, Kind, Tree};
use crate::ui::theme::{rem_px, theme};
use crate::ui::widgets::button::labelled;
use crate::ui::widgets::legend::{item, square};

pub(super) const STRIP: f32 = 19.;
pub(super) const PAD: f32 = 2.;
pub(super) const OPEN_MIN_W: f32 = 40.;
pub(super) const OPEN_MIN_H: f32 = 28.;
pub(super) const MAX_DEPTH: u8 = 6;
/// Children smaller than this many square pixels join the folder's "N more" tile.
pub(super) const MIN_TILE_AREA: f64 = 120.;
pub(super) const MAX_TILES_PER_FOLDER: usize = 400;
pub(super) const LABEL_MIN_W: f32 = 56.;
pub(super) const LABEL_MIN_H: f32 = 20.;
/// Treemap labels never shrink below these; a tile too small for them goes unlabelled.
pub(super) const TILE_NAME: f32 = 12.;
pub(super) const TILE_SIZE: f32 = 11.;
pub(super) const TILE_LINE: f32 = 15.;

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub(super) struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    fn area(&self) -> f64 {
        f64::from(self.w.max(0.)) * f64::from(self.h.max(0.))
    }

    fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.x && x < self.x + self.w && y >= self.y && y < self.y + self.h
    }
}

/// The aspect ratio of the worst tile in a row of `sum` total area laid along a side of length `side`.
pub(super) fn worst(row: &[f64], sum: f64, side: f64) -> f64 {
    let (lo, hi) = row
        .iter()
        .fold((f64::INFINITY, 0f64), |(lo, hi), a| (lo.min(*a), hi.max(*a)));
    let (s2, w2) = (sum * sum, side * side);
    (w2 * hi / s2).max(s2 / (w2 * lo))
}

/// Squarified treemap (Bruls, Huizing, van Wijk): `values` largest first, one rect each, filling `r`.
pub(super) fn squarify(values: &[f64], r: Rect) -> Vec<Rect> {
    let total: f64 = values.iter().sum();
    let mut out = vec![
        Rect {
            x: r.x,
            y: r.y,
            w: 0.,
            h: 0.
        };
        values.len()
    ];
    if total <= 0. || r.area() <= 0. {
        return out;
    }
    let scale = r.area() / total;
    let areas: Vec<f64> = values.iter().map(|v| v.max(0.) * scale).collect();
    let (mut x, mut y, mut w, mut h) = (f64::from(r.x), f64::from(r.y), f64::from(r.w), f64::from(r.h));
    let mut i = 0;
    while i < areas.len() {
        let side = w.min(h);
        let mut j = i + 1;
        let mut sum = areas[i];
        let mut best = worst(&areas[i..j], sum, side);
        while j < areas.len() {
            let next = worst(&areas[i..=j], sum + areas[j], side);
            if next > best {
                break;
            }
            best = next;
            sum += areas[j];
            j += 1;
        }
        let last = j == areas.len();
        if w >= h {
            // The row stands as a column at the left of what is left.
            let cw = if last { w } else { (sum / h).min(w) };
            let mut cy = y;
            for k in i..j {
                let ch = if sum > 0. { h * areas[k] / sum } else { 0. };
                out[k] = Rect {
                    x: x as f32,
                    y: cy as f32,
                    w: cw as f32,
                    h: ch as f32,
                };
                cy += ch;
            }
            x += cw;
            w -= cw;
        } else {
            let rh = if last { h } else { (sum / w).min(h) };
            let mut cx = x;
            for k in i..j {
                let cw = if sum > 0. { w * areas[k] / sum } else { 0. };
                out[k] = Rect {
                    x: cx as f32,
                    y: y as f32,
                    w: cw as f32,
                    h: rh as f32,
                };
                cx += cw;
            }
            y += rh;
            h -= rh;
        }
        i = j;
    }
    out
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Shape {
    Leaf,
    /// Subdivided into its children, with a title strip when there is room.
    Folder {
        strip: bool,
    },
    /// Children of `node` too small to draw one by one.
    More {
        count: u32,
        bytes: u64,
    },
}

#[derive(Debug, Clone, Copy)]
pub(super) struct Tile {
    rect: Rect,
    pub(super) node: u32,
    shape: Shape,
}

/// Every tile of the map with `zoom` filling `area`, parents before their children; `k` scales the title strip with the text.
pub(super) fn scene(tree: &Tree, zoom: u32, area: Rect, k: f32) -> Vec<Tile> {
    let mut out = Vec::new();
    lay_out(tree, zoom, area, k, 0, &mut out);
    out
}

pub(super) fn lay_out(tree: &Tree, parent: u32, r: Rect, k: f32, depth: u8, out: &mut Vec<Tile>) {
    let kids: Vec<u32> = tree
        .node(parent)
        .children
        .iter()
        .copied()
        .filter(|c| tree.node(*c).bytes > 0)
        .collect();
    let total: u64 = kids.iter().map(|c| tree.node(*c).bytes).sum();
    if total == 0 || r.w < 1. || r.h < 1. {
        return;
    }
    let per_byte = r.area() / total as f64;
    let mut shown = kids
        .iter()
        .take_while(|c| tree.node(**c).bytes as f64 * per_byte >= MIN_TILE_AREA)
        .count()
        .min(MAX_TILES_PER_FOLDER);
    if kids.len() - shown == 1 {
        shown += 1;
    }
    let rest = &kids[shown..];
    let rest_bytes: u64 = rest.iter().map(|c| tree.node(*c).bytes).sum();
    let mut values: Vec<f64> = kids[..shown].iter().map(|c| tree.node(*c).bytes as f64).collect();
    if !rest.is_empty() {
        values.push(rest_bytes as f64);
    }
    for (i, rect) in squarify(&values, r).into_iter().enumerate() {
        let Some(&node) = kids.get(i).filter(|_| i < shown) else {
            out.push(Tile {
                rect,
                node: parent,
                shape: Shape::More {
                    count: rest.len() as u32,
                    bytes: rest_bytes,
                },
            });
            continue;
        };
        let open = tree.openable(node) && rect.w >= OPEN_MIN_W && rect.h >= OPEN_MIN_H && depth + 1 < MAX_DEPTH;
        if !open {
            out.push(Tile {
                rect,
                node,
                shape: Shape::Leaf,
            });
            continue;
        }
        let strip = rect.h >= (STRIP + 12.) * k;
        out.push(Tile {
            rect,
            node,
            shape: Shape::Folder { strip },
        });
        let top = if strip { STRIP * k } else { PAD };
        let inner = Rect {
            x: rect.x + PAD,
            y: rect.y + top,
            w: rect.w - PAD * 2.,
            h: rect.h - top - PAD,
        };
        lay_out(tree, node, inner, k, depth + 1, out);
    }
}

/// The innermost tile under a point.
pub(super) fn hit(tiles: &[Tile], x: f32, y: f32) -> Option<usize> {
    tiles.iter().rposition(|t| t.rect.contains(x, y))
}

pub(super) const AGE_BANDS: [(&str, i64, u32); 5] = [
    ("Under 1 month", 30, 0x4F8DF7),
    ("1 to 6 months", 182, 0x22B5A5),
    ("6 to 12 months", 365, 0xD4A517),
    ("1 to 2 years", 730, 0xF08030),
    ("Over 2 years", i64::MAX, 0xC63B3B),
];

/// 0 (recent) to 4 (old); an unknown date lands in the oldest band so it never passes for fresh.
pub(super) fn age_band(modified: i64, now: i64) -> usize {
    if modified <= 0 {
        return AGE_BANDS.len() - 1;
    }
    let days = (now - modified).max(0) / 86_400;
    AGE_BANDS
        .iter()
        .position(|(_, max, _)| days < *max)
        .unwrap_or(AGE_BANDS.len() - 1)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Colour {
    Kind,
    Age,
}

pub(super) fn fill_of(tree: &Tree, node: u32, colour: Colour, now: i64) -> Hsla {
    let n = tree.node(node);
    match colour {
        Colour::Kind => kind_colour(if n.is(DIR) { Kind::Folder } else { n.kind }),
        Colour::Age => rgb(AGE_BANDS[age_band(n.modified, now)].2).into(),
    }
}

pub(super) fn label_ink(fill: Hsla) -> Hsla {
    let c = fill.to_rgb();
    if 0.2126 * c.r + 0.7152 * c.g + 0.0722 * c.b > 0.62 {
        gpui::black().opacity(0.8)
    } else {
        gpui::white().opacity(0.94)
    }
}

pub(super) struct SceneCache {
    key: (usize, u32, (i32, i32), i32),
    tiles: Rc<Vec<Tile>>,
}

impl Tile {
    pub(super) fn opens(&self) -> bool {
        !matches!(self.shape, Shape::More { .. })
    }
}

impl DiskMap {
    pub(super) fn colour_menu(&self, cx: &Context<Self>) -> impl IntoElement {
        let this = cx.entity().downgrade();
        let current = self.colour;
        let label = match current {
            Colour::Kind => "By kind",
            Colour::Age => "By age",
        };
        let button = Button::new("disk-map-colour")
            .ghost()
            .small()
            .icon(Icon::new(IconName::ChevronsUpDown))
            .tooltip("Colour the blocks by what a file is, or by when it was last modified");
        labelled(button, label, cx).dropdown_menu_with_anchor(gpui::Anchor::TopRight, move |mut menu, _, _| {
            for (choice, label) in [(Colour::Kind, "Kind"), (Colour::Age, "Age")] {
                let this = this.clone();
                menu = menu.item(
                    PopupMenuItem::new(label)
                        .checked(choice == current)
                        .on_click(move |_, _, cx| {
                            this.update(cx, |this, cx| {
                                this.colour = choice;
                                cx.notify();
                            })
                            .ok();
                        }),
                );
            }
            menu
        })
    }

    pub(super) fn blocks(&self, tree: &Arc<Tree>, cx: &Context<Self>) -> impl IntoElement {
        let t = theme(cx);
        let legend: Vec<(SharedString, Hsla)> = match self.colour {
            Colour::Kind => Kind::ALL
                .iter()
                .map(|k| (SharedString::from(k.label()), kind_colour(*k)))
                .collect(),
            Colour::Age => AGE_BANDS
                .iter()
                .map(|(label, _, c)| (SharedString::from(*label), rgb(*c).into()))
                .collect(),
        };
        let surface = Surface {
            tree: tree.clone(),
            zoom: self.zoom,
            colour: self.colour,
            selected: self.selected,
            hover: self.hover.clone(),
            scene: self.scene.clone(),
            entity: cx.entity().downgrade(),
            focus: self.focus.clone(),
            font: gpui::font(t.font.clone()),
            now: now_s(),
        };
        div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .child(self.path_bar(tree, None, None, cx))
            .child(
                div().flex_1().min_h_0().px(rem_px(14.)).pb(rem_px(8.)).child(
                    canvas(
                        move |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
                        move |bounds, hitbox, window, cx| surface.paint(bounds, hitbox, window, cx),
                    )
                    .size_full(),
                ),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .gap_x(rem_px(10.))
                    .gap_y(px(4.))
                    .px(rem_px(14.))
                    .pb(rem_px(8.))
                    .text_size(t.small_caption)
                    .text_color(t.text_secondary)
                    .children(legend.into_iter().map(|(label, c)| item(square(c), label))),
            )
    }
}

/// The treemap's canvas: lays out once per tree, zoom and size, repaints on hover.
pub(super) struct Surface {
    tree: Arc<Tree>,
    zoom: u32,
    colour: Colour,
    selected: Option<u32>,
    hover: Rc<Cell<Option<usize>>>,
    scene: Rc<RefCell<Option<SceneCache>>>,
    entity: WeakEntity<DiskMap>,
    focus: FocusHandle,
    font: Font,
    now: i64,
}

pub(super) fn to_bounds(r: Rect, origin: gpui::Point<Pixels>) -> Bounds<Pixels> {
    Bounds::new(point(origin.x + px(r.x), origin.y + px(r.y)), size(px(r.w), px(r.h)))
}

/// `text` cut with an ellipsis to fit `max` pixels, or `None` when not even one letter fits.
pub(super) fn fitted(
    window: &mut Window,
    font: &Font,
    text: &str,
    font_size: Pixels,
    max: f32,
    color: Hsla,
) -> Option<gpui::ShapedLine> {
    let line = shape(window, font, SharedString::from(text.to_string()), font_size, color);
    if line.width <= px(max) {
        return Some(line);
    }
    let chars: Vec<char> = text.chars().collect();
    let mut keep = ((chars.len() as f32) * max / (line.width / px(1.))) as usize;
    for _ in 0..4 {
        keep = keep.min(chars.len().saturating_sub(1));
        if keep == 0 {
            return None;
        }
        let cut: String = chars[..keep].iter().collect::<String>() + "…";
        let line = shape(window, font, cut.into(), font_size, color);
        if line.width <= px(max) {
            return Some(line);
        }
        keep = keep.saturating_sub((keep / 8).max(1));
    }
    None
}

impl Surface {
    fn tiles(&self, bounds: Bounds<Pixels>, k: f32) -> Rc<Vec<Tile>> {
        let (w, h) = (bounds.size.width / px(1.), bounds.size.height / px(1.));
        let k = k.max(0.);
        let key = (tree_key(&self.tree), self.zoom, (w as i32, h as i32), (k * 100.) as i32);
        let mut cache = self.scene.borrow_mut();
        if let Some(c) = cache.as_ref().filter(|c| c.key == key) {
            return c.tiles.clone();
        }
        let tiles = Rc::new(scene(&self.tree, self.zoom, Rect { x: 0., y: 0., w, h }, k));
        *cache = Some(SceneCache {
            key,
            tiles: tiles.clone(),
        });
        tiles
    }

    fn label(&self, tile: &Tile) -> (String, String) {
        match tile.shape {
            Shape::More { count, bytes: b } => (format!("{} more", compact(u64::from(count))), bytes(b as f64)),
            _ => (
                self.tree.name(tile.node).to_string(),
                bytes(self.tree.node(tile.node).bytes as f64),
            ),
        }
    }

    fn paint(self, bounds: Bounds<Pixels>, hitbox: Hitbox, window: &mut Window, cx: &mut App) {
        let t = theme(cx);
        let (secondary, text, page, wash) = (t.text_secondary, t.text, t.window, t.wash);
        let k = window.rem_size() / px(16.);
        let (name_size, size_size) = (px(TILE_NAME * k), px(TILE_SIZE * k));
        let features = t.numbers.clone();
        let tiles = self.tiles(bounds, k);
        let origin = bounds.origin;
        let mut bold = self.font.clone();
        bold.weight = t.weight_semibold;
        let mut medium = self.font.clone();
        medium.weight = t.weight_medium;
        let mut numbers = self.font.clone();
        numbers.features = features;
        let text_line = px(TILE_LINE * k);
        window.with_content_mask(Some(ContentMask { bounds }), |window| {
            for tile in tiles.iter() {
                let b = to_bounds(tile.rect, origin);
                match tile.shape {
                    Shape::Folder { strip } => {
                        window.paint_quad(
                            fill(b, wash.opacity(0.07))
                                .corner_radii(px(2.))
                                .border_widths(px(1.))
                                .border_color(wash.opacity(0.14)),
                        );
                        if strip && tile.rect.w > 30. {
                            let (name, size_text) = self.label(tile);
                            let size_line = shape(window, &numbers, size_text.into(), size_size, secondary);
                            let room = tile.rect.w - 10. - size_line.width / px(1.) - 6.;
                            let y = b.origin.y + px((STRIP - TILE_LINE) * k / 2.);
                            if let Some(name_line) = fitted(window, &bold, &name, name_size, room, text.opacity(0.88)) {
                                name_line
                                    .paint(
                                        point(b.origin.x + px(5.), y),
                                        text_line,
                                        TextAlign::Left,
                                        None,
                                        window,
                                        cx,
                                    )
                                    .ok();
                                size_line
                                    .paint(
                                        point(b.origin.x + b.size.width - px(5.) - size_line.width, y + px(0.5)),
                                        text_line,
                                        TextAlign::Left,
                                        None,
                                        window,
                                        cx,
                                    )
                                    .ok();
                            }
                        }
                    }
                    Shape::Leaf | Shape::More { .. } => {
                        let color = match tile.shape {
                            Shape::More { .. } => wash.opacity(0.12),
                            _ => fill_of(&self.tree, tile.node, self.colour, self.now),
                        };
                        let inner = Bounds::new(
                            b.origin + point(px(0.5), px(0.5)),
                            size(
                                (b.size.width - px(1.)).max(px(0.)),
                                (b.size.height - px(1.)).max(px(0.)),
                            ),
                        );
                        let quad = fill(inner, color);
                        let rounded = tile.rect.w >= 24. && tile.rect.h >= 24.;
                        window.paint_quad(if rounded { quad.corner_radii(px(2.)) } else { quad });
                        let n = self.tree.node(tile.node);
                        if matches!(tile.shape, Shape::Leaf) && n.is(DIR) && tile.rect.w >= 40. && tile.rect.h >= 24. {
                            let mark = Bounds::new(
                                b.origin + point(px(2.), px(2.)),
                                size(b.size.width - px(4.), b.size.height - px(4.)),
                            );
                            window.paint_quad(
                                outline(mark, gpui::white().opacity(0.22), BorderStyle::Solid).border_widths(px(1.)),
                            );
                        }
                        if tile.rect.w >= LABEL_MIN_W * k && tile.rect.h >= LABEL_MIN_H * k {
                            let ink = label_ink(if matches!(tile.shape, Shape::More { .. }) {
                                page
                            } else {
                                color
                            });
                            let (name, size_text) = self.label(tile);
                            let max = tile.rect.w - 8.;
                            let x = b.origin.x + px(4.);
                            if let Some(line) = fitted(window, &medium, &name, name_size, max, ink) {
                                line.paint(
                                    point(x, b.origin.y + px(3.)),
                                    text_line,
                                    TextAlign::Left,
                                    None,
                                    window,
                                    cx,
                                )
                                .ok();
                            }
                            if tile.rect.h >= (2. * TILE_LINE + 2.) * k + 3.
                                && let Some(line) =
                                    fitted(window, &numbers, &size_text, size_size, max, ink.opacity(0.8))
                            {
                                line.paint(
                                    point(x, b.origin.y + px(3. + TILE_LINE * k)),
                                    text_line,
                                    TextAlign::Left,
                                    None,
                                    window,
                                    cx,
                                )
                                .ok();
                            }
                        }
                    }
                }
            }
            if let Some(i) = self.hover.get().filter(|i| *i < tiles.len()) {
                let b = to_bounds(tiles[i].rect, origin);
                window.paint_quad(
                    fill(b, gpui::white().opacity(0.10))
                        .corner_radii(px(2.))
                        .border_widths(px(1.))
                        .border_color(gpui::white().opacity(0.55)),
                );
            }
            // A selection too deep to have a tile of its own marks the deepest ancestor that has one.
            let marked = self.selected.and_then(|sel| {
                self.tree.lineage(sel).into_iter().rev().find_map(|node| {
                    tiles
                        .iter()
                        .find(|t| t.node == node && !matches!(t.shape, Shape::More { .. }))
                })
            });
            if let Some(tile) = marked {
                let b = to_bounds(tile.rect, origin);
                window.paint_quad(
                    fill(b, gpui::white().opacity(0.14))
                        .corner_radii(px(3.))
                        .border_widths(px(2.))
                        .border_color(gpui::white().opacity(0.92)),
                );
            }
        });

        let local = move |p: gpui::Point<Pixels>| ((p.x - origin.x) / px(1.), (p.y - origin.y) / px(1.));
        let (hover, hover_tiles, hover_box) = (self.hover.clone(), tiles.clone(), hitbox.clone());
        window.on_mouse_event(move |e: &MouseMoveEvent, phase, window, _| {
            if phase != DispatchPhase::Bubble {
                return;
            }
            let now = if hover_box.is_hovered(window) {
                let (x, y) = local(e.position);
                hit(&hover_tiles, x, y)
            } else {
                None
            };
            if now != hover.get() {
                hover.set(now);
                window.refresh();
            }
        });
        let (entity, focus) = (self.entity.clone(), self.focus.clone());
        window.on_mouse_event(move |e: &MouseDownEvent, phase, window, cx| {
            if phase != DispatchPhase::Bubble || e.button != MouseButton::Left || !hitbox.is_hovered(window) {
                return;
            }
            focus.focus(window, cx);
            let (x, y) = local(e.position);
            if let Some(i) = hit(&tiles, x, y) {
                let tile = tiles[i];
                entity.update(cx, |this, cx| this.clicked(tile, e.click_count, cx)).ok();
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::ffi::OsStr;

    use super::*;
    use crate::data::diskmap::{Counts, Node, ROOT};
    use std::time::{Duration, SystemTime};

    const EPS: f32 = 0.01;

    fn inside(inner: &Rect, outer: &Rect) -> bool {
        inner.x >= outer.x - EPS
            && inner.y >= outer.y - EPS
            && inner.x + inner.w <= outer.x + outer.w + EPS
            && inner.y + inner.h <= outer.y + outer.h + EPS
    }

    fn overlap(a: &Rect, b: &Rect) -> f32 {
        let w = (a.x + a.w).min(b.x + b.w) - a.x.max(b.x);
        let h = (a.y + a.h).min(b.y + b.h) - a.y.max(b.y);
        w.max(0.) * h.max(0.)
    }

    #[test]
    fn squarified_tiles_have_areas_proportional_to_their_values_and_fill_the_rect() {
        let area = Rect {
            x: 10.,
            y: 20.,
            w: 600.,
            h: 400.,
        };
        let values = [500., 300., 120., 80., 60., 30., 6., 3., 1.];
        let rects = squarify(&values, area);
        let total: f64 = values.iter().sum();
        for (v, r) in values.iter().zip(&rects) {
            let expected = v / total * area.area();
            assert!(
                (r.area() - expected).abs() < expected * 1e-3 + 0.5,
                "{r:?} should cover {expected}"
            );
            assert!(inside(r, &area), "{r:?} leaves the map");
        }
        let covered: f64 = rects.iter().map(Rect::area).sum();
        assert!(
            (covered - area.area()).abs() < 1.,
            "no gaps: the tiles cover the whole map"
        );
        for (i, a) in rects.iter().enumerate() {
            for b in &rects[i + 1..] {
                assert!(overlap(a, b) < 0.5, "{a:?} and {b:?} overlap");
            }
        }
    }

    #[test]
    fn squarified_tiles_stay_close_to_square() {
        let rects = squarify(
            &[1.; 16],
            Rect {
                x: 0.,
                y: 0.,
                w: 400.,
                h: 400.,
            },
        );
        for r in rects {
            let ratio = r.w.max(r.h) / r.w.min(r.h);
            assert!(ratio < 1.5, "{r:?} is a sliver; slice-and-dice would give 16:1");
        }
    }

    #[test]
    fn squarify_survives_zero_values_and_an_empty_rect() {
        assert!(
            squarify(
                &[0., 0.],
                Rect {
                    x: 0.,
                    y: 0.,
                    w: 10.,
                    h: 10.
                }
            )
            .iter()
            .all(|r| r.area() == 0.)
        );
        assert!(squarify(&[3., 1.], Rect::default()).iter().all(|r| r.area() == 0.));
    }

    fn node(name: &str, parent: u32, bytes: u64, flags: u8) -> Node {
        Node {
            name: OsStr::new(name).into(),
            parent,
            children: Vec::new(),
            bytes,
            items: 1,
            modified: 0,
            kind: Kind::Other,
            flags,
        }
    }

    /// A root holding one big file and a folder of 10 sizeable and 490 tiny files.
    fn sample_tree() -> Tree {
        let mut nodes = vec![
            node("/r", 0, 0, DIR),
            node("big", 0, 2_000_000, 0),
            node("many", 0, 0, DIR),
        ];
        for i in 0..500 {
            nodes.push(node(&format!("f{i}"), 2, if i < 10 { 100_000 } else { 100 }, 0));
        }
        let mut tree = Tree {
            nodes,
            counts: Counts::default(),
            scanned_at: SystemTime::now(),
            took: Duration::ZERO,
            partial: false,
            trashed: 0,
        };
        let mut children: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
        for i in (1..tree.nodes.len()).rev() {
            let (b, p) = (tree.nodes[i].bytes, tree.nodes[i].parent);
            tree.nodes[p as usize].bytes += b;
            children.entry(p).or_default().push(i as u32);
        }
        for (p, mut c) in children {
            c.sort_by_key(|c| std::cmp::Reverse(tree.nodes[*c as usize].bytes));
            tree.nodes[p as usize].children = c;
        }
        tree
    }

    #[test]
    fn tiny_items_share_one_more_tile_and_every_tile_stays_on_the_map() {
        let tree = sample_tree();
        let area = Rect {
            x: 0.,
            y: 0.,
            w: 800.,
            h: 500.,
        };
        let tiles = scene(&tree, ROOT, area, 1.);
        assert!(tiles.iter().all(|t| inside(&t.rect, &area)));
        let more: Vec<_> = tiles.iter().filter(|t| matches!(t.shape, Shape::More { .. })).collect();
        assert_eq!(more.len(), 1, "the 490 tiny files fold into one tile");
        let Shape::More { count, bytes } = more[0].shape else {
            unreachable!()
        };
        assert_eq!(more[0].node, 2, "the tile belongs to their folder");
        assert_eq!(count, 490);
        assert_eq!(bytes, 490 * 100, "the tile carries all of their bytes");
        let named = tiles
            .iter()
            .filter(|t| t.node > 2 && matches!(t.shape, Shape::Leaf))
            .count();
        assert_eq!(named, 10, "the sizeable files keep tiles of their own");
    }

    #[test]
    fn a_zoomed_folder_fills_the_whole_map_and_its_children_nest_inside_it() {
        let tree = sample_tree();
        let area = Rect {
            x: 0.,
            y: 0.,
            w: 4000.,
            h: 3000.,
        };
        let tiles = scene(&tree, 2, area, 1.);
        let shown = tiles.iter().filter(|t| matches!(t.shape, Shape::Leaf)).count();
        assert!(shown > 100, "with room, small files get tiles of their own ({shown})");
        let covered: f64 = tiles.iter().map(|t| t.rect.area()).sum();
        assert!((covered - area.area()).abs() < 10.);
        assert_eq!(
            hit(&tiles, 1., 1.).map(|i| tiles[i].node),
            tiles.first().map(|t| t.node)
        );
    }

    #[test]
    fn the_innermost_tile_wins_a_click() {
        let tree = sample_tree();
        let tiles = scene(
            &tree,
            ROOT,
            Rect {
                x: 0.,
                y: 0.,
                w: 300.,
                h: 300.,
            },
            1.,
        );
        let folder = tiles
            .iter()
            .position(|t| t.node == 2 && matches!(t.shape, Shape::Folder { .. }));
        let folder = folder.expect("the folder is big enough to open");
        let r = tiles[folder].rect;
        let i = hit(&tiles, r.x + r.w / 2., r.y + r.h / 2.).unwrap();
        assert!(i > folder, "a child drawn over the folder, not the folder itself");
    }

    #[test]
    fn age_bands_step_at_a_month_half_a_year_a_year_and_two_years() {
        let now = 1_000_000_000;
        let days = |d: i64| now - d * 86_400;
        assert_eq!(age_band(days(3), now), 0);
        assert_eq!(age_band(days(40), now), 1);
        assert_eq!(age_band(days(200), now), 2);
        assert_eq!(age_band(days(400), now), 3);
        assert_eq!(age_band(days(1000), now), 4);
        assert_eq!(age_band(0, now), 4, "an unknown date never passes for fresh");
    }
}
