const WORDS: &[(&str, u8)] = &[
    ("emerg", 0),
    ("emergency", 0),
    ("panic", 0),
    ("alert", 1),
    ("crit", 2),
    ("critical", 2),
    ("fatal", 2),
    ("error", 3),
    ("err", 3),
    ("severe", 3),
    ("warning", 4),
    ("warn", 4),
    ("wrn", 4),
    ("notice", 5),
    ("info", 6),
    ("inf", 6),
    ("information", 6),
    ("debug", 7),
    ("dbg", 7),
    ("trace", 7),
    ("trc", 7),
    ("verbose", 7),
    ("ftl", 2),
    ("silly", 7),
];
/// Also ordinary words, so they count only between brackets or before a colon.
const MARKED_WORDS: &[(&str, u8)] = &[
    ("log", 6),
    ("note", 5),
    ("system", 6),
    ("config", 6),
    ("fine", 7),
    ("finer", 7),
    ("finest", 7),
];
const X11: &[(&str, u8)] = &[
    ("(EE)", 3),
    ("(WW)", 4),
    ("(NI)", 4),
    ("(II)", 6),
    ("(**)", 6),
    ("(==)", 6),
    ("(--)", 6),
    ("(++)", 6),
    ("(!!)", 5),
    ("(DB)", 7),
    ("(??)", 6),
];
const LOOKED_AT: usize = 8;
const LOOKED_AT_BYTES: usize = 160;

fn find(list: &[(&str, u8)], word: &str) -> Option<u8> {
    list.iter().find(|(w, _)| w.eq_ignore_ascii_case(word)).map(|(_, l)| *l)
}

pub fn of_word(word: &str) -> Option<u8> {
    find(WORDS, word).or_else(|| find(MARKED_WORDS, word))
}

/// The level a token states, and whether that is all it says.
pub fn of_token(token: &str) -> Option<(u8, bool)> {
    if token.starts_with('(') {
        return find(X11, token).map(|l| (l, true));
    }
    if let Some((thread, rest)) = token.split_once(':')
        && thread.len() == 4
        && thread.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return find(WORDS, rest.split(':').next()?).map(|l| (l, false));
    }
    let core = token.trim_end_matches([':', ',']);
    let mut marked = core.len() < token.len();
    let mut whole = true;
    let mut word = core;
    if let Some(open) = core.find(['[', '<'])
        && core.ends_with([']', '>'])
    {
        (whole, marked) = (open == 0, true);
        word = &core[open + 1..core.len() - 1];
    }
    let capitals = |w: &str| w.bytes().all(|b| b.is_ascii_uppercase());
    if let Some((_, last)) = word.rsplit_once(['.', '-', ':'])
        && (capitals(last) || marked)
    {
        (word, whole) = (last, false);
    }
    if word.is_empty() || !(marked || capitals(word)) {
        return None;
    }
    let level = if marked { of_word(word) } else { find(WORDS, word) };
    level.map(|l| (l, whole))
}

pub fn in_text(text: &str) -> Option<u8> {
    let mut end = text.len().min(LOOKED_AT_BYTES);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end]
        .split_ascii_whitespace()
        .take(LOOKED_AT)
        .find_map(|t| of_token(t).map(|(l, _)| l))
}

pub fn of_http(status: u32) -> u8 {
    match status {
        500..=599 => 3,
        400..=499 => 4,
        _ => 6,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn levels_are_read_in_the_ways_programs_write_them() {
        for (text, level) in [
            ("[error] 812#812: x", Some(3)),
            ("[core:error] [pid 1] x", Some(3)),
            ("ERROR:  relation", Some(3)),
            ("LOG:  ready", Some(6)),
            ("0 [Warning] [MY-1] x", Some(4)),
            ("- util.py[WARNING]: x", Some(4)),
            ("local.ERROR: boom", Some(3)),
            ("(EE) failed", Some(3)),
            ("ERR ]: [x] failed", Some(3)),
            ("fail2ban.actions [812]: NOTICE x", Some(5)),
            ("Gtk-WARNING **: x", Some(4)),
            ("0024:err:module:func x", Some(3)),
            ("[main] INFO  c.e.App - x", Some(6)),
            ("warning: could not get", Some(4)),
            ("[2;4] x", None),
        ] {
            assert_eq!(in_text(text), level, "{text}");
        }
    }

    #[test]
    fn ordinary_words_are_not_levels() {
        for text in [
            "finished with no error at all",
            "LOG rotated",
            "the system is up",
            "10:20 info desk",
            "status installed error-pages",
            "é: ü",
            "abcd:é",
        ] {
            assert_eq!(in_text(text), None, "{text}");
        }
    }
}
