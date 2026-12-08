//! Playing Spotify tracks through librespot into our mixer.
//!
//! One `Player` per opened source, each with its own sink writing into its own
//! ring, so samples of two tracks never mix and preloading the next track is
//! just opening a second player.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use librespot_core::spotify_uri::SpotifyUri;
use librespot_playback::SAMPLE_RATE;
use librespot_playback::audio_backend::{Sink, SinkError, SinkResult};
use librespot_playback::config::{Bitrate, PlayerConfig};
use librespot_playback::convert::Converter;
use librespot_playback::decoder::AudioPacket;
use librespot_playback::mixer::NoOpVolume;
use librespot_playback::player::{Player, PlayerEvent};
use tokio::sync::oneshot;

use super::account::SpotifyAccount;
use crate::audio::PcmSource;
use crate::audio::ring::{self, RingProducer, RingSource};

const RING_SECONDS: usize = 2;
/// Enough audio buffered to hand the source to the mixer.
const READY_FRAMES: u64 = SAMPLE_RATE as u64 / 5;
const OPEN_TIMEOUT: Duration = Duration::from_secs(15);

/// Writes librespot's f64 samples into a ring as f32.
pub struct RingSink {
    producer: RingProducer,
    frames: Arc<AtomicU64>,
}

impl RingSink {
    pub fn new(producer: RingProducer) -> RingSink {
        RingSink {
            producer,
            frames: Arc::new(AtomicU64::new(0)),
        }
    }

    /// Frames written so far.
    fn frames_counter(&self) -> Arc<AtomicU64> {
        self.frames.clone()
    }
}

impl Sink for RingSink {
    fn write(&mut self, packet: AudioPacket, _converter: &mut Converter) -> SinkResult<()> {
        match packet {
            AudioPacket::Samples(samples) => {
                let f: Vec<f32> = samples.iter().map(|&s| s as f32).collect();
                if !self.producer.push_blocking(&f) {
                    return Err(SinkError::NotConnected(
                        "the mixer dropped the source".into(),
                    ));
                }
                self.frames
                    .fetch_add((f.len() / 2) as u64, Ordering::Relaxed);
                Ok(())
            }
            AudioPacket::Raw(_) => Err(SinkError::InvalidParams(
                "raw (passthrough) packets are not supported".into(),
            )),
        }
    }
}

/// The ring plus the player feeding it. Dropping it stops the player.
pub struct SpotifySource {
    // Declared first so it is dropped first: a player blocked in the sink on
    // a full ring then sees the abandoned consumer and can exit.
    ring: RingSource,
    player: Option<Arc<Player>>,
}

impl PcmSource for SpotifySource {
    fn sample_rate(&self) -> u32 {
        self.ring.sample_rate()
    }

    fn read(&mut self, out: &mut [f32]) -> usize {
        self.ring.read(out)
    }

    fn finished(&self) -> bool {
        self.ring.finished()
    }
}

impl Drop for SpotifySource {
    fn drop(&mut self) {
        if let Some(player) = self.player.take() {
            shut_down(player);
        }
    }
}

/// `Player`'s destructor joins its thread; do that off the (possibly audio)
/// thread that dropped the source.
fn shut_down(player: Arc<Player>) {
    player.stop();
    std::thread::spawn(move || drop(player));
}

#[derive(Clone)]
pub struct SpotifyPlayback {
    account: SpotifyAccount,
}

impl SpotifyPlayback {
    pub fn new(account: SpotifyAccount) -> SpotifyPlayback {
        SpotifyPlayback { account }
    }

    pub fn account(&self) -> &SpotifyAccount {
        &self.account
    }

