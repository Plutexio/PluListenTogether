//! The pure, deterministic state machine of one listening session.
//!
//! Time is always passed in (`now`, a [`ServerTime`]), so the machine never
//! reads a clock and tests can drive it step by step. Every change visible in
//! [`Session::snapshot`] bumps [`Session::version`] by exactly one per call.

use rand::rngs::StdRng;
use rand::seq::SliceRandom;
use rand::{Rng, SeedableRng};

use crate::validate;

use plulistentogether_protocol::{
    Command, EntryId, ErrorCode, ErrorInfo, Member, MemberId, MemberStatus, Notice, Playback, Prep,
    QueueEntry, RepeatMode, ServerTime, SessionState, Source, TrackRef,
};

/// How far ahead of `now` a freshly started track is scheduled, so every
/// client has time to receive the state before the start moment.
pub const START_LEAD_MS: i64 = 250;
/// The most tracks taken from one `Add` (and from one collection).
pub const MAX_ADD: usize = 100;
pub const MAX_QUEUE: usize = 1000;
/// `Previous` restarts the current track when it is past this position.
pub const RESTART_THRESHOLD_MS: u64 = 3000;
/// The most members one session holds.
pub const MAX_MEMBERS: usize = 20;
/// The most entries waiting for their download at once, so one session
/// cannot flood the downloader.
pub const MAX_PREPARING: usize = 100;

/// A track length as a signed time span, saturating instead of wrapping.
fn dur(ms: u64) -> i64 {
    ms.min(i64::MAX as u64) as i64
}

/// What a command asks the caller to do besides updating the state.
#[derive(Debug, Default, PartialEq)]
pub struct Outcome {
    /// Added tracks that need downloading (YouTube and SoundCloud only).
    pub added: Vec<TrackRef>,
    pub notices: Vec<Notice>,
}

pub struct Session {
    repeat: RepeatMode,
    rng: Box<dyn Rng + Send>,
    name: String,
    version: u64,
    dirty: bool,
    queue: Vec<QueueEntry>,
    playback: Playback,
    members: Vec<Member>,
    next_entry: EntryId,
    next_member: MemberId,
    last_played: Option<EntryId>,
    /// Tests of the state machine itself use tracks no client could send.
    #[cfg(test)]
    skip_validation: bool,
}

impl Session {
    pub fn new(name: String) -> Session {
        // `ThreadRng` is not `Send`, so seed a `Send` generator from it.
        Session::with_rng(name, Box::new(StdRng::from_rng(&mut rand::rng())))
    }

    /// A session with its own source of randomness (for `Shuffle`), so tests
    /// can be deterministic.
    pub fn with_rng(name: String, rng: Box<dyn Rng + Send>) -> Session {
        Session {
            repeat: RepeatMode::Off,
            rng,
            name,
            version: 0,
            dirty: false,
            queue: Vec::new(),
            playback: Playback::Idle,
            members: Vec::new(),
            next_entry: 1,
            next_member: 1,
            last_played: None,
            #[cfg(test)]
            skip_validation: false,
        }
    }

    /// Test helper: `Add` accepts any track, even ones validation refuses.
    #[cfg(test)]
    pub(crate) fn unvalidated(mut self) -> Session {
        self.skip_validation = true;
        self
    }

    fn validate_tracks(
        &self,
        tracks: &mut [plulistentogether_protocol::Track],
    ) -> Result<(), ErrorInfo> {
        #[cfg(test)]
        if self.skip_validation {
            return Ok(());
        }
        tracks.iter_mut().try_for_each(validate::check_track)
    }

    pub fn version(&self) -> u64 {
        self.version
    }

    pub fn snapshot(&self) -> SessionState {
        SessionState {
            name: self.name.clone(),
            version: self.version,
            queue: self.queue.clone(),
            playback: self.playback.clone(),
            repeat: self.repeat,
            members: self.members.clone(),
        }
    }

    pub fn queue(&self) -> &[QueueEntry] {
        &self.queue
    }

    pub fn has_member(&self, id: MemberId) -> bool {
        self.members.iter().any(|m| m.id == id)
    }

    pub fn is_empty(&self) -> bool {
        self.members.is_empty()
    }

    pub fn member_count(&self) -> usize {
        self.members.len()
    }

    /// Bumps the version once if anything changed since the last commit.
    fn commit(&mut self) {
        if self.dirty {
            self.version += 1;
            self.dirty = false;
        }
    }

    fn index_of(&self, id: EntryId) -> Option<usize> {
        self.queue.iter().position(|e| e.id == id)
    }

    fn current(&self) -> Option<EntryId> {
        match self.playback {
            Playback::Idle => None,
            Playback::Playing { entry, .. }
            | Playback::Paused { entry, .. }
            | Playback::Waiting { entry, .. } => Some(entry),
        }
    }

    pub fn join(&mut self, nick: String) -> Result<MemberId, ErrorInfo> {
        if self.members.len() >= MAX_MEMBERS {
            return Err(ErrorInfo::new(
                ErrorCode::SessionFull,
                format!("the session is full ({MAX_MEMBERS} members)"),
            ));
        }
        let id = self.next_member;
        self.next_member += 1;
        self.members.push(Member {
            id,
            nick,
            status: MemberStatus::Buffering,
        });
        self.dirty = true;
        self.commit();
        Ok(id)
    }

    pub fn leave(&mut self, id: MemberId) {
        let before = self.members.len();
        self.members.retain(|m| m.id != id);
        if self.members.len() != before {
            self.dirty = true;
        }
        self.commit();
    }

    pub fn set_status(&mut self, id: MemberId, mut status: MemberStatus) -> Vec<Notice> {
        let mut notices = Vec::new();
        if let MemberStatus::CannotPlay { reason, .. } = &mut status {
            *reason = reason.chars().take(validate::MAX_REASON_CHARS).collect();
        }
        let Some(member) = self.members.iter_mut().find(|m| m.id == id) else {
            return notices;
        };
        if member.status == status {
            return notices;
        }
        if let MemberStatus::CannotPlay { entry, reason } = &status {
            let nick = member.nick.clone();
            if let Some(e) = self.queue.iter().find(|e| e.id == *entry) {
                notices.push(Notice::CannotPlay {
                    nick,
                    title: e.track.title.clone(),
                    reason: reason.clone(),
                });
            }
        }
        let member = self
            .members
            .iter_mut()
            .find(|m| m.id == id)
            .expect("checked above");
        member.status = status;
        self.dirty = true;
        self.commit();
        notices
    }

