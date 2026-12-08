//! The interactive part: runs a session from the console.

use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, bail};
use plulistentogether_client_core::audio::PcmSource;
use plulistentogether_client_core::audio::mixer::Scheduled;
use plulistentogether_client_core::audio::output::{AudioSink, Output};
use plulistentogether_client_core::clock::LocalClock;
use plulistentogether_client_core::connection::{ConnStatus, Connection, JoinRequest};
use plulistentogether_client_core::engine::Engine;
use plulistentogether_client_core::settings::Settings;
use plulistentogether_client_core::sources::{ServerFiles, Sources};
use plulistentogether_client_core::spotify::SpotifyAccount;
use plulistentogether_client_core::spotify::links::{
    MAX_COLLECTION, SpotifyLink, expand, is_spotify_url, parse_spotify_link,
};
use plulistentogether_client_core::spotify::playback::SpotifyPlayback;
use plulistentogether_client_core::spotify::webapi;
use plulistentogether_client_core::{audio::file::MediaFetcher, logging, paths};
use plulistentogether_protocol::{Command, Notice, Playback, Prep, SessionState, Source, Track};
use tokio::io::{AsyncBufReadExt, BufReader};

use crate::commands::{COMMANDS, CliCmd, parse_line};

pub fn spotify_account() -> anyhow::Result<SpotifyAccount> {
    Ok(SpotifyAccount::new(paths::config_dir()?.join("spotify")))
}

/// `plt-cli spotify login|logout|whoami`, also usable inside a session.
pub async fn spotify_account_command(acc: &SpotifyAccount, cmd: &CliCmd) -> anyhow::Result<()> {
    match cmd {
        CliCmd::SpotifyLogin => {
            say("Otwieram przeglądarkę (dwie strony po kolei: odtwarzanie, potem wyszukiwanie)…");
            let name = acc.login_interactive().await?;
            say(format!("Zalogowano do Spotify jako {name}"));
        }
        CliCmd::SpotifyLogout => {
            acc.logout().await?;
            say("Wylogowano ze Spotify.");
        }
        CliCmd::SpotifyWhoami => say(spotify_line(acc)),
        _ => unreachable!("not a Spotify account command"),
    }
    Ok(())
}

fn spotify_line(acc: &SpotifyAccount) -> String {
    let account = match acc.username().filter(|_| acc.has_saved_login()) {
        Some(name) => format!("Spotify: {name}"),
        None if acc.has_saved_login() => "Spotify: zalogowany".to_string(),
        None => return "Spotify: niezalogowany".to_string(),
    };
    if acc.web().has_login() {
        account
    } else {
        format!("{account} (wyszukiwanie: zaloguj się ponownie)")
    }
}

pub fn devices() -> anyhow::Result<()> {
    let names = Output::device_names();
    if names.is_empty() {
        println!("No output devices found.");
    }
    for n in names {
        println!("{n}");
    }
    Ok(())
}

/// A sine wave, 0.3 amplitude, stereo.
struct Tone {
    rate: u32,
    played: usize,
    total: usize,
}

impl PcmSource for Tone {
    fn sample_rate(&self) -> u32 {
        self.rate
    }
    fn read(&mut self, out: &mut [f32]) -> usize {
        let n = (out.len() / 2).min(self.total - self.played);
        for i in 0..n {
            let t = (self.played + i) as f32 / self.rate as f32;
            let v = 0.3 * (2.0 * std::f32::consts::PI * 440.0 * t).sin();
            out[2 * i] = v;
            out[2 * i + 1] = v;
        }
        self.played += n;
        n
    }
    fn finished(&self) -> bool {
        self.played >= self.total
    }
}

pub async fn tone(device: Option<String>) -> anyhow::Result<()> {
    let settings = Settings::load(&paths::settings_file()?)?;
    let device = device.or(settings.output_device.clone());
    let clock = LocalClock::new();
    let out = Output::open(device.as_deref(), 0, clock)?;
    out.set_volume(settings.volume.min(0.5));
    println!(
        "Playing 440 Hz for 2 s on {} ({} Hz)",
        out.device_name(),
        out.sample_rate()
    );
    out.schedule_current(Scheduled {
        id: 0,
        source: Box::new(Tone {
            rate: out.sample_rate(),
            played: 0,
            total: out.sample_rate() as usize * 2,
        }),
        start_ns: clock.now_ns() + 100_000_000,
    });
    tokio::time::sleep(Duration::from_millis(2300)).await;
    Ok(())
}

