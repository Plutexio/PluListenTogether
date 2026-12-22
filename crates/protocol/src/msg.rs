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
        /// The id this session had before (see `Joined::room_id`), so that
        /// members who remember it find the session again.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        room_id: Option<String>,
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
        /// A secret id of the session, for `POST /sessions/status`. Absent
        /// from servers that predate it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        room_id: Option<String>,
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

/// The most ids one `StatusRequest` may carry.
pub const MAX_STATUS_IDS: usize = 20;

/// Whether `id` looks like a room id: 64 lowercase hex digits.
pub fn valid_room_id(id: &str) -> bool {
    id.len() == 64 && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// Body of `POST /sessions/status`: which of these sessions are alive?
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StatusRequest {
    pub room_ids: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RoomStatus {
    pub room_id: String,
    pub members: u32,
}

/// Only the sessions that are alive; unknown ids are left out.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StatusResponse {
    pub sessions: Vec<RoomStatus>,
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
                room_id: Some("r".into()),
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

    #[test]
    fn create_session_without_room_id_parses() {
        let msg: ClientMsg = serde_json::from_value(json!({
            "type": "create_session", "server_key": "k", "name": "n",
            "password": "p", "nick": "a"
        }))
        .unwrap();
        assert!(matches!(
            msg,
            ClientMsg::CreateSession { room_id: None, .. }
        ));
    }

    #[test]
    fn joined_without_room_id_parses() {
        let msg: ServerMsg = serde_json::from_value(json!({
            "type": "joined", "member_id": 1, "media_token": "t",
            "state": serde_json::to_value(state()).unwrap()
        }))
        .unwrap();
        assert!(matches!(msg, ServerMsg::Joined { room_id: None, .. }));
    }

    #[test]
    fn room_id_absent_when_none() {
        let create = serde_json::to_value(ClientMsg::CreateSession {
            server_key: "k".into(),
            name: "n".into(),
            password: "p".into(),
            nick: "a".into(),
            room_id: None,
        })
        .unwrap();
        let joined = serde_json::to_value(ServerMsg::Joined {
            member_id: 1,
            media_token: "t".into(),
            state: state(),
            room_id: None,
        })
        .unwrap();
        for v in [create, joined] {
            assert!(!v.as_object().unwrap().contains_key("room_id"), "{v}");
        }
    }

    #[test]
    fn valid_room_id_checks_length_and_alphabet() {
        assert!(crate::valid_room_id(&"a".repeat(64)));
        assert!(crate::valid_room_id(&"0123456789abcdef".repeat(4)));
        for bad in [
            "a".repeat(63),
            "a".repeat(65),
            "A".repeat(64),
            "g".repeat(64),
        ] {
            assert!(!crate::valid_room_id(&bad), "{bad}");
        }
    }
}
