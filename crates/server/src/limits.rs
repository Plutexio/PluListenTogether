//! Resource limits shared by every connection: failed logins, password
//! hashing.

use std::collections::{HashMap, VecDeque};
use std::net::IpAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use plulistentogether_protocol::{ErrorCode, ErrorInfo};
use tokio::sync::Semaphore;
use tokio::time::Instant;

/// Counts failed logins per IP in a sliding window. Successful logins never
/// count, so a friend with the right password gets in even during an attack.
pub struct AttemptLimiter {
    max_failures: u32,
    window: Duration,
    failures: Mutex<HashMap<IpAddr, VecDeque<Instant>>>,
}

impl AttemptLimiter {
    pub fn new(max_failures: u32, window: Duration) -> AttemptLimiter {
        AttemptLimiter {
            max_failures,
            window,
            failures: Mutex::default(),
        }
    }

    /// Drops everything older than the window, so the map cannot grow forever.
    fn sweep(&self, map: &mut HashMap<IpAddr, VecDeque<Instant>>, now: Instant) {
        map.retain(|_, times| {
            while times
                .front()
                .is_some_and(|t| now.saturating_duration_since(*t) >= self.window)
            {
                times.pop_front();
            }
            !times.is_empty()
        });
    }

    pub fn check(&self, ip: IpAddr, now: Instant) -> Result<(), ErrorInfo> {
        let mut map = self.failures.lock().unwrap();
        self.sweep(&mut map, now);
        if map.get(&ip).map_or(0, VecDeque::len) >= self.max_failures as usize {
            return Err(ErrorInfo::new(
                ErrorCode::TooManyAttempts,
                "too many failed attempts, try again later",
            ));
        }
        Ok(())
    }

    pub fn failed(&self, ip: IpAddr, now: Instant) {
        let mut map = self.failures.lock().unwrap();
        self.sweep(&mut map, now);
        map.entry(ip).or_default().push_back(now);
    }

    pub fn len(&self) -> usize {
        self.failures.lock().unwrap().len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

pub const DEFAULT_FETCH_CONCURRENCY: usize = 4;

pub struct Limits {
    pub attempts: AttemptLimiter,
    /// Argon2 uses a lot of memory and CPU: only a few hashes run at once.
    pub hashing: Arc<Semaphore>,
    /// Searches and link lookups running yt-dlp at the same time.
    pub fetches: Arc<Semaphore>,
}

impl Limits {
    pub fn new(max_failures: u32, window: Duration, hash_concurrency: usize) -> Limits {
        Limits {
            attempts: AttemptLimiter::new(max_failures, window),
            hashing: Arc::new(Semaphore::new(hash_concurrency.max(1))),
            fetches: Arc::new(Semaphore::new(DEFAULT_FETCH_CONCURRENCY)),
        }
    }

    pub fn with_fetch_concurrency(mut self, n: usize) -> Limits {
        self.fetches = Arc::new(Semaphore::new(n.max(1)));
        self
    }
}

impl Default for Limits {
    fn default() -> Limits {
        Limits::new(10, Duration::from_secs(600), 2)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(n: u8) -> IpAddr {
        IpAddr::from([10, 0, 0, n])
    }

    #[test]
    fn limiter_blocks_after_max_and_recovers() {
        let window = Duration::from_secs(600);
        let l = AttemptLimiter::new(10, window);
        let t0 = Instant::now();
        for _ in 0..9 {
            l.failed(ip(1), t0);
        }
        assert!(l.check(ip(1), t0).is_ok());
        l.failed(ip(1), t0);
        let err = l.check(ip(1), t0).unwrap_err();
        assert_eq!(err.code, ErrorCode::TooManyAttempts);
        assert!(l.check(ip(2), t0).is_ok());
        assert!(
            l.check(ip(1), t0 + window - Duration::from_secs(1))
                .is_err()
        );
        assert!(l.check(ip(1), t0 + window).is_ok());
    }

    #[test]
    fn limiter_forgets_old_entries() {
        let window = Duration::from_secs(600);
        let l = AttemptLimiter::new(10, window);
        let t0 = Instant::now();
        for n in 0..1000u32 {
            l.failed(IpAddr::from(n.to_be_bytes()), t0);
        }
        assert_eq!(l.len(), 1000);
        l.check(ip(1), t0 + window).unwrap();
        assert_eq!(l.len(), 0);
    }
}
