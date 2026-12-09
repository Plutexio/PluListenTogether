//! What the server and the clients say to each other.
//!
//! Messages are JSON text frames over a WebSocket at `/ws`. A client first
//! sends `Hello` and gets `Welcome` (or an error on a protocol mismatch). Then
//! it must create or join a session (`CreateSession` / `JoinSession`), and only
//! after `Joined` may it send commands, statuses, searches and so on. `Ping` is
//! allowed at any point.
//!
//! Every time the server sends is a [`ServerTime`]: milliseconds on the
//! server's monotonic clock, counted from process start. Clients estimate the
//! offset to it with `Ping`/`Pong`. After every change to a session the server
//! sends the full [`SessionState`] with a growing `version`, not deltas.

mod artwork;
mod msg;
mod session;
mod track;

pub use artwork::*;
pub use msg::*;
pub use session::*;
pub use track::*;

/// Bumped with every incompatible change to the messages.
pub const PROTOCOL_VERSION: u32 = 2;

/// Milliseconds on the server's monotonic clock since the process started.
pub type ServerTime = i64;
