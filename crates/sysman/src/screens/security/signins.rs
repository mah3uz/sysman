use std::collections::HashSet;

use gpui::{
    AnyElement, Context, InteractiveElement, IntoElement, ParentElement, StatefulInteractiveElement, Styled, div,
    prelude::FluentBuilder,
};

use super::Security;
use super::list::{Col, Key, Line, when};
use crate::charts::format::{duration, thousands};
use crate::data::connections::Network;
use crate::data::logs::{Part as Word, now_us, written};
use crate::data::security::sessions::Session;
use crate::data::security::{Field, Group, Outcome, Text};
use crate::ui::theme::sizes::BODY;
use crate::ui::theme::{rem_px, theme};
use crate::ui::widgets::hairline_bottom;
use crate::ui::widgets::mark::ToneColour as _;
use crate::ui::widgets::mark::{Tone, dot};
use crate::ui::widgets::panel::caption_label;
use crate::ui::widgets::rows::{ROW, cell, row};
use crate::ui::widgets::sidebar_list::more;
use crate::ui::widgets::text::footnote;

const FIRST_TOO: f32 = 740.;
const SCREEN_TOO: f32 = 52.5 * BODY;
const IDLE_TOO: f32 = 40. * BODY;
const SHORT: f32 = 600.;
const SHOWN: usize = 3;
const MOST: usize = 8;
const SECOND: u64 = 1_000_000;

pub fn cols(room: f32) -> Vec<Col> {
    let mut cols = vec![Col::User, Col::From, Col::How, Col::Result, Col::Count];
    if room >= FIRST_TOO {
        cols.push(Col::First);
    }
    cols.push(Col::Last);
    cols
}

/// Every computer the internet reaches has these. An address that also got in is kept apart, since that is not noise.
pub fn fold_internet(lines: Vec<Line>, groups: &[Group], open: bool) -> (Vec<Line>, Vec<Line>) {
    let got_in: HashSet<&Text> = groups
        .iter()
        .filter(|g| g.outcome == Outcome::Allowed)
        .filter_map(|g| g.get(Field::From))
        .collect();
    let folds = |l: &Line| {
        let stranger = l.groups.iter().all(|&i| groups[i].network == Some(Network::Internet));
        stranger && l.outcome != Outcome::Allowed && l.get(Field::From).is_none_or(|a| !got_in.contains(a))
    };
    let (mut inside, mut rest): (Vec<Line>, Vec<Line>) = lines.into_iter().partition(folds);
    if inside.len() < 2 {
        rest.append(&mut inside);
        return (rest, vec![]);
    }
    let addresses: HashSet<&Text> = inside.iter().filter_map(|l| l.get(Field::From)).collect();
    let from = format!(
        "{} on the internet",
        plural(addresses.len() as u64, "address", "addresses")
    );
    let users: HashSet<&Text> = inside.iter().filter_map(|l| l.get(Field::User)).collect();
    let user = match users.len() {
        1 => users.into_iter().next().cloned(),
        _ => Some("Several users".into()),
    };
    let ways: HashSet<&Text> = inside.iter().filter_map(|l| l.get(Field::How)).collect();
    let how = match ways.len() {
        1 => ways.into_iter().next().cloned(),
        _ if ways.iter().all(|h| h.starts_with("SSH")) => Some("SSH".into()),
        _ => Some("Several ways".into()),
    };
    let mut values: Vec<(Field, Text)> = vec![(Field::From, from.into()), (Field::Result, "Did not get in".into())];
    values.extend(user.map(|u| (Field::User, u)));
    values.extend(how.map(|h| (Field::How, h)));
    rest.push(Line {
        key: Key::Internet,
        outcome: Outcome::Failed,
        values,
        open: Some(open),
        depth: 0,
        count: inside.iter().map(|l| l.count).sum(),
        wrong: 0,
        after: 0,
        first_us: inside.iter().map(|l| l.first_us).min().unwrap_or(0),
        last_us: inside.iter().map(|l| l.last_us).max().unwrap_or(0),
        groups: inside.iter().flat_map(|l| l.groups.clone()).collect(),
    });
    inside.iter_mut().for_each(|l| l.depth = 1);
    (rest, if open { inside } else { vec![] })
}

pub fn internet_query(line: &Line) -> String {
    let word = |not, part: Word, value: &str| written(not, &part, value);
    let ssh = line.get(Field::How).is_some_and(|h| h.starts_with("SSH"));
    let wrote = if ssh {
        ["sshd", "sshd-session", "sshd-auth"]
            .map(|s| word(false, Word::Key("source"), s))
            .join(" ")
    } else {
        [
            word(false, Word::Key("cat"), "signins"),
            word(false, Word::Text, "from"),
        ]
        .join(" ")
    };
    format!("{wrote} {}", word(true, Word::Text, "Accepted"))
}

