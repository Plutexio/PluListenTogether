mod common;

use std::sync::Arc;
use std::time::Duration;

use common::*;
use plulistentogether_client_core::audio::mixer::{MixerStats, Scheduled};
use plulistentogether_client_core::audio::output::AudioSink;
use plulistentogether_client_core::client::ListenClient;
use plulistentogether_client_core::connection::{ConnStatus, JoinRequest};
use plulistentogether_client_core::settings::Settings;
use plulistentogether_client_core::spotify::SpotifyAccount;
use plulistentogether_protocol::{Command, Source};
use tokio::time::{sleep, timeout};

struct NullSink;
impl AudioSink for NullSink {
    fn sample_rate(&self) -> u32 {
        48_000
    }
    fn schedule_current(&self, _: Scheduled) {}
    fn schedule_next(&self, _: Scheduled) {}
    fn clear_next(&self) {}
    fn stop(&self) {}
    fn set_volume(&self, _: f32) {}
    fn set_offset_ms(&self, _: i32) {}
    fn stats(&self) -> MixerStats {
        MixerStats::default()
    }
}

async fn start(server: &TestServer, spotify_dir: &std::path::Path) -> ListenClient {
    let settings = Settings {
        server_url: server.ws_url(),
        ..Settings::default()
    };
    let join = JoinRequest::Create {
        server_key: KEY.into(),
        name: "room".into(),
        password: "password1".into(),
        nick: "ala".into(),
        room_id: None,
    };
    let client = ListenClient::start_with_sink(
        &settings,
        join,
        SpotifyAccount::new(spotify_dir.to_owned()),
        Arc::new(NullSink),
    )
    .await
    .unwrap();
    let mut s = client.connection().status();
    timeout(
        Duration::from_secs(5),
        s.wait_for(|s| *s == ConnStatus::Connected),
    )
    .await
    .expect("never connected")
    .unwrap();
    client
}

#[tokio::test]
async fn add_link_unknown_is_error() {
    let server = start_server().await;
    let dir = tempfile::tempdir().unwrap();
    let client = start(&server, dir.path()).await;
    let err = client
        .add_link("https://example.com/not-music", false)
        .await
        .unwrap_err();
    assert_eq!(err, "Nieobsługiwany link.");
    client.close();
}

#[tokio::test]
async fn add_link_resolves_through_the_server() {
    let server = start_server().await;
    let server_tracks = vec![
        track(Source::Youtube, "aaaaaaaaaaa", 1000),
        track(Source::Youtube, "bbbbbbbbbbb", 1000),
    ];
    // The fake answers every resolve with its tracks.
    let _ = server.fake.clone().with_tracks(server_tracks);
    let dir = tempfile::tempdir().unwrap();
    let client = start(&server, dir.path()).await;
    let (added, truncated) = client
        .add_link("https://www.youtube.com/watch?v=abc", false)
        .await
        .unwrap();
    assert_eq!(added, 2);
    assert!(!truncated);
    client.close();
}

#[tokio::test]
async fn search_youtube_goes_through_server() {
    let server = start_server().await;
    let _ = server
        .fake
        .clone()
        .with_tracks(vec![track(Source::Youtube, "foundfound1", 5000)]);
    let dir = tempfile::tempdir().unwrap();
    let client = start(&server, dir.path()).await;
    let found = client.search(Source::Youtube, "lofi").await.unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].id, "foundfound1");
    client.close();
}

#[tokio::test]
async fn position_follows_server_clock() {
    let server = start_server().await;
    let dir = tempfile::tempdir().unwrap();
    let client = start(&server, dir.path()).await;
    assert_eq!(client.position_ms(), None);
    client
        .command(Command::Add {
            tracks: vec![track(Source::Youtube, "ytytytytyty", 120_000)],
            next: false,
        })
        .await
        .unwrap();
    sleep(Duration::from_millis(500)).await;
    let pos = client.position_ms().expect("playing");
    assert!((200..=800).contains(&pos), "position {pos}");
    client.command(Command::Pause).await.unwrap();
    sleep(Duration::from_millis(200)).await;
    let paused = client.position_ms().unwrap();
    sleep(Duration::from_millis(300)).await;
    assert_eq!(client.position_ms().unwrap(), paused);
    client.close();
}
