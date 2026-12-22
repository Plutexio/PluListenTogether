//! The sessions the user has been in, so they can be entered again with one
//! click. They are kept in the settings, newest first.

use std::collections::HashMap;
use std::fmt;
use std::time::Duration;

use anyhow::{Context, bail};
use futures_util::future::join_all;
use plulistentogether_protocol::{MAX_STATUS_IDS, StatusRequest, StatusResponse, valid_room_id};
use serde::{Deserialize, Serialize};
use url::Url;

use crate::USER_AGENT;
use crate::connection::install_crypto_provider;

/// How many sessions are kept; also the most one status request may ask about.
pub const MAX_REMEMBERED: usize = MAX_STATUS_IDS;
/// How many of the live ones are shown.
pub const MAX_SHOWN: usize = 5;
/// How long one server gets to answer.
const STATUS_TIMEOUT: Duration = Duration::from_secs(4);
/// The largest answer read; twenty sessions take about 2 KiB.
const MAX_RESPONSE_BYTES: usize = 16 * 1024;

#[derive(Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct RecentSession {
    pub server_url: String,
    pub name: String,
    /// Kept in clear text in the private settings file, like the server key.
    pub password: String,
    pub room_id: String,
}

/// Hides the password and the room id, so they never end up in a log.
impl fmt::Debug for RecentSession {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RecentSession")
            .field("server_url", &self.server_url)
            .field("name", &self.name)
            .field("password", &"…")
            .field("room_id", &"…")
            .finish()
    }
}

/// Session names are case-insensitive, as on the server.
fn is_session(entry: &RecentSession, server_url: &str, name: &str) -> bool {
    entry.server_url.trim() == server_url.trim()
        && entry.name.trim().to_lowercase() == name.trim().to_lowercase()
}

/// Puts `entry` first, replacing what was known about the same session.
pub fn remember(list: &mut Vec<RecentSession>, entry: RecentSession) {
    list.retain(|e| {
        let same_room =
            e.server_url.trim() == entry.server_url.trim() && e.room_id == entry.room_id;
        !same_room && !is_session(e, &entry.server_url, &entry.name)
    });
    list.insert(0, entry);
    list.truncate(MAX_REMEMBERED);
}

/// The id to recreate the session `name` with, so that the others who remember
/// it find it again.
pub fn room_id_for<'a>(list: &'a [RecentSession], server_url: &str, name: &str) -> Option<&'a str> {
    list.iter()
        .find(|e| is_session(e, server_url, name))
        .map(|e| e.room_id.as_str())
}

pub fn forget(list: &mut Vec<RecentSession>, room_id: &str) {
    list.retain(|e| e.room_id != room_id);
}

/// A remembered session that is alive now.
#[derive(Debug, Clone, PartialEq)]
pub struct ActiveSession {
    pub session: RecentSession,
    pub members: u32,
}

/// Where the server behind the WebSocket address `server_url` tells which
/// sessions are alive: `…/ws` becomes `…/sessions/status`.
pub fn status_url(server_url: &str) -> Option<Url> {
    let mut url = Url::parse(server_url.trim()).ok()?;
    let scheme = match url.scheme() {
        "ws" => "http",
        "wss" => "https",
        _ => return None,
    };
    url.set_scheme(scheme).ok()?;
    let path = url.path();
    let base = path.rfind('/').map_or("", |i| &path[..i]);
    let path = format!("{base}/sessions/status");
    url.set_path(&path);
    url.set_query(None);
    url.set_fragment(None);
    Some(url)
}

/// What `active` asks with, named so callers need no `reqwest` of their own.
pub type HttpClient = reqwest::Client;

/// The client `active` asks with. Redirects are not followed: the request
/// carries secret ids.
pub fn http_client() -> anyhow::Result<HttpClient> {
    install_crypto_provider();
    Ok(reqwest::Client::builder()
        .user_agent(USER_AGENT)
        .timeout(STATUS_TIMEOUT)
        .redirect(reqwest::redirect::Policy::none())
        .build()?)
}

/// The members of each live session among `ids`, by room id.
async fn ask_server(
    http: &reqwest::Client,
    server_url: &str,
    room_ids: Vec<String>,
) -> anyhow::Result<HashMap<String, u32>> {
    let url = status_url(server_url).context("not a server address")?;
    let mut response = http
        .post(url)
        .header(reqwest::header::CONTENT_TYPE, "application/json")
        .body(serde_json::to_vec(&StatusRequest { room_ids })?)
        .send()
        .await
        .map_err(reqwest::Error::without_url)?;
    if !response.status().is_success() {
        bail!("status {}", response.status());
    }
    let mut body = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(reqwest::Error::without_url)?
    {
        if body.len() + chunk.len() > MAX_RESPONSE_BYTES {
            bail!("the answer is too large");
        }
        body.extend_from_slice(&chunk);
    }
    // The parse error could quote the body, so it is not passed on.
    let Ok(answer) = serde_json::from_slice::<StatusResponse>(&body) else {
        bail!("the answer is not a session status");
    };
    Ok(answer
        .sessions
        .into_iter()
        .map(|s| (s.room_id, s.members))
        .collect())
}

