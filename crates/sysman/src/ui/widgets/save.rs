use std::path::{Path, PathBuf};

use gpui::{App, ClipboardItem, Context, IntoElement, Task, WeakEntity, Window};
use gpui_component::button::Button;
use gpui_component::menu::{DropdownMenu, PopupMenuItem};
use gpui_component::notification::Notification;
use gpui_component::{Icon, Sizable, WindowExt};
use gpui_kit_assets::IconName;

use crate::data::draft;
use crate::ui::widgets::button::named;

fn downloads_dir() -> PathBuf {
    PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join("Downloads")
}

/// A name nothing has yet, for where no one is asked about writing over a file.
fn free(path: PathBuf) -> PathBuf {
    let (stem, ext) = (path.file_stem(), path.extension());
    let [stem, ext] = [stem, ext].map(|s| s.unwrap_or_default().to_string_lossy().into_owned());
    let numbered = (2..).map(|n| path.with_file_name(format!("{stem}-{n}.{ext}")));
    std::iter::once(path.clone())
        .chain(numbered)
        .find(|p| !p.exists())
        .unwrap_or(path)
}

/// Where to save a file; `None` when the user thought better of it.
pub fn ask_path(name: &str, cx: &mut App) -> Task<Option<PathBuf>> {
    let dir = downloads_dir();
    let prompt = cx.prompt_for_new_path(&dir, Some(name));
    let name = name.to_string();
    cx.spawn(async move |_| match prompt.await {
        Ok(Ok(path)) => path,
        // No file chooser (no portal): save beside the user's other downloads instead.
        _ => Some(free(dir.join(name))),
    })
}

pub fn saved_note(path: &Path, what: &str, result: Result<(), String>) -> Notification {
    match result {
        Ok(()) => Notification::success(format!("Saved {what}{}", path.display())),
        Err(why) => Notification::error(format!("Could not save {}: {why}. No file was left.", path.display())),
    }
}

/// Only the user may read the file, and it gets its name once all of it is written.
pub fn save_as<S: 'static>(name: String, text: String, window: &mut Window, cx: &mut Context<S>) {
    let asked = ask_path(&name, cx);
    cx.spawn_in(window, async move |_, cx| {
        let Some(path) = asked.await else { return };
        let to = path.clone();
        let write = cx.background_executor().spawn(async move { draft::write(&to, &text) });
        let result = write.await.map_err(|e| draft::why(&e));
        cx.update(|window, cx| window.push_notification(saved_note(&path, "", result), cx))
            .ok();
    })
    .detach();
}

pub fn share_button(id: &'static str) -> Button {
    named(Button::new(id), "Copy or save what is listed")
        .small()
        .icon(Icon::new(IconName::Share))
}

/// A spreadsheet must not run a cell as a formula, and quotes inside a cell are doubled.
pub fn csv_cell(text: &str) -> String {
    let guarded = if text.starts_with(['=', '+', '-', '@', '\t', '\r']) {
        format!("'{text}")
    } else {
        text.to_string()
    };
    format!("\"{}\"", guarded.replace('"', "\"\""))
}

pub struct Export {
    pub head: &'static [&'static str],
    pub rows: Vec<Vec<String>>,
}

impl Export {
    pub fn tabbed(&self) -> String {
        tabbed(self.head, &self.rows)
    }

    pub fn csv(&self) -> String {
        let mut out = self.head.join(",") + "\n";
        for row in &self.rows {
            let cells: Vec<String> = row.iter().map(|c| csv_cell(c)).collect();
            out.push_str(&cells.join(","));
            out.push('\n');
        }
        out
    }
}

pub fn tabbed(head: &[&str], rows: &[Vec<String>]) -> String {
    std::iter::once(head.join("\t"))
        .chain(rows.iter().map(|r| r.join("\t")))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Copies or saves what a screen lists; `make` gives the file's name and its rows.
pub fn export_button<S: 'static>(
    id: &'static str,
    screen: WeakEntity<S>,
    make: fn(&S, &App) -> (String, Export),
) -> impl IntoElement {
    share_button(id).dropdown_menu_with_anchor(gpui::Anchor::TopRight, move |menu, _, _| {
        let (copy, save) = (screen.clone(), screen.clone());
        menu.item(PopupMenuItem::new("Copy the list").on_click(move |_, _, cx| {
            copy.update(cx, |this, cx| {
                let text = make(this, cx).1.tabbed();
                cx.write_to_clipboard(ClipboardItem::new_string(text));
            })
            .ok();
        }))
        .item(PopupMenuItem::new("Save as CSV…").on_click(move |_, window, cx| {
            save.update(cx, |this, cx| {
                let (name, export) = make(this, cx);
                save_as(name, export.csv(), window, cx);
            })
            .ok();
        }))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_that_is_there_is_not_written_over_unasked() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("logs.txt");
        assert_eq!(free(path.clone()), path);
        std::fs::write(&path, "older").unwrap();
        assert_eq!(free(path.clone()), dir.path().join("logs-2.txt"));
    }

    #[test]
    fn a_cell_that_a_spreadsheet_would_run_is_only_text() {
        assert_eq!(
            csv_cell("=HYPERLINK(\"http://x\")"),
            "\"'=HYPERLINK(\"\"http://x\"\")\""
        );
        assert_eq!(csv_cell("plain"), "\"plain\"");
    }
}
