mod common;

use std::time::Duration;

use common::*;
use plulistentogether_protocol::*;
use plulistentogether_server::media::fake::FakeFetcher;

fn playing(m: &ServerMsg) -> bool {
    matches!(m, ServerMsg::State { state } if matches!(state.playback, Playback::Playing { .. }))
}

#[tokio::test]
async fn two_clients_share_state() {
    let s = start(FakeFetcher::new()).await;
    let (mut a, _) = Client::in_session(&s, "room", "ala", true).await;
    let (mut b, _) = Client::in_session(&s, "ROOM", "ola", false).await;
    a.command(Command::Add {
        tracks: vec![track(Source::Spotify, "4uLU6hMCjMI75M1A2tKUQC", 60_000)],
        next: false,
    })
    .await;
    let ma = a.recv_until(playing).await;
    let mb = b.recv_until(playing).await;
    let (ServerMsg::State { state: sa }, ServerMsg::State { state: sb }) = (ma, mb) else {
        panic!()
    };
    assert_eq!(sa.version, sb.version);
    assert_eq!(sa.members.len(), 2);
    assert_eq!(sa.queue[0].added_by, "ala");
}

#[tokio::test]
async fn protocol_mismatch_is_rejected() {
    let s = start(FakeFetcher::new()).await;
    let mut c = Client::connect(&s).await;
    c.send(&ClientMsg::Hello { protocol: 999 }).await;
    let m = c.recv().await.unwrap();
    assert!(matches!(m, ServerMsg::Error { error } if error.code == ErrorCode::ProtocolMismatch));
    assert!(c.recv().await.is_none(), "connection should be closed");
}

#[tokio::test]
async fn malformed_json_gets_error_and_connection_survives() {
    let s = start(FakeFetcher::new()).await;
    let mut c = Client::connect(&s).await;
    c.send_raw("{nope").await;
    let m = c.recv().await.unwrap();
    assert!(matches!(m, ServerMsg::Error { error } if error.code == ErrorCode::BadMessage));
    c.send_raw(r#"{"type":"no_such_message"}"#).await;
    let m = c.recv().await.unwrap();
    assert!(matches!(m, ServerMsg::Error { error } if error.code == ErrorCode::BadMessage));
    c.send(&ClientMsg::Ping { client_time: 5 }).await;
    assert!(matches!(
        c.recv().await.unwrap(),
        ServerMsg::Pong { client_time: 5, .. }
    ));
}

#[tokio::test]
async fn dropped_socket_removes_member() {
    let s = start(FakeFetcher::new()).await;
    let (mut a, _) = Client::in_session(&s, "room", "ala", true).await;
    let (b, _) = Client::in_session(&s, "room", "ola", false).await;
    a.recv_until(|m| matches!(m, ServerMsg::State { state } if state.members.len() == 2))
        .await;
    drop(b); // no Close frame
    a.recv_until(|m| matches!(m, ServerMsg::State { state } if state.members.len() == 1))
        .await;
}

#[tokio::test]
async fn search_and_resolve() {
    let tracks: Vec<_> = (0..3)
        .map(|i| track(Source::Youtube, &format!("t{i}"), 1000))
        .collect();
    let s = start(FakeFetcher::new().with_tracks(tracks)).await;
    let (mut a, _) = Client::in_session(&s, "room", "ala", true).await;
    a.send(&ClientMsg::Search {
        request_id: 1,
        source: Source::Youtube,
        query: "q".into(),
    })
    .await;
    let m = a
        .recv_until(|m| matches!(m, ServerMsg::SearchResults { .. }))
        .await;
    assert!(matches!(m, ServerMsg::SearchResults { request_id: 1, tracks } if tracks.len() == 3));
    a.send(&ClientMsg::Resolve {
        request_id: 2,
        url: "https://open.spotify.com/track/x".into(),
    })
    .await;
    let m = a
        .recv_until(|m| matches!(m, ServerMsg::RequestFailed { .. }))
        .await;
    assert!(
        matches!(m, ServerMsg::RequestFailed { request_id: 2, error } if error.code == ErrorCode::UnsupportedSource)
    );
    a.send(&ClientMsg::Search {
        request_id: 3,
        source: Source::Spotify,
        query: "q".into(),
    })
    .await;
    let m = a
        .recv_until(|m| matches!(m, ServerMsg::RequestFailed { .. }))
        .await;
    assert!(
        matches!(m, ServerMsg::RequestFailed { request_id: 3, error } if error.code == ErrorCode::UnsupportedSource)
    );
    a.send(&ClientMsg::Resolve {
        request_id: 4,
        url: "https://www.youtube.com/playlist?list=x".into(),
    })
    .await;
    let m = a
        .recv_until(|m| matches!(m, ServerMsg::Resolved { .. }))
        .await;
    assert!(
        matches!(m, ServerMsg::Resolved { request_id: 4, tracks, truncated: false } if tracks.len() == 3)
    );
}

#[tokio::test]
async fn sessions_are_isolated() {
    let s = start(FakeFetcher::new()).await;
    let (mut x, _) = Client::in_session(&s, "x", "ala", true).await;
    let (mut y, _) = Client::in_session(&s, "y", "ola", true).await;
    x.command(Command::Add {
        tracks: vec![track(Source::Spotify, "4uLU6hMCjMI75M1A2tKUQC", 5000)],
        next: false,
    })
    .await;
    x.recv_until(playing).await;
    let got = tokio::time::timeout(Duration::from_millis(200), y.recv()).await;
    assert!(got.is_err(), "Y received {got:?}");
}

#[tokio::test]
async fn media_requires_token_and_supports_range() {
    let s = start(FakeFetcher::new()).await;
    let (_a, joined) = Client::in_session(&s, "room", "ala", true).await;
    let ServerMsg::Joined { media_token, .. } = joined else {
        panic!()
    };
    let t = TrackRef {
        source: Source::Youtube,
        id: "abc".into(),
    };
    std::fs::write(s.cache.path_for(&t), (0u8..100).collect::<Vec<_>>()).unwrap();
    s.cache.insert(&t).unwrap();

    let url = format!("http://{}/media?source=youtube&id=abc", s.addr);
    let http = reqwest::Client::new();
    assert_eq!(http.get(&url).send().await.unwrap().status(), 401);
    let bad = http.get(&url).bearer_auth("nope").send().await.unwrap();
    assert_eq!(bad.status(), 401);
    let r = http
        .get(&url)
        .bearer_auth(&media_token)
        .header("Range", "bytes=0-9")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 206);
    assert_eq!(r.headers()["content-type"], "audio/mp4");
    assert_eq!(
        r.bytes().await.unwrap().to_vec(),
        (0u8..10).collect::<Vec<_>>()
    );
    let missing = format!("http://{}/media?source=youtube&id=zzz", s.addr);
    assert_eq!(
        http.get(&missing)
            .bearer_auth(&media_token)
            .send()
            .await
            .unwrap()
            .status(),
        404
    );
    let health = http
        .get(format!("http://{}/health", s.addr))
        .send()
        .await
        .unwrap();
    assert_eq!(health.text().await.unwrap(), "ok");
}

