use std::ops::Range;

use gpui::{
    AnyElement, App, Div, InteractiveElement, IntoElement, ParentElement, Role, SharedString,
    StatefulInteractiveElement, Styled, div, prelude::FluentBuilder,
};

use crate::ui::theme::sizes::{self, CAPTION};
use crate::ui::theme::{rem_px, theme};
use crate::ui::widgets::mark::Tone;
use crate::ui::widgets::mark::ToneColour as _;
use crate::ui::widgets::prose;

/// A longer line goes on in the next row, so that no row is slow to draw.
const ROW_BYTES: usize = 1000;
const AROUND: usize = 3;
/// With more edits than this the old and the new text are shown one after the other.
const EDITS: usize = 1500;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// The only line there is.
    Alone,
    Number(usize),
    Same,
    Out,
    Put,
    /// This many lines that stay as they are.
    Skipped(usize),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line {
    pub kind: Kind,
    /// The rest of the row above it.
    pub goes_on: bool,
    pub text: SharedString,
}

/// A tab looks like spaces otherwise.
const TAB: &str = "→   ";

fn push(out: &mut Vec<Line>, kind: Kind, text: &str) {
    let text = text.replace('\t', TAB);
    let (mut rest, mut goes_on) = (text.as_str(), false);
    loop {
        let (row, more) = rest.split_at(rest.floor_char_boundary(ROW_BYTES));
        out.push(Line {
            kind,
            goes_on,
            text: row.to_owned().into(),
        });
        if more.is_empty() {
            return;
        }
        (rest, goes_on) = (more, true);
    }
}

fn split(text: &str) -> Vec<&str> {
    let mut lines: Vec<&str> = text.split('\n').collect();
    if lines.last() == Some(&"") {
        lines.pop();
    }
    lines
}

pub fn numbered(text: &str) -> Vec<Line> {
    let mut out = vec![];
    let lines = split(text);
    for (n, line) in lines.iter().enumerate() {
        let kind = if lines.len() == 1 {
            Kind::Alone
        } else {
            Kind::Number(n + 1)
        };
        push(&mut out, kind, line);
    }
    out
}

/// To be copied, with the signs of what goes and what comes.
pub fn plain(lines: &[Line]) -> String {
    let mut out = String::new();
    for (n, line) in lines.iter().enumerate() {
        if n > 0 && !line.goes_on {
            out.push('\n');
        }
        match line.kind {
            Kind::Skipped(_) => out.push('…'),
            _ if line.goes_on => {}
            Kind::Same => out.push(' '),
            Kind::Out => out.push('-'),
            Kind::Put => out.push('+'),
            Kind::Alone | Kind::Number(_) => {}
        }
        out.push_str(&line.text.replace(TAB, "\t"));
    }
    out
}

pub struct Change {
    pub lines: Vec<Line>,
    /// In one sentence, how much that is.
    pub says: String,
}

/// What differs, with a few lines around it. The number of lines that stay is said where they are left out.
pub fn change(before: Option<&str>, after: &str) -> Change {
    let Some(before) = before else {
        let mut lines = vec![];
        let new = split(after);
        new.iter().for_each(|line| push(&mut lines, Kind::Put, line));
        let says = match new.len() {
            1 => "This file does not exist yet. It gets 1 line.".to_owned(),
            n => format!("This file does not exist yet. It gets {n} lines."),
        };
        return Change { lines, says };
    };
    // kept apart from `split`: a line break that comes or goes at the end is a change too
    let (mut a, mut b): (Vec<&str>, Vec<&str>) = (before.split('\n').collect(), after.split('\n').collect());
    if a.last() == Some(&"") && b.last() == Some(&"") {
        a.pop();
        b.pop();
    }
    let edits = edits(&a, &b);
    let (mut lines, mut changed) = (vec![], 0);
    for (n, (old, new)) in edits.iter().enumerate() {
        let same = |out: &mut Vec<Line>, range: Range<usize>| {
            a[range].iter().for_each(|line| push(out, Kind::Same, line));
        };
        let from = if n == 0 { 0 } else { edits[n - 1].0.end };
        let gap = from..old.start;
        let head = if n == 0 { 0 } else { AROUND };
        if gap.len() > head + AROUND + 1 {
            same(&mut lines, from..from + head);
            skipped(&mut lines, gap.len() - head - AROUND);
            same(&mut lines, old.start - AROUND..old.start);
        } else {
            same(&mut lines, gap);
        }
        a[old.clone()].iter().for_each(|line| push(&mut lines, Kind::Out, line));
        b[new.clone()].iter().for_each(|line| push(&mut lines, Kind::Put, line));
        changed += old.len().max(new.len());
        if n + 1 == edits.len() {
            let left = old.end..a.len();
            if left.len() > AROUND + 1 {
                same(&mut lines, left.start..left.start + AROUND);
                skipped(&mut lines, left.len() - AROUND);
            } else {
                same(&mut lines, left);
            }
        }
    }
    let says = match changed {
        0 => "Nothing in it changes.".to_owned(),
        1 => "1 line changes. All the others stay as they are.".to_owned(),
        n => format!("{n} lines change. All the others stay as they are."),
    };
    Change { lines, says }
}

