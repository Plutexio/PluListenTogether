mod common;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use common::*;
use plulistentogether_client_core::audio::PcmSource;
use plulistentogether_client_core::audio::file::{MediaFetcher, decode_from};
use plulistentogether_client_core::clock::LocalClock;
use plulistentogether_client_core::connection::{ConnStatus, Connection, JoinRequest};
use plulistentogether_protocol::{Source, TrackRef};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

const FIXTURE: &[u8] = include_bytes!("fixtures/sine440_3s.m4a");

fn fixture_ref() -> TrackRef {
    TrackRef {
        source: Source::Youtube,
        id: "fixtureaaaa".into(),
    }
}

/// A server with the fixture in its media cache and a joined client's token.
async fn server_with_fixture() -> (TestServer, String, Connection) {
    let server = start_server().await;
    let t = fixture_ref();
    std::fs::write(server.cache.path_for(&t), FIXTURE).unwrap();
    server.cache.insert(&t).unwrap();
    let conn = Connection::start(
        server.ws_url(),
        JoinRequest::Create {
            server_key: KEY.into(),
            name: "room".into(),
            password: "password1".into(),
            nick: "ala".into(),
            room_id: None,
        },
        LocalClock::new(),
    );
    let mut status = conn.status();
    tokio::time::timeout(
        Duration::from_secs(5),
        status.wait_for(|s| *s == ConnStatus::Connected),
    )
    .await
    .unwrap()
    .unwrap();
    // The server only serves files of tracks in the session's queue.
    conn.command(plulistentogether_protocol::Command::Add {
        tracks: vec![common::track(Source::Youtube, &t.id, 3000)],
        next: false,
    })
    .await
    .unwrap();
    let token = conn.media_token().unwrap();
    (server, token, conn)
}

/// Reads a source to its end; returns the number of frames.
fn drain(mut src: impl PcmSource) -> usize {
    let mut total = 0;
    let mut buf = vec![0.0f32; 4096];
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while !src.finished() {
        let n = src.read(&mut buf);
        total += n;
        if n == 0 {
            assert!(std::time::Instant::now() < deadline, "decoder stalled");
            std::thread::sleep(Duration::from_millis(2));
        }
    }
    total
}

#[tokio::test]
async fn decodes_whole_file() {
    let bytes: Arc<[u8]> = FIXTURE.to_vec().into();
    let src = tokio::task::spawn_blocking(move || decode_from(bytes, 0))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(src.sample_rate(), 44_100);
    let frames = tokio::task::spawn_blocking(move || drain(src))
        .await
        .unwrap();
    let want = 3 * 44_100;
    assert!(frames.abs_diff(want) <= 2048, "got {frames} frames");
}

#[tokio::test]
async fn decodes_from_offset() {
    let bytes: Arc<[u8]> = FIXTURE.to_vec().into();
    let src = tokio::task::spawn_blocking(move || decode_from(bytes, 1500))
        .await
        .unwrap()
        .unwrap();
    let frames = tokio::task::spawn_blocking(move || drain(src))
        .await
        .unwrap();
    let want = 44_100 * 3 / 2;
    assert!(frames.abs_diff(want) <= 2048, "got {frames} frames");
}

