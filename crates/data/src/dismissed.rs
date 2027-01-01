//! What the user has dealt with or does not want to see again. Only the lists that ask for attention leave it out.

use std::collections::BTreeMap;

use journal::findings::{Finding, FindingKind};
use serde::{Deserialize, Serialize};

use super::prefs::prefs;

const KEY: &str = "app.dismissed";
/// Longer than any list looks back.
const KEPT_US: u64 = 400 * 86_400 * 1_000_000;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Until {
    /// All that happened up to then, in microseconds; the next time counts again.
    After(u64),
    /// As long as it stays what it was. It is forgotten once it is over.
    Changed(String),
    Never,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Dismissed(BTreeMap<String, Until>);

pub fn failed_unit_key(name: &str) -> String {
    format!("{}/{name}", FindingKind::FailedUnit.key())
}

pub fn crash_key(comm: &str) -> String {
    format!("{}/{comm}", FindingKind::Crash.key())
}

/// What a finding of the log is about. The same program crashing again has the same key.
pub fn finding_key(finding: &Finding) -> String {
    let of = |key: &str| finding.data.get(key).map_or("", String::as_str);
    let about = match finding.kind {
        FindingKind::BootWithoutShutdown => finding.boot_id.as_str(),
        FindingKind::HardwareError => match of("device") {
            "" => of("error"),
            device => device,
        },
        FindingKind::FailedSignIns | FindingKind::SignInAfterFailures => of("service"),
        _ => match of("comm") {
            "" => of("unit"),
            comm => comm,
        },
    };
    format!("{}/{about}", finding.kind.key())
}

/// Up to when a dismissed finding counts as seen.
pub fn seen_until(finding: &Finding) -> Until {
    // systemd notes the failure a moment after the line that tells of it
    Until::After(finding.last_us.saturating_add(1_000_000))
}

impl Dismissed {
    /// What another window or program of sysman wrote counts too.
    pub fn load() -> Self {
        let known = prefs().lock().ok().and_then(|p| p.get_as_on_disk(KEY));
        known.unwrap_or_default()
    }

    pub fn change(now_us: u64, change: impl FnOnce(&mut Self)) -> Self {
        let mut all = Self::load();
        change(&mut all);
        all.0
            .retain(|_, until| !matches!(until, Until::After(us) if us.saturating_add(KEPT_US) < now_us));
        if let Ok(mut p) = prefs().lock() {
            p.set(KEY, &all);
        }
        all
    }

    pub fn set(&mut self, key: impl Into<String>, until: Until) {
        self.0.insert(key.into(), until);
    }

    pub fn restore(&mut self, key: &str) {
        self.0.remove(key);
    }

    pub fn until(&self, key: &str) -> Option<&Until> {
        self.0.get(key)
    }

    /// Something that happened at `at_us`.
    pub fn hides_event(&self, key: &str, at_us: u64) -> bool {
        match self.0.get(key) {
            Some(Until::After(us)) => at_us <= *us,
            Some(Until::Never) => true,
            Some(Until::Changed(_)) | None => false,
        }
    }

    /// Something that lasts and is now as `state` says.
    pub fn hides_state(&self, key: &str, state: &str) -> bool {
        match self.0.get(key) {
            Some(Until::Changed(was)) => was == state,
            Some(Until::Never) => true,
            Some(Until::After(_)) | None => false,
        }
    }

    /// `key` was read and is over, so the next time is a new one. What is never to be shown stays so.
    pub fn is_over(&self, key: &str) -> bool {
        matches!(self.0.get(key), Some(Until::Changed(_)))
    }

    pub fn keys(&self) -> impl Iterator<Item = &str> {
        self.0.keys().map(String::as_str)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_dismissed_crash_is_back_with_the_next_one_and_an_unwanted_one_never() {
        let mut all = Dismissed::default();
        let (nv, cage) = (crash_key("nv"), crash_key("cage"));
        all.set(&nv, Until::After(100));
        all.set(&cage, Until::Never);
        assert!(all.hides_event(&nv, 100) && !all.hides_event(&nv, 101));
        assert!(all.hides_event(&cage, 999));
        assert!(!all.hides_event(&crash_key("opencode"), 1), "only what was dismissed");
        all.restore(&cage);
        assert!(!all.hides_event(&cage, 999));
    }

    #[test]
    fn what_lasts_is_back_when_it_changes() {
        let mut all = Dismissed::default();
        let key = "disk/home";
        all.set(key, Until::Changed("warning".into()));
        assert!(all.hides_state(key, "warning"));
        assert!(!all.hides_state(key, "critical"), "it got worse");
        assert!(all.is_over(key));
        all.set(key, Until::Never);
        assert!(!all.is_over(key));
    }

    #[test]
    fn all_kinds_survive_the_settings_file() {
        let mut all = Dismissed::default();
        all.set("crash/a.b \"c\"", Until::After(1_798_000_000_000_000));
        all.set("clock/", Until::Changed("warning".into()));
        all.set(failed_unit_key("x@1.service"), Until::Never);
        let text = toml::to_string(&all).expect("written");
        assert_eq!(toml::from_str::<Dismissed>(&text).expect("read"), all);
    }
}
