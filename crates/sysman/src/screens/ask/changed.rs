use gpui::{Context, Div, ParentElement, SharedString, Styled, div, prelude::FluentBuilder};
use gpui_kit_assets::IconName;

use super::answer::UNREAD;
use super::question::when;
use super::{AskScreen, Fold};
use crate::data::cause::{SinceYesterday, Told, told};
use crate::data::changes::{Change, Kind, Subject, Thing};
use crate::ui::context::{self, Link};
use crate::ui::shell::{Tab, navigate};
use crate::ui::theme::{rem_px, theme};
use crate::ui::views::View;
use crate::ui::widgets::answer::{bullet, headline, part};
use crate::ui::widgets::link_line::{glyph, link_line_with};
use crate::ui::widgets::mark::Tone;
use crate::ui::widgets::mark::ToneColour as _;
use crate::ui::widgets::panel::frame;
use crate::ui::widgets::text::{footnote_to_select, is_selecting, reading_to_select, to_select};
use gpui::StatefulInteractiveElement;

pub(super) const SHOWN: usize = 100;
pub(super) const FIRST: &str = "Look at these first";

pub fn title(c: &SinceYesterday) -> String {
    let Told { first, rest, settings } = told(c.changes.changes.iter());
    match first.len() + rest.len() {
        0 if settings == 0 => "Nothing changed since yesterday".into(),
        0 => "Only settings files changed since yesterday".into(),
        1 => "One change since yesterday".into(),
        n => format!("{n} changes since yesterday"),
    }
}

fn icon(kind: Kind) -> IconName {
    match kind {
        Kind::Package(_) => IconName::Blocks,
        Kind::Kernel | Kind::Firmware => IconName::Cpu,
        Kind::FileWritten | Kind::FileMovedOrPermissions => IconName::FileText,
        Kind::UnitEnabled | Kind::UnitMasked | Kind::UnitLinkRemoved => IconName::Layers,
        Kind::BeganFailing => IconName::CircleX,
        Kind::StoppedFailing => IconName::CircleCheck,
        Kind::DeviceAdded | Kind::DeviceLost => IconName::Usb,
        Kind::LinkSpeed | Kind::LinkLost => IconName::Network,
        Kind::Event(_) => IconName::Bell,
    }
}

/// The service it is about, else the log at that moment.
fn screen(c: &Change) -> (Tab, Link) {
    let unit = matches!(
        c.kind,
        Kind::UnitEnabled | Kind::UnitMasked | Kind::UnitLinkRemoved | Kind::BeganFailing | Kind::StoppedFailing
    );
    match c.touches.iter().find(|_| unit) {
        Some(Thing::Unit { name, user }) => {
            let (name, user) = (name.clone(), *user);
            (Tab::Services, context::Subject::Unit { name, user }.into())
        }
        _ => (Tab::Logs, Link::at(c.when.to_us)),
    }
}

fn subject(subject: Subject) -> &'static str {
    match subject {
        Subject::Packages => "Packages",
        Subject::Flatpak => "Flatpak programs",
        Subject::Snap => "Snap programs",
        Subject::Kernel => "Kernel",
        Subject::Devices => "Devices",
        Subject::Bluetooth => "Bluetooth",
        Subject::Displays => "Screens",
        Subject::SystemFiles => "System settings",
        Subject::UserFiles => "Your settings",
        Subject::UnitLinks => "Services that start by themselves",
        Subject::SystemUnits => "System services",
        Subject::UserUnits => "Your own services",
        Subject::Events => "Alerts and crashes",
    }
}

pub(super) fn says(change: &Change) -> String {
    match change.more {
        0 => change.says(),
        more => format!("{}, and {more} more", change.says()),
    }
}

/// A time that is only known to lie before one is not given as that one.
pub(super) fn by(change: &Change) -> &'static str {
    if change.when.to_us - change.when.from_us > 60_000_000 {
        "by "
    } else {
        ""
    }
}

pub(super) fn settings_said(settings: usize) -> Option<String> {
    match settings {
        0 => None,
        1 => Some("A settings file in your own folder was changed, most likely by a program itself.".into()),
        n => Some(format!(
            "{n} settings files in your own folder were changed, mostly by programs themselves."
        )),
    }
}

pub(super) fn rest_title(all: bool) -> &'static str {
    if all { "What changed" } else { "Everything else" }
}

pub(super) fn unread(c: &SinceYesterday) -> Vec<String> {
    let checked = c.changes.checked.iter();
    checked
        .filter_map(|check| Some(format!("{}: {}", subject(check.subject), check.unread.as_ref()?)))
        .collect()
}

impl AskScreen {
    pub(super) fn changes(&self, i: usize, c: &SinceYesterday, cx: &mut Context<Self>) -> Div {
        let Told { first, rest, settings } = told(c.changes.changes.iter());
        let (open, line) = self.fold(i, format!("Everything else ({})", rest.len()), Fold::MoreChanges, cx);
        let t = theme(cx);
        let row = |(n, change): (usize, &&Change), id: &'static str| {
            let (tab, link) = screen(change);
            let text: SharedString = says(change).into();
            let front = [glyph(icon(change.kind), t.text_secondary, cx)];
            link_line_with((id, n), front, text.clone(), to_select(text), cx)
                .on_click(move |_, window, cx| {
                    if !is_selecting(window, cx) {
                        navigate(tab, View::Main, link.clone(), cx);
                    }
                })
                .child(
                    footnote_to_select(format!("{}{}", by(change), when(change.when.to_us, c.now_us)), cx)
                        .flex_shrink_0()
                        .font_features(t.numbers.clone()),
                )
        };
        let lines = || div().flex().flex_col().gap(rem_px(2.)).mx(rem_px(-6.));
        let first_lines = first.iter().take(SHOWN).enumerate().map(|c| row(c, "ask-change"));
        let first_lines = (!first.is_empty()).then(|| part(FIRST, cx).child(lines().children(first_lines)));
        let settings = settings_said(settings).map(|text| bullet(text, cx));
        let hidden = rest.len().saturating_sub(SHOWN);
        let rest = (!rest.is_empty()).then(|| {
            let whole = lines().children(rest.iter().take(SHOWN).enumerate().map(|c| row(c, "ask-change-more")));
            let whole = part(rest_title(first.is_empty()), cx)
                .child(whole)
                .when(hidden > 0, |d| {
                    d.child(footnote_to_select(format!("And {hidden} more, in Logs."), cx))
                });
            // a short list needs no opening
            if first.len() + rest.len() <= 12 {
                return whole;
            }
            div()
                .flex()
                .flex_col()
                .gap(rem_px(8.))
                .child(line)
                .when(open, |d| d.child(whole))
        });
        let unread = unread(c);
        let note = "A fault that began after one of these may come from it. That alone does not prove it.";
        frame(cx)
            .child(headline(IconName::Calendar, Tone::Notice.colour(t), title(c), cx))
            .when(!c.changes.changes.is_empty(), |d| d.child(reading_to_select(note, cx)))
            .children(first_lines)
            .children(rest)
            .children(settings)
            .when(!unread.is_empty(), |d| {
                d.child(part(UNREAD, cx).children(unread.into_iter().map(|u| bullet(u, cx))))
            })
    }
}
