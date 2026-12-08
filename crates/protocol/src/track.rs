use serde::{Deserialize, Serialize};

/// Where a track comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    Spotify,
    Youtube,
    Soundcloud,
}

/// Identifies a track without its metadata.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct TrackRef {
    pub source: Source,
    pub id: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Track {
    pub source: Source,
    pub id: String,
    pub title: String,
    pub artists: Vec<String>,
    pub duration_ms: u64,
    pub artwork_url: Option<String>,
}

impl Track {
    pub fn track_ref(&self) -> TrackRef {
        TrackRef {
            source: self.source,
            id: self.id.clone(),
        }
    }
}