fn say(s: impl AsRef<str>) {
    println!("{}", s.as_ref());
}

fn artists(t: &Track) -> String {
    if t.artists.is_empty() {
        t.title.clone()
    } else {
        format!("{} - {}", t.artists.join(", "), t.title)
    }
}

fn mmss(ms: u64) -> String {
    let s = ms / 1000;
    format!("{}:{:02}", s / 60, s % 60)
}

fn notice_text(n: &Notice) -> String {
    match n {
        Notice::CannotPlay {
            nick,
            title,
            reason,
        } => format!("{nick} nie może odtworzyć „{title}”: {reason}"),
        Notice::DownloadFailed { title, reason } => {
            format!("Nie udało się pobrać „{title}”: {reason}")
        }
        Notice::Truncated { added, total } => format!("Dodano pierwsze {added} z {total}"),
    }
}

fn status_text(s: &ConnStatus) -> String {
    match s {
        ConnStatus::Connecting => "Łączenie…".into(),
        ConnStatus::Connected => "Połączono".into(),
        ConnStatus::Reconnecting {
            attempt,
            last_error,
        } => format!("Rozłączono ({last_error}); ponawiam, próba {attempt}"),
        ConnStatus::Failed(e) => format!("Połączenie nieudane: {:?}: {}", e.code, e.message),
    }
}

fn current_entry(state: &SessionState) -> Option<u64> {
    match state.playback {
        Playback::Playing { entry, .. }
        | Playback::Paused { entry, .. }
        | Playback::Waiting { entry, .. } => Some(entry),
        Playback::Idle => None,
    }
}

fn print_queue(state: &SessionState) {
    if state.queue.is_empty() {
        say("The queue is empty.");
    }
    let now = current_entry(state);
    for (i, e) in state.queue.iter().enumerate() {
        let mark = if Some(e.id) == now { "▶" } else { " " };
        let prep = match &e.prep {
            Prep::Ready => "ready".to_string(),
            Prep::Preparing { progress: Some(p) } => format!("downloading {:.0}%", p * 100.0),
            Prep::Preparing { progress: None } => "downloading".into(),
            Prep::Failed { reason } => format!("failed: {reason}"),
        };
        say(format!(
            "{mark} {:>2}. {} [{}] ({}) added by {}",
            i + 1,
            artists(&e.track),
            mmss(e.track.duration_ms),
            prep,
            e.added_by
        ));
    }
    let members: Vec<String> = state
        .members
        .iter()
        .map(|m| format!("{} ({:?})", m.nick, m.status))
        .collect();
    say(format!("Members: {}", members.join(", ")));
}