/// Which of the remembered sessions are alive: at most [`MAX_SHOWN`], in the
/// order of `list`. Every server is asked at once, and one that fails to
/// answer only hides its own sessions.
pub async fn active(http: &reqwest::Client, list: &[RecentSession]) -> Vec<ActiveSession> {
    let mut servers: HashMap<&str, Vec<String>> = HashMap::new();
    for entry in list.iter().filter(|e| valid_room_id(&e.room_id)) {
        let ids = servers.entry(entry.server_url.trim()).or_default();
        if ids.len() < MAX_STATUS_IDS && !ids.contains(&entry.room_id) {
            ids.push(entry.room_id.clone());
        }
    }
    let answers = join_all(servers.into_iter().map(async |(server, ids)| {
        match ask_server(http, server, ids).await {
            Ok(alive) => Some((server, alive)),
            Err(e) => {
                tracing::debug!("cannot ask for session status: {e:#}");
                None
            }
        }
    }))
    .await;
    let alive: HashMap<&str, HashMap<String, u32>> = answers.into_iter().flatten().collect();
    list.iter()
        .filter_map(|entry| {
            let members = *alive.get(entry.server_url.trim())?.get(&entry.room_id)?;
            Some(ActiveSession {
                session: entry.clone(),
                members,
            })
        })
        .take(MAX_SHOWN)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(server: &str, name: &str, password: &str, room_id: &str) -> RecentSession {
        RecentSession {
            server_url: server.into(),
            name: name.into(),
            password: password.into(),
            room_id: room_id.into(),
        }
    }

    fn names(list: &[RecentSession]) -> Vec<&str> {
        list.iter().map(|e| e.name.as_str()).collect()
    }

    #[test]
    fn remember_moves_to_front_and_replaces_password() {
        let mut list = Vec::new();
        remember(&mut list, entry("wss://h/ws", "Room", "old-password", "a"));
        remember(&mut list, entry("wss://h/ws", "other", "p", "b"));
        remember(
            &mut list,
            entry(" wss://h/ws ", " room ", "new-password", "c"),
        );
        assert_eq!(names(&list), [" room ", "other"]);
        assert_eq!(list[0].password, "new-password");
    }

    #[test]
    fn remember_replaces_the_same_room_under_another_name() {
        let mut list = Vec::new();
        remember(&mut list, entry("wss://h/ws", "old name", "p", "a"));
        remember(&mut list, entry("wss://h/ws", "new name", "p", "a"));
        assert_eq!(names(&list), ["new name"]);
    }

    #[test]
    fn same_name_on_other_server_is_separate() {
        let mut list = Vec::new();
        remember(&mut list, entry("wss://a/ws", "room", "p", "a"));
        remember(&mut list, entry("wss://b/ws", "room", "p", "a"));
        assert_eq!(list.len(), 2);
    }

    #[test]
    fn remember_keeps_twenty() {
        let mut list = Vec::new();
        for i in 0..25 {
            remember(
                &mut list,
                entry("wss://h/ws", &format!("s{i}"), "p", &i.to_string()),
            );
        }
        assert_eq!(list.len(), MAX_REMEMBERED);
        assert_eq!(list[0].name, "s24");
        assert_eq!(list[MAX_REMEMBERED - 1].name, "s5");
    }

    #[test]
    fn room_id_for_ignores_case() {
        let list = vec![entry("wss://h/ws", "Wieczór", "p", "a")];
        assert_eq!(room_id_for(&list, "wss://h/ws ", " WIECZÓR"), Some("a"));
        assert_eq!(room_id_for(&list, "wss://x/ws", "Wieczór"), None);
        assert_eq!(room_id_for(&list, "wss://h/ws", "noc"), None);
    }

    #[test]
    fn forget_removes_only_that_one() {
        let mut list = vec![
            entry("wss://h/ws", "a", "p", "1"),
            entry("wss://h/ws", "b", "p", "2"),
        ];
        forget(&mut list, "1");
        assert_eq!(names(&list), ["b"]);
    }

    #[test]
    fn status_url_follows_the_websocket_url() {
        let of = |url: &str| status_url(url).map(String::from);
        for (from, to) in [
            ("wss://h/ws", "https://h/sessions/status"),
            ("ws://h:1/ws", "http://h:1/sessions/status"),
            ("wss://h/a/ws", "https://h/a/sessions/status"),
        ] {
            assert_eq!(of(from).as_deref(), Some(to), "{from}");
        }
        assert_eq!(of("ftp://h"), None);
        assert_eq!(of(""), None);
    }

    #[test]
    fn debug_hides_secrets() {
        let shown = format!("{:?}", entry("wss://h/ws", "room", "hunter2-pw", "c0ffee"));
        assert!(shown.contains("room"), "{shown}");
        assert!(
            !shown.contains("hunter2-pw") && !shown.contains("c0ffee"),
            "{shown}"
        );
    }
}
