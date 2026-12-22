mod common;

use std::time::Duration;

use common::*;
use plulistentogether_client_core::clock::LocalClock;
use plulistentogether_client_core::connection::{ConnStatus, Connection, JoinRequest};
use plulistentogether_protocol::{Command, ErrorCode, Playback, Source};
use tokio::net::TcpListener;
use tokio::time::timeout;

fn create(name: &str, nick: &str) -> JoinRequest {
    JoinRequest::Create {
        server_key: KEY.into(),
        name: name.into(),
        password: "password1".into(),
        nick: nick.into(),
        room_id: None,
    }
}

fn join(name: &str, nick: &str, pw: &str) -> JoinRequest {
    JoinRequest::Join {
        name: name.into(),
        password: pw.into(),
        nick: nick.into(),
    }
}

async fn wait_status(c: &Connection, pred: impl Fn(&ConnStatus) -> bool, secs: u64) -> ConnStatus {
    let mut rx = c.status();
    timeout(Duration::from_secs(secs), async move {
        rx.wait_for(|s| pred(s)).await.unwrap().clone()
    })
    .await
    .expect("timed out waiting for the status")
}

#[tokio::test]
async fn create_then_join_share_state() {
    let server = start_server().await;
    let a = Connection::start(server.ws_url(), create("room", "ala"), LocalClock::new());
    wait_status(&a, |s| *s == ConnStatus::Connected, 5).await;
    let b = Connection::start(
        server.ws_url(),
        join("room", "bob", "password1"),
        LocalClock::new(),
    );
    wait_status(&b, |s| *s == ConnStatus::Connected, 5).await;

    a.command(Command::Add {
        tracks: vec![track(Source::Youtube, "ytytytytyty", 120_000)],
        next: false,
    })
    .await
    .unwrap();

    let mut rx = b.session();
    let state = timeout(Duration::from_secs(5), async {
        rx.wait_for(|s| matches!(s, Some(s) if matches!(s.playback, Playback::Playing { .. })))
            .await
            .unwrap()
            .clone()
    })
    .await
    .expect("B never saw playback");
    assert_eq!(state.unwrap().queue.len(), 1);
    assert!(b.media_token().is_some());
}

#[tokio::test]
async fn create_sends_and_reports_room_id() {
    let server = start_server().await;
    let id = "ab".repeat(32);
    let request = JoinRequest::Create {
        server_key: KEY.into(),
        name: "room".into(),
        password: "password1".into(),
        nick: "ala".into(),
        room_id: Some(id.clone()),
    };
    let a = Connection::start(server.ws_url(), request, LocalClock::new());
    wait_status(&a, |s| *s == ConnStatus::Connected, 5).await;
    assert_eq!(a.room_id(), Some(id.clone()));
    let b = Connection::start(
        server.ws_url(),
        join("room", "bob", "password1"),
        LocalClock::new(),
    );
    wait_status(&b, |s| *s == ConnStatus::Connected, 5).await;
    assert_eq!(b.room_id(), Some(id));
}

#[tokio::test]
async fn command_error_is_returned() {
    let server = start_server().await;
    let a = Connection::start(server.ws_url(), create("room", "ala"), LocalClock::new());
    wait_status(&a, |s| *s == ConnStatus::Connected, 5).await;
    let err = a.command(Command::Remove { entry: 999 }).await.unwrap_err();
    assert_eq!(err.code, ErrorCode::UnknownEntry);
}

#[tokio::test]
async fn bad_password_is_fatal() {
    let server = start_server().await;
    let a = Connection::start(server.ws_url(), create("room", "ala"), LocalClock::new());
    wait_status(&a, |s| *s == ConnStatus::Connected, 5).await;
    let b = Connection::start(
        server.ws_url(),
        join("room", "bob", "wrong"),
        LocalClock::new(),
    );
    let s = wait_status(&b, |s| matches!(s, ConnStatus::Failed(_)), 5).await;
    match s {
        ConnStatus::Failed(e) => assert_eq!(e.code, ErrorCode::BadPassword),
        _ => unreachable!(),
    }
    // Not connected: requests fail locally.
    let err = b.command(Command::Play).await.unwrap_err();
    assert_eq!(err.message, "not connected");
}

