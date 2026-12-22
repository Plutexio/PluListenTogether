//! One WebSocket connection: `AwaitHello` -> `AwaitJoin` -> `InSession`.

use std::net::IpAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use axum::extract::ws::{Message, WebSocket};
use plulistentogether_protocol::{
    ClientMsg, ErrorCode, ErrorInfo, MemberId, PROTOCOL_VERSION, ServerMsg, Source,
};
use tokio::sync::{broadcast, mpsc};
use tokio::time::{Instant, interval_at, sleep_until, timeout};

use crate::actor::{JoinedSession, SessionHandle};
use crate::app::AppState;
use crate::media::ytdlp::source_of_url;
use crate::registry::Joinable;
use crate::session::MAX_ADD;
use crate::validate;

pub const SEARCH_LIMIT: usize = 10;
const PING_EVERY: Duration = Duration::from_secs(30);
const FETCH_TIMEOUT: Duration = Duration::from_secs(20);
const MAX_NICK_CHARS: usize = 32;
/// A connection that fails to log in this many times is closed.
pub const MAX_FAILED_JOINS_PER_CONNECTION: u32 = 3;
/// Searches and link lookups one connection may have running at once.
pub const MAX_PENDING_FETCHES_PER_CONNECTION: usize = 2;
/// Largest message (and frame) a client may send. A hundred-track `Add` is
/// about 40 KiB, so this leaves plenty of room.
pub const MAX_MESSAGE_BYTES: usize = 256 * 1024;
/// How long a connection may take from opening to being in a session.
pub const JOIN_DEADLINE: Duration = Duration::from_secs(30);
/// A client that does not read for this long is dropped.
pub const SEND_TIMEOUT: Duration = Duration::from_secs(10);
/// Messages per second after which a connection is closed. A client syncing
/// its clock sends bursts of pings, so this is generous.
pub const MAX_MESSAGES_PER_SEC: u32 = 50;
/// `RequestState` more often than this is ignored.
pub const STATE_REQUEST_MIN_INTERVAL: Duration = Duration::from_secs(1);

enum Conn {
    AwaitHello,
    AwaitJoin,
    InSession {
        handle: SessionHandle,
        member: MemberId,
        events: broadcast::Receiver<Arc<str>>,
    },
}

fn error(code: ErrorCode, message: &str) -> ServerMsg {
    ServerMsg::Error {
        error: ErrorInfo::new(code, message),
    }
}

async fn send(socket: &mut WebSocket, msg: &ServerMsg) -> bool {
    let text = serde_json::to_string(msg).expect("server messages serialize");
    send_text(socket, &text).await
}

/// Sends an already serialized message. `false` when the connection is gone or
/// does not take it within [`SEND_TIMEOUT`].
async fn send_text(socket: &mut WebSocket, text: &str) -> bool {
    matches!(
        timeout(SEND_TIMEOUT, socket.send(Message::text(text))).await,
        Ok(Ok(()))
    )
}

async fn next_event(conn: &mut Conn) -> Result<Arc<str>, broadcast::error::RecvError> {
    match conn {
        Conn::InSession { events, .. } => events.recv().await,
        _ => std::future::pending().await,
    }
}

