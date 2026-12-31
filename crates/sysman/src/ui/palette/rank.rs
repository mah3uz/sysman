#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum How {
    Exact,
    Start,
    Inside,
    Letters,
}

/// A better `how` always wins; the name beats what is only said about it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Score {
    pub how: How,
    beside: bool,
}

impl Score {
    pub const EXACT: Score = Score {
        how: How::Exact,
        beside: false,
    };
}

#[derive(Debug, Clone, Default)]
pub struct Text {
    folded: String,
    starts: Vec<usize>,
}

impl Text {
    pub fn new(text: &str) -> Self {
        let mut out = Self::default();
        let mut before: Option<char> = None;
        for c in text.chars() {
            let camel = c.is_uppercase() && before.is_some_and(char::is_lowercase);
            if c.is_alphanumeric() && (camel || !before.is_some_and(char::is_alphanumeric)) {
                out.starts.push(out.folded.len());
            }
            out.folded.extend(c.to_lowercase());
            before = Some(c);
        }
        out
    }

    pub fn begins(&self, query: &str) -> bool {
        self.folded.starts_with(query)
    }

    fn is(&self, query: &str) -> bool {
        // a unit is known by its name without the kind
        self.folded == query || self.folded.rsplit_once('.').is_some_and(|(stem, _)| stem == query)
    }

    fn has(&self, word: &str) -> Option<How> {
        let mut found = None;
        for (at, _) in self.folded.match_indices(word) {
            found = Some(How::Inside);
            if self.starts.binary_search(&at).is_ok() {
                return Some(How::Start);
            }
        }
        found
    }

    fn has_letters(&self, word: &str) -> bool {
        self.starts.iter().any(|&start| {
            let mut rest = self.folded[start..].chars();
            let mut letters = word.chars();
            rest.next() == letters.next() && letters.all(|l| rest.any(|c| c == l))
        })
    }
}

/// `query` in lower case and trimmed. Every word of it has to be found, and the worst found decides.
pub fn score(query: &str, name: &Text, beside: &Text) -> Option<Score> {
    let plain = |how| Score { how, beside: false };
    if name.is(query) {
        return Some(plain(How::Exact));
    }
    let word = |word: &str| {
        let in_name = name.has(word).map(plain);
        let in_beside = beside.has(word).map(|how| Score { how, beside: true });
        let found = in_name.into_iter().chain(in_beside).min();
        // one letter is in almost everything
        found.or_else(|| (word.chars().count() > 1 && name.has_letters(word)).then_some(plain(How::Letters)))
    };
    query
        .split_whitespace()
        .map(word)
        .collect::<Option<Vec<_>>>()?
        .into_iter()
        .max()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn how(query: &str, name: &str) -> Option<How> {
        score(query, &Text::new(name), &Text::default()).map(|s| s.how)
    }

    #[test]
    fn a_name_is_found_whole_then_by_a_word_then_inside_then_by_its_letters() {
        assert_eq!(
            how("bluetooth", "bluetooth.service"),
            Some(How::Exact),
            "nobody types .service"
        );
        assert_eq!(how("blue", "bluetooth.service"), Some(How::Start));
        assert_eq!(
            how("manager", "NetworkManager.service"),
            Some(How::Start),
            "a capital starts a word"
        );
        assert_eq!(how("tooth", "bluetooth.service"), Some(How::Inside));
        assert_eq!(how("nwm", "NetworkManager.service"), Some(How::Letters));
        assert_eq!(how("etm", "NetworkManager.service"), None, "letters start at a word");
        assert_eq!(how("x", "firefox-bin"), Some(How::Inside));
        assert_eq!(how("zz", "firefox"), None);
        let mut order = [How::Letters, How::Inside, How::Exact, How::Start];
        order.sort();
        assert_eq!(order, [How::Exact, How::Start, How::Inside, How::Letters]);
    }

    #[test]
    fn a_later_word_start_is_not_missed_for_an_earlier_hit_inside_a_word() {
        assert_eq!(how("log", "catalog log"), Some(How::Start));
    }

    #[test]
    fn what_is_said_about_a_thing_finds_it_after_the_things_named_so() {
        let sound = score(
            "sound",
            &Text::new("pipewire.service"),
            &Text::new("Sound for every program"),
        );
        let named = score("sound", &Text::new("sound.target"), &Text::default());
        let start = score("sou", &Text::new("sound.target"), &Text::default());
        assert!(named < start && start < sound, "{named:?} {start:?} {sound:?}");
        assert!(sound < score("ipe", &Text::new("pipewire.service"), &Text::default()));
    }

    #[test]
    fn every_word_has_to_be_there_in_any_order() {
        let (name, beside) = (Text::new("Text size"), Text::new("font bigger"));
        assert!(score("size text", &name, &beside).is_some());
        assert!(score("text font", &name, &beside).is_some());
        assert!(score("text disk", &name, &beside).is_none());
    }

    #[test]
    fn letters_that_change_length_in_lower_case_do_not_break_the_search() {
        assert_eq!(how("i̇stanbul", "İstanbul"), Some(How::Exact));
        assert_eq!(how("straße", "Große Straße"), Some(How::Start));
    }
}
