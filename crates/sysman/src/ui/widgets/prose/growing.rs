use super::blocks::{Kind, fence};

/// The text of a block that is still being written, as what it will be: what began is ended, and a mark whose meaning
/// is not known yet is left out.
pub fn settled(kind: Kind, text: &str) -> String {
    let (before, last) = text.rsplit_once('\n').map_or(("", text), |(a, b)| (a, b));
    let only_marks = |line: &str| line.chars().all(|c| "-+*_=#>|`~: ".contains(c)) || is_number(line.trim());
    match kind {
        Kind::Plain | Kind::Rule => text.to_owned(),
        Kind::Code => {
            let begun = fence(text.lines().next().unwrap_or_default());
            let ends = !before.is_empty() && !last.is_empty() && last.chars().all(|c| matches!(c, '`' | '~'));
            match begun {
                Some(begun) if ends && !begun.ends_with(last) => before.to_owned(),
                _ => text.to_owned(),
            }
        }
        Kind::Table => table(text),
        Kind::Quote if before.is_empty() && "> [!".starts_with(&last[..last.len().min(4)]) => String::new(),
        _ if only_marks(last) && !text.ends_with('\n') => before.to_owned(),
        _ => {
            let begins = |line: &str| line.trim().is_empty() || !line.trim_start().starts_with(char::is_alphanumeric);
            let mut from = text.len() - last.len();
            while from > 0 && !begins(&text[from..]) {
                from = text[..from - 1].rfind('\n').map_or(0, |at| at + 1);
            }
            text[..from].to_owned() + &ended(&text[from..])
        }
    }
}

fn is_number(line: &str) -> bool {
    let digits = line.trim_end_matches(['.', ')']);
    digits.len() < line.len() && digits.chars().all(|c| c.is_ascii_digit())
}

fn table(text: &str) -> String {
    let mut lines = text.lines();
    let head = lines.next().unwrap_or_default();
    let columns = head.trim().trim_matches('|').split('|').count();
    let parts = format!("{head}\n|{}", " --- |".repeat(columns));
    let rest: Vec<&str> = lines.skip(1).collect();
    match rest.is_empty() {
        true => parts,
        false => parts + "\n" + &rest.join("\n"),
    }
}

fn run(text: &str, mark: char) -> usize {
    text.len() - text.trim_start_matches(mark).len()
}

fn ended(text: &str) -> String {
    let (mut out, mut open) = (String::new(), Vec::<&str>::new());
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        let len = match c {
            '\\' if rest.len() == 1 => break,
            '\\' => 1 + rest[1..].chars().next().map_or(0, char::len_utf8),
            '`' => {
                let marks = &rest[..run(rest, '`')];
                let inner = &rest[marks.len()..];
                match closing(inner, marks) {
                    Some(at) => 2 * marks.len() + at,
                    None => {
                        let inner = inner.trim_end_matches('`');
                        if !inner.trim().is_empty() {
                            out += &format!("{marks}{inner}{marks}");
                        }
                        break;
                    }
                }
            }
            '*' | '_' | '~' => {
                let marks = &rest[..run(rest, c)];
                let after = rest[marks.len()..].chars().next();
                let inside = out.ends_with(char::is_alphanumeric);
                if open.last() == Some(&marks) && !out.ends_with(' ') {
                    open.pop();
                } else if after.is_none() {
                    break;
                } else if after.is_some_and(|c| !c.is_whitespace())
                    && !(c == '_' && inside)
                    && !(c == '~' && marks.len() < 2)
                {
                    open.push(marks);
                }
                marks.len()
            }
            '!' if rest == "!" => 1,
            '!' if rest.starts_with("![") && link(&rest[1..]).is_none() => break,
            '[' => match link(rest) {
                Some(len) => len,
                None => {
                    out += rest[1..].split(']').next().unwrap_or_default();
                    break;
                }
            },
            _ => c.len_utf8(),
        };
        out += &rest[..len];
        rest = &rest[len..];
    }
    let end = out.trim_end().len();
    out.truncate(end);
    open.iter().rev().for_each(|marks| {
        match out.strip_suffix(marks) {
            Some(before) => out.truncate(before.len()),
            None => out += marks,
        };
    });
    out
}

fn closing(text: &str, marks: &str) -> Option<usize> {
    let mut at = 0;
    while let Some(next) = text[at..].find('`') {
        let len = run(&text[at + next..], '`');
        if len == marks.len() {
            return Some(at + next);
        }
        at += next + len;
    }
    None
}

/// How long the link is that begins here, or what only looks like one.
fn link(text: &str) -> Option<usize> {
    let end = text.find(']')?;
    match text[end + 1..].chars().next() {
        Some('(') => Some(end + 2 + text[end + 1..].find(')')?),
        Some(_) => Some(end + 1),
        None => (end == 2).then_some(end + 1),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_still_written_is_shown_as_what_it_will_be() {
        for (text, shown) in [
            ("It runs **bef", "It runs **bef**"),
            ("It runs **", "It runs"),
            ("It runs **before*", "It runs **before**"),
            ("It runs **before** it", "It runs **before** it"),
            ("Look at `~/.conf", "Look at `~/.conf`"),
            ("Look at `", "Look at"),
            ("See [the notes](https://ex", "See the notes"),
            ("See [the no", "See the no"),
            (
                "See [the notes](https://example.org) now",
                "See [the notes](https://example.org) now",
            ),
            ("snake_case and 2 * 3", "snake_case and 2 * 3"),
            ("one **two *three", "one **two *three***"),
            ("A paragraph\n-", "A paragraph"),
        ] {
            assert_eq!(settled(Kind::Text, text), shown, "{text}");
        }
        assert_eq!(settled(Kind::List, "- one\n- **two"), "- one\n- **two**");
        assert_eq!(settled(Kind::List, "1. one\n2."), "1. one");
        assert_eq!(settled(Kind::Table, "| a | b |"), "| a | b |\n| --- | --- |");
        assert_eq!(settled(Kind::Table, "| a | b |\n|--"), "| a | b |\n| --- | --- |");
        assert_eq!(settled(Kind::Code, "```sh\nls\n``"), "```sh\nls");
        assert_eq!(settled(Kind::Quote, "> [!WARN"), "");
    }
}
