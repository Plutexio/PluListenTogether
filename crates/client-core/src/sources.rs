//! Where the engine gets audio from.

use async_trait::async_trait;
use plulistentogether_protocol::{Source, Track};

use crate::audio::PcmSource;
use crate::audio::file::{MediaFetcher, decode_from};
use crate::connection::Connection;
use crate::spotify::playback::SpotifyPlayback;

/// Opens a track so that frame 0 of the returned source is the track's
/// position `start_ms`.
#[async_trait]
pub trait SourceFactory: Send + Sync {
    async fn open(&self, track: &Track, start_ms: u64) -> Result<Box<dyn PcmSource>, String>;
}

/// YouTube and SoundCloud: files the server downloaded, fetched from `/media`.
/// Spotify is not served by the server; see [`Sources`].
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
            return Err("Spotify tracks are played by `Sources`, not `ServerFiles`".into());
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
}
