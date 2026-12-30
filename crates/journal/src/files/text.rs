/// Plain text of a line: no colour codes, no control characters, and of a line drawn over itself what was drawn last.
pub fn clean(bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(bytes);
    clean_str(&text)
}

pub fn clean_str(text: &str) -> String {
    let text = text.trim_end_matches('\r');
    if !text.chars().any(|c| c.is_control() && c != '\t') {
        return text.to_string();
    }
    let text = text.rsplit('\r').next().unwrap_or(text);
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\u{1b}' => match chars.next() {
                Some('[') => while chars.next().is_some_and(|c| !('@'..='~').contains(&c)) {},
                Some(']' | 'P' | '_' | '^') => {
                    while let Some(c) = chars.next() {
                        if c == '\u{7}' || (c == '\u{1b}' && chars.next_if_eq(&'\\').is_some()) {
                            break;
                        }
                    }
                }
                Some('(' | ')') => {
                    chars.next();
                }
                _ => {}
            },
            '\u{9b}' => while chars.next().is_some_and(|c| !('@'..='~').contains(&c)) {},
            c if c.is_control() && c != '\t' => {}
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_a_terminal_would_act_on_is_removed() {
        assert_eq!(clean(b"\x1b[1;31mred\x1b[0m\tplain\x07"), "red\tplain");
        assert_eq!(clean(b"\x1b]0;title\x07a\x1b]8;;http://x\x1b\\link"), "alink");
        assert_eq!(
            clean(b" 10%\r 50%\r100%\r"),
            "100%",
            "a progress bar leaves its last state"
        );
        assert_eq!(clean(b"bad \xff byte"), "bad \u{fffd} byte");
    }
}
