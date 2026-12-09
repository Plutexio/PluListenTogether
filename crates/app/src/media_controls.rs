//! System media controls: MPRIS on Linux, the media overlay (SMTC) on
//! Windows. Shows the current track and turns media keys and the desktop's
//! player widget into ordinary session commands.
//!
//! The decisions (what is playing, which command an event means) are pure
//! functions; `MediaControlsHandle` only talks to the system.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use plulistentogether_protocol::{Command, EntryId};
use serde_json::Value;
use souvlaki::{
    MediaControlEvent, MediaControls, MediaMetadata, MediaPlayback, MediaPosition, PlatformConfig,
    SeekDirection,
};

/// How far the "seek" of a bare forward/backward event goes.
const SEEK_STEP_MS: u64 = 5_000;

/// What the system widget should show.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NowPlaying {
    pub title: String,
    pub artists: String,
    /// Only `http(s)` covers: `data:` ones (the demo) cannot go over D-Bus.
    pub cover: Option<String>,
    pub duration_ms: u64,
    pub position_ms: u64,
    pub playing: bool,
    pub entry: EntryId,
}

/// The current track from a `view::session_json` value; `None` outside a
/// session and while idle. `position_ms` is the live position; without it a
/// paused track keeps its own and anything else starts at 0.
pub fn now_playing(view: &Value, position_ms: Option<u64>) -> Option<NowPlaying> {
    let playback = view.get("playback")?;
    let (entry, playing, own_position) = match playback.get("state")?.as_str()? {
        "playing" => (playback.get("entry")?.as_u64()?, true, 0),
        "paused" | "waiting" => (
            playback.get("entry")?.as_u64()?,
            false,
            playback
                .get("position_ms")
                .and_then(Value::as_u64)
                .unwrap_or(0),
        ),
        _ => return None,
    };
    let current = view
        .get("queue")?
        .as_array()?
        .iter()
        .find(|e| e.get("id").and_then(Value::as_u64) == Some(entry))?;
    let track = current.get("track")?;
    let cover = track
        .get("artwork_url")
        .and_then(Value::as_str)
        .filter(|url| url.starts_with("http://") || url.starts_with("https://"))
        .map(str::to_owned);
    Some(NowPlaying {
        title: track.get("title")?.as_str()?.to_owned(),
        artists: current
            .get("artists_line")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        cover,
        duration_ms: track
            .get("duration_ms")
            .and_then(Value::as_u64)
            .unwrap_or(0),
        position_ms: position_ms.unwrap_or(own_position),
        playing,
        entry,
    })
}

/// The session command a system media event stands for. Without a track only
/// `Play` does something (the server answers "nothing to play"); the rest
/// has nothing to act on.
pub fn command_for(event: &MediaControlEvent, np: Option<&NowPlaying>) -> Option<Command> {
    if matches!(event, MediaControlEvent::Play) {
        return Some(Command::Play);
    }
    let np = np?;
    let seek = |ms: u64| Command::Seek {
        position_ms: ms.min(np.duration_ms),
    };
    let by = |direction: &SeekDirection, ms: u64| match direction {
        SeekDirection::Forward => seek(np.position_ms.saturating_add(ms)),
        SeekDirection::Backward => seek(np.position_ms.saturating_sub(ms)),
    };
    match event {
        MediaControlEvent::Pause => Some(Command::Pause),
        MediaControlEvent::Toggle if np.playing => Some(Command::Pause),
        MediaControlEvent::Toggle => Some(Command::Play),
        MediaControlEvent::Next => Some(Command::Skip { from: np.entry }),
        MediaControlEvent::Previous => Some(Command::Previous { from: np.entry }),
        MediaControlEvent::SetPosition(MediaPosition(at)) => Some(seek(at.as_millis() as u64)),
        MediaControlEvent::SeekBy(direction, by_how_much) => {
            Some(by(direction, by_how_much.as_millis() as u64))
        }
        MediaControlEvent::Seek(direction) => Some(by(direction, SEEK_STEP_MS)),
        _ => None,
    }
}

/// Whether the system's playback state (and the position it extrapolates)
/// is off enough to be sent again. `sent` is what went out last and how long
/// ago; a playing track advances by itself, so only a jump counts.
fn playback_stale(sent: Option<(&NowPlaying, Duration)>, np: &NowPlaying) -> bool {
    let Some((last, ago)) = sent else {
        return true;
    };
    if last.entry != np.entry || last.playing != np.playing {
        return true;
    }
    let expected = last.position_ms
        + if last.playing {
            ago.as_millis() as u64
        } else {
            0
        };
    expected.abs_diff(np.position_ms) > 1_500
}

