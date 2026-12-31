use std::path::PathBuf;

use gpui::{ClipboardEntry, ClipboardItem, FocusHandle};

use crate::data::assist::{Attachment, Attachments, MOST_FILES, Notice, local};

const PASTED: &str = "Pasted picture";

/// What the user picked, dropped or pasted, before it is read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    File(PathBuf),
    Pasted(String, Vec<u8>),
}

impl Source {
    pub fn name(&self) -> String {
        match self {
            Self::File(path) => path.file_name().unwrap_or_default().to_string_lossy().into_owned(),
            Self::Pasted(name, _) => name.clone(),
        }
    }

    /// Blocks: not for the screen's thread.
    pub fn read(self) -> Result<Attachment, Notice> {
        match self {
            Self::File(path) => Attachment::read(&path),
            Self::Pasted(name, bytes) => Attachment::pasted(&name, bytes),
        }
    }
}

/// Files and pictures of the clipboard. Empty when there is text, which belongs into the field.
pub fn pasted(item: ClipboardItem) -> Vec<Source> {
    let files = item.entries.iter().filter_map(|entry| match entry {
        ClipboardEntry::ExternalPaths(paths) => Some(paths.paths()),
        _ => None,
    });
    let files: Vec<_> = files.flatten().cloned().map(Source::File).collect();
    if !files.is_empty() || item.text().is_some() {
        return files;
    }
    let pictures = item.into_entries().filter_map(|entry| match entry {
        ClipboardEntry::Image(picture) => {
            let name = format!("{PASTED}.{}", picture.format.extension());
            Some(Source::Pasted(name, picture.bytes))
        }
        _ => None,
    });
    pictures.collect()
}

/// Most file managers here copy a file as the text of where it is. Blocks: not for the screen's thread.
pub fn named(text: &str) -> Vec<PathBuf> {
    let lines: Vec<_> = text
        .lines()
        .filter(|l| !l.trim().is_empty())
        .take(MOST_FILES + 1)
        .collect();
    if lines.len() > MOST_FILES {
        return vec![];
    }
    let paths = lines.into_iter().map(|line| match line.starts_with('/') {
        true => Some(PathBuf::from(line)),
        false => local(line.trim()),
    });
    let files = paths.map(|path| path.filter(|p| p.is_file()));
    files.collect::<Option<_>>().unwrap_or_default()
}

pub struct Entry {
    pub key: u64,
    pub name: String,
    /// `None` while it is read.
    pub file: Option<Attachment>,
    /// Where the desktop keeps a screenshot of its own.
    pub left_at: Option<PathBuf>,
    pub focus: FocusHandle,
}

/// What goes along with the next message, and nowhere before that is sent.
#[derive(Default)]
pub struct Tray {
    pub entries: Vec<Entry>,
    pub refused: Vec<Notice>,
    /// Files whose names were pasted as text.
    pub named: Vec<PathBuf>,
    next: u64,
}

impl Tray {
    pub fn room(&self) -> usize {
        MOST_FILES.saturating_sub(self.entries.len())
    }

    pub fn reading(&self) -> bool {
        self.entries.iter().any(|e| e.file.is_none())
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty() && self.refused.is_empty() && self.named.is_empty()
    }

    pub fn files(&self) -> impl Iterator<Item = &Attachment> {
        self.entries.iter().filter_map(|e| e.file.as_ref())
    }

    pub fn put(&mut self, name: String, focus: FocusHandle) -> u64 {
        self.next += 1;
        self.entries.push(Entry {
            key: self.next,
            name,
            file: None,
            left_at: None,
            focus,
        });
        self.next
    }

    /// Two pictures that were pasted would not be told apart.
    pub fn free(&self, name: String) -> String {
        let Some(end) = name.strip_prefix(PASTED) else {
            return name;
        };
        let numbered = |n: usize| match n {
            1 => name.clone(),
            _ => format!("{PASTED} {n}{end}"),
        };
        let taken = |name: &String| self.entries.iter().any(|e| e.name == *name);
        (1..).map(numbered).find(|name| !taken(name)).unwrap_or_default()
    }

    pub fn has(&self, key: u64) -> bool {
        self.entries.iter().any(|e| e.key == key)
    }

    /// Does nothing when it was taken out while it was read.
    pub fn done(&mut self, key: u64, read: Result<(Attachment, Option<PathBuf>), Notice>) {
        let Some(at) = self.entries.iter().position(|e| e.key == key) else {
            return;
        };
        let fits = read.and_then(|(file, left_at)| {
            let fits = self.all(None).and_then(|mut all| all.add(file.clone()));
            fits.map_err(|why| Notice {
                title: format!("{} was not added", file.name()),
                ..why
            })?;
            Ok((file, left_at))
        });
        match fits {
            Ok((file, left_at)) => {
                let entry = &mut self.entries[at];
                file.name().clone_into(&mut entry.name);
                (entry.file, entry.left_at) = (Some(file), left_at);
            }
            Err(why) => {
                self.entries.remove(at);
                self.refused.push(why);
            }
        }
    }

    /// Takes it out, and tells where the focus goes from there.
    pub fn remove(&mut self, key: u64) -> Option<FocusHandle> {
        let at = self.entries.iter().position(|e| e.key == key)?;
        self.entries.remove(at);
        let next = self.entries.get(at).or(self.entries.last());
        next.map(|e| e.focus.clone())
    }

    /// Also more than a message can have: nothing that came back is lost.
    pub fn put_back(&mut self, files: Vec<Attachment>, mut focus: impl FnMut() -> FocusHandle) {
        for (at, file) in files.into_iter().enumerate() {
            self.next += 1;
            let entry = Entry {
                key: self.next,
                name: file.name().to_owned(),
                file: Some(file),
                left_at: None,
                focus: focus(),
            };
            self.entries.insert(at, entry);
        }
    }

    fn all(&self, sees: Option<bool>) -> Result<Attachments, Notice> {
        let mut all = Attachments::default();
        for file in self.files().filter(|file| goes(file, sees)) {
            all.add(file.clone())?;
        }
        Ok(all)
    }

    /// `None` while one of them is read: it was not seen yet.
    pub fn to_send(&self, sees: Option<bool>) -> Option<Result<Attachments, Notice>> {
        (!self.reading()).then(|| self.all(sees))
    }

    /// Pictures that the assistant can't look at stay until the user takes them out.
    pub fn sent(&mut self, sees: Option<bool>) {
        self.entries
            .retain(|e| e.file.as_ref().is_none_or(|file| !goes(file, sees)));
        self.quiet();
    }

    /// A key is never used again: a file of an earlier talk may still be read.
    pub fn clear(&mut self) {
        self.entries.clear();
        self.quiet();
    }

    /// As in [`Tray::clear`], where this one takes the place of another.
    pub fn go_on_after(&mut self, other: &Self) {
        self.next = self.next.max(other.next);
    }

    pub fn quiet(&mut self) {
        self.refused.clear();
        self.named.clear();
    }
}

pub fn goes(file: &Attachment, sees: Option<bool>) -> bool {
    !file.is_picture() || sees != Some(false)
}