pub async fn session(
    server: Option<String>,
    key: Option<String>,
    nick: Option<String>,
    create: bool,
    name: String,
    password: String,
) -> anyhow::Result<()> {
    let settings_path = paths::settings_file()?;
    let mut settings = Settings::load(&settings_path)?;
    let mut changed = false;
    for (arg, field) in [
        (server, &mut settings.server_url),
        (key, &mut settings.server_key),
        (nick, &mut settings.nick),
    ] {
        if let Some(v) = arg {
            *field = v;
            changed = true;
        }
    }
    if changed {
        settings.save(&settings_path)?;
    }
    if settings.server_url.is_empty() {
        bail!("no server: pass --server wss://host/ws");
    }
    if settings.nick.is_empty() {
        bail!("no nick: pass --nick NAME");
    }
    let join = if create {
        if settings.server_key.is_empty() {
            bail!("no server key: pass --key KEY to create a session");
        }
        JoinRequest::Create {
            server_key: settings.server_key.clone(),
            name,
            password,
            nick: settings.nick.clone(),
        }
    } else {
        JoinRequest::Join {
            name,
            password,
            nick: settings.nick.clone(),
        }
    };

    let _log_guard = logging::init(&paths::log_dir()?)?;
    let clock = LocalClock::new();
    let conn = Connection::start(settings.server_url.clone(), join, clock);
    let out = Arc::new(
        Output::open(settings.output_device.as_deref(), 0, clock)
            .context("opening the audio output")?,
    );
    let device = out.device_name();
    out.set_offset_ms(settings.latency_offset_for(&device));
    out.set_volume(settings.volume);
    let sink: Arc<dyn AudioSink> = out.clone();
    let fetcher = MediaFetcher::new(&settings.server_url)?;
    let spotify = spotify_account()?;
    let sources = Sources::new(
        ServerFiles::new(fetcher, conn.clone()),
        SpotifyPlayback::new(spotify.clone()),
    );
    let engine = Engine::start(conn.clone(), sink.clone(), Arc::new(sources), clock);
    say(format!(
        "Output: {device} at {} Hz. Type `help` for commands.",
        out.sample_rate()
    ));

    // Background reporting.
    let mut status_rx = conn.status();
    tokio::spawn(async move {
        loop {
            say(status_text(&status_rx.borrow_and_update()));
            if status_rx.changed().await.is_err() {
                return;
            }
        }
    });
    let mut notices = conn.notices();
    tokio::spawn(async move {
        while let Ok(n) = notices.recv().await {
            say(notice_text(&n));
        }
    });
    let mut session_rx = conn.session();
    tokio::spawn(async move {
        let mut shown: Option<(u64, bool)> = None;
        loop {
            if session_rx.changed().await.is_err() {
                return;
            }
            let state = session_rx.borrow_and_update().clone();
            let Some(state) = state else { continue };
            let now = match state.playback {
                Playback::Playing { entry, .. } => Some((entry, true)),
                Playback::Paused { entry, .. } | Playback::Waiting { entry, .. } => {
                    Some((entry, false))
                }
                Playback::Idle => None,
            };
            if now == shown {
                continue;
            }
            shown = now;
            match (now, &state.playback) {
                (Some((id, true)), _) => {
                    if let Some(e) = state.queue.iter().find(|e| e.id == id) {
                        say(format!("▶ {}", artists(&e.track)));
                    }
                }
                (Some((_, false)), Playback::Waiting { .. }) => say("… waiting for the download"),
                (Some((_, false)), _) => say("⏸ paused"),
                (None, _) => say("■ nothing playing"),
            }
        }
    });
    let device_out = out.clone();
    tokio::spawn(async move {
        let mut warned = false;
        loop {
            tokio::time::sleep(Duration::from_secs(2)).await;
            if device_out.device_lost() && !warned {
                warned = true;
                say("The audio device was lost; restart plt-cli.");
            }
        }
    });

    let mut last_results: Vec<Track> = Vec::new();
    let mut lines = BufReader::new(tokio::io::stdin()).lines();
    loop {
        let line = tokio::select! {
            l = lines.next_line() => match l? {
                Some(l) => l,
                None => break,
            },
            _ = tokio::signal::ctrl_c() => break,
        };
        if line.trim().is_empty() {
            continue;
        }
        let cmd = match parse_line(&line) {
            Ok(c) => c,
            Err(e) => {
                say(e);
                continue;
            }
        };
        if cmd == CliCmd::Quit {
            break;
        }
        if let Err(e) = run_command(
            cmd,
            &conn,
            &sink,
            &out,
            &mut settings,
            &settings_path,
            &mut last_results,
            &spotify,
        )
        .await
        {
            say(format!("Error: {e}"));
        }
    }
    conn.close();
    engine.stop();
    Ok(())
}

