use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use serde::Serialize;
use serde::de::DeserializeOwned;
use sysman_config::edit::Stamp;

/// Small UI preferences (column choices, sidebar widths) kept in
/// `$XDG_CONFIG_HOME/sysman/ui.toml`, one table per key.
pub struct Prefs {
    path: PathBuf,
    values: BTreeMap<String, toml::Value>,
    /// The file as last read or written here, to notice edits made by hand.
    stamp: Stamp,
}

impl Prefs {
    pub fn load(path: PathBuf) -> Self {
        let stamp = Stamp::of(&path);
        let values = read(&path).unwrap_or_default();
        Self { path, values, stamp }
    }

    /// Whether the file was changed since it was last read or written here.
    pub fn changed_on_disk(&self) -> bool {
        Stamp::of(&self.path) != self.stamp
    }

    pub fn on_disk(&self) -> bool {
        self.path.exists()
    }

    pub fn reload(&mut self) {
        *self = Self::load(std::mem::take(&mut self.path));
    }

    /// Drops every key `keep` rejects.
    pub fn retain(&mut self, keep: impl Fn(&str) -> bool) {
        let before = self.values.len();
        self.values.retain(|k, _| keep(k));
        if self.values.len() != before
            && let Err(e) = self.save()
        {
            eprintln!("sysman: could not save {}: {e}", self.path.display());
        }
    }

    /// The stored value, or `None` when absent or no longer the expected shape.
    pub fn get<T: DeserializeOwned>(&self, key: &str) -> Option<T> {
        self.values.get(key)?.clone().try_into().ok()
    }

    pub fn set<T: Serialize>(&mut self, key: &str, value: &T) {
        let Ok(value) = toml::Value::try_from(value) else {
            return;
        };
        // what another program or the user wrote meanwhile must not be undone
        if self.changed_on_disk()
            && let Some(values) = read(&self.path)
        {
            self.values = values;
        }
        if self.values.get(key) == Some(&value) {
            return;
        }
        self.values.insert(key.to_string(), value);
        if let Err(e) = self.save() {
            eprintln!("sysman: could not save {}: {e}", self.path.display());
        }
    }

    fn save(&mut self) -> std::io::Result<()> {
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let text = toml::to_string(&self.values).map_err(std::io::Error::other)?;
        // a crash mid-write must not leave a truncated file behind
        let tmp = self.path.with_extension("toml.tmp");
        std::fs::write(&tmp, text)?;
        std::fs::rename(tmp, &self.path)?;
        self.stamp = Stamp::of(&self.path);
        Ok(())
    }
}

fn read(path: &Path) -> Option<BTreeMap<String, toml::Value>> {
    toml::from_str(&std::fs::read_to_string(path).ok()?).ok()
}

pub fn default_path() -> PathBuf {
    if cfg!(any(test, feature = "test-support")) {
        // mounted screens save as they go, which must not reach the user's own file
        return PathBuf::from("/dev/null/ui.toml");
    }
    config_dir().join("ui.toml")
}

pub fn config_dir() -> PathBuf {
    let base = match std::env::var_os("XDG_CONFIG_HOME") {
        Some(dir) if Path::new(&dir).is_absolute() => PathBuf::from(dir),
        _ => std::env::home_dir().unwrap_or_default().join(".config"),
    };
    base.join("sysman")
}

/// The process-wide preferences, loaded on first use.
pub fn prefs() -> &'static Mutex<Prefs> {
    static PREFS: OnceLock<Mutex<Prefs>> = OnceLock::new();
    PREFS.get_or_init(|| Mutex::new(Prefs::load(default_path())))
}

#[cfg(test)]
mod tests {
    use serde::Deserialize;

    use super::*;

    #[derive(Debug, PartialEq, Serialize, Deserialize)]
    struct Sidebar {
        width: f32,
        collapsed: bool,
    }

    #[test]
    fn values_survive_a_reload() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ui.toml");
        let mut p = Prefs::load(path.clone());
        p.set(
            "explorer.left",
            &Sidebar {
                width: 280.,
                collapsed: false,
            },
        );
        p.set("processes.columns", &vec!["pid", "user"]);
        let p = Prefs::load(path);
        assert_eq!(
            p.get::<Sidebar>("explorer.left"),
            Some(Sidebar {
                width: 280.,
                collapsed: false
            })
        );
        assert_eq!(p.get::<Vec<String>>("processes.columns").unwrap(), ["pid", "user"]);
    }

    #[test]
    fn an_edit_by_hand_is_noticed_and_reloaded_but_our_own_writes_are_not() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ui.toml");
        let mut p = Prefs::load(path.clone());
        p.set("app.refresh", &5);
        assert!(!p.changed_on_disk(), "our own write is not an outside change");
        std::fs::write(
            &path,
            "\"app.refresh\" = 10\n\"display.temperature\" = \"fahrenheit\"\n",
        )
        .unwrap();
        assert!(p.changed_on_disk());
        p.reload();
        assert!(!p.changed_on_disk());
        assert_eq!(p.get::<u64>("app.refresh"), Some(10));
    }

    #[test]
    fn a_save_keeps_what_another_program_wrote_meanwhile() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ui.toml");
        let mut app = Prefs::load(path.clone());
        app.set("ask.assistant", &"Claude");
        Prefs::load(path.clone()).set("ask.assistant", &"Codex, by a command");
        app.set("app.refresh", &5);
        let now = Prefs::load(path.clone());
        assert_eq!(now.get::<String>("ask.assistant").unwrap(), "Codex, by a command");
        assert_eq!(now.get::<u64>("app.refresh"), Some(5));

        std::fs::write(&path, "half a li").unwrap();
        app.set("app.refresh", &6);
        let now = Prefs::load(path);
        assert!(
            now.get::<String>("ask.assistant").is_some(),
            "a broken file costs nothing"
        );
    }

    #[test]
    fn retain_keeps_only_the_chosen_keys_on_disk() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ui.toml");
        let mut p = Prefs::load(path.clone());
        p.set("app.refresh", &5);
        p.set("processes.columns", &vec!["pid"]);
        p.retain(|k| k.starts_with("app."));
        let p = Prefs::load(path);
        assert_eq!(p.get::<u64>("app.refresh"), Some(5));
        assert_eq!(p.get::<Vec<String>>("processes.columns"), None);
    }

    #[test]
    fn a_broken_or_reshaped_value_falls_back_to_the_default() {
        // a hand-edited or older file must not stop the app; callers use their default instead
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ui.toml");
        std::fs::write(&path, "[\"explorer.left\"]\nwidth = \"wide\"\n").unwrap();
        assert_eq!(Prefs::load(path.clone()).get::<Sidebar>("explorer.left"), None);
        std::fs::write(&path, "not toml at all [[[").unwrap();
        assert_eq!(Prefs::load(path).get::<Sidebar>("explorer.left"), None);
    }
}
