//! The user's Spotify library through the Web API: playlists and liked songs.

use std::future::Future;

use anyhow::{Context, anyhow};
use plulistentogether_protocol::Track;
use reqwest::StatusCode;
use serde::Serialize;
use serde_json::Value;

use super::account::SpotifyAccount;
use super::webapi::parse_track;

const API: &str = "https://api.spotify.com/";

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PlaylistInfo {
    pub id: String,
    pub name: String,
    pub owner: String,
    pub image: Option<String>,
    pub tracks: u32,
}

fn next_url(v: &Value) -> Option<String> {
    v["next"].as_str().map(str::to_owned)
}

/// One page of `/v1/me/playlists`: the playlists and the URL of the next page.
pub fn parse_playlists_page(v: &Value) -> (Vec<PlaylistInfo>, Option<String>) {
    let items = v["items"].as_array().map(Vec::as_slice).unwrap_or_default();
    let playlists = items
        .iter()
        .filter_map(|p| {
            let owner = p["owner"]["display_name"]
                .as_str()
                .or_else(|| p["owner"]["id"].as_str())
                .unwrap_or_default();
            Some(PlaylistInfo {
                id: p["id"].as_str()?.to_owned(),
                name: p["name"].as_str()?.to_owned(),
                owner: owner.to_owned(),
                image: p["images"][0]["url"].as_str().map(str::to_owned),
                // Spotify is renaming `tracks` to `items` in this object.
                tracks: p["tracks"]["total"]
                    .as_u64()
                    .or_else(|| p["items"]["total"].as_u64())
                    .unwrap_or(0) as u32,
            })
        })
        .collect();
    (playlists, next_url(v))
}

/// One page of `/v1/me/tracks`: playable tracks and the next page's URL.
pub fn parse_liked_page(v: &Value) -> (Vec<Track>, Option<String>) {
    let items = v["items"].as_array().map(Vec::as_slice).unwrap_or_default();
    let tracks = items
        .iter()
        .filter_map(|i| parse_track(&i["track"]))
        .collect();
    (tracks, next_url(v))
}

/// Follows `next` links from `first`, fetching pages with `fetch`, until the
/// pages end or more than `max` items are known. Returns at most `max` items;
/// the flag says there were more.
pub async fn collect_pages<T, F, Fut>(
    first: String,
    max: usize,
    mut fetch: F,
) -> anyhow::Result<(Vec<T>, bool)>
where
    F: FnMut(String) -> Fut,
    Fut: Future<Output = anyhow::Result<(Vec<T>, Option<String>)>>,
{
    let mut all = Vec::new();
    let mut url = Some(first);
    while let Some(u) = url {
        let (page, next) = fetch(u).await?;
        all.extend(page);
        url = next;
        if all.len() >= max {
            let truncated = all.len() > max || url.is_some();
            all.truncate(max);
            return Ok((all, truncated));
        }
    }
    Ok((all, false))
}

/// GET with the Web API token; one retry with a fresh token after a 401.
async fn get_json(
    account: &SpotifyAccount,
    http: &reqwest::Client,
    url: &str,
) -> anyhow::Result<Value> {
    // `next` comes from the server's reply; never send the token elsewhere.
    if !url.starts_with(API) {
        return Err(anyhow!("unexpected Spotify page address"));
    }
    for attempt in 0..2 {
        let token = account.web().access_token(attempt > 0).await?;
        let resp = http
            .get(url)
            .bearer_auth(&token)
            .send()
            .await
            .context("Spotify library request failed")?;
        match resp.status() {
            StatusCode::TOO_MANY_REQUESTS => {
                let wait = resp
                    .headers()
                    .get(reqwest::header::RETRY_AFTER)
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("?")
                    .to_string();
                return Err(anyhow!(
                    "Spotify chwilowo ogranicza zapytania, spróbuj za {wait} s"
                ));
            }
            StatusCode::UNAUTHORIZED if attempt == 0 => continue,
            s if !s.is_success() => return Err(anyhow!("Spotify library failed: HTTP {s}")),
            _ => {}
        }
        let body = resp.text().await.context("bad Spotify library reply")?;
        return serde_json::from_str(&body).context("bad Spotify library reply");
    }
    Err(anyhow!("Spotify library failed: unauthorized"))
}

/// All the user's playlists (50 per page, every page).
pub async fn playlists(
    account: &SpotifyAccount,
    http: &reqwest::Client,
) -> anyhow::Result<Vec<PlaylistInfo>> {
    let first = format!("{API}v1/me/playlists?limit=50");
    let (all, _) = collect_pages(first, usize::MAX, |url| async move {
        Ok(parse_playlists_page(&get_json(account, http, &url).await?))
    })
    .await?;
    Ok(all)
}