#[tokio::test]
async fn pong_has_server_time() {
    let s = start(FakeFetcher::new()).await;
    let mut c = Client::connect(&s).await;
    c.send(&ClientMsg::Ping { client_time: 42 }).await;
    let ServerMsg::Pong {
        client_time,
        server_time,
    } = c.recv().await.unwrap()
    else {
        panic!()
    };
    assert_eq!(client_time, 42);
    tokio::time::sleep(Duration::from_millis(30)).await;
    c.send(&ClientMsg::Ping { client_time: 43 }).await;
    let ServerMsg::Pong {
        server_time: later, ..
    } = c.recv().await.unwrap()
    else {
        panic!()
    };
    assert!(later >= server_time + 20, "{server_time} -> {later}");
}

#[tokio::test]
async fn join_errors_keep_the_connection() {
    let s = start(FakeFetcher::new()).await;
    let mut c = Client::connect(&s).await;
    c.send(&ClientMsg::Command {
        request_id: 1,
        command: Command::Play,
    })
    .await;
    assert!(
        matches!(c.recv().await.unwrap(), ServerMsg::Error { error } if error.code == ErrorCode::BadMessage)
    );
    c.send(&ClientMsg::Hello {
        protocol: PROTOCOL_VERSION,
    })
    .await;
    c.recv().await.unwrap();
    c.send(&ClientMsg::Command {
        request_id: 1,
        command: Command::Play,
    })
    .await;
    assert!(
        matches!(c.recv().await.unwrap(), ServerMsg::Error { error } if error.code == ErrorCode::NotInSession)
    );
    c.send(&ClientMsg::JoinSession {
        name: "none".into(),
        password: "x".into(),
        nick: "a".into(),
    })
    .await;
    assert!(
        matches!(c.recv().await.unwrap(), ServerMsg::Error { error } if error.code == ErrorCode::BadPassword)
    );
    c.send(&ClientMsg::CreateSession {
        server_key: "bad".into(),
        name: "n".into(),
        password: "p".into(),
        nick: "a".into(),
    })
    .await;
    assert!(
        matches!(c.recv().await.unwrap(), ServerMsg::Error { error } if error.code == ErrorCode::BadServerKey)
    );
}

