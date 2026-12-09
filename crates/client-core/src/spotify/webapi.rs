//! Spotify search through the Web API (`/v1/search`), authorised through the
//! owner's own Spotify app ([`super::webauth`]): the librespot session's
//! token is rate limited there. Tokens are never logged.

use std::time::Duration;

use anyhow::{Context, anyhow};
use plulistentogether_protocol::{Source, Track};
use reqwest::StatusCode;

use super::account::SpotifyAccount;
use crate::USER_AGENT;
use crate::connection::install_crypto_provider;

/// An HTTP client for [`search`].
pub fn http_client() -> anyhow::Result<reqwest::Client> {
    install_crypto_provider();
    Ok(reqwest::Client::builder()
        .user_agent(USER_AGENT)
        .timeout(Duration::from_secs(15))
        .build()?)
}

/// One track object as the Web API returns it (search results, liked songs):
/// the cover is the first album image. `None` for an unplayable track or one
/// missing a field.
pub fn parse_track(t: &serde_json::Value) -> Option<Track> {
    if t["is_playable"].as_bool() == Some(false) {
        return None;
    }
    Some(Track {
        source: Source::Spotify,
        id: t["id"].as_str()?.to_string(),
        title: t["name"].as_str()?.to_string(),
        artists: t["artists"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|x| x["name"].as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default(),
        duration_ms: t["duration_ms"].as_u64()?,
        artwork_url: t["album"]["images"][0]["url"].as_str().map(str::to_string),
    })
}

/// Reads the `tracks.items` of a `/v1/search?type=track` response. Tracks
/// with `is_playable == false` are dropped.
pub fn parse_search(json: &serde_json::Value) -> Vec<Track> {
    let Some(items) = json["tracks"]["items"].as_array() else {
        return Vec::new();
    };
    items.iter().filter_map(parse_track).collect()
}

/// The most tracks one search may ask for: Spotify answers a larger `limit`
/// with HTTP 400 for apps in Development Mode since February 2026 (it was 50).
pub const SEARCH_LIMIT_MAX: u32 = 10;

fn search_limit(requested: u32) -> u32 {
    requested.clamp(1, SEARCH_LIMIT_MAX)
}

/// Spotify's own reason in an error reply (`{"error": {"message": …}}`).
fn error_message(body: &str) -> Option<String> {
    let json: serde_json::Value = serde_json::from_str(body).ok()?;
    json["error"]["message"].as_str().map(str::to_owned)
}

pub async fn search(
    account: &SpotifyAccount,
    http: &reqwest::Client,
    query: &str,
    limit: u32,
) -> anyhow::Result<Vec<Track>> {
    let limit = search_limit(limit).to_string();
    // One retry with a fresh token after a 401.
    for attempt in 0..2 {
        let token = account.web().access_token(attempt > 0).await?;
        let resp = http
            .get("https://api.spotify.com/v1/search")
            .query(&[
                ("q", query),
                ("type", "track"),
                ("limit", limit.as_str()),
                ("market", "from_token"),
            ])
            .bearer_auth(&token)
            .send()
            .await
            .context("Spotify search request failed")?;
        match resp.status() {
            StatusCode::TOO_MANY_REQUESTS => {
                let wait = resp
                    .headers()
                    .get(reqwest::header::RETRY_AFTER)
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("?")
                    .to_string();
                return Err(anyhow!(
                    "Spotify chwilowo ogranicza wyszukiwanie, spróbuj za {wait} s"
                ));
            }
            StatusCode::UNAUTHORIZED if attempt == 0 => continue,
            s if !s.is_success() => {
                let reason = error_message(&resp.text().await.unwrap_or_default());
                return Err(match reason {
                    Some(reason) => anyhow!("Spotify search failed: HTTP {s}: {reason}"),
                    None => anyhow!("Spotify search failed: HTTP {s}"),
                });
            }
            _ => {}
        }
        let body = resp.text().await.context("bad Spotify search reply")?;
        let json: serde_json::Value =
            serde_json::from_str(&body).context("bad Spotify search reply")?;
        return Ok(parse_search(&json));
    }
    Err(anyhow!("Spotify search failed: unauthorized"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_fixture() {
        let json: serde_json::Value =
            serde_json::from_str(include_str!("../../tests/fixtures/spotify_search.json")).unwrap();
        let tracks = parse_search(&json);
        assert_eq!(tracks.len(), 2, "{tracks:?}");
        assert_eq!(tracks[0].id, "2Foc5Q5nqNiosCNqttzHof");
        assert_eq!(tracks[0].duration_ms, 369626);
        assert_eq!(tracks[0].artists, vec!["Daft Punk", "Pharrell Williams"]);
        assert_eq!(
            tracks[0].artwork_url.as_deref(),
            Some("https://i.scdn.co/image/ab67616d0000b2739b9b36b0e22870b9f542d937")
        );
        assert_eq!(tracks[1].title, "One More Time");
        assert_eq!(tracks[1].artwork_url, None);
    }

    #[test]
    fn search_limit_stays_within_spotifys_cap() {
        assert_eq!(search_limit(20), 10);
        assert_eq!(search_limit(10), 10);
        assert_eq!(search_limit(5), 5);
        assert_eq!(search_limit(0), 1);
    }

    #[test]
    fn error_message_comes_from_the_body() {
        let body = r#"{"error": {"status": 400, "message": "Invalid limit"}}"#;
        assert_eq!(error_message(body).as_deref(), Some("Invalid limit"));
        assert_eq!(error_message("<html>bad gateway</html>"), None);
    }

    #[test]
    fn garbage_gives_nothing() {
        assert!(parse_search(&serde_json::json!({"error": {"status": 401}})).is_empty());
    }

    #[tokio::test]
    #[ignore = "needs a logged-in Spotify account"]
    async fn live_search() {
        let dir = crate::paths::config_dir().unwrap().join("spotify");
        let acc = crate::spotify::SpotifyAccount::new(dir);
        let http = http_client().unwrap();
        // A 403 or 429 here means the shared client id is blocked from the
        // Web API: report it, the fallback is the owner's own Spotify app.
        let found = search(&acc, &http, "daft punk", 5).await.unwrap();
        assert!((1..=5).contains(&found.len()), "{found:?}");
    }
}
