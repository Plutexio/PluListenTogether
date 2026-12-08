//! Getting audio: searching, resolving links, downloading, caching.

pub mod cache;
pub mod downloads;
#[cfg(any(test, feature = "test-util"))]
pub mod fake;
pub mod fetcher;
pub mod ytdlp;

pub use cache::MediaCache;
pub use downloads::Downloads;
pub use fetcher::{Fetcher, Resolved};
