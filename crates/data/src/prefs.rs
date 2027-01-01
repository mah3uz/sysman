use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
#[cfg(not(any(test, feature = "test-support")))]
use std::sync::OnceLock;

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
    /// The last change could not be written.
    unsaved: bool,
}

impl Prefs {
    pub fn load(path: PathBuf) -> Self {
        let stamp = Stamp::of(&path);
        let values = read(&path).unwrap_or_default();
        Self {
            path,
            values,
            stamp,
            unsaved: false,
        }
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
        self.take_in();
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

    /// As `get`, but what another sysman wrote since counts. The file is not taken in by that.
    pub fn get_as_on_disk<T: DeserializeOwned>(&self, key: &str) -> Option<T> {
        let theirs = self.changed_on_disk().then(|| read(&self.path)).flatten();
        let theirs = theirs.and_then(|mut values| values.remove(key)?.try_into().ok());
        theirs.or_else(|| self.get(key))
    }

    pub fn set<T: Serialize>(&mut self, key: &str, value: &T) {
        if let Err(e) = self.try_set(key, value) {
            eprintln!("sysman: could not save {}: {e}", self.path.display());
        }
    }

    /// After a failure the value holds until the app ends.
    pub fn try_set<T: Serialize>(&mut self, key: &str, value: &T) -> std::io::Result<()> {
        let value = toml::Value::try_from(value).map_err(std::io::Error::other)?;
        self.take_in();
        if self.values.get(key) == Some(&value) && !self.unsaved {
            return Ok(());
        }
        self.values.insert(key.to_string(), value);
        self.save()
    }

    /// The whole file is written each time, which must not undo what another program or the user wrote.
    fn take_in(&mut self) {
        if !self.changed_on_disk() {
            return;
        }
        match read(&self.path) {
            Some(values) if self.unsaved => self.values.extend(values),
            Some(values) => self.values = values,
            None => {}
        }
    }

    fn save(&mut self) -> std::io::Result<()> {
        self.unsaved = true;
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let text = toml::to_string(&self.values).map_err(std::io::Error::other)?;
        // a crash mid-write must not leave a truncated file behind
        let tmp = self.path.with_extension("toml.tmp");
        std::fs::write(&tmp, text)?;
        std::fs::rename(tmp, &self.path)?;
        self.stamp = Stamp::of(&self.path);
        self.unsaved = false;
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
#[cfg(not(any(test, feature = "test-support")))]
pub fn prefs() -> &'static Mutex<Prefs> {
    static PREFS: OnceLock<Mutex<Prefs>> = OnceLock::new();
    PREFS.get_or_init(|| Mutex::new(Prefs::load(default_path())))
}

/// Tests that run beside each other must not choose for one another, so each thread has its own.
#[cfg(any(test, feature = "test-support"))]
pub fn prefs() -> &'static Mutex<Prefs> {
    thread_local! {
        static PREFS: &'static Mutex<Prefs> = Box::leak(Box::new(Mutex::new(Prefs::load(default_path()))));
    }
    PREFS.with(|prefs| *prefs)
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
    fn a_choice_of_one_test_is_none_of_another() {
        const KEY: &str = "of.another.test";
        let other = std::thread::spawn(|| prefs().lock().unwrap().set(KEY, &false));
        other.join().unwrap();
        assert_eq!(prefs().lock().unwrap().get::<bool>(KEY), None);
        prefs().lock().unwrap().set(KEY, &true);
        assert_eq!(
            prefs().lock().unwrap().get(KEY),
            Some(true),
            "it holds in the same test"
        );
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
    fn a_choice_of_another_sysman_counts_and_is_not_undone_by_the_next_save() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ui.toml");
        let mut ours = Prefs::load(path.clone());
        ours.set("ask.history", &true);
        let mut theirs = Prefs::load(path.clone());
        theirs.set("ask.history", &false);
        theirs.set("app.theme", &"dark");
        assert_eq!(ours.get_as_on_disk("ask.history"), Some(false));
        assert!(ours.changed_on_disk(), "who takes in edits by hand still sees it");
        ours.set("explorer.left", &7);
        assert_eq!(Prefs::load(path.clone()).get("ask.history"), Some(false));
        assert_eq!(Prefs::load(path.clone()).get::<u64>("explorer.left"), Some(7));

        std::fs::write(&path, "[[[ damaged").unwrap();
        assert_eq!(ours.get_as_on_disk("ask.history"), Some(false), "what is known stays");
    }

    #[test]
    fn a_choice_that_could_not_be_saved_is_told_each_time_and_holds_until_the_end() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("no folder/ui.toml");
        std::fs::write(dir.path().join("no folder"), "").unwrap();
        let mut p = Prefs::load(path.clone());
        for _ in 0..2 {
            assert!(p.try_set("ask.history", &false).is_err());
            assert_eq!(p.get_as_on_disk("ask.history"), Some(false));
        }
        std::fs::remove_file(dir.path().join("no folder")).unwrap();
        Prefs::load(path.clone()).set("app.theme", &"dark");
        p.set("app.refresh", &5);
        let now = Prefs::load(path);
        assert_eq!(now.get("ask.history"), Some(false), "it goes with the next save");
        assert_eq!(now.get::<String>("app.theme").unwrap(), "dark");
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
