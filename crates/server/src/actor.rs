//! One task per session. It owns the [`Session`] state machine, feeds it the
//! time and the download progress, and broadcasts every change.

use std::collections::HashSet;
use std::future::pending;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use plulistentogether_protocol::{
    Command, ErrorCode, ErrorInfo, MemberId, MemberStatus, Notice, Prep, ServerMsg, SessionState,
    Source, TrackRef,
};
use tokio::sync::{broadcast, mpsc, oneshot};
use tokio::time::{Instant, sleep_until};

use crate::clock::ServerClock;
use crate::media::Downloads;
use crate::media::cache::Pins;
use crate::session::Session;

/// The downloadable tracks in a session's queue, shared with the registry
/// (which uses it to decide who may fetch which file) and with the cache pins.
pub type QueueTracks = Arc<Mutex<HashSet<TrackRef>>>;

const EVENT_CAPACITY: usize = 16;

#[derive(Clone)]
pub struct ActorContext {
    pub downloads: Arc<Downloads>,
    /// Shared with the cache: tracks in live queues are not evicted.
    pub pins: Pins,
    pub clock: ServerClock,
    /// How long an empty session lives before it is dropped.
    pub empty_ttl: Duration,
}

pub struct JoinedSession {
    pub member_id: MemberId,
    pub state: SessionState,
    /// Messages already serialized, so every member shares one rendering.
    pub events: broadcast::Receiver<Arc<str>>,
}

enum Msg {
    Join {
        nick: String,
        reply: oneshot::Sender<Result<JoinedSession, ErrorInfo>>,
    },
    Command {
        member: MemberId,
        cmd: Command,
        reply: oneshot::Sender<Result<(), ErrorInfo>>,
    },
    Status {
        member: MemberId,
        status: MemberStatus,
    },
    Leave {
        member: MemberId,
    },
    Snapshot {
        reply: oneshot::Sender<SessionState>,
    },
    MemberCount {
        reply: oneshot::Sender<usize>,
    },
    Prep {
        track: TrackRef,
        prep: Prep,
    },
    #[cfg(test)]
    Panic,
}

/// A way to talk to a session actor. `None` results mean the actor is gone
/// (the session expired).
#[derive(Clone)]
pub struct SessionHandle {
    tx: mpsc::UnboundedSender<Msg>,
}

impl SessionHandle {
    async fn ask<T>(&self, f: impl FnOnce(oneshot::Sender<T>) -> Msg) -> Option<T> {
        let (reply, rx) = oneshot::channel();
        self.tx.send(f(reply)).ok()?;
        rx.await.ok()
    }

    pub async fn join(&self, nick: String) -> Option<Result<JoinedSession, ErrorInfo>> {
        self.ask(|reply| Msg::Join { nick, reply }).await
    }

    pub async fn command(&self, member: MemberId, cmd: Command) -> Option<Result<(), ErrorInfo>> {
        self.ask(|reply| Msg::Command { member, cmd, reply }).await
    }

    pub async fn status(&self, member: MemberId, status: MemberStatus) {
        let _ = self.tx.send(Msg::Status { member, status });
    }

    pub async fn leave(&self, member: MemberId) {
        let _ = self.tx.send(Msg::Leave { member });
    }

    pub async fn snapshot(&self) -> Option<SessionState> {
        self.ask(|reply| Msg::Snapshot { reply }).await
    }

    pub async fn member_count(&self) -> Option<usize> {
        self.ask(|reply| Msg::MemberCount { reply }).await
    }
}

pub fn spawn_session(
    name: String,
    ctx: ActorContext,
    queue_tracks: QueueTracks,
    on_expire: Box<dyn FnOnce() + Send>,
) -> SessionHandle {
    let (tx, rx) = mpsc::unbounded_channel();
    let handle = SessionHandle { tx };
    let actor = Actor {
        session: Session::new(name),
        events: broadcast::channel(EVENT_CAPACITY).0,
        sent_version: 0,
        expires_at: Some(Instant::now() + ctx.empty_ttl),
        pinned: queue_tracks,
        ctx,
        handle: handle.clone(),
    };
    tokio::spawn(async move {
        // A guard, so the session is unregistered even if the actor panics.
        let _unregister = OnDrop(Some(on_expire));
        actor.run(rx).await;
    });
    handle
}

