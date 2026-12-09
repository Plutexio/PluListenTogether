//! Resource limits shared by every connection: failed logins, password
//! hashing.

use std::collections::{HashMap, VecDeque};
use std::net::IpAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use plulistentogether_protocol::{ErrorCode, ErrorInfo};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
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
pub const DEFAULT_MAX_CONNECTIONS: usize = 256;
/// Open connections one IP may hold.
pub const MAX_CONNECTIONS_PER_IP: usize = 16;

/// Counts open connections per IP. Entries disappear with their last guard.
#[derive(Clone, Default)]
pub struct PerIpCounter(Arc<Mutex<HashMap<IpAddr, usize>>>);

pub struct PerIpGuard {
    map: Arc<Mutex<HashMap<IpAddr, usize>>>,
    ip: IpAddr,
}

impl PerIpCounter {
    pub fn try_acquire(&self, ip: IpAddr) -> Option<PerIpGuard> {
        let mut map = self.0.lock().unwrap();
        let n = map.entry(ip).or_insert(0);
        if *n >= MAX_CONNECTIONS_PER_IP {
            return None;
        }
        *n += 1;
        Some(PerIpGuard {
            map: self.0.clone(),
            ip,
        })
    }

    pub fn len(&self) -> usize {
        self.0.lock().unwrap().len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

impl Drop for PerIpGuard {
    fn drop(&mut self) {
        let mut map = self.map.lock().unwrap();
        if let Some(n) = map.get_mut(&self.ip) {
            *n -= 1;
            if *n == 0 {
                map.remove(&self.ip);
            }
        }
    }
}

/// Keeps a connection's places in the global and per-IP limits.
pub struct ConnectionGuards {
    _slot: OwnedSemaphorePermit,
    _ip: PerIpGuard,
}

pub struct Limits {
    pub attempts: AttemptLimiter,
    /// Argon2 uses a lot of memory and CPU: only a few hashes run at once.
    pub hashing: Arc<Semaphore>,
    /// Searches and link lookups running yt-dlp at the same time.
    pub fetches: Arc<Semaphore>,
    /// Open WebSocket connections overall.
    pub connections: Arc<Semaphore>,
    pub per_ip: PerIpCounter,
    /// How long a connection may stay without joining a session. A field so
    /// that tests can shorten it.
    pub join_deadline: Duration,
}

impl Limits {
    pub fn new(max_failures: u32, window: Duration, hash_concurrency: usize) -> Limits {
        Limits {
            attempts: AttemptLimiter::new(max_failures, window),
            hashing: Arc::new(Semaphore::new(hash_concurrency.max(1))),
            fetches: Arc::new(Semaphore::new(DEFAULT_FETCH_CONCURRENCY)),
            connections: Arc::new(Semaphore::new(DEFAULT_MAX_CONNECTIONS)),
            per_ip: PerIpCounter::default(),
            join_deadline: crate::ws::JOIN_DEADLINE,
        }
    }

    pub fn with_max_connections(mut self, n: usize) -> Limits {
        self.connections = Arc::new(Semaphore::new(n.max(1)));
        self
    }

    pub fn with_join_deadline(mut self, d: Duration) -> Limits {
        self.join_deadline = d;
        self
    }

    /// A place for one more connection from `ip`, or `None` when the server
    /// or the IP has too many already.
    pub fn connection_guards(&self, ip: IpAddr) -> Option<ConnectionGuards> {
        let slot = self.connections.clone().try_acquire_owned().ok()?;
        let ip = self.per_ip.try_acquire(ip)?;
        Some(ConnectionGuards {
            _slot: slot,
            _ip: ip,
        })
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
    fn per_ip_counter() {
        let c = PerIpCounter::default();
        let mut guards: Vec<_> = (0..MAX_CONNECTIONS_PER_IP)
            .map(|_| c.try_acquire(ip(1)).expect("room"))
            .collect();
        assert!(c.try_acquire(ip(1)).is_none());
        let other = c.try_acquire(ip(2)).expect("another IP is fine");
        drop(guards.pop());
        let again = c.try_acquire(ip(1)).expect("room after a drop");
        drop((guards, other, again));
        assert!(c.is_empty());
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
