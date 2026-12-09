//! Spotify through librespot: login, playback, links and search.

pub mod account;
pub mod library;
pub mod links;
pub mod playback;
pub mod webapi;
pub mod webauth;

pub use account::SpotifyAccount;