    pub fn apply(
        &mut self,
        by: MemberId,
        cmd: Command,
        now: ServerTime,
    ) -> Result<Outcome, ErrorInfo> {
        let result = self.apply_inner(by, cmd, now);
        self.commit();
        result
    }

    fn apply_inner(
        &mut self,
        by: MemberId,
        cmd: Command,
        now: ServerTime,
    ) -> Result<Outcome, ErrorInfo> {
        let lead = now.saturating_add(START_LEAD_MS);
        let mut out = Outcome::default();
        match cmd {
            Command::Add { mut tracks, next } => {
                let total = tracks.len();
                if total > MAX_ADD {
                    tracks.truncate(MAX_ADD);
                    out.notices.push(Notice::Truncated {
                        added: MAX_ADD,
                        total,
                    });
                }
                self.validate_tracks(&mut tracks)?;
                if tracks.is_empty() {
                    return Ok(out);
                }
                let preparing = self
                    .queue
                    .iter()
                    .filter(|e| matches!(e.prep, Prep::Preparing { .. }))
                    .count()
                    + tracks
                        .iter()
                        .filter(|t| t.source != Source::Spotify)
                        .count();
                if preparing > MAX_PREPARING {
                    return Err(ErrorInfo::new(
                        ErrorCode::QueueFull,
                        "too many tracks are still downloading",
                    ));
                }
                let overflow = (self.queue.len() + tracks.len()).saturating_sub(MAX_QUEUE);
                if overflow > self.played_count() {
                    return Err(ErrorInfo::new(ErrorCode::QueueFull, "the queue is full"));
                }
                // Make room by forgetting the oldest already played entries, so
                // a long session never fills up with its own history.
                if overflow > 0 {
                    self.queue.drain(..overflow);
                    self.dirty = true;
                }
                let nick = self
                    .members
                    .iter()
                    .find(|m| m.id == by)
                    .map(|m| m.nick.clone())
                    .unwrap_or_default();
                let mut at = self.queue.len();
                if next && let Some(i) = self.current().and_then(|c| self.index_of(c)) {
                    at = i + 1;
                }
                let entries: Vec<QueueEntry> = tracks
                    .into_iter()
                    .map(|track| {
                        let prep = match track.source {
                            Source::Spotify => Prep::Ready,
                            _ => Prep::Preparing { progress: None },
                        };
                        if track.source != Source::Spotify {
                            out.added.push(track.track_ref());
                        }
                        let id = self.next_entry;
                        self.next_entry += 1;
                        QueueEntry {
                            id,
                            track,
                            added_by: nick.clone(),
                            prep,
                        }
                    })
                    .collect();
                let first_new = entries[0].id;
                self.queue.splice(at..at, entries);
                self.dirty = true;
                if self.playback == Playback::Idle {
                    let idx = self.index_of(first_new).expect("just inserted");
                    self.start(idx, 0, lead);
                }
            }
            Command::Remove { entry } => {
                let idx = self.index_of(entry).ok_or_else(unknown_entry)?;
                self.queue.remove(idx);
                self.dirty = true;
                if self.current() == Some(entry) {
                    // Acts like Skip: the next entry now sits at `idx`.
                    self.start(idx, 0, lead);
                }
            }
            Command::Move { entry, to } => {
                let idx = self.index_of(entry).ok_or_else(unknown_entry)?;
                if to >= self.queue.len() {
                    return Err(ErrorInfo::new(
                        ErrorCode::InvalidIndex,
                        "index out of range",
                    ));
                }
                if idx != to {
                    let e = self.queue.remove(idx);
                    self.queue.insert(to, e);
                    self.dirty = true;
                }
            }
            Command::PlayNow { entry } => {
                let idx = self.index_of(entry).ok_or_else(unknown_entry)?;
                self.start(idx, 0, lead);
            }
            Command::Play => match self.playback.clone() {
                Playback::Paused { entry, position_ms } => {
                    if let Some(idx) = self.index_of(entry) {
                        self.start(idx, position_ms, lead);
                    }
                }
                Playback::Idle => {
                    let idx = self
                        .last_played
                        .and_then(|id| self.index_of(id))
                        .map_or(0, |i| i + 1);
                    if idx >= self.queue.len() {
                        return Err(ErrorInfo::new(ErrorCode::NothingToPlay, "nothing to play"));
                    }
                    self.start(idx, 0, lead);
                }
                Playback::Playing { .. } | Playback::Waiting { .. } => {}
            },
            Command::Pause => match self.playback.clone() {
                Playback::Playing { entry, anchor } => {
                    let position_ms = self.position_at(entry, anchor, now);
                    self.set_playback(Playback::Paused { entry, position_ms });
                }
                Playback::Waiting { entry, position_ms } => {
                    self.set_playback(Playback::Paused { entry, position_ms });
                }
                Playback::Paused { .. } | Playback::Idle => {}
            },
            Command::Seek { position_ms } => match self.playback.clone() {
                Playback::Playing { entry, .. } => {
                    if let Some(idx) = self.index_of(entry) {
                        let pos = position_ms.min(self.queue[idx].track.duration_ms);
                        self.start(idx, pos, lead);
                    }
                }
                Playback::Paused { entry, .. } => {
                    if let Some(idx) = self.index_of(entry) {
                        let position_ms = position_ms.min(self.queue[idx].track.duration_ms);
                        self.set_playback(Playback::Paused { entry, position_ms });
                    }
                }
                Playback::Waiting { entry, .. } => {
                    if let Some(idx) = self.index_of(entry) {
                        let position_ms = position_ms.min(self.queue[idx].track.duration_ms);
                        self.set_playback(Playback::Waiting { entry, position_ms });
                    }
                }
                Playback::Idle => {}
            },
            Command::Skip { from } => {
                if self.current() == Some(from)
                    && let Some(idx) = self.index_of(from)
                {
                    self.start(idx + 1, 0, lead);
                    // Skipping the last entry wraps around in `Queue` mode.
                    if self.repeat == RepeatMode::Queue && self.playback == Playback::Idle {
                        self.start(0, 0, lead);
                    }
                }
            }
            Command::SetRepeat { mode } => {
                if self.repeat != mode {
                    self.repeat = mode;
                    self.dirty = true;
                }
            }
            Command::Shuffle => {
                // Only the entries not played yet: those after the current
                // one, or after the last played one when idle.
                let from = match self.current() {
                    Some(c) => self.index_of(c).map_or(0, |i| i + 1),
                    None => self.played_count(),
                };
                if self.queue.len().saturating_sub(from) >= 2 {
                    let before: Vec<EntryId> = self.queue[from..].iter().map(|e| e.id).collect();
                    self.queue[from..].shuffle(&mut *self.rng);
                    if self.queue[from..].iter().map(|e| e.id).ne(before) {
                        self.dirty = true;
                    }
                }
            }
            Command::Previous { from } => {
                if self.current() == Some(from)
                    && let Some(idx) = self.index_of(from)
                {
                    let position = match self.playback {
                        Playback::Playing { entry, anchor } => self.position_at(entry, anchor, now),
                        Playback::Paused { position_ms, .. }
                        | Playback::Waiting { position_ms, .. } => position_ms,
                        Playback::Idle => 0,
                    };
                    if position > RESTART_THRESHOLD_MS || idx == 0 {
                        self.start(idx, 0, lead);
                    } else {
                        self.start(idx - 1, 0, lead);
                    }
                }
            }
        }
        Ok(out)
    }

