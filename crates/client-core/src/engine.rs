//! Turns the shared session state into "what to play and from when".

use std::collections::HashSet;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use plulistentogether_protocol::{
    EntryId, MemberStatus, Playback, Prep, ServerTime, SessionState, Source, Track,
};
use tokio::sync::mpsc;

use crate::PREFETCH_AHEAD;
use crate::audio::PcmSource;
use crate::audio::mixer::Scheduled;
use crate::audio::output::AudioSink;
use crate::clock::{ClockSync, LocalClock};
use crate::connection::Connection;
use crate::sources::SourceFactory;

/// Head start for opening a source when joining mid-track.
pub const OPEN_MARGIN_MS: i64 = 400;
/// How long before the end of the current track the next one is prepared.
pub const PRELOAD_MS: i64 = 30_000;

#[derive(Clone, Debug, PartialEq)]
pub struct Slot {
    pub entry: EntryId,
    pub track: Track,
    pub anchor: ServerTime,
}

#[derive(Clone, Debug, PartialEq, Default)]
pub struct Target {
    pub current: Option<Slot>,
    pub next: Option<Slot>,
}

/// What should be playing at `server_now`. Pure.
pub fn plan(state: &SessionState, server_now: ServerTime) -> Target {
    let Playback::Playing { entry, anchor } = state.playback else {
        return Target::default();
    };
    let Some(idx) = state.queue.iter().position(|e| e.id == entry) else {
        return Target::default();
    };
    let cur = &state.queue[idx];
    let current = Slot {
        entry,
        track: cur.track.clone(),
        anchor,
    };
    let end = anchor + cur.track.duration_ms as i64;
    // The server skips failed entries and waits for ones still preparing, so
    // only the first non-failed entry can follow.
    let next = state.queue[idx + 1..]
        .iter()
        .find(|e| !matches!(e.prep, Prep::Failed { .. }))
        .filter(|e| matches!(e.prep, Prep::Ready) && server_now >= end - PRELOAD_MS)
        .map(|e| Slot {
            entry: e.id,
            track: e.track.clone(),
            anchor: end,
        });
    Target {
        current: Some(current),
        next,
    }
}

type Key = (EntryId, ServerTime);

enum Opened {
    Current {
        generation: u64,
        slot: Slot,
        pos_ms: u64,
        result: Result<Box<dyn PcmSource>, String>,
    },
    Next {
        generation: u64,
        slot: Slot,
        result: Result<Box<dyn PcmSource>, String>,
    },
}

pub struct Engine {
    last: Arc<Mutex<Target>>,
    sink: Arc<dyn AudioSink>,
    task: tokio::task::JoinHandle<()>,
}

impl Engine {
    /// Spawns the engine task on the current tokio runtime.
    pub fn start(
        conn: Connection,
        sink: Arc<dyn AudioSink>,
        factory: Arc<dyn SourceFactory>,
        clock: LocalClock,
    ) -> Engine {
        let last = Arc::new(Mutex::new(Target::default()));
        let (tx, rx) = mpsc::unbounded_channel();
        let worker = Worker {
            clock_sync: conn.clock_sync(),
            conn,
            sink: sink.clone(),
            factory,
            clock,
            last: last.clone(),
            tx,
            desired_current: None,
            current_settled: false,
            desired_next: None,
            next_scheduled: None,
            current_gen: 0,
            next_gen: 0,
            sink_active: false,
            prefetched: HashSet::new(),
        };
        let task = tokio::spawn(worker.run(rx));
        Engine { last, sink, task }
    }

    /// Stops the engine and the sound.
    pub fn stop(&self) {
        self.task.abort();
        self.sink.stop();
    }

    /// The last target computed (diagnostics).
    pub fn last_target(&self) -> Target {
        self.last.lock().unwrap().clone()
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        self.task.abort();
    }
}

struct Worker {
    conn: Connection,
    clock_sync: Arc<Mutex<ClockSync>>,
    sink: Arc<dyn AudioSink>,
    factory: Arc<dyn SourceFactory>,
    clock: LocalClock,
    last: Arc<Mutex<Target>>,
    tx: mpsc::UnboundedSender<Opened>,
    /// The `(entry, anchor)` we last started realising. A new `State` with
    /// the same pair (a member's status changed, a download progressed) must
    /// not touch the audio.
    desired_current: Option<Key>,
    /// The open for `desired_current` has finished (successfully or not).
    current_settled: bool,
    desired_next: Option<Key>,
    /// The mixer holds `desired_next`.
    next_scheduled: Option<Key>,
    current_gen: u64,
    next_gen: u64,
    sink_active: bool,
    /// Entries `factory.prefetch` was already called for.
    prefetched: HashSet<EntryId>,
}

