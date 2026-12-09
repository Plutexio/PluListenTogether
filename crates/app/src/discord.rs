//! Discord Rich Presence: "listening to ... together with ...".
//!
//! `activity_for` and `next_attempt` hold the decisions and are pure. The
//! IPC itself is blocking, so it lives on its own thread, which quietly
//! retries every 30 s while Discord is not running.

use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use discord_rich_presence::activity::{Activity, ActivityType, Assets, Timestamps};
use discord_rich_presence::{DiscordIpc, DiscordIpcClient};
use plulistentogether_protocol::MemberId;
use serde_json::Value;

use crate::media_controls::now_playing;

/// The Discord application's ID, from the build (the `PLT_DISCORD_APP_ID`
/// variable). Without it the feature does not exist.
pub const DISCORD_APP_ID: Option<&str> = option_env!("PLT_DISCORD_APP_ID");

/// Discord shows at most this many characters of a line.
const LINE_LIMIT: usize = 128;
/// How long to wait before trying Discord again after a failure.
const RETRY_EVERY: Duration = Duration::from_secs(30);
/// How much the start time may drift between updates before it counts as a
/// seek (the position is read about once a second).
const SEEK_TOLERANCE_MS: i64 = 2_000;
/// The name of the asset (uploaded in the Discord developer portal) shown
/// when the track has no usable cover.
const LOGO_ASSET: &str = "logo";

/// What Discord shows. Times are Unix milliseconds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActivitySpec {
    pub details: String,
    pub state: String,
    pub large_image: String,
    pub large_text: String,
    pub start_ms: i64,
    pub end_ms: i64,
}

/// The activity for the current session view; `None` (clear the activity)
/// while paused, idle or outside a session.
pub fn activity_for(
    view: &Value,
    me: MemberId,
    position_ms: Option<u64>,
    now_unix_ms: i64,
) -> Option<ActivitySpec> {
    let np = now_playing(view, position_ms)?;
    if !np.playing {
        return None;
    }
    let others: Vec<&str> = view
        .get("members")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|m| m.get("id").and_then(Value::as_u64) != Some(me))
        .filter_map(|m| m.get("nick").and_then(Value::as_str))
        .collect();
    let company = if others.is_empty() {
        "sam(a)".to_owned()
    } else {
        format!("z {}", others.join(", "))
    };
    let state = if np.artists.is_empty() {
        company
    } else {
        format!("{} · {company}", np.artists)
    };
    let start_ms = now_unix_ms - np.position_ms as i64;
    Some(ActivitySpec {
        details: truncate(&np.title),
        state: truncate(&state),
        large_image: np.cover.unwrap_or_else(|| LOGO_ASSET.to_owned()),
        large_text: "PluListenTogether".to_owned(),
        start_ms,
        end_ms: start_ms + np.duration_ms as i64,
    })
}

/// At most `LINE_LIMIT` characters, ending in "…" when cut.
fn truncate(text: &str) -> String {
    if text.chars().count() <= LINE_LIMIT {
        return text.to_owned();
    }
    let mut cut: String = text.chars().take(LINE_LIMIT - 1).collect();
    cut.push('…');
    cut
}

/// How long to wait before the next connection attempt, given when the last
/// one failed (`None`: it did not, or there was none).
pub fn next_attempt(last_failure: Option<Instant>, now: Instant) -> Duration {
    match last_failure {
        Some(failed) => RETRY_EVERY.saturating_sub(now.saturating_duration_since(failed)),
        None => Duration::ZERO,
    }
}

/// Whether two activities look the same to the listener: a start time that
/// moved only a little is just the position's jitter, not a seek.
fn same_activity(a: &ActivitySpec, b: &ActivitySpec) -> bool {
    a.details == b.details
        && a.state == b.state
        && a.large_image == b.large_image
        && (a.start_ms - b.start_ms).abs() <= SEEK_TOLERANCE_MS
        && (a.end_ms - b.end_ms).abs() <= SEEK_TOLERANCE_MS
}

enum Message {
    Activity(Option<ActivitySpec>),
    Stop,
}

