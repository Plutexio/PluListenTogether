use serde::{Deserialize, Serialize};

use crate::{EntryId, MemberId, MemberStatus, RepeatMode, ServerTime, SessionState, Source, Track};

/// A change to the session requested by a member.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Command {
    Add {
        tracks: Vec<Track>,
        next: bool,
    },
    Remove {
        entry: EntryId,
    },
    Move {
        entry: EntryId,
        to: usize,
    },
    PlayNow {
        entry: EntryId,
    },
    Play,
    Pause,
    Seek {
        position_ms: u64,
    },
    /// Ignored if `from` is no longer the current entry, so two people
    /// skipping at once skip one track.
    Skip {
        from: EntryId,
    },
    Previous {
        from: EntryId,
    },
    SetRepeat {
        mode: RepeatMode,
    },
    /// Shuffles the entries after the current one once (not a mode).
    Shuffle,
}

/// Something worth telling the users. The text is formatted by the client.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Notice {
    CannotPlay {
        nick: String,
        title: String,
        reason: String,
    },
    DownloadFailed {
        title: String,
        reason: String,
    },
    Truncated {
        added: usize,
        total: usize,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    ProtocolMismatch,
    BadServerKey,
    SessionExists,
    NoSuchSession,
    BadPassword,
    InvalidName,
    NotInSession,
    AlreadyInSession,
    UnknownEntry,
    InvalidIndex,
    NothingToPlay,
    QueueFull,
    UnsupportedSource,
    SearchFailed,
    ResolveFailed,
    BadMessage,
    SessionFull,
    WeakPassword,
    TooManyAttempts,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ErrorInfo {
    pub code: ErrorCode,
    pub message: String,
}

impl ErrorInfo {
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        ErrorInfo {
            code,
            message: message.into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ClientMsg {
    Hello {
        protocol: u32,
    },
    CreateSession {
        server_key: String,
        name: String,
        password: String,
        nick: String,
    },
    JoinSession {
        name: String,
        password: String,
        nick: String,
    },
    Ping {
        client_time: i64,
    },
    Command {
        request_id: u64,
        command: Command,
    },
    Status {
        status: MemberStatus,
    },
    RequestState,
    Search {
        request_id: u64,
        source: Source,
        query: String,
    },
    Resolve {
        request_id: u64,
        url: String,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ServerMsg {
    Welcome {
        protocol: u32,
    },
    Joined {
        member_id: MemberId,
        media_token: String,
        state: SessionState,
    },
    State {
        state: SessionState,
    },
    Pong {
        client_time: i64,
        server_time: ServerTime,
    },
    CommandResult {
        request_id: u64,
        error: Option<ErrorInfo>,
    },
    SearchResults {
        request_id: u64,
        tracks: Vec<Track>,
    },
    Resolved {
        request_id: u64,
        tracks: Vec<Track>,
        truncated: bool,
    },
    RequestFailed {
        request_id: u64,
        error: ErrorInfo,
    },
    Notice {
        notice: Notice,
    },
    Error {
        error: ErrorInfo,
    },
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Member, Playback, Prep, QueueEntry};
    use serde_json::json;

    #[test]
    fn command_json_shape() {
        let msg = ClientMsg::Command {
            request_id: 7,
            command: Command::Skip { from: 3 },
        };
        assert_eq!(
            serde_json::to_value(&msg).unwrap(),
            json!({"type":"command","request_id":7,"command":{"type":"skip","from":3}})
        );
    }

    #[test]
    fn set_repeat_json_shape() {
        let c = Command::SetRepeat {
            mode: RepeatMode::Queue,
        };
        assert_eq!(
            serde_json::to_value(&c).unwrap(),
            json!({"type":"set_repeat","mode":"queue"})
        );
    }

    #[test]
    fn shuffle_json_shape() {
        assert_eq!(
            serde_json::to_value(Command::Shuffle).unwrap(),
            json!({"type":"shuffle"})
        );
    }

    #[test]
    fn state_without_repeat_defaults_off() {
        let st: SessionState = serde_json::from_value(
            json!({"name":"s","version":1,"queue":[],"playback":{"state":"idle"},"members":[]}),
        )
        .unwrap();
        assert_eq!(st.repeat, RepeatMode::Off);
    }

    #[test]
    fn playback_json_shape() {
        assert_eq!(
            serde_json::to_value(Playback::Playing {
                entry: 1,
                anchor: 5000
            })
            .unwrap(),
            json!({"state":"playing","entry":1,"anchor":5000})
        );
    }

    fn track() -> Track {
        Track {
            source: Source::Youtube,
            id: "x".into(),
            title: "t".into(),
            artists: vec!["a".into()],
            duration_ms: 1000,
            artwork_url: None,
        }
    }

    fn state() -> SessionState {
        SessionState {
            name: "s".into(),
            version: 4,
            queue: vec![QueueEntry {
                id: 1,
                track: track(),
                added_by: "ala".into(),
                prep: Prep::Preparing {
                    progress: Some(0.5),
                },
            }],
            playback: Playback::Waiting {
                entry: 1,
                position_ms: 0,
            },
            repeat: RepeatMode::One,
            members: vec![Member {
                id: 1,
                nick: "ala".into(),
                status: MemberStatus::CannotPlay {
                    entry: 1,
                    reason: "r".into(),
                },
            }],
        }
    }

    #[test]
    fn every_server_msg_round_trips() {
        let err = ErrorInfo::new(ErrorCode::BadMessage, "no");
        let msgs = vec![
            ServerMsg::Welcome { protocol: 2 },
            ServerMsg::Joined {
                member_id: 1,
                media_token: "tok".into(),
                state: state(),
            },
            ServerMsg::State { state: state() },
            ServerMsg::Pong {
                client_time: 1,
                server_time: 2,
            },
            ServerMsg::CommandResult {
                request_id: 1,
                error: None,
            },
            ServerMsg::CommandResult {
                request_id: 1,
                error: Some(err.clone()),
            },
            ServerMsg::SearchResults {
                request_id: 2,
                tracks: vec![track()],
            },
            ServerMsg::Resolved {
                request_id: 3,
                tracks: vec![track()],
                truncated: true,
            },
            ServerMsg::RequestFailed {
                request_id: 4,
                error: err.clone(),
            },
            ServerMsg::Notice {
                notice: Notice::Truncated { added: 1, total: 2 },
            },
            ServerMsg::Notice {
                notice: Notice::CannotPlay {
                    nick: "n".into(),
                    title: "t".into(),
                    reason: "r".into(),
                },
            },
            ServerMsg::Notice {
                notice: Notice::DownloadFailed {
                    title: "t".into(),
                    reason: "r".into(),
                },
            },
            ServerMsg::Error { error: err },
        ];
        for m in msgs {
            let s = serde_json::to_string(&m).unwrap();
            assert_eq!(serde_json::from_str::<ServerMsg>(&s).unwrap(), m, "{s}");
        }
    }

    #[test]
    fn unknown_type_is_an_error() {
        assert!(serde_json::from_str::<ClientMsg>(r#"{"type":"nope"}"#).is_err());
    }
}
