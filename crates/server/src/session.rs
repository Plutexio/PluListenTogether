//! The pure, deterministic state machine of one listening session.
//!
//! Time is always passed in (`now`, a [`ServerTime`]), so the machine never
//! reads a clock and tests can drive it step by step. Every change visible in
//! [`Session::snapshot`] bumps [`Session::version`] by exactly one per call.

use plulistentogether_protocol::{
    Command, EntryId, ErrorCode, ErrorInfo, Member, MemberId, MemberStatus, Notice, Playback,
    Prep, QueueEntry, ServerTime, SessionState, Source, TrackRef,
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
            members: self.members.clone(),
        }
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
        self.members.push(Member { id, nick, status: MemberStatus::Buffering });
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
        let member = self.members.iter_mut().find(|m| m.id == id).expect("checked above");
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
        _now: ServerTime,
    ) -> Result<Outcome, ErrorInfo> {
        let mut out = Outcome::default();
        match cmd {
            Command::Add { mut tracks, next } => {
                let total = tracks.len();
                if total > MAX_ADD {
                    tracks.truncate(MAX_ADD);
                    out.notices.push(Notice::Truncated { added: MAX_ADD, total });
                }
                if tracks.is_empty() {
                    return Ok(out);
                }
                if self.queue.len() + tracks.len() > MAX_QUEUE {
                    return Err(ErrorInfo::new(ErrorCode::QueueFull, "the queue is full"));
                }
                let nick = self
                    .members
                    .iter()
                    .find(|m| m.id == by)
                    .map(|m| m.nick.clone())
                    .unwrap_or_default();
                let mut at = self.queue.len();
                if next {
                    if let Some(i) = self.current().and_then(|c| self.index_of(c)) {
                        at = i + 1;
                    }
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
                        QueueEntry { id, track, added_by: nick.clone(), prep }
                    })
                    .collect();
                self.queue.splice(at..at, entries);
                self.dirty = true;
            }
            Command::Remove { entry } => {
                let idx = self.index_of(entry).ok_or_else(unknown_entry)?;
                if self.current() == Some(entry) {
                    unimplemented!("task 3");
                }
                self.queue.remove(idx);
                self.dirty = true;
            }
            Command::Move { entry, to } => {
                let idx = self.index_of(entry).ok_or_else(unknown_entry)?;
                if to >= self.queue.len() {
                    return Err(ErrorInfo::new(ErrorCode::InvalidIndex, "index out of range"));
                }
                if idx != to {
                    let e = self.queue.remove(idx);
                    self.queue.insert(to, e);
                    self.dirty = true;
                }
            }
            Command::PlayNow { .. }
            | Command::Play
            | Command::Pause
            | Command::Seek { .. }
            | Command::Skip { .. }
            | Command::Previous { .. } => unimplemented!("task 3"),
        }
        Ok(out)
    }

    pub fn set_prep(&mut self, track: &TrackRef, prep: Prep, _now: ServerTime) -> Vec<Notice> {
        for e in self.queue.iter_mut().filter(|e| &e.track.track_ref() == track) {
            if e.prep != prep {
                e.prep = prep.clone();
                self.dirty = true;
            }
        }
        self.commit();
        Vec::new()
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
        s.apply(who, Command::Add { tracks, next: false }, 0).unwrap();
    }

    #[test]
    fn add_appends_with_nick_and_prep() {
        let mut s = Session::new("s".into());
        let m = s.join("ala".into());
        let out = s
            .apply(m, Command::Add { tracks: vec![sp("a", 1000), yt("b", 1000)], next: false }, 0)
            .unwrap();
        let q = s.snapshot().queue;
        assert_eq!(q.len(), 2);
        assert!(q.iter().all(|e| e.added_by == "ala"));
        assert_eq!(q[0].prep, Prep::Ready);
        assert_eq!(q[1].prep, Prep::Preparing { progress: None });
        assert_eq!(out.added, vec![TrackRef { source: Source::Youtube, id: "b".into() }]);
    }

    #[test]
    fn add_over_max_add_truncates_with_notice() {
        let mut s = Session::new("s".into());
        let m = s.join("ala".into());
        let tracks = (0..150).map(|i| sp(&i.to_string(), 1000)).collect();
        let out = s.apply(m, Command::Add { tracks, next: false }, 0).unwrap();
        assert_eq!(s.snapshot().queue.len(), 100);
        assert_eq!(out.notices, vec![Notice::Truncated { added: 100, total: 150 }]);
    }

    #[test]
    fn add_beyond_max_queue_is_queue_full() {
        let mut s = Session::new("s".into());
        let m = s.join("ala".into());
        for chunk in 0..10 {
            let tracks = (0..100).map(|i| sp(&format!("{chunk}-{i}"), 1000)).collect();
            add(&mut s, m, tracks);
        }
        assert_eq!(s.snapshot().queue.len(), 1000);
        let v = s.version();
        let err = s
            .apply(m, Command::Add { tracks: vec![sp("x", 1)], next: false }, 0)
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
        s.apply(m, Command::Move { entry: ids[0], to: 2 }, 0).unwrap();
        let titles: Vec<_> = s.snapshot().queue.iter().map(|e| e.track.id.clone()).collect();
        assert_eq!(titles, ["B", "C", "A"]);
        let e = s.apply(m, Command::Move { entry: ids[0], to: 3 }, 0).unwrap_err();
        assert_eq!(e.code, ErrorCode::InvalidIndex);
        let e = s.apply(m, Command::Move { entry: 99, to: 0 }, 0).unwrap_err();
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
        let n = s.set_status(m, MemberStatus::CannotPlay { entry: e, reason: "region".into() });
        assert_eq!(
            n,
            vec![Notice::CannotPlay { nick: "ala".into(), title: "a…".into(), reason: "region".into() }]
        );
    }
}