/// The presence thread. Dropping it clears the activity and stops.
pub struct DiscordHandle {
    tx: mpsc::Sender<Message>,
    thread: Option<JoinHandle<()>>,
    /// What the thread was last told; `Some(None)` is "nothing to show".
    sent: Option<Option<ActivitySpec>>,
}

impl DiscordHandle {
    pub fn start(app_id: &str) -> Self {
        let (tx, rx) = mpsc::channel();
        let app_id = app_id.to_owned();
        let thread = std::thread::Builder::new()
            .name("plt-discord".into())
            .spawn(move || run(&app_id, rx))
            .ok();
        Self {
            tx,
            thread,
            sent: None,
        }
    }

    /// Call as often as you like: the thread hears only about real changes.
    pub fn update(&mut self, spec: Option<ActivitySpec>) {
        let unchanged = match (&self.sent, &spec) {
            (Some(Some(old)), Some(new)) => same_activity(old, new),
            (Some(None), None) => true,
            _ => false,
        };
        if !unchanged {
            let _ = self.tx.send(Message::Activity(spec.clone()));
            self.sent = Some(spec);
        }
    }
}

impl Drop for DiscordHandle {
    fn drop(&mut self) {
        // Not joined: the thread may sit in an IPC call to an unresponsive
        // Discord, and the Qt thread must never wait for that. It clears the
        // status and ends by itself (or with the process).
        let _ = self.tx.send(Message::Stop);
        drop(self.thread.take());
    }
}

fn run(app_id: &str, rx: mpsc::Receiver<Message>) {
    let mut client: Option<DiscordIpcClient> = None;
    let mut desired: Option<ActivitySpec> = None;
    // The thread's view of Discord differs from `desired`.
    let mut dirty = false;
    let mut last_failure: Option<Instant> = None;
    loop {
        let wait = if dirty {
            Some(next_attempt(last_failure, Instant::now()))
        } else {
            None
        };
        let first = match wait {
            None => rx.recv().map_err(|_| RecvTimeoutError::Disconnected),
            Some(wait) => rx.recv_timeout(wait),
        };
        let mut stop = false;
        let mut handle = |message: Result<Message, RecvTimeoutError>| match message {
            Ok(Message::Activity(spec)) => {
                desired = spec;
                dirty = true;
            }
            Ok(Message::Stop) | Err(RecvTimeoutError::Disconnected) => stop = true,
            Err(RecvTimeoutError::Timeout) => {}
        };
        handle(first);
        // Only the newest activity matters.
        while let Ok(message) = rx.try_recv() {
            handle(Ok(message));
        }
        if stop {
            if let Some(mut c) = client.take() {
                let _ = c.clear_activity();
                let _ = c.close();
            }
            return;
        }
        if !dirty || !next_attempt(last_failure, Instant::now()).is_zero() {
            continue;
        }
        let result = sync(app_id, &mut client, desired.as_ref());
        match result {
            Ok(()) => {
                dirty = false;
                last_failure = None;
            }
            Err(e) => {
                // Discord not running (yet) is normal, not a warning.
                tracing::debug!("Discord is not available: {e}");
                client = None;
                last_failure = Some(Instant::now());
            }
        }
    }
}

