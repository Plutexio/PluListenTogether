use std::path::Path;

use async_trait::async_trait;
use plulistentogether_protocol::{Source, Track, TrackRef};

/// The tracks behind a link. `truncated` is set when there were more than the
/// requested maximum.
#[derive(Debug, Clone, PartialEq)]
pub struct Resolved {
    pub tracks: Vec<Track>,
    pub truncated: bool,
}

/// Everything the server needs from the outside world to find and fetch audio.
/// The real implementation shells out to yt-dlp; tests use a fake.
#[async_trait]
pub trait Fetcher: Send + Sync + 'static {
    async fn search(&self, source: Source, query: &str, limit: usize)
    -> anyhow::Result<Vec<Track>>;

    /// Expands a YouTube or SoundCloud link (a track or a collection).
    async fn resolve(&self, url: &str, max: usize) -> anyhow::Result<Resolved>;

    /// Downloads the track as M4A to exactly `dest`, reporting progress in
    /// `0.0..=1.0`.
    async fn download(
        &self,
        track: &TrackRef,
        dest: &Path,
        progress: &(dyn Fn(f32) + Send + Sync),
    ) -> anyhow::Result<()>;
}
