//! Local monotonic time and the offset to the server's clock.

use std::collections::VecDeque;
use std::time::Instant;

use plulistentogether_protocol::ServerTime;

const WINDOW: usize = 16;

/// The only local time the client uses: nanoseconds since `epoch`.
#[derive(Clone, Copy, Debug)]
pub struct LocalClock {
    epoch: Instant,
}

impl LocalClock {
    pub fn new() -> Self {
        LocalClock {
            epoch: Instant::now(),
        }
    }

    pub fn now_ns(&self) -> i64 {
        self.instant_to_ns(Instant::now())
    }

    pub fn instant_to_ns(&self, t: Instant) -> i64 {
        match t.checked_duration_since(self.epoch) {
            Some(d) => d.as_nanos() as i64,
            None => -(self.epoch.duration_since(t).as_nanos() as i64),
        }
    }
}

impl Default for LocalClock {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Clone, Copy)]
struct Sample {
    rtt_ns: i64,
    offset_ns: i64,
}

/// Estimates `server_time = local_time + offset` from ping/pong round trips,
/// trusting the sample with the smallest round trip in the last 16.
#[derive(Default)]
pub struct ClockSync {
    samples: VecDeque<Sample>,
}

impl ClockSync {
    pub fn new() -> Self {
        Self::default()
    }

    /// `sent_ns`/`received_ns` are local; `server_time_ms` is what the server
    /// stamped into the pong.
    pub fn add_sample(&mut self, sent_ns: i64, server_time_ms: ServerTime, received_ns: i64) {
        let rtt_ns = (received_ns - sent_ns).max(0);
        let offset_ns = server_time_ms * 1_000_000 - (sent_ns + rtt_ns / 2);
        if self.samples.len() == WINDOW {
            self.samples.pop_front();
        }
        self.samples.push_back(Sample { rtt_ns, offset_ns });
    }

    fn best(&self) -> Option<Sample> {
        // Newest wins ties, so the estimate follows slow drift.
        self.samples
            .iter()
            .rev()
            .copied()
            .reduce(|a, b| if b.rtt_ns < a.rtt_ns { b } else { a })
    }

    /// `server_ns = local_ns + offset_ns`.
    pub fn offset_ns(&self) -> Option<i64> {
        self.best().map(|s| s.offset_ns)
    }

    pub fn rtt_ms(&self) -> Option<f64> {
        self.best().map(|s| s.rtt_ns as f64 / 1e6)
    }

    pub fn to_local_ns(&self, server_ms: ServerTime) -> Option<i64> {
        self.offset_ns().map(|o| server_ms * 1_000_000 - o)
    }

    pub fn to_server_ms(&self, local_ns: i64) -> Option<f64> {
        self.offset_ns().map(|o| (local_ns + o) as f64 / 1e6)
    }

    pub fn samples(&self) -> usize {
        self.samples.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: i64 = 1_000_000;

    #[test]
    fn symmetric_delay_gives_exact_offset() {
        let mut c = ClockSync::new();
        c.add_sample(0, 1000, 20 * MS);
        assert_eq!(c.offset_ns(), Some(990 * MS));
        assert_eq!(c.rtt_ms(), Some(20.0));
    }

    #[test]
    fn min_rtt_sample_wins() {
        let mut c = ClockSync::new();
        // Asymmetric: the reply took 190 ms, the request 10 ms.
        c.add_sample(0, 1000, 200 * MS);
        c.add_sample(1000 * MS, 2000, 1010 * MS);
        assert_eq!(c.offset_ns(), Some(2000 * MS - 1005 * MS));
    }

    #[test]
    fn window_drops_old_samples() {
        let mut c = ClockSync::new();
        c.add_sample(0, 1000, 2 * MS); // best, but oldest
        for i in 1..=16 {
            c.add_sample(i * 1000 * MS, 1000 + i * 1000, i * 1000 * MS + 50 * MS);
        }
        assert_eq!(c.samples(), 16);
        assert_eq!(c.rtt_ms(), Some(50.0));
    }

    #[test]
    fn round_trip_conversion() {
        let mut c = ClockSync::new();
        c.add_sample(5 * MS, 777, 25 * MS);
        let local = c.to_local_ns(123_456).unwrap();
        assert!((c.to_server_ms(local).unwrap() - 123_456.0).abs() < 0.001);
    }

    #[test]
    fn empty_is_none() {
        let c = ClockSync::new();
        assert!(c.offset_ns().is_none());
        assert!(c.rtt_ms().is_none());
        assert!(c.to_local_ns(1).is_none());
        assert!(c.to_server_ms(1).is_none());
        assert_eq!(c.samples(), 0);
    }

    #[test]
    fn local_clock_is_monotonic() {
        let c = LocalClock::new();
        let a = c.now_ns();
        assert!(c.now_ns() >= a);
    }
}
