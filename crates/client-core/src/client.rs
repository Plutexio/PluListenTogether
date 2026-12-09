//! One running session on the client: connection, audio output, engine and
//! sources. Shared by `plt-cli` and the app.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::Context;
use plulistentogether_protocol::{Command, Playback, Source, Track};

use crate::DEVICE_POLL_MS;
use crate::audio::devices::{DeviceChoice, decide, should_act};
use crate::audio::file::MediaFetcher;
use crate::audio::mixer::MixerStats;
use crate::audio::output::{AudioSink, Output};
use crate::clock::LocalClock;
use crate::connection::{Connection, JoinRequest};
use crate::engine::Engine;
use crate::settings::Settings;
use crate::sources::{ServerFiles, SourceFactory, Sources};
use crate::spotify::SpotifyAccount;
use crate::spotify::links::{MAX_COLLECTION, expand, is_spotify_url, parse_spotify_link};
use crate::spotify::playback::SpotifyPlayback;
use crate::spotify::webapi;
use crate::text::error_text;

/// Something the client did on its own that the UI may want to show.
#[derive(Debug, Clone, PartialEq)]
pub enum ClientEvent {
    /// The sound moved to another output device. `fallback` is set when the
    /// device the user selected is not available and the default is used.
    DeviceChanged { name: String, fallback: bool },
}

/// The audio output and everything that depends on it; replaced as a whole
/// when the device changes.
struct Audio {
    sink: Arc<dyn AudioSink>,
    /// The real output, when there is one (not with a test sink).
    output: Option<Arc<Output>>,
    device: String,
    engine: Engine,
    /// On the default device only because the selected one is unavailable.
    fallback: bool,
}

/// State shared with the device-watching task.
struct Shared {
    conn: Connection,
    clock: LocalClock,
    factory: Arc<dyn SourceFactory>,
    audio: Mutex<Audio>,
    volume: AtomicU32,
    /// The user's choice; `None` follows the system default.
    selected: Mutex<Option<String>>,
    offsets: Mutex<BTreeMap<String, i32>>,
}

impl Shared {
    fn audio(&self) -> std::sync::MutexGuard<'_, Audio> {
        self.audio.lock().unwrap()
    }

    /// Opens `device` (blocking) and moves engine and sound to it. On failure
    /// the old device stays in use.
    fn switch(&self, device: Option<&str>, fallback: bool) -> anyhow::Result<String> {
        let name_for_offset = device.map(str::to_owned);
        let offset = name_for_offset
            .as_deref()
            .map(|d| self.offsets.lock().unwrap().get(d).copied().unwrap_or(0))
            .unwrap_or(0);
        let out = Arc::new(
            Output::open(device, offset, self.clock)
                .context("Nie można otworzyć urządzenia audio")?,
        );
        out.set_volume(f32::from_bits(self.volume.load(Ordering::Relaxed)));
        // The default device's real name is only known now.
        let name = out.device_name();
        out.set_offset_ms(
            self.offsets
                .lock()
                .unwrap()
                .get(&name)
                .copied()
                .unwrap_or(0),
        );
        let sink: Arc<dyn AudioSink> = out.clone();
        let engine = Engine::start(
            self.conn.clone(),
            sink.clone(),
            self.factory.clone(),
            self.clock,
        );
        let mut audio = self.audio();
        audio.engine.stop();
        *audio = Audio {
            sink,
            output: Some(out),
            device: name.clone(),
            engine,
            fallback,
        };
        Ok(name)
    }
}

pub struct ListenClient {
    shared: Arc<Shared>,
    spotify: SpotifyAccount,
    http: reqwest::Client,
    events: tokio::sync::broadcast::Sender<ClientEvent>,
    watcher: Option<tokio::task::JoinHandle<()>>,
}