fn skipped(out: &mut Vec<Line>, lines: usize) {
    out.push(Line {
        kind: Kind::Skipped(lines),
        goes_on: false,
        text: format!("{lines} lines that stay as they are").into(),
    });
}

/// Which lines of `a` become which of `b`, by the shortest way there is (Myers).
fn edits(a: &[&str], b: &[&str]) -> Vec<(Range<usize>, Range<usize>)> {
    let front = a.iter().zip(b).take_while(|(x, y)| x == y).count();
    let back = a[front..].iter().rev().zip(b[front..].iter().rev());
    let back = back.take_while(|(x, y)| x == y).count();
    let (mid_a, mid_b) = (&a[front..a.len() - back], &b[front..b.len() - back]);
    if mid_a.is_empty() && mid_b.is_empty() {
        return vec![];
    }
    let steps = steps(mid_a, mid_b).unwrap_or_else(|| vec![(0..mid_a.len(), 0..mid_b.len())]);
    let shift = |r: Range<usize>| r.start + front..r.end + front;
    steps.into_iter().map(|(old, new)| (shift(old), shift(new))).collect()
}

fn steps(a: &[&str], b: &[&str]) -> Option<Vec<(Range<usize>, Range<usize>)>> {
    let (n, m) = (a.len() as isize, b.len() as isize);
    let most = EDITS.min(a.len() + b.len()) as isize;
    let at = |k: isize| (k + most + 1) as usize;
    let mut far = vec![0isize; 2 * most as usize + 3];
    let mut trace = vec![];
    let found = (0..=most).find(|&d| {
        trace.push(far[at(-d - 1)..=at(d + 1)].to_vec());
        (-d..=d).step_by(2).any(|k| {
            let down = k == -d || k != d && far[at(k - 1)] < far[at(k + 1)];
            let mut x = if down { far[at(k + 1)] } else { far[at(k - 1)] + 1 };
            while x < n && x - k < m && a[x as usize] == b[(x - k) as usize] {
                x += 1;
            }
            far[at(k)] = x;
            x >= n && x - k >= m
        })
    })?;
    let (mut x, mut y) = (n, m);
    let mut out: Vec<(Range<usize>, Range<usize>)> = vec![];
    for d in (1..=found).rev() {
        let far = |k: isize| trace[d as usize][(k + d + 1) as usize];
        let k = x - y;
        let down = k == -d || k != d && far(k - 1) < far(k + 1);
        let from = if down { k + 1 } else { k - 1 };
        (x, y) = (far(from), far(from) - from);
        let (old, new) = if down { (x..x, y..y + 1) } else { (x..x + 1, y..y) };
        let (old, new) = (
            old.start as usize..old.end as usize,
            new.start as usize..new.end as usize,
        );
        match out.last_mut() {
            Some((o, w)) if o.start == old.end && w.start == new.end => (o.start, w.start) = (old.start, new.start),
            _ => out.push((old, new)),
        }
    }
    out.reverse();
    Some(out)
}