#[allow(clippy::too_many_arguments)] // plain REPL state, not worth a struct yet
async fn run_command(
    cmd: CliCmd,
    conn: &Connection,
    sink: &Arc<dyn AudioSink>,
    out: &Arc<Output>,
    settings: &mut Settings,
    settings_path: &std::path::Path,
    last_results: &mut Vec<Track>,
    spotify: &SpotifyAccount,
) -> anyhow::Result<()> {
    let current = || {
        conn.session()
            .borrow()
            .as_ref()
            .and_then(current_entry)
            .ok_or_else(|| anyhow::anyhow!("nothing is playing"))
    };
    let send = |c: Command| async move {
        conn.command(c)
            .await
            .map_err(|e| anyhow::anyhow!("{}", e.message))
    };
    match cmd {
        CliCmd::Search { source, query } => {
            let tracks = if source == Source::Spotify {
                webapi::search(spotify, &webapi::http_client()?, &query, 10).await?
            } else {
                conn.search(source, query)
                    .await
                    .map_err(|e| anyhow::anyhow!("{}", e.message))?
            };
            if tracks.is_empty() {
                say("No results.");
            }
            for (i, t) in tracks.iter().enumerate() {
                say(format!(
                    "{:>2}. {} [{}]",
                    i + 1,
                    artists(t),
                    mmss(t.duration_ms)
                ));
            }
            *last_results = tracks;
        }
        CliCmd::Add(nums) => {
            let mut tracks = Vec::new();
            for n in nums {
                match last_results.get(n - 1) {
                    Some(t) => tracks.push(t.clone()),
                    None => bail!("no result number {n}"),
                }
            }
            send(Command::Add {
                tracks,
                next: false,
            })
            .await?;
        }
        CliCmd::Url(url) => {
            let (tracks, truncated) = if is_spotify_url(&url) {
                // Spotify links are expanded here, with the user's own login.
                let link: SpotifyLink = parse_spotify_link(&url).ok_or_else(|| {
                    anyhow::anyhow!(
                        "nieobsługiwany link Spotify; dla spotify.link otwórz link w \
                         przeglądarce i wklej pełny adres (utwór, album lub playlista)"
                    )
                })?;
                expand(spotify, &link, MAX_COLLECTION).await?
            } else {
                conn.resolve(url)
                    .await
                    .map_err(|e| anyhow::anyhow!("{}", e.message))?
            };
            let n = tracks.len();
            send(Command::Add {
                tracks,
                next: false,
            })
            .await?;
            say(if truncated {
                format!("Added {n} tracks (pierwsze 100)")
            } else {
                format!("Added {n} track(s)")
            });
        }
        CliCmd::Play => send(Command::Play).await?,
        CliCmd::Pause => send(Command::Pause).await?,
        CliCmd::Skip => send(Command::Skip { from: current()? }).await?,
        CliCmd::Prev => send(Command::Previous { from: current()? }).await?,
        CliCmd::Seek(s) => {
            send(Command::Seek {
                position_ms: s * 1000,
            })
            .await?
        }
        CliCmd::Queue => match conn.session().borrow().as_ref() {
            Some(state) => print_queue(state),
            None => say("Not in a session."),
        },
        CliCmd::SpotifyLogin | CliCmd::SpotifyLogout | CliCmd::SpotifyWhoami => {
            spotify_account_command(spotify, &cmd).await?
        }
        CliCmd::Status => {
            say(spotify_line(spotify));
            let st = conn.status().borrow().clone();
            say(format!("connection: {}", status_text(&st)));
            {
                let sync = conn.clock_sync();
                let sync = sync.lock().unwrap();
                match sync.rtt_ms() {
                    Some(rtt) => say(format!("clock: rtt_ms={rtt:.1} samples={}", sync.samples())),
                    None => say("clock: no samples yet"),
                }
            }
            let m = sink.stats();
            let device = out.device_name();
            say(format!(
                "device: {device} offset_ms={} volume={:.0}",
                settings.latency_offset_for(&device),
                settings.volume * 100.0
            ));
            say(format!(
                "audio: playing_id={:?} drift_ms={:.2} ratio={:.5} hard_corrections={} underrun_frames={}",
                m.playing_id, m.drift_ms, m.ratio, m.hard_corrections, m.underrun_frames
            ));
        }
        CliCmd::Offset(ms) => {
            let device = out.device_name();
            sink.set_offset_ms(ms);
            settings.latency_offsets_ms.insert(device.clone(), ms);
            settings.save(settings_path)?;
            say(format!("Offset for {device}: {ms} ms"));
        }
        CliCmd::Volume(v) => {
            settings.volume = v as f32 / 100.0;
            sink.set_volume(settings.volume);
            settings.save(settings_path)?;
        }
        CliCmd::Logs => {
            let dest = std::env::current_dir()?;
            let path = logging::export(&paths::log_dir()?, &dest)?;
            say(format!("Logs exported to {}", path.display()));
        }
        CliCmd::Help => say(format!("Commands: {COMMANDS}")),
        CliCmd::Quit => {}
    }
    Ok(())
}
