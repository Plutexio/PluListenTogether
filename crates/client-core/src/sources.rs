//! Where the engine gets audio from.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Weak};

use async_trait::async_trait;
use plulistentogether_protocol::{Source, Track, TrackRef};

use crate::audio::PcmSource;
use crate::audio::file::{MediaFetcher, decode_from};
use crate::audio::gain::{GainCell, GainSource};
use crate::audio::loudness::{LoudnessStore, gain_db, measure};
use crate::connection::Connection;
use crate::spotify::playback::SpotifyPlayback;

/// Opens a track so that frame 0 of the returned source is the track's
/// position `start_ms`.
#[async_trait]
pub trait SourceFactory: Send + Sync {
    async fn open(&self, track: &Track, start_ms: u64) -> Result<Box<dyn PcmSource>, String>;

    /// A hint that `track` will be played soon: download and measure it.
    async fn prefetch(&self, _track: &Track) {}

    /// Turns loudness evening on or off for current and future sources.
    fn set_normalize(&self, _on: bool) {}
}

/// A playing source's gain cell, kept so the toggle can retarget it.
struct Live {
    track: TrackRef,
    cell: Weak<GainCell>,
}

/// YouTube and SoundCloud: files the server downloaded, fetched from `/media`.
/// Spotify is not served by the server; see [`Sources`].
pub struct ServerFiles {
    fetcher: MediaFetcher,
    conn: Connection,
    loudness: LoudnessStore,
    normalize: Arc<AtomicBool>,
    live: Mutex<Vec<Live>>,
}

impl ServerFiles {
    /// Uses the process-wide in-memory loudness store, so measurements
    /// survive leaving and rejoining a session.
    pub fn new(fetcher: MediaFetcher, conn: Connection) -> Self {
        Self::with_store(fetcher, conn, LoudnessStore::global())
    }

    pub fn with_store(fetcher: MediaFetcher, conn: Connection, loudness: LoudnessStore) -> Self {
        ServerFiles {
            fetcher,
            conn,
            loudness,
            normalize: Arc::new(AtomicBool::new(true)),
            live: Mutex::new(Vec::new()),
        }
    }

    fn target_db(&self, track: &TrackRef) -> f32 {
        if !self.normalize.load(Ordering::Relaxed) {
            return 0.0;
        }
        self.loudness.get(track).map(gain_db).unwrap_or(0.0)
    }

    fn track_cell(&self, track: &TrackRef, cell: &Arc<GainCell>) {
        let mut live = self.live.lock().unwrap();
        live.retain(|l| l.cell.strong_count() > 0);
        live.push(Live {
            track: track.clone(),
            cell: Arc::downgrade(cell),
        });
    }

    async fn bytes(&self, track: &Track) -> Result<Arc<[u8]>, String> {
        let token = self
            .conn
            .media_token()
            .ok_or_else(|| "not connected to a session".to_string())?;
        self.fetcher
            .fetch(&token, &track.track_ref())
            .await
            .map_err(|e| format!("{e:#}"))
    }
}

#[async_trait]
impl SourceFactory for ServerFiles {
    async fn open(&self, track: &Track, start_ms: u64) -> Result<Box<dyn PcmSource>, String> {
        if track.source == Source::Spotify {
            return Err("Spotify tracks are played by `Sources`, not `ServerFiles`".into());
        }
        let bytes = self.bytes(track).await?;
        let tref = track.track_ref();
        let known = self.loudness.get(&tref);
        let cell = Arc::new(GainCell::new(self.target_db(&tref)));
        self.track_cell(&tref, &cell);
        if known.is_none() && self.normalize.load(Ordering::Relaxed) {
            // Not measured yet (joined mid-track, or no time to prefetch):
            // start at 0 dB and ramp once the measurement is in.
            let weak = Arc::downgrade(&cell);
            let store = self.loudness.clone();
            let flag = self.normalize.clone();
            let for_measure = bytes.clone();
            let tref = tref.clone();
            tokio::spawn(async move {
                let result = tokio::task::spawn_blocking(move || measure(&for_measure)).await;
                match result {
                    Ok(Ok(l)) => {
                        store.put(&tref, l);
                        if flag.load(Ordering::Relaxed)
                            && let Some(cell) = weak.upgrade()
                        {
                            cell.set(gain_db(l));
                        }
                    }
                    Ok(Err(e)) => tracing::debug!("cannot measure {}: {e:#}", tref.id),
                    Err(e) => tracing::debug!("measuring task failed: {e}"),
                }
            });
        }
        let source = tokio::task::spawn_blocking(move || decode_from(bytes, start_ms))
            .await
            .map_err(|e| e.to_string())?
            .map_err(|e| format!("{e:#}"))?;
        Ok(Box::new(GainSource::new(Box::new(source), cell)))
    }

