//! Search over the file and folder names of a home screen's folders (`home.search`).
//!
//! An index per folder holds only names (no metadata): every subfolder and every file the
//! folder's filter shows, found with the folder browser's own rules (`library::list`: no
//! hidden names, nothing outside the folder, symlinks only inside it). It is built in a
//! background thread and kept in `$XDG_CACHE_HOME/curator/search/<folder id>.json`. It is
//! built again when the folder's path or filter changes, when it is a day old, and on
//! request (admin panel: "Rebuild the search index").
//!
//! Matching: case-insensitive; every word of the query must be in the entry's path (the
//! folder's name, subfolders and the name), in any order.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};

use crate::config::FolderSettings;
use crate::library::{self, EntryKind, Filter};
use crate::store;

/// Rebuilt after this long, so new files turn up without the button.
const MAX_AGE_SECS: i64 = 24 * 3600;
/// Guards against a huge share (or a loop the visited check doesn't catch).
const MAX_ENTRIES: usize = 300_000;
const MAX_DEPTH: usize = 40;
/// A folder that couldn't be read is tried again after this long (or with the button).
const RETRY_SECS: i64 = 5 * 60;
/// Shown at most.
pub const MAX_RESULTS: usize = 200;

/// What an index was built for: changes rebuild it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Signature {
    pub path: String,
    pub video: bool,
    pub audio: bool,
    pub images: bool,
}