/// Makes Discord show `desired`, connecting first if need be. With nothing
/// to show and no connection there is nothing to do.
fn sync(
    app_id: &str,
    client: &mut Option<DiscordIpcClient>,
    desired: Option<&ActivitySpec>,
) -> Result<(), Box<dyn std::error::Error>> {
    let Some(spec) = desired else {
        if let Some(c) = client.as_mut() {
            c.clear_activity()?;
        }
        return Ok(());
    };
    if client.is_none() {
        let mut fresh = DiscordIpcClient::new(app_id);
        fresh.connect()?;
        *client = Some(fresh);
    }
    let c = client.as_mut().expect("connected above");
    c.set_activity(
        Activity::new()
            .activity_type(ActivityType::Listening)
            .details(spec.details.as_str())
            .state(spec.state.as_str())
            .assets(
                Assets::new()
                    .large_image(spec.large_image.as_str())
                    .large_text(spec.large_text.as_str()),
            )
            .timestamps(Timestamps::new().start(spec.start_ms).end(spec.end_ms)),
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{demo, view};
    use plulistentogether_protocol::{Member, MemberStatus, Playback};

    const NOW: i64 = 1_800_000_000_000;

    fn view_of(mutate: impl FnOnce(&mut plulistentogether_protocol::SessionState)) -> Value {
        let mut state = demo::demo_state();
        mutate(&mut state);
        view::session_json(&state, demo::ME)
    }

    fn current(
        state: &mut plulistentogether_protocol::SessionState,
    ) -> &mut plulistentogether_protocol::QueueEntry {
        state
            .queue
            .iter_mut()
            .find(|e| e.id == demo::CURRENT)
            .unwrap()
    }

    #[test]
    fn activity_text_and_times() {
        let view = view_of(|s| {
            let e = current(s);
            e.track.title = "Tytuł".into();
            e.track.artists = vec!["Ala".into(), "Ola".into()];
            e.track.duration_ms = 200_000;
            e.track.artwork_url = Some("https://i.scdn.co/image/c".into());
        });
        let spec = activity_for(&view, demo::ME, Some(50_000), NOW).unwrap();
        assert_eq!(spec.details, "Tytuł");
        // The demo's other members are bob and cez; "ala" is me.
        assert_eq!(spec.state, "Ala, Ola · z bob, cez");
        assert_eq!(spec.large_image, "https://i.scdn.co/image/c");
        assert_eq!(spec.large_text, "PluListenTogether");
        assert_eq!(spec.start_ms, NOW - 50_000);
        assert_eq!(spec.end_ms, NOW - 50_000 + 200_000);
    }

    #[test]
    fn alone_state() {
        let view = view_of(|s| {
            s.members = vec![Member {
                id: demo::ME,
                nick: "ala".into(),
                status: MemberStatus::Ready,
            }];
            current(s).track.artists = vec!["Ala".into()];
        });
        let spec = activity_for(&view, demo::ME, Some(0), NOW).unwrap();
        assert_eq!(spec.state, "Ala · sam(a)");
    }

    #[test]
    fn paused_clears() {
        let paused = view_of(|s| {
            s.playback = Playback::Paused {
                entry: demo::CURRENT,
                position_ms: 1_000,
            }
        });
        assert_eq!(activity_for(&paused, demo::ME, None, NOW), None);
        let idle = view_of(|s| s.playback = Playback::Idle);
        assert_eq!(activity_for(&idle, demo::ME, None, NOW), None);
        assert_eq!(activity_for(&Value::Null, demo::ME, None, NOW), None);
    }

    #[test]
    fn long_title_truncated() {
        let view = view_of(|s| current(s).track.title = "ą".repeat(300));
        let spec = activity_for(&view, demo::ME, Some(0), NOW).unwrap();
        assert_eq!(spec.details.chars().count(), 128);
        assert!(spec.details.ends_with('…'));
        assert!(spec.state.chars().count() <= 128);
    }

    #[test]
    fn data_cover_uses_logo() {
        let view =
            view_of(|s| current(s).track.artwork_url = Some("data:image/png;base64,AAAA".into()));
        assert_eq!(
            activity_for(&view, demo::ME, Some(0), NOW)
                .unwrap()
                .large_image,
            "logo"
        );
        let none = view_of(|s| current(s).track.artwork_url = None);
        assert_eq!(
            activity_for(&none, demo::ME, Some(0), NOW)
                .unwrap()
                .large_image,
            "logo"
        );
    }

    #[test]
    fn retry_schedule() {
        let t0 = Instant::now();
        // Never failed, or succeeded since: no waiting.
        assert_eq!(next_attempt(None, t0), Duration::ZERO);
        // Just failed: the full 30 s; later, what is left; then nothing.
        assert_eq!(next_attempt(Some(t0), t0), Duration::from_secs(30));
        assert_eq!(
            next_attempt(Some(t0), t0 + Duration::from_secs(12)),
            Duration::from_secs(18)
        );
        assert_eq!(
            next_attempt(Some(t0), t0 + Duration::from_secs(31)),
            Duration::ZERO
        );
    }
}
