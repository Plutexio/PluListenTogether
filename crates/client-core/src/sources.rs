//! Where the engine gets audio from.

use async_trait::async_trait;
use plulistentogether_protocol::{Source, Track};

use crate::audio::PcmSource;
use crate::audio::file::{MediaFetcher, decode_from};
use crate::connection::Connection;

/// Opens a track so that frame 0 of the returned source is the track's
/// position `start_ms`.
#[async_trait]
pub trait SourceFactory: Send + Sync {
    async fn open(&self, track: &Track, start_ms: u64) -> Result<Box<dyn PcmSource>, String>;
}

/// YouTube and SoundCloud: files the server downloaded, fetched from `/media`.
/// Spotify arrives with the next version of the client.
pub struct ServerFiles {
    fetcher: MediaFetcher,
    conn: Connection,
}

impl ServerFiles {
    pub fn new(fetcher: MediaFetcher, conn: Connection) -> Self {
        ServerFiles { fetcher, conn }
    }
}

#[async_trait]
impl SourceFactory for ServerFiles {
    async fn open(&self, track: &Track, start_ms: u64) -> Result<Box<dyn PcmSource>, String> {
        if track.source == Source::Spotify {
            return Err("Spotify playback arrives in the next version".into());
        }
        let token = self
            .conn
            .media_token()
            .ok_or_else(|| "not connected to a session".to_string())?;
        let bytes = self
            .fetcher
            .fetch(&token, &track.track_ref())
            .await
            .map_err(|e| format!("{e:#}"))?;
        let source = tokio::task::spawn_blocking(move || decode_from(bytes, start_ms))
            .await
            .map_err(|e| e.to_string())?
            .map_err(|e| format!("{e:#}"))?;
        Ok(Box::new(source))
    }
}
