//! The HTTP router: `/health`, `/ws`, `/media` and `/sessions/status`.

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;

use axum::Extension;
use axum::Json;
use axum::Router;
use axum::extract::connect_info::ConnectInfo;
use axum::extract::{DefaultBodyLimit, Query, Request, State, WebSocketUpgrade};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use plulistentogether_protocol::{MAX_STATUS_IDS, Source, StatusRequest, StatusResponse, TrackRef};
use serde::Deserialize;
use tower::ServiceExt;
use tower_http::services::ServeFile;

use crate::clock::ServerClock;
use crate::limits::Limits;
use crate::media::{Fetcher, MediaCache};
use crate::registry::Registry;
use crate::validate;
use crate::ws;

/// Twenty room ids are well under this.
const MAX_STATUS_BODY_BYTES: usize = 4 * 1024;

#[derive(Clone)]
pub struct AppState {
    pub registry: Arc<Registry>,
    pub fetcher: Arc<dyn Fetcher>,
    pub cache: Arc<MediaCache>,
    pub clock: ServerClock,
    pub limits: Arc<Limits>,
    /// Header carrying the real client IP when the server sits behind a proxy
    /// that sets it (Cloudflare: `cf-connecting-ip`). `None` trusts only the
    /// socket address.
    pub client_ip_header: Option<String>,
}

pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/health", get(|| async { "ok" }))
        .route("/ws", get(ws_upgrade))
        .route("/media", get(media))
        .route(
            "/sessions/status",
            post(session_status).layer(DefaultBodyLimit::max(MAX_STATUS_BODY_BYTES)),
        )
        .with_state(state)
}

/// The address a client is rate limited by: the configured proxy header when
/// it holds an IP, else the peer of the socket, else `0.0.0.0`. IPv6 addresses
/// count by their /64 network, since one subscriber usually holds a whole /64
/// and could otherwise take a fresh address for every attempt.
pub fn client_ip(headers: &HeaderMap, peer: Option<SocketAddr>, header: Option<&str>) -> IpAddr {
    let ip = header
        .and_then(|name| headers.get(name)?.to_str().ok()?.trim().parse().ok())
        .or(peer.map(|p| p.ip()))
        .unwrap_or(IpAddr::V4(Ipv4Addr::UNSPECIFIED));
    match ip {
        IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => IpAddr::V4(v4),
            None => IpAddr::V6((u128::from(v6) & !((1u128 << 64) - 1)).into()),
        },
        v4 => v4,
    }
}

async fn ws_upgrade(
    State(state): State<AppState>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    headers: HeaderMap,
    upgrade: WebSocketUpgrade,
) -> Response {
    let ip = client_ip(
        &headers,
        peer.map(|Extension(ConnectInfo(addr))| addr),
        state.client_ip_header.as_deref(),
    );
    // Both limits are held until the connection ends.
    let Some(guards) = state.limits.connection_guards(ip) else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    upgrade
        .max_message_size(ws::MAX_MESSAGE_BYTES)
        .max_frame_size(ws::MAX_MESSAGE_BYTES)
        .on_upgrade(move |socket| ws::handle(socket, state, ip, guards))
}

/// Which of the sessions the caller knows the secret ids of are alive. The
/// ids are secrets, so nothing about the request is logged.
async fn session_status(
    State(state): State<AppState>,
    Json(request): Json<StatusRequest>,
) -> Response {
    if request.room_ids.len() > MAX_STATUS_IDS {
        return StatusCode::BAD_REQUEST.into_response();
    }
    let sessions = state.registry.room_status(&request.room_ids).await;
    (
        [(header::CACHE_CONTROL, "no-store")],
        Json(StatusResponse { sessions }),
    )
        .into_response()
}

#[derive(Deserialize)]
struct MediaQuery {
    source: Source,
    id: String,
}

fn bearer(headers: &HeaderMap) -> Option<&str> {
    headers
        .get(header::AUTHORIZATION)?
        .to_str()
        .ok()?
        .strip_prefix("Bearer ")
}

async fn media(
    State(state): State<AppState>,
    Query(q): Query<MediaQuery>,
    headers: HeaderMap,
    req: Request,
) -> Response {
    let token = match bearer(&headers) {
        Some(token) if state.registry.token_valid(token) => token,
        _ => return StatusCode::UNAUTHORIZED.into_response(),
    };
    let track = TrackRef {
        source: q.source,
        id: q.id,
    };
    // Only well-formed ids of downloadable sources that are in the queue of
    // the session the token belongs to.
    if track.source == Source::Spotify
        || !validate::check_id(track.source, &track.id)
        || !state.registry.token_allows(token, &track)
        || !state.cache.contains(&track)
    {
        return StatusCode::NOT_FOUND.into_response();
    }
    state.cache.touch(&track);
    let mime = "audio/mp4".parse().expect("valid mime");
    match ServeFile::new_with_mime(state.cache.path_for(&track), &mime)
        .oneshot(req)
        .await
    {
        Ok(response) => response.into_response(),
        Err(never) => match never {},
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn client_ip_prefers_header_only_when_configured() {
        let peer: SocketAddr = "192.0.2.7:5000".parse().unwrap();
        let mut h = HeaderMap::new();
        h.insert("cf-connecting-ip", "203.0.113.9".parse().unwrap());
        let ip = |h: &HeaderMap, peer, name| client_ip(h, peer, name);
        // Configured and valid.
        assert_eq!(
            ip(&h, Some(peer), Some("cf-connecting-ip")),
            "203.0.113.9".parse::<IpAddr>().unwrap()
        );
        // Garbage falls back to the peer.
        h.insert("cf-connecting-ip", "not an ip".parse().unwrap());
        assert_eq!(ip(&h, Some(peer), Some("cf-connecting-ip")), peer.ip());
        // Not configured: the header is ignored.
        h.insert("cf-connecting-ip", "203.0.113.9".parse().unwrap());
        assert_eq!(ip(&h, Some(peer), None), peer.ip());
        // Neither.
        assert_eq!(
            ip(&HeaderMap::new(), None, Some("cf-connecting-ip")),
            IpAddr::V4(Ipv4Addr::UNSPECIFIED)
        );
    }

    #[test]
    fn ipv6_counts_by_its_64_network() {
        let of = |s: &str| {
            let mut h = HeaderMap::new();
            h.insert("cf-connecting-ip", s.parse().unwrap());
            client_ip(&h, None, Some("cf-connecting-ip"))
        };
        assert_eq!(of("2001:db8:1:2::1"), of("2001:db8:1:2:ffff::9"));
        assert_ne!(of("2001:db8:1:2::1"), of("2001:db8:1:3::1"));
        assert_eq!(
            of("2001:db8:1:2::1"),
            "2001:db8:1:2::".parse::<IpAddr>().unwrap()
        );
        // IPv4-mapped addresses are plain IPv4.
        assert_eq!(
            of("::ffff:203.0.113.9"),
            "203.0.113.9".parse::<IpAddr>().unwrap()
        );
    }
}