/// The newest liked songs, at most `max`; the flag says there were more.
pub async fn liked(
    account: &SpotifyAccount,
    http: &reqwest::Client,
    max: usize,
) -> anyhow::Result<(Vec<Track>, bool)> {
    let first = format!("{API}v1/me/tracks?limit=50&market=from_token");
    collect_pages(first, max, |url| async move {
        Ok(parse_liked_page(&get_json(account, http, &url).await?))
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn fixture(text: &str) -> Value {
        serde_json::from_str(text).unwrap()
    }

    #[test]
    fn parses_playlists_pages() {
        let p1 = fixture(include_str!(
            "../../tests/fixtures/spotify_playlists_p1.json"
        ));
        let p2 = fixture(include_str!(
            "../../tests/fixtures/spotify_playlists_p2.json"
        ));
        let (first, next) = parse_playlists_page(&p1);
        assert_eq!(first.len(), 2);
        assert_eq!(first[0].name, "Road trip");
        assert_eq!(first[0].owner, "Ala");
        assert_eq!(first[0].tracks, 42);
        assert_eq!(
            first[0].image.as_deref(),
            Some("https://i.scdn.co/image/aaa")
        );
        // No display name: the user id; no cover: none.
        assert_eq!(first[1].owner, "bob_the_user");
        assert_eq!(first[1].image, None);
        let next = next.expect("page 1 has a next page");
        assert!(next.contains("offset=50"));
        let (second, next) = parse_playlists_page(&p2);
        assert_eq!(second.len(), 1, "the null entry is skipped");
        assert_eq!(second[0].name, "Evening");
        assert_eq!(next, None);
    }

    #[tokio::test]
    async fn collects_all_playlist_pages() {
        let pages = [
            fixture(include_str!(
                "../../tests/fixtures/spotify_playlists_p1.json"
            )),
            fixture(include_str!(
                "../../tests/fixtures/spotify_playlists_p2.json"
            )),
        ];
        let mut asked = Vec::new();
        let (all, truncated) = collect_pages("first".into(), usize::MAX, |url| {
            asked.push(url.clone());
            let page = if url == "first" { &pages[0] } else { &pages[1] };
            let r = Ok(parse_playlists_page(page));
            async move { r }
        })
        .await
        .unwrap();
        assert_eq!(all.len(), 3);
        assert!(!truncated);
        assert_eq!(asked.len(), 2);
        assert!(asked[1].contains("offset=50"));
    }

    #[tokio::test]
    async fn empty_library() {
        let empty = json!({"items": [], "next": null, "total": 0});
        assert_eq!(parse_playlists_page(&empty), (vec![], None));
        assert_eq!(parse_liked_page(&empty), (vec![], None));
        assert_eq!(
            parse_playlists_page(&json!({"error": {"status": 401}})),
            (vec![], None)
        );
        let (all, truncated) = collect_pages("first".into(), 500, |_| async {
            Ok(parse_liked_page(&json!({"items": []})))
        })
        .await
        .unwrap();
        assert!(all.is_empty() && !truncated);
    }

    #[test]
    fn parses_liked() {
        let page = fixture(include_str!("../../tests/fixtures/spotify_liked.json"));
        let (tracks, next) = parse_liked_page(&page);
        // The null track and the unplayable one are dropped.
        let titles: Vec<_> = tracks.iter().map(|t| t.title.as_str()).collect();
        assert_eq!(titles, ["One", "Two", "Four"]);
        assert_eq!(tracks[0].artists, vec!["Artist 1"]);
        assert_eq!(
            tracks[0].artwork_url.as_deref(),
            Some("https://i.scdn.co/image/t1")
        );
        assert_eq!(tracks[1].artwork_url, None);
        assert!(next.is_some());
    }

    #[tokio::test]
    async fn liked_is_cut_at_max_and_says_so() {
        let page = fixture(include_str!("../../tests/fixtures/spotify_liked.json"));
        // Two pages of the same three tracks: six in total.
        let mut calls = 0;
        let (tracks, truncated) = collect_pages("first".into(), 4, |_| {
            calls += 1;
            let mut r = parse_liked_page(&page);
            if calls == 2 {
                r.1 = None;
            }
            async move { Ok(r) }
        })
        .await
        .unwrap();
        assert_eq!(tracks.len(), 4);
        assert!(truncated);
        // Exactly max and nothing more: not truncated.
        let (tracks, truncated) = collect_pages("first".into(), 3, |_| async {
            let mut r = parse_liked_page(&page);
            r.1 = None;
            Ok(r)
        })
        .await
        .unwrap();
        assert_eq!(tracks.len(), 3);
        assert!(!truncated);
    }

    #[tokio::test]
    #[ignore = "needs a logged-in Spotify account"]
    async fn live_playlists() {
        let dir = crate::paths::config_dir().unwrap().join("spotify");
        let acc = crate::spotify::SpotifyAccount::new(dir);
        let http = super::super::webapi::http_client().unwrap();
        let lists = playlists(&acc, &http).await.unwrap();
        println!("{} playlists", lists.len());
        let (liked, _) = liked(&acc, &http, 20).await.unwrap();
        println!("{} liked", liked.len());
    }
}
