//! The server's monotonic clock.

use std::time::Duration;

use plulistentogether_protocol::ServerTime;
use tokio::time::Instant;

/// Milliseconds since the process (the clock) started. Built on the tokio
/// clock so that tests can pause and advance time.
#[derive(Clone, Copy)]
pub struct ServerClock {
    start: Instant,
}

impl ServerClock {
    pub fn new() -> ServerClock {
        ServerClock {
            start: Instant::now(),
        }
    }

    pub fn now(&self) -> ServerTime {
        self.start.elapsed().as_millis() as ServerTime
    }

    pub fn instant_at(&self, t: ServerTime) -> Instant {
        self.start + Duration::from_millis(t.max(0) as u64)
    }
}

impl Default for ServerClock {
    fn default() -> Self {
        Self::new()
    }
}