/// `_guards` (connection limits) stay alive as long as the connection.
pub async fn handle<G>(mut socket: WebSocket, state: AppState, ip: IpAddr, _guards: G) {
    let mut conn = Conn::AwaitHello;
    let join_deadline = Instant::now() + state.limits.join_deadline;
    let mut window_start = Instant::now();
    let mut window_count = 0u32;
    let mut last_state_request: Option<Instant> = None;
    let mut failed_joins = 0u32;
    let pending_fetches = Arc::new(AtomicUsize::new(0));
    // Results of searches and link resolving come back through here, so a slow
    // yt-dlp never blocks the connection.
    let (out_tx, mut out_rx) = mpsc::channel::<ServerMsg>(32);
    let mut ping = interval_at(Instant::now() + PING_EVERY, PING_EVERY);

    loop {
        tokio::select! {
            frame = socket.recv() => {
                let Some(Ok(frame)) = frame else { break };
                let text = match frame {
                    Message::Text(t) => t,
                    Message::Close(_) => break,
                    Message::Ping(_) | Message::Pong(_) => continue,
                    Message::Binary(_) => {
                        if !send(&mut socket, &error(ErrorCode::BadMessage, "binary frames are not supported")).await { break }
                        continue;
                    }
                };
                let now = Instant::now();
                if now.duration_since(window_start) >= Duration::from_secs(1) {
                    window_start = now;
                    window_count = 0;
                }
                window_count += 1;
                if window_count > MAX_MESSAGES_PER_SEC {
                    send(&mut socket, &error(ErrorCode::BadMessage, "too many messages")).await;
                    break;
                }
                let msg = match serde_json::from_str::<ClientMsg>(&text) {
                    Ok(m) => m,
                    Err(e) => {
                        let reply = error(ErrorCode::BadMessage, &format!("cannot parse message: {e}"));
                        if !send(&mut socket, &reply).await { break }
                        continue;
                    }
                };
                if matches!(msg, ClientMsg::RequestState) {
                    if last_state_request
                        .is_some_and(|t| now.duration_since(t) < STATE_REQUEST_MIN_INTERVAL)
                    {
                        continue;
                    }
                    last_state_request = Some(now);
                }
                match on_message(msg, &mut conn, &state, &out_tx, ip, &mut failed_joins, &pending_fetches)
                    .await {
                    Step::Reply(replies) => {
                        let mut open = true;
                        for r in replies {
                            if !send(&mut socket, &r).await { open = false; break }
                        }
                        if !open { break }
                    }
                    Step::ReplyAndClose(r) => {
                        send(&mut socket, &r).await;
                        break;
                    }
                }
            }
            event = next_event(&mut conn) => match event {
                Ok(msg) => if !send_text(&mut socket, &msg).await { break },
                Err(broadcast::error::RecvError::Lagged(_)) => {
                    // We missed some states: the full snapshot replaces them.
                    let Conn::InSession { handle, .. } = &conn else { continue };
                    match handle.snapshot().await {
                        Some(s) => if !send(&mut socket, &ServerMsg::State { state: s }).await { break },
                        None => break,
                    }
                }
                Err(broadcast::error::RecvError::Closed) => {
                    send(&mut socket, &error(ErrorCode::NoSuchSession, "the session has expired")).await;
                    break;
                }
            },
            Some(msg) = out_rx.recv() => {
                if !send(&mut socket, &msg).await { break }
            }
            _ = ping.tick() => {
                if !matches!(
                    timeout(SEND_TIMEOUT, socket.send(Message::Ping(Vec::new().into()))).await,
                    Ok(Ok(()))
                ) { break }
            }
            () = sleep_until(join_deadline), if !matches!(conn, Conn::InSession { .. }) => {
                // Nobody joined in time: do not keep the slot.
                break;
            }
        }
    }
    // Whatever way the connection ended, the member leaves the session.
    if let Conn::InSession { handle, member, .. } = conn {
        handle.leave(member).await;
    }
}

enum Step {
    Reply(Vec<ServerMsg>),
    ReplyAndClose(ServerMsg),
}

fn one(msg: ServerMsg) -> Step {
    Step::Reply(vec![msg])
}

fn clean_nick(nick: &str) -> Result<String, ErrorInfo> {
    let n = nick.trim();
    let len = n.chars().count();
    if len == 0 || len > MAX_NICK_CHARS {
        return Err(ErrorInfo::new(
            ErrorCode::InvalidName,
            "the nick must be 1 to 32 characters",
        ));
    }
    Ok(n.to_owned())
}

async fn enter(joinable: Result<Joinable, ErrorInfo>, nick: &str, conn: &mut Conn) -> ServerMsg {
    let result = async {
        let nick = clean_nick(nick)?;
        let Joinable {
            handle,
            media_token,
            room_id,
        } = joinable?;
        let JoinedSession {
            member_id,
            state,
            events,
        } = handle
            .join(nick)
            .await
            .ok_or_else(|| ErrorInfo::new(ErrorCode::NoSuchSession, "the session has expired"))??;
        Ok::<_, ErrorInfo>((handle, member_id, media_token, room_id, state, events))
    }
    .await;
    match result {
        Ok((handle, member, media_token, room_id, state, events)) => {
            *conn = Conn::InSession {
                handle,
                member,
                events,
            };
            ServerMsg::Joined {
                member_id: member,
                media_token,
                state,
                room_id: Some(room_id),
            }
        }
        Err(error) => ServerMsg::Error { error },
    }
}

