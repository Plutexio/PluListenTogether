//! Spotify links and URIs, and expanding albums and playlists into tracks
//! through librespot's metadata (no Web API involved).

use anyhow::anyhow;
use futures_util::StreamExt;
use librespot_core::{Session, SpotifyUri};
use librespot_metadata::{Album, Metadata, Playlist};
use plulistentogether_protocol::{Source, Track};
use url::Url;

use super::account::SpotifyAccount;

/// Same as the server's `MAX_ADD`.
pub const MAX_COLLECTION: usize = 100;
const METADATA_CONCURRENCY: usize = 8;

/// The payload is a 22-character base62 id.
#[derive(Debug, Clone, PartialEq)]
pub enum SpotifyLink {
    Track(String),
    Album(String),
    Playlist(String),
}

fn valid_id(id: &str) -> bool {
    id.len() == 22 && id.bytes().all(|b| b.is_ascii_alphanumeric())
}

fn make(kind: &str, id: &str) -> Option<SpotifyLink> {
    if !valid_id(id) {
        return None;
    }
    match kind {
        "track" => Some(SpotifyLink::Track(id.into())),
        "album" => Some(SpotifyLink::Album(id.into())),
        "playlist" => Some(SpotifyLink::Playlist(id.into())),
        _ => None,
    }
}

/// `https://open.spotify.com/[intl-xx/]{track|album|playlist}/ID[?..]` and
/// `spotify:{track|album|playlist}:ID`. Anything else (episodes, artists,
/// shows, local files) is `None`.
pub fn parse_spotify_link(s: &str) -> Option<SpotifyLink> {
    let s = s.trim();
    if let Some(rest) = s.strip_prefix("spotify:") {
        let parts: Vec<&str> = rest.split(':').collect();
        return match parts.as_slice() {
            [kind, id] => make(kind, id),
            // spotify:user:<name>:playlist:<id>
            ["user", _, kind, id] => make(kind, id),
            _ => None,
        };
    }
    let url = Url::parse(s).ok()?;
    if !matches!(url.scheme(), "http" | "https") || url.host_str() != Some("open.spotify.com") {
        return None;
    }
    let mut segs = url.path_segments()?.filter(|p| !p.is_empty());
    let mut first = segs.next()?;
    if first.starts_with("intl-") {
        first = segs.next()?;
    }
    let id = segs.next()?;
    if segs.next().is_some() {
        return None;
    }
    make(first, id)
}

pub fn is_spotify_url(s: &str) -> bool {
    let s = s.trim();
    if s.starts_with("spotify:") {
        return true;
    }
    Url::parse(s)
        .ok()
        .and_then(|u| {
            u.host_str()
                .map(|h| h == "open.spotify.com" || h == "spotify.link")
        })
        .unwrap_or(false)
}

/// The largest album cover, served by Spotify's image CDN.
fn artwork_url(t: &librespot_metadata::Track) -> Option<String> {
    let covers = if t.album.covers.is_empty() {
        &t.album.cover_group
    } else {
        &t.album.covers
    };
    let best = covers
        .iter()
        .max_by_key(|i| i64::from(i.width) * i64::from(i.height))?;
    let hex = best.id.to_base16().ok()?;
    Some(format!("https://i.scdn.co/image/{hex}"))
}

pub fn track_from_metadata(t: &librespot_metadata::Track) -> Track {
    Track {
        source: Source::Spotify,
        id: t.id.to_id().unwrap_or_default(),
        title: t.name.clone(),
        artists: t.artists.iter().map(|a| a.name.clone()).collect(),
        duration_ms: t.duration.max(0) as u64,
        artwork_url: artwork_url(t),
    }
}

fn track_uri(id: &str) -> anyhow::Result<SpotifyUri> {
    SpotifyUri::from_uri(&format!("spotify:track:{id}"))
        .map_err(|e| anyhow!("bad Spotify track id {id}: {e}"))
}

