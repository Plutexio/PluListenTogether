//! Playing files the server downloaded (YouTube/SoundCloud): fetching them
//! from `/media` and decoding them with symphonia.

use std::collections::VecDeque;
use std::io::Cursor;
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, anyhow, bail};
use plulistentogether_protocol::{Source, TrackRef};
use symphonia::core::audio::GenericAudioBufferRef;
use symphonia::core::codecs::audio::{AudioDecoder, AudioDecoderOptions};
use symphonia::core::errors::Error as SymError;
use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::{FormatOptions, FormatReader, SeekMode, SeekTo, TrackType};
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;
use symphonia::core::units::Time;

use super::ring::{self, RingSource};
use crate::USER_AGENT;
use crate::connection::install_crypto_provider;

/// The current file, the next `PREFETCH_AHEAD` ones and one spare.
const CACHE_FILES: usize = 5;
/// Decoded audio kept ready for the mixer.
const RING_SECONDS: usize = 2;
/// `decode_from` returns once this much is decoded (or the file ended).
const PREBUFFER_MS: u64 = 200;
const READY_TIMEOUT: Duration = Duration::from_secs(20);
/// The largest file taken from the server. The server downloads at most
/// 200 MB of source audio, so this only guards against a hostile server.
pub const MAX_MEDIA_BYTES: u64 = 400 * 1024 * 1024;

/// Downloads files from the server's `/media` endpoint and keeps the last few
/// in memory, so a seek does not download the file again.
pub struct MediaFetcher {
    base: String,
    client: reqwest::Client,
    max_bytes: u64,
    cache: Mutex<VecDeque<(TrackRef, Arc<[u8]>)>>,
}

fn http_base(ws_url: &str) -> anyhow::Result<String> {
    let url = url::Url::parse(ws_url).context("bad server url")?;
    let scheme = match url.scheme() {
        "wss" | "https" => "https",
        "ws" | "http" => "http",
        other => bail!("unsupported url scheme {other:?}"),
    };
    let host = url.host_str().context("server url has no host")?;
    Ok(match url.port() {
        Some(port) => format!("{scheme}://{host}:{port}"),
        None => format!("{scheme}://{host}"),
    })
}

fn source_name(s: Source) -> &'static str {
    match s {
        Source::Spotify => "spotify",
        Source::Youtube => "youtube",
        Source::Soundcloud => "soundcloud",
    }
}

impl MediaFetcher {
    /// `wss://h/ws` gives `https://h`, `ws://` gives `http://`.
    pub fn new(server_ws_url: &str) -> anyhow::Result<MediaFetcher> {
        install_crypto_provider();
        let client = reqwest::Client::builder()
            .user_agent(USER_AGENT)
            .timeout(Duration::from_secs(120))
            .build()?;
        Ok(MediaFetcher {
            base: http_base(server_ws_url)?,
            client,
            max_bytes: MAX_MEDIA_BYTES,
            cache: Mutex::new(VecDeque::new()),
        })
    }

    /// Lowers the size limit (for tests).
    pub fn with_max_bytes(mut self, max_bytes: u64) -> MediaFetcher {
        self.max_bytes = max_bytes;
        self
    }

    pub async fn fetch(&self, token: &str, track: &TrackRef) -> anyhow::Result<Arc<[u8]>> {
        {
            let mut cache = self.cache.lock().unwrap();
            if let Some(i) = cache.iter().position(|(t, _)| t == track) {
                let hit = cache.remove(i).expect("just found");
                let bytes = hit.1.clone();
                cache.push_back(hit);
                return Ok(bytes);
            }
        }
        let mut response = self
            .client
            .get(format!("{}/media", self.base))
            .query(&[("source", source_name(track.source)), ("id", &track.id)])
            .bearer_auth(token)
            .send()
            .await
            .context("requesting the file")?;
        let status = response.status();
        if !status.is_success() {
            bail!("the server answered {status}");
        }
        // Refuse by the announced size, and by what actually arrives (the
        // header may be missing or lie).
        let too_big = || anyhow!("the file is larger than {} MB", self.max_bytes >> 20);
        if response
            .content_length()
            .is_some_and(|n| n > self.max_bytes)
        {
            return Err(too_big());
        }
        let mut body = Vec::with_capacity(
            response
                .content_length()
                .map_or(0, |n| n.min(self.max_bytes) as usize),
        );
        while let Some(chunk) = response.chunk().await.context("downloading the file")? {
            if (body.len() + chunk.len()) as u64 > self.max_bytes {
                return Err(too_big());
            }
            body.extend_from_slice(&chunk);
        }
        let bytes: Arc<[u8]> = body.into();
        let mut cache = self.cache.lock().unwrap();
        cache.push_back((track.clone(), bytes.clone()));
        while cache.len() > CACHE_FILES {
            cache.pop_front();
        }
        Ok(bytes)
    }
}