    /// Frame 0 of the returned source is the track's position `start_ms`.
    pub async fn open(&self, track_id: &str, start_ms: u64) -> Result<Box<dyn PcmSource>, String> {
        if !self.account.has_saved_login() {
            return Err("zaloguj się do Spotify".into());
        }
        let uri = SpotifyUri::from_uri(&format!("spotify:track:{track_id}"))
            .map_err(|_| format!("nieprawidłowy identyfikator utworu Spotify: {track_id}"))?;
        let session = self.account.session().await.map_err(|e| {
            tracing::warn!("spotify session: {e:#}");
            "nie można połączyć ze Spotify".to_string()
        })?;

        let (producer, ring) = ring::channel(SAMPLE_RATE as usize * RING_SECONDS, SAMPLE_RATE);
        let finisher = producer.finisher();
        let sink = RingSink::new(producer);
        let frames = sink.frames_counter();
        let config = PlayerConfig {
            bitrate: Bitrate::Bitrate320,
            gapless: false,
            normalisation: true,
            ..PlayerConfig::default()
        };
        let player = Player::new(config, session, Box::new(NoOpVolume), move || {
            Box::new(sink)
        });
        // Subscribe before loading so no event is missed.
        let mut events = player.get_player_event_channel();
        player.load(uri, true, start_ms.min(u32::MAX as u64) as u32);

        let (ready_tx, ready_rx) = oneshot::channel::<Result<(), String>>();
        tokio::spawn(async move {
            let mut ready = Some(ready_tx);
            let mut settle = |r: Result<(), String>| {
                if let Some(tx) = ready.take() {
                    let _ = tx.send(r);
                }
            };
            let mut tick = tokio::time::interval(Duration::from_millis(20));
            loop {
                tokio::select! {
                    ev = events.recv() => match ev {
                        None => break,
                        // `Playing` comes before any audio is decoded; the
                        // source is ready only once 200 ms are buffered (tick
                        // below), so the mixer doesn't start on an empty ring.
                        Some(PlayerEvent::Unavailable { .. }) => {
                            settle(Err("utwór niedostępny na tym koncie Spotify".into()))
                        }
                        Some(PlayerEvent::EndOfTrack { .. }) => {
                            finisher.finish();
                            settle(Ok(()));
                        }
                        Some(_) => {}
                    },
                    _ = tick.tick() => {
                        if frames.load(Ordering::Relaxed) >= READY_FRAMES {
                            settle(Ok(()));
                        }
                    }
                }
            }
        });

        let source = SpotifySource {
            ring,
            player: Some(player),
        };
        match tokio::time::timeout(OPEN_TIMEOUT, ready_rx).await {
            Ok(Ok(Ok(()))) => Ok(Box::new(source)),
            Ok(Ok(Err(e))) => Err(e),
            Ok(Err(_)) => Err("Spotify przestał odpowiadać".into()),
            Err(_) => Err("Spotify nie odpowiada".into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use librespot_playback::audio_backend::Sink;

    fn conv() -> Converter {
        Converter::new(None)
    }

    #[test]
    fn ring_sink_converts_and_pushes() {
        let (p, mut s) = ring::channel(16, 44100);
        let mut sink = RingSink::new(p);
        sink.write(
            AudioPacket::Samples(vec![0.5, -0.5, 0.25, -0.25]),
            &mut conv(),
        )
        .unwrap();
        let mut out = [0.0f32; 8];
        assert_eq!(s.read(&mut out), 2);
        assert_eq!(&out[..4], &[0.5f32, -0.5, 0.25, -0.25]);
    }

    #[test]
    fn ring_sink_errors_when_consumer_dropped() {
        let (p, s) = ring::channel(16, 44100);
        let mut sink = RingSink::new(p);
        drop(s);
        let err = sink
            .write(AudioPacket::Samples(vec![0.0; 4]), &mut conv())
            .unwrap_err();
        assert!(matches!(err, SinkError::NotConnected(_)), "{err:?}");
    }

    #[test]
    fn ring_sink_rejects_raw() {
        let (p, _s) = ring::channel(16, 44100);
        let mut sink = RingSink::new(p);
        let err = sink
            .write(AudioPacket::Raw(vec![1, 2]), &mut conv())
            .unwrap_err();
        assert!(matches!(err, SinkError::InvalidParams(_)), "{err:?}");
    }

    #[tokio::test]
    async fn open_without_login_asks_to_log_in() {
        let dir = tempfile::tempdir().unwrap();
        let pb = SpotifyPlayback::new(SpotifyAccount::new(dir.path().join("spotify")));
        let err = pb.open("4uLU6hMCjMI75M1A2tKUQC", 0).await.err().unwrap();
        assert_eq!(err, "zaloguj się do Spotify");
    }

    fn live_playback() -> SpotifyPlayback {
        let dir = crate::paths::config_dir().unwrap().join("spotify");
        SpotifyPlayback::new(SpotifyAccount::new(dir))
    }

    /// Reads up to `secs` of audio, returning the interleaved samples.
    async fn read_for(src: &mut Box<dyn PcmSource>, secs: u64) -> Vec<f32> {
        let mut all = Vec::new();
        let mut buf = vec![0.0f32; 4096];
        let end = std::time::Instant::now() + std::time::Duration::from_secs(secs);
        while std::time::Instant::now() < end {
            let n = src.read(&mut buf);
            all.extend_from_slice(&buf[..n * 2]);
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        all
    }

    #[tokio::test]
    #[ignore = "needs a logged-in Spotify Premium account"]
    async fn live_plays_from_offset() {
        let pb = live_playback();
        let mut a = pb.open("4uLU6hMCjMI75M1A2tKUQC", 30_000).await.unwrap();
        let got = read_for(&mut a, 3).await;
        let nonzero = got.chunks(2).filter(|f| f[0] != 0.0 || f[1] != 0.0).count();
        assert!(nonzero > 100_000, "only {nonzero} non-zero frames");
        let mut b = pb.open("4uLU6hMCjMI75M1A2tKUQC", 0).await.unwrap();
        let from_start = read_for(&mut b, 1).await;
        assert!(got.len() >= 8192 && from_start.len() >= 8192);
        assert_ne!(
            &got[..8192],
            &from_start[..8192],
            "offset start equals track start"
        );
    }

    #[tokio::test]
    #[ignore = "needs a logged-in Spotify Premium account"]
    async fn live_unavailable_track_is_error() {
        let pb = live_playback();
        assert!(pb.open("0000000000000000000000", 0).await.is_err());
    }
}
