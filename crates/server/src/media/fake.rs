//! A scriptable [`Fetcher`] for tests (unit tests and, via the `test-util`
//! feature, integration tests).

use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::bail;
use async_trait::async_trait;
use plulistentogether_protocol::{Source, Track, TrackRef};

use super::fetcher::{Fetcher, Resolved};

#[derive(Default)]
struct Inner {
    tracks: Mutex<Vec<Track>>,
    fail_downloads: AtomicBool,
    fail_searches: AtomicBool,
    hang_downloads: AtomicBool,
    block_fetches: AtomicBool,
    fetch_gate: Gate,
    fetch_starts: AtomicUsize,
    download_bytes: AtomicUsize,
    download_delay_ms: AtomicUsize,
    calls: AtomicUsize,
    active: AtomicUsize,
    max_active: AtomicUsize,
}

/// Cheap to clone; every clone controls the same fake.
#[derive(Clone, Default)]
pub struct FakeFetcher {
    inner: Arc<Inner>,
}

struct Gate(tokio::sync::Semaphore);
impl Default for Gate {
    fn default() -> Gate {
        Gate(tokio::sync::Semaphore::new(0))
    }
}

struct ActiveGuard<'a>(&'a Inner);
impl Drop for ActiveGuard<'_> {
    fn drop(&mut self) {
        self.0.active.fetch_sub(1, Ordering::SeqCst);
    }
}

impl FakeFetcher {
    pub fn new() -> Self {
        let f = FakeFetcher::default();
        f.inner.download_bytes.store(16, Ordering::SeqCst);
        f
    }
    /// What `search` and `resolve` return.
    pub fn with_tracks(self, tracks: Vec<Track>) -> Self {
        *self.inner.tracks.lock().unwrap() = tracks;
        self
    }
    pub fn fail_downloads(&self, v: bool) -> Self {
        self.inner.fail_downloads.store(v, Ordering::SeqCst);
        self.clone()
    }
    pub fn fail_searches(&self, v: bool) -> Self {
        self.inner.fail_searches.store(v, Ordering::SeqCst);
        self.clone()
    }
    /// Downloads never finish.
    pub fn hang_downloads(&self, v: bool) -> Self {
        self.inner.hang_downloads.store(v, Ordering::SeqCst);
        self.clone()
    }
    pub fn download_bytes(&self, n: usize) -> Self {
        self.inner.download_bytes.store(n, Ordering::SeqCst);
        self.clone()
    }
    /// Downloads take this long (tokio time, so pausable).
    pub fn download_delay(&self, d: Duration) -> Self {
        self.inner
            .download_delay_ms
            .store(d.as_millis() as usize, Ordering::SeqCst);
        self.clone()
    }
    /// Searches and resolves start but do not finish until
    /// [`FakeFetcher::release_fetches`].
    pub fn block_fetches(&self) -> Self {
        self.inner.block_fetches.store(true, Ordering::SeqCst);
        self.clone()
    }
    pub fn release_fetches(&self) {
        self.inner.block_fetches.store(false, Ordering::SeqCst);
        self.inner.fetch_gate.0.add_permits(1000);
    }
    /// How many searches and resolves have started.
    pub fn fetch_starts(&self) -> usize {
        self.inner.fetch_starts.load(Ordering::SeqCst)
    }
    async fn fetch_gate(&self) {
        self.inner.fetch_starts.fetch_add(1, Ordering::SeqCst);
        if self.inner.block_fetches.load(Ordering::SeqCst) {
            self.inner.fetch_gate.0.acquire().await.unwrap().forget();
        }
    }
    pub fn download_calls(&self) -> usize {
        self.inner.calls.load(Ordering::SeqCst)
    }
    /// The most downloads that ever ran at the same time.
    pub fn max_concurrent_downloads(&self) -> usize {
        self.inner.max_active.load(Ordering::SeqCst)
    }
}

#[async_trait]
impl Fetcher for FakeFetcher {
    async fn search(&self, _: Source, _: &str, limit: usize) -> anyhow::Result<Vec<Track>> {
        self.fetch_gate().await;
        if self.inner.fail_searches.load(Ordering::SeqCst) {
            bail!("fake search failure");
        }
        Ok(self
            .inner
            .tracks
            .lock()
            .unwrap()
            .iter()
            .take(limit)
            .cloned()
            .collect())
    }

    async fn resolve(&self, _: &str, max: usize) -> anyhow::Result<Resolved> {
        self.fetch_gate().await;
        if self.inner.fail_searches.load(Ordering::SeqCst) {
            bail!("fake resolve failure");
        }
        let all = self.inner.tracks.lock().unwrap().clone();
        let truncated = all.len() > max;
        Ok(Resolved {
            tracks: all.into_iter().take(max).collect(),
            truncated,
        })
    }

    async fn download(
        &self,
        _: &TrackRef,
        dest: &Path,
        progress: &(dyn Fn(f32) + Send + Sync),
    ) -> anyhow::Result<()> {
        let i = &*self.inner;
        i.calls.fetch_add(1, Ordering::SeqCst);
        let now = i.active.fetch_add(1, Ordering::SeqCst) + 1;
        i.max_active.fetch_max(now, Ordering::SeqCst);
        let _guard = ActiveGuard(i);
        if i.hang_downloads.load(Ordering::SeqCst) {
            std::future::pending::<()>().await;
        }
        let delay = i.download_delay_ms.load(Ordering::SeqCst);
        if delay > 0 {
            tokio::time::sleep(Duration::from_millis(delay as u64)).await;
        }
        if i.fail_downloads.load(Ordering::SeqCst) {
            bail!("fake download failure");
        }
        progress(0.5);
        tokio::fs::write(dest, vec![0u8; i.download_bytes.load(Ordering::SeqCst)]).await?;
        Ok(())
    }
}
