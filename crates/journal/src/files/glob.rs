pub fn is_pattern(part: &str) -> bool {
    part.contains(['*', '?', '['])
}

pub fn matches(pattern: &str, name: &str) -> bool {
    if name.starts_with('.') && !pattern.starts_with('.') {
        return false;
    }
    let (p, n): (Vec<char>, Vec<char>) = (pattern.chars().collect(), name.chars().collect());
    let (mut i, mut j) = (0, 0);
    let mut star: Option<(usize, usize)> = None;
    while j < n.len() {
        if p.get(i) == Some(&'*') {
            star = Some((i, j));
            i += 1;
        } else if let Some(len) = one(&p[i..], n[j]) {
            i += len;
            j += 1;
        } else if let Some((at, from)) = star {
            star = Some((at, from + 1));
            i = at + 1;
            j = from + 1;
        } else {
            return false;
        }
    }
    p[i..].iter().all(|c| *c == '*')
}

fn one(p: &[char], c: char) -> Option<usize> {
    match p.first()? {
        '?' => Some(1),
        '[' => {
            let end = 1 + p.iter().skip(1).position(|x| *x == ']')?;
            let set = &p[1..end];
            let (not, set) = match set.first() {
                Some('!' | '^') => (true, &set[1..]),
                _ => (false, set),
            };
            let mut hit = false;
            let mut k = 0;
            while k < set.len() {
                if set.get(k + 1) == Some(&'-') && k + 2 < set.len() {
                    hit |= (set[k]..=set[k + 2]).contains(&c);
                    k += 3;
                } else {
                    hit |= set[k] == c;
                    k += 1;
                }
            }
            (hit != not).then_some(end + 1)
        }
        x => (*x == c).then_some(1),
    }
}

#[cfg(test)]
mod tests {
    use super::matches;

    #[test]
    fn stars_sets_and_hidden_names_match_as_in_a_shell() {
        assert!(matches("*.log", "a.log") && matches("Xorg.*.log", "Xorg.0.log"));
        assert!(matches("*_log", "access_log") && !matches("*_log", "access_log.1"));
        assert!(matches("log.[a-c]?", "log.b1") && !matches("log.[!a-c]?", "log.b1"));
        assert!(matches("a*b*c", "a-b-b-c") && !matches("a*b*c", "a-b-b"));
        assert!(
            !matches("*", ".hidden"),
            "a folder of settings is not walked by accident"
        );
    }
}
