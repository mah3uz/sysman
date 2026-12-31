use gpui::SharedString;

use crate::ui::theme::Theme;

/// A cut name keeps at least this many letters, or the bubble shows its icon alone.
const KEPT: usize = 9;
const LINE: f32 = 1.3;
const ICON_MIN: f32 = 9.;
const ICON_MAX: f32 = 88.;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Words {
    Name,
    Size,
}

/// What stands in a bubble, from its middle.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Label {
    pub icon: Option<Mark>,
    pub lines: Vec<Line>,
    /// All of the name is there, so pointing at it has nothing to add.
    pub whole: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Mark {
    pub side: f32,
    pub y: f32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Line {
    pub text: SharedString,
    pub words: Words,
    pub size: f32,
    pub y: f32,
    pub wide: f32,
}

impl Label {
    /// Whether something `r` around this place, from the middle, would stand behind the words.
    pub fn covers(&self, x: f32, y: f32, r: f32) -> bool {
        let near = r * 1.5;
        self.lines
            .iter()
            .any(|l| x.abs() < l.wide / 2. + near && y > l.y - near && y < l.y + l.size * LINE + near)
    }
}

/// Name and size as large as the bubble bears, the largest first.
fn steps(r: f32, k: f32, t: &Theme) -> impl Iterator<Item = (f32, f32)> {
    let [value, title, caption, small] = [t.card_value, t.panel_title, t.caption, t.small_caption].map(f32::from);
    [
        (96., value, title),
        (56., title, caption),
        (40., caption, small),
        (0., small, small),
    ]
    .into_iter()
    .filter(move |(least, ..)| r >= least * k)
    .map(|(_, name, size)| (name, size))
}

/// `name` on two lines, broken where one of its words ends, as evenly as it can be.
fn halves(name: &str) -> Option<(&str, &str)> {
    let chars: Vec<(usize, char)> = name.char_indices().collect();
    let middle = name.len() as isize / 2;
    chars
        .windows(2)
        .filter(|w| {
            let ((_, a), (_, b)) = (w[0], w[1]);
            matches!(a, ' ' | '-' | '_' | ',') && b.is_alphanumeric()
                || a.is_alphanumeric() && b == '.'
                || a.is_lowercase() && b.is_uppercase()
        })
        .map(|w| w[1].0)
        .filter(|at| *at > 1)
        .min_by_key(|at| (*at as isize - middle).abs())
        .map(|at| (name[..at].trim_end(), &name[at..]))
}

/// `name` cut to `max`, at the end of a word when one ends near there.
fn cut(name: &str, max: f32, wide: &impl Fn(&str) -> f32) -> Option<String> {
    let ends: Vec<usize> = name.char_indices().map(|(i, _)| i).skip(1).collect();
    let fits = |end: &usize| wide(&format!("{}…", &name[..*end])) <= max;
    let count = ends.partition_point(fits);
    if count < KEPT {
        return None;
    }
    let kept = &name[..ends[count - 1]];
    let word = kept
        .trim_end_matches(char::is_alphanumeric)
        .trim_end_matches([' ', '-', '_', '.', ',']);
    let kept = if word.chars().count() * 4 >= count * 3 {
        word
    } else {
        kept
    };
    Some(format!("{kept}…"))
}

/// `wide` measures a text at a size. A name is whole, on one line or two, or cut late enough to be known by;
/// below that the bubble has its icon only.
pub fn label(
    name: &str,
    size: &str,
    marked: bool,
    r: f32,
    k: f32,
    t: &Theme,
    wide: impl Fn(&str, f32) -> f32,
) -> Label {
    let inner = r - (r * 0.08).max(4. * k);
    let chord = |y: f32, height: f32| {
        let far = y.abs().max((y + height).abs());
        2. * (inner * inner - far * far).max(0.).sqrt()
    };
    let compose = |marked: bool, names: Vec<String>, name_size: f32, size_size: f32| {
        let side = (r * 0.5).min(40. * k + r * 0.15).clamp(ICON_MIN * k, ICON_MAX * k);
        let side = if marked { side } else { 0. };
        let gap = side * 0.16;
        let height = side + gap + (names.len() as f32 * name_size + size_size) * LINE;
        let mut y = -height / 2. - side * 0.08;
        let mark = Mark { side, y };
        y += side + gap;
        let mut lines = Vec::new();
        let texts = names.into_iter().map(|n| (n, Words::Name, name_size));
        for (text, words, size) in texts.chain([(size.to_owned(), Words::Size, size_size)]) {
            lines.push(Line {
                wide: wide(&text, size),
                text: text.into(),
                words,
                size,
                y,
            });
            y += size * LINE;
        }
        (mark, lines)
    };
    let holds = |mark: &Mark, lines: &[Line]| {
        chord(mark.y, mark.side) >= mark.side && lines.iter().all(|l| l.wide <= chord(l.y, l.size * LINE))
    };
    if r >= 24. * k {
        // a whole name says more than the icon, which only repeats the colour
        for marked in [marked, false] {
            for (name_size, size_size) in steps(r, k, t) {
                let ways = [
                    Some(vec![name.to_owned()]),
                    halves(name).map(|(a, b)| vec![a.to_owned(), b.to_owned()]),
                ];
                for names in ways.into_iter().flatten() {
                    let (mark, lines) = compose(marked, names, name_size, size_size);
                    if holds(&mark, &lines) {
                        return Label {
                            icon: marked.then_some(mark),
                            lines,
                            whole: true,
                        };
                    }
                }
            }
        }
        for (name_size, size_size) in steps(r, k, t) {
            let (_, lines) = compose(marked, vec![String::new()], name_size, size_size);
            let room = chord(lines[0].y, name_size * LINE);
            let Some(short) = cut(name, room, &|text| wide(text, name_size)) else {
                continue;
            };
            let (mark, lines) = compose(marked, vec![short], name_size, size_size);
            if holds(&mark, &lines) {
                return Label {
                    icon: marked.then_some(mark),
                    lines,
                    whole: false,
                };
            }
        }
    }
    let side = (r * 0.85).min(24. * k);
    Label {
        icon: (marked && side >= ICON_MIN * k).then_some(Mark { side, y: -side / 2. }),
        ..Label::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wide(text: &str, size: f32) -> f32 {
        text.chars().count() as f32 * size * 0.55
    }

    fn made(name: &str, r: f32) -> Label {
        label(name, "12.4 GB", true, r, 1., &Theme::dark(), wide)
    }

    fn names(l: &Label) -> Vec<&str> {
        let names = l.lines.iter().filter(|l| l.words == Words::Name);
        names.map(|l| l.text.as_ref()).collect()
    }

    #[test]
    fn no_line_reaches_past_the_circle_it_is_in() {
        let long = "openwakeword_features_ACAV100M_2000_hrs_16bit.npy";
        for name in [
            "Projects",
            ".cache",
            long,
            "Video 2024 from the trip to the lake",
            "ভিডিও",
        ] {
            for r in (4..300).step_by(3) {
                let r = r as f32;
                for l in made(name, r).lines {
                    let far = l.y.abs().max((l.y + l.size * LINE).abs());
                    let corner = (wide(&l.text, l.size) / 2.).hypot(far);
                    assert!(corner <= r, "{:?} sticks out of a circle of {r}", l.text);
                }
            }
        }
    }

    #[test]
    fn a_name_is_broken_where_a_word_ends_and_never_cut_to_a_stub() {
        assert_eq!(halves("captain-nemo"), Some(("captain-", "nemo")));
        assert_eq!(halves("JetBrains"), Some(("Jet", "Brains")));
        assert_eq!(halves("node_modules"), Some(("node_", "modules")));
        assert_eq!(halves("rootfs.img"), Some(("rootfs", ".img")));
        assert_eq!(halves(".cache"), None, "a hidden folder's dot belongs to its name");
        assert_eq!(names(&made("captain-nemo", 36.)), ["captain-", "nemo"]);
        for r in 1..200 {
            for part in names(&made("incrementalcompilation", r as f32)) {
                let cut = part.ends_with('…');
                assert!(!cut || part.chars().count() > KEPT, "{part} says nothing");
            }
        }
    }

    #[test]
    fn a_small_bubble_has_its_icon_and_a_speck_has_nothing() {
        let small = made("Downloads", 18.);
        assert!(small.icon.is_some() && small.lines.is_empty());
        assert!(!small.whole, "pointing at it has to say the name");
        assert_eq!(made("Downloads", 6.), Label::default());
    }

    #[test]
    fn a_large_bubble_has_larger_words() {
        let size = |r| made("Projects", r).lines[0].size;
        assert!(size(200.) > size(60.) && size(60.) > size(42.));
    }
}
