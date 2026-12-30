use std::path::PathBuf;

use gpui::{App, ClipboardItem, Context, IntoElement, WeakEntity, Window};
use gpui_component::button::Button;
use gpui_component::menu::{DropdownMenu, PopupMenuItem};
use gpui_component::notification::Notification;
use gpui_component::{Icon, Sizable, WindowExt};
use gpui_kit_assets::IconName;

fn downloads_dir() -> PathBuf {
    PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join("Downloads")
}

pub fn save_as<S: 'static>(name: String, text: String, window: &mut Window, cx: &mut Context<S>) {
    let dir = downloads_dir();
    let prompt = cx.prompt_for_new_path(&dir, Some(&name));
    cx.spawn_in(window, async move |_, cx| {
        let path = match prompt.await {
            Ok(Ok(Some(path))) => path,
            Ok(Ok(None)) => return,
            // No file chooser (no portal): save beside the user's other downloads instead.
            _ => dir.join(&name),
        };
        let result = path
            .parent()
            .map_or(Ok(()), std::fs::create_dir_all)
            .and_then(|()| std::fs::write(&path, text));
        let note = match result {
            Ok(()) => Notification::success(format!("Saved {}", path.display())),
            Err(e) => Notification::error(format!("Could not save {}: {e}", path.display())),
        };
        cx.update(|window, cx| window.push_notification(note, cx)).ok();
    })
    .detach();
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
    Button::new(id)
        .small()
        .icon(Icon::new(IconName::Share))
        .tooltip("Copy or save what is listed")
        .dropdown_menu_with_anchor(gpui::Anchor::TopRight, move |menu, _, _| {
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