impl Worker {
    async fn run(mut self, mut rx: mpsc::UnboundedReceiver<Opened>) {
        let mut session = self.conn.session();
        loop {
            self.reconcile();
            // Without clock samples nothing can be planned: look again soon.
            let wait = if self.clock_sync.lock().unwrap().samples() == 0 {
                Duration::from_millis(50)
            } else {
                Duration::from_millis(500)
            };
            tokio::select! {
                changed = session.changed() => {
                    if changed.is_err() {
                        return;
                    }
                }
                Some(opened) = rx.recv() => self.on_opened(opened),
                _ = tokio::time::sleep(wait) => {}
            }
        }
    }

    fn server_now(&self) -> Option<ServerTime> {
        self.clock_sync
            .lock()
            .unwrap()
            .to_server_ms(self.clock.now_ns())
            .map(|ms| ms.round() as ServerTime)
    }

    fn reconcile(&mut self) {
        let Some(state) = self.conn.session().borrow().clone() else {
            return;
        };
        let Some(server_now) = self.server_now() else {
            return;
        };
        self.prefetch_ahead(&state);
        let target = plan(&state, server_now);
        *self.last.lock().unwrap() = target.clone();

        let Some(current) = target.current else {
            // Paused, waiting or idle.
            if self.sink_active {
                self.sink.stop();
                self.sink_active = false;
            }
            self.current_gen += 1;
            self.next_gen += 1;
            self.desired_current = None;
            self.current_settled = false;
            self.desired_next = None;
            self.next_scheduled = None;
            return;
        };
        let key = (current.entry, current.anchor);
        if self.desired_current != Some(key) {
            self.change_current(current, server_now);
        }
        let next_key = target.next.as_ref().map(|n| (n.entry, n.anchor));
        if self.desired_next.is_some() && next_key != self.desired_next {
            // The upcoming track was removed, moved or replaced: the mixer
            // must not start it at the end of this one.
            if self.next_scheduled.is_some() {
                self.sink.clear_next();
            }
            self.next_gen += 1;
            self.desired_next = None;
            self.next_scheduled = None;
        }
        if self.current_settled
            && let Some(next) = target.next
            && self.desired_next != next_key
        {
            self.open_next(next);
        }
    }

    /// Asks the factory to fetch and measure the next few files, once each.
    fn prefetch_ahead(&mut self, state: &SessionState) {
        let current = match state.playback {
            Playback::Idle => return,
            Playback::Playing { entry, .. }
            | Playback::Paused { entry, .. }
            | Playback::Waiting { entry, .. } => entry,
        };
        let Some(idx) = state.queue.iter().position(|e| e.id == current) else {
            return;
        };
        self.prefetched
            .retain(|id| state.queue.iter().any(|e| e.id == *id));
        let wanted: Vec<_> = state.queue[idx + 1..]
            .iter()
            .filter(|e| matches!(e.prep, Prep::Ready) && e.track.source != Source::Spotify)
            .take(PREFETCH_AHEAD)
            .filter(|e| self.prefetched.insert(e.id))
            .map(|e| e.track.clone())
            .collect();
        for track in wanted {
            let factory = self.factory.clone();
            tokio::spawn(async move { factory.prefetch(&track).await });
        }
    }

    fn change_current(&mut self, slot: Slot, server_now: ServerTime) {
        let key = (slot.entry, slot.anchor);
        self.current_gen += 1;
        self.desired_current = Some(key);
        if self.next_scheduled == Some(key) {
            // The mixer is (or is about to be) playing it as the "next" one,
            // exactly on schedule: nothing to open.
            self.current_settled = true;
            self.desired_next = None;
            self.next_scheduled = None;
            self.next_gen += 1;
            self.sink_active = true;
            return;
        }
        // Setting a new current drops whatever the mixer had queued next.
        self.next_gen += 1;
        self.desired_next = None;
        self.next_scheduled = None;
        self.current_settled = false;
        let pos_ms = (server_now + OPEN_MARGIN_MS - slot.anchor).max(0) as u64;
        self.conn.report_status(MemberStatus::Buffering);
        let generation = self.current_gen;
        let factory = self.factory.clone();
        let tx = self.tx.clone();
        tokio::spawn(async move {
            let result = factory.open(&slot.track, pos_ms).await;
            let _ = tx.send(Opened::Current {
                generation,
                slot,
                pos_ms,
                result,
            });
        });
    }

    fn open_next(&mut self, slot: Slot) {
        self.next_gen += 1;
        self.desired_next = Some((slot.entry, slot.anchor));
        self.next_scheduled = None;
        let generation = self.next_gen;
        let factory = self.factory.clone();
        let tx = self.tx.clone();
        tokio::spawn(async move {
            let result = factory.open(&slot.track, 0).await;
            let _ = tx.send(Opened::Next {
                generation,
                slot,
                result,
            });
        });
    }