/// Enters the session, or answers with the error. Too many failed logins on
/// one connection close it.
async fn login_step(
    joinable: Result<Joinable, ErrorInfo>,
    nick: &str,
    conn: &mut Conn,
    failed_joins: &mut u32,
) -> Step {
    if let Err(e) = &joinable
        && matches!(
            e.code,
            ErrorCode::BadServerKey | ErrorCode::BadPassword | ErrorCode::TooManyAttempts
        )
    {
        *failed_joins += 1;
    }
    let reply = enter(joinable, nick, conn).await;
    if *failed_joins >= MAX_FAILED_JOINS_PER_CONNECTION {
        Step::ReplyAndClose(reply)
    } else {
        one(reply)
    }
}

async fn on_message(
    msg: ClientMsg,
    conn: &mut Conn,
    state: &AppState,
    out: &mpsc::Sender<ServerMsg>,
    ip: IpAddr,
    failed_joins: &mut u32,
    pending_fetches: &Arc<AtomicUsize>,
) -> Step {
    // Ping works in every state.
    if let ClientMsg::Ping { client_time } = msg {
        return one(ServerMsg::Pong {
            client_time,
            server_time: state.clock.now(),
        });
    }
    match (&*conn, msg) {
        (Conn::AwaitHello, ClientMsg::Hello { protocol }) => {
            if protocol != PROTOCOL_VERSION {
                return Step::ReplyAndClose(error(
                    ErrorCode::ProtocolMismatch,
                    &format!("server speaks protocol {PROTOCOL_VERSION}, client {protocol}"),
                ));
            }
            *conn = Conn::AwaitJoin;
            one(ServerMsg::Welcome {
                protocol: PROTOCOL_VERSION,
            })
        }
        (Conn::AwaitHello, _) => one(error(ErrorCode::BadMessage, "expected hello first")),
        (_, ClientMsg::Hello { .. }) => one(error(ErrorCode::BadMessage, "already said hello")),
        (
            Conn::AwaitJoin,
            ClientMsg::CreateSession {
                server_key,
                name,
                password,
                nick,
                room_id,
            },
        ) => {
            // Check the nick first: a session created for a join that then
            // fails would block its name until it expires.
            if let Err(error) = clean_nick(&nick) {
                return one(ServerMsg::Error { error });
            }
            let joinable = state
                .registry
                .create(
                    &server_key,
                    &name,
                    &password,
                    room_id.as_deref(),
                    ip,
                    &state.limits,
                )
                .await;
            login_step(joinable, &nick, conn, failed_joins).await
        }
        (
            Conn::AwaitJoin,
            ClientMsg::JoinSession {
                name,
                password,
                nick,
            },
        ) => {
            let joinable = state
                .registry
                .join(&name, &password, ip, &state.limits)
                .await;
            login_step(joinable, &nick, conn, failed_joins).await
        }
        (Conn::AwaitJoin, _) => one(error(ErrorCode::NotInSession, "join a session first")),
        (
            Conn::InSession { .. },
            ClientMsg::CreateSession { .. } | ClientMsg::JoinSession { .. },
        ) => one(error(ErrorCode::AlreadyInSession, "already in a session")),
        (Conn::InSession { handle, member, .. }, msg) => match msg {
            ClientMsg::Command {
                request_id,
                command,
            } => match handle.command(*member, command).await {
                Some(result) => one(ServerMsg::CommandResult {
                    request_id,
                    error: result.err(),
                }),
                None => {
                    Step::ReplyAndClose(error(ErrorCode::NoSuchSession, "the session has expired"))
                }
            },
            ClientMsg::Status { status } => {
                handle.status(*member, status).await;
                Step::Reply(Vec::new())
            }
            ClientMsg::RequestState => match handle.snapshot().await {
                Some(state) => one(ServerMsg::State { state }),
                None => {
                    Step::ReplyAndClose(error(ErrorCode::NoSuchSession, "the session has expired"))
                }
            },
            ClientMsg::Search {
                request_id,
                source,
                query,
            } => {
                if source == Source::Spotify {
                    return one(failed(
                        request_id,
                        ErrorCode::UnsupportedSource,
                        "spotify is searched by the client",
                    ));
                }
                let Some(pending) = PendingFetch::start(pending_fetches) else {
                    return one(too_many_requests(request_id, ErrorCode::SearchFailed));
                };
                let (fetcher, out, slots) = (
                    state.fetcher.clone(),
                    out.clone(),
                    state.limits.fetches.clone(),
                );
                tokio::spawn(async move {
                    let _pending = pending;
                    let reply = match timeout(FETCH_TIMEOUT, async {
                        let _slot = slots.acquire_owned().await;
                        fetcher.search(source, &query, SEARCH_LIMIT).await
                    })
                    .await
                    {
                        Ok(Ok(tracks)) => ServerMsg::SearchResults {
                            request_id,
                            tracks: validate::addable(tracks),
                        },
                        Ok(Err(e)) => {
                            failed(request_id, ErrorCode::SearchFailed, &format!("{e:#}"))
                        }
                        Err(_) => failed(request_id, ErrorCode::SearchFailed, "search timed out"),
                    };
                    let _ = out.send(reply).await;
                });
                Step::Reply(Vec::new())
            }
            ClientMsg::Resolve { request_id, url } => {
                if source_of_url(&url).is_none() {
                    return one(failed(
                        request_id,
                        ErrorCode::UnsupportedSource,
                        "only YouTube and SoundCloud links can be resolved by the server",
                    ));
                }
                let Some(pending) = PendingFetch::start(pending_fetches) else {
                    return one(too_many_requests(request_id, ErrorCode::ResolveFailed));
                };
                let (fetcher, out, slots) = (
                    state.fetcher.clone(),
                    out.clone(),
                    state.limits.fetches.clone(),
                );
                tokio::spawn(async move {
                    let _pending = pending;
                    let reply = match timeout(FETCH_TIMEOUT, async {
                        let _slot = slots.acquire_owned().await;
                        fetcher.resolve(&url, MAX_ADD).await
                    })
                    .await
                    {
                        Ok(Ok(r)) => ServerMsg::Resolved {
                            request_id,
                            tracks: validate::addable(r.tracks),
                            truncated: r.truncated,
                        },
                        Ok(Err(e)) => {
                            failed(request_id, ErrorCode::ResolveFailed, &format!("{e:#}"))
                        }
                        Err(_) => {
                            failed(request_id, ErrorCode::ResolveFailed, "resolving timed out")
                        }
                    };
                    let _ = out.send(reply).await;
                });
                Step::Reply(Vec::new())
            }
            // Handled above.
            ClientMsg::Hello { .. }
            | ClientMsg::Ping { .. }
            | ClientMsg::CreateSession { .. }
            | ClientMsg::JoinSession { .. } => unreachable!("handled before"),
        },
    }
}

/// One search or lookup of a connection in progress; counts itself out when
/// dropped, however the task ends.
struct PendingFetch(Arc<AtomicUsize>);

impl PendingFetch {
    fn start(counter: &Arc<AtomicUsize>) -> Option<PendingFetch> {
        let before = counter.fetch_add(1, Ordering::SeqCst);
        let guard = PendingFetch(counter.clone());
        (before < MAX_PENDING_FETCHES_PER_CONNECTION).then_some(guard)
    }
}

impl Drop for PendingFetch {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

fn too_many_requests(request_id: u64, code: ErrorCode) -> ServerMsg {
    failed(request_id, code, "too many requests at once")
}

fn failed(request_id: u64, code: ErrorCode, message: &str) -> ServerMsg {
    ServerMsg::RequestFailed {
        request_id,
        error: ErrorInfo::new(code, message),
    }
}
