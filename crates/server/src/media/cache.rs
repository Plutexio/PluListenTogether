//! The on-disk cache of downloaded audio, evicting the least recently used
//! files once over the size limit.

use std::collections::HashMap;
use std::fs;
use std::io;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use plulistentogether_protocol::{Source, TrackRef};
use sha2::{Digest, Sha256};

/// Tracks that sit in the queue of a live session. The cache never evicts
/// their files, so a queued track is still there when its turn comes.
/// Reference counted: several sessions (or entries) may hold the same track.
#[derive(Clone, Default)]
pub struct Pins(Arc<Mutex<HashMap<TrackRef, usize>>>);

impl Pins {
    pub fn pin(&self, t: &TrackRef) {
        *self.0.lock().unwrap().entry(t.clone()).or_insert(0) += 1;
    }

    pub fn unpin(&self, t: &TrackRef) {
        let mut map = self.0.lock().unwrap();
        if let Some(n) = map.get_mut(t) {
            *n -= 1;
            if *n == 0 {
                map.remove(t);
            }
        }
    }

    pub fn is_pinned(&self, t: &TrackRef) -> bool {
        self.0.lock().unwrap().contains_key(t)
    }
}

struct Item {
    size: u64,
    last_used: u64,
}

#[derive(Default)]
struct Inner {
    /// Keyed by file name.
    items: HashMap<String, Item>,
    total: u64,
    clock: u64,
}

pub struct MediaCache {
    dir: PathBuf,
    limit_bytes: u64,
    pins: Pins,
    inner: Mutex<Inner>,
}

fn file_name(t: &TrackRef, suffix: &str) -> String {
    let source = match t.source {
        Source::Spotify => "spotify",
        Source::Youtube => "youtube",
        Source::Soundcloud => "soundcloud",
    };
    let digest = Sha256::digest(format!("{source}:{}", t.id));
    let hex: String = digest.iter().take(16).map(|b| format!("{b:02x}")).collect();
    format!("{hex}{suffix}")
}

impl MediaCache {
    /// Creates the directory if needed, indexes the files already in it (the
    /// oldest by modification time count as least recently used) and deletes
    /// leftovers of interrupted downloads.
    pub fn open(dir: PathBuf, limit_bytes: u64, pins: Pins) -> io::Result<MediaCache> {
        fs::create_dir_all(&dir)?;
        let mut found = Vec::new();
        for entry in fs::read_dir(&dir)? {
            let entry = entry?;
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.contains(".part") {
                let _ = fs::remove_file(entry.path());
            } else if name.ends_with(".m4a") {
                let meta = entry.metadata()?;
                found.push((meta.modified().ok(), name, meta.len()));
            }
        }
        found.sort();
        let mut inner = Inner::default();
        for (_, name, size) in found {
            inner.clock += 1;
            let last_used = inner.clock;
            inner.total += size;
            inner.items.insert(name, Item { size, last_used });
        }
        Ok(MediaCache {
            dir,
            limit_bytes,
            pins,
            inner: Mutex::new(inner),
        })
    }

    /// File names of the pinned tracks.
    fn pinned_names(&self) -> std::collections::HashSet<String> {
        let map = self.pins.0.lock().unwrap();
        map.keys().map(|t| file_name(t, ".m4a")).collect()
    }

    pub fn path_for(&self, t: &TrackRef) -> PathBuf {
        self.dir.join(file_name(t, ".m4a"))
    }

    pub fn part_path_for(&self, t: &TrackRef) -> PathBuf {
        self.dir.join(file_name(t, ".part.m4a"))
    }

    /// Whether the files are far over the limit, which only happens when the
    /// live queues pin more than the cache may hold. New downloads then wait
    /// for the queues to shrink.
    pub fn over_hard_limit(&self) -> bool {
        self.inner.lock().unwrap().total > self.limit_bytes.saturating_mul(2)
    }

    /// Deletes what an unfinished download of `t` left in the directory:
    /// partial files and yt-dlp's `.ytdl` state, whatever their extension.
    pub async fn remove_leftovers(&self, t: &TrackRef) {
        let prefix = file_name(t, "");
        let Ok(mut dir) = tokio::fs::read_dir(&self.dir).await else {
            return;
        };
        while let Ok(Some(entry)) = dir.next_entry().await {
            let name = entry.file_name().to_string_lossy().into_owned();
            if let Some(rest) = name.strip_prefix(&prefix)
                && (rest.starts_with(".part") || rest.starts_with(".ytdl"))
            {
                let _ = tokio::fs::remove_file(entry.path()).await;
            }
        }
    }

    pub fn contains(&self, t: &TrackRef) -> bool {
        self.inner
            .lock()
            .unwrap()
            .items
            .contains_key(&file_name(t, ".m4a"))
    }

    pub fn touch(&self, t: &TrackRef) {
        let mut inner = self.inner.lock().unwrap();
        inner.clock += 1;
        let clock = inner.clock;
        if let Some(item) = inner.items.get_mut(&file_name(t, ".m4a")) {
            item.last_used = clock;
        }
    }

