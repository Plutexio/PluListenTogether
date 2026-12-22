//! The WebSocket connection to the server: handshake, request/response
//! matching, clock pings and automatic reconnection.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Once};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use plulistentogether_protocol::{
    ClientMsg, Command, ErrorCode, ErrorInfo, MemberId, MemberStatus, Notice, PROTOCOL_VERSION,
    ServerMsg, SessionState, Source, Track, valid_room_id,
};
use tokio::sync::{broadcast, mpsc, oneshot, watch};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::HeaderValue;
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;

use crate::USER_AGENT;
use crate::clock::{ClockSync, LocalClock};

/// Reconnect delays in seconds; the last one repeats forever.
const BACKOFF_S: [u64; 5] = [1, 2, 4, 8, 15];
/// The first this many pings are sent every second, later ones every 5 s.
const FAST_PINGS: u32 = 10;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(25);
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
/// The largest message or frame accepted from the server.
const MAX_SERVER_MESSAGE_BYTES: usize = 16 << 20;
/// No message at all (pongs arrive every 5 s at worst) for this long means the
/// connection is dead even though the OS has not noticed.
const SILENCE_LIMIT: Duration = Duration::from_secs(15);

#[derive(Debug, Clone, PartialEq)]
pub enum JoinRequest {
    Create {
        server_key: String,
        name: String,
        password: String,
        nick: String,
        /// The id to give the session, if it was known before.
        room_id: Option<String>,
    },
    Join {
        name: String,
        password: String,
        nick: String,
    },
}

impl JoinRequest {
    fn message(&self) -> ClientMsg {
        match self.clone() {
            JoinRequest::Create {
                server_key,
                name,
                password,
                nick,
                room_id,
            } => ClientMsg::CreateSession {
                server_key,
                name,
                password,
                nick,
                room_id,
            },
            JoinRequest::Join {
                name,
                password,
                nick,
            } => ClientMsg::JoinSession {
                name,
                password,
                nick,
            },
        }
    }

    /// After a reconnect the session exists, so even a `Create` rejoins.
    fn as_join(&self) -> JoinRequest {
        match self.clone() {
            JoinRequest::Create {
                name,
                password,
                nick,
                ..
            } => JoinRequest::Join {
                name,
                password,
                nick,
            },
            join => join,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum ConnStatus {
    Connecting,
    Connected,
    Reconnecting { attempt: u32, last_error: String },
    Failed(ErrorInfo),
}

enum Reply {
    Command(Option<ErrorInfo>),
    Search(Vec<Track>),
    Resolved(Vec<Track>, bool),
    Failed(ErrorInfo),
}

#[derive(Default)]
struct Shared {
    /// Present only while joined; `None` means "not connected".
    sink: Option<mpsc::UnboundedSender<ClientMsg>>,
    pending: HashMap<u64, oneshot::Sender<Reply>>,
}

struct Inner {
    status: watch::Sender<ConnStatus>,
    session: watch::Sender<Option<SessionState>>,
    notices: broadcast::Sender<Notice>,
    clock_sync: Arc<Mutex<ClockSync>>,
    media_token: Mutex<Option<String>>,
    member_id: Mutex<Option<MemberId>>,
    room_id: Mutex<Option<String>>,
    last_status: Mutex<Option<MemberStatus>>,
    shared: Mutex<Shared>,
    next_request: AtomicU64,
    closed: watch::Sender<bool>,
}

/// A cheap handle; clones share the same connection.
#[derive(Clone)]
pub struct Connection {
    inner: Arc<Inner>,
}

fn local_error(msg: &str) -> ErrorInfo {
    // The protocol has no code for client-side failures and we do not add one.
    ErrorInfo::new(ErrorCode::BadMessage, msg)
}

/// rustls needs a process-wide crypto provider; we use `ring` everywhere.
pub fn install_crypto_provider() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        // Deprecated only because it lacks post-quantum suites, which we do not need.
        #[allow(deprecated)]
        let provider = rustls::crypto::ring::default_provider();
        let _ = provider.install_default();
    });
}

impl Connection {
    /// Spawns the connection task on the current tokio runtime.
    pub fn start(url: String, join: JoinRequest, clock: LocalClock) -> Connection {
        install_crypto_provider();
        let inner = Arc::new(Inner {
            status: watch::channel(ConnStatus::Connecting).0,
            session: watch::channel(None).0,
            notices: broadcast::channel(64).0,
            clock_sync: Arc::new(Mutex::new(ClockSync::new())),
            media_token: Mutex::new(None),
            member_id: Mutex::new(None),
            room_id: Mutex::new(None),
            last_status: Mutex::new(None),
            shared: Mutex::new(Shared::default()),
            next_request: AtomicU64::new(1),
            closed: watch::channel(false).0,
        });
        tokio::spawn(run(inner.clone(), url, join, clock));
        Connection { inner }
    }

