//! Spotify through librespot: login, playback, links and search.

pub mod account;
pub mod links;
pub mod playback;
pub mod webapi;

pub use account::SpotifyAccount;
