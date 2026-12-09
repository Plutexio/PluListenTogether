use serde::{Deserialize, Serialize};

use crate::{ServerTime, Track};

pub type EntryId = u64;
pub type MemberId = u64;

/// Whether the server has the file for an entry ready to serve.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum Prep {
    Ready,
    Preparing { progress: Option<f32> },
    Failed { reason: String },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct QueueEntry {
    pub id: EntryId,
    pub track: Track,
    pub added_by: String,
    pub prep: Prep,
}

/// The shared playback state. `anchor` is the server time at which the track
/// was (or will be) at position 0, so the position is `now - anchor`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum Playback {
    Idle,
    Playing {
        entry: EntryId,
        anchor: ServerTime,
    },
    Paused {
        entry: EntryId,
        position_ms: u64,
    },
    /// Waiting for the file of `entry` to finish downloading.
    Waiting {
        entry: EntryId,
        position_ms: u64,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum MemberStatus {
    Buffering,
    Ready,
    CannotPlay { entry: EntryId, reason: String },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Member {
    pub id: MemberId,
    pub nick: String,
    pub status: MemberStatus,
}

/// What happens when a track ends and nothing follows it (or it should loop).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RepeatMode {
    #[default]
    Off,
    Queue,
    One,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionState {
    pub name: String,
    pub version: u64,
    pub queue: Vec<QueueEntry>,
    pub playback: Playback,
    #[serde(default)]
    pub repeat: RepeatMode,
    pub members: Vec<Member>,
}

/// The shortest password a new session may have.
pub const MIN_PASSWORD_CHARS: usize = 8;