#[tokio::test]
async fn reconnects_and_keeps_state_through_proxy() {
    let server = start_server().await;
    let proxy = Proxy::start(server.addr).await;
    let a = Connection::start(proxy.ws_url(), create("room", "ala"), LocalClock::new());
    wait_status(&a, |s| *s == ConnStatus::Connected, 5).await;
    a.command(Command::Add {
        tracks: vec![track(Source::Youtube, "ytytytytyty", 120_000)],
        next: false,
    })
    .await
    .unwrap();
    let old_id = a.member_id().unwrap();
    let session = a.session();
    // The state broadcast may trail the command result slightly.
    timeout(Duration::from_secs(5), async {
        session
            .clone()
            .wait_for(|s| s.as_ref().is_some_and(|s| s.queue.len() == 1))
            .await
            .unwrap();
    })
    .await
    .expect("queue never appeared");

    proxy.cut_all();
    wait_status(&a, |s| matches!(s, ConnStatus::Reconnecting { .. }), 5).await;
    // State is kept while disconnected.
    let kept = session.borrow().clone().expect("state kept");
    assert_eq!(kept.queue.len(), 1);
    wait_status(&a, |s| *s == ConnStatus::Connected, 5).await;
    let new_id = a.member_id().unwrap();
    assert_ne!(old_id, new_id);

    let state = session.borrow().clone().expect("state after reconnect");
    assert_eq!(state.queue.len(), 1);
    assert!(
        state
            .members
            .iter()
            .any(|m| m.id == new_id && m.nick == "ala")
    );
    // Commands work again.
    a.command(Command::Pause).await.unwrap();
}

#[tokio::test]
async fn clock_converges_locally() {
    let server = start_server().await;
    let clock = LocalClock::new();
    let a = Connection::start(server.ws_url(), create("room", "ala"), clock);
    wait_status(&a, |s| *s == ConnStatus::Connected, 5).await;
    tokio::time::sleep(Duration::from_secs(3)).await;
    let sync = a.clock_sync();
    assert!(sync.lock().unwrap().samples() >= 3);

    // A fresh pong from the server (raw socket), compared with our estimate.
    use futures_util::{SinkExt, StreamExt};
    use plulistentogether_protocol::{ClientMsg, ServerMsg};
    let (mut ws, _) = tokio_tungstenite::connect_async(server.ws_url())
        .await
        .unwrap();
    let t0 = clock.now_ns();
    let ping = serde_json::to_string(&ClientMsg::Ping { client_time: t0 }).unwrap();
    ws.send(tokio_tungstenite::tungstenite::Message::text(ping))
        .await
        .unwrap();
    let server_time = loop {
        if let Some(Ok(tokio_tungstenite::tungstenite::Message::Text(t))) = ws.next().await
            && let ServerMsg::Pong { server_time, .. } = serde_json::from_str(&t).unwrap()
        {
            break server_time;
        }
    };
    let t1 = clock.now_ns();
    let est = sync.lock().unwrap().to_server_ms(t1).unwrap();
    // The pong was stamped somewhere within the round trip; allow for it.
    let err = est - server_time as f64;
    assert!(err.abs() < 5.0, "estimate off by {err} ms");
}

#[tokio::test]
async fn user_agent_is_sent() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = tokio::spawn(async move {
        use tokio::io::AsyncReadExt;
        let (mut s, _) = listener.accept().await.unwrap();
        let mut buf = vec![0u8; 4096];
        let n = s.read(&mut buf).await.unwrap();
        String::from_utf8_lossy(&buf[..n]).into_owned()
    });
    let c = Connection::start(
        format!("ws://{addr}/ws"),
        create("room", "ala"),
        LocalClock::new(),
    );
    let head = timeout(Duration::from_secs(5), handle)
        .await
        .unwrap()
        .unwrap();
    c.close();
    let lower = head.to_ascii_lowercase();
    assert!(lower.contains("user-agent: plulistentogether/"), "{head}");
}
