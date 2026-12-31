use std::path::{Path, PathBuf};

use gpui::{
    App, ClickEvent, ClipboardItem, Div, Entity, InteractiveElement, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, Window, div, prelude::FluentBuilder, relative,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::notification::Notification;
use gpui_component::{Disableable, Icon, Sizable, WindowExt};
use gpui_kit_assets::IconName;

use super::who::WhoUses;
use crate::data::diskmap;
use crate::ui::theme::{rem_px, theme};
use crate::ui::widgets::confirm::Confirm;
use crate::ui::widgets::hairline_top;
use crate::ui::widgets::inspector::action;
use crate::ui::widgets::text::{footnote, mono};

const WHO_MAX: f32 = 220.;

pub(crate) fn strip(cx: &App) -> Div {
    hairline_top(
        div()
            .flex()
            .flex_row()
            .items_center()
            .flex_shrink_0()
            .gap(rem_px(12.))
            .h(rem_px(54.))
            .px(rem_px(14.)),
        theme(cx),
    )
}

pub(crate) fn told(name: SharedString, facts: String, below: impl IntoElement, cx: &App) -> Div {
    let t = theme(cx);
    div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .gap(rem_px(1.))
        .child(
            div()
                .flex()
                .flex_row()
                .items_baseline()
                .gap(rem_px(10.))
                .child(
                    div()
                        .flex_shrink_0()
                        .max_w(relative(0.5))
                        .truncate()
                        .text_size(t.panel_title)
                        .font_weight(t.weight_semibold)
                        .child(name),
                )
                .child(
                    footnote(facts, cx)
                        .min_w_0()
                        .truncate()
                        .font_features(t.numbers.clone()),
                ),
        )
        .child(below)
}

pub(crate) fn place(shown: String, cx: &App) -> Div {
    let copied = shown.clone();
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(rem_px(4.))
        .text_color(theme(cx).text_secondary)
        .child(mono(shown, cx).min_w_0().truncate())
        .child(
            Button::new("item-copy")
                .ghost()
                .xsmall()
                .icon(Icon::new(IconName::Copy))
                .map(|b| crate::ui::widgets::button::named(b, "Copy path"))
                .on_click(move |_, _, cx| cx.write_to_clipboard(ClipboardItem::new_string(copied.clone()))),
        )
}

pub(crate) fn button(
    narrow: bool,
    key: &'static str,
    icon: IconName,
    label: &'static str,
    tooltip: &'static str,
) -> Button {
    if narrow {
        Button::new(key)
            .ghost()
            .small()
            .icon(Icon::new(icon))
            .map(|b| crate::ui::widgets::button::named(b, label))
    } else {
        action(key, icon, label).tooltip(tooltip)
    }
}

pub(crate) struct Actions {
    pub path: PathBuf,
    /// Several small files that stand as one, which only their folder can be opened for.
    pub fold: bool,
    pub narrow: bool,
    pub trash: Result<&'static str, &'static str>,
    pub further: Vec<Button>,
}

impl Actions {
    pub fn draw(
        self,
        on_who: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
        on_trash: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Div {
        let Self {
            path,
            fold,
            narrow,
            trash,
            further,
        } = self;
        let button = |key, icon, label, tooltip| button(narrow, key, icon, label, tooltip);
        let (opened, revealed) = (path.clone(), path);
        let refused = trash.is_err();
        let why = trash.unwrap_or_else(|why| why);
        div()
            .flex()
            .flex_row()
            .flex_shrink_0()
            .items_center()
            .gap(rem_px(4.))
            .when(!fold, |d| {
                d.child(
                    button(
                        "item-open",
                        IconName::ExternalLink,
                        "Open",
                        "Open with the default application",
                    )
                    .on_click(move |_, window, cx| open(&opened, window, cx)),
                )
            })
            .child(
                button(
                    "item-show",
                    IconName::FolderOpen,
                    "Show in file manager",
                    "Show where it is",
                )
                .on_click(move |_, _, _| diskmap::show_in_file_manager(&revealed)),
            )
            .children(further)
            .when(!fold, |d| {
                d.child(
                    button(
                        "item-who",
                        IconName::AppWindow,
                        "Who uses this…",
                        "Find the programs that have it open",
                    )
                    .on_click(on_who),
                )
            })
            .child(
                button("item-trash", IconName::Trash, "Move to Trash", why)
                    .disabled(refused)
                    .tab_stop(!refused)
                    .on_click(on_trash),
            )
    }
}

pub(crate) fn open(path: &Path, window: &mut Window, cx: &mut App) {
    if let Err(e) = diskmap::open(path) {
        window.push_notification(Notification::error(format!("Could not run xdg-open: {e}")), cx);
    }
}

pub(crate) fn who_panel(
    who: Entity<WhoUses>,
    on_close: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    cx: &App,
) -> Div {
    let panel = div().flex_shrink_0().flex().flex_row().items_start().gap(rem_px(12.));
    hairline_top(panel, theme(cx))
        .p(rem_px(14.))
        .child(
            div()
                .id("item-who-answer")
                .flex_1()
                .min_w_0()
                .max_h(rem_px(WHO_MAX))
                .overflow_y_scroll()
                .child(who),
        )
        .child(
            Button::new("item-who-close")
                .ghost()
                .xsmall()
                .icon(Icon::new(IconName::X))
                .map(|b| crate::ui::widgets::button::named(b, "Close"))
                .on_click(on_close),
        )
}

pub(crate) fn ask_trash(
    name: &str,
    detail: &str,
    on_ok: impl Fn(&mut Window, &mut App) + 'static,
    window: &mut Window,
    cx: &mut App,
) {
    let explain = format!(
        "{detail}. It goes to the Trash in your home folder, where you can restore it until the Trash is emptied; \
         the space is freed only then."
    );
    Confirm {
        title: format!("Move “{name}” to the Trash?").into(),
        explain: explain.into(),
        action: "Move to Trash",
        danger: true,
    }
    .ask(on_ok, window, cx);
}

pub(crate) fn trash(path: &Path, name: &str, window: &mut Window, cx: &mut App) -> bool {
    let moved = diskmap::trash(path);
    let told = match &moved {
        Ok(_) => Notification::success(format!("Moved “{name}” to the Trash")),
        Err(e) => Notification::error(format!("Could not move “{name}” to the Trash: {e}")),
    };
    window.push_notification(told, cx);
    moved.is_ok()
}
