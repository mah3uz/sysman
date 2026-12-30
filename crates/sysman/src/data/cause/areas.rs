use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::data::startup::clean;

const MAX_FILE: u64 = 64 * 1024;
const MAX_FILES: usize = 200;

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Area {
    pub name: String,
    pub words: Vec<String>,
    #[serde(default)]
    pub kinds: Vec<String>,
    #[serde(default)]
    pub units: Vec<String>,
    #[serde(default)]
    pub outside: Vec<String>,
    #[serde(default)]
    pub message: Vec<Message>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Message {
    pub contains: String,
    pub means: String,
    pub r#try: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct Areas {
    pub all: Vec<Area>,
    pub refused: Vec<String>,
}

impl Areas {
    pub fn built_in() -> Self {
        let mut areas = Self::default();
        for (name, text) in [
            ("sound.toml", include_str!("areas/sound.toml")),
            ("bluetooth.toml", include_str!("areas/bluetooth.toml")),
            ("network.toml", include_str!("areas/network.toml")),
        ] {
            areas.add(name, text);
        }
        areas
    }

    pub fn load() -> Self {
        let mut areas = Self::built_in();
        let config = std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .or_else(|| Some(PathBuf::from(std::env::var_os("HOME")?).join(".config")));
        for dir in ["/usr/share/sysman/areas", "/etc/sysman/areas"].map(PathBuf::from) {
            areas.add_dir(&dir);
        }
        if let Some(config) = config {
            areas.add_dir(&config.join("sysman/areas"));
        }
        areas
    }

    pub(super) fn add_dir(&mut self, dir: &Path) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        let mut files: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
        files.retain(|p| p.extension().is_some_and(|e| e == "toml"));
        files.sort();
        for path in files.into_iter().take(MAX_FILES) {
            let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
            // reading a pipe or a device left in the folder would wait for ever
            match std::fs::metadata(&path) {
                Ok(m) if m.is_file() && m.len() <= MAX_FILE => match std::fs::read_to_string(&path) {
                    Ok(text) => self.add(&name, &text),
                    Err(e) => self.refused.push(clean(&format!("{name}: {e}"))),
                },
                Ok(_) => self
                    .refused
                    .push(clean(&format!("{name}: not a file of at most 64 KB"))),
                Err(e) => self.refused.push(clean(&format!("{name}: {e}"))),
            }
        }
    }

    pub(super) fn add(&mut self, file: &str, text: &str) {
        match toml::from_str::<Area>(text) {
            Ok(area) => {
                let area = tidy(area);
                self.all.retain(|a| a.name != area.name);
                self.all.push(area);
            }
            Err(e) => self.refused.push(clean(&format!("{file}: {}", e.message()))),
        }
    }
}

fn tidy(mut area: Area) -> Area {
    area.name = clean(&area.name);
    for list in [&mut area.words, &mut area.kinds] {
        list.iter_mut().for_each(|w| *w = w.trim().to_lowercase());
        list.retain(|w| w.len() >= 2);
    }
    area.outside.iter_mut().for_each(|t| *t = clean(t));
    area.message.retain(|m| m.contains.trim().len() >= 6);
    for m in &mut area.message {
        m.contains = m.contains.to_lowercase();
        m.means = clean(&m.means);
        m.r#try = m.r#try.take().map(|t| clean(&t));
    }
    area
}
