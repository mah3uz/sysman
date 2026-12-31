use gpui::{App, Div, ParentElement, Styled, div};

use crate::ui::theme::{rem_px, theme};
use crate::ui::widgets::hairline;

/// The keys of a binding such as `ctrl-k`, as they are printed on a keyboard.
pub fn names(keys: &str) -> Vec<String> {
    // the last key may itself be a dash
    let (modifiers, key) = match keys.strip_suffix('-') {
        Some(rest) => (rest, "-"),
        None => keys.rsplit_once('-').unwrap_or(("", keys)),
    };
    let word = |key: &str| match key {
        "up" => "↑".into(),
        "down" => "↓".into(),
        "left" => "←".into(),
        "right" => "→".into(),
        "pageup" => "Page Up".into(),
        "pagedown" => "Page Down".into(),
        "escape" => "Esc".into(),
        key => {
            let mut chars = key.chars();
            let first = chars.next().map(|c| c.to_uppercase().to_string()).unwrap_or_default();
            first + chars.as_str()
        }
    };
    modifiers
        .split('-')
        .filter(|m| !m.is_empty())
        .chain([key])
        .map(word)
        .collect()
}

pub fn keys(keys: &str, cx: &App) -> Div {
    let t = theme(cx);
    div()
        .flex()
        .flex_row()
        .flex_shrink_0()
        .gap(rem_px(3.))
        .children(names(keys).into_iter().map(|name| {
            hairline(
                div()
                    .min_w(rem_px(18.))
                    .h(rem_px(17.))
                    .px(rem_px(5.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(rem_px(4.))
                    .bg(t.card)
                    .border_color(t.control_border)
                    .text_size(t.small_caption)
                    .text_color(t.text_secondary)
                    .child(name),
                t.hairline_width,
            )
        }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_are_named_as_on_the_keyboard() {
        assert_eq!(names("ctrl-k"), ["Ctrl", "K"]);
        assert_eq!(names("ctrl--"), ["Ctrl", "-"], "a dash is a key too");
        assert_eq!(names("alt-left"), ["Alt", "←"]);
        assert_eq!(names("pageup"), ["Page Up"]);
        assert_eq!(names("?"), ["?"]);
    }
}
