//! Spotify search through the Web API (`/v1/search`), authorised with the
//! librespot session's login5 token. Tokens are never logged.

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

/// Reads the `tracks.items` of a `/v1/search?type=track` response. Tracks
/// with `is_playable == false` are dropped; the cover is the first album image.
pub fn parse_search(json: &serde_json::Value) -> Vec<Track> {
    let Some(items) = json["tracks"]["items"].as_array() else {
        return Vec::new();
    };
    items
        .iter()
        .filter(|t| t["is_playable"].as_bool() != Some(false))
        .filter_map(|t| {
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
        })
        .collect()
}

pub async fn search(
    account: &SpotifyAccount,
    http: &reqwest::Client,
    query: &str,
    limit: u32,
) -> anyhow::Result<Vec<Track>> {
    let limit = limit.clamp(1, 50).to_string();
    // One retry with a fresh token after a 401.
    for attempt in 0..2 {
        let session = account.session().await?;
        let token = session
            .login5()
            .auth_token()
            .await
            .map_err(|e| anyhow!("cannot get a Spotify token: {e}"))?;
        let resp = http
            .get("https://api.spotify.com/v1/search")
            .query(&[
                ("q", query),
                ("type", "track"),
                ("limit", limit.as_str()),
                ("market", "from_token"),
            ])
            .bearer_auth(&token.access_token)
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
            s if !s.is_success() => return Err(anyhow!("Spotify search failed: HTTP {s}")),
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