    fn on_opened(&mut self, opened: Opened) {
        match opened {
            Opened::Current {
                generation,
                slot,
                pos_ms,
                result,
            } => {
                if generation != self.current_gen {
                    return; // superseded while opening
                }
                self.current_settled = true;
                match result {
                    Ok(source) => {
                        let Some(start_ns) = self
                            .clock_sync
                            .lock()
                            .unwrap()
                            .to_local_ns(slot.anchor + pos_ms as i64)
                        else {
                            return;
                        };
                        self.sink.schedule_current(Scheduled {
                            id: slot.entry,
                            source,
                            start_ns,
                        });
                        self.sink_active = true;
                        self.conn.report_status(MemberStatus::Ready);
                    }
                    Err(reason) => self.cannot_play(&slot, reason),
                }
            }
            Opened::Next {
                generation,
                slot,
                result,
            } => {
                if generation != self.next_gen {
                    return;
                }
                match result {
                    Ok(source) => {
                        let Some(start_ns) =
                            self.clock_sync.lock().unwrap().to_local_ns(slot.anchor)
                        else {
                            return;
                        };
                        self.sink.schedule_next(Scheduled {
                            id: slot.entry,
                            source,
                            start_ns,
                        });
                        self.next_scheduled = Some((slot.entry, slot.anchor));
                    }
                    Err(reason) => self.cannot_play(&slot, reason),
                }
            }
        }
    }

    fn cannot_play(&self, slot: &Slot, reason: String) {
        tracing::warn!(
            entry = slot.entry,
            "cannot play {:?}: {reason}",
            slot.track.title
        );
        self.conn.report_status(MemberStatus::CannotPlay {
            entry: slot.entry,
            reason,
        });
    }
}

#[cfg(test)]
mod tests {
    use plulistentogether_protocol::{Member, QueueEntry, Source};

    use super::*;

    fn entry(id: EntryId, dur: u64, prep: Prep) -> QueueEntry {
        QueueEntry {
            id,
            track: Track {
                source: Source::Youtube,
                id: format!("t{id}"),
                title: format!("title {id}"),
                artists: vec![],
                duration_ms: dur,
                artwork_url: None,
            },
            added_by: "ala".into(),
            prep,
        }
    }

    fn state(queue: Vec<QueueEntry>, playback: Playback) -> SessionState {
        SessionState {
            name: "s".into(),
            version: 1,
            queue,
            playback,
            repeat: Default::default(),
            members: Vec::<Member>::new(),
        }
    }

    #[test]
    fn playing_gives_current() {
        let s = state(
            vec![entry(1, 100_000, Prep::Ready)],
            Playback::Playing {
                entry: 1,
                anchor: 5_000,
            },
        );
        let t = plan(&s, 6_000);
        let cur = t.current.unwrap();
        assert_eq!((cur.entry, cur.anchor), (1, 5_000));
        assert_eq!(t.next, None);
    }

    #[test]
    fn paused_gives_nothing() {
        let q = vec![entry(1, 100_000, Prep::Ready)];
        for playback in [
            Playback::Idle,
            Playback::Paused {
                entry: 1,
                position_ms: 5,
            },
            Playback::Waiting {
                entry: 1,
                position_ms: 5,
            },
        ] {
            assert_eq!(plan(&state(q.clone(), playback), 1_000), Target::default());
        }
    }

    #[test]
    fn next_only_within_preload_and_ready() {
        let playing = Playback::Playing {
            entry: 1,
            anchor: 0,
        };
        // 40 s before the end: too early.
        let s = state(
            vec![
                entry(1, 100_000, Prep::Ready),
                entry(2, 50_000, Prep::Ready),
            ],
            playing.clone(),
        );
        assert_eq!(plan(&s, 60_000).next, None);
        // 20 s before the end: next, anchored at the current's end.
        let next = plan(&s, 80_000).next.unwrap();
        assert_eq!((next.entry, next.anchor), (2, 100_000));
        // Not ready yet.
        let s = state(
            vec![
                entry(1, 100_000, Prep::Ready),
                entry(2, 50_000, Prep::Preparing { progress: None }),
            ],
            playing,
        );
        assert_eq!(plan(&s, 80_000).next, None);
    }

    #[test]
    fn next_skips_failed() {
        let s = state(
            vec![
                entry(1, 100_000, Prep::Ready),
                entry(2, 50_000, Prep::Failed { reason: "x".into() }),
                entry(3, 50_000, Prep::Ready),
            ],
            Playback::Playing {
                entry: 1,
                anchor: 0,
            },
        );
        let next = plan(&s, 90_000).next.unwrap();
        assert_eq!((next.entry, next.anchor), (3, 100_000));
    }
}
