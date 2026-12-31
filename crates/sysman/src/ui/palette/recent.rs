use std::io;
use std::path::{Path, PathBuf};

use gpui::{App, Global};
use sysman_config::edit::write_atomic;

const LIMIT: usize = 20;
/// Longer than any id written here; a file of another making is not taken in whole.
const ID_MAX: usize = 512;

/// What was chosen, by id, the last first.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Recent(Vec<String>);

impl Global for Recent {}

fn path() -> PathBuf {
    if cfg!(test) {
        return "/dev/null/recent.json".into();
    }
    sysman_config::data_dir().join("recent.json")
}

impl Recent {
    fn load(path: &Path) -> Self {
        let text = std::fs::read_to_string(path).unwrap_or_default();
        let mut ids: Vec<String> = serde_json::from_str(&text).unwrap_or_default();
        ids.retain(|id| id.len() <= ID_MAX);
        ids.truncate(LIMIT);
        for id in &mut ids {
            if matches!(id.as_str(), "Screen:Insights" | "Screen:Help") {
                *id = "Screen:Ask".into();
            }
        }
        Self(ids)
    }

    fn save(&self, path: &Path) -> io::Result<()> {
        write_atomic(path, &serde_json::to_string(&self.0)?)
    }

    pub(super) fn add(&mut self, id: &str) {
        self.0.retain(|known| known != id);
        self.0.insert(0, id.to_owned());
        self.0.truncate(LIMIT);
    }

    pub fn place(&self, id: &str) -> Option<usize> {
        self.0.iter().position(|known| known == id)
    }
}

pub fn read(cx: &mut App) -> Recent {
    if !cx.has_global::<Recent>() {
        cx.set_global(Recent::load(&path()));
    }
    cx.global::<Recent>().clone()
}

pub fn chosen(id: &str, cx: &mut App) {
    let mut recent = read(cx);
    recent.add(id);
    if let Err(e) = recent.save(&path())
        && !cfg!(test)
    {
        eprintln!("sysman: could not save {}: {e}", path().display());
    }
    cx.set_global(recent);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_last_choices_are_kept_and_each_once() {
        let mut recent = Recent::default();
        (0..50).for_each(|n| recent.add(&n.to_string()));
        assert_eq!(
            recent.0.len(),
            LIMIT,
            "the file stays small however long the app is used"
        );
        recent.add("40");
        assert_eq!((recent.place("40"), recent.place("49")), (Some(0), Some(1)));
        assert_eq!(recent.0.len(), LIMIT);
        assert_eq!(recent.place("3"), None);
    }

    #[test]
    fn a_screen_opened_under_an_old_name_keeps_its_place() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("recent.json");
        for old in ["Screen:Insights", "Screen:Help"] {
            std::fs::write(&path, format!(r#"["Screen:Logs", "{old}"]"#)).unwrap();
            assert_eq!(Recent::load(&path).place("Screen:Ask"), Some(1), "{old}");
        }
    }

    #[test]
    fn the_choices_survive_a_restart_and_a_broken_file_is_none() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sysman/recent.json");
        assert_eq!(Recent::load(&path), Recent::default());
        let mut recent = Recent::default();
        recent.add("process:a \"b\"");
        recent.save(&path).unwrap();
        assert_eq!(Recent::load(&path), recent);
        std::fs::write(&path, "[1, {").unwrap();
        assert_eq!(Recent::load(&path), Recent::default());
        let long: Vec<String> = (0..99).map(|n| n.to_string()).chain(["x".repeat(9999)]).collect();
        std::fs::write(&path, serde_json::to_string(&long).unwrap()).unwrap();
        assert_eq!(Recent::load(&path).0.len(), LIMIT);
    }
}
