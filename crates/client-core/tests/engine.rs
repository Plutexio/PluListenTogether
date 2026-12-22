mod common;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use common::*;
use plulistentogether_client_core::audio::PcmSource;
use plulistentogether_client_core::audio::file::MediaFetcher;
use plulistentogether_client_core::audio::mixer::{MixerStats, Scheduled};
use plulistentogether_client_core::audio::output::AudioSink;
use plulistentogether_client_core::clock::LocalClock;
use plulistentogether_client_core::connection::{ConnStatus, Connection, JoinRequest};
use plulistentogether_client_core::engine::Engine;
use plulistentogether_client_core::sources::{ServerFiles, SourceFactory, Sources};
use plulistentogether_client_core::spotify::SpotifyAccount;
use plulistentogether_client_core::spotify::playback::SpotifyPlayback;
use plulistentogether_protocol::{Command, MemberStatus, Notice, Playback, Source, Track};
use tokio::time::{sleep, timeout};

#[derive(Debug, Clone, PartialEq)]
enum Call {
    Current { id: u64, start_ns: i64 },
    Next { id: u64, start_ns: i64 },
    ClearNext,
    Stop,
}

#[derive(Default)]
struct FakeSink {
    calls: Mutex<Vec<Call>>,
}

impl FakeSink {
    fn calls(&self) -> Vec<Call> {
        self.calls.lock().unwrap().clone()
    }
    fn count(&self, f: impl Fn(&Call) -> bool) -> usize {
        self.calls().iter().filter(|c| f(c)).count()
    }
    fn currents(&self) -> usize {
        self.count(|c| matches!(c, Call::Current { .. }))
    }
    fn stops(&self) -> usize {
        self.count(|c| matches!(c, Call::Stop))
    }
}

impl AudioSink for FakeSink {
    fn sample_rate(&self) -> u32 {
        48_000
    }
    fn schedule_current(&self, s: Scheduled) {
        self.calls.lock().unwrap().push(Call::Current {
            id: s.id,
            start_ns: s.start_ns,
        });
    }
    fn schedule_next(&self, s: Scheduled) {
        self.calls.lock().unwrap().push(Call::Next {
            id: s.id,
            start_ns: s.start_ns,
        });
    }
    fn clear_next(&self) {
        self.calls.lock().unwrap().push(Call::ClearNext);
    }
    fn stop(&self) {
        self.calls.lock().unwrap().push(Call::Stop);
    }
    fn set_volume(&self, _: f32) {}
    fn set_offset_ms(&self, _: i32) {}
    fn stats(&self) -> MixerStats {
        MixerStats::default()
    }
}

struct Silence;
impl PcmSource for Silence {
    fn sample_rate(&self) -> u32 {
        48_000
    }
    fn read(&mut self, out: &mut [f32]) -> usize {
        out.fill(0.0);
        out.len() / 2
    }
    fn finished(&self) -> bool {
        false
    }
}

#[derive(Default)]
struct FakeFactory {
    opens: Mutex<Vec<(String, u64)>>,
    prefetches: Mutex<Vec<String>>,
    fail: Mutex<Option<String>>,
}

impl FakeFactory {
    fn opens(&self) -> Vec<(String, u64)> {
        self.opens.lock().unwrap().clone()
    }
    fn prefetches(&self) -> Vec<String> {
        self.prefetches.lock().unwrap().clone()
    }
}

#[async_trait]
impl SourceFactory for FakeFactory {
    async fn prefetch(&self, track: &Track) {
        self.prefetches.lock().unwrap().push(track.id.clone());
    }

    async fn open(&self, track: &Track, start_ms: u64) -> Result<Box<dyn PcmSource>, String> {
        self.opens
            .lock()
            .unwrap()
            .push((track.id.clone(), start_ms));
        match self.fail.lock().unwrap().clone() {
            Some(reason) => Err(reason),
            None => Ok(Box::new(Silence)),
        }
    }
}

struct Client {
    conn: Connection,
    sink: Arc<FakeSink>,
    factory: Arc<FakeFactory>,
    _engine: Engine,
}

