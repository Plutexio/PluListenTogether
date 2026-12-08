//! Getting audio: searching, resolving links, downloading, caching.

pub mod fetcher;
pub mod ytdlp;

pub use fetcher::{Fetcher, Resolved};