struct OnDrop(Option<Box<dyn FnOnce() + Send>>);

impl Drop for OnDrop {
    fn drop(&mut self) {
        if let Some(f) = self.0.take() {
            f();
        }
    }
}

struct Actor {
    session: Session,
    events: broadcast::Sender<Arc<str>>,
    sent_version: u64,
    /// Set while the session has no members.
    expires_at: Option<Instant>,
    /// The downloadable tracks of the queue currently pinned in the cache.
    pinned: QueueTracks,
    ctx: ActorContext,
    handle: SessionHandle,
}

impl Drop for Actor {
    /// However the actor ends (expiry, shutdown, panic), its queue no longer
    /// holds any files.
    fn drop(&mut self) {
        for t in self.pinned.lock().unwrap().drain() {
            self.ctx.pins.unpin(&t);
        }
    }
}

async fn sleep_until_opt(t: Option<Instant>) {
    match t {
        Some(t) => sleep_until(t).await,
        None => pending().await,
    }
}

impl Actor {
    async fn run(mut self, mut rx: mpsc::UnboundedReceiver<Msg>) {
        loop {
            let deadline = self
                .session
                .next_deadline()
                .map(|t| self.ctx.clock.instant_at(t));
            tokio::select! {
                msg = rx.recv() => match msg {
                    Some(msg) => self.handle(msg),
                    None => return,
                },
                () = sleep_until_opt(deadline) => {
                    let notices = self.session.tick(self.ctx.clock.now());
                    self.publish(notices);
                }
                () = sleep_until_opt(self.expires_at) => return,
            }
        }
    }

    fn handle(&mut self, msg: Msg) {
        let now = self.ctx.clock.now();
        let mut notices = Vec::new();
        match msg {
            Msg::Join { nick, reply } => {
                let result = self.session.join(nick).inspect(|_| {
                    self.expires_at = None;
                });
                self.publish(Vec::new());
                let _ = reply.send(result.map(|member_id| JoinedSession {
                    member_id,
                    state: self.session.snapshot(),
                    events: self.events.subscribe(),
                }));
                return;
            }
            Msg::Command { member, cmd, reply } => {
                let result = if self.session.has_member(member) {
                    self.session.apply(member, cmd, now)
                } else {
                    Err(ErrorInfo::new(
                        ErrorCode::NotInSession,
                        "not a member of this session",
                    ))
                };
                let result = result.map(|outcome| {
                    notices.extend(outcome.notices);
                    for track in outcome.added {
                        notices.extend(self.ensure(&track, now));
                    }
                });
                self.publish(notices);
                let _ = reply.send(result);
                return;
            }
            Msg::Status { member, status } => {
                notices.extend(self.session.set_status(member, status));
            }
            Msg::Leave { member } => {
                self.session.leave(member);
                if self.session.is_empty() {
                    self.expires_at = Some(Instant::now() + self.ctx.empty_ttl);
                }
            }
            Msg::Snapshot { reply } => {
                let _ = reply.send(self.session.snapshot());
                return;
            }
            Msg::MemberCount { reply } => {
                let _ = reply.send(self.session.member_count());
                return;
            }
            Msg::Prep { track, prep } => {
                notices.extend(self.session.set_prep(&track, prep, now));
            }
            #[cfg(test)]
            Msg::Panic => panic!("test panic"),
        }
        self.publish(notices);
    }