/// A connection to the system's media controls. Dropping it takes the player
/// off the desktop.
pub struct MediaControlsHandle {
    controls: MediaControls,
    /// What is shown, shared with the event handler (which needs the entry
    /// and the position to build a command).
    shown: Arc<Mutex<Option<NowPlaying>>>,
    /// The metadata sent last: (entry, cover).
    meta: Option<(EntryId, Option<String>)>,
    sent_playback: Option<(NowPlaying, std::time::Instant)>,
}

impl MediaControlsHandle {
    /// `on_command` runs on a system thread; it must hand the command over
    /// to the Qt thread itself. Fails when the system has no such service
    /// (no D-Bus session, no window).
    pub fn start(
        hwnd: Option<*mut std::ffi::c_void>,
        on_command: impl Fn(Command) + Send + 'static,
    ) -> Result<Self, souvlaki::Error> {
        let mut controls = MediaControls::new(PlatformConfig {
            dbus_name: "plulistentogether",
            display_name: "PluListenTogether",
            hwnd,
        })?;
        let shown: Arc<Mutex<Option<NowPlaying>>> = Arc::default();
        let seen = shown.clone();
        controls.attach(move |event| {
            let np = seen.lock().unwrap_or_else(|e| e.into_inner()).clone();
            if let Some(command) = command_for(&event, np.as_ref()) {
                on_command(command);
            }
        })?;
        Ok(Self {
            controls,
            shown,
            meta: None,
            sent_playback: None,
        })
    }

