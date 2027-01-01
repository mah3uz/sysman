use std::path::Path;

use gpui::{App, Context, Div, IntoElement, ParentElement, SharedString, Styled, div, prelude::FluentBuilder};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::{Icon, Sizable};
use gpui_kit_assets::IconName;

use super::who;
use super::{FreeSpace, changed, colour, kind, size, way_icon};
use crate::data::diskmap::show_in_file_manager;
use crate::data::free_space::{Item, Way};
use crate::screens::processes::Icons;
use crate::ui::context::on_the_map;
use crate::ui::shell::navigate;
use crate::ui::theme::sizes::BODY;
use crate::ui::theme::{rem_px, theme};
use crate::ui::widgets::app_icon::{self, known_icon};
use crate::ui::widgets::button::named;
use crate::ui::widgets::callout::callout;
use crate::ui::widgets::inspector::{action, actions, fact, facts_card, section, sections, title};
use crate::ui::widgets::text::{footnote_said, said};

const LABEL: f32 = 7.25 * BODY;

/// A command or a path to take along.
fn to_copy(id: String, text: String, name: &'static str, cx: &App) -> Div {
    let t = theme(cx);
    let copied = text.clone();
    div()
        .flex()
        .flex_row()
        .items_start()
        .gap(rem_px(8.))
        .pl(rem_px(10.))
        .pr(rem_px(4.))
        .py(rem_px(5.))
        .rounded(t.card_radius)
        .bg(t.card)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .py(rem_px(2.))
                .font_family(t.mono.clone())
                .text_size(t.caption)
                .child(said(text)),
        )
        .child(
            named(Button::new(SharedString::from(id)), name)
                .ghost()
                .xsmall()
                .icon(Icon::new(IconName::Copy))
                .on_click(move |_, _, cx| {
                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(copied.clone()));
                }),
        )
}

fn places(path: &Path) -> Div {
    let (shown, mapped) = (path.to_path_buf(), path.to_path_buf());
    actions()
        .child(
            action("free-space-files", IconName::FolderOpen, "Show in file manager")
                .on_click(move |_, _, _| show_in_file_manager(&shown)),
        )
        .child(
            action("free-space-on-map", IconName::Map, "Show in Disk Map").on_click(move |_, _, cx| {
                let (tab, view, link) = on_the_map(mapped.clone());
                navigate(tab, view, link, cx);
            }),
        )
}

impl FreeSpace {
    pub(super) fn about(&self, item: &Item, cx: &Context<Self>) -> Div {
        let t = theme(cx);
        let (of, handling) = (kind(item.group), item.handling());
        let close = cx.entity().downgrade();
        let icon = Icon::new(of.icon)
            .size(rem_px(18.))
            .flex_shrink_0()
            .text_color(t.ink(colour(item.group, t)));
        let card = who(item).and_then(|who| known_icon(who, &Icons::index(cx), app_icon::TITLE));
        let head = title(
            card.unwrap_or_else(|| icon.into_any_element()),
            item.name.clone(),
            format!("{} · {}", size(item), of.name),
            move |_, cx| {
                close
                    .update(cx, |this, cx| {
                        this.details.update(cx, |s, cx| s.set_collapsed(true, cx))
                    })
                    .ok();
            },
            cx,
        );
        let warns = (!handling.warnings.is_empty()).then(|| {
            let text = handling.warnings.join(" ");
            callout(IconName::TriangleAlert, t.orange, "Before you tick it", text, cx)
        });
        let never = handling.blocked.clone().map(|why| {
            let title = "sysman can’t remove this";
            callout(IconName::CircleSlash, t.text_tertiary, title, why, cx)
        });
        let dates = [("Changed", item.newest), ("Oldest file", item.oldest)];
        let facts = facts_card(cx)
            .child(fact("What it is", item.what.clone(), LABEL, cx))
            .child(fact("If it goes", item.loses.clone(), LABEL, cx))
            .children(item.program.clone().map(|p| fact("Whose", p, LABEL, cx)))
            .children(
                dates
                    .into_iter()
                    .filter_map(|(label, at)| Some(fact(label, changed(at?), LABEL, cx))),
            )
            .children(
                item.unknown
                    .clone()
                    .map(|why| fact("Size", format!("{why}."), LABEL, cx)),
            );
        let by_hand = matches!(handling.way, Way::Command | Way::Program);
        let how = section(way_icon(item), "How it goes", cx)
            .when(handling.blocked.is_none(), |d| {
                d.child(footnote_said(handling.text.clone(), cx).text_color(t.text))
            })
            .children(
                handling
                    .command
                    .map(|line| to_copy("free-space-command".into(), line, "Copy the command", cx)),
            )
            .when(by_hand, |d| {
                d.child(footnote_said("Then choose Look again to see what came free.", cx))
            });
        let place = item.paths.first().map(|first| {
            section(IconName::Folder, "Where it is", cx)
                .children(item.paths.iter().enumerate().map(|(i, path)| {
                    to_copy(
                        format!("free-space-path-{i}"),
                        path.display().to_string(),
                        "Copy the path",
                        cx,
                    )
                }))
                .child(places(first))
        });
        let doubts = (!item.doubts.is_empty()).then(|| {
            section(IconName::TriangleAlert, "Why less may come free", cx)
                .children(item.doubts.iter().map(|d| footnote_said(d.text(), cx)))
        });
        sections()
            .child(head)
            .children(never)
            .children(warns)
            .child(facts)
            .child(how)
            .children(place)
            .children(doubts)
    }
}
