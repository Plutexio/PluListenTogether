//! Pure functions that turn the client's state into the JSON the QML pages
//! read. No Qt in here, so it is all unit-testable.

use plulistentogether_client_core::audio::MixerStats;
use plulistentogether_client_core::recent::{ActiveSession, RecentSession};
use plulistentogether_client_core::settings::Settings;
use plulistentogether_client_core::text::{artists, mmss};
use plulistentogether_protocol::{
    MemberId, MemberStatus, Playback, Prep, SessionState, Track, trusted_artwork,
};
use serde_json::{Value, json};

use crate::demo;

/// A track as the search results and the queue show it. Carries the
/// protocol's own fields too, so QML can send it back in an `add` command.
pub fn track_json(t: &Track) -> Value {
    let mut value = serde_json::to_value(t).expect("a track serializes");
    drop_untrusted_artwork(&mut value);
    let object = value.as_object_mut().expect("a track is an object");
    object.insert("artists_text".into(), artists(t).into());
    object.insert("artists_line".into(), t.artists.join(", ").into());
    object.insert("duration_text".into(), mmss(t.duration_ms).into());
    value
}

/// Cover URLs come from other people's clients (and the server); only those
/// of the sources' own CDNs reach QML, which would fetch anything. (The demo's
/// local covers are allowed too.)
fn drop_untrusted_artwork(track: &mut Value) {
    let Some(url) = track.get("artwork_url").and_then(Value::as_str) else {
        return;
    };
    if !trusted_artwork(url) && !demo::is_demo_cover(url) {
        track["artwork_url"] = Value::Null;
    }
}

/// The text under a queue entry while its file is not ready.
pub fn prep_text(prep: &Prep) -> String {
    match prep {
        Prep::Ready => String::new(),
        Prep::Preparing { progress: Some(p) } => {
            format!("przygotowywanie {:.0}%", p.clamp(0.0, 1.0) * 100.0)
        }
        Prep::Preparing { progress: None } => "przygotowywanie…".into(),
        Prep::Failed { reason } => format!("błąd: {reason}"),
    }
}

pub fn member_status_text(status: &MemberStatus) -> String {
    match status {
        MemberStatus::Ready => "gotowy".into(),
        MemberStatus::Buffering => "buforuje".into(),
        MemberStatus::CannotPlay { reason, .. } => format!("nie może odtworzyć: {reason}"),
    }
}

/// The session state plus what the pages would otherwise work out
/// themselves: which entry is current, flags for the transport buttons and
/// display texts.
pub fn session_json(state: &SessionState, me: MemberId) -> Value {
    let current = match state.playback {
        Playback::Idle => None,
        Playback::Playing { entry, .. }
        | Playback::Paused { entry, .. }
        | Playback::Waiting { entry, .. } => Some(entry),
    };
    let current_index = current
        .and_then(|id| state.queue.iter().position(|e| e.id == id))
        .map_or(-1, |i| i as i64);
    let entries: Vec<Value> = state
        .queue
        .iter()
        .enumerate()
        .map(|(i, e)| {
            let mut v = serde_json::to_value(e).expect("an entry serializes");
            if let Some(track) = v.get_mut("track") {
                drop_untrusted_artwork(track);
            }
            let o = v.as_object_mut().expect("an entry is an object");
            o.insert("index".into(), i.into());
            o.insert("is_current".into(), (Some(e.id) == current).into());
            o.insert("artists_text".into(), artists(&e.track).into());
            o.insert("artists_line".into(), e.track.artists.join(", ").into());
            o.insert("duration_text".into(), mmss(e.track.duration_ms).into());
            o.insert("prep_text".into(), prep_text(&e.prep).into());
            v
        })
        .collect();
    // Before the current entry (newest first) and after it. Idle, the client
    // cannot tell what was played, so everything counts as upcoming. `index`
    // is the position in the full queue: what `Move` takes.
    let split = usize::try_from(current_index).ok();
    let history: Vec<Value> = split
        .map(|c| entries[..c].iter().rev().cloned().collect())
        .unwrap_or_default();
    let upcoming: Vec<Value> = entries[split.map_or(0, |c| c + 1)..].to_vec();
    let queue = entries;
    let members: Vec<Value> = state
        .members
        .iter()
        .map(|m| {
            let mut v = serde_json::to_value(m).expect("a member serializes");
            let o = v.as_object_mut().expect("a member is an object");
            o.insert("is_me".into(), (m.id == me).into());
            o.insert("status_text".into(), member_status_text(&m.status).into());
            v
        })
        .collect();
    json!({
        "name": state.name,
        "version": state.version,
        "queue": queue,
        "history": history,
        "upcoming": upcoming,
        "repeat": state.repeat,
        "playback": state.playback,
        "members": members,
        "current_index": current_index,
        "playing": matches!(state.playback, Playback::Playing { .. }),
        "paused": matches!(state.playback, Playback::Paused { .. }),
        "waiting": matches!(state.playback, Playback::Waiting { .. }),
    })
}

