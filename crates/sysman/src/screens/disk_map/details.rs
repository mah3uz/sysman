use std::sync::Arc;

use gpui::{
    App, ClipboardItem, Context, InteractiveElement, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, div, prelude::FluentBuilder, px, relative,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::notification::Notification;
use gpui_component::{Disableable, Icon, Sizable, WindowExt};
use gpui_kit_assets::IconName;

use super::kinds::kind_colour;
use super::{DiskMap, Mode, compact, modified_text, now_s, share};
use crate::charts::format::bytes;
use crate::data::diskmap::{self, DIR, FOLD, HARD_LINK, Kind, OTHER_FS, ROOT, SYMLINK, Tree, UNREADABLE};
use crate::screens::free_space::known;
use crate::ui::context::find_in;
use crate::ui::shell::navigate;
use crate::ui::theme::{rem_px, theme};
use crate::ui::widgets::folder::folder;

fn chip(text: impl Into<SharedString>, cx: &App) -> gpui::Div {
    let t = theme(cx);
    div()
        .px(rem_px(6.))
        .py(px(1.))
        .rounded_full()
        .text_size(t.small_caption)
        .bg(t.text.opacity(0.08))
        .text_color(t.text_secondary)
        .child(text.into())
}

pub(super) const BADGES: [(u8, &str); 5] = [
    (FOLD, "Small files folded together"),
    (HARD_LINK, "Hard link (counted elsewhere)"),
    (SYMLINK, "Symbolic link"),
    (UNREADABLE, "Not permitted to read"),
    (OTHER_FS, "Another filesystem"),
];

impl DiskMap {
    pub(super) fn rail(&self, tree: &Arc<Tree>, id: u32, cx: &Context<Self>) -> impl IntoElement {
        let t = theme(cx);
        div()
            .id("disk-map-rail")
            .size_full()
            .overflow_y_scroll()
            .border_l(t.hairline_width)
            .border_color(t.hairline)
            .p(rem_px(14.))
            .child(self.details(tree, id, cx))
    }

    fn details(&self, tree: &Arc<Tree>, id: u32, cx: &Context<Self>) -> impl IntoElement {
        let t = theme(cx);
        let n = tree.node(id);
        let fold = n.is(FOLD);
        let dir = n.is(DIR);
        let path = if fold { tree.path(n.parent) } else { tree.path(id) };
        let path_text = path.display().to_string();
        let name = if id == ROOT {
            path_text.clone()
        } else {
            tree.name(id).to_string()
        };
        let kind_label = if dir { "Folder" } else { n.kind.label() };
        let colour = if dir {
            kind_colour(Kind::Folder)
        } else {
            kind_colour(n.kind)
        };
        let parent_bytes = if id == ROOT { 0 } else { tree.node(n.parent).bytes };
        let now = now_s();
        let fact = |label: &'static str, value: String| {
            div()
                .flex()
                .flex_row()
                .text_size(t.caption)
                .child(div().flex_1().text_color(t.text_secondary).child(label))
                .child(div().font_features(t.numbers.clone()).child(value))
        };
        let mut badges = Vec::new();
        for (flag, text) in BADGES {
            if n.is(flag) {
                badges.push(chip(text, cx));
            }
        }
        let note = if n.is(UNREADABLE) {
            Some("Your account may not list this folder, so its contents are not counted.")
        } else if n.is(OTHER_FS) {
            Some(
                "Another filesystem is mounted here. Its contents are not part of this scan; pick it from the volume menu.",
            )
        } else {
            None
        };
        let open_path = path.clone();
        let show_path = path.clone();
        let who_path = path.clone();
        let find_path = path.clone();
        let copy_text = path_text.clone();
        let refusal = self.refusal;
        let top: Vec<u32> = if dir && !fold {
            n.children.iter().copied().take(8).collect()
        } else {
            Vec::new()
        };
        let own = n.bytes.max(1);
        div()
            .flex()
            .flex_col()
            .gap(rem_px(14.))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_start()
                    .gap(rem_px(10.))
                    .child(if dir {
                        folder(Some(colour), 36.).into_any_element()
                    } else {
                        div()
                            .size(rem_px(36.))
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(rem_px(8.))
                            .bg(colour.opacity(0.18))
                            .child(Icon::new(IconName::File).size(rem_px(20.)).text_color(colour))
                            .into_any_element()
                    })
                    .child(
                        div()
                            .flex_1()
                            .flex()
                            .flex_col()
                            .min_w_0()
                            .gap(px(2.))
                            .child(
                                div()
                                    .text_size(t.panel_title)
                                    .font_weight(t.weight_semibold)
                                    .child(name),
                            )
                            .child(
                                div()
                                    .text_size(t.caption)
                                    .text_color(t.text_secondary)
                                    .child(kind_label),
                            ),
                    )
                    .child(
                        Button::new("disk-map-close")
                            .ghost()
                            .xsmall()
                            .icon(Icon::new(IconName::X))
                            .map(|b| crate::ui::widgets::button::named(b, "Close (Escape)"))
                            .on_click(cx.listener(|this, _, _, cx| this.select(None, cx))),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_start()
                    .gap(rem_px(6.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .font_family(t.mono.clone())
                            .text_size(rem_px(12.))
                            .text_color(t.text_secondary)
                            .child(path_text),
                    )
                    .child(
                        Button::new("disk-map-copy")
                            .ghost()
                            .xsmall()
                            .icon(Icon::new(IconName::Copy))
                            .map(|b| crate::ui::widgets::button::named(b, "Copy path"))
                            .on_click(move |_, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(copy_text.clone()))
                            }),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(rem_px(6.))
                    .child(fact("Size", bytes(n.bytes as f64)))
                    .when(dir || fold, |d| {
                        d.child(fact("Items", compact(n.items.saturating_sub(u64::from(dir)))))
                    })
                    .child(fact("Share of scan", share(n.bytes, tree.node(ROOT).bytes)))
                    .when(id != ROOT, |d| {
                        d.child(fact("Share of parent", share(n.bytes, parent_bytes)))
                    })
                    .child(fact("Modified", modified_text(n.modified, now))),
            )
            .when(!badges.is_empty(), |d| {
                d.child(div().flex().flex_row().flex_wrap().gap(rem_px(5.)).children(badges))
            })
            .children(known::at(&path, cx).filter(|_| !fold).map(|known| {
                let line = known.line(&path, cx).flex_wrap();
                line.children(known.tick(cx))
            }))
            .when_some(note, |d, note| {
                d.child(div().text_size(t.caption).text_color(t.text_secondary).child(note))
            })
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(rem_px(8.))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .flex_wrap()
                            .gap(rem_px(8.))
                            .when(!fold, |d| {
                                d.child(
                                    Button::new("disk-map-open")
                                        .outline()
                                        .small()
                                        .icon(Icon::new(IconName::ExternalLink))
                                        .label("Open")
                                        .tooltip("Open with the default application")
                                        .on_click(move |_, window, cx| {
                                            if let Err(e) = diskmap::open(&open_path) {
                                                window.push_notification(
                                                    Notification::error(format!("Could not run xdg-open: {e}")),
                                                    cx,
                                                );
                                            }
                                        }),
                                )
                            })
                            .child(
                                Button::new("disk-map-show")
                                    .outline()
                                    .small()
                                    .icon(Icon::new(IconName::FolderOpen))
                                    .label("Show in file manager")
                                    .on_click(move |_, _, _| diskmap::show_in_file_manager(&show_path)),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .flex_wrap()
                            .gap(rem_px(8.))
                            .when(self.mode == Mode::Blocks && tree.openable(id) && self.zoom != id, |d| {
                                d.child(
                                    Button::new("disk-map-zoom")
                                        .outline()
                                        .small()
                                        .icon(Icon::new(IconName::Map))
                                        .label("Open in Blocks")
                                        .on_click(cx.listener(move |this, _, _, cx| this.zoom_to(id, cx))),
                                )
                            })
                            .when(dir, |d| {
                                d.child(
                                    Button::new("disk-map-find")
                                        .outline()
                                        .small()
                                        .icon(Icon::new(IconName::Search))
                                        .label("Find in this folder")
                                        .on_click(move |_, _, cx| {
                                            let (tab, view, link) = find_in(find_path.clone());
                                            navigate(tab, view, link, cx);
                                        }),
                                )
                            })
                            .when(self.mode != Mode::Blocks, |d| {
                                d.child(
                                    Button::new("disk-map-reveal")
                                        .outline()
                                        .small()
                                        .icon(Icon::new(IconName::Map))
                                        .label("Show in Map")
                                        .on_click(cx.listener(move |this, _, _, cx| this.reveal(id, cx))),
                                )
                            })
                            .when(!fold, |d| {
                                d.child(
                                    Button::new("disk-map-who")
                                        .outline()
                                        .small()
                                        .icon(Icon::new(IconName::AppWindow))
                                        .label("Who uses this…")
                                        .on_click(
                                            cx.listener(move |this, _, _, cx| this.ask_who(who_path.clone(), cx)),
                                        ),
                                )
                            })
                            .child(
                                Button::new("disk-map-trash")
                                    .outline()
                                    .small()
                                    .icon(Icon::new(IconName::Trash))
                                    .label("Move to Trash")
                                    .disabled(refusal.is_some())
                                    .on_click(cx.listener(move |this, _, window, cx| this.ask_trash(id, window, cx))),
                            ),
                    )
                    .when_some(refusal, |d, why| {
                        d.child(div().text_size(t.small_caption).text_color(t.text_tertiary).child(why))
                    }),
            )
            .children(self.who.clone())
            .when(!top.is_empty(), |d| {
                d.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(rem_px(6.))
                        .child(
                            div()
                                .text_size(t.small_caption)
                                .font_weight(t.weight_semibold)
                                .text_color(t.text_tertiary)
                                .child("TOP CONTENTS"),
                        )
                        .children(top.into_iter().map(|c| {
                            let child = tree.node(c);
                            let color = if child.is(DIR) {
                                kind_colour(Kind::Folder)
                            } else {
                                kind_colour(child.kind)
                            };
                            div()
                                .id(("disk-map-top", c as usize))
                                .flex()
                                .flex_col()
                                .gap(px(3.))
                                .rounded(px(4.))
                                .hover(|d| d.bg(t.card_hover))
                                .child(
                                    div()
                                        .flex()
                                        .flex_row()
                                        .gap(rem_px(6.))
                                        .text_size(t.caption)
                                        .child(
                                            div()
                                                .flex_1()
                                                .min_w_0()
                                                .overflow_hidden()
                                                .text_ellipsis()
                                                .whitespace_nowrap()
                                                .child(tree.name(c).to_string()),
                                        )
                                        .child(
                                            div()
                                                .text_color(t.text_secondary)
                                                .font_features(t.numbers.clone())
                                                .child(bytes(child.bytes as f64)),
                                        ),
                                )
                                .child(
                                    div().h(px(3.)).rounded_full().bg(t.text.opacity(0.08)).child(
                                        div()
                                            .h_full()
                                            .rounded_full()
                                            .bg(color)
                                            .w(relative((child.bytes as f64 / own as f64) as f32)),
                                    ),
                                )
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.select(Some(c), cx);
                                }))
                        })),
                )
            })
    }
}
