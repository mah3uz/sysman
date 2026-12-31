mod label;
mod stage;

use std::rc::Rc;

use gpui::{Hsla, SharedString};

pub use stage::{Show, Stage, Way, bubbles};

/// The key of the bubble that stands for everything too small to have one.
pub const REST: u32 = u32::MAX;

const MOST: usize = 24;
const LEAST_SHARE: f64 = 0.002;
const MARGIN: f32 = 0.05;
/// Circles this much smaller than they could be are placed anew.
const LOOSE: f32 = 0.88;
/// Half the space between two circles, where the areas of all of them add up to π.
const PAD: f32 = 0.013;
/// How much of the open folder's circle the bubbles cover, near enough to start from.
const COVER: f32 = 0.68;

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Circle {
    pub x: f32,
    pub y: f32,
    pub r: f32,
}

impl Circle {
    fn holds(&self, x: f32, y: f32) -> bool {
        (x - self.x).hypot(y - self.y) <= self.r
    }

    fn towards(self, to: Circle, k: f32) -> Circle {
        Circle {
            x: self.x + (to.x - self.x) * k,
            y: self.y + (to.y - self.y) * k,
            r: self.r + (to.r - self.r) * k,
        }
    }

    /// Where this circle is once everything has moved so that `from` lies on `to`.
    fn carried(self, from: Circle, to: Circle) -> Circle {
        let scale = to.r / from.r.max(f32::EPSILON);
        Circle {
            x: to.x + (self.x - from.x) * scale,
            y: to.y + (self.y - from.y) * scale,
            r: self.r * scale,
        }
    }

    fn apart(&self, other: &Circle) -> f32 {
        (self.x - other.x).hypot(self.y - other.y)
    }
}

/// One thing inside the open folder, or all that is too small, under [`REST`].
#[derive(Debug, Clone, PartialEq)]
pub struct Bubble {
    pub key: u32,
    pub value: u64,
    pub name: SharedString,
    pub size: SharedString,
    pub icon: SharedString,
    pub colour: Option<Hsla>,
    /// How many things it stands for, when it is not one.
    pub many: usize,
    /// Its size is still being added up.
    pub counting: bool,
}

pub type Bubbles = Rc<Vec<Bubble>>;

