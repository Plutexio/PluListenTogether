//! PluListenTogether client core: connection, clock sync and audio engine.

pub mod audio;
pub mod client;
pub mod clock;
pub mod connection;
pub mod engine;
pub mod logging;
pub mod paths;
pub mod private_fs;
pub mod recent;
pub mod settings;
pub mod sources;
pub mod spotify;
pub mod text;

/// Sent with every HTTP and WebSocket request; Cloudflare rejects "scripty"
/// user agents with 403.
pub const USER_AGENT: &str = concat!("PluListenTogether/", env!("CARGO_PKG_VERSION"));

/// Loudness the YouTube/SoundCloud files are evened out to (Spotify's level).
pub const TARGET_LUFS: f64 = -14.0;
/// The most a quiet file is boosted.
pub const MAX_GAIN_DB: f32 = 6.0;
/// The boosted true peak must stay below this.
pub const PEAK_CEILING_DB: f64 = -1.0;
pub const GAIN_RAMP_MS: u32 = 2000;
/// Loudness measurements kept in memory.
pub const LOUDNESS_CACHE_MAX: usize = 2000;
/// How many upcoming files are fetched and measured ahead.
pub const PREFETCH_AHEAD: usize = 3;
/// How often the audio device is re-checked.
pub const DEVICE_POLL_MS: u64 = 2000;
/// Liked songs fetched at most.
pub const LIBRARY_LIKED_MAX: usize = 500;
