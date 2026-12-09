//! Downloads each track at most once at a time, a few at a time overall, in
//! the order they were asked for, into the [`MediaCache`].

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use plulistentogether_protocol::{Prep, TrackRef};
use tokio::sync::{Semaphore, mpsc, watch};

use super::cache::MediaCache;
use super::fetcher::Fetcher;

type InFlight = Arc<Mutex<HashMap<TrackRef, watch::Receiver<Prep>>>>;

struct Job {
    track: TrackRef,
    tx: watch::Sender<Prep>,
}

pub struct Downloads {
    cache: Arc<MediaCache>,
    inflight: InFlight,
    queue: mpsc::UnboundedSender<Job>,
}

impl Downloads {
    /// Must be called inside a tokio runtime.
    pub fn new(
        fetcher: Arc<dyn Fetcher>,
        cache: Arc<MediaCache>,
        concurrency: usize,
        timeout: Duration,
    ) -> Arc<Downloads> {
        let inflight: InFlight = Arc::default();
        let (queue, mut jobs) = mpsc::unbounded_channel::<Job>();
        let sem = Arc::new(Semaphore::new(concurrency.max(1)));
        let (c, inf) = (cache.clone(), inflight.clone());
        // One dispatcher takes jobs strictly in order and waits for a free
        // slot before starting each, so files arrive in queue order.
        tokio::spawn(async move {
            while let Some(job) = jobs.recv().await {
                let Ok(permit) = sem.clone().acquire_owned().await else {
                    break;
                };
                let (fetcher, cache, inflight) = (fetcher.clone(), c.clone(), inf.clone());
                tokio::spawn(async move {
                    let result = run(&*fetcher, &cache, &job, timeout).await;
                    // Forget the job first, so that a retry after seeing
                    // `Failed` starts a new download.
                    inflight.lock().unwrap().remove(&job.track);
                    let _ = job.tx.send(result);
                    drop(permit);
                });
            }
        });
        Arc::new(Downloads {
            cache,
            inflight,
            queue,
        })
    }

    /// Makes sure the track gets into the cache. The receiver follows its
    /// progress and ends on `Ready` or `Failed`.
    pub fn ensure(self: &Arc<Self>, t: &TrackRef) -> watch::Receiver<Prep> {
        if self.cache.contains(t) {
            self.cache.touch(t);
            return watch::channel(Prep::Ready).1;
        }
        let mut inflight = self.inflight.lock().unwrap();
        if let Some(rx) = inflight.get(t) {
            return rx.clone();
        }
        let (tx, rx) = watch::channel(Prep::Preparing { progress: None });
        inflight.insert(t.clone(), rx.clone());
        drop(inflight);
        let _ = self.queue.send(Job {
            track: t.clone(),
            tx,
        });
        rx
    }
}

