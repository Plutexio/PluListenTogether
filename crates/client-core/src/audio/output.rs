//! The sound card, via cpal.

use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use anyhow::{Context, anyhow, bail};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use rtrb::{Consumer, Producer, RingBuffer};

use super::mixer::{Mixer, MixerStats, Scheduled};
use super::source::PcmSource;
use crate::clock::LocalClock;

/// The largest chunk the mixer renders at once; bigger callbacks are split.
const MAX_BLOCK_FRAMES: usize = 1024;

/// When the first frame written now will be heard, in local ns.
pub fn play_time_ns(now_ns: i64, callback_to_playback_ns: i64, offset_ms: i32) -> i64 {
    now_ns + callback_to_playback_ns + offset_ms as i64 * 1_000_000
}

/// What the engine needs from an audio output. `Output` is the real one;
/// tests use a recording fake.
pub trait AudioSink: Send + Sync {
    fn sample_rate(&self) -> u32;
    fn schedule_current(&self, s: Scheduled);
    fn schedule_next(&self, s: Scheduled);
    /// Forgets the queued next source, if any.
    fn clear_next(&self);
    fn stop(&self);
    fn set_volume(&self, v: f32);
    fn set_offset_ms(&self, ms: i32);
    fn stats(&self) -> MixerStats;
}

enum Cmd {
    Current(Scheduled),
    Next(Scheduled),
    ClearNext,
    Stop,
}

pub struct Output {
    rate: u32,
    device_name: String,
    cmds: Mutex<Producer<Cmd>>,
    graveyard: Mutex<Consumer<Box<dyn PcmSource>>>,
    stats: Arc<Mutex<MixerStats>>,
    volume: Arc<AtomicU32>,
    offset_ms: Arc<AtomicI32>,
    lost: Arc<AtomicBool>,
    shutdown: Option<std::sync::mpsc::Sender<()>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

fn device_label(d: &cpal::Device) -> String {
    d.description()
        .map(|d| d.name().to_owned())
        .unwrap_or_else(|_| "unknown device".into())
}

fn pick_config(device: &cpal::Device) -> anyhow::Result<cpal::StreamConfig> {
    let ranges: Vec<_> = device
        .supported_output_configs()
        .context("querying the device's formats")?
        .filter(|r| r.channels() == 2 && r.sample_format() == cpal::SampleFormat::F32)
        .collect();
    for want in [48_000, 44_100] {
        if let Some(r) = ranges.iter().find(|r| r.contains_rate(want)) {
            return Ok((*r).with_sample_rate(want).into());
        }
    }
    if let Some(r) = ranges.first() {
        return Ok((*r).with_max_sample_rate().into());
    }
    bail!("the device has no stereo f32 output format")
}

impl Output {
    /// `device` is a name from [`Output::device_names`]; `None` is the system
    /// default.
    pub fn open(device: Option<&str>, offset_ms: i32, clock: LocalClock) -> anyhow::Result<Output> {
        let (cmd_tx, cmd_rx) = RingBuffer::<Cmd>::new(32);
        let (grave_tx, grave_rx) = RingBuffer::<Box<dyn PcmSource>>::new(32);
        let mut stats = MixerStats::default();
        stats.finished_ids.reserve(16);
        let stats = Arc::new(Mutex::new(stats));
        let volume = Arc::new(AtomicU32::new(1.0f32.to_bits()));
        let offset = Arc::new(AtomicI32::new(offset_ms));
        let lost = Arc::new(AtomicBool::new(false));
        let device = device.map(str::to_owned);

        // cpal streams are not `Send`, so one thread owns the stream.
        let (ready_tx, ready_rx) = std::sync::mpsc::channel::<anyhow::Result<(u32, String)>>();
        let (shutdown_tx, shutdown_rx) = std::sync::mpsc::channel::<()>();
        let shared = (stats.clone(), volume.clone(), offset.clone(), lost.clone());
        let thread = std::thread::Builder::new()
            .name("plt-audio".into())
            .spawn(move || {
                let built = build_stream(device.as_deref(), clock, cmd_rx, grave_tx, shared);
                match built {
                    Ok((stream, rate, name)) => {
                        let _ = ready_tx.send(Ok((rate, name)));
                        // Keep the stream alive until asked to stop.
                        let _ = shutdown_rx.recv();
                        drop(stream);
                    }
                    Err(e) => {
                        let _ = ready_tx.send(Err(e));
                    }
                }
            })
            .context("spawning the audio thread")?;
        let (rate, device_name) = ready_rx
            .recv()
            .map_err(|_| anyhow!("the audio thread died"))??;
        Ok(Output {
            rate,
            device_name,
            cmds: Mutex::new(cmd_tx),
            graveyard: Mutex::new(grave_rx),
            stats,
            volume,
            offset_ms: offset,
            lost,
            shutdown: Some(shutdown_tx),
            thread: Some(thread),
        })
    }

    /// Names of the output devices (what `open` accepts).
    pub fn device_names() -> Vec<String> {
        let host = cpal::default_host();
        match host.output_devices() {
            Ok(devices) => devices.map(|d| device_label(&d)).collect(),
            Err(_) => Vec::new(),
        }
    }

    /// The system default output device, if there is one.
    pub fn default_device_name() -> Option<String> {
        cpal::default_host()
            .default_output_device()
            .map(|d| device_label(&d))
    }

