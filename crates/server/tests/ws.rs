mod common;

use std::time::Duration;

use common::*;
use futures_util::SinkExt;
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
        .map(|i| track(Source::Youtube, &format!("searchres{i:02}"), 200_000))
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
    let (mut a, joined) = Client::in_session(&s, "room", "ala", true).await;
    let ServerMsg::Joined { media_token, .. } = joined else {
        panic!()
    };
    let t = TrackRef {
        source: Source::Youtube,
        id: "abcdefghijk".into(),
    };
    // Cached before it is added, so it is ready at once.
    std::fs::write(s.cache.path_for(&t), (0u8..100).collect::<Vec<_>>()).unwrap();
    s.cache.insert(&t).unwrap();
    a.command(Command::Add {
        tracks: vec![track(Source::Youtube, "abcdefghijk", 60_000)],
        next: false,
    })
    .await;
    a.recv_until(|m| matches!(m, ServerMsg::CommandResult { error: None, .. }))
        .await;

    let url = format!("http://{}/media?source=youtube&id=abcdefghijk", s.addr);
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
    let missing = format!("http://{}/media?source=youtube&id=zzzzzzzzzzz", s.addr);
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
        room_id: None,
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
        room_id: None,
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
        ..Opts::default()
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

async fn search(c: &mut Client, request_id: u64) {
    c.send(&ClientMsg::Search {
        request_id,
        source: Source::Youtube,
        query: "q".into(),
    })
    .await;
}