/// The settings for QML: everything except the server key, which never
/// leaves Rust (the form only sends it in).
pub fn settings_json(s: &Settings) -> Value {
    json!({
        "server_url": s.server_url,
        "has_server_key": !s.server_key.is_empty(),
        "nick": s.nick,
        "output_device": s.output_device,
        "latency_offsets_ms": s.latency_offsets_ms,
        "volume": s.volume,
        "normalize_volume": s.normalize_volume,
    })
}

/// The live recent sessions as the connect page lists them, without their
/// passwords. Those no longer remembered are left out: the user may have
/// removed one while the servers were being asked.
pub fn recent_json(active: &[ActiveSession], remembered: &[RecentSession]) -> Value {
    active
        .iter()
        .filter_map(|a| {
            let entry = remembered
                .iter()
                .find(|r| r.room_id == a.session.room_id && r.server_url == a.session.server_url)?;
            Some(json!({
                "id": entry.room_id,
                "name": entry.name,
                "server": entry.server_url,
                "members": a.members,
                "people": people_text(a.members),
            }))
        })
        .collect()
}

/// "nikogo nie ma", "1 osoba", "3 osoby", "12 osób".
pub fn people_text(n: u32) -> String {
    let noun = match (n, n % 10, n % 100) {
        (0, _, _) => return "nikogo nie ma".into(),
        (1, _, _) => "osoba",
        (_, 2..=4, r) if !(12..=14).contains(&r) => "osoby",
        _ => "osób",
    };
    format!("{n} {noun}")
}

/// What the audio dialog and the diagnostics show, refreshed twice a second.
pub fn stats_json(
    m: &MixerStats,
    rtt_ms: Option<f64>,
    device: &str,
    sample_rate: u32,
    device_lost: bool,
) -> Value {
    json!({
        "drift_ms": m.drift_ms,
        "ratio": m.ratio,
        "hard_corrections": m.hard_corrections,
        "underrun_frames": m.underrun_frames,
        "rtt_ms": rtt_ms,
        "device": device,
        "sample_rate": sample_rate,
        "device_lost": device_lost,
        "app_version": env!("CARGO_PKG_VERSION"),
    })
}

