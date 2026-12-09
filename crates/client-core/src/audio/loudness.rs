//! Loudness measurement (EBU R128 / ITU BS.1770) of downloaded files.
//! Results live in memory only; nothing here ever touches the disk.

use std::collections::{HashMap, VecDeque};
use std::io::Cursor;
use std::sync::{Arc, Mutex};

use anyhow::{Context, anyhow, bail};
use ebur128::{EbuR128, Mode};
use plulistentogether_protocol::TrackRef;
use serde::{Deserialize, Serialize};
use symphonia::core::codecs::audio::AudioDecoderOptions;
use symphonia::core::errors::Error as SymError;
use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::{FormatOptions, TrackType};
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;

use super::file::to_stereo;
use crate::{LOUDNESS_CACHE_MAX, MAX_GAIN_DB, PEAK_CEILING_DB, TARGET_LUFS};

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Loudness {
    /// Integrated loudness.
    pub lufs: f64,
    /// True peak in dBFS.
    pub true_peak_db: f64,
}

/// The gain that brings a file to the target loudness: at most
/// `MAX_GAIN_DB`, and never so much that the true peak passes the ceiling.
pub fn gain_db(l: Loudness) -> f32 {
    (TARGET_LUFS - l.lufs)
        .min(MAX_GAIN_DB as f64)
        .min(PEAK_CEILING_DB - l.true_peak_db) as f32
}

/// Decodes the whole file and measures it. Blocking and CPU heavy: call from
/// a blocking thread. A silent file (-inf LUFS) is an error.
pub fn measure(bytes: &[u8]) -> anyhow::Result<Loudness> {
    let mss = MediaSourceStream::new(Box::new(Cursor::new(bytes.to_vec())), Default::default());
    let mut format = symphonia::default::get_probe()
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
    let params = track
        .codec_params
        .as_ref()
        .and_then(|p| p.audio())
        .context("the audio track has no codec parameters")?;
    let rate = params.sample_rate.context("unknown sample rate")?;
    let mut decoder = symphonia::default::get_codecs()
        .make_audio_decoder(params, &AudioDecoderOptions::default())
        .map_err(|e| anyhow!("unsupported codec: {e}"))?;
    let mut meter = EbuR128::new(2, rate, Mode::I | Mode::TRUE_PEAK)
        .map_err(|e| anyhow!("loudness meter: {e}"))?;
    let (mut scratch, mut stereo) = (Vec::new(), Vec::new());
    while let Ok(Some(packet)) = format.next_packet() {
        if packet.track_id != track_id {
            continue;
        }
        match decoder.decode(&packet) {
            Ok(decoded) => {
                to_stereo(&decoded, &mut scratch, &mut stereo);
                meter
                    .add_frames_f32(&stereo)
                    .map_err(|e| anyhow!("loudness meter: {e}"))?;
            }
            Err(SymError::DecodeError(_)) | Err(SymError::IoError(_)) => continue,
            Err(e) => return Err(anyhow!("decoding failed: {e}")),
        }
    }
    let lufs = meter
        .loudness_global()
        .map_err(|e| anyhow!("loudness meter: {e}"))?;
    if !lufs.is_finite() {
        bail!("the file is silent");
    }
    let peak = (0..2)
        .filter_map(|c| meter.true_peak(c).ok())
        .fold(0.0f64, f64::max);
    Ok(Loudness {
        lufs,
        true_peak_db: 20.0 * peak.max(1e-9).log10(),
    })
}

#[derive(Default)]
struct StoreInner {
    map: HashMap<TrackRef, Loudness>,
    order: VecDeque<TrackRef>,
}

/// Measurements by track, shared between clones. In memory only (owner's
/// decision): it is deliberately not serializable and has no file backing.
#[derive(Clone, Default)]
pub struct LoudnessStore {
    inner: Arc<Mutex<StoreInner>>,
}

impl LoudnessStore {
    /// The store shared by the whole process (sessions come and go; the
    /// measurements stay, in memory).
    pub fn global() -> LoudnessStore {
        static GLOBAL: std::sync::OnceLock<LoudnessStore> = std::sync::OnceLock::new();
        GLOBAL.get_or_init(LoudnessStore::new).clone()
    }

    pub fn new() -> LoudnessStore {
        LoudnessStore::default()
    }

    pub fn get(&self, t: &TrackRef) -> Option<Loudness> {
        self.inner.lock().unwrap().map.get(t).copied()
    }

    /// Past `LOUDNESS_CACHE_MAX` entries the oldest added is dropped.
    pub fn put(&self, t: &TrackRef, l: Loudness) {
        let mut g = self.inner.lock().unwrap();
        if g.map.insert(t.clone(), l).is_none() {
            g.order.push_back(t.clone());
        }
        while g.order.len() > LOUDNESS_CACHE_MAX {
            if let Some(old) = g.order.pop_front() {
                g.map.remove(&old);
            }
        }
    }

    pub fn len(&self) -> usize {
        self.inner.lock().unwrap().map.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use plulistentogether_protocol::Source;

    fn tref(id: &str) -> TrackRef {
        TrackRef {
            source: Source::Youtube,
            id: id.into(),
        }
    }

    #[test]
    fn gain_rules() {
        let g = |lufs, tp| {
            gain_db(Loudness {
                lufs,
                true_peak_db: tp,
            })
        };
        assert_eq!(g(-20.0, -10.0), 6.0);
        assert_eq!(g(-8.0, -10.0), -6.0);
        assert!((g(-18.0, -2.0) - 1.0).abs() < 1e-6);
    }

    #[test]
    fn measures_fixture() {
        let bytes = include_bytes!("../../tests/fixtures/sine440_3s.m4a");
        let l = measure(bytes).unwrap();
        assert!((-35.0..=-15.0).contains(&l.lufs), "lufs {}", l.lufs);
        assert!(
            (-25.0..=-15.0).contains(&l.true_peak_db),
            "tp {}",
            l.true_peak_db
        );
    }

    #[test]
    fn garbage_is_an_error() {
        assert!(measure(b"not audio at all").is_err());
    }

    #[test]
    fn store_round_trip_and_cap() {
        let dir = tempfile::tempdir().unwrap();
        // SAFETY: only this test touches the variable in this test binary.
        unsafe { std::env::set_var("PLT_CONFIG_DIR", dir.path()) };
        let store = LoudnessStore::new();
        let l = Loudness {
            lufs: -10.0,
            true_peak_db: -3.0,
        };
        assert_eq!(store.get(&tref("a")), None);
        store.put(&tref("a"), l);
        assert_eq!(store.get(&tref("a")), Some(l));
        let shared = store.clone();
        for i in 0..crate::LOUDNESS_CACHE_MAX {
            shared.put(&tref(&format!("x{i}")), l);
        }
        assert_eq!(store.get(&tref("a")), None, "oldest evicted");
        assert!(store.get(&tref("x0")).is_some());
        assert_eq!(store.len(), crate::LOUDNESS_CACHE_MAX);
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
        assert_eq!(
            crate::paths::config_dir().unwrap(),
            dir.path(),
            "config dir untouched"
        );
    }
}