    pub fn status(&self) -> watch::Receiver<ConnStatus> {
        self.inner.status.subscribe()
    }

    pub fn session(&self) -> watch::Receiver<Option<SessionState>> {
        self.inner.session.subscribe()
    }

    pub fn notices(&self) -> broadcast::Receiver<Notice> {
        self.inner.notices.subscribe()
    }

    pub fn clock_sync(&self) -> Arc<Mutex<ClockSync>> {
        self.inner.clock_sync.clone()
    }

    pub fn media_token(&self) -> Option<String> {
        self.inner.media_token.lock().unwrap().clone()
    }

    pub fn member_id(&self) -> Option<MemberId> {
        *self.inner.member_id.lock().unwrap()
    }

    /// The secret id of the session; `None` before joining and with a server
    /// that does not give one.
    pub fn room_id(&self) -> Option<String> {
        self.inner.room_id.lock().unwrap().clone()
    }

    async fn request(&self, build: impl FnOnce(u64) -> ClientMsg) -> Result<Reply, ErrorInfo> {
        let id = self.inner.next_request.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        {
            let mut shared = self.inner.shared.lock().unwrap();
            let Some(sink) = shared.sink.clone() else {
                return Err(local_error("not connected"));
            };
            shared.pending.insert(id, tx);
            if sink.send(build(id)).is_err() {
                shared.pending.remove(&id);
                return Err(local_error("not connected"));
            }
        }
        match tokio::time::timeout(REQUEST_TIMEOUT, rx).await {
            Ok(Ok(reply)) => Ok(reply),
            // The sender was dropped: the connection went away.
            Ok(Err(_)) => Err(local_error("not connected")),
            Err(_) => {
                self.inner.shared.lock().unwrap().pending.remove(&id);
                Err(local_error("timeout"))
            }
        }
    }

    pub async fn command(&self, cmd: Command) -> Result<(), ErrorInfo> {
        match self
            .request(|request_id| ClientMsg::Command {
                request_id,
                command: cmd,
            })
            .await?
        {
            Reply::Command(None) => Ok(()),
            Reply::Command(Some(e)) | Reply::Failed(e) => Err(e),
            _ => Err(local_error("unexpected reply")),
        }
    }

    pub async fn search(&self, source: Source, query: String) -> Result<Vec<Track>, ErrorInfo> {
        match self
            .request(|request_id| ClientMsg::Search {
                request_id,
                source,
                query,
            })
            .await?
        {
            Reply::Search(tracks) => Ok(tracks),
            Reply::Failed(e) => Err(e),
            _ => Err(local_error("unexpected reply")),
        }
    }

    pub async fn resolve(&self, url: String) -> Result<(Vec<Track>, bool), ErrorInfo> {
        match self
            .request(|request_id| ClientMsg::Resolve { request_id, url })
            .await?
        {
            Reply::Resolved(tracks, truncated) => Ok((tracks, truncated)),
            Reply::Failed(e) => Err(e),
            _ => Err(local_error("unexpected reply")),
        }
    }

    /// Remembers `status` and sends it now (and again after every rejoin).
    pub fn report_status(&self, status: MemberStatus) {
        // Hold the status lock while sending so a concurrent rejoin cannot
        // overtake us with an older value.
        let mut last = self.inner.last_status.lock().unwrap();
        *last = Some(status.clone());
        if let Some(sink) = &self.inner.shared.lock().unwrap().sink {
            let _ = sink.send(ClientMsg::Status { status });
        }
    }

    pub fn close(&self) {
        let _ = self.inner.closed.send(true);
    }
}

/// Why one connection attempt ended.
enum Ended {
    Fatal(ErrorInfo),
    Retry(String),
    Closed,
}

fn is_fatal(code: ErrorCode) -> bool {
    use ErrorCode::*;
    matches!(
        code,
        ProtocolMismatch
            | BadServerKey
            | BadPassword
            | InvalidName
            | SessionExists
            | NoSuchSession
            | SessionFull
            | WeakPassword
            | TooManyAttempts
    )
}