    /// How many entries at the front of the queue were already played: those
    /// before the current one, or, when idle, up to the last one played.
    fn played_count(&self) -> usize {
        match self.current() {
            Some(c) => self.index_of(c).unwrap_or(0),
            None => self
                .last_played
                .and_then(|id| self.index_of(id))
                .map_or(0, |i| i + 1),
        }
    }

    fn set_playback(&mut self, p: Playback) {
        if self.playback != p {
            self.playback = p;
            self.dirty = true;
        }
    }

    /// Position of the playing entry at `now`, clamped to `[0, duration]`.
    fn position_at(&self, entry: EntryId, anchor: ServerTime, now: ServerTime) -> u64 {
        let duration = self
            .index_of(entry)
            .map_or(0, |i| self.queue[i].track.duration_ms);
        now.saturating_sub(anchor).clamp(0, dur(duration)) as u64
    }

    /// Starts the entry at `idx` from `position` ms. Entries that failed to
    /// download are skipped; with nothing left the session goes idle. Waits
    /// when the file is still being prepared.
    fn start(&mut self, idx: usize, position: u64, anchor_base: ServerTime) {
        let mut position = position;
        for e in self.queue.iter().skip(idx) {
            match e.prep {
                Prep::Failed { .. } => {
                    position = 0;
                    continue;
                }
                Prep::Ready => {
                    let p = Playback::Playing {
                        entry: e.id,
                        anchor: anchor_base.saturating_sub(dur(position)),
                    };
                    self.last_played = Some(e.id);
                    return self.set_playback(p);
                }
                Prep::Preparing { .. } => {
                    let p = Playback::Waiting {
                        entry: e.id,
                        position_ms: position,
                    };
                    self.last_played = Some(e.id);
                    return self.set_playback(p);
                }
            }
        }
        self.set_playback(Playback::Idle);
    }

    /// Moves on past every track that has already ended by `now`. Failed
    /// entries are skipped silently: their `DownloadFailed` notice was
    /// already issued by [`Session::set_prep`], so none is repeated here.
    pub fn tick(&mut self, now: ServerTime) -> Vec<Notice> {
        // Bounded, so no length or clock value can keep the actor spinning.
        // When the budget runs out the deadline is still in the past and the
        // actor wakes up again straight away.
        for _ in 0..self.queue.len() + 2 {
            let Playback::Playing { entry, anchor } = self.playback else {
                break;
            };
            let Some(idx) = self.index_of(entry) else {
                self.set_playback(Playback::Idle);
                break;
            };
            let duration = self.queue[idx].track.duration_ms;
            let end = anchor.saturating_add(dur(duration));
            if now < end {
                break;
            }
            // A zero-length track would loop forever, so repeating needs
            // some length to make progress.
            if self.repeat == RepeatMode::One && duration > 0 {
                self.start(idx, 0, end);
                continue;
            }
            self.start(idx + 1, 0, end);
            if self.repeat == RepeatMode::Queue
                && self.playback == Playback::Idle
                && self
                    .queue
                    .iter()
                    .any(|e| e.track.duration_ms > 0 && !matches!(e.prep, Prep::Failed { .. }))
            {
                // Nothing follows: the first playable entry starts over.
                // With every entry failed this leaves the session idle.
                self.start(0, 0, end);
            }
        }
        self.commit();
        Vec::new()
    }

    pub fn next_deadline(&self) -> Option<ServerTime> {
        match self.playback {
            Playback::Playing { entry, anchor } => {
                let idx = self.index_of(entry)?;
                Some(anchor.saturating_add(dur(self.queue[idx].track.duration_ms)))
            }
            _ => None,
        }
    }

