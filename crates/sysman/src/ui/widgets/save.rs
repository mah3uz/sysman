use std::path::PathBuf;

use gpui::{Context, Window};
use gpui_component::WindowExt;
use gpui_component::notification::Notification;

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