    /// Starts (or joins) the download of a freshly added track and feeds its
    /// progress back into the session.
    fn ensure(&mut self, track: &TrackRef, now: i64) -> Vec<Notice> {
        let mut rx = self.ctx.downloads.ensure(track);
        let current = rx.borrow().clone();
        // Already cached: no need to wait for a round trip.
        let notices = self.session.set_prep(track, current.clone(), now);
        if matches!(current, Prep::Ready | Prep::Failed { .. }) {
            return notices;
        }
        let (track, handle) = (track.clone(), self.handle.clone());
        tokio::spawn(async move {
            loop {
                if rx.changed().await.is_err() {
                    return;
                }
                let prep = rx.borrow_and_update().clone();
                let done = matches!(prep, Prep::Ready | Prep::Failed { .. });
                if handle
                    .tx
                    .send(Msg::Prep {
                        track: track.clone(),
                        prep,
                    })
                    .is_err()
                    || done
                {
                    return;
                }
            }
        });
        notices
    }

    /// Pins the tracks now in the queue and unpins the ones that left it.
    fn sync_pins(&mut self) {
        let now: HashSet<TrackRef> = self
            .session
            .queue()
            .iter()
            .filter(|e| e.track.source != Source::Spotify)
            .map(|e| e.track.track_ref())
            .collect();
        let mut pinned = self.pinned.lock().unwrap();
        for t in now.difference(&pinned) {
            self.ctx.pins.pin(t);
        }
        for t in pinned.difference(&now) {
            self.ctx.pins.unpin(t);
        }
        *pinned = now;
    }

    /// Broadcasts the notices and, if the version moved, the new state.
    fn publish(&mut self, notices: Vec<Notice>) {
        self.sync_pins();
        if self.session.version() != self.sent_version {
            self.sent_version = self.session.version();
            self.broadcast(&ServerMsg::State {
                state: self.session.snapshot(),
            });
        }
        for notice in notices {
            self.broadcast(&ServerMsg::Notice { notice });
        }
    }