/// How many of `values`, largest first, are large enough for a bubble of their own.
pub fn own(values: &[u64]) -> usize {
    let total: u64 = values.iter().sum();
    let least = total as f64 * LEAST_SHARE;
    let large = values.iter().take(MOST).take_while(|v| **v as f64 >= least).count();
    if values.len() - large == 1 { large + 1 } else { large }
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Placed {
    /// The open folder itself.
    pub frame: Circle,
    pub circles: Vec<Circle>,
}

fn frame(w: f32, h: f32) -> Circle {
    Circle {
        x: w / 2.,
        y: h / 2.,
        r: (w.min(h) / 2. - 1.).max(0.),
    }
}

/// Radii for areas that add up to π. A sliver still gets the least that can be seen and pointed at.
fn radii(values: &[u64]) -> Vec<f32> {
    let total: u64 = values.iter().sum();
    let share = |v: &u64| (*v as f64 / total.max(1) as f64).max(LEAST_SHARE);
    values.iter().map(|v| share(v).sqrt() as f32).collect()
}

/// The two places where a circle of radius `r` touches both `a` and `b`.
fn beside(a: &Circle, b: &Circle, r: f32) -> Option<[Circle; 2]> {
    let (ra, rb, d) = (a.r + r, b.r + r, a.apart(b));
    if d <= f32::EPSILON || d > ra + rb {
        return None;
    }
    let (ux, uy) = ((b.x - a.x) / d, (b.y - a.y) / d);
    let along = (ra * ra - rb * rb + d * d) / (2. * d);
    let across = (ra * ra - along * along).max(0.).sqrt();
    Some([1., -1.].map(|side| Circle {
        x: a.x + ux * along - uy * across * side,
        y: a.y + uy * along + ux * across * side,
        r,
    }))
}

/// A circle close around all of `circles`, closer with more `steps`.
fn around(circles: &[Circle], steps: usize) -> Circle {
    let weight: f32 = circles.iter().map(|c| c.r * c.r).sum::<f32>().max(f32::EPSILON);
    let mean = |of: fn(&Circle) -> f32| circles.iter().map(|c| of(c) * c.r * c.r).sum::<f32>() / weight;
    let mut at = Circle {
        x: mean(|c| c.x),
        y: mean(|c| c.y),
        r: 0.,
    };
    let reach = |at: &Circle, c: &Circle| at.apart(c) + c.r;
    let farthest = |at: &Circle| {
        circles
            .iter()
            .copied()
            .max_by(|a, b| reach(at, a).total_cmp(&reach(at, b)))
    };
    let mut best = at;
    best.r = f32::INFINITY;
    for step in 1..=steps {
        let Some(far) = farthest(&at) else { return at };
        at.r = reach(&at, &far);
        if at.r < best.r {
            best = at;
        }
        let k = 1. / (step + 1) as f32;
        (at.x, at.y) = (at.x + (far.x - at.x) * k, at.y + (far.y - at.y) * k);
    }
    best
}

/// Puts `packed`, whose radii include their padding, inside the circle of a `w` by `h` area.
fn fitted(packed: Vec<Circle>, w: f32, h: f32) -> Placed {
    let frame = frame(w, h);
    let hull = around(&packed, 400);
    let room = Circle {
        r: frame.r * (1. - MARGIN),
        ..frame
    };
    let circles = packed
        .into_iter()
        .map(|c| Circle { r: c.r - PAD, ..c }.carried(hull, room));
    Placed {
        circles: circles.collect(),
        frame,
    }
}

/// Each circle goes, largest first, where it touches two others and widens the whole least.
pub fn place(values: &[u64], w: f32, h: f32) -> Placed {
    let radii = radii(values);
    let mut order: Vec<usize> = (0..values.len()).collect();
    order.sort_by(|a, b| radii[*b].total_cmp(&radii[*a]));
    let mut placed: Vec<Circle> = Vec::with_capacity(values.len());
    for &i in &order {
        let r = radii[i] + PAD;
        let spot = match placed[..] {
            [] => Circle { x: 0., y: 0., r },
            [a] => Circle { x: a.r + r, y: 0., r },
            _ => {
                let hull = around(&placed, 60);
                let pairs = placed
                    .iter()
                    .enumerate()
                    .flat_map(|(n, a)| placed[n + 1..].iter().map(move |b| (a, b)));
                let free = |c: &Circle| placed.iter().all(|p| p.apart(c) >= p.r + c.r - 1e-4);
                let nearest = pairs
                    .filter_map(|(a, b)| beside(a, b, r))
                    .flatten()
                    .filter(free)
                    .map(|c| (c, c.apart(&hull)))
                    .min_by(|(a, near), (b, far)| {
                        let reach = |c: &Circle, away: &f32| (away + c.r).max(hull.r);
                        reach(a, near).total_cmp(&reach(b, far)).then(near.total_cmp(far))
                    })
                    .map(|(c, _)| c);
                let right = placed.iter().map(|c| c.x + c.r).fold(0., f32::max);
                nearest.unwrap_or(Circle { x: right + r, y: 0., r })
            }
        };
        placed.push(spot);
    }
    let mut circles = vec![Circle::default(); values.len()];
    for (i, c) in order.into_iter().zip(placed) {
        circles[i] = c;
    }
    fitted(circles, w, h)
}

/// As [`place`], but near where each circle was while that stays close enough, for sizes that are still growing.
pub fn settle(before: &[Option<Circle>], values: &[u64], w: f32, h: f32) -> Placed {
    let frame = frame(w, h);
    let unit = (1. / COVER).sqrt() / frame.r.max(1.);
    let mut circles: Vec<Circle> = radii(values)
        .into_iter()
        .enumerate()
        .map(|(i, r)| {
            // the golden angle keeps newcomers apart
            let (sin, cos) = (i as f32 * 2.4).sin_cos();
            let at = before.get(i).copied().flatten();
            let (x, y) = at.map_or((cos * 1.4, sin * 1.4), |c| {
                ((c.x - frame.x) * unit, (c.y - frame.y) * unit)
            });
            Circle { x, y, r: r + PAD }
        })
        .collect();
    for _ in 0..160 {
        for c in &mut circles {
            let pull = 1. - 0.01 - 0.03 * c.r;
            (c.x, c.y) = (c.x * pull, c.y * pull);
        }
        for i in 1..circles.len() {
            for j in 0..i {
                let (a, b) = (circles[i], circles[j]);
                let d = a.apart(&b).max(1e-3);
                let over = a.r + b.r - d;
                if over > 0. {
                    let (ux, uy) = ((a.x - b.x) / d, (a.y - b.y) / d);
                    // the smaller one makes way
                    let share = b.r * b.r / (a.r * a.r + b.r * b.r);
                    circles[i].x += ux * over * share;
                    circles[i].y += uy * over * share;
                    circles[j].x -= ux * over * (1. - share);
                    circles[j].y -= uy * over * (1. - share);
                }
            }
        }
    }
    let mut spread = 1f32;
    for (i, a) in circles.iter().enumerate() {
        for b in &circles[..i] {
            spread = spread.max((a.r + b.r) / a.apart(b).max(1e-3));
        }
    }
    for c in &mut circles {
        (c.x, c.y) = (c.x * spread, c.y * spread);
    }
    let settled = fitted(circles, w, h);
    let afresh = place(values, w, h);
    let largest = |p: &Placed| p.circles.iter().map(|c| c.r).fold(0., f32::max);
    // small ones caught between large ones hold them apart, and nothing but a new start frees them
    if largest(&settled) < largest(&afresh) * LOOSE {
        afresh
    } else {
        settled
    }
}

pub fn hit(circles: &[Circle], x: f32, y: f32) -> Option<usize> {
    circles.iter().position(|c| c.holds(x, y))
}

#[cfg(test)]
mod tests;
