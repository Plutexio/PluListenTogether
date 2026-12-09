#![allow(dead_code)]

use std::sync::Arc;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use plulistentogether_protocol::{ClientMsg, Command, ServerMsg, Source, Track};
use plulistentogether_server::actor::ActorContext;
use plulistentogether_server::clock::ServerClock;
use plulistentogether_server::media::cache::Pins;
use plulistentogether_server::media::fake::FakeFetcher;
use plulistentogether_server::media::{Downloads, MediaCache};
use plulistentogether_server::registry::Registry;
use plulistentogether_server::{AppState, serve};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

pub const KEY: &str = "test-key";

pub struct TestServer {
    pub addr: std::net::SocketAddr,
    pub fake: FakeFetcher,
    pub cache: Arc<MediaCache>,
    _dir: tempfile::TempDir,
}

pub async fn start(fake: FakeFetcher) -> TestServer {
    let dir = tempfile::tempdir().unwrap();
    let pins = Pins::default();
    let cache = Arc::new(MediaCache::open(dir.path().to_owned(), 1 << 20, pins.clone()).unwrap());
    let clock = ServerClock::new();
    let downloads = Downloads::new(
        Arc::new(fake.clone()),
        cache.clone(),
        2,
        Duration::from_secs(30),
    );
    let ctx = ActorContext {
        downloads,
        pins,
        clock,
        empty_ttl: Duration::from_secs(60),
    };
    let state = AppState {
        registry: Registry::new(KEY.into(), ctx),
        fetcher: Arc::new(fake.clone()),
        cache: cache.clone(),
        clock,
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(serve(listener, state));
    TestServer {
        addr,
        fake,
        cache,
        _dir: dir,
    }
}

pub struct Client {
    pub ws: WebSocketStream<MaybeTlsStream<TcpStream>>,
}

impl Client {
    pub async fn connect(server: &TestServer) -> Client {
        let (ws, _) = tokio_tungstenite::connect_async(format!("ws://{}/ws", server.addr))
            .await
            .unwrap();
        Client { ws }
    }

    /// Connects, says hello and creates (or joins) a session.
    pub async fn in_session(
        server: &TestServer,
        name: &str,
        nick: &str,
        create: bool,
    ) -> (Client, ServerMsg) {
        let mut c = Client::connect(server).await;
        c.send(&ClientMsg::Hello {
            protocol: plulistentogether_protocol::PROTOCOL_VERSION,
        })
        .await;
        c.recv_until(|m| matches!(m, ServerMsg::Welcome { .. }))
            .await;
        let msg = if create {
            ClientMsg::CreateSession {
                server_key: KEY.into(),
                name: name.into(),
                password: "pw".into(),
                nick: nick.into(),
            }
        } else {
            ClientMsg::JoinSession {
                name: name.into(),
                password: "pw".into(),
                nick: nick.into(),
            }
        };
        c.send(&msg).await;
        let joined = c
            .recv_until(|m| matches!(m, ServerMsg::Joined { .. }))
            .await;
        (c, joined)
    }

    pub async fn send(&mut self, msg: &ClientMsg) {
        self.send_raw(&serde_json::to_string(msg).unwrap()).await;
    }

    pub async fn send_raw(&mut self, text: &str) {
        self.ws.send(Message::text(text)).await.unwrap();
    }

    pub async fn command(&mut self, command: Command) {
        self.send(&ClientMsg::Command {
            request_id: 1,
            command,
        })
        .await;
    }

    pub async fn recv(&mut self) -> Option<ServerMsg> {
        loop {
            match self.ws.next().await? {
                Ok(Message::Text(t)) => return Some(serde_json::from_str(&t).unwrap()),
                Ok(Message::Close(_)) | Err(_) => return None,
                Ok(_) => {}
            }
        }
    }

    /// Reads messages until one matches (others are dropped); panics after 5 s.
    pub async fn recv_until(&mut self, pred: impl Fn(&ServerMsg) -> bool) -> ServerMsg {
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let m = self.recv().await.expect("connection closed while waiting");
                if pred(&m) {
                    return m;
                }
            }
        })
        .await
        .expect("timed out waiting for a message")
    }
}

pub fn track(source: Source, id: &str, dur: u64) -> Track {
    Track {
        source,
        id: id.into(),
        title: format!("{id} title"),
        artists: vec!["artist".into()],
        duration_ms: dur,
        artwork_url: None,
    }
}
