//! Favorites ("starred" files): `$XDG_DATA_HOME/curator/favorites.json`.
//!
//! Videos, music and pictures of the configured folders can be starred in their start
//! options (long press). The home screen then shows a "Favorites" tile, which lists them
//! newest opened first, filtered by kind or folder. Like `recent.rs`, paths are stored
//! relative to the folder (subfolder names + file name) and checked again when shown
//! (`library::file_entry`), so nothing outside the folder or hidden by its filter appears.
//! Folder ids are unique across home screens, so each home screen shows only its own.

use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::library::EntryKind;
use crate::store;

/// At most this many are kept (the oldest opened go first).
const KEPT: usize = 2000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Video,
    Audio,
    Image,
}

impl Kind {
    /// Files only: folders can't be starred.
    pub fn of(kind: EntryKind) -> Option<Self> {
        match kind {
            EntryKind::Video => Some(Kind::Video),
            EntryKind::Audio => Some(Kind::Audio),
            EntryKind::Image => Some(Kind::Image),
            EntryKind::Folder => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Item {
    /// The configured folder's id.
    pub folder: String,
    /// Subfolder names below the configured folder.
    pub sub: Vec<String>,
    pub name: String,
    pub kind: Kind,
    /// Unix seconds: starred, last opened (starring counts as opened).
    pub added: u64,
    pub opened: u64,
}

impl Item {
    fn is(&self, folder: &str, sub: &[String], name: &str) -> bool {
        self.folder == folder && self.sub == sub && self.name == name
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Favorites {
    #[serde(default)]
    pub items: Vec<Item>,
}

/// What the favorites list shows.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Filter {
    /// `None`: every kind.
    pub kind: Option<Kind>,
    /// `None`: every folder.
    pub folder: Option<String>,
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

impl Favorites {
    pub fn load() -> Self {
        store::favorites_path()
            .and_then(|p| store::load(&p))
            .unwrap_or_default()
    }

    fn save(&self) {
        let Some(path) = store::favorites_path() else {
            return;
        };
        if let Err(e) = store::save(&path, self) {
            log::warn!("could not save the favorites: {e}");
        }
    }

    pub fn contains(&self, folder: &str, sub: &[String], name: &str) -> bool {
        self.items.iter().any(|i| i.is(folder, sub, name))
    }

    /// Star or unstar a file; returns whether it is starred now.
    pub fn toggle(
        &mut self,
        folder: &str,
        sub: &[String],
        name: &str,
        kind: Kind,
        at: u64,
    ) -> bool {
        if self.contains(folder, sub, name) {
            self.items.retain(|i| !i.is(folder, sub, name));
            return false;
        }
        self.items.push(Item {
            folder: folder.to_owned(),
            sub: sub.to_vec(),
            name: name.to_owned(),
            kind,
            added: at,
            opened: at,
        });
        if self.items.len() > KEPT {
            self.items.sort_by_key(|i| std::cmp::Reverse(i.opened));
            self.items.truncate(KEPT);
        }
        true
    }

    /// A starred file was opened (does nothing for others).
    pub fn mark_opened(&mut self, folder: &str, sub: &[String], name: &str, at: u64) -> bool {
        match self.items.iter_mut().find(|i| i.is(folder, sub, name)) {
            Some(item) => {
                item.opened = at;
                true
            }
            None => false,
        }
    }

    /// The favorites of these folders (`folders`: the home screen's folder ids) that the
    /// filter lets through, last opened first.
    pub fn list(&self, folders: &[&str], filter: &Filter) -> Vec<Item> {
        let mut items: Vec<Item> = self
            .items
            .iter()
            .filter(|i| folders.contains(&i.folder.as_str()))
            .filter(|i| filter.kind.is_none_or(|k| k == i.kind))
            .filter(|i| filter.folder.as_ref().is_none_or(|f| *f == i.folder))
            .cloned()
            .collect();
        items.sort_by(|a, b| {
            b.opened
                .cmp(&a.opened)
                .then_with(|| b.added.cmp(&a.added))
                .then_with(|| crate::library::natural_cmp(&a.name, &b.name))
        });
        items
    }
}

/// Star or unstar a file (read, change, write); returns whether it is starred now.
pub fn toggle(folder: &str, sub: &[String], name: &str, kind: Kind) -> bool {
    let mut favorites = Favorites::load();
    let starred = favorites.toggle(folder, sub, name, kind, now());
    favorites.save();
    starred
}

/// Note that a file was opened, if it is a favorite (for "last opened first").
pub fn opened(folder: &str, sub: &[String], name: &str) {
    let mut favorites = Favorites::load();
    if favorites.mark_opened(folder, sub, name, now()) {
        favorites.save();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sub(parts: &[&str]) -> Vec<String> {
        parts.iter().map(|s| s.to_string()).collect()
    }

    fn names(items: &[Item]) -> Vec<&str> {
        items.iter().map(|i| i.name.as_str()).collect()
    }

    #[test]
    fn toggles_and_tells_files_apart() {
        let mut f = Favorites::default();
        assert!(f.toggle("movies", &sub(&["A"]), "x.mkv", Kind::Video, 1));
        assert!(f.contains("movies", &sub(&["A"]), "x.mkv"));
        // Same name elsewhere is another file.
        assert!(!f.contains("movies", &sub(&["B"]), "x.mkv"));
        assert!(!f.contains("shows", &sub(&["A"]), "x.mkv"));
        assert!(!f.toggle("movies", &sub(&["A"]), "x.mkv", Kind::Video, 2));
        assert!(f.items.is_empty());
    }

    #[test]
    fn last_opened_first_and_filters() {
        let mut f = Favorites::default();
        f.toggle("movies", &[], "a.mkv", Kind::Video, 10);
        f.toggle("music", &sub(&["Album"]), "b.mp3", Kind::Audio, 20);
        f.toggle("photos", &[], "c.jpg", Kind::Image, 30);
        f.toggle("movies", &[], "d.jpg", Kind::Image, 40);
        let all = ["movies", "music", "photos"];
        assert_eq!(
            names(&f.list(&all, &Filter::default())),
            ["d.jpg", "c.jpg", "b.mp3", "a.mkv"]
        );
        assert!(f.mark_opened("movies", &[], "a.mkv", 50));
        assert!(!f.mark_opened("movies", &[], "gone.mkv", 50));
        assert_eq!(names(&f.list(&all, &Filter::default()))[0], "a.mkv");

        let images = Filter {
            kind: Some(Kind::Image),
            folder: None,
        };
        assert_eq!(names(&f.list(&all, &images)), ["d.jpg", "c.jpg"]);
        let movies = Filter {
            kind: None,
            folder: Some("movies".into()),
        };
        assert_eq!(names(&f.list(&all, &movies)), ["a.mkv", "d.jpg"]);
        let both = Filter {
            kind: Some(Kind::Image),
            folder: Some("movies".into()),
        };
        assert_eq!(names(&f.list(&all, &both)), ["d.jpg"]);
    }

    #[test]
    fn only_the_home_screens_own_folders() {
        let mut f = Favorites::default();
        f.toggle("kids-movies", &[], "a.mkv", Kind::Video, 1);
        f.toggle("parents-movies", &[], "b.mkv", Kind::Video, 2);
        assert_eq!(
            names(&f.list(&["kids-movies"], &Filter::default())),
            ["a.mkv"]
        );
        // A folder filter naming another home screen's folder shows nothing.
        let other = Filter {
            kind: None,
            folder: Some("parents-movies".into()),
        };
        assert!(f.list(&["kids-movies"], &other).is_empty());
    }

    #[test]
    fn keeps_a_limited_number() {
        let mut f = Favorites::default();
        for i in 0..(KEPT as u64 + 5) {
            f.toggle("m", &[], &format!("{i}.mkv"), Kind::Video, i);
        }
        assert_eq!(f.items.len(), KEPT);
        assert!(!f.contains("m", &[], "0.mkv"));
        assert!(f.contains("m", &[], &format!("{}.mkv", KEPT + 4)));
    }
}
