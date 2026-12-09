//! The pure, deterministic state machine of one listening session.
//!
//! Time is always passed in (`now`, a [`ServerTime`]), so the machine never
//! reads a clock and tests can drive it step by step. Every change visible in
//! [`Session::snapshot`] bumps [`Session::version`] by exactly one per call.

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

/// What a command asks the caller to do besides updating the state.
#[derive(Debug, Default, PartialEq)]
pub struct Outcome {
    /// Added tracks that need downloading (YouTube and SoundCloud only).
    pub added: Vec<TrackRef>,
    pub notices: Vec<Notice>,
}

pub struct Session {
    name: String,
    version: u64,
    dirty: bool,
    queue: Vec<QueueEntry>,
    playback: Playback,
    members: Vec<Member>,
    next_entry: EntryId,
    next_member: MemberId,
    last_played: Option<EntryId>,
}

impl Session {
    pub fn new(name: String) -> Session {
        Session {
            name,
            version: 0,
            dirty: false,
            queue: Vec::new(),
            playback: Playback::Idle,
            members: Vec::new(),
            next_entry: 1,
            next_member: 1,
            last_played: None,
        }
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
            repeat: RepeatMode::Off,
            members: self.members.clone(),
        }
    }

    pub fn has_member(&self, id: MemberId) -> bool {
        self.members.iter().any(|m| m.id == id)
    }

    pub fn is_empty(&self) -> bool {
        self.members.is_empty()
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

    pub fn join(&mut self, nick: String) -> MemberId {
        let id = self.next_member;
        self.next_member += 1;
        self.members.push(Member {
            id,
            nick,
            status: MemberStatus::Buffering,
        });
        self.dirty = true;
        self.commit();
        id
    }

    pub fn leave(&mut self, id: MemberId) {
        let before = self.members.len();
        self.members.retain(|m| m.id != id);
        if self.members.len() != before {
            self.dirty = true;
        }
        self.commit();
    }

    pub fn set_status(&mut self, id: MemberId, status: MemberStatus) -> Vec<Notice> {
        let mut notices = Vec::new();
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
        let lead = now + START_LEAD_MS;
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
                if tracks.is_empty() {
                    return Ok(out);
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
                }
            }
            Command::SetRepeat { .. } | Command::Shuffle => {
                return Err(ErrorInfo::new(ErrorCode::BadMessage, "not yet"));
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
        let dur = self
            .index_of(entry)
            .map_or(0, |i| self.queue[i].track.duration_ms);
        (now - anchor).clamp(0, dur as i64) as u64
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
                        anchor: anchor_base - position as i64,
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
        while let Playback::Playing { entry, anchor } = self.playback {
            let Some(idx) = self.index_of(entry) else {
                self.set_playback(Playback::Idle);
                break;
            };
            let end = anchor + self.queue[idx].track.duration_ms as i64;
            if now < end {
                break;
            }
            self.start(idx + 1, 0, end);
        }
        self.commit();
        Vec::new()
    }

    pub fn next_deadline(&self) -> Option<ServerTime> {
        match self.playback {
            Playback::Playing { entry, anchor } => {
                let idx = self.index_of(entry)?;
                Some(anchor + self.queue[idx].track.duration_ms as i64)
            }
            _ => None,
        }
    }

    pub fn set_prep(&mut self, track: &TrackRef, prep: Prep, now: ServerTime) -> Vec<Notice> {
        let mut notices = Vec::new();
        let lead = now + START_LEAD_MS;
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
        let mut s = Session::new("s".into());
        let m = s.join("ala".into());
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
        let mut s = Session::new("s".into());
        let m = s.join("ala".into());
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
        let mut s = Session::new("s".into());
        let m = s.join("ala".into());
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
        let mut s = Session::new("s".into());
        let m = s.join("ala".into());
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
        let mut s = Session::new("s".into());
        let m = s.join("ala".into());
        let err = s.apply(m, Command::Remove { entry: 99 }, 0).unwrap_err();
        assert_eq!(err.code, ErrorCode::UnknownEntry);
    }

    #[test]
    fn move_reorders_and_rejects_bad_index() {
        let mut s = Session::new("s".into());
        let m = s.join("ala".into());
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
        let mut s = Session::new("s".into());
        let m = s.join("ala".into());
        assert_eq!(s.version(), 1);
        add(&mut s, m, vec![yt("a", 1)]);
        assert_eq!(s.version(), 2);
        assert!(s.apply(m, Command::Remove { entry: 99 }, 0).is_err());
        assert_eq!(s.version(), 2);
    }

    #[test]
    fn leave_removes_member() {
        let mut s = Session::new("s".into());
        let a = s.join("ala".into());
        let b = s.join("ola".into());
        s.leave(a);
        assert_eq!(s.snapshot().members.len(), 1);
        assert!(!s.is_empty());
        s.leave(b);
        assert!(s.is_empty());
    }

    #[test]
    fn set_status_cannot_play_notifies() {
        let mut s = Session::new("s".into());
        let m = s.join("ala".into());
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
        let mut s = Session::new("s".into());
        let m = s.join("ala".into());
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
        let mut s = Session::new("s".into());
        let m = s.join("ala".into());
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
        let mut s = Session::new("s".into());
        let m = s.join("ala".into());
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
        let mut s = Session::new("s".into());
        let m = s.join("ala".into());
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
        let mut s = Session::new("s".into());
        let m = s.join("ala".into());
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
        let mut s = Session::new("s".into());
        let m = s.join("ala".into());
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

    #[test]
    fn skip_onto_preparing_waits_then_starts_when_ready() {
        let mut s = Session::new("s".into());
        let m = s.join("ala".into());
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
        let mut s = Session::new("s".into());
        let m = s.join("ala".into());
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
        let mut s = Session::new("s".into());
        let m = s.join("ala".into());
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
        let mut s = Session::new("s".into());
        let m = s.join("ala".into());
        let e = s.apply(m, Command::Play, 0).unwrap_err();
        assert_eq!(e.code, ErrorCode::NothingToPlay);
    }

    #[test]
    fn remove_current_acts_like_skip() {
        let mut s = Session::new("s".into());
        let m = s.join("ala".into());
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
        let mut s = Session::new("s".into());
        let m = s.join("ala".into());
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
        let mut s = Session::new("s".into());
        let m = s.join("ala".into());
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
        let mut s = Session::new("s".into());
        let m = s.join("ala".into());
        let e = s.apply(m, Command::PlayNow { entry: 42 }, 0).unwrap_err();
        assert_eq!(e.code, ErrorCode::UnknownEntry);
        cmd(&mut s, m, Command::Seek { position_ms: 5 }, 0);
        cmd(&mut s, m, Command::Skip { from: 42 }, 0);
        cmd(&mut s, m, Command::Previous { from: 42 }, 0);
    }
}