    pub fn device_name(&self) -> String {
        self.device_name.clone()
    }

    /// The device was unplugged or failed; open a new `Output`.
    pub fn device_lost(&self) -> bool {
        self.lost.load(Ordering::Relaxed)
    }

    fn send(&self, cmd: Cmd) {
        if self.cmds.lock().unwrap().push(cmd).is_err() {
            tracing::warn!("audio command queue is full; dropping a command");
        }
        self.empty_graveyard();
    }

    /// Sources the callback is done with are dropped here, off the audio thread.
    fn empty_graveyard(&self) {
        let mut g = self.graveyard.lock().unwrap();
        while g.pop().is_ok() {}
    }
}

impl Drop for Output {
    fn drop(&mut self) {
        if let Some(tx) = self.shutdown.take() {
            let _ = tx.send(());
        }
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
        self.empty_graveyard();
    }
}

impl AudioSink for Output {
    fn sample_rate(&self) -> u32 {
        self.rate
    }
    fn schedule_current(&self, s: Scheduled) {
        self.send(Cmd::Current(s));
    }
    fn schedule_next(&self, s: Scheduled) {
        self.send(Cmd::Next(s));
    }
    fn clear_next(&self) {
        self.send(Cmd::ClearNext);
    }
    fn stop(&self) {
        self.send(Cmd::Stop);
    }
    fn set_volume(&self, v: f32) {
        self.volume.store(v.to_bits(), Ordering::Relaxed);
    }
    fn set_offset_ms(&self, ms: i32) {
        self.offset_ms.store(ms, Ordering::Relaxed);
    }
    fn stats(&self) -> MixerStats {
        self.stats.lock().unwrap().clone()
    }
}

type Shared = (
    Arc<Mutex<MixerStats>>,
    Arc<AtomicU32>,
    Arc<AtomicI32>,
    Arc<AtomicBool>,
);

fn build_stream(
    device: Option<&str>,
    clock: LocalClock,
    mut cmds: Consumer<Cmd>,
    graveyard: Producer<Box<dyn PcmSource>>,
    (stats, volume, offset, lost): Shared,
) -> anyhow::Result<(cpal::Stream, u32, String)> {
    let host = cpal::default_host();
    let dev = match device {
        Some(name) => host
            .output_devices()
            .context("listing output devices")?
            .find(|d| device_label(d) == name)
            .ok_or_else(|| anyhow!("no output device named {name:?}"))?,
        None => host
            .default_output_device()
            .ok_or_else(|| anyhow!("no default output device"))?,
    };
    let name = device_label(&dev);
    let config = pick_config(&dev)?;
    let rate = config.sample_rate;
    let mut mixer = Mixer::new(rate, MAX_BLOCK_FRAMES);
    mixer.set_graveyard(graveyard);
    let mut last_volume = f32::NAN;
    let lost_cb = lost.clone();

    let stream = dev
        .build_output_stream(
            config,
            move |data: &mut [f32], info: &cpal::OutputCallbackInfo| {
                // Real-time: no allocation, no blocking locks, no logging.
                while let Ok(cmd) = cmds.pop() {
                    match cmd {
                        Cmd::Current(s) => mixer.set_current(s),
                        Cmd::Next(s) => mixer.set_next(s),
                        Cmd::ClearNext => mixer.clear_next(),
                        Cmd::Stop => mixer.clear(),
                    }
                }
                let v = f32::from_bits(volume.load(Ordering::Relaxed));
                if v != last_volume {
                    mixer.set_volume(v);
                    last_volume = v;
                }
                let ts = info.timestamp();
                let latency = ts
                    .playback
                    .saturating_duration_since(ts.callback)
                    .as_nanos() as i64;
                let play_ns = play_time_ns(clock.now_ns(), latency, offset.load(Ordering::Relaxed));
                mixer.render(data, play_ns);
                if let Ok(mut s) = stats.try_lock() {
                    let m = mixer.stats();
                    s.playing_id = m.playing_id;
                    s.drift_ms = m.drift_ms;
                    s.ratio = m.ratio;
                    s.hard_corrections = m.hard_corrections;
                    s.underrun_frames = m.underrun_frames;
                    s.finished_ids.clear();
                    s.finished_ids.extend_from_slice(&m.finished_ids);
                }
            },
            move |err| {
                tracing::error!("audio stream error: {err}");
                if err.kind() == cpal::ErrorKind::DeviceNotAvailable {
                    lost_cb.store(true, Ordering::Relaxed);
                }
            },
            None,
        )
        .context("opening the output stream")?;
    stream.play().context("starting the output stream")?;
    Ok((stream, rate, name))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn play_time_adds_latency_and_offset() {
        assert_eq!(
            play_time_ns(1_000, 20_000_000, 150),
            1_000 + 20_000_000 + 150_000_000
        );
        assert_eq!(
            play_time_ns(1_000_000_000, 0, -40),
            1_000_000_000 - 40_000_000
        );
    }

    #[test]
    #[ignore = "needs a sound card"]
    fn opens_default_device_and_reports_rate() {
        let out = Output::open(None, 0, LocalClock::new()).unwrap();
        assert!(matches!(out.sample_rate(), 48_000 | 44_100));
        assert!(!out.device_name().is_empty());
    }
}
