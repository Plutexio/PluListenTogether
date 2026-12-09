//! One running session on the client: connection, audio output, engine and
//! sources. Shared by `plt-cli` and the app.

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use anyhow::Context;
use plulistentogether_protocol::{Command, Playback, Source, Track};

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

pub struct ListenClient {
    conn: Connection,
    clock: LocalClock,
    sink: Arc<dyn AudioSink>,
    /// The real output, when there is one (not with a test sink).
    output: Option<Arc<Output>>,
    device: String,
    volume: AtomicU32,
    factory: Arc<dyn SourceFactory>,
    engine: Engine,
    spotify: SpotifyAccount,
    http: reqwest::Client,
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
        Ok(ListenClient {
            conn,
            clock,
            sink,
            output,
            device,
            volume: AtomicU32::new(settings.volume.to_bits()),
            factory,
            engine,
            spotify,
            http: webapi::http_client()?,
        })
    }

    pub fn connection(&self) -> &Connection {
        &self.conn
    }

    pub fn clock(&self) -> LocalClock {
        self.clock
    }

    pub fn stats(&self) -> MixerStats {
        self.sink.stats()
    }

    pub fn device_name(&self) -> String {
        self.device.clone()
    }

    pub fn sample_rate(&self) -> u32 {
        self.sink.sample_rate()
    }

    /// The audio device was unplugged or failed.
    pub fn device_lost(&self) -> bool {
        self.output.as_ref().is_some_and(|o| o.device_lost())
    }

    pub fn set_volume(&self, v: f32) {
        self.volume.store(v.to_bits(), Ordering::Relaxed);
        self.sink.set_volume(v);
    }

    /// Evens out YouTube/SoundCloud loudness (on) or plays them as they are.
    /// Takes effect on the playing track with a smooth ramp.
    pub fn set_normalize(&self, on: bool) {
        self.factory.set_normalize(on);
    }

    pub fn set_offset_ms(&self, ms: i32) {
        self.sink.set_offset_ms(ms);
    }

    /// Switches to another output device (or the default for `None`). The
    /// engine reopens the current track at the current position, so the
    /// session continues. On failure the old device stays in use. Blocks while
    /// the device opens; call it from a blocking context.
    pub fn reopen_output(&mut self, device: Option<&str>, offset_ms: i32) -> anyhow::Result<()> {
        let out = Arc::new(
            Output::open(device, offset_ms, self.clock)
                .context("Nie można otworzyć urządzenia audio")?,
        );
        out.set_volume(f32::from_bits(self.volume.load(Ordering::Relaxed)));
        self.engine.stop();
        let sink: Arc<dyn AudioSink> = out.clone();
        self.engine = Engine::start(
            self.conn.clone(),
            sink.clone(),
            self.factory.clone(),
            self.clock,
        );
        self.device = out.device_name();
        self.sink = sink;
        self.output = Some(out);
        Ok(())
    }

    pub async fn command(&self, cmd: Command) -> Result<(), String> {
        self.conn.command(cmd).await.map_err(|e| error_text(&e))
    }

    pub async fn search(&self, source: Source, query: &str) -> Result<Vec<Track>, String> {
        if source == Source::Spotify {
            webapi::search(&self.spotify, &self.http, query, 20)
                .await
                .map_err(|e| format!("{e:#}"))
        } else {
            self.conn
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
            self.conn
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
        position_ms(&self.conn, self.clock)
    }

    /// Stops the sound and closes the connection.
    pub fn close(self) {
        self.engine.stop();
        self.conn.close();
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
