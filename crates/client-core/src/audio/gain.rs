//! A gain stage with a smooth ramp, wrapped around any [`PcmSource`].

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use super::PcmSource;
use crate::GAIN_RAMP_MS;

/// The target gain in dB, shared with whoever retargets a live source.
/// Atomic, so the audio callback reads it without locking.
pub struct GainCell(AtomicU32);

impl GainCell {
    pub fn new(db: f32) -> GainCell {
        GainCell(AtomicU32::new(db.to_bits()))
    }

    pub fn set(&self, db: f32) {
        self.0.store(db.to_bits(), Ordering::Relaxed);
    }

    pub fn get(&self) -> f32 {
        f32::from_bits(self.0.load(Ordering::Relaxed))
    }
}

fn to_linear(db: f32) -> f32 {
    10f32.powf(db / 20.0)
}

/// Applies the cell's gain to a source. A change of the target is reached
/// linearly over `GAIN_RAMP_MS` (counted in source frames), so there is never
/// a click. A new `GainSource` starts at the target without ramping.
/// `read` neither allocates nor blocks.
pub struct GainSource {
    inner: Box<dyn PcmSource>,
    target: Arc<GainCell>,
    current_lin: f32,
    /// The target (dB bits) the current ramp aims at.
    ramp_db: f32,
    ramp_target_lin: f32,
    step_per_frame: f32,
    ramp_left: u32,
}

impl GainSource {
    pub fn new(inner: Box<dyn PcmSource>, target: Arc<GainCell>) -> GainSource {
        let db = target.get();
        let lin = to_linear(db);
        GainSource {
            inner,
            target,
            current_lin: lin,
            ramp_db: db,
            ramp_target_lin: lin,
            step_per_frame: 0.0,
            ramp_left: 0,
        }
    }

    fn retarget(&mut self, db: f32) {
        let frames = (self.inner.sample_rate() as u64 * GAIN_RAMP_MS as u64 / 1000).max(1) as u32;
        self.ramp_db = db;
        self.ramp_target_lin = to_linear(db);
        self.step_per_frame = (self.ramp_target_lin - self.current_lin) / frames as f32;
        self.ramp_left = frames;
    }
}

impl PcmSource for GainSource {
    fn sample_rate(&self) -> u32 {
        self.inner.sample_rate()
    }

    fn read(&mut self, out: &mut [f32]) -> usize {
        let frames = self.inner.read(out);
        let db = self.target.get();
        if db != self.ramp_db {
            self.retarget(db);
        }
        for frame in out[..frames * 2].as_chunks_mut::<2>().0 {
            if self.ramp_left > 0 {
                self.ramp_left -= 1;
                self.current_lin = if self.ramp_left == 0 {
                    self.ramp_target_lin
                } else {
                    self.current_lin + self.step_per_frame
                };
            }
            frame[0] *= self.current_lin;
            frame[1] *= self.current_lin;
        }
        frames
    }

    fn finished(&self) -> bool {
        self.inner.finished()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Constant {
        rate: u32,
    }
    impl PcmSource for Constant {
        fn sample_rate(&self) -> u32 {
            self.rate
        }
        fn read(&mut self, out: &mut [f32]) -> usize {
            out.fill(0.5);
            out.len() / 2
        }
        fn finished(&self) -> bool {
            false
        }
    }

    fn lin(db: f32) -> f32 {
        10f32.powf(db / 20.0)
    }

    #[test]
    fn gain_source_ramps() {
        let cell = Arc::new(GainCell::new(0.0));
        let mut g = GainSource::new(Box::new(Constant { rate: 48_000 }), cell.clone());
        let mut buf = vec![0.0f32; 2 * 480];
        g.read(&mut buf); // 10 ms
        assert!((buf[0] - 0.5).abs() < 1e-6);
        cell.set(6.0);
        let mut all = Vec::new();
        for _ in 0..210 {
            g.read(&mut buf); // 10 ms each
            all.extend_from_slice(&buf);
        }
        // Value at 1 s after the change.
        let at_1s = all[2 * 48_000 - 2];
        assert!(at_1s > 0.5 && at_1s < 0.998, "{at_1s}");
        let end = *all.last().unwrap();
        assert!((end - 0.5 * lin(6.0)).abs() < 0.01, "{end}");
        let max_step = all
            .windows(3)
            .step_by(2)
            .map(|w| (w[2] - w[0]).abs())
            .fold(0.0f32, f32::max);
        assert!(max_step < 0.001, "jump {max_step}");
    }

    #[test]
    fn new_gain_source_starts_at_target() {
        let cell = Arc::new(GainCell::new(-6.0));
        let mut g = GainSource::new(Box::new(Constant { rate: 48_000 }), cell);
        let mut buf = vec![0.0f32; 8];
        g.read(&mut buf);
        assert!((buf[0] - 0.5 * lin(-6.0)).abs() < 1e-6);
        assert!((buf[7] - 0.5 * lin(-6.0)).abs() < 1e-6);
    }

    #[test]
    fn cell_round_trips() {
        let c = GainCell::new(1.5);
        assert_eq!(c.get(), 1.5);
        c.set(-3.0);
        assert_eq!(c.get(), -3.0);
    }
}