/// Resolves a link into at most `max` tracks. The flag says the collection
/// was cut short. Local files and podcast episodes are skipped silently.
pub async fn expand(
    account: &SpotifyAccount,
    link: &SpotifyLink,
    max: usize,
) -> anyhow::Result<(Vec<Track>, bool)> {
    let session = account.session().await?;
    let uris: Vec<SpotifyUri> = match link {
        SpotifyLink::Track(id) => vec![track_uri(id)?],
        SpotifyLink::Album(id) => {
            let uri = SpotifyUri::from_uri(&format!("spotify:album:{id}"))
                .map_err(|e| anyhow!("bad album id: {e}"))?;
            let album = Album::get(&session, &uri)
                .await
                .map_err(|e| anyhow!("cannot read the album: {e}"))?;
            album.tracks().cloned().collect()
        }
        SpotifyLink::Playlist(id) => {
            let uri = SpotifyUri::from_uri(&format!("spotify:playlist:{id}"))
                .map_err(|e| anyhow!("bad playlist id: {e}"))?;
            let list = Playlist::get(&session, &uri)
                .await
                .map_err(|e| anyhow!("cannot read the playlist: {e}"))?;
            list.tracks().cloned().collect()
        }
    };
    let uris: Vec<SpotifyUri> = uris
        .into_iter()
        .filter(|u| matches!(u, SpotifyUri::Track { .. }))
        .collect();
    let truncated = uris.len() > max;
    let single = matches!(link, SpotifyLink::Track(_));
    let fetched: Vec<Option<Track>> = futures_util::stream::iter(uris.into_iter().take(max))
        .map(|uri| {
            let session: Session = session.clone();
            async move {
                match librespot_metadata::Track::get(&session, &uri).await {
                    Ok(t) => Some(track_from_metadata(&t)),
                    Err(e) => {
                        tracing::warn!("skipping a Spotify track without metadata: {e}");
                        None
                    }
                }
            }
        })
        .buffered(METADATA_CONCURRENCY)
        .collect()
        .await;
    let tracks: Vec<Track> = fetched.into_iter().flatten().collect();
    if tracks.is_empty() && single {
        return Err(anyhow!("nie można odczytać utworu Spotify"));
    }
    Ok((tracks, truncated))
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "4uLU6hMCjMI75M1A2tKUQC";

    #[test]
    fn parses_track_album_playlist_urls_and_uris() {
        let t = SpotifyLink::Track(ID.into());
        assert_eq!(
            parse_spotify_link(&format!("https://open.spotify.com/track/{ID}")),
            Some(t.clone())
        );
        assert_eq!(
            parse_spotify_link(&format!(
                "https://open.spotify.com/intl-pl/track/{ID}?si=abc"
            )),
            Some(t.clone())
        );
        assert_eq!(
            parse_spotify_link(&format!("https://open.spotify.com/track/{ID}/")),
            Some(t.clone())
        );
        assert_eq!(
            parse_spotify_link(&format!("  spotify:track:{ID} ")),
            Some(t)
        );
        assert_eq!(
            parse_spotify_link(&format!("https://open.spotify.com/album/{ID}?si=x")),
            Some(SpotifyLink::Album(ID.into()))
        );
        assert_eq!(
            parse_spotify_link(&format!("spotify:album:{ID}")),
            Some(SpotifyLink::Album(ID.into()))
        );
        assert_eq!(
            parse_spotify_link(&format!("https://open.spotify.com/intl-de/playlist/{ID}")),
            Some(SpotifyLink::Playlist(ID.into()))
        );
        assert_eq!(
            parse_spotify_link(&format!("spotify:playlist:{ID}")),
            Some(SpotifyLink::Playlist(ID.into()))
        );
        assert_eq!(
            parse_spotify_link(&format!("spotify:user:someone:playlist:{ID}")),
            Some(SpotifyLink::Playlist(ID.into()))
        );
    }

    #[test]
    fn rejects_episode_artist_show_and_garbage() {
        for s in [
            format!("https://open.spotify.com/episode/{ID}"),
            format!("https://open.spotify.com/artist/{ID}"),
            format!("https://open.spotify.com/show/{ID}"),
            format!("spotify:episode:{ID}"),
            format!("spotify:artist:{ID}"),
            "spotify:local:a:b:c:100".to_string(),
            "https://open.spotify.com/track/short".to_string(),
            "https://open.spotify.com/track/".to_string(),
            format!("https://example.com/track/{ID}"),
            "garbage".to_string(),
            String::new(),
        ] {
            assert_eq!(parse_spotify_link(&s), None, "{s}");
        }
    }

    #[test]
    fn is_spotify_url_cases() {
        assert!(is_spotify_url("https://open.spotify.com/track/x"));
        assert!(is_spotify_url("https://spotify.link/abc"));
        assert!(is_spotify_url("spotify:track:x"));
        assert!(is_spotify_url("  spotify:album:x"));
        assert!(!is_spotify_url("https://www.youtube.com/watch?v=x"));
        assert!(!is_spotify_url("https://notopen.spotify.com.evil.com/x"));
        assert!(!is_spotify_url("hello"));
    }

    fn live_account() -> crate::spotify::SpotifyAccount {
        let dir = crate::paths::config_dir().unwrap().join("spotify");
        crate::spotify::SpotifyAccount::new(dir)
    }

    #[tokio::test]
    #[ignore = "needs a logged-in Spotify account"]
    async fn live_expand_album_and_truncate() {
        // "Random Access Memories" has 13 tracks.
        let link = parse_spotify_link("spotify:album:4m2880jivSbbyEGAKfITCa").unwrap();
        let (tracks, truncated) = expand(&live_account(), &link, 5).await.unwrap();
        assert_eq!(tracks.len(), 5);
        assert!(truncated);
        for t in &tracks {
            assert!(t.duration_ms > 0, "{t:?}");
            assert!(
                t.artwork_url
                    .as_deref()
                    .is_some_and(|u| u.starts_with("https://i.scdn.co/image/")),
                "{t:?}"
            );
        }
    }

    /// Set `PLT_TEST_SPOTIFY_PLAYLIST` to a playlist that holds a local file
    /// or a podcast episode next to normal tracks.
    #[tokio::test]
    #[ignore = "needs a logged-in Spotify account and PLT_TEST_SPOTIFY_PLAYLIST"]
    async fn live_expand_playlist_skips_non_tracks() {
        let Ok(uri) = std::env::var("PLT_TEST_SPOTIFY_PLAYLIST") else {
            eprintln!("skipped: set PLT_TEST_SPOTIFY_PLAYLIST to a playlist link");
            return;
        };
        let link = parse_spotify_link(&uri).unwrap();
        let (tracks, _) = expand(&live_account(), &link, 100).await.unwrap();
        assert!(!tracks.is_empty());
        for t in &tracks {
            assert_eq!(t.id.len(), 22, "{t:?}");
            assert!(t.duration_ms > 0);
        }
    }
}
