//! A single-producer single-consumer buffer of stereo frames between a
//! decoder thread and the audio callback.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use rtrb::{Consumer, Producer, RingBuffer};

use super::source::PcmSource;

pub struct RingProducer {
    tx: Producer<f32>,
    done: Arc<AtomicBool>,
}

/// Ends the stream like [`RingProducer::finish`], from a handle that can
/// live elsewhere (e.g. an event task while the producer sits in a sink).
#[derive(Clone)]
pub struct RingFinisher {
    done: Arc<AtomicBool>,
}

impl RingFinisher {
    pub fn finish(&self) {
        self.done.store(true, Ordering::Release);
    }
}

pub struct RingSource {
    rx: Consumer<f32>,
    done: Arc<AtomicBool>,
    rate: u32,
}

pub fn channel(capacity_frames: usize, sample_rate: u32) -> (RingProducer, RingSource) {
    let (tx, rx) = RingBuffer::new(capacity_frames * 2);
    let done = Arc::new(AtomicBool::new(false));
    (
        RingProducer {
            tx,
            done: done.clone(),
        },
        RingSource {
            rx,
            done,
            rate: sample_rate,
        },
    )
}

impl RingProducer {
    /// Never blocks; returns the number of frames written.
    pub fn push(&mut self, interleaved: &[f32]) -> usize {
        let even = interleaved.len() & !1;
        let (pushed, _) = self.tx.push_partial_slice(&interleaved[..even]);
        pushed.len() / 2
    }

    /// Sleeps (5 ms at a time) until everything fits. Returns `false` when
    /// the consumer is gone.
    pub fn push_blocking(&mut self, interleaved: &[f32]) -> bool {
        let mut rest = &interleaved[..interleaved.len() & !1];
        while !rest.is_empty() {
            if self.tx.is_abandoned() {
                return false;
            }
            let (pushed, remaining) = self.tx.push_partial_slice(rest);
            let _ = pushed;
            rest = remaining;
            if !rest.is_empty() {
                std::thread::sleep(Duration::from_millis(5));
            }
        }
        true
    }

    pub fn finisher(&self) -> RingFinisher {
        RingFinisher {
            done: self.done.clone(),
        }
    }

    pub fn is_abandoned(&self) -> bool {
        self.tx.is_abandoned()
    }

    /// Marks the end of the stream.
    pub fn finish(self) {
        self.done.store(true, Ordering::Release);
    }
}

impl PcmSource for RingSource {
    fn sample_rate(&self) -> u32 {
        self.rate
    }

    fn read(&mut self, out: &mut [f32]) -> usize {
        let even = out.len() & !1;
        let (popped, _) = self.rx.pop_partial_slice(&mut out[..even]);
        popped.len() / 2
    }

    fn finished(&self) -> bool {
        // The flag first: everything pushed before `finish` is then visible.
        self.done.load(Ordering::Acquire) && self.rx.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn push_read_finish() {
        let (mut p, mut s) = channel(4, 44100);
        assert_eq!(s.sample_rate(), 44100);
        assert_eq!(p.push(&[1.0, 2.0, 3.0, 4.0]), 2);
        assert!(!s.finished());
        let mut out = [0.0; 8];
        assert_eq!(s.read(&mut out), 2);
        assert_eq!(&out[..4], &[1.0, 2.0, 3.0, 4.0]);
        assert!(!s.finished());
        p.finish();
        assert!(s.finished());
    }

    #[test]
    fn push_is_partial_when_full() {
        let (mut p, _s) = channel(2, 48000);
        assert_eq!(p.push(&[0.0; 10]), 2);
    }

    #[test]
    fn push_blocking_waits_for_the_consumer_and_notices_abandonment() {
        let (mut p, mut s) = channel(2, 48000);
        let t = std::thread::spawn(move || {
            let ok = p.push_blocking(&[1.0; 8]);
            (ok, p)
        });
        let mut got = 0;
        let mut out = [0.0; 2];
        while got < 4 {
            got += s.read(&mut out);
        }
        let (ok, mut p) = t.join().unwrap();
        assert!(ok);
        drop(s);
        assert!(!p.push_blocking(&[1.0; 8]));
        assert!(p.is_abandoned());
    }
}

#[cfg(test)]
mod finisher_tests {
    use super::*;

    #[test]
    fn finisher_ends_the_stream_from_elsewhere() {
        let (p, s) = channel(4, 44100);
        let fin = p.finisher();
        assert!(!s.finished());
        fin.finish();
        assert!(s.finished());
        drop(p);
    }
}
