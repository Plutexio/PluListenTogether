#![allow(dead_code)]

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use plulistentogether_protocol::{Source, Track};
use plulistentogether_server::actor::ActorContext;
use plulistentogether_server::clock::ServerClock;
use plulistentogether_server::media::cache::Pins;
use plulistentogether_server::media::fake::FakeFetcher;
use plulistentogether_server::media::{Downloads, MediaCache};
use plulistentogether_server::registry::Registry;
use plulistentogether_server::{AppState, serve};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;

pub const KEY: &str = "test-key-0123456789abcdef-0123456789";

pub struct TestServer {
    pub addr: SocketAddr,
    pub fake: FakeFetcher,
    pub cache: Arc<MediaCache>,
    _dir: tempfile::TempDir,
}

impl TestServer {
    pub fn ws_url(&self) -> String {
        format!("ws://{}/ws", self.addr)
    }
}

/// An in-process server on `127.0.0.1:0` with a fake downloader.
pub async fn start_server() -> TestServer {
    let fake = FakeFetcher::new();
    let dir = tempfile::tempdir().unwrap();
    let pins = Pins::default();
    let cache = Arc::new(MediaCache::open(dir.path().to_owned(), 1 << 28, pins.clone()).unwrap());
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
        limits: Arc::new(plulistentogether_server::limits::Limits::default()),
        client_ip_header: None,
    };
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(serve(listener, state));
    TestServer {
        addr,
        fake,
        cache,
        _dir: dir,
    }
}

/// A TCP relay whose connections can all be cut at once.
pub struct Proxy {
    pub addr: SocketAddr,
    cut: watch::Sender<u64>,
}

impl Proxy {
    pub async fn start(upstream: SocketAddr) -> Proxy {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (cut, _) = watch::channel(0u64);
        let tx = cut.clone();
        tokio::spawn(async move {
            loop {
                let Ok((mut down, _)) = listener.accept().await else {
                    return;
                };
                let mut cut_rx = tx.subscribe();
                tokio::spawn(async move {
                    let Ok(mut up) = TcpStream::connect(upstream).await else {
                        return;
                    };
                    tokio::select! {
                        _ = tokio::io::copy_bidirectional(&mut down, &mut up) => {}
                        _ = cut_rx.changed() => {}
                    }
                });
            }
        });
        Proxy { addr, cut }
    }

    pub fn ws_url(&self) -> String {
        format!("ws://{}/ws", self.addr)
    }

    /// Drops every connection currently going through the proxy.
    pub fn cut_all(&self) {
        self.cut.send_modify(|n| *n += 1);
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