pub fn plural(n: u64, one: &str, many: &str) -> String {
    format!("{} {}", thousands(n as i64), if n == 1 { one } else { many })
}

pub fn place(s: &Session) -> String {
    match (&s.remote, s.is_remote) {
        (Some(host), _) => host.clone(),
        (None, true) => "Another computer".into(),
        (None, false) => "This computer".into(),
    }
}

pub fn idle(s: &Session) -> String {
    match s.idle_since_us {
        Some(at) => format!("idle {}", duration(now_us().saturating_sub(at) / SECOND)),
        None if s.locked => "locked".into(),
        None => "in use".into(),
    }
}

pub fn screen(s: &Session) -> String {
    let words = [&s.desktop, &s.kind, &s.tty];
    let words = words
        .into_iter()
        .filter(|w| !w.is_empty() && !["unspecified", "tty"].contains(&w.as_str()));
    words.map(String::as_str).collect::<Vec<_>>().join(" · ")
}

impl Security {
    pub(super) fn now(&self, (room, height): (f32, f32), cx: &Context<Self>) -> impl IntoElement + use<> {
        let t = theme(cx);
        let body: Vec<AnyElement> = match &self.sessions {
            None => vec![line(footnote("Reading who is signed in…", cx))],
            Some(Err(why)) => vec![line(footnote(
                format!("Not known: this system's login service (logind) did not answer: {why}"),
                cx,
            ))],
            Some(Ok(none)) if none.is_empty() => vec![line(footnote("Nobody, as far as logind knows", cx))],
            Some(Ok(all)) => {
                let few = if height < SHORT { 1 } else { SHOWN };
                let shown = if self.all_sessions { all.len() } else { few };
                let rest = all.len().saturating_sub(shown);
                let rows = all
                    .iter()
                    .take(shown)
                    .map(|s| self.session_row(s, room, cx).into_any_element());
                let toggle = (all.len() > few).then(|| {
                    let text = match rest {
                        0 => "Show fewer".to_owned(),
                        n => format!("Show {n} more"),
                    };
                    more("security-more-sessions", text, cx)
                        .pl(rem_px(14.))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.all_sessions = !this.all_sessions;
                            cx.notify();
                        }))
                        .into_any_element()
                });
                rows.chain(toggle).collect()
            }
        };
        hairline_bottom(div().flex().flex_col().flex_shrink_0().pt(rem_px(8.)).pb(rem_px(6.)), t)
            .child(
                div()
                    .px(rem_px(14.))
                    .pb(rem_px(3.))
                    .child(caption_label("Signed in now", cx)),
            )
            .child(
                div()
                    .id("security-now")
                    .flex()
                    .flex_col()
                    .max_h(rem_px(ROW * MOST as f32))
                    .overflow_y_scroll()
                    .text_size(t.body)
                    .font_features(t.numbers.clone())
                    .children(body),
            )
    }

    fn session_row(&self, s: &Session, room: f32, cx: &Context<Self>) -> impl IntoElement + use<> {
        let t = theme(cx);
        let key = Key::Session(s.id.clone());
        let selected = self.selected(cx) == Some(key.clone());
        let used = if s.idle_since_us.is_some() || s.locked {
            Tone::Quiet
        } else {
            Tone::Good
        };
        row(format!("session-{}", s.id), selected, cx)
            .aria_label(format!(
                "{}, session {}{}",
                s.user,
                s.id,
                if s.locked { ", locked" } else { "" }
            ))
            .flex_shrink_0()
            .child(dot(used.colour(t), 6.))
            .child(
                cell(s.user.clone(), 8.25 * BODY, cx)
                    .truncate()
                    .text_color(t.text)
                    .font_weight(t.weight_medium),
            )
            .child(div().flex_1().min_w_0().truncate().child(place(s)))
            .when(room >= SCREEN_TOO, |d| {
                d.child(cell(screen(s), 12.75 * BODY, cx).truncate())
            })
            .when(room >= IDLE_TOO, |d| {
                d.child(cell(format!("since {}", when(s.since_us)), 11.25 * BODY, cx).truncate())
            })
            .when(room >= IDLE_TOO, |d| d.child(cell(idle(s), 8.25 * BODY, cx).truncate()))
            .when(!selected, |d| {
                d.on_click(cx.listener(move |this, _, window, cx| {
                    this.select(Some(key.clone()), cx);
                    this.keys.focus(window, cx);
                }))
            })
            .when(selected, |d| {
                d.on_click(cx.listener(|this, _, _, cx| this.select(None, cx)))
            })
    }

    pub(super) fn found_session(&self, id: &str) -> Option<&Session> {
        self.sessions.as_ref()?.as_ref().ok()?.iter().find(|s| s.id == id)
    }
}

fn line(text: gpui::Div) -> AnyElement {
    text.px(rem_px(14.)).py(rem_px(2.)).into_any_element()
}