fn request(create: bool, nick: &str) -> JoinRequest {
    if create {
        JoinRequest::Create {
            server_key: KEY.into(),
            name: "room".into(),
            password: "password1".into(),
            nick: nick.into(),
            room_id: None,
        }
    } else {
        JoinRequest::Join {
            name: "room".into(),
            password: "password1".into(),
            nick: nick.into(),
        }
    }
}

async fn connected(conn: &Connection) {
    let mut s = conn.status();
    timeout(
        Duration::from_secs(5),
        s.wait_for(|s| *s == ConnStatus::Connected),
    )
    .await
    .expect("never connected")
    .unwrap();
}

async fn client(url: String, create: bool, nick: &str, fail: Option<&str>) -> Client {
    let clock = LocalClock::new();
    let conn = Connection::start(url, request(create, nick), clock);
    let sink = Arc::new(FakeSink::default());
    let factory = Arc::new(FakeFactory::default());
    *factory.fail.lock().unwrap() = fail.map(str::to_owned);
    let engine = Engine::start(conn.clone(), sink.clone(), factory.clone(), clock);
    connected(&conn).await;
    Client {
        conn,
        sink,
        factory,
        _engine: engine,
    }
}

async fn add_yt(a: &Connection) {
    a.command(Command::Add {
        tracks: vec![track(Source::Youtube, "ytytytytyty", 120_000)],
        next: false,
    })
    .await
    .unwrap();
}