async fn wait_for(what: &str, cond: impl Fn() -> bool) {
    for _ in 0..200 {
        if cond() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("timed out waiting for {what}");
}

#[tokio::test]
async fn third_parallel_search_is_refused() {
    let fake = FakeFetcher::new().block_fetches();
    let s = start(fake.clone()).await;
    let (mut c, _) = Client::in_session(&s, "room", "ala", true).await;
    for id in 1..=3 {
        search(&mut c, id).await;
    }
    let m = c
        .recv_until(|m| matches!(m, ServerMsg::RequestFailed { .. }))
        .await;
    assert!(matches!(
        m,
        ServerMsg::RequestFailed { request_id: 3, error }
            if error.code == ErrorCode::SearchFailed && error.message == "too many requests at once"
    ));
    fake.release_fetches();
    // The first two finish normally and free their places.
    for _ in 0..2 {
        c.recv_until(|m| matches!(m, ServerMsg::SearchResults { .. }))
            .await;
    }
    search(&mut c, 4).await;
    c.recv_until(|m| matches!(m, ServerMsg::SearchResults { request_id: 4, .. }))
        .await;
}

#[tokio::test]
async fn fetch_waits_for_global_permit() {
    let fake = FakeFetcher::new().block_fetches();
    let s = start_with(
        fake.clone(),
        Opts {
            fetch_concurrency: Some(1),
            ..Opts::default()
        },
    )
    .await;
    let (mut a, _) = Client::in_session(&s, "room", "ala", true).await;
    let (mut b, _) = Client::in_session(&s, "room", "bob", false).await;
    search(&mut a, 1).await;
    wait_for("the first search", || fake.fetch_starts() == 1).await;
    search(&mut b, 2).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(fake.fetch_starts(), 1, "the second search must wait");
    fake.release_fetches();
    a.recv_until(|m| matches!(m, ServerMsg::SearchResults { .. }))
        .await;
    b.recv_until(|m| matches!(m, ServerMsg::SearchResults { .. }))
        .await;
    assert_eq!(fake.fetch_starts(), 2);
}

#[tokio::test]
async fn hundred_track_add_fits_message_limit() {
    let s = start(FakeFetcher::new()).await;
    let (mut c, _) = Client::in_session(&s, "room", "ala", true).await;
    let tracks: Vec<Track> = (0..100)
        .map(|i| Track {
            source: Source::Youtube,
            id: format!("{i:0>11}"),
            title: "t".repeat(100),
            artists: vec!["a".repeat(40)],
            duration_ms: 200_000,
            artwork_url: Some(format!("https://i.ytimg.com/vi/{i:0>11}/hqdefault.jpg")),
        })
        .collect();
    let json = serde_json::to_string(&ClientMsg::Command {
        request_id: 1,
        command: Command::Add {
            tracks,
            next: false,
        },
    })
    .unwrap();
    assert!(json.len() < 256 * 1024, "{} bytes", json.len());
    c.send_raw(&json).await;
    let m = c
        .recv_until(|m| matches!(m, ServerMsg::CommandResult { .. }))
        .await;
    assert!(
        matches!(m, ServerMsg::CommandResult { error: None, .. }),
        "{m:?}"
    );
}

#[tokio::test]
async fn connection_limit_returns_503() {
    let s = start_with(
        FakeFetcher::new(),
        Opts {
            max_connections: Some(2),
            ..Opts::default()
        },
    )
    .await;
    let _a = Client::connect(&s).await;
    let _b = Client::connect(&s).await;
    let err = tokio_tungstenite::connect_async(format!("ws://{}/ws", s.addr))
        .await
        .expect_err("third connection is refused");
    assert!(
        matches!(&err, tokio_tungstenite::tungstenite::Error::Http(r) if r.status() == 503),
        "{err:?}"
    );
}

#[tokio::test]
async fn idle_unjoined_connection_is_closed() {
    let s = start_with(
        FakeFetcher::new(),
        Opts {
            join_deadline: Some(Duration::from_millis(300)),
            ..Opts::default()
        },
    )
    .await;
    let mut c = hello(&s, None).await;
    // Said hello, never joined: the server hangs up.
    let closed = tokio::time::timeout(Duration::from_secs(5), c.recv())
        .await
        .expect("the server should close the connection");
    assert!(closed.is_none());
}

#[tokio::test]
async fn joined_connection_ignores_the_join_deadline() {
    let s = start_with(
        FakeFetcher::new(),
        Opts {
            join_deadline: Some(Duration::from_millis(300)),
            ..Opts::default()
        },
    )
    .await;
    let (mut a, _) = Client::in_session(&s, "room", "ala", true).await;
    tokio::time::sleep(Duration::from_millis(600)).await;
    a.send(&ClientMsg::RequestState).await;
    a.recv_until(|m| matches!(m, ServerMsg::State { .. })).await;
}

#[tokio::test]
async fn oversized_message_closes() {
    let s = start(FakeFetcher::new()).await;
    let mut c = hello(&s, None).await;
    let big = format!(
        r#"{{"type":"ping","client_time":1,"pad":"{}"}}"#,
        "x".repeat(300 * 1024)
    );
    // The send itself may fail if the server already hung up.
    let _ =
        c.ws.send(tokio_tungstenite::tungstenite::Message::text(big))
            .await;
    let end = tokio::time::timeout(Duration::from_secs(5), async {
        while let Some(m) = c.recv().await {
            assert!(
                !matches!(m, ServerMsg::Pong { .. }),
                "the oversized message was processed"
            );
        }
    })
    .await;
    assert!(end.is_ok(), "the connection should be closed");
    let body = reqwest::get(format!("http://{}/health", s.addr))
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert_eq!(body, "ok");
}

#[tokio::test]
async fn message_flood_closes() {
    let s = start(FakeFetcher::new()).await;
    let mut c = hello(&s, None).await;
    for _ in 0..16 {
        c.send(&ClientMsg::Ping { client_time: 1 }).await;
    }
    for _ in 0..16 {
        c.recv_until(|m| matches!(m, ServerMsg::Pong { .. })).await;
    }
    let mut c = hello(&s, None).await;
    for _ in 0..200 {
        // The server may close while we are still writing.
        if c.ws
            .send(tokio_tungstenite::tungstenite::Message::text(
                r#"{"type":"ping","client_time":1}"#,
            ))
            .await
            .is_err()
        {
            break;
        }
    }
    let closed = tokio::time::timeout(Duration::from_secs(5), async {
        while c.recv().await.is_some() {}
    })
    .await;
    assert!(closed.is_ok(), "a flood should close the connection");
}

#[tokio::test]
async fn request_state_is_rate_limited() {
    let s = start(FakeFetcher::new()).await;
    let (mut c, _) = Client::in_session(&s, "room", "ala", true).await;
    // Let the state broadcasts of joining pass.
    while tokio::time::timeout(Duration::from_millis(100), c.recv())
        .await
        .is_ok_and(|m| m.is_some())
    {}
    for _ in 0..10 {
        c.send(&ClientMsg::RequestState).await;
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let mut states = 0;
    while let Ok(Some(m)) = tokio::time::timeout(Duration::from_millis(300), c.recv()).await {
        if matches!(m, ServerMsg::State { .. }) {
            states += 1;
        }
    }
    assert!((1..=2).contains(&states), "{states} states");
}

#[tokio::test]
async fn media_of_other_session_is_404() {
    let s = start(FakeFetcher::new()).await;
    let (mut a, joined) = Client::in_session(&s, "room-a", "ala", true).await;
    let ServerMsg::Joined { media_token, .. } = joined else {
        panic!()
    };
    let (mut b, _) = Client::in_session(&s, "room-b", "bob", true).await;
    for (client, id) in [(&mut a, "yt1yt1yt1yt"), (&mut b, "yt2yt2yt2yt")] {
        let t = TrackRef {
            source: Source::Youtube,
            id: id.into(),
        };
        std::fs::write(s.cache.path_for(&t), [1u8; 16]).unwrap();
        s.cache.insert(&t).unwrap();
        client
            .command(Command::Add {
                tracks: vec![track(Source::Youtube, id, 60_000)],
                next: false,
            })
            .await;
        client
            .recv_until(|m| matches!(m, ServerMsg::CommandResult { error: None, .. }))
            .await;
    }
    let http = reqwest::Client::new();
    let get = |id: &str, token: &str| {
        http.get(format!("http://{}/media?source=youtube&id={id}", s.addr))
            .bearer_auth(token)
            .send()
    };
    assert_eq!(
        get("yt1yt1yt1yt", &media_token).await.unwrap().status(),
        200
    );
    // `yt2` is in the cache, but in the other session's queue.
    assert_eq!(
        get("yt2yt2yt2yt", &media_token).await.unwrap().status(),
        404
    );
    assert_eq!(get("yt2yt2yt2yt", "wrong").await.unwrap().status(), 401);
    // Ids that are not ids at all.
    assert_eq!(get("..%2Fx", &media_token).await.unwrap().status(), 404);
}

async fn post_status(s: &TestServer, body: String) -> reqwest::Response {
    reqwest::Client::new()
        .post(format!("http://{}/sessions/status", s.addr))
        .header("content-type", "application/json")
        .body(body)
        .send()
        .await
        .unwrap()
}

fn status_body(ids: Vec<String>) -> String {
    serde_json::to_string(&StatusRequest { room_ids: ids }).unwrap()
}

#[tokio::test]
async fn status_endpoint_lists_known_rooms() {
    let s = start(FakeFetcher::new()).await;
    let (_a, joined) = Client::in_session(&s, "room", "ala", true).await;
    let ServerMsg::Joined { room_id, .. } = joined else {
        panic!()
    };
    let id = room_id.expect("the server gives a room id");
    let res = post_status(&s, status_body(vec!["0".repeat(64), id.clone()])).await;
    assert_eq!(res.status(), 200);
    assert_eq!(res.headers()["cache-control"], "no-store");
    let body: StatusResponse = serde_json::from_str(&res.text().await.unwrap()).unwrap();
    assert_eq!(
        body.sessions,
        vec![RoomStatus {
            room_id: id,
            members: 1
        }]
    );
}

#[tokio::test]
async fn status_endpoint_rejects_too_many_ids() {
    let s = start(FakeFetcher::new()).await;
    let res = post_status(&s, status_body(vec!["a".repeat(64); MAX_STATUS_IDS])).await;
    assert_eq!(res.status(), 200);
    let res = post_status(&s, status_body(vec!["a".repeat(64); MAX_STATUS_IDS + 1])).await;
    assert_eq!(res.status(), 400);
}

#[tokio::test]
async fn status_endpoint_rejects_large_body() {
    let s = start(FakeFetcher::new()).await;
    let res = post_status(&s, status_body(vec!["a".repeat(5000)])).await;
    assert_eq!(res.status(), 413);
}