    pub fn set_prep(&mut self, track: &TrackRef, prep: Prep, now: ServerTime) -> Vec<Notice> {
        let mut notices = Vec::new();
        let lead = now.saturating_add(START_LEAD_MS);
        let matching: Vec<usize> = (0..self.queue.len())
            .filter(|&i| &self.queue[i].track.track_ref() == track)
            .collect();
        match prep {
            Prep::Preparing { progress } => {
                for i in matching {
                    let Prep::Preparing { progress: old } = self.queue[i].prep else {
                        continue;
                    };
                    let changed = match (old, progress) {
                        (Some(a), Some(b)) => (b - a).abs() >= 0.05,
                        (None, None) => false,
                        _ => true,
                    };
                    if changed {
                        self.queue[i].prep = Prep::Preparing { progress };
                        self.dirty = true;
                    }
                }
            }
            Prep::Ready => {
                for i in matching {
                    if self.queue[i].prep == Prep::Ready {
                        continue;
                    }
                    self.queue[i].prep = Prep::Ready;
                    self.dirty = true;
                    if let Playback::Waiting { entry, position_ms } = self.playback
                        && entry == self.queue[i].id
                    {
                        self.start(i, position_ms, lead);
                    }
                }
            }
            Prep::Failed { reason } => {
                for i in matching {
                    if matches!(self.queue[i].prep, Prep::Failed { .. }) {
                        continue;
                    }
                    self.queue[i].prep = Prep::Failed {
                        reason: reason.clone(),
                    };
                    self.dirty = true;
                    if notices.is_empty() {
                        // Once per track, however many entries it has.
                        notices.push(Notice::DownloadFailed {
                            title: self.queue[i].track.title.clone(),
                            reason: reason.clone(),
                        });
                    }
                    if let Playback::Waiting { entry, .. } = self.playback
                        && entry == self.queue[i].id
                    {
                        self.start(i + 1, 0, lead);
                    }
                }
            }
        }
        self.commit();
        notices
    }
}

fn unknown_entry() -> ErrorInfo {
    ErrorInfo::new(ErrorCode::UnknownEntry, "no such queue entry")
}

#[cfg(test)]
pub(crate) mod test_util {
    use plulistentogether_protocol::{Source, Track};

    pub fn track(source: Source, id: &str, dur: u64) -> Track {
        Track {
            source,
            id: id.into(),
            title: format!("{id}…"),
            artists: vec!["artist".into()],
            duration_ms: dur,
            artwork_url: None,
        }
    }
    pub fn yt(id: &str, dur: u64) -> Track {
        track(Source::Youtube, id, dur)
    }
    pub fn sp(id: &str, dur: u64) -> Track {
        track(Source::Spotify, id, dur)
    }
}

#[cfg(test)]
mod tests {
    use super::test_util::*;
    use super::*;

    fn lenient(name: String) -> Session {
        Session::new(name).unvalidated()
    }

    fn lenient_rng(name: String, rng: Box<dyn Rng + Send>) -> Session {
        Session::with_rng(name, rng).unvalidated()
    }

    fn add(s: &mut Session, who: MemberId, tracks: Vec<plulistentogether_protocol::Track>) {
        s.apply(
            who,
            Command::Add {
                tracks,
                next: false,
            },
            0,
        )
        .unwrap();
    }

    #[test]
    fn add_appends_with_nick_and_prep() {
        let mut s = lenient("s".into());
        let m = s.join("ala".into()).unwrap();
        let out = s
            .apply(
                m,
                Command::Add {
                    tracks: vec![sp("a", 1000), yt("b", 1000)],
                    next: false,
                },
                0,
            )
            .unwrap();
        let q = s.snapshot().queue;
        assert_eq!(q.len(), 2);
        assert!(q.iter().all(|e| e.added_by == "ala"));
        assert_eq!(q[0].prep, Prep::Ready);
        assert_eq!(q[1].prep, Prep::Preparing { progress: None });
        assert_eq!(
            out.added,
            vec![TrackRef {
                source: Source::Youtube,
                id: "b".into()
            }]
        );
    }

    #[test]
    fn add_over_max_add_truncates_with_notice() {
        let mut s = lenient("s".into());
        let m = s.join("ala".into()).unwrap();
        let tracks = (0..150).map(|i| sp(&i.to_string(), 1000)).collect();
        let out = s
            .apply(
                m,
                Command::Add {
                    tracks,
                    next: false,
                },
                0,
            )
            .unwrap();
        assert_eq!(s.snapshot().queue.len(), 100);
        assert_eq!(
            out.notices,
            vec![Notice::Truncated {
                added: 100,
                total: 150
            }]
        );
    }

    #[test]
    fn full_queue_drops_oldest_played_entries() {
        let mut s = lenient("s".into());
        let m = s.join("ala".into()).unwrap();
        for chunk in 0..10 {
            let tracks = (0..100)
                .map(|i| sp(&format!("{chunk}-{i}"), 1000))
                .collect();
            add(&mut s, m, tracks);
        }
        let q = s.snapshot().queue;
        let (first, current) = (q[0].id, q[500].id);
        s.apply(m, Command::PlayNow { entry: current }, 0).unwrap();
        s.apply(
            m,
            Command::Add {
                tracks: vec![sp("x", 1)],
                next: false,
            },
            0,
        )
        .unwrap();
        let snap = s.snapshot();
        assert_eq!(snap.queue.len(), 1000);
        assert!(snap.queue.iter().all(|e| e.id != first));
        assert_eq!(snap.queue.last().unwrap().track.id, "x");
        assert!(matches!(snap.playback, Playback::Playing { entry, .. } if entry == current));
    }