async fn run(inner: Arc<Inner>, url: String, join: JoinRequest, clock: LocalClock) {
    let mut join = join;
    let mut attempt = 0u32;
    let mut closed = inner.closed.subscribe();
    loop {
        let mut joined_once = false;
        let ended = tokio::select! {
            r = connect_once(&inner, &url, &join, clock, &mut joined_once) => r,
            _ = closed.wait_for(|c| *c) => Ended::Closed,
        };
        // Whatever happened, nothing can be sent or answered any more.
        {
            let mut shared = inner.shared.lock().unwrap();
            shared.sink = None;
            shared.pending.clear();
        }
        if joined_once {
            attempt = 0;
            join = join.as_join();
        }
        match ended {
            Ended::Closed => return,
            Ended::Fatal(e) => {
                tracing::error!(code = ?e.code, "connection failed: {}", e.message);
                inner.status.send_replace(ConnStatus::Failed(e));
                return;
            }
            Ended::Retry(reason) => {
                attempt += 1;
                tracing::warn!(attempt, "connection lost: {reason}");
                inner.status.send_replace(ConnStatus::Reconnecting {
                    attempt,
                    last_error: reason,
                });
                let delay = BACKOFF_S[(attempt as usize - 1).min(BACKOFF_S.len() - 1)];
                tokio::select! {
                    _ = tokio::time::sleep(Duration::from_secs(delay)) => {}
                    _ = closed.wait_for(|c| *c) => return,
                }
            }
        }
    }
}

type Ws =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

async fn next_server_msg(ws: &mut Ws) -> Result<ServerMsg, String> {
    loop {
        match ws.next().await {
            Some(Ok(Message::Text(t))) => {
                return serde_json::from_str(&t).map_err(|e| format!("bad message: {e}"));
            }
            Some(Ok(Message::Close(_))) | None => return Err("connection closed".into()),
            Some(Err(e)) => return Err(e.to_string()),
            Some(Ok(_)) => {}
        }
    }
}

async fn send_msg(ws: &mut Ws, msg: &ClientMsg) -> Result<(), String> {
    let text = serde_json::to_string(msg).expect("serializable");
    ws.send(Message::text(text))
        .await
        .map_err(|e| e.to_string())
}

async fn connect_once(
    inner: &Arc<Inner>,
    url: &str,
    join: &JoinRequest,
    clock: LocalClock,
    joined_once: &mut bool,
) -> Ended {
    match connect_inner(inner, url, join, clock, joined_once).await {
        Ok(never) => match never {},
        Err(e) => e,
    }
}