async fn run(fetcher: &dyn Fetcher, cache: &MediaCache, job: &Job, timeout: Duration) -> Prep {
    if cache.over_hard_limit() {
        return Prep::Failed {
            reason: "server cache is full".into(),
        };
    }
    let part = cache.part_path_for(&job.track);
    let tx = &job.tx;
    let report = move |p: f32| {
        tx.send_replace(Prep::Preparing { progress: Some(p) });
    };
    let outcome = tokio::time::timeout(timeout, fetcher.download(&job.track, &part, &report)).await;
    let result = match outcome {
        Err(_) => Err(format!("timeout after {} s", timeout.as_secs())),
        Ok(Err(e)) => Err(format!("{e:#}")),
        Ok(Ok(())) => tokio::fs::rename(&part, cache.path_for(&job.track))
            .await
            .map_err(|e| e.to_string())
            .and_then(|()| cache.insert(&job.track).map_err(|e| e.to_string())),
    };
    match result {
        Ok(()) => Prep::Ready,
        Err(reason) => {
            cache.remove_leftovers(&job.track).await;
            tracing::warn!(track = ?job.track, %reason, "download failed");
            Prep::Failed { reason }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media::cache::Pins;
    use crate::media::fake::FakeFetcher;
    use plulistentogether_protocol::Source;

    fn t(id: &str) -> TrackRef {
        TrackRef {
            source: Source::Youtube,
            id: id.into(),
        }
    }

    fn setup(
        fake: &FakeFetcher,
        concurrency: usize,
        timeout: Duration,
    ) -> (Arc<Downloads>, Arc<MediaCache>, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let cache =
            Arc::new(MediaCache::open(dir.path().to_owned(), 1 << 20, Pins::default()).unwrap());
        let d = Downloads::new(Arc::new(fake.clone()), cache.clone(), concurrency, timeout);
        (d, cache, dir)
    }

    async fn settle(rx: &mut watch::Receiver<Prep>) -> Prep {
        rx.wait_for(|p| !matches!(p, Prep::Preparing { .. }))
            .await
            .unwrap()
            .clone()
    }

    #[tokio::test]
    async fn ensure_cached_is_ready_immediately() {
        let fake = FakeFetcher::new();
        let (d, cache, _dir) = setup(&fake, 2, Duration::from_secs(5));
        std::fs::write(cache.path_for(&t("a")), b"xx").unwrap();
        cache.insert(&t("a")).unwrap();
        let rx = d.ensure(&t("a"));
        assert_eq!(*rx.borrow(), Prep::Ready);
        assert_eq!(fake.download_calls(), 0);
    }

    #[tokio::test]
    async fn ensure_twice_downloads_once() {
        let fake = FakeFetcher::new();
        let (d, cache, _dir) = setup(&fake, 2, Duration::from_secs(5));
        let (mut a, mut b) = (d.ensure(&t("a")), d.ensure(&t("a")));
        assert_eq!(settle(&mut a).await, Prep::Ready);
        assert_eq!(settle(&mut b).await, Prep::Ready);
        assert_eq!(fake.download_calls(), 1);
        assert!(cache.contains(&t("a")));
        assert!(cache.path_for(&t("a")).exists());
    }

    #[tokio::test]
    async fn download_failure_is_failed_and_retryable() {
        let fake = FakeFetcher::new();
        fake.fail_downloads(true);
        let (d, _cache, _dir) = setup(&fake, 2, Duration::from_secs(5));
        let mut rx = d.ensure(&t("a"));
        assert!(matches!(settle(&mut rx).await, Prep::Failed { .. }));
        fake.fail_downloads(false);
        let mut rx = d.ensure(&t("a"));
        assert_eq!(settle(&mut rx).await, Prep::Ready);
    }

    #[tokio::test(start_paused = true)]
    async fn download_timeout_marks_failed() {
        let fake = FakeFetcher::new();
        fake.hang_downloads(true);
        let (d, _cache, _dir) = setup(&fake, 2, Duration::from_millis(50));
        let mut rx = d.ensure(&t("a"));
        let Prep::Failed { reason } = settle(&mut rx).await else {
            panic!("not failed")
        };
        assert!(reason.contains("timeout"), "{reason}");
    }

    #[tokio::test]
    async fn refuses_when_cache_over_hard_limit() {
        let fake = FakeFetcher::new();
        let dir = tempfile::tempdir().unwrap();
        let pins = Pins::default();
        let cache = Arc::new(MediaCache::open(dir.path().to_owned(), 10, pins.clone()).unwrap());
        // Pinned, so eviction cannot make room: 25 bytes against a limit of 10.
        pins.pin(&t("big"));
        std::fs::write(cache.path_for(&t("big")), [0u8; 25]).unwrap();
        cache.insert(&t("big")).unwrap();
        assert!(cache.over_hard_limit());
        let d = Downloads::new(Arc::new(fake.clone()), cache, 2, Duration::from_secs(5));
        let mut rx = d.ensure(&t("new"));
        let Prep::Failed { reason } = settle(&mut rx).await else {
            panic!("not failed")
        };
        assert_eq!(reason, "server cache is full");
        assert_eq!(fake.download_calls(), 0);
    }

    #[tokio::test(start_paused = true)]
    async fn concurrency_is_respected() {
        let fake = FakeFetcher::new();
        fake.hang_downloads(true);
        let (d, _cache, _dir) = setup(&fake, 1, Duration::from_secs(10));
        let (mut a, mut b) = (d.ensure(&t("a")), d.ensure(&t("b")));
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert_eq!(fake.download_calls(), 1);
        // The first times out, then the second gets its turn.
        assert!(matches!(settle(&mut a).await, Prep::Failed { .. }));
        assert!(matches!(settle(&mut b).await, Prep::Failed { .. }));
        assert_eq!(fake.download_calls(), 2);
        assert_eq!(fake.max_concurrent_downloads(), 1);
    }
}
