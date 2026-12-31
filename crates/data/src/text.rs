use journal::files::text::clean_str;
use serde::{Deserialize, Serialize};

pub const TEXT_MAX: usize = 64 * 1024;

/// Someone else's words: bounded, and with nothing in them that a terminal acts on or that reorders the text.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(from = "String")]
pub struct Text(String);

impl From<String> for Text {
    fn from(text: String) -> Self {
        Self::with_note(&text, None)
    }
}

impl Text {
    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn of(text: &str) -> Option<Self> {
        Some(Self::from(text.to_owned())).filter(|t| !t.0.is_empty())
    }

    pub fn with_note(text: &str, note: Option<&str>) -> Self {
        let cut = cut();
        let note = if text.len() > TEXT_MAX {
            Some(cut.as_str())
        } else {
            note
        };
        let note = note.map(|n| format!("\n[{n}]")).unwrap_or_default();
        let text = &text[..text.floor_char_boundary(TEXT_MAX - note.len())];
        let lines: Vec<String> = text.split('\n').map(clean_str).collect();
        let mut text = lines.join("\n");
        text.retain(|c| !invisible(c));
        let text = text.trim();
        Self(if text.is_empty() {
            String::new()
        } else {
            format!("{text}{note}")
        })
    }
}

/// Shows nothing, or reorders what is around it; a language model may still read it.
pub fn invisible(c: char) -> bool {
    matches!(
        c,
        '\u{ad}'
            | '\u{61c}'
            | '\u{115f}'
            | '\u{1160}'
            | '\u{17b4}'
            | '\u{17b5}'
            | '\u{180e}'
            | '\u{200b}'..='\u{200f}'
            | '\u{202a}'..='\u{202e}'
            | '\u{2060}'..='\u{206f}'
            | '\u{3164}'
            | '\u{feff}'
            | '\u{ffa0}'
            | '\u{e0000}'..='\u{e007f}'
    )
}

pub fn cut() -> String {
    format!("Only the first {} KB were taken.", TEXT_MAX / 1024)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_that_a_person_cannot_see_is_kept() {
        let hidden = "a\u{ad}\u{61c}\u{115f}\u{180e}\u{200b}\u{202e}\u{2062}\u{3164}\u{feff}\u{e0041}\u{e007f}b";
        assert_eq!(Text::from(hidden.to_owned()).as_str(), "ab");
    }
}