#[tokio::test]
async fn offset_audio_is_the_sine_not_silence() {
    let bytes: Arc<[u8]> = FIXTURE.to_vec().into();
    let mut src = tokio::task::spawn_blocking(move || decode_from(bytes, 1500))
        .await
        .unwrap()
        .unwrap();
    let mut peak = 0.0f32;
    let mut got = 0;
    let mut buf = vec![0.0f32; 2 * 512];
    while got < 4410 {
        let n = src.read(&mut buf);
        got += n;
        peak = buf[..n * 2].iter().fold(peak, |m, v| m.max(v.abs()));
        if n == 0 {
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    }
    assert!(peak > 0.05, "peak {peak}");
}

#[tokio::test]
async fn fetch_requires_token() {
    let (server, token, _conn) = server_with_fixture().await;
    let fetcher = MediaFetcher::new(&server.ws_url()).unwrap();
    assert!(fetcher.fetch("wrong", &fixture_ref()).await.is_err());
    let bytes = fetcher.fetch(&token, &fixture_ref()).await.unwrap();
    assert_eq!(&bytes[..], FIXTURE);
    // And what we fetched decodes.
    let src = tokio::task::spawn_blocking(move || decode_from(bytes, 0))
        .await
        .unwrap();
    assert!(src.is_ok());
}

#[tokio::test]
async fn fetch_is_cached() {
    // A bare HTTP server that counts requests.
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let hits = Arc::new(AtomicUsize::new(0));
    let seen = hits.clone();
    tokio::spawn(async move {
        loop {
            let (mut s, _) = listener.accept().await.unwrap();
            let seen = seen.clone();
            tokio::spawn(async move {
                let mut buf = vec![0u8; 4096];
                let n = s.read(&mut buf).await.unwrap_or(0);
                let head = String::from_utf8_lossy(&buf[..n]).to_ascii_lowercase();
                if head.starts_with("get /media?source=youtube&id=fixtureaaaa ") {
                    assert!(head.contains("authorization: bearer tok"), "{head}");
                    assert!(head.contains("user-agent: plulistentogether/"), "{head}");
                    seen.fetch_add(1, Ordering::SeqCst);
                }
                let head = format!(
                    "HTTP/1.1 200 OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                    FIXTURE.len()
                );
                let _ = s.write_all(head.as_bytes()).await;
                let _ = s.write_all(FIXTURE).await;
            });
        }
    });
    let fetcher = MediaFetcher::new(&format!("ws://{addr}/ws")).unwrap();
    let a = fetcher.fetch("tok", &fixture_ref()).await.unwrap();
    let b = fetcher.fetch("tok", &fixture_ref()).await.unwrap();
    assert_eq!(a, b);
    assert_eq!(hits.load(Ordering::SeqCst), 1);
}

/// Serves `response` (raw bytes after the request) to every connection.
async fn raw_server(response: Vec<u8>) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let (mut s, _) = listener.accept().await.unwrap();
            let response = response.clone();
            tokio::spawn(async move {
                let mut buf = vec![0u8; 4096];
                let _ = s.read(&mut buf).await;
                let _ = s.write_all(&response).await;
                // Keep the connection open: a client that waited for the
                // announced body would hang here.
                tokio::time::sleep(Duration::from_secs(30)).await;
            });
        }
    });
    format!("ws://{addr}/ws")
}

#[tokio::test]
async fn oversized_body_is_refused() {
    // Announced as too big: refused on the headers alone (the body never
    // comes).
    let url = raw_server(b"HTTP/1.1 200 OK\r\ncontent-length: 5000\r\n\r\n".to_vec()).await;
    let fetcher = MediaFetcher::new(&url).unwrap().with_max_bytes(1000);
    let err = tokio::time::timeout(Duration::from_secs(5), fetcher.fetch("tok", &fixture_ref()))
        .await
        .expect("must not wait for the body")
        .unwrap_err();
    assert!(err.to_string().contains("larger than"), "{err}");

    // No content-length at all: cut off once more than the limit arrived.
    let mut response = b"HTTP/1.1 200 OK\r\nconnection: close\r\n\r\n".to_vec();
    response.extend(vec![0u8; 5000]);
    let url = raw_server(response).await;
    let fetcher = MediaFetcher::new(&url).unwrap().with_max_bytes(1000);
    let err = tokio::time::timeout(Duration::from_secs(5), fetcher.fetch("tok", &fixture_ref()))
        .await
        .expect("must stop at the limit")
        .unwrap_err();
    assert!(err.to_string().contains("larger than"), "{err}");

    // And a file within the limit still works.
    let mut ok = format!(
        "HTTP/1.1 200 OK\r\ncontent-length: {}\r\n\r\n",
        FIXTURE.len()
    )
    .into_bytes();
    ok.extend_from_slice(FIXTURE);
    let url = raw_server(ok).await;
    let fetcher = MediaFetcher::new(&url).unwrap();
    assert_eq!(
        &fetcher.fetch("tok", &fixture_ref()).await.unwrap()[..],
        FIXTURE
    );
}

#[test]
fn the_default_limit_is_generous_but_finite() {
    use plulistentogether_client_core::audio::file::MAX_MEDIA_BYTES;
    assert_eq!(MAX_MEDIA_BYTES, 400 * 1024 * 1024);
}

#[tokio::test]
async fn garbage_is_an_error() {
    let junk: Vec<u8> = (0..1024u32)
        .map(|i| (i.wrapping_mul(2654435761) >> 13) as u8)
        .collect();
    let bytes: Arc<[u8]> = junk.into();
    let r = tokio::task::spawn_blocking(move || decode_from(bytes, 0))
        .await
        .unwrap();
    assert!(r.is_err());
}
