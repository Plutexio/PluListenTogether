//! PluListenTogether client core: connection, clock sync and audio engine.

pub mod audio;
pub mod clock;
pub mod connection;
pub mod logging;
pub mod paths;
pub mod settings;

/// Sent with every HTTP and WebSocket request; Cloudflare rejects "scripty"
/// user agents with 403.
pub const USER_AGENT: &str = concat!("PluListenTogether/", env!("CARGO_PKG_VERSION"));