async fn until(what: &str, mut f: impl FnMut() -> bool) {
    timeout(Duration::from_secs(8), async {
        while !f() {
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("timed out waiting for {what}"));
}

#[tokio::test]
async fn late_join_starts_mid_track() {
    let server = start_server().await;
    let a = client(server.ws_url(), true, "ala", None).await;
    add_yt(&a.conn).await;
    let added = std::time::Instant::now();
    sleep(Duration::from_secs(3)).await;
    let b = client(server.ws_url(), false, "bob", None).await;
    until("B to open", || !b.factory.opens().is_empty()).await;
    let elapsed = added.elapsed().as_millis() as u64;
    let (id, start) = b.factory.opens()[0].clone();
    assert_eq!(id, "ytytytytyty");
    // The position when B opened: time since the add, minus the server's
    // start lead (250 ms), plus the open margin (400 ms). B's own join time
    // varies (slow CI machines), so the upper bound follows the clock.
    assert!(
        (3000..=elapsed + 150 + 100).contains(&start),
        "opened at {start} ms, {elapsed} ms after the add"
    );
    until("B to schedule", || b.sink.currents() == 1).await;
}

#[tokio::test]
async fn same_anchor_does_not_reopen() {
    let server = start_server().await;
    let a = client(server.ws_url(), true, "ala", None).await;
    let b = client(server.ws_url(), false, "bob", None).await;
    add_yt(&a.conn).await;
    until("B to schedule", || b.sink.currents() == 1).await;
    let version = |c: &Connection| c.session().borrow().as_ref().map(|s| s.version);
    let before = version(&b.conn);
    for i in 0..6 {
        let status = if i % 2 == 0 {
            MemberStatus::Buffering
        } else {
            MemberStatus::Ready
        };
        b.conn.report_status(status);
        a.conn.report_status(MemberStatus::Buffering);
        sleep(Duration::from_millis(50)).await;
    }
    sleep(Duration::from_millis(1200)).await;
    assert!(
        version(&b.conn) > before,
        "statuses did not bump the version"
    );
    assert_eq!(b.factory.opens().len(), 1);
    assert_eq!(b.sink.currents(), 1);
}

#[tokio::test]
async fn seek_reopens_at_new_position() {
    let server = start_server().await;
    let a = client(server.ws_url(), true, "ala", None).await;
    let b = client(server.ws_url(), false, "bob", None).await;
    add_yt(&a.conn).await;
    until("B to schedule", || b.sink.currents() == 1).await;
    a.conn
        .command(Command::Seek {
            position_ms: 60_000,
        })
        .await
        .unwrap();
    until("second open", || b.factory.opens().len() == 2).await;
    let start = b.factory.opens()[1].1;
    assert!((60_000..=60_900).contains(&start), "opened at {start} ms");
    until("second schedule", || b.sink.currents() == 2).await;
}

#[tokio::test]
async fn pause_stops_sink() {
    let server = start_server().await;
    let a = client(server.ws_url(), true, "ala", None).await;
    let b = client(server.ws_url(), false, "bob", None).await;
    add_yt(&a.conn).await;
    until("B to schedule", || b.sink.currents() == 1).await;
    a.conn.command(Command::Pause).await.unwrap();
    until("stop", || b.sink.stops() >= 1).await;
}

#[tokio::test]
async fn open_error_reports_cannot_play() {
    let server = start_server().await;
    let a = client(server.ws_url(), true, "ala", None).await;
    let mut notices = a.conn.notices();
    let _b = client(server.ws_url(), false, "bob", Some("no codec")).await;
    add_yt(&a.conn).await;
    let notice = timeout(Duration::from_secs(8), async {
        loop {
            if let Ok(n @ Notice::CannotPlay { .. }) = notices.recv().await {
                return n;
            }
        }
    })
    .await
    .expect("no notice");
    match notice {
        Notice::CannotPlay { nick, reason, .. } => {
            assert_eq!(nick, "bob");
            assert!(reason.contains("no codec"), "{reason}");
        }
        _ => unreachable!(),
    }
    let state = a.conn.session().borrow().clone().unwrap();
    assert!(matches!(state.playback, Playback::Playing { .. }));
}

#[tokio::test]
async fn two_clients_schedule_same_start() {
    let server = start_server().await;
    let a = client(server.ws_url(), true, "ala", None).await;
    let b = client(server.ws_url(), false, "bob", None).await;
    // Let the clocks settle a little.
    sleep(Duration::from_secs(2)).await;
    add_yt(&a.conn).await;
    until("both to schedule", || {
        a.sink.currents() == 1 && b.sink.currents() == 1
    })
    .await;
    let anchor_of = |c: &Client| {
        let Call::Current { start_ns, .. } = c.sink.calls()[0].clone() else {
            panic!("first call is not a current")
        };
        let start_ms = c.factory.opens()[0].1;
        let sync = c.conn.clock_sync();
        let server_ms = sync.lock().unwrap().to_server_ms(start_ns).unwrap();
        server_ms - start_ms as f64
    };
    let diff = (anchor_of(&a) - anchor_of(&b)).abs();
    assert!(diff < 5.0, "anchors differ by {diff} ms");
}

#[tokio::test]
async fn disconnect_keeps_playing() {
    let server = start_server().await;
    let proxy = Proxy::start(server.addr).await;
    let a = client(server.ws_url(), true, "ala", None).await;
    let b = client(proxy.ws_url(), false, "bob", None).await;
    add_yt(&a.conn).await;
    until("B to schedule", || b.sink.currents() == 1).await;
    proxy.cut_all();
    // Playing on, according to the last known state.
    sleep(Duration::from_secs(2)).await;
    assert_eq!(b.sink.stops(), 0);
    connected(&b.conn).await;
    sleep(Duration::from_secs(1)).await;
    assert_eq!(b.sink.stops(), 0);
    assert_eq!(b.factory.opens().len(), 1);
    assert_eq!(b.sink.currents(), 1);
}

#[tokio::test]
async fn next_track_is_preloaded_and_promoted_without_reopening() {
    let server = start_server().await;
    let a = client(server.ws_url(), true, "ala", None).await;
    let b = client(server.ws_url(), false, "bob", None).await;
    a.conn
        .command(Command::Add {
            tracks: vec![
                track(Source::Youtube, "first000000", 3_000),
                track(Source::Youtube, "second00000", 120_000),
            ],
            next: false,
        })
        .await
        .unwrap();
    // The second track is opened from 0 and scheduled as "next" right away
    // (it is within the preload window).
    until("next scheduled", || {
        b.sink.count(|c| matches!(c, Call::Next { .. })) == 1
    })
    .await;
    assert_eq!(b.factory.opens()[1].0, "second00000");
    assert_eq!(b.factory.opens()[1].1, 0);
    // After the first track ends the server moves on; we must not reopen.
    until("server moved on", || {
        matches!(
            b.conn
                .session()
                .borrow()
                .as_ref()
                .map(|s| s.playback.clone()),
            Some(Playback::Playing { entry: 2, .. })
        )
    })
    .await;
    sleep(Duration::from_millis(1200)).await;
    assert_eq!(b.factory.opens().len(), 2, "{:?}", b.factory.opens());
    assert_eq!(b.sink.currents(), 1);
}

#[tokio::test]
async fn removed_next_is_cleared_from_the_mixer() {
    let server = start_server().await;
    let a = client(server.ws_url(), true, "ala", None).await;
    let b = client(server.ws_url(), false, "bob", None).await;
    a.conn
        .command(Command::Add {
            tracks: vec![
                track(Source::Youtube, "first000000", 20_000),
                track(Source::Youtube, "second00000", 120_000),
            ],
            next: false,
        })
        .await
        .unwrap();
    until("next scheduled", || {
        b.sink.count(|c| matches!(c, Call::Next { .. })) == 1
    })
    .await;
    // Someone removes the upcoming track: the mixer must not start it.
    a.conn.command(Command::Remove { entry: 2 }).await.unwrap();
    until("next cleared", || {
        b.sink.count(|c| matches!(c, Call::ClearNext)) == 1
    })
    .await;
    assert_eq!(b.sink.currents(), 1);
}

/// Review focus: a partner adds a Spotify track and I am not logged in.
#[tokio::test]
async fn spotify_without_login_reports_cannot_play() {
    let server = start_server().await;
    let a = client(server.ws_url(), true, "ala", None).await;
    let mut notices = a.conn.notices();

    // Bob runs the real source factory over an empty config dir.
    let clock = LocalClock::new();
    let conn = Connection::start(server.ws_url(), request(false, "bob"), clock);
    let dir = tempfile::tempdir().unwrap();
    let sources = Sources::new(
        ServerFiles::new(MediaFetcher::new(&server.ws_url()).unwrap(), conn.clone()),
        SpotifyPlayback::new(SpotifyAccount::new(dir.path().join("spotify"))),
    );
    let sink = Arc::new(FakeSink::default());
    let _engine = Engine::start(conn.clone(), sink.clone(), Arc::new(sources), clock);
    connected(&conn).await;

    a.conn
        .command(Command::Add {
            tracks: vec![track(Source::Spotify, "4uLU6hMCjMI75M1A2tKUQC", 120_000)],
            next: false,
        })
        .await
        .unwrap();
    let notice = timeout(Duration::from_secs(8), async {
        loop {
            if let Ok(n @ Notice::CannotPlay { .. }) = notices.recv().await {
                return n;
            }
        }
    })
    .await
    .expect("no notice");
    match notice {
        Notice::CannotPlay { nick, reason, .. } => {
            assert_eq!(nick, "bob");
            assert!(reason.contains("zaloguj się do Spotify"), "{reason}");
        }
        _ => unreachable!(),
    }
    let state = a.conn.session().borrow().clone().unwrap();
    assert!(matches!(state.playback, Playback::Playing { .. }));
    assert_eq!(sink.currents(), 0);
}

#[tokio::test]
async fn prefetches_next_three_ready_files() {
    let server = start_server().await;
    let a = client(server.ws_url(), true, "ala", None).await;
    let b = client(server.ws_url(), false, "bob", None).await;
    a.conn
        .command(Command::Add {
            tracks: vec![
                track(Source::Youtube, "cur00000000", 300_000),
                track(Source::Youtube, "yt100000000", 300_000),
                track(Source::Spotify, "4uLU6hMCjMI75M1A2tKUQC", 300_000),
                track(Source::Youtube, "yt200000000", 300_000),
                track(Source::Youtube, "yt300000000", 300_000),
                track(Source::Youtube, "yt400000000", 300_000),
            ],
            next: false,
        })
        .await
        .unwrap();
    until("three prefetches", || b.factory.prefetches().len() >= 3).await;
    // Bump the session version a few times: nothing is prefetched again.
    for i in 0..4 {
        a.conn.report_status(if i % 2 == 0 {
            MemberStatus::Buffering
        } else {
            MemberStatus::Ready
        });
        sleep(Duration::from_millis(100)).await;
    }
    sleep(Duration::from_millis(1200)).await;
    let mut got = b.factory.prefetches();
    got.sort();
    assert_eq!(got, ["yt100000000", "yt200000000", "yt300000000"]);
}