impl From<&FolderSettings> for Signature {
    fn from(f: &FolderSettings) -> Self {
        Self {
            path: f.path.clone(),
            video: f.video,
            audio: f.audio,
            images: f.images,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Folder,
    Video,
    Audio,
    Image,
}

impl From<EntryKind> for Kind {
    fn from(k: EntryKind) -> Self {
        match k {
            EntryKind::Folder => Kind::Folder,
            EntryKind::Video => Kind::Video,
            EntryKind::Audio => Kind::Audio,
            EntryKind::Image => Kind::Image,
        }
    }
}

impl From<Kind> for EntryKind {
    fn from(k: Kind) -> Self {
        match k {
            Kind::Folder => EntryKind::Folder,
            Kind::Video => EntryKind::Video,
            Kind::Audio => EntryKind::Audio,
            Kind::Image => EntryKind::Image,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct IndexEntry {
    /// Folder names below the configured folder, then the name, joined with "/".
    pub path: String,
    pub kind: Kind,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FolderIndex {
    pub signature: Signature,
    /// Unix time.
    pub built: i64,
    pub entries: Vec<IndexEntry>,
    /// The paths in lower case, for matching (not stored).
    #[serde(skip)]
    lower: Vec<String>,
}

impl FolderIndex {
    pub fn new(signature: Signature, built: i64, entries: Vec<IndexEntry>) -> Self {
        let mut index = Self {
            signature,
            built,
            entries,
            lower: Vec::new(),
        };
        index.prepare();
        index
    }

    fn prepare(&mut self) {
        self.lower = self.entries.iter().map(|e| e.path.to_lowercase()).collect();
    }
}

/// All names in `root` (read-only, the folder browser's rules), folders before their
/// contents.
pub fn build(root: &Path, filter: &Filter) -> Result<Vec<IndexEntry>, String> {
    let mut entries = Vec::new();
    let mut visited = HashSet::new();
    if let Ok(root) = root.canonicalize() {
        visited.insert(root);
    }
    // (folder names below the root, depth)
    let mut todo: VecDeque<Vec<String>> = VecDeque::from([Vec::new()]);
    let mut first = true;
    while let Some(sub) = todo.pop_front() {
        let listed = match library::list(root, &sub, filter) {
            Ok(listed) => listed,
            Err(e) if first => return Err(e), // the folder itself can't be read
            Err(e) => {
                log::debug!("search index: skipping {}: {e}", sub.join("/"));
                continue;
            }
        };
        first = false;
        for entry in listed {
            if entries.len() >= MAX_ENTRIES {
                log::warn!(
                    "search index of {}: stopped at {MAX_ENTRIES} names",
                    root.display()
                );
                return Ok(entries);
            }
            let mut path = sub.clone();
            path.push(entry.name.clone());
            if entry.kind == EntryKind::Folder {
                // A symlink to a folder already seen (or a loop) is listed, not entered.
                if path.len() <= MAX_DEPTH && visited.insert(entry.path.clone()) {
                    todo.push_back(path.clone());
                }
            }
            entries.push(IndexEntry {
                path: path.join("/"),
                kind: entry.kind.into(),
            });
        }
    }
    Ok(entries)
}

/// Lower-case words of a query.
pub fn words(query: &str) -> Vec<String> {
    query.split_whitespace().map(str::to_lowercase).collect()
}

/// A found file or folder.
#[derive(Debug, Clone, PartialEq)]
pub struct Hit {
    pub folder_id: String,
    /// Folder names below the configured folder.
    pub sub: Vec<String>,
    pub name: String,
    pub kind: Kind,
}

/// Search the indexes of `folders` (id, shown name) for entries containing every word.
/// Entries whose own name has every word come first; at most `MAX_RESULTS`.
pub fn search(
    indexes: &HashMap<String, Arc<FolderIndex>>,
    folders: &[(String, String)],
    query: &str,
) -> Vec<Hit> {
    let words = words(query);
    if words.is_empty() {
        return Vec::new();
    }
    let mut by_name = Vec::new();
    let mut by_path = Vec::new();
    for (id, name) in folders {
        let Some(index) = indexes.get(id) else {
            continue;
        };
        let folder_name = name.to_lowercase();
        for (entry, lower) in index.entries.iter().zip(&index.lower) {
            let in_path = |w: &String| lower.contains(w.as_str()) || folder_name.contains(w);
            if !words.iter().all(in_path) {
                continue;
            }
            let own_name = lower.rsplit('/').next().unwrap_or(lower);
            let hit = || {
                let mut sub: Vec<String> = entry.path.split('/').map(str::to_string).collect();
                let name = sub.pop().unwrap_or_default();
                Hit {
                    folder_id: id.clone(),
                    sub,
                    name,
                    kind: entry.kind,
                }
            };
            if words.iter().all(|w| own_name.contains(w.as_str())) {
                if by_name.len() < MAX_RESULTS {
                    by_name.push(hit());
                }
            } else if by_path.len() < MAX_RESULTS {
                by_path.push(hit());
            }
        }
    }
    by_name.extend(by_path);
    by_name.truncate(MAX_RESULTS);
    by_name
}

/// The indexes and what the indexer is doing (shared with the control socket).
#[derive(Default)]
pub struct State {
    pub indexes: HashMap<String, Arc<FolderIndex>>,
    /// Waiting or being built.
    pub pending: HashSet<String>,
    /// Folders that couldn't be read, and when.
    failed: HashMap<String, i64>,
    /// Counts every change of `indexes` (search results are made again).
    pub generation: u64,
}

pub type Shared = Arc<Mutex<State>>;

struct Job {
    id: String,
    signature: Signature,
}

/// Builds indexes one after the other in a background thread.
pub struct Indexer {
    pub shared: Shared,
    jobs: Sender<Job>,
}

fn index_path(dir: &Path, id: &str) -> PathBuf {
    dir.join(format!("{id}.json"))
}

impl Indexer {
    pub fn spawn(shared: Shared, repaint: impl Fn() + Send + 'static) -> Self {
        let (jobs, rx) = mpsc::channel::<Job>();
        let state = shared.clone();
        std::thread::spawn(move || {
            for job in rx {
                let started = std::time::Instant::now();
                let filter = Filter {
                    video: job.signature.video,
                    audio: job.signature.audio,
                    images: job.signature.images,
                };
                let result = build(Path::new(&job.signature.path), &filter);
                let mut state = state.lock().unwrap_or_else(|p| p.into_inner());
                state.pending.remove(&job.id);
                match result {
                    Ok(entries) => {
                        log::info!(
                            "search index of {}: {} names in {:.1} s",
                            job.id,
                            entries.len(),
                            started.elapsed().as_secs_f32()
                        );
                        let index = FolderIndex::new(
                            job.signature,
                            chrono::Local::now().timestamp(),
                            entries,
                        );
                        if let Some(dir) = store::search_index_dir() {
                            let path = index_path(&dir, &job.id);
                            if let Err(e) = std::fs::create_dir_all(&dir)
                                .and_then(|()| store::save(&path, &index))
                            {
                                log::warn!("could not save the search index: {e}");
                            }
                        }
                        state.failed.remove(&job.id);
                        state.indexes.insert(job.id, Arc::new(index));
                    }
                    Err(e) => {
                        log::warn!("search index of {}: {e}", job.id);
                        state.indexes.remove(&job.id);
                        state
                            .failed
                            .insert(job.id, chrono::Local::now().timestamp());
                    }
                }
                state.generation += 1;
                drop(state);
                repaint();
            }
        });
        Self { shared, jobs }
    }

    /// Make the indexes match `wanted` (folder id, what it shows): load stored ones, build
    /// missing, changed and old ones (`force`: all of them), forget the others.
    pub fn sync(&self, wanted: &[(String, Signature)], force: bool) {
        let now = chrono::Local::now().timestamp();
        let dir = store::search_index_dir();
        let mut state = self.shared.lock().unwrap_or_else(|p| p.into_inner());
        let ids: HashSet<&str> = wanted.iter().map(|(id, _)| id.as_str()).collect();
        let before = state.indexes.len();
        state.indexes.retain(|id, _| ids.contains(id.as_str()));
        if state.indexes.len() != before {
            state.generation += 1;
        }
        if force {
            state.failed.clear();
        }
        for (id, signature) in wanted {
            if !state.indexes.contains_key(id)
                && let Some(dir) = &dir
                && let Some(mut stored) = store::load::<FolderIndex>(&index_path(dir, id))
            {
                stored.prepare();
                state.indexes.insert(id.clone(), Arc::new(stored));
                state.generation += 1;
            }
            let failed_lately = state
                .failed
                .get(id)
                .is_some_and(|t| now - t < RETRY_SECS && *t <= now);
            let current = state.indexes.get(id);
            let fresh = current.is_some_and(|i| {
                &i.signature == signature && now - i.built < MAX_AGE_SECS && i.built <= now
            });
            if (force || !(fresh || failed_lately)) && state.pending.insert(id.clone()) {
                let _ = self.jobs.send(Job {
                    id: id.clone(),
                    signature: signature.clone(),
                });
            }
        }
        drop(state);
        // Stored indexes of folders that are gone (only our own file names).
        if let Some(dir) = dir
            && let Ok(read) = std::fs::read_dir(&dir)
        {
            for item in read.flatten() {
                let name = item.file_name().to_string_lossy().into_owned();
                if let Some(id) = name.strip_suffix(".json")
                    && !ids.contains(id)
                    && crate::config::is_valid_id(id)
                {
                    let _ = std::fs::remove_file(item.path());
                }
            }
        }
    }
}

/// For the admin panel: the index of a home screen's folders.
pub fn status(shared: &Shared, enabled: bool, folder_ids: &[String]) -> serde_json::Value {
    let state = shared.lock().unwrap_or_else(|p| p.into_inner());
    let indexed: Vec<&Arc<FolderIndex>> = folder_ids
        .iter()
        .filter_map(|id| state.indexes.get(id))
        .collect();
    serde_json::json!({
        "enabled": enabled,
        "building": folder_ids.iter().any(|id| state.pending.contains(id)),
        "folders": folder_ids.len(),
        "indexed_folders": indexed.len(),
        "entries": indexed.iter().map(|i| i.entries.len()).sum::<usize>(),
        "built_at": indexed.iter().map(|i| i.built).min(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("curator-search-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn touch(path: &Path) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, b"").unwrap();
    }

    #[test]
    fn index_follows_the_folder_rules() {
        let base = scratch("rules");
        let root = base.join("movies");
        touch(&root.join("Frozen/Frozen 2.mkv"));
        touch(&root.join("Frozen/notes.pdf")); // filtered out
        touch(&root.join("Frozen/.hidden.mkv"));
        touch(&root.join(".secret/x.mkv"));
        touch(&root.join("Cars.mp4"));
        touch(&base.join("outside/evil.mkv"));
        std::os::unix::fs::symlink(base.join("outside"), root.join("link-out")).unwrap();
        std::os::unix::fs::symlink(&root, root.join("Frozen/loop")).unwrap();
        let filter = Filter {
            video: true,
            audio: false,
            images: false,
        };
        let entries = build(&root, &filter).unwrap();
        let mut paths: Vec<&str> = entries.iter().map(|e| e.path.as_str()).collect();
        paths.sort();
        // The loop is listed (a folder inside) but not entered again.
        assert_eq!(
            paths,
            ["Cars.mp4", "Frozen", "Frozen/Frozen 2.mkv", "Frozen/loop"]
        );
        assert!(build(&base.join("missing"), &filter).is_err());
        let _ = std::fs::remove_dir_all(base);
    }

    fn index(paths: &[(&str, Kind)]) -> Arc<FolderIndex> {
        let sig = Signature {
            path: "/m".into(),
            video: true,
            audio: false,
            images: false,
        };
        let entries = paths
            .iter()
            .map(|(p, k)| IndexEntry {
                path: p.to_string(),
                kind: *k,
            })
            .collect();
        Arc::new(FolderIndex::new(sig, 0, entries))
    }

    #[test]
    fn all_words_in_any_order_ignoring_case() {
        let indexes = HashMap::from([
            (
                "movies".to_string(),
                index(&[
                    ("Frozen", Kind::Folder),
                    ("Frozen/Frozen 2.mkv", Kind::Video),
                    ("Frozen/Making of.mkv", Kind::Video),
                    ("Cars.mp4", Kind::Video),
                ]),
            ),
            (
                "hidden".to_string(),
                index(&[("Frozen 3.mkv", Kind::Video)]),
            ),
        ]);
        let folders = vec![("movies".to_string(), "Movies".to_string())];
        let names = |q: &str| -> Vec<String> {
            search(&indexes, &folders, q)
                .into_iter()
                .map(|h| {
                    let mut p = h.sub.clone();
                    p.push(h.name);
                    p.join("/")
                })
                .collect()
        };
        assert_eq!(
            names("FROZEN"),
            ["Frozen", "Frozen/Frozen 2.mkv", "Frozen/Making of.mkv"]
        );
        // Both words, any order; the one with both in its own name first.
        assert_eq!(names("2 frozen"), ["Frozen/Frozen 2.mkv"]);
        assert_eq!(names("making frozen"), ["Frozen/Making of.mkv"]);
        // The folder's own name counts too.
        assert_eq!(names("movies cars"), ["Cars.mp4"]);
        assert!(names("frozen zebra").is_empty());
        assert!(names("   ").is_empty());
        // Folders of other home screens are never searched.
        assert!(!names("frozen").iter().any(|n| n == "Frozen 3.mkv"));
        let hit = &search(&indexes, &folders, "frozen 2")[0];
        assert_eq!(
            (hit.sub.clone(), hit.name.as_str()),
            (vec!["Frozen".to_string()], "Frozen 2.mkv")
        );
    }

    #[test]
    fn stored_index_roundtrip() {
        let i = index(&[("A/b.mkv", Kind::Video)]);
        let json = serde_json::to_string(&*i).unwrap();
        let mut back: FolderIndex = serde_json::from_str(&json).unwrap();
        back.prepare();
        assert_eq!(back, *i);
    }
}
