use serde_json::Value;

use super::rights::name;
use super::shell::Script;
use crate::data::agent::Kind;
use crate::data::agent::message::revealed;

const SITES: usize = 4;
const NAMED: &[&str] = &["url", "uri", "href", "link", "address"];
const LOADERS: &[&str] = &["curl", "wget", "wget2", "aria2c", "http", "https", "xh"];

/// Whom something contacts. `None` for an address that not every program would read in the same way.
type Site = Option<String>;

/// What the agent would contact if it does this itself.
pub(super) fn of_step(kind: Kind, title: &str, input: &str) -> Vec<Site> {
    let mut all = vec![];
    match serde_json::from_str(input) {
        Ok(input) => in_value(&input, kind, false, &mut all),
        Err(_) if kind == Kind::Fetch => in_text(input, &mut all),
        Err(_) => {}
    }
    if kind == Kind::Fetch {
        in_text(title, &mut all);
        if all.is_empty() {
            all.push(None);
        }
    }
    unique(all)
}

pub(super) fn of_command(script: &Script) -> Vec<Site> {
    let mut all = vec![];
    for run in &script.runs {
        if LOADERS.contains(&name(&run.words[0].text)) {
            for word in &run.words[1..] {
                let text = &word.text;
                let start = text.find("://").map_or(text.len(), |at| at + 3);
                // Its end is only known where something follows it.
                let ends = !word.open || text[start..].contains(['/', '?', '#']);
                in_text(if ends { text } else { &text[..start] }, &mut all);
            }
        }
    }
    unique(all)
}

pub(super) fn says(sites: &[Site], gets: &str) -> Vec<String> {
    let says = |site: &Site| match site {
        Some(host) => format!("This contacts {}, which gets {gets}.", revealed(host)),
        None => format!("This goes out to the internet, and sysman can't tell who gets {gets}."),
    };
    let mut all: Vec<_> = sites.iter().take(SITES).map(says).collect();
    if let Some(more @ 1..) = sites.len().checked_sub(SITES) {
        all.push(format!("It contacts {more} more, which get {gets}."));
    }
    all
}

fn unique(all: Vec<Site>) -> Vec<Site> {
    let mut one_each: Vec<Site> = vec![];
    for site in all {
        if !one_each.contains(&site) {
            one_each.push(site);
        }
    }
    one_each
}

fn in_value(value: &Value, kind: Kind, named: bool, all: &mut Vec<Site>) {
    match value {
        Value::Object(fields) => {
            for (key, value) in fields {
                let key = key.to_lowercase();
                in_value(value, kind, NAMED.iter().any(|name| key.contains(name)), all);
            }
        }
        Value::Array(values) => values.iter().for_each(|value| in_value(value, kind, named, all)),
        Value::String(text) => {
            let before = all.len();
            if kind == Kind::Fetch || named || kind == Kind::Read && begins(text) {
                in_text(text, all);
            }
            if kind == Kind::Fetch && named && all.len() == before && !text.trim().is_empty() {
                all.push(site(text));
            }
        }
        _ => {}
    }
}

fn begins(text: &str) -> bool {
    let start = text.trim_start().get(..5).unwrap_or_default();
    start.eq_ignore_ascii_case("http:") || start.eq_ignore_ascii_case("https")
}

fn in_text(text: &str, all: &mut Vec<Site>) {
    let lower = text.to_ascii_lowercase();
    let mut from = 0;
    while let Some(at) = lower[from..].find("http").map(|at| from + at) {
        from = at + 4;
        let rest = &text[from..];
        let rest = rest.strip_prefix(['s', 'S']).unwrap_or(rest);
        let inside = text[..at].ends_with(|c: char| c.is_ascii_alphanumeric());
        if let Some(rest) = rest
            .strip_prefix(':')
            .filter(|rest| rest.starts_with(['/', '\\']) && !inside)
        {
            all.push(site(rest.trim_start_matches(['/', '\\'])));
        }
    }
}

/// By what stands behind `//`. A name before `@` is not the host, and `\` ends the host only for some programs.
fn site(rest: &str) -> Site {
    let end = rest.find(['/', '?', '#', ' ', '"', '\'', '<', '>', '`', ')']);
    let owner = &rest[..end.unwrap_or(rest.len())];
    let host = owner.rsplit_once('@').map_or(owner, |(_, host)| host);
    let host = match host.strip_prefix('[').and_then(|v6| v6.split_once(']')) {
        Some((v6, _)) => v6,
        None => host.split_once(':').map_or(host, |(host, _)| host),
    };
    let doubt = |c: char| c.is_control() || c.is_whitespace() || "\\%{}[]|^$*,;!()".contains(c);
    let clear = !owner.contains(|c: char| c == '\\' || c.is_control()) && !host.contains(doubt);
    let clear = clear && !host.is_empty() && host.len() < 254;
    clear.then(|| host.trim_end_matches('.').to_lowercase())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn of(kind: Kind, input: &str) -> Vec<Site> {
        of_step(kind, "Look", input)
    }

    fn hosts(address: &str) -> Vec<Site> {
        of(Kind::Fetch, &serde_json::json!({ "url": address }).to_string())
    }

    #[test]
    fn the_host_that_gets_the_address_is_named_and_not_what_only_looks_like_it() {
        for (address, host) in [
            ("https://example.org/?d=abc", "example.org"),
            ("HTTPS://Example.ORG:8443#x", "example.org"),
            ("https://good.org@evil.org/", "evil.org"),
            ("https://good.org:x@y@evil.org/good.org", "evil.org"),
            ("https://evil.org?@good.org/", "evil.org"),
            ("https://evil.org#@good.org/", "evil.org"),
            ("https:///evil.org/", "evil.org"),
            ("https:/\\evil.org/", "evil.org"),
            ("http://[::1]:80/x", "::1"),
            ("example.org/x?u=secret", "example.org"),
        ] {
            assert_eq!(hosts(address), [Some(host.to_owned())], "{address}");
        }
        for address in [
            "https://good.org\\@evil.org/",
            "https://good.org\t.evil.org/",
            "https://good.org\n@evil.org",
            "https://%65vil.org/",
            "https://good.org{,.evil.org}/",
            "https://",
        ] {
            assert_eq!(hosts(address), [None], "{address:?}");
        }
    }

    #[test]
    fn each_host_is_named_wherever_the_agent_put_it() {
        let two = of(
            Kind::Fetch,
            r#"{"urls":["https://a.org/1","https://b.org"],"prompt":"as in https://c.org/x)"}"#,
        );
        let named = |hosts: &[&str]| hosts.iter().map(|h| Some((*h).to_owned())).collect::<Vec<_>>();
        assert_eq!(two, named(&["a.org", "b.org", "c.org"]));
        assert_eq!(of(Kind::Fetch, r#"{"query":"my password abc"}"#), [None]);
        assert_eq!(of(Kind::Read, r#"{"path":"https://a.org/x"}"#), named(&["a.org"]));
        assert_eq!(of(Kind::Search, r#"{"pattern":"https://a.org"}"#), []);
        assert_eq!(of(Kind::Read, r#"{"path":"/etc/hosts"}"#), []);
        let many: Vec<_> = (0..9).map(|n| Some(format!("{n}.org"))).collect();
        assert_eq!(says(&many, "it").last().unwrap(), "It contacts 5 more, which get it.");
    }
}