pub fn line(n: usize, line: &Line, cx: &App) -> AnyElement {
    let t = theme(cx);
    let coloured = match line.kind {
        Kind::Out => Some(("−", Tone::Bad, "Taken out")),
        Kind::Put => Some(("+", Tone::Good, "Put in")),
        _ => None,
    };
    let quiet = matches!(line.kind, Kind::Same | Kind::Skipped(_));
    let sign: SharedString = match (line.kind, coloured) {
        _ if line.goes_on => "".into(),
        (Kind::Number(n), _) => n.to_string().into(),
        (_, Some((sign, ..))) => sign.into(),
        _ => "".into(),
    };
    let said = match (line.kind, coloured) {
        (Kind::Number(n), _) => format!("{n}: {}", line.text),
        (_, Some((_, _, word))) => format!("{word}: {}", line.text),
        _ => line.text.to_string(),
    };
    let numbers = matches!(line.kind, Kind::Number(_));
    div()
        .font_family(t.mono.clone())
        .text_size(t.caption)
        .id(("line", n))
        .role(Role::Label)
        .aria_label(said)
        .w_full()
        .flex()
        .flex_row()
        .gap(rem_px(8.))
        .line_height(rem_px(sizes::line(CAPTION) + 2.))
        .when(!numbers && line.kind != Kind::Alone, |d| {
            d.px(rem_px(6.)).rounded(t.sub_radius)
        })
        .when_some(coloured, |d, (_, tone, _)| d.bg(tone.colour(t).opacity(0.12)))
        .when(quiet, |d| d.text_color(t.text_secondary))
        .when(line.kind != Kind::Alone, |d| {
            d.child(
                div()
                    .flex_shrink_0()
                    .when(numbers, |d| {
                        d.min_w(rem_px(16.)).text_right().text_color(t.text_secondary)
                    })
                    .when(!numbers, |d| d.w(rem_px(8.)))
                    .when_some(coloured, |d, (_, tone, _)| d.text_color(t.ink(tone.colour(t))))
                    .child(sign),
            )
        })
        .child(div().flex_1().min_w_0().child(match line.text.is_empty() {
            true => " ".into_any_element(),
            false => prose::line(line.text.clone(), if quiet { t.text_secondary } else { t.text }).into_any_element(),
        }))
        .into_any_element()
}

pub fn lines(all: &[Line], cx: &App) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(rem_px(1.))
        .children(all.iter().enumerate().map(|(n, l)| line(n, l, cx)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn told(before: &str, after: &str) -> Vec<String> {
        let of = |l: &Line| match l.kind {
            Kind::Same => format!(" {}", l.text),
            Kind::Out => format!("-{}", l.text),
            Kind::Put => format!("+{}", l.text),
            _ => format!("~{}", l.text),
        };
        change(Some(before), after).lines.iter().map(of).collect()
    }

    #[test]
    fn every_line_that_changes_is_shown_and_no_other_is_called_changed() {
        assert_eq!(told("a\nb\nc\n", "a\nX\nc\n"), [" a", "-b", "+X", " c"]);
        assert_eq!(told("a\nb\n", "a\nb"), [" a", " b", "-"], "the last line break goes");
        let old: String = (0..400).map(|n| format!("line {n}\n")).collect();
        let new = old.replace("line 5\n", "").replace("line 300\n", "other\nand more\n");
        let change = change(Some(&old), &new);
        let of = |kind| {
            change
                .lines
                .iter()
                .filter(move |l| l.kind == kind)
                .map(|l| l.text.to_string())
        };
        assert_eq!(of(Kind::Out).collect::<Vec<_>>(), ["line 5", "line 300"]);
        assert_eq!(of(Kind::Put).collect::<Vec<_>>(), ["other", "and more"]);
        assert_eq!(change.says, "3 lines change. All the others stay as they are.");
        let skipped = change.lines.iter().map(|l| match l.kind {
            Kind::Skipped(n) => n,
            Kind::Same | Kind::Out => 1,
            _ => 0,
        });
        assert_eq!(skipped.sum::<usize>(), 400, "each old line is shown or counted");
    }

    #[test]
    fn a_text_that_is_changed_all_over_is_shown_whole_and_soon() {
        let old: String = (0..20_000).map(|n| format!("old {n}\n")).collect();
        let new = old.replace("old", "new");
        let started = std::time::Instant::now();
        let change = change(Some(&old), &new);
        assert!(
            started.elapsed() < std::time::Duration::from_secs(2),
            "{:?}",
            started.elapsed()
        );
        assert_eq!(change.lines.len(), 40_000);
    }

    #[test]
    fn nothing_of_a_line_is_cut_however_long_and_a_tab_can_be_told_from_spaces() {
        let long = "ü".repeat(5000);
        let all = numbered(&long);
        assert!(all.len() > 1 && all.iter().skip(1).all(|l| l.goes_on));
        assert_eq!(all.iter().map(|l| l.text.as_ref()).collect::<String>(), long);
        assert_ne!(numbered("a\tb"), numbered("a    b"));
        assert_eq!(numbered("a\n\nb\n").len(), 3, "an empty line is one too");
    }

    // Pasted somewhere else, the colours are gone and only the signs say what goes and what comes.
    #[test]
    fn what_is_copied_is_the_text_with_its_signs_and_tabs() {
        let text = format!("a\tb\n\n{}", "x".repeat(ROW_BYTES * 2 + 5));
        assert_eq!(plain(&numbered(&text)), text);
        let change = change(Some("same\n\told\n"), "same\n\tnew\n");
        assert_eq!(plain(&change.lines), " same\n-\told\n+\tnew");
    }
}
