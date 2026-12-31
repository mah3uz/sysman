use std::cmp::Ordering;

pub(super) fn order(a: &str, b: &str) -> Ordering {
    let ((ae, av, ar), (be, bv, br)) = (split(a), split(b));
    ae.cmp(&be).then_with(|| part(av, bv)).then_with(|| part(ar, br))
}

fn split(version: &str) -> (u64, &str, &str) {
    let (epoch, rest) = match version.split_once(':') {
        Some((epoch, rest)) => (epoch.parse().unwrap_or(0), rest),
        None => (0, version),
    };
    let (version, release) = rest.rsplit_once('-').unwrap_or((rest, ""));
    (epoch, version, release)
}

fn weight(c: Option<&u8>) -> i32 {
    match c {
        None => 0,
        Some(b'0'..=b'9') => 0,
        Some(b'~') => -1,
        // rpm: after the end of the version, before anything else
        Some(b'^') => 1,
        Some(c) if c.is_ascii_alphabetic() => i32::from(*c),
        Some(c) => i32::from(*c) + 256,
    }
}

fn part(a: &str, b: &str) -> Ordering {
    let (mut a, mut b) = (a.as_bytes(), b.as_bytes());
    while !a.is_empty() || !b.is_empty() {
        let text = |s: &[u8]| s.first().is_some_and(|c| !c.is_ascii_digit());
        while text(a) || text(b) {
            let by = weight(a.first()).cmp(&weight(b.first()));
            if by.is_ne() {
                return by;
            }
            a = &a[1..];
            b = &b[1..];
        }
        let (x, y) = (number(&mut a), number(&mut b));
        let by = x.len().cmp(&y.len()).then_with(|| x.cmp(y));
        if by.is_ne() {
            return by;
        }
    }
    Ordering::Equal
}

fn number<'a>(s: &mut &'a [u8]) -> &'a [u8] {
    let end = s.iter().take_while(|c| c.is_ascii_digit()).count();
    let (digits, rest) = s.split_at(end);
    *s = rest;
    let zeros = digits.iter().take_while(|c| **c == b'0').count();
    &digits[zeros..]
}