/// Every `DEVICE_POLL_MS`: lets [`decide`] say whether to switch devices.
async fn watch_devices(shared: Arc<Shared>, events: tokio::sync::broadcast::Sender<ClientEvent>) {
    let mut last_switch: Option<Instant> = None;
    loop {
        tokio::time::sleep(Duration::from_millis(DEVICE_POLL_MS)).await;
        if !should_act(last_switch, Instant::now()) {
            continue;
        }
        let (available, default) =
            tokio::task::spawn_blocking(|| (Output::device_names(), Output::default_device_name()))
                .await
                .unwrap_or_default();
        let selected = shared.selected.lock().unwrap().clone();
        let (current, fallback, lost) = {
            let a = shared.audio();
            (
                a.device.clone(),
                a.fallback,
                a.output.as_ref().is_some_and(|o| o.device_lost()),
            )
        };
        let Some(DeviceChoice::Open(device)) = decide(
            selected.as_deref(),
            &current,
            fallback,
            lost,
            &available,
            default.as_deref(),
        ) else {
            continue;
        };
        // Also after a failure: do not hammer a device that cannot be opened.
        last_switch = Some(Instant::now());
        let now_fallback = selected.is_some() && device.is_none();
        let s = shared.clone();
        match tokio::task::spawn_blocking(move || s.switch(device.as_deref(), now_fallback)).await {
            Ok(Ok(name)) => {
                tracing::info!("audio device is now {name:?} (fallback: {now_fallback})");
                let _ = events.send(ClientEvent::DeviceChanged {
                    name,
                    fallback: now_fallback,
                });
            }
            Ok(Err(e)) => tracing::warn!("cannot switch the audio device: {e:#}"),
            Err(e) => tracing::warn!("device switch task failed: {e}"),
        }
    }
}

fn factory(
    settings: &Settings,
    conn: &Connection,
    spotify: &SpotifyAccount,
) -> anyhow::Result<Arc<dyn SourceFactory>> {
    let fetcher = MediaFetcher::new(&settings.server_url)?;
    Ok(Arc::new(Sources::new(
        ServerFiles::new(fetcher, conn.clone()),
        SpotifyPlayback::new(spotify.clone()),
    )))
}

impl ListenClient {
    /// Connects and opens the audio device from `settings`. Must run inside a
    /// tokio runtime (it spawns the connection and engine tasks).
    pub async fn start(
        settings: &Settings,
        join: JoinRequest,
        spotify: SpotifyAccount,
    ) -> anyhow::Result<ListenClient> {
        // Open the device first so a failure does not leave a connection behind.
        let clock = LocalClock::new();
        let out = Output::open(settings.output_device.as_deref(), 0, clock)
            .map_err(|e| anyhow::anyhow!("Nie można otworzyć urządzenia audio: {e:#}"))?;
        let out = Arc::new(out);
        let device = out.device_name();
        out.set_offset_ms(settings.latency_offset_for(&device));
        let sink: Arc<dyn AudioSink> = out.clone();
        Self::assemble(settings, join, spotify, clock, sink, Some(out), device)
    }

    /// Like [`ListenClient::start`] with a caller-provided sink.
    #[cfg(any(test, feature = "test-util"))]
    pub async fn start_with_sink(
        settings: &Settings,
        join: JoinRequest,
        spotify: SpotifyAccount,
        sink: Arc<dyn AudioSink>,
    ) -> anyhow::Result<ListenClient> {
        Self::assemble(
            settings,
            join,
            spotify,
            LocalClock::new(),
            sink,
            None,
            "test".into(),
        )
    }

    fn assemble(
        settings: &Settings,
        join: JoinRequest,
        spotify: SpotifyAccount,
        clock: LocalClock,
        sink: Arc<dyn AudioSink>,
        output: Option<Arc<Output>>,
        device: String,
    ) -> anyhow::Result<ListenClient> {
        sink.set_volume(settings.volume);
        let conn = Connection::start(settings.server_url.clone(), join, clock);
        let factory = factory(settings, &conn, &spotify)?;
        factory.set_normalize(settings.normalize_volume);
        let engine = Engine::start(conn.clone(), sink.clone(), factory.clone(), clock);
        let real_output = output.is_some();
        let shared = Arc::new(Shared {
            conn,
            clock,
            factory,
            audio: Mutex::new(Audio {
                sink,
                output,
                device,
                engine,
                fallback: false,
            }),
            volume: AtomicU32::new(settings.volume.to_bits()),
            selected: Mutex::new(settings.output_device.clone()),
            offsets: Mutex::new(settings.latency_offsets_ms.clone()),
        });
        let (events, _) = tokio::sync::broadcast::channel(16);
        // Only a real sound card has devices to watch.
        let watcher =
            real_output.then(|| tokio::spawn(watch_devices(shared.clone(), events.clone())));
        Ok(ListenClient {
            shared,
            spotify,
            http: webapi::http_client()?,
            events,
            watcher,
        })
    }

    pub fn connection(&self) -> &Connection {
        &self.shared.conn
    }

    pub fn clock(&self) -> LocalClock {
        self.shared.clock
    }

    pub fn stats(&self) -> MixerStats {
        self.shared.audio().sink.stats()
    }

    pub fn device_name(&self) -> String {
        self.shared.audio().device.clone()
    }

    pub fn sample_rate(&self) -> u32 {
        self.shared.audio().sink.sample_rate()
    }

