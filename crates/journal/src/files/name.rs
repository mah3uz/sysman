use super::Packing;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Split {
    /// The name without what rotation added.
    pub base: String,
    /// Digits of the date in the name.
    pub date: String,
    pub number: u32,
    pub packing: Packing,
    /// What `idea.1.log` is part of if `idea.log` lies beside it; `Xorg.1.log` is a log of its own.
    pub beside: Option<(String, u32)>,
}

const PACKED: &[(&str, Packing)] = &[
    (".gz", Packing::Gzip),
    (".zst", Packing::Zstd),
    (".xz", Packing::Xz),
    (".bz2", Packing::Other),
    (".lz4", Packing::Other),
    (".Z", Packing::Other),
];
const ENDINGS: &[&str] = &[".log", ".txt", ".json", ".out", ".err"];
const WEEKDAYS: &[&str] = &["-Mon", "-Tue", "-Wed", "-Thu", "-Fri", "-Sat", "-Sun"];

pub fn split(name: &str) -> Split {
    let mut s = Split {
        base: String::new(),
        date: String::new(),
        number: 0,
        packing: Packing::None,
        beside: None,
    };
    let mut rest = name;
    for (end, packing) in PACKED {
        if let Some(r) = rest.strip_suffix(end).filter(|r| !r.is_empty()) {
            (rest, s.packing) = (r, *packing);
        }
    }
    loop {
        if let Some(r) = rest.strip_suffix(".old").filter(|r| !r.is_empty()) {
            (rest, s.number) = (r, s.number.max(1));
        } else if let Some((r, n)) = strip_number(rest) {
            (rest, s.number) = (r, n);
        } else if let Some((r, date)) = strip_date(rest).filter(|(r, _)| !r.is_empty()) {
            (rest, s.date) = (r, date);
        } else {
            break;
        }
    }
    let ending = ENDINGS.iter().find(|e| rest.ends_with(**e)).copied().unwrap_or("");
    let mut stem = &rest[..rest.len() - ending.len()];
    if !ending.is_empty() {
        let rolled = stem.strip_suffix("-size").or_else(|| stem.strip_suffix("-time"));
        if let Some((r, date)) = strip_date(rolled.unwrap_or(stem)) {
            (stem, s.date) = (r, date);
        } else if let Some((r, date)) = strip_first_date(stem) {
            (stem, s.date) = (r, date);
        } else if let Some(r) = WEEKDAYS.iter().find_map(|d| stem.strip_suffix(d)) {
            stem = r;
        } else if let Some(r) = stem.strip_suffix(".old") {
            s.beside = Some((format!("{r}{ending}"), 1));
        } else if let Some((r, n)) = strip_number(stem) {
            s.beside = Some((format!("{r}{ending}"), n));
        }
    }
    s.base = format!("{stem}{ending}");
    s
}

fn strip_number(name: &str) -> Option<(&str, u32)> {
    let (rest, n) = name.rsplit_once('.')?;
    let numeric = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    // `log.10.0.0.5` is a client's address, not the fifth part of a log
    if rest.is_empty()
        || n.len() > 3
        || !numeric(n)
        || rest.rsplit('.').next().is_some_and(|r| numeric(r) && r.len() < 8)
    {
        return None;
    }
    Some((rest, n.parse().ok()?))
}

pub fn strip_date(name: &str) -> Option<(&str, String)> {
    let starts = std::iter::once((0, 0)).chain(name.match_indices(['-', '.', '_']).map(|(i, _)| (i, i + 1)));
    for (cut, from) in starts {
        let tail = &name[from..];
        let ok = |b: u8| b.is_ascii_digit() || b"-_.:TZ".contains(&b);
        if !tail.starts_with(|c: char| c.is_ascii_digit()) || !tail.bytes().all(ok) {
            continue;
        }
        let digits: String = tail.chars().filter(char::is_ascii_digit).collect();
        if is_day(&digits) {
            return Some((&name[..cut], digits));
        }
    }
    None
}

fn strip_first_date(name: &str) -> Option<(&str, String)> {
    let end = name.find(|c: char| !c.is_ascii_digit() && !"-_.:TZ".contains(c))?;
    let digits: String = name[..end].chars().filter(char::is_ascii_digit).collect();
    is_day(&digits).then(|| (name[end..].trim_start_matches(['-', '_', '.']), digits))
}

fn is_day(digits: &str) -> bool {
    let n = |r: std::ops::Range<usize>| digits.get(r).and_then(|d| d.parse::<u32>().ok()).unwrap_or(0);
    (1990..2100).contains(&n(0..4)) && (1..=12).contains(&n(4..6)) && (1..=31).contains(&n(6..8))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_way_of_naming_an_older_part_leads_back_to_the_same_log() {
        for (name, base, date, number) in [
            ("access.log", "access.log", "", 0),
            ("access.log.1", "access.log", "", 1),
            ("access.log.12.gz", "access.log", "", 12),
            ("messages-20261230.xz", "messages", "20261230", 0),
            ("app.log-20261230.1.zst", "app.log", "20261230", 1),
            ("app.log-20261230-101112", "app.log", "20261230101112", 0),
            ("laravel-2026-12-30.log", "laravel.log", "20261230", 0),
            ("catalina.2026-12-30.log", "catalina.log", "20261230", 0),
            ("log_20261230.log", "log.log", "20261230", 0),
            (
                "site-2026-12-30T10-11-12.123-size.log.gz",
                "site.log",
                "20261230101112123",
                0,
            ),
            ("2026-12-30_10-11-12_backup.log", "backup.log", "20261230101112", 0),
            ("postgresql-Tue.log", "postgresql.log", "", 0),
            ("Xorg.0.log.old", "Xorg.0.log", "", 1),
        ] {
            let s = split(name);
            assert_eq!(
                (s.base.as_str(), s.date.as_str(), s.number),
                (base, date, number),
                "{name}"
            );
        }
    }

    #[test]
    fn numbers_that_are_not_a_rotation_stay_in_the_name() {
        let second = split("Xorg.1.log");
        assert_eq!(second.base, "Xorg.1.log", "a second display writes a log of its own");
        assert_eq!(split("idea.2.log").beside, Some(("idea.log".into(), 2)));
        assert_eq!(split("log.10.0.0.5").base, "log.10.0.0.5");
        assert_eq!(split("postgresql-16-main.log").base, "postgresql-16-main.log");
        assert_eq!(split("eww_1767052800.log").base, "eww_1767052800.log");
    }
}
