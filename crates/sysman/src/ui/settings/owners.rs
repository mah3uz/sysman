use std::path::{Path, PathBuf};

use gpui::{
    AnyElement, Context, Global, IntoElement, ParentElement, PathPromptOptions, SharedString, Styled, Task, Window,
    div, prelude::FluentBuilder,
};
use gpui_component::Disableable;

use super::{Settings, error_row, footnote, group, group_title, row, status_value};
use crate::charts::format::thousands;
use crate::data::asn::{self, Owners};
use crate::ui::theme::{rem_px, theme};
use crate::ui::widgets::button::button;

const NOTE: &str = "Connections can name the company or network an internet address belongs to, from a file on this \
                    machine. Choose ip2asn-combined.tsv.gz, which iptoasn.com gives away in the public domain; sysman \
                    does not download it, and no address leaves this machine. A file called network-owners.tsv.gz in \
                    ~/.local/share/sysman or /usr/share/sysman is found by itself.";

/// Set when another table of owners was chosen, for the views that show it.
pub struct NetworkOwners;

impl Global for NetworkOwners {}

#[derive(Default)]
pub(super) struct OwnerTable {
    path: Option<PathBuf>,
    read: Option<Result<usize, SharedString>>,
    _task: Option<Task<()>>,
    /// The page was opened for this group, which grows once the file is read.
    pub(super) reveal: bool,
}

impl Settings {
    pub(super) fn check_owners(&mut self, cx: &mut Context<Self>) {
        let checked = cx.background_executor().spawn(async {
            let path = asn::find();
            let read = path.as_deref().map(Owners::load);
            (path, read.map(|r| r.map(|table| table.ranges)))
        });
        self.owners._task = Some(cx.spawn(async move |this, cx| {
            let (path, read) = checked.await;
            this.update(cx, |this, cx| {
                (this.owners.path, this.owners.read) = (path, read.map(|r| r.map_err(SharedString::from)));
                this.owners._task = None;
                if std::mem::take(&mut this.owners.reveal) {
                    this.scroll.scroll_to_bottom();
                }
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    fn choose_owners(&mut self, path: Option<&Path>, cx: &mut Context<Self>) {
        asn::choose(path);
        self.check_owners(cx);
        cx.set_global(NetworkOwners);
    }

    fn ask_for_owners(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        let asked = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Choose".into()),
        });
        cx.spawn(async move |this, cx| {
            let failed = match asked.await {
                Ok(Ok(Some(paths))) => {
                    this.update(cx, |this, cx| {
                        this.choose_owners(paths.first().map(PathBuf::as_path), cx)
                    })
                    .ok();
                    return;
                }
                Ok(Err(e)) => format!("The file dialog did not open: {e:#}"),
                _ => return,
            };
            this.update(cx, |this, cx| {
                this.owners.read = Some(Err(failed.into()));
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub(super) fn owners_group(&self, cx: &mut Context<Self>) -> [AnyElement; 3] {
        let t = theme(cx);
        let table = &self.owners;
        let (text, tint) = match (&table.read, &table._task) {
            (_, Some(_)) => ("Reading…".into(), t.orange),
            (Some(Ok(ranges)), _) => (format!("{} ranges", thousands(*ranges as i64)), t.green),
            (Some(Err(_)), _) => ("Not usable".into(), t.red),
            (None, _) => ("No file".into(), t.text_tertiary),
        };
        let removable = asn::chosen().is_some();
        let controls = div()
            .flex()
            .flex_row()
            .flex_shrink_0()
            .items_center()
            .gap(rem_px(8.))
            .child(status_value(text.into(), tint, cx))
            .when(removable, |d| {
                d.child(
                    button("owners-forget", "Forget", cx)
                        .tooltip("Stop using this file. The file itself stays")
                        .on_click(cx.listener(|this, _, _, cx| this.choose_owners(None, cx))),
                )
            })
            .child(
                button("owners-choose", "Choose file…", cx)
                    .disabled(table._task.is_some())
                    .on_click(cx.listener(|this, _, window, cx| this.ask_for_owners(window, cx))),
            );
        let mut rows = vec![row("Network owners", controls, cx)];
        if let Some(Err(why)) = &table.read {
            let text = match &table.path {
                Some(path) => format!("{}: {why}", path.display()),
                None => why.to_string(),
            };
            rows.push(error_row(text.into(), cx));
        } else if let Some(path) = &table.path {
            let path = div()
                .px(rem_px(12.))
                .py(rem_px(7.))
                .text_size(t.caption)
                .text_color(t.text_secondary)
                .truncate()
                .child(path.display().to_string());
            rows.push(path.into_any_element());
        }
        [
            group_title("Names of networks", cx).into_any_element(),
            group(rows, cx).into_any_element(),
            footnote(NOTE, cx).into_any_element(),
        ]
    }
}
