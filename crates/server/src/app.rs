//! The HTTP router: `/health`, `/ws` and `/media`.

use std::sync::Arc;

use axum::Router;
use axum::extract::{Query, Request, State, WebSocketUpgrade};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use plulistentogether_protocol::{Source, TrackRef};
use serde::Deserialize;
use tower::ServiceExt;
use tower_http::services::ServeFile;

use crate::clock::ServerClock;
use crate::media::{Fetcher, MediaCache};
use crate::registry::Registry;
use crate::ws;

#[derive(Clone)]
pub struct AppState {
    pub registry: Arc<Registry>,
    pub fetcher: Arc<dyn Fetcher>,
    pub cache: Arc<MediaCache>,
    pub clock: ServerClock,
}

pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/health", get(|| async { "ok" }))
        .route("/ws", get(ws_upgrade))
        .route("/media", get(media))
        .with_state(state)
}

async fn ws_upgrade(State(state): State<AppState>, upgrade: WebSocketUpgrade) -> Response {
    upgrade
        // Commands and track lists are small; this only bounds abuse.
        .max_message_size(1 << 20)
        .on_upgrade(move |socket| ws::handle(socket, state))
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
    match bearer(&headers) {
        Some(token) if state.registry.token_valid(token) => {}
        _ => return StatusCode::UNAUTHORIZED.into_response(),
    }
    let track = TrackRef {
        source: q.source,
        id: q.id,
    };
    if track.source == Source::Spotify || !state.cache.contains(&track) {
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