    /// Call on every state change and about once a second; sends only what
    /// changed.
    pub fn update(&mut self, np: Option<&NowPlaying>) {
        *self.shown.lock().unwrap_or_else(|e| e.into_inner()) = np.cloned();
        let Some(np) = np else {
            if self.meta.take().is_some() || self.sent_playback.take().is_some() {
                let _ = self.controls.set_metadata(MediaMetadata::default());
                let _ = self.controls.set_playback(MediaPlayback::Stopped);
            }
            return;
        };
        let meta = (np.entry, np.cover.clone());
        if self.meta.as_ref() != Some(&meta) {
            let _ = self.controls.set_metadata(MediaMetadata {
                title: Some(&np.title),
                artist: Some(&np.artists),
                cover_url: np.cover.as_deref(),
                duration: Some(Duration::from_millis(np.duration_ms)),
                ..MediaMetadata::default()
            });
            self.meta = Some(meta);
        }
        let sent = self.sent_playback.as_ref().map(|(n, at)| (n, at.elapsed()));
        if playback_stale(sent, np) {
            let progress = Some(MediaPosition(Duration::from_millis(np.position_ms)));
            let _ = self.controls.set_playback(if np.playing {
                MediaPlayback::Playing { progress }
            } else {
                MediaPlayback::Paused { progress }
            });
            self.sent_playback = Some((np.clone(), std::time::Instant::now()));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{demo, view};
    use plulistentogether_protocol::Playback;

    fn view_with(playback: Playback) -> Value {
        let mut state = demo::demo_state();
        state.playback = playback;
        view::session_json(&state, demo::ME)
    }

    fn playing(entry: EntryId, anchor: i64) -> Playback {
        Playback::Playing {
            entry,
            anchor: anchor as _,
        }
    }

    fn np(playing: bool) -> NowPlaying {
        NowPlaying {
            title: "t".into(),
            artists: "a".into(),
            cover: None,
            duration_ms: 200_000,
            position_ms: 50_000,
            playing,
            entry: 7,
        }
    }

    #[test]
    fn now_playing_from_view() {
        let mut view = view_with(playing(demo::CURRENT, 0));
        let entry = view["queue"]
            .as_array()
            .unwrap()
            .iter()
            .position(|e| e["id"] == demo::CURRENT)
            .unwrap();
        view["queue"][entry]["track"]["artwork_url"] = "https://i.scdn.co/image/c".into();
        let got = now_playing(&view, Some(12_000)).unwrap();
        assert_eq!(got.entry, demo::CURRENT);
        assert_eq!(got.position_ms, 12_000);
        assert!(got.playing);
        assert_eq!(got.cover.as_deref(), Some("https://i.scdn.co/image/c"));
        assert!(!got.title.is_empty() && !got.artists.is_empty());
        assert!(got.duration_ms > 0);

        // A data: cover (the demo) is not passed on.
        view["queue"][entry]["track"]["artwork_url"] = "data:image/png;base64,AAAA".into();
        assert_eq!(now_playing(&view, None).unwrap().cover, None);

        // Paused keeps its own position when none is given.
        let paused = view_with(Playback::Paused {
            entry: demo::CURRENT,
            position_ms: 31_000,
        });
        let got = now_playing(&paused, None).unwrap();
        assert!(!got.playing);
        assert_eq!(got.position_ms, 31_000);

        assert!(now_playing(&view_with(Playback::Idle), None).is_none());
        assert!(now_playing(&Value::Null, None).is_none());
    }

    #[test]
    fn toggle_maps_by_state() {
        assert_eq!(
            command_for(&MediaControlEvent::Toggle, Some(&np(true))),
            Some(Command::Pause)
        );
        assert_eq!(
            command_for(&MediaControlEvent::Toggle, Some(&np(false))),
            Some(Command::Play)
        );
        assert_eq!(
            command_for(&MediaControlEvent::Play, Some(&np(true))),
            Some(Command::Play)
        );
        assert_eq!(
            command_for(&MediaControlEvent::Pause, Some(&np(false))),
            Some(Command::Pause)
        );
    }

    #[test]
    fn next_prev_carry_entry() {
        let np = np(true);
        assert_eq!(
            command_for(&MediaControlEvent::Next, Some(&np)),
            Some(Command::Skip { from: 7 })
        );
        assert_eq!(
            command_for(&MediaControlEvent::Previous, Some(&np)),
            Some(Command::Previous { from: 7 })
        );
        assert_eq!(
            command_for(
                &MediaControlEvent::SetPosition(MediaPosition(Duration::from_secs(90))),
                Some(&np)
            ),
            Some(Command::Seek {
                position_ms: 90_000
            })
        );
        assert_eq!(
            command_for(
                &MediaControlEvent::SeekBy(SeekDirection::Backward, Duration::from_secs(10)),
                Some(&np)
            ),
            Some(Command::Seek {
                position_ms: 40_000
            })
        );
        assert_eq!(
            command_for(&MediaControlEvent::Seek(SeekDirection::Backward), Some(&np)),
            Some(Command::Seek {
                position_ms: 45_000
            })
        );
        // Never past the end, never below zero.
        assert_eq!(
            command_for(
                &MediaControlEvent::SeekBy(SeekDirection::Forward, Duration::from_secs(900)),
                Some(&np)
            ),
            Some(Command::Seek {
                position_ms: 200_000
            })
        );
        assert_eq!(command_for(&MediaControlEvent::Stop, Some(&np)), None);
    }

    #[test]
    fn events_outside_session_ignored() {
        // Nothing playing: Play still goes out (the server explains), the
        // rest is dropped.
        assert_eq!(
            command_for(&MediaControlEvent::Play, None),
            Some(Command::Play)
        );
        for event in [
            MediaControlEvent::Pause,
            MediaControlEvent::Toggle,
            MediaControlEvent::Next,
            MediaControlEvent::Previous,
            MediaControlEvent::SetPosition(MediaPosition(Duration::from_secs(5))),
        ] {
            assert_eq!(command_for(&event, None), None, "{event:?}");
        }
    }

    #[test]
    fn repeat_one_keeps_entry() {
        // Repeat "one" restarts the same entry: only the anchor moves.
        let first = now_playing(&view_with(playing(demo::CURRENT, 1_000)), Some(190_000)).unwrap();
        let again = now_playing(&view_with(playing(demo::CURRENT, 191_000)), Some(500)).unwrap();
        assert_eq!(first.entry, again.entry);
        assert_eq!(first.title, again.title);
        assert_eq!(again.position_ms, 500);
        assert_ne!(first.position_ms, again.position_ms);
    }

    #[test]
    fn playback_resent_only_on_jumps() {
        let base = np(true);
        let ago = Duration::from_secs(2);
        // A playing track is expected to have moved on by itself.
        let moved = NowPlaying {
            position_ms: 52_000,
            ..np(true)
        };
        assert!(!playback_stale(Some((&base, ago)), &moved));
        // A seek, a pause or a new entry is sent.
        let sought = NowPlaying {
            position_ms: 150_000,
            ..np(true)
        };
        assert!(playback_stale(Some((&base, ago)), &sought));
        assert!(playback_stale(Some((&base, ago)), &np(false)));
        assert!(playback_stale(
            Some((&base, ago)),
            &NowPlaying {
                entry: 8,
                ..np(true)
            }
        ));
        assert!(playback_stale(None, &base));
    }
}