    /// Registers the finished file of `t` and evicts the least recently used
    /// others, except pinned ones, until everything fits in the limit.
    pub fn insert(&self, t: &TrackRef) -> io::Result<()> {
        let name = file_name(t, ".m4a");
        let size = fs::metadata(self.dir.join(&name))?.len();
        let mut inner = self.inner.lock().unwrap();
        inner.clock += 1;
        let last_used = inner.clock;
        if let Some(old) = inner.items.insert(name.clone(), Item { size, last_used }) {
            inner.total -= old.size;
        }
        inner.total += size;
        let pinned = self.pinned_names();
        while inner.total > self.limit_bytes {
            let victim = inner
                .items
                .iter()
                .filter(|(n, _)| **n != name && !pinned.contains(*n))
                .min_by_key(|(_, i)| i.last_used)
                .map(|(n, _)| n.clone());
            let Some(victim) = victim else {
                tracing::warn!("cache over its limit: every remaining file is in a live queue");
                break;
            };
            let item = inner.items.remove(&victim).expect("just found");
            inner.total -= item.size;
            let _ = fs::remove_file(self.dir.join(&victim));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(id: &str) -> TrackRef {
        TrackRef {
            source: Source::Youtube,
            id: id.into(),
        }
    }

    fn put(c: &MediaCache, id: &str, bytes: usize) {
        fs::write(c.path_for(&t(id)), vec![0u8; bytes]).unwrap();
        c.insert(&t(id)).unwrap();
    }

    #[test]
    fn cache_evicts_least_recently_used() {
        let dir = tempfile::tempdir().unwrap();
        let c = MediaCache::open(dir.path().to_owned(), 25, Pins::default()).unwrap();
        put(&c, "a", 10);
        put(&c, "b", 10);
        c.touch(&t("a"));
        put(&c, "c", 10);
        assert!(c.contains(&t("a")) && c.contains(&t("c")));
        assert!(!c.contains(&t("b")));
        assert!(c.path_for(&t("a")).exists() && c.path_for(&t("c")).exists());
        assert!(!c.path_for(&t("b")).exists());
    }

    #[tokio::test]
    async fn leftovers_of_a_download_are_removed() {
        let dir = tempfile::tempdir().unwrap();
        let c = MediaCache::open(dir.path().to_owned(), 100, Pins::default()).unwrap();
        let base = c.path_for(&t("a")).with_extension("");
        let other = c.path_for(&t("b")).with_extension("");
        let names = [
            (&base, ".part.m4a"),
            (&base, ".part.webm"),
            (&base, ".part.webm.part"),
            (&base, ".ytdl"),
            (&other, ".part.m4a"),
        ];
        for (b, ext) in names {
            fs::write(format!("{}{ext}", b.display()), b"x").unwrap();
        }
        c.remove_leftovers(&t("a")).await;
        let left: Vec<_> = fs::read_dir(dir.path()).unwrap().collect();
        assert_eq!(left.len(), 1);
    }

    #[test]
    fn cache_open_removes_part_files() {
        let dir = tempfile::tempdir().unwrap();
        let part = dir.path().join("abc.part.m4a");
        let old = dir.path().join("0123.m4a");
        fs::write(&part, b"x").unwrap();
        fs::write(&old, b"xyz").unwrap();
        let _c = MediaCache::open(dir.path().to_owned(), 100, Pins::default()).unwrap();
        assert!(!part.exists());
        assert!(old.exists());
    }

    #[test]
    fn paths_are_stable_and_distinct() {
        let dir = tempfile::tempdir().unwrap();
        let c = MediaCache::open(dir.path().to_owned(), 100, Pins::default()).unwrap();
        assert_eq!(c.path_for(&t("a")), c.path_for(&t("a")));
        assert_ne!(c.path_for(&t("a")), c.path_for(&t("b")));
        assert!(
            c.part_path_for(&t("a"))
                .to_string_lossy()
                .ends_with(".part.m4a")
        );
    }

    #[test]
    fn pinned_files_survive_eviction() {
        let dir = tempfile::tempdir().unwrap();
        let pins = Pins::default();
        let c = MediaCache::open(dir.path().to_owned(), 25, pins.clone()).unwrap();
        put(&c, "a", 10);
        pins.pin(&t("a"));
        put(&c, "b", 10);
        put(&c, "c", 10);
        assert!(c.contains(&t("a")) && c.contains(&t("c")));
        assert!(!c.contains(&t("b")));
        assert!(c.path_for(&t("a")).exists());
    }

    #[test]
    fn all_pinned_goes_over_limit_without_panic() {
        // RF5: the new file is stored even when nothing can be evicted.
        let dir = tempfile::tempdir().unwrap();
        let pins = Pins::default();
        let c = MediaCache::open(dir.path().to_owned(), 15, pins.clone()).unwrap();
        put(&c, "a", 10);
        pins.pin(&t("a"));
        put(&c, "b", 10);
        assert!(c.contains(&t("a")) && c.contains(&t("b")));
        assert!(c.path_for(&t("b")).exists());
    }

    #[test]
    fn unpinned_files_are_evicted_again() {
        let dir = tempfile::tempdir().unwrap();
        let pins = Pins::default();
        let c = MediaCache::open(dir.path().to_owned(), 15, pins.clone()).unwrap();
        put(&c, "a", 10);
        pins.pin(&t("a"));
        pins.unpin(&t("a"));
        put(&c, "b", 10);
        assert!(!c.contains(&t("a")));
    }

    #[test]
    fn pins_count_references() {
        let pins = Pins::default();
        pins.pin(&t("a"));
        pins.pin(&t("a"));
        pins.unpin(&t("a"));
        assert!(pins.is_pinned(&t("a")));
        pins.unpin(&t("a"));
        assert!(!pins.is_pinned(&t("a")));
        pins.unpin(&t("a")); // extra unpin is harmless
        assert!(!pins.is_pinned(&t("a")));
    }
}