    async fn prefetch(&self, track: &Track) {
        if track.source == Source::Spotify {
            return;
        }
        let tref = track.track_ref();
        let Ok(bytes) = self.bytes(track).await else {
            return;
        };
        if self.loudness.get(&tref).is_some() {
            return;
        }
        match tokio::task::spawn_blocking(move || measure(&bytes)).await {
            Ok(Ok(l)) => self.loudness.put(&tref, l),
            Ok(Err(e)) => tracing::debug!("cannot measure {}: {e:#}", tref.id),
            Err(e) => tracing::debug!("measuring task failed: {e}"),
        }
    }

    /// Retargets every live source; the gain ramps there smoothly.
    fn set_normalize(&self, on: bool) {
        self.normalize.store(on, Ordering::Relaxed);
        let mut live = self.live.lock().unwrap();
        live.retain(|l| l.cell.strong_count() > 0);
        for l in live.iter() {
            if let Some(cell) = l.cell.upgrade() {
                cell.set(self.target_db(&l.track));
            }
        }
    }
}

/// Everything the engine can play: server files plus Spotify through librespot.
pub struct Sources {
    pub files: ServerFiles,
    pub spotify: SpotifyPlayback,
}

impl Sources {
    pub fn new(files: ServerFiles, spotify: SpotifyPlayback) -> Sources {
        Sources { files, spotify }
    }
}

#[async_trait]
impl SourceFactory for Sources {
    async fn open(&self, track: &Track, start_ms: u64) -> Result<Box<dyn PcmSource>, String> {
        match track.source {
            Source::Spotify => self.spotify.open(&track.id, start_ms).await,
            _ => self.files.open(track, start_ms).await,
        }
    }

    async fn prefetch(&self, track: &Track) {
        self.files.prefetch(track).await;
    }

    fn set_normalize(&self, on: bool) {
        self.files.set_normalize(on);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::gain::GainCell;
    use crate::audio::loudness::{Loudness, LoudnessStore, gain_db};

    #[tokio::test]
    async fn normalize_toggle_retargets_live_sources() {
        let store = LoudnessStore::new();
        let t = plulistentogether_protocol::TrackRef {
            source: Source::Youtube,
            id: "x".into(),
        };
        let l = Loudness {
            lufs: -20.0,
            true_peak_db: -12.0,
        };
        store.put(&t, l);
        let conn = Connection::start(
            "ws://127.0.0.1:1/ws".into(),
            crate::connection::JoinRequest::Join {
                name: "r".into(),
                password: "p".into(),
                nick: "n".into(),
            },
            crate::clock::LocalClock::new(),
        );
        let files = ServerFiles::with_store(
            MediaFetcher::new("ws://127.0.0.1:1/ws").unwrap(),
            conn,
            store,
        );
        let cell = Arc::new(GainCell::new(0.0));
        files.track_cell(&t, &cell);
        files.set_normalize(true);
        assert_eq!(cell.get(), gain_db(l));
        assert!(cell.get() > 0.0);
        files.set_normalize(false);
        assert_eq!(cell.get(), 0.0);
        files.set_normalize(true);
        assert_eq!(cell.get(), gain_db(l));
    }
}