/// "Dodano 1 utwór", "Dodano 3 utwory", "Dodano 12 utworów"; the first
/// `n` when the list was cut short.
pub fn added_text(n: usize, truncated: bool) -> String {
    let noun = match (n, n % 10, n % 100) {
        (1, _, _) => "utwór",
        (_, 2..=4, r) if !(12..=14).contains(&r) => "utwory",
        _ => "utworów",
    };
    if truncated {
        format!("Dodano pierwsze {n} {noun}")
    } else {
        format!("Dodano {n} {noun}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use plulistentogether_protocol::{Member, QueueEntry, Source};

    fn track(id: &str, ms: u64) -> Track {
        Track {
            source: Source::Youtube,
            id: id.into(),
            title: format!("{id} title"),
            artists: vec!["A".into(), "B".into()],
            duration_ms: ms,
            artwork_url: None,
        }
    }

    fn entry(id: u64, prep: Prep) -> QueueEntry {
        QueueEntry {
            id,
            track: track(&format!("t{id}"), 83_000),
            added_by: "ala".into(),
            prep,
        }
    }

    fn state(playback: Playback) -> SessionState {
        SessionState {
            name: "wieczór".into(),
            version: 3,
            queue: vec![entry(10, Prep::Ready), entry(11, Prep::Ready)],
            playback,
            repeat: Default::default(),
            members: vec![
                Member {
                    id: 1,
                    nick: "ala".into(),
                    status: MemberStatus::Ready,
                },
                Member {
                    id: 2,
                    nick: "bob".into(),
                    status: MemberStatus::Buffering,
                },
            ],
        }
    }

    #[test]
    fn current_and_flags() {
        let playing = session_json(
            &state(Playback::Playing {
                entry: 11,
                anchor: 5,
            }),
            1,
        );
        assert_eq!(playing["current_index"], 1);
        assert_eq!(playing["playing"], true);
        assert_eq!(playing["paused"], false);
        assert_eq!(playing["waiting"], false);
        assert_eq!(playing["queue"][0]["is_current"], false);
        assert_eq!(playing["queue"][1]["is_current"], true);

        let paused = session_json(
            &state(Playback::Paused {
                entry: 10,
                position_ms: 7,
            }),
            1,
        );
        assert_eq!(paused["current_index"], 0);
        assert_eq!(paused["playing"], false);
        assert_eq!(paused["paused"], true);

        let waiting = session_json(
            &state(Playback::Waiting {
                entry: 10,
                position_ms: 0,
            }),
            1,
        );
        assert_eq!(waiting["waiting"], true);
        assert_eq!(waiting["paused"], false);

        let idle = session_json(&state(Playback::Idle), 1);
        assert_eq!(idle["current_index"], -1);
        assert_eq!(idle["playing"], false);
        assert_eq!(idle["name"], "wieczór");
    }

    #[test]
    fn history_and_upcoming_indices() {
        let mut s = state(Playback::Playing {
            entry: 12,
            anchor: 5,
        });
        s.queue = (10..15).map(|i| entry(i, Prep::Ready)).collect();
        let json = session_json(&s, 1);
        // History: before the current entry, newest first, with the index in
        // the full queue (what `Move` takes).
        let history: Vec<_> = json["history"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| (e["id"].as_u64().unwrap(), e["index"].as_u64().unwrap()))
            .collect();
        assert_eq!(history, [(11, 1), (10, 0)]);
        let upcoming: Vec<_> = json["upcoming"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| (e["id"].as_u64().unwrap(), e["index"].as_u64().unwrap()))
            .collect();
        assert_eq!(upcoming, [(13, 3), (14, 4)]);
        assert_eq!(json["history"][0]["track"]["title"], "t11 title");
        assert_eq!(json["upcoming"][0]["duration_text"], "1:23");
        // The first entry is not history and the last has nothing after it.
        s.playback = Playback::Playing {
            entry: 10,
            anchor: 5,
        };
        let json = session_json(&s, 1);
        assert!(json["history"].as_array().unwrap().is_empty());
        assert_eq!(json["upcoming"].as_array().unwrap().len(), 4);
        // Idle: nothing is known to be played, everything is upcoming.
        s.playback = Playback::Idle;
        let json = session_json(&s, 1);
        assert!(json["history"].as_array().unwrap().is_empty());
        assert_eq!(json["upcoming"][0]["index"], 0);
    }

    #[test]
    fn repeat_in_view() {
        use plulistentogether_protocol::RepeatMode;
        let mut s = state(Playback::Idle);
        assert_eq!(session_json(&s, 1)["repeat"], "off");
        s.repeat = RepeatMode::Queue;
        assert_eq!(session_json(&s, 1)["repeat"], "queue");
        s.repeat = RepeatMode::One;
        assert_eq!(session_json(&s, 1)["repeat"], "one");
    }

    #[test]
    fn prep_texts() {
        assert_eq!(prep_text(&Prep::Ready), "");
        assert_eq!(
            prep_text(&Prep::Preparing {
                progress: Some(0.42)
            }),
            "przygotowywanie 42%"
        );
        assert_eq!(
            prep_text(&Prep::Preparing { progress: None }),
            "przygotowywanie…"
        );
        assert_eq!(
            prep_text(&Prep::Failed {
                reason: "403".into()
            }),
            "błąd: 403"
        );
        let mut s = state(Playback::Idle);
        s.queue[1].prep = Prep::Preparing {
            progress: Some(0.42),
        };
        assert_eq!(
            session_json(&s, 1)["queue"][1]["prep_text"],
            "przygotowywanie 42%"
        );
    }

    #[test]
    fn members_mark_me() {
        let mut s = state(Playback::Idle);
        s.members.push(Member {
            id: 3,
            nick: "cez".into(),
            status: MemberStatus::CannotPlay {
                entry: 10,
                reason: "region".into(),
            },
        });
        let json = session_json(&s, 2);
        assert_eq!(json["members"][0]["is_me"], false);
        assert_eq!(json["members"][1]["is_me"], true);
        assert_eq!(json["members"][0]["status_text"], "gotowy");
        assert_eq!(json["members"][1]["status_text"], "buforuje");
        assert_eq!(
            json["members"][2]["status_text"],
            "nie może odtworzyć: region"
        );
        assert_eq!(json["members"][2]["status"]["state"], "cannot_play");
    }

    #[test]
    fn untrusted_artwork_is_dropped() {
        let with = |url: &str| Track {
            artwork_url: Some(url.into()),
            ..track("x", 1000)
        };
        assert!(track_json(&with("https://evil.com/x.png"))["artwork_url"].is_null());
        assert!(track_json(&with("file://host/x.png"))["artwork_url"].is_null());
        assert!(track_json(&with("data:image/png;base64,AAAA"))["artwork_url"].is_null());
        assert_eq!(
            track_json(&with("https://i.scdn.co/image/x"))["artwork_url"],
            "https://i.scdn.co/image/x"
        );
        assert!(track_json(&track("x", 1000))["artwork_url"].is_null());
        // The queue goes through the same filter.
        let mut s = state(Playback::Idle);
        s.queue[0].track.artwork_url = Some("https://evil.com/x.png".into());
        s.queue[1].track.artwork_url = Some("https://i.ytimg.com/vi/x/a.jpg".into());
        let json = session_json(&s, 1);
        assert!(json["queue"][0]["track"]["artwork_url"].is_null());
        assert_eq!(
            json["queue"][1]["track"]["artwork_url"],
            "https://i.ytimg.com/vi/x/a.jpg"
        );
        assert!(json["upcoming"][0]["track"]["artwork_url"].is_null());
    }

    #[test]
    fn duration_text() {
        let json = track_json(&track("x", 83_000));
        assert_eq!(json["duration_text"], "1:23");
        assert_eq!(json["artists_text"], "A, B - x title");
        assert_eq!(json["artists_line"], "A, B");
        let s = state(Playback::Idle);
        assert_eq!(session_json(&s, 1)["queue"][0]["artists_line"], "A, B");
        // Still a valid protocol track, so it can go back in `add`.
        let back: Track = serde_json::from_value(json).unwrap();
        assert_eq!(back, track("x", 83_000));
    }

    #[test]
    fn settings_hide_the_server_key() {
        let s = Settings {
            server_url: "wss://h/ws".into(),
            server_key: "sekret".into(),
            nick: "ala".into(),
            volume: 0.5,
            ..Settings::default()
        };
        let json = settings_json(&s);
        assert!(!json.to_string().contains("sekret"));
        assert!(json.get("server_key").is_none());
        assert_eq!(json["has_server_key"], true);
        assert_eq!(json["server_url"], "wss://h/ws");
        assert_eq!(json["volume"], 0.5);
        assert_eq!(settings_json(&Settings::default())["has_server_key"], false);
        assert_eq!(
            settings_json(&Settings::default())["normalize_volume"],
            true
        );
    }

    fn remembered(name: &str, room_id: &str) -> RecentSession {
        RecentSession {
            server_url: "wss://h/ws".into(),
            name: name.into(),
            password: "tajne-haslo".into(),
            room_id: room_id.into(),
        }
    }

    #[test]
    fn people_texts_use_polish_plurals() {
        for (n, text) in [
            (0, "nikogo nie ma"),
            (1, "1 osoba"),
            (2, "2 osoby"),
            (4, "4 osoby"),
            (5, "5 osób"),
            (12, "12 osób"),
            (22, "22 osoby"),
        ] {
            assert_eq!(people_text(n), text);
        }
    }

    #[test]
    fn recent_json_has_no_password() {
        let list = [remembered("Wieczór", "a1")];
        let active = [ActiveSession {
            session: list[0].clone(),
            members: 2,
        }];
        let json = recent_json(&active, &list);
        assert!(!json.to_string().contains("tajne-haslo"));
        assert_eq!(
            json,
            json!([{"id": "a1", "name": "Wieczór", "server": "wss://h/ws",
                    "members": 2, "people": "2 osoby"}])
        );
    }

    #[test]
    fn recent_json_skips_forgotten() {
        let kept = remembered("kept", "a1");
        let active = [
            ActiveSession {
                session: remembered("forgotten", "b2"),
                members: 1,
            },
            ActiveSession {
                session: kept.clone(),
                members: 0,
            },
        ];
        let json = recent_json(&active, &[kept]);
        assert_eq!(json.as_array().unwrap().len(), 1);
        assert_eq!(json[0]["name"], "kept");
    }

    #[test]
    fn settings_hide_session_passwords() {
        let s = Settings {
            recent_sessions: vec![remembered("s", "a1")],
            ..Settings::default()
        };
        assert!(!settings_json(&s).to_string().contains("tajne-haslo"));
    }

    #[test]
    fn stats_fields() {
        let m = MixerStats {
            drift_ms: 1.5,
            hard_corrections: 2,
            underrun_frames: 3,
            ..MixerStats::default()
        };
        let json = stats_json(&m, Some(12.0), "Głośniki", 48_000, false);
        assert_eq!(json["drift_ms"], 1.5);
        assert_eq!(json["hard_corrections"], 2);
        assert_eq!(json["underrun_frames"], 3);
        assert_eq!(json["rtt_ms"], 12.0);
        assert_eq!(json["device"], "Głośniki");
        assert_eq!(json["sample_rate"], 48_000);
        assert!(stats_json(&m, None, "x", 1, true)["rtt_ms"].is_null());
        assert_eq!(json["app_version"], env!("CARGO_PKG_VERSION"));
    }

    #[test]
    fn added_texts_use_polish_plurals() {
        assert_eq!(added_text(1, false), "Dodano 1 utwór");
        assert_eq!(added_text(2, false), "Dodano 2 utwory");
        assert_eq!(added_text(5, false), "Dodano 5 utworów");
        assert_eq!(added_text(12, false), "Dodano 12 utworów");
        assert_eq!(added_text(22, false), "Dodano 22 utwory");
        assert_eq!(added_text(100, true), "Dodano pierwsze 100 utworów");
    }
}