async fn connect_inner(
    inner: &Arc<Inner>,
    url: &str,
    join: &JoinRequest,
    clock: LocalClock,
    joined_once: &mut bool,
) -> Result<std::convert::Infallible, Ended> {
    let retry = |e: String| Ended::Retry(e);
    let mut request = url
        .into_client_request()
        .map_err(|e| Ended::Fatal(local_error(&format!("bad server url: {e}"))))?;
    request
        .headers_mut()
        .insert("User-Agent", HeaderValue::from_static(USER_AGENT));
    // Whatever the server sends is held in memory: cap it. A session state
    // is a few hundred KB at the very most.
    let config = WebSocketConfig::default()
        .max_message_size(Some(MAX_SERVER_MESSAGE_BYTES))
        .max_frame_size(Some(MAX_SERVER_MESSAGE_BYTES));
    let (mut ws, _) = tokio::time::timeout(
        HANDSHAKE_TIMEOUT,
        tokio_tungstenite::connect_async_with_config(request, Some(config), false),
    )
    .await
    .map_err(|_| retry("connect timeout".into()))?
    .map_err(|e| retry(e.to_string()))?;

    // Handshake: Hello -> Welcome, then create/join -> Joined.
    let handshake = async {
        send_msg(
            &mut ws,
            &ClientMsg::Hello {
                protocol: PROTOCOL_VERSION,
            },
        )
        .await
        .map_err(Ended::Retry)?;
        loop {
            match next_server_msg(&mut ws).await.map_err(Ended::Retry)? {
                ServerMsg::Welcome { .. } => break,
                ServerMsg::Error { error } => return Err(fatal_or_retry(error)),
                _ => {}
            }
        }
        send_msg(&mut ws, &join.message())
            .await
            .map_err(Ended::Retry)?;
        loop {
            match next_server_msg(&mut ws).await.map_err(Ended::Retry)? {
                ServerMsg::Joined {
                    member_id,
                    media_token,
                    state,
                    room_id,
                } => return Ok((member_id, media_token, room_id, state)),
                ServerMsg::Error { error } => return Err(fatal_or_retry(error)),
                _ => {}
            }
        }
    };
    let (member_id, media_token, room_id, state) =
        tokio::time::timeout(HANDSHAKE_TIMEOUT, handshake)
            .await
            .map_err(|_| retry("handshake timeout".into()))??;

    // Joined.
    *joined_once = true;
    let (sink_tx, mut sink_rx) = mpsc::unbounded_channel();
    *inner.member_id.lock().unwrap() = Some(member_id);
    *inner.media_token.lock().unwrap() = Some(media_token);
    *inner.room_id.lock().unwrap() = room_id.filter(|id| valid_room_id(id));
    let mut version = state.version;
    inner.session.send_replace(Some(state));
    {
        // Lock order: last_status, then shared (same as `report_status`).
        let last = inner.last_status.lock().unwrap();
        if let Some(status) = last.clone() {
            let _ = sink_tx.send(ClientMsg::Status { status });
        }
        inner.shared.lock().unwrap().sink = Some(sink_tx);
    }
    inner.status.send_replace(ConnStatus::Connected);
    tracing::info!(member_id, "joined the session");

    let mut pings = 0u32;
    let mut next_ping = tokio::time::Instant::now();
    let mut last_rx = tokio::time::Instant::now();
    loop {
        tokio::select! {
            msg = next_server_msg(&mut ws) => {
                last_rx = tokio::time::Instant::now();
                match msg.map_err(Ended::Retry)? {
                    ServerMsg::Pong { client_time, server_time } => {
                        let now = clock.now_ns();
                        inner.clock_sync.lock().unwrap().add_sample(client_time, server_time, now);
                    }
                    ServerMsg::State { state } => {
                        if state.version > version {
                            version = state.version;
                            inner.session.send_replace(Some(state));
                        }
                    }
                    ServerMsg::Notice { notice } => {
                        let _ = inner.notices.send(notice);
                    }
                    ServerMsg::CommandResult { request_id, error } => {
                        resolve_pending(inner, request_id, Reply::Command(error));
                    }
                    ServerMsg::SearchResults { request_id, tracks } => {
                        resolve_pending(inner, request_id, Reply::Search(tracks));
                    }
                    ServerMsg::Resolved { request_id, tracks, truncated } => {
                        resolve_pending(inner, request_id, Reply::Resolved(tracks, truncated));
                    }
                    ServerMsg::RequestFailed { request_id, error } => {
                        resolve_pending(inner, request_id, Reply::Failed(error));
                    }
                    ServerMsg::Error { error } => {
                        tracing::warn!(code = ?error.code, "server error: {}", error.message);
                    }
                    ServerMsg::Welcome { .. } | ServerMsg::Joined { .. } => {}
                }
            }
            Some(msg) = sink_rx.recv() => {
                send_msg(&mut ws, &msg).await.map_err(Ended::Retry)?;
            }
            _ = tokio::time::sleep_until(next_ping) => {
                if last_rx.elapsed() > SILENCE_LIMIT {
                    return Err(Ended::Retry("no reply from the server".into()));
                }
                send_msg(&mut ws, &ClientMsg::Ping { client_time: clock.now_ns() })
                    .await
                    .map_err(Ended::Retry)?;
                pings += 1;
                let every = if pings < FAST_PINGS { 1 } else { 5 };
                next_ping += Duration::from_secs(every);
            }
        }
    }
}

fn fatal_or_retry(error: ErrorInfo) -> Ended {
    if is_fatal(error.code) {
        Ended::Fatal(error)
    } else {
        Ended::Retry(format!("{:?}: {}", error.code, error.message))
    }
}

fn resolve_pending(inner: &Inner, id: u64, reply: Reply) {
    let tx = inner.shared.lock().unwrap().pending.remove(&id);
    if let Some(tx) = tx {
        let _ = tx.send(reply);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bad_password_and_too_many_attempts_are_fatal() {
        // An expired session answers BadPassword: retrying would loop forever
        // and, with a wrong password, feed the server's attempt limit.
        for code in [
            ErrorCode::BadPassword,
            ErrorCode::TooManyAttempts,
            ErrorCode::WeakPassword,
            ErrorCode::SessionFull,
        ] {
            assert!(
                matches!(fatal_or_retry(ErrorInfo::new(code, "x")), Ended::Fatal(_)),
                "{code:?}"
            );
        }
        assert!(matches!(
            fatal_or_retry(ErrorInfo::new(ErrorCode::BadMessage, "x")),
            Ended::Retry(_)
        ));
    }
}