    /// The audio device was unplugged or failed (and has not been replaced
    /// yet; the client switches on its own within a few seconds).
    pub fn device_lost(&self) -> bool {
        self.shared
            .audio()
            .output
            .as_ref()
            .is_some_and(|o| o.device_lost())
    }

    /// Events the client produces by itself, such as switching devices.
    pub fn events(&self) -> tokio::sync::broadcast::Receiver<ClientEvent> {
        self.events.subscribe()
    }

    pub fn set_volume(&self, v: f32) {
        self.shared.volume.store(v.to_bits(), Ordering::Relaxed);
        self.shared.audio().sink.set_volume(v);
    }

    /// Evens out YouTube/SoundCloud loudness (on) or plays them as they are.
    /// Takes effect on the playing track with a smooth ramp.
    pub fn set_normalize(&self, on: bool) {
        self.shared.factory.set_normalize(on);
    }

    /// Sets the extra delay for the device in use (and remembers it for when
    /// the sound moves away and back).
    pub fn set_offset_ms(&self, ms: i32) {
        let audio = self.shared.audio();
        self.shared
            .offsets
            .lock()
            .unwrap()
            .insert(audio.device.clone(), ms);
        audio.sink.set_offset_ms(ms);
    }

    /// The user picks an output device (`None`: follow the system default).
    /// The engine reopens the current track at the current position, so the
    /// session continues. On failure the old device and choice stay. Blocks
    /// while the device opens; call it from a blocking context. The offsets
    /// come from the settings given at start and from `set_offset_ms`.
    pub fn reopen_output(&self, device: Option<&str>) -> anyhow::Result<()> {
        self.shared.switch(device, false)?;
        *self.shared.selected.lock().unwrap() = device.map(str::to_owned);
        Ok(())
    }

    pub async fn command(&self, cmd: Command) -> Result<(), String> {
        self.shared
            .conn
            .command(cmd)
            .await
            .map_err(|e| error_text(&e))
    }

    pub async fn search(&self, source: Source, query: &str) -> Result<Vec<Track>, String> {
        if source == Source::Spotify {
            webapi::search(&self.spotify, &self.http, query, webapi::SEARCH_LIMIT_MAX)
                .await
                .map_err(|e| format!("{e:#}"))
        } else {
            self.shared
                .conn
                .search(source, query.to_owned())
                .await
                .map_err(|e| error_text(&e))
        }
    }

    /// Adds a track, album or playlist link. Returns how many tracks were
    /// added and whether the list was cut short.
    pub async fn add_link(&self, url: &str, next: bool) -> Result<(usize, bool), String> {
        let url = url.trim();
        let (tracks, truncated) = if is_spotify_url(url) {
            let link = parse_spotify_link(url).ok_or_else(|| "Nieobsługiwany link.".to_string())?;
            expand(&self.spotify, &link, MAX_COLLECTION)
                .await
                .map_err(|e| format!("{e:#}"))?
        } else {
            self.shared
                .conn
                .resolve(url.to_owned())
                .await
                .map_err(|e| error_text(&e))?
        };
        let n = tracks.len();
        self.command(Command::Add { tracks, next }).await?;
        Ok((n, truncated))
    }

    /// See [`position_ms`].
    pub fn position_ms(&self) -> Option<u64> {
        position_ms(&self.shared.conn, self.shared.clock)
    }

    /// Stops the sound and closes the connection.
    pub fn close(self) {
        if let Some(w) = &self.watcher {
            w.abort();
        }
        self.shared.audio().engine.stop();
        self.shared.conn.close();
    }
}

impl Drop for ListenClient {
    fn drop(&mut self) {
        if let Some(w) = &self.watcher {
            w.abort();
        }
    }
}

/// Position of the current track by the server's clock; frozen while paused
/// or waiting, `None` when nothing is loaded.
pub fn position_ms(conn: &Connection, clock: LocalClock) -> Option<u64> {
    let state = conn.session().borrow().clone()?;
    let (entry, pos) = match state.playback {
        Playback::Idle => return None,
        Playback::Paused { entry, position_ms } | Playback::Waiting { entry, position_ms } => {
            (entry, position_ms)
        }
        Playback::Playing { entry, anchor } => {
            let now = conn
                .clock_sync()
                .lock()
                .unwrap()
                .to_server_ms(clock.now_ns())?;
            (entry, (now - anchor as f64).max(0.0) as u64)
        }
    };
    let duration = state
        .queue
        .iter()
        .find(|e| e.id == entry)
        .map(|e| e.track.duration_ms)?;
    Some(pos.min(duration))
}