    /// Serializes once for all subscribers.
    fn broadcast(&self, msg: &ServerMsg) {
        let text = serde_json::to_string(msg).expect("server messages serialize");
        let _ = self.events.send(Arc::from(text));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media::MediaCache;
    use crate::media::cache::Pins;
    use crate::media::fake::FakeFetcher;
    use crate::session::test_util;
    use plulistentogether_protocol::Playback;
    use plulistentogether_protocol::Track;
    use std::sync::atomic::{AtomicBool, Ordering};

    // Valid ids, since the server validates what clients add.
    fn sp(id: &str, dur: u64) -> Track {
        test_util::sp(&format!("{id:0<22}"), dur)
    }
    fn yt(id: &str, dur: u64) -> Track {
        test_util::yt(&format!("{id:0<11}"), dur)
    }

    struct Env {
        ctx: ActorContext,
        pins: Pins,
        fake: FakeFetcher,
        _dir: tempfile::TempDir,
    }

    fn env(ttl: Duration) -> Env {
        let fake = FakeFetcher::new();
        let dir = tempfile::tempdir().unwrap();
        let pins = Pins::default();
        let cache =
            Arc::new(MediaCache::open(dir.path().to_owned(), 1 << 20, pins.clone()).unwrap());
        let downloads = Downloads::new(Arc::new(fake.clone()), cache, 2, Duration::from_secs(60));
        let ctx = ActorContext {
            downloads,
            pins: pins.clone(),
            clock: ServerClock::new(),
            empty_ttl: ttl,
        };
        Env {
            ctx,
            pins,
            fake,
            _dir: dir,
        }
    }

    fn spawn(env: &Env) -> (SessionHandle, Arc<AtomicBool>) {
        let expired = Arc::new(AtomicBool::new(false));
        let flag = expired.clone();
        let h = spawn_session(
            "s".into(),
            env.ctx.clone(),
            QueueTracks::default(),
            Box::new(move || flag.store(true, Ordering::SeqCst)),
        );
        (h, expired)
    }

    fn drain(rx: &mut broadcast::Receiver<Arc<str>>) -> Vec<ServerMsg> {
        let mut v = Vec::new();
        while let Ok(m) = rx.try_recv() {
            v.push(serde_json::from_str(&m).unwrap());
        }
        v
    }

    fn last_playback(msgs: &[ServerMsg]) -> Option<Playback> {
        msgs.iter().rev().find_map(|m| match m {
            ServerMsg::State { state } => Some(state.playback.clone()),
            _ => None,
        })
    }

    #[tokio::test(start_paused = true)]
    async fn join_gets_state_and_events() {
        let e = env(Duration::from_secs(60));
        let (h, _) = spawn(&e);
        let mut j = h.join("ala".into()).await.unwrap().unwrap();
        assert_eq!(j.state.members.len(), 1);
        h.command(
            j.member_id,
            Command::Add {
                tracks: vec![sp("a", 5000)],
                next: false,
            },
        )
        .await
        .unwrap()
        .unwrap();
        tokio::time::sleep(Duration::from_millis(1)).await;
        let pb = last_playback(&drain(&mut j.events)).unwrap();
        assert!(matches!(pb, Playback::Playing { .. }));
    }

    #[tokio::test(start_paused = true)]
    async fn track_end_advances_without_commands() {
        let e = env(Duration::from_secs(60));
        let (h, _) = spawn(&e);
        let mut j = h.join("ala".into()).await.unwrap().unwrap();
        h.command(
            j.member_id,
            Command::Add {
                tracks: vec![sp("a", 1000), sp("b", 1000)],
                next: false,
            },
        )
        .await
        .unwrap()
        .unwrap();
        let b = h.snapshot().await.unwrap().queue[1].id;
        drain(&mut j.events);
        tokio::time::sleep(Duration::from_millis(1300)).await;
        let pb = last_playback(&drain(&mut j.events)).unwrap();
        assert!(
            matches!(pb, Playback::Playing { entry, .. } if entry == b),
            "{pb:?}"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn youtube_add_downloads_then_waits_then_plays() {
        let e = env(Duration::from_secs(60));
        e.fake.download_delay(Duration::from_millis(500));
        let (h, _) = spawn(&e);
        let mut j = h.join("ala".into()).await.unwrap().unwrap();
        h.command(
            j.member_id,
            Command::Add {
                tracks: vec![yt("x", 9000)],
                next: false,
            },
        )
        .await
        .unwrap()
        .unwrap();
        tokio::time::sleep(Duration::from_millis(1)).await;
        let msgs = drain(&mut j.events);
        assert!(matches!(
            last_playback(&msgs),
            Some(Playback::Waiting { .. })
        ));
        tokio::time::sleep(Duration::from_secs(1)).await;
        let msgs = drain(&mut j.events);
        assert!(
            matches!(last_playback(&msgs), Some(Playback::Playing { .. })),
            "{msgs:?}"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn empty_session_expires_after_ttl() {
        let e = env(Duration::from_secs(60));
        let (h, expired) = spawn(&e);
        let j = h.join("ala".into()).await.unwrap().unwrap();
        h.leave(j.member_id).await;
        tokio::time::sleep(Duration::from_secs(59)).await;
        assert!(!expired.load(Ordering::SeqCst));
        assert!(h.snapshot().await.is_some());
        tokio::time::sleep(Duration::from_secs(2)).await;
        assert!(expired.load(Ordering::SeqCst));
        assert!(h.snapshot().await.is_none());
    }

    #[tokio::test(start_paused = true)]
    async fn rejoin_cancels_expiry() {
        let e = env(Duration::from_secs(60));
        let (h, expired) = spawn(&e);
        let j = h.join("ala".into()).await.unwrap().unwrap();
        h.leave(j.member_id).await;
        tokio::time::sleep(Duration::from_secs(50)).await;
        let _j2 = h.join("ola".into()).await.unwrap().unwrap();
        tokio::time::sleep(Duration::from_secs(120)).await;
        assert!(!expired.load(Ordering::SeqCst));
        assert!(h.snapshot().await.is_some());
    }

    #[tokio::test(start_paused = true)]
    async fn command_from_non_member_is_rejected() {
        let e = env(Duration::from_secs(60));
        let (h, _) = spawn(&e);
        let err = h.command(99, Command::Play).await.unwrap().unwrap_err();
        assert_eq!(err.code, ErrorCode::NotInSession);
    }

    #[tokio::test(start_paused = true)]
    async fn queue_entries_are_pinned_and_released_on_expiry() {
        // RF4: pins disappear with the session, so the file can be evicted.
        let e = env(Duration::from_secs(60));
        let (h, expired) = spawn(&e);
        let j = h.join("ala".into()).await.unwrap().unwrap();
        h.command(
            j.member_id,
            Command::Add {
                tracks: vec![yt("x", 9000), sp("s", 9000)],
                next: false,
            },
        )
        .await
        .unwrap()
        .unwrap();
        let x = yt("x", 9000).track_ref();
        assert!(e.pins.is_pinned(&x));
        // Spotify tracks have no server file.
        assert!(!e.pins.is_pinned(&sp("s", 9000).track_ref()));
        h.leave(j.member_id).await;
        tokio::time::sleep(Duration::from_secs(30)).await;
        assert!(e.pins.is_pinned(&x));
        tokio::time::sleep(Duration::from_secs(40)).await;
        assert!(expired.load(Ordering::SeqCst));
        assert!(!e.pins.is_pinned(&x));
    }

    #[tokio::test(start_paused = true)]
    async fn remove_unpins() {
        let e = env(Duration::from_secs(60));
        let (h, _) = spawn(&e);
        let j = h.join("ala".into()).await.unwrap().unwrap();
        let add = |tracks| Command::Add {
            tracks,
            next: false,
        };
        h.command(j.member_id, add(vec![yt("x", 9000), yt("x", 9000)]))
            .await
            .unwrap()
            .unwrap();
        let x = yt("x", 9000).track_ref();
        let q = h.snapshot().await.unwrap().queue;
        h.command(j.member_id, Command::Remove { entry: q[0].id })
            .await
            .unwrap()
            .unwrap();
        assert!(e.pins.is_pinned(&x), "still in the queue once");
        h.command(j.member_id, Command::Remove { entry: q[1].id })
            .await
            .unwrap()
            .unwrap();
        assert!(!e.pins.is_pinned(&x));
    }

    #[tokio::test(start_paused = true)]
    async fn events_are_serialized_once() {
        let e = env(Duration::from_secs(60));
        let (h, _) = spawn(&e);
        let mut j = h.join("ala".into()).await.unwrap().unwrap();
        let mut other = h.join("ola".into()).await.unwrap().unwrap();
        while j.events.try_recv().is_ok() {}
        while other.events.try_recv().is_ok() {}
        h.command(
            j.member_id,
            Command::Add {
                tracks: vec![sp("a", 5000)],
                next: false,
            },
        )
        .await
        .unwrap()
        .unwrap();
        let version = h.snapshot().await.unwrap().version;
        let a = j.events.try_recv().unwrap();
        let b = other.events.try_recv().unwrap();
        // The very same allocation: serialized once, shared by everyone.
        assert!(Arc::ptr_eq(&a, &b));
        let ServerMsg::State { state } = serde_json::from_str(&a).unwrap() else {
            panic!("not a state: {a}");
        };
        assert_eq!(state.version, version);
    }

    #[tokio::test(start_paused = true)]
    async fn panicking_actor_still_unregisters() {
        let e = env(Duration::from_secs(60));
        let (h, expired) = spawn(&e);
        h.tx.send(Msg::Panic).unwrap();
        tokio::time::sleep(Duration::from_millis(1)).await;
        assert!(expired.load(Ordering::SeqCst));
    }
}