/// Opens the file and starts a thread decoding it into the returned source.
/// `start_ms` is where the first frame of the source is in the track.
/// Returns once about 200 ms are decoded or the file ended; errors (unknown
/// format, ...) come back as `Err`. Blocking: call from a blocking thread.
pub fn decode_from(bytes: Arc<[u8]>, start_ms: u64) -> anyhow::Result<RingSource> {
    let mss = MediaSourceStream::new(Box::new(Cursor::new(bytes)), Default::default());
    let format = symphonia::default::get_probe()
        .probe(
            Hint::new().with_extension("m4a"),
            mss,
            FormatOptions::default(),
            MetadataOptions::default(),
        )
        .map_err(|e| anyhow!("unrecognised audio file: {e}"))?;
    let track = format
        .default_track(TrackType::Audio)
        .context("no audio track in the file")?;
    let track_id = track.id;
    let time_base = track.time_base;
    let params = track
        .codec_params
        .as_ref()
        .and_then(|p| p.audio())
        .context("the audio track has no codec parameters")?;
    let rate = params.sample_rate.context("unknown sample rate")?;
    let decoder = symphonia::default::get_codecs()
        .make_audio_decoder(params, &AudioDecoderOptions::default())
        .map_err(|e| anyhow!("unsupported codec: {e}"))?;

    let (producer, source) = ring::channel(rate as usize * RING_SECONDS, rate);
    let (ready_tx, ready_rx) = mpsc::channel::<()>();
    let job = DecodeJob {
        format,
        decoder,
        track_id,
        time_base,
        rate,
        start_ms,
        prebuffer_frames: (rate as u64 * PREBUFFER_MS / 1000) as usize,
    };
    std::thread::Builder::new()
        .name("plt-decode".into())
        .spawn(move || {
            job.run(producer, ready_tx);
        })
        .context("spawning the decoder thread")?;
    // `Err` here means the thread ended without ever signalling: it did not
    // manage to produce anything, which is a failure unless the file was empty.
    match ready_rx.recv_timeout(READY_TIMEOUT) {
        Ok(()) => Ok(source),
        Err(_) => bail!("the decoder produced no audio"),
    }
}

struct DecodeJob {
    format: Box<dyn FormatReader>,
    decoder: Box<dyn AudioDecoder>,
    track_id: u32,
    time_base: Option<symphonia::core::units::TimeBase>,
    rate: u32,
    start_ms: u64,
    prebuffer_frames: usize,
}

impl DecodeJob {
    fn run(mut self, mut out: ring::RingProducer, ready: mpsc::Sender<()>) {
        let mut skip = self.seek();
        let mut pushed = 0usize;
        let mut signalled = false;
        let mut scratch: Vec<f32> = Vec::new();
        let mut stereo: Vec<f32> = Vec::new();
        loop {
            let packet = match self.format.next_packet() {
                Ok(Some(p)) => p,
                Ok(None) => break,
                Err(e) => {
                    tracing::debug!("decoder stopped reading: {e}");
                    break;
                }
            };
            if packet.track_id != self.track_id {
                continue;
            }
            let decoded = match self.decoder.decode(&packet) {
                Ok(d) => d,
                Err(SymError::DecodeError(_)) | Err(SymError::IoError(_)) => continue,
                Err(e) => {
                    tracing::debug!("decoder stopped: {e}");
                    break;
                }
            };
            to_stereo(&decoded, &mut scratch, &mut stereo);
            let mut frames = stereo.len() / 2;
            let mut data = &stereo[..];
            if skip > 0 {
                let s = skip.min(frames);
                data = &data[s * 2..];
                frames -= s;
                skip -= s;
            }
            if frames == 0 {
                continue;
            }
            if !out.push_blocking(data) {
                return; // the consumer is gone
            }
            pushed += frames;
            if !signalled && pushed >= self.prebuffer_frames {
                signalled = true;
                let _ = ready.send(());
            }
        }
        // A short or empty file is "ready" once it has ended.
        let _ = ready.send(());
        out.finish();
    }

    /// Seeks to `start_ms`; returns how many frames to drop from the first
    /// decoded packets because the container can only seek to a packet.
    fn seek(&mut self) -> usize {
        if self.start_ms == 0 {
            return 0;
        }
        let Some(time) = Time::try_from_secs_f64(self.start_ms as f64 / 1000.0) else {
            return 0;
        };
        match self.format.seek(
            SeekMode::Accurate,
            SeekTo::Time {
                time,
                track_id: Some(self.track_id),
            },
        ) {
            Ok(seeked) => {
                self.decoder.reset();
                let Some(tb) = self.time_base else { return 0 };
                let (Some(want), Some(got)) = (
                    tb.calc_time(seeked.required_ts),
                    tb.calc_time(seeked.actual_ts),
                ) else {
                    return 0;
                };
                let diff = (want.as_secs_f64() - got.as_secs_f64()).max(0.0);
                (diff * self.rate as f64).round() as usize
            }
            Err(e) => {
                // Probably past the end of the file: nothing to play.
                tracing::debug!("seek to {} ms failed: {e}", self.start_ms);
                usize::MAX
            }
        }
    }
}

/// Copies a decoded buffer into interleaved stereo f32.
pub(crate) fn to_stereo(
    buf: &GenericAudioBufferRef<'_>,
    scratch: &mut Vec<f32>,
    out: &mut Vec<f32>,
) {
    let channels = buf.spec().channels().count().max(1);
    let frames = buf.frames();
    scratch.resize(buf.samples_interleaved(), 0.0);
    buf.copy_to_slice_interleaved(scratch.as_mut_slice());
    out.clear();
    out.reserve(frames * 2);
    for f in 0..frames {
        let l = scratch[f * channels];
        let r = if channels > 1 {
            scratch[f * channels + 1]
        } else {
            l
        };
        out.push(l);
        out.push(r);
    }
}
