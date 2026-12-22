mod common;

use std::time::Duration;

use common::*;
use plulistentogether_client_core::clock::LocalClock;
use plulistentogether_client_core::connection::{ConnStatus, Connection, JoinRequest};
use plulistentogether_client_core::recent::{RecentSession, active, http_client};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::time::timeout;

/// Creates a session with one member, and returns it as it would be remembered.
async fn live(server: &TestServer, name: &str) -> (Connection, RecentSession) {
    let request = JoinRequest::Create {
        server_key: KEY.into(),
        name: name.into(),
        password: "password1".into(),
        nick: "ala".into(),
        room_id: None,
    };
    let conn = Connection::start(server.ws_url(), request, LocalClock::new());
    let mut status = conn.status();
    timeout(
        Duration::from_secs(5),
        status.wait_for(|s| *s == ConnStatus::Connected),
    )
    .await
    .expect("not connected")
    .unwrap();
    let session = entry(&server.ws_url(), name, &conn.room_id().unwrap());
    (conn, session)
}

fn entry(server_url: &str, name: &str, room_id: &str) -> RecentSession {
    RecentSession {
        server_url: server_url.into(),
        name: name.into(),
        password: "password1".into(),
        room_id: room_id.into(),
    }
}

async fn ask(list: &[RecentSession]) -> Vec<(String, u32)> {
    active(&http_client().unwrap(), list)
        .await
        .into_iter()
        .map(|a| (a.session.name, a.members))
        .collect()
}

#[tokio::test]
async fn active_keeps_order_and_skips_offline() {
    let server = start_server().await;
    let (_a, first) = live(&server, "first").await;
    let (b, second) = live(&server, "second").await;
    let gone = entry(&server.ws_url(), "gone", &"0".repeat(64));
    b.close();
    // The server notices the closed connection a moment later.
    let list = [second, gone, first];
    let expected = vec![("second".to_owned(), 0), ("first".to_owned(), 1)];
    timeout(Duration::from_secs(5), async {
        while ask(&list).await != expected {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("wrong sessions");
}

#[tokio::test]
async fn active_shows_at_most_five() {
    let server = start_server().await;
    let mut conns = Vec::new();
    let mut list = Vec::new();
    for i in 0..6 {
        let (conn, session) = live(&server, &format!("s{i}")).await;
        conns.push(conn);
        list.push(session);
    }
    let names: Vec<String> = ask(&list).await.into_iter().map(|(n, _)| n).collect();
    assert_eq!(names, ["s0", "s1", "s2", "s3", "s4"]);
}

#[tokio::test]
async fn dead_server_does_not_hide_others() {
    let server = start_server().await;
    let (_a, alive) = live(&server, "alive").await;
    // A port nothing listens on.
    let closed = TcpListener::bind("127.0.0.1:0")
        .await
        .unwrap()
        .local_addr()
        .unwrap();
    let dead = entry(&format!("ws://{closed}/ws"), "dead", &"1".repeat(64));
    assert_eq!(ask(&[dead, alive]).await, [("alive".to_owned(), 1)]);
}

/// Answers every request with `response`, then closes the connection.
async fn stub(response: String) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            let response = response.clone();
            tokio::spawn(async move {
                let mut request = [0u8; 4096];
                let _ = socket.read(&mut request).await;
                let _ = socket.write_all(response.as_bytes()).await;
                let _ = socket.shutdown().await;
            });
        }
    });
    format!("ws://{addr}/ws")
}

fn response(status: &str, body: &str) -> String {
    format!(
        "HTTP/1.1 {status}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
        body.len()
    )
}

#[tokio::test]
async fn old_server_or_garbage_gives_nothing() {
    let id = "2".repeat(64);
    let good = format!(r#"{{"sessions":[{{"room_id":"{id}","members":1}}]}}"#);
    // The stub itself is sound: a plain good answer is understood.
    let url = stub(response("200 OK", &good)).await;
    assert_eq!(ask(&[entry(&url, "s", &id)]).await, [("s".to_owned(), 1)]);
    let oversized = format!("{good}{}", " ".repeat(20_000));
    for answer in [
        response("404 Not Found", &good),
        response("200 OK", "nie-json"),
        response("200 OK", &oversized),
    ] {
        let url = stub(answer).await;
        assert!(ask(&[entry(&url, "s", &id)]).await.is_empty());
    }
}