#[tokio::test]
async fn invalid_nick_does_not_create_the_session() {
    let s = start(FakeFetcher::new()).await;
    let mut c = Client::connect(&s).await;
    c.send(&ClientMsg::Hello {
        protocol: PROTOCOL_VERSION,
    })
    .await;
    c.recv().await.unwrap();
    let create = |nick: &str| ClientMsg::CreateSession {
        server_key: KEY.into(),
        name: "wieczór".into(),
        password: PASSWORD.into(),
        nick: nick.into(),
    };
    c.send(&create("   ")).await;
    assert!(
        matches!(c.recv().await.unwrap(), ServerMsg::Error { error } if error.code == ErrorCode::InvalidName)
    );
    c.send(&create("ala")).await;
    assert!(matches!(c.recv().await.unwrap(), ServerMsg::Joined { .. }));
}

async fn hello(s: &TestServer, ip: Option<&str>) -> Client {
    let mut req = tokio_tungstenite::tungstenite::client::IntoClientRequest::into_client_request(
        format!("ws://{}/ws", s.addr),
    )
    .unwrap();
    if let Some(ip) = ip {
        req.headers_mut()
            .insert("cf-connecting-ip", ip.parse().unwrap());
    }
    let (ws, _) = tokio_tungstenite::connect_async(req).await.unwrap();
    let mut c = Client { ws };
    c.send(&ClientMsg::Hello {
        protocol: PROTOCOL_VERSION,
    })
    .await;
    c.recv_until(|m| matches!(m, ServerMsg::Welcome { .. }))
        .await;
    c
}

fn join_msg(password: &str) -> ClientMsg {
    ClientMsg::JoinSession {
        name: "room".into(),
        password: password.into(),
        nick: "bob".into(),
    }
}

fn limited() -> Opts {
    Opts {
        max_failures: Some(3),
        client_ip_header: Some("cf-connecting-ip".into()),
    }
}

#[tokio::test]
async fn failed_joins_are_limited_per_ip() {
    let s = start_with(FakeFetcher::new(), limited()).await;
    let (_a, _) = Client::in_session(&s, "room", "ala", true).await;
    for _ in 0..3 {
        let mut c = hello(&s, Some("10.0.0.1")).await;
        c.send(&join_msg("wrong-password")).await;
        let m = c.recv_until(|m| matches!(m, ServerMsg::Error { .. })).await;
        assert!(matches!(m, ServerMsg::Error { error } if error.code == ErrorCode::BadPassword));
    }
    let mut c = hello(&s, Some("10.0.0.1")).await;
    c.send(&join_msg(PASSWORD)).await;
    let m = c.recv_until(|m| matches!(m, ServerMsg::Error { .. })).await;
    assert!(matches!(m, ServerMsg::Error { error } if error.code == ErrorCode::TooManyAttempts));
    // Somebody else is not affected.
    let mut c = hello(&s, Some("10.0.0.2")).await;
    c.send(&join_msg(PASSWORD)).await;
    c.recv_until(|m| matches!(m, ServerMsg::Joined { .. }))
        .await;
}

#[tokio::test]
async fn connection_closed_after_three_failures() {
    let s = start(FakeFetcher::new()).await;
    let (_a, _) = Client::in_session(&s, "room", "ala", true).await;
    let mut c = hello(&s, None).await;
    for _ in 0..3 {
        c.send(&join_msg("wrong-password")).await;
        let m = c.recv().await.unwrap();
        assert!(matches!(m, ServerMsg::Error { error } if error.code == ErrorCode::BadPassword));
    }
    assert!(c.recv().await.is_none(), "connection should be closed");
}

#[tokio::test]
async fn correct_password_never_counts() {
    let s = start_with(FakeFetcher::new(), limited()).await;
    let (_a, _) = Client::in_session(&s, "room", "ala", true).await;
    for _ in 0..20 {
        let mut c = hello(&s, Some("10.0.0.1")).await;
        c.send(&join_msg(PASSWORD)).await;
        c.recv_until(|m| matches!(m, ServerMsg::Joined { .. }))
            .await;
    }
}