    #[test]
    fn add_beyond_max_queue_is_queue_full() {
        let mut s = lenient("s".into());
        let m = s.join("ala".into()).unwrap();
        for chunk in 0..10 {
            let tracks = (0..100)
                .map(|i| sp(&format!("{chunk}-{i}"), 1000))
                .collect();
            add(&mut s, m, tracks);
        }
        assert_eq!(s.snapshot().queue.len(), 1000);
        let v = s.version();
        let err = s
            .apply(
                m,
                Command::Add {
                    tracks: vec![sp("x", 1)],
                    next: false,
                },
                0,
            )
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::QueueFull);
        assert_eq!(s.snapshot().queue.len(), 1000);
        assert_eq!(s.version(), v);
    }

    #[test]
    fn remove_unknown_entry_is_error() {
        let mut s = lenient("s".into());
        let m = s.join("ala".into()).unwrap();
        let err = s.apply(m, Command::Remove { entry: 99 }, 0).unwrap_err();
        assert_eq!(err.code, ErrorCode::UnknownEntry);
    }

    #[test]
    fn move_reorders_and_rejects_bad_index() {
        let mut s = lenient("s".into());
        let m = s.join("ala".into()).unwrap();
        add(&mut s, m, vec![yt("A", 1), yt("B", 1), yt("C", 1)]);
        let ids: Vec<_> = s.snapshot().queue.iter().map(|e| e.id).collect();
        s.apply(
            m,
            Command::Move {
                entry: ids[0],
                to: 2,
            },
            0,
        )
        .unwrap();
        let titles: Vec<_> = s
            .snapshot()
            .queue
            .iter()
            .map(|e| e.track.id.clone())
            .collect();
        assert_eq!(titles, ["B", "C", "A"]);
        let e = s
            .apply(
                m,
                Command::Move {
                    entry: ids[0],
                    to: 3,
                },
                0,
            )
            .unwrap_err();
        assert_eq!(e.code, ErrorCode::InvalidIndex);
        let e = s
            .apply(m, Command::Move { entry: 99, to: 0 }, 0)
            .unwrap_err();
        assert_eq!(e.code, ErrorCode::UnknownEntry);
    }

    #[test]
    fn version_bumps_only_on_change() {
        let mut s = lenient("s".into());
        let m = s.join("ala".into()).unwrap();
        assert_eq!(s.version(), 1);
        add(&mut s, m, vec![yt("a", 1)]);
        assert_eq!(s.version(), 2);
        assert!(s.apply(m, Command::Remove { entry: 99 }, 0).is_err());
        assert_eq!(s.version(), 2);
    }

    #[test]
    fn leave_removes_member() {
        let mut s = lenient("s".into());
        let a = s.join("ala".into()).unwrap();
        let b = s.join("ola".into()).unwrap();
        s.leave(a);
        assert_eq!(s.snapshot().members.len(), 1);
        assert!(!s.is_empty());
        s.leave(b);
        assert!(s.is_empty());
    }

    #[test]
    fn set_status_cannot_play_notifies() {
        let mut s = lenient("s".into());
        let m = s.join("ala".into()).unwrap();
        add(&mut s, m, vec![yt("a", 1)]);
        let e = s.snapshot().queue[0].id;
        let n = s.set_status(
            m,
            MemberStatus::CannotPlay {
                entry: e,
                reason: "region".into(),
            },
        );
        assert_eq!(
            n,
            vec![Notice::CannotPlay {
                nick: "ala".into(),
                title: "a…".into(),
                reason: "region".into()
            }]
        );
    }

    // ---- playback (task 3) ----

    fn ids(s: &Session) -> Vec<EntryId> {
        s.snapshot().queue.iter().map(|e| e.id).collect()
    }

    fn cmd(s: &mut Session, m: MemberId, c: Command, now: ServerTime) {
        s.apply(m, c, now).unwrap();
    }

    #[test]
    fn add_when_idle_starts_with_lead() {
        let mut s = lenient("s".into());
        let m = s.join("ala".into()).unwrap();
        cmd(
            &mut s,
            m,
            Command::Add {
                tracks: vec![sp("a", 180000)],
                next: false,
            },
            1000,
        );
        let a = ids(&s)[0];
        assert_eq!(
            s.snapshot().playback,
            Playback::Playing {
                entry: a,
                anchor: 1250
            }
        );
    }

    #[test]
    fn pause_then_play_resumes_position() {
        let mut s = lenient("s".into());
        let m = s.join("ala".into()).unwrap();
        cmd(
            &mut s,
            m,
            Command::Add {
                tracks: vec![sp("a", 180000)],
                next: false,
            },
            1000,
        );
        let a = ids(&s)[0];
        cmd(&mut s, m, Command::Pause, 11250);
        assert_eq!(
            s.snapshot().playback,
            Playback::Paused {
                entry: a,
                position_ms: 10000
            }
        );
        cmd(&mut s, m, Command::Play, 20000);
        assert_eq!(
            s.snapshot().playback,
            Playback::Playing {
                entry: a,
                anchor: 20250 - 10000
            }
        );
    }

    #[test]
    fn seek_clamps_to_duration() {
        let mut s = lenient("s".into());
        let m = s.join("ala".into()).unwrap();
        cmd(
            &mut s,
            m,
            Command::Add {
                tracks: vec![sp("a", 180000)],
                next: false,
            },
            0,
        );
        let a = ids(&s)[0];
        cmd(&mut s, m, Command::Pause, 1000);
        cmd(
            &mut s,
            m,
            Command::Seek {
                position_ms: 999_999,
            },
            1000,
        );
        assert_eq!(
            s.snapshot().playback,
            Playback::Paused {
                entry: a,
                position_ms: 180000
            }
        );
    }

    #[test]
    fn skip_from_stale_entry_is_ignored() {
        let mut s = lenient("s".into());
        let m = s.join("ala".into()).unwrap();
        cmd(
            &mut s,
            m,
            Command::Add {
                tracks: vec![sp("a", 9999), sp("b", 9999), sp("c", 9999)],
                next: false,
            },
            0,
        );
        let [a, b, _c] = ids(&s)[..] else { panic!() };
        cmd(&mut s, m, Command::Skip { from: a }, 100);
        assert_eq!(
            s.snapshot().playback,
            Playback::Playing {
                entry: b,
                anchor: 350
            }
        );
        let v = s.version();
        cmd(&mut s, m, Command::Skip { from: a }, 100);
        assert_eq!(
            s.snapshot().playback,
            Playback::Playing {
                entry: b,
                anchor: 350
            }
        );
        assert_eq!(s.version(), v);
    }

    #[test]
    fn previous_restarts_after_threshold() {
        let mut s = lenient("s".into());
        let m = s.join("ala".into()).unwrap();
        cmd(
            &mut s,
            m,
            Command::Add {
                tracks: vec![sp("a", 99999), sp("b", 99999)],
                next: false,
            },
            0,
        );
        let [a, b] = ids(&s)[..] else { panic!() };
        cmd(&mut s, m, Command::Skip { from: a }, 0); // b, anchor 250
        cmd(&mut s, m, Command::Previous { from: b }, 5250); // position 5000
        assert_eq!(
            s.snapshot().playback,
            Playback::Playing {
                entry: b,
                anchor: 5500
            }
        );
        cmd(&mut s, m, Command::Previous { from: b }, 6500); // position 1000
        assert_eq!(
            s.snapshot().playback,
            Playback::Playing {
                entry: a,
                anchor: 6750
            }
        );
    }

    #[test]
    fn tick_advances_gaplessly() {
        let mut s = lenient("s".into());
        let m = s.join("ala".into()).unwrap();
        cmd(
            &mut s,
            m,
            Command::Add {
                tracks: vec![sp("a", 1000), sp("b", 1000)],
                next: false,
            },
            -250,
        );
        let [a, b] = ids(&s)[..] else { panic!() };
        assert_eq!(
            s.snapshot().playback,
            Playback::Playing {
                entry: a,
                anchor: 0
            }
        );
        assert_eq!(s.next_deadline(), Some(1000));
        s.tick(1500);
        assert_eq!(
            s.snapshot().playback,
            Playback::Playing {
                entry: b,
                anchor: 1000
            }
        );
        s.tick(2000);
        assert_eq!(s.snapshot().playback, Playback::Idle);
        assert_eq!(s.next_deadline(), None);
    }

    fn seeded(name: &str) -> Session {
        use rand::SeedableRng;
        lenient_rng(name.into(), Box::new(rand::rngs::StdRng::seed_from_u64(7)))
    }

    fn add_at(
        s: &mut Session,
        m: MemberId,
        tracks: Vec<plulistentogether_protocol::Track>,
        now: i64,
    ) {
        cmd(
            s,
            m,
            Command::Add {
                tracks,
                next: false,
            },
            now,
        );
    }

    fn set_repeat(s: &mut Session, m: MemberId, mode: RepeatMode) {
        cmd(s, m, Command::SetRepeat { mode }, 0);
    }

    #[test]
    fn repeat_one_restarts_same_entry_gaplessly() {
        let mut s = lenient("s".into());
        let m = s.join("ala".into()).unwrap();
        set_repeat(&mut s, m, RepeatMode::One);
        add_at(&mut s, m, vec![sp("a", 1000), sp("b", 1000)], -250);
        let [a, _b] = ids(&s)[..] else { panic!() };
        s.tick(1500);
        assert_eq!(
            s.snapshot().playback,
            Playback::Playing {
                entry: a,
                anchor: 1000
            }
        );
    }

    #[test]
    fn repeat_one_skip_moves_on() {
        // RF1: repeat only acts on a natural end; Skip goes to the next entry
        // and Previous below the threshold to the previous one.
        let mut s = lenient("s".into());
        let m = s.join("ala".into()).unwrap();
        set_repeat(&mut s, m, RepeatMode::One);
        add_at(&mut s, m, vec![sp("a", 100000), sp("b", 100000)], -250);
        let [a, b] = ids(&s)[..] else { panic!() };
        cmd(&mut s, m, Command::Skip { from: a }, 100);
        assert!(matches!(s.snapshot().playback, Playback::Playing { entry, .. } if entry == b));
        cmd(&mut s, m, Command::Previous { from: b }, 1000); // position < 3 s
        assert!(matches!(s.snapshot().playback, Playback::Playing { entry, .. } if entry == a));
    }

    #[test]
    fn repeat_queue_wraps_to_first() {
        let mut s = lenient("s".into());
        let m = s.join("ala".into()).unwrap();
        set_repeat(&mut s, m, RepeatMode::Queue);
        add_at(&mut s, m, vec![sp("a", 1000), sp("b", 1000)], -250);
        let [a, b] = ids(&s)[..] else { panic!() };
        s.tick(1500);
        assert!(
            matches!(s.snapshot().playback, Playback::Playing { entry, anchor: 1000 } if entry == b)
        );
        s.tick(2500);
        assert_eq!(
            s.snapshot().playback,
            Playback::Playing {
                entry: a,
                anchor: 2000
            }
        );
    }

    #[test]
    fn repeat_queue_skip_on_last_wraps() {
        let mut s = lenient("s".into());
        let m = s.join("ala".into()).unwrap();
        set_repeat(&mut s, m, RepeatMode::Queue);
        add_at(&mut s, m, vec![sp("a", 100000), sp("b", 100000)], -250);
        let [a, b] = ids(&s)[..] else { panic!() };
        cmd(&mut s, m, Command::Skip { from: a }, 100);
        cmd(&mut s, m, Command::Skip { from: b }, 200);
        assert!(matches!(s.snapshot().playback, Playback::Playing { entry, .. } if entry == a));
    }

    #[test]
    fn repeat_queue_all_failed_goes_idle() {
        // RF2: no endless loop when nothing in the queue can be played.
        let mut s = lenient("s".into());
        let m = s.join("ala".into()).unwrap();
        set_repeat(&mut s, m, RepeatMode::Queue);
        add_at(&mut s, m, vec![sp("a", 1000), yt("b", 1000)], -250);
        s.set_prep(
            &yt("b", 1000).track_ref(),
            Prep::Failed { reason: "x".into() },
            0,
        );
        // Only the Spotify entry is playable; fail it by hand.
        s.queue[0].prep = Prep::Failed { reason: "x".into() };
        s.tick(5000);
        assert_eq!(s.snapshot().playback, Playback::Idle);
        // An empty queue after a removal goes idle too.
        let mut s = lenient("s".into());
        let m = s.join("ala".into()).unwrap();
        set_repeat(&mut s, m, RepeatMode::Queue);
        add_at(&mut s, m, vec![sp("a", 1000)], -250);
        let a = ids(&s)[0];
        cmd(&mut s, m, Command::Remove { entry: a }, 10);
        s.tick(5000);
        assert_eq!(s.snapshot().playback, Playback::Idle);
    }

    #[test]
    fn repeat_with_zero_length_tracks_does_not_spin() {
        let mut s = lenient("s".into());
        let m = s.join("ala".into()).unwrap();
        set_repeat(&mut s, m, RepeatMode::Queue);
        add_at(&mut s, m, vec![sp("a", 0)], -250);
        s.tick(5000);
        assert_eq!(s.snapshot().playback, Playback::Idle);
    }

    #[test]
    fn shuffle_keeps_current_and_history() {
        let mut s = seeded("s");
        let m = s.join("ala".into()).unwrap();
        let mut tracks = vec![sp("h1", 1000), sp("h2", 1000), sp("cur", 100000)];
        tracks.extend((1..=10).map(|i| sp(&format!("x{i}"), 100000)));
        add_at(&mut s, m, tracks, -250);
        let before = ids(&s);
        cmd(&mut s, m, Command::PlayNow { entry: before[2] }, 0);
        let v = s.version();
        cmd(&mut s, m, Command::Shuffle, 0);
        let after = ids(&s);
        assert_eq!(after[..3], before[..3]);
        assert_ne!(after[3..], before[3..]);
        let mut a = after[3..].to_vec();
        a.sort();
        assert_eq!(a, before[3..].to_vec());
        assert_eq!(s.version(), v + 1);
    }

    #[test]
    fn shuffle_noop_cases() {
        // RF3: fewer than two entries after the current one changes nothing.
        let mut s = seeded("s");
        let m = s.join("ala".into()).unwrap();
        cmd(&mut s, m, Command::Shuffle, 0);
        assert_eq!(s.version(), 1);
        add_at(&mut s, m, vec![sp("a", 100000), sp("b", 100000)], -250);
        let v = s.version();
        cmd(&mut s, m, Command::Shuffle, 0);
        assert_eq!(s.version(), v);
    }

    #[test]
    fn shuffle_when_idle_shuffles_unplayed() {
        let mut s = seeded("s");
        let m = s.join("ala".into()).unwrap();
        let mut tracks = vec![sp("p", 1000)];
        tracks.extend((1..=10).map(|i| sp(&format!("x{i}"), 100000)));
        add_at(&mut s, m, tracks, -250);
        let before = ids(&s);
        // Idle with `p` as the last played entry.
        s.last_played = Some(before[0]);
        s.playback = Playback::Idle;
        cmd(&mut s, m, Command::Shuffle, 0);
        let after = ids(&s);
        assert_eq!(after[0], before[0]);
        assert_ne!(after[1..], before[1..]);
        let mut a = after[1..].to_vec();
        a.sort();
        assert_eq!(a, before[1..].to_vec());
    }

    #[test]
    fn set_repeat_bumps_once() {
        let mut s = lenient("s".into());
        let m = s.join("ala".into()).unwrap();
        let v = s.version();
        set_repeat(&mut s, m, RepeatMode::Queue);
        assert_eq!(s.version(), v + 1);
        assert_eq!(s.snapshot().repeat, RepeatMode::Queue);
        set_repeat(&mut s, m, RepeatMode::Queue);
        assert_eq!(s.version(), v + 1);
    }

    #[test]
    fn skip_onto_preparing_waits_then_starts_when_ready() {
        let mut s = lenient("s".into());
        let m = s.join("ala".into()).unwrap();
        cmd(
            &mut s,
            m,
            Command::Add {
                tracks: vec![sp("a", 99999), yt("b", 99999)],
                next: false,
            },
            0,
        );
        let [a, b] = ids(&s)[..] else { panic!() };
        cmd(&mut s, m, Command::Skip { from: a }, 0);
        assert_eq!(
            s.snapshot().playback,
            Playback::Waiting {
                entry: b,
                position_ms: 0
            }
        );
        s.set_prep(&yt("b", 1).track_ref(), Prep::Ready, 4000);
        assert_eq!(
            s.snapshot().playback,
            Playback::Playing {
                entry: b,
                anchor: 4250
            }
        );
    }

    #[test]
    fn failed_while_waiting_moves_on_with_notice() {
        let mut s = lenient("s".into());
        let m = s.join("ala".into()).unwrap();
        cmd(
            &mut s,
            m,
            Command::Add {
                tracks: vec![sp("a", 99999), yt("b", 99999), sp("c", 99999)],
                next: false,
            },
            0,
        );
        let [a, _b, c] = ids(&s)[..] else { panic!() };
        cmd(&mut s, m, Command::Skip { from: a }, 0);
        let n = s.set_prep(
            &yt("b", 1).track_ref(),
            Prep::Failed { reason: "x".into() },
            500,
        );
        assert_eq!(
            s.snapshot().playback,
            Playback::Playing {
                entry: c,
                anchor: 750
            }
        );
        assert_eq!(
            n,
            vec![Notice::DownloadFailed {
                title: "b…".into(),
                reason: "x".into()
            }]
        );
    }

    #[test]
    fn tick_skips_failed_entries() {
        let mut s = lenient("s".into());
        let m = s.join("ala".into()).unwrap();
        cmd(
            &mut s,
            m,
            Command::Add {
                tracks: vec![sp("a", 1000), yt("b", 1000), sp("c", 1000)],
                next: false,
            },
            -250,
        );
        s.set_prep(
            &yt("b", 1).track_ref(),
            Prep::Failed { reason: "x".into() },
            0,
        );
        let c = ids(&s)[2];
        s.tick(1000);
        assert_eq!(
            s.snapshot().playback,
            Playback::Playing {
                entry: c,
                anchor: 1000
            }
        );
    }

    #[test]
    fn play_on_empty_is_nothing_to_play() {
        let mut s = lenient("s".into());
        let m = s.join("ala".into()).unwrap();
        let e = s.apply(m, Command::Play, 0).unwrap_err();
        assert_eq!(e.code, ErrorCode::NothingToPlay);
    }

    #[test]
    fn remove_current_acts_like_skip() {
        let mut s = lenient("s".into());
        let m = s.join("ala".into()).unwrap();
        cmd(
            &mut s,
            m,
            Command::Add {
                tracks: vec![sp("a", 99999), sp("b", 99999)],
                next: false,
            },
            0,
        );
        let [a, b] = ids(&s)[..] else { panic!() };
        cmd(&mut s, m, Command::Remove { entry: a }, 100);
        assert_eq!(ids(&s), vec![b]);
        assert_eq!(
            s.snapshot().playback,
            Playback::Playing {
                entry: b,
                anchor: 350
            }
        );
        cmd(&mut s, m, Command::Remove { entry: b }, 200);
        assert_eq!(s.snapshot().playback, Playback::Idle);
    }

    #[test]
    fn cannot_play_does_not_skip() {
        let mut s = lenient("s".into());
        let m = s.join("ala".into()).unwrap();
        cmd(
            &mut s,
            m,
            Command::Add {
                tracks: vec![sp("a", 99999), sp("b", 99999)],
                next: false,
            },
            0,
        );
        let a = ids(&s)[0];
        let before = s.snapshot().playback;
        s.set_status(
            m,
            MemberStatus::CannotPlay {
                entry: a,
                reason: "r".into(),
            },
        );
        assert_eq!(s.snapshot().playback, before);
    }

    #[test]
    fn add_next_inserts_after_current() {
        let mut s = lenient("s".into());
        let m = s.join("ala".into()).unwrap();
        cmd(
            &mut s,
            m,
            Command::Add {
                tracks: vec![sp("A", 9999), sp("B", 9999)],
                next: false,
            },
            0,
        );
        cmd(
            &mut s,
            m,
            Command::Add {
                tracks: vec![sp("C", 9999)],
                next: true,
            },
            0,
        );
        let order: Vec<_> = s
            .snapshot()
            .queue
            .iter()
            .map(|e| e.track.id.clone())
            .collect();
        assert_eq!(order, ["A", "C", "B"]);
    }

    #[test]
    fn unknown_play_now_and_seek_are_safe() {
        let mut s = lenient("s".into());
        let m = s.join("ala".into()).unwrap();
        let e = s.apply(m, Command::PlayNow { entry: 42 }, 0).unwrap_err();
        assert_eq!(e.code, ErrorCode::UnknownEntry);
        cmd(&mut s, m, Command::Seek { position_ms: 5 }, 0);
        cmd(&mut s, m, Command::Skip { from: 42 }, 0);
        cmd(&mut s, m, Command::Previous { from: 42 }, 0);
    }

    const SP_ID: &str = "4uLU6hMCjMI75M1A2tKUQC";

    #[test]
    fn add_rejects_invalid_track_and_keeps_queue() {
        let mut s = Session::new("s".into());
        let m = s.join("ala".into()).unwrap();
        let v = s.version();
        let err = s
            .apply(
                m,
                Command::Add {
                    tracks: vec![sp(SP_ID, 5000), sp(SP_ID, 0)],
                    next: false,
                },
                0,
            )
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::BadMessage);
        assert_eq!(s.version(), v);
        assert!(s.queue().is_empty());
        // A good one alone still works.
        s.apply(
            m,
            Command::Add {
                tracks: vec![sp(SP_ID, 5000)],
                next: false,
            },
            0,
        )
        .unwrap();
        assert_eq!(s.queue().len(), 1);
    }

    #[test]
    fn huge_duration_never_hangs() {
        let mut s = lenient("s".into());
        let m = s.join("ala".into()).unwrap();
        add(&mut s, m, vec![sp(SP_ID, u64::MAX)]);
        s.apply(
            m,
            Command::SetRepeat {
                mode: RepeatMode::One,
            },
            0,
        )
        .unwrap();
        for now in [0, 1_000_000_000, i64::MAX / 2] {
            s.tick(now);
            let _ = s.next_deadline();
        }
        let entry = s.queue()[0].id;
        for now in [0, 5_000, i64::MAX / 2] {
            s.apply(m, Command::Pause, now).unwrap();
            let _ = s.apply(m, Command::Play, now);
            s.apply(m, Command::Previous { from: entry }, now).unwrap();
            s.apply(
                m,
                Command::Seek {
                    position_ms: u64::MAX,
                },
                now,
            )
            .unwrap();
            s.apply(m, Command::Skip { from: entry }, now).unwrap();
            s.tick(now);
        }
    }

    #[test]
    fn stale_tick_terminates() {
        let mut s = lenient("s".into());
        let m = s.join("ala".into()).unwrap();
        add(&mut s, m, vec![sp(SP_ID, 1000)]);
        s.apply(
            m,
            Command::SetRepeat {
                mode: RepeatMode::One,
            },
            0,
        )
        .unwrap();
        let Playback::Playing { anchor, .. } = s.snapshot().playback else {
            panic!("not playing");
        };
        let now = anchor + 3_600_000;
        s.tick(now);
        let mut calls = 0;
        while s.next_deadline().is_some_and(|d| d <= now) {
            s.tick(now);
            calls += 1;
            assert!(calls <= 10_000, "tick does not converge");
        }
    }

    #[test]
    fn member_limit() {
        let mut s = Session::new("s".into());
        let ids: Vec<MemberId> = (0..MAX_MEMBERS)
            .map(|i| s.join(format!("m{i}")).unwrap())
            .collect();
        let v = s.version();
        let err = s.join("late".into()).unwrap_err();
        assert_eq!(err.code, ErrorCode::SessionFull);
        assert_eq!(s.version(), v);
        s.leave(ids[3]);
        s.join("late".into()).unwrap();
    }

    #[test]
    fn cannot_play_reason_is_capped() {
        let mut s = lenient("s".into());
        let m = s.join("ala".into()).unwrap();
        add(&mut s, m, vec![sp(SP_ID, 5000)]);
        let entry = s.queue()[0].id;
        let notices = s.set_status(
            m,
            MemberStatus::CannotPlay {
                entry,
                reason: "x".repeat(5000),
            },
        );
        let Some(Notice::CannotPlay { reason, .. }) = notices.first() else {
            panic!("{notices:?}");
        };
        assert_eq!(reason.chars().count(), 200);
        let MemberStatus::CannotPlay { reason, .. } = &s.snapshot().members[0].status else {
            panic!("status");
        };
        assert_eq!(reason.chars().count(), 200);
    }

    #[test]
    fn preparing_limit() {
        let mut s = lenient("s".into());
        let m = s.join("ala".into()).unwrap();
        let yt_batch =
            |from: usize, n: usize| (from..from + n).map(|i| yt(&i.to_string(), 5000)).collect();
        add(&mut s, m, yt_batch(0, 100));
        let v = s.version();
        let err = s
            .apply(
                m,
                Command::Add {
                    tracks: yt_batch(100, 1),
                    next: false,
                },
                0,
            )
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::QueueFull);
        assert_eq!(err.message, "too many tracks are still downloading");
        assert_eq!(s.version(), v);
        // Spotify tracks need no download.
        add(&mut s, m, vec![sp(SP_ID, 5000)]);
        assert_eq!(s.queue().len(), 101);
        // Downloads that finish make room again.
        let first = s.queue()[0].track.track_ref();
        s.set_prep(&first, Prep::Ready, 0);
        add(&mut s, m, yt_batch(100, 1));
    }
}
