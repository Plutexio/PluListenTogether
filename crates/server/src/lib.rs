//! PluListenTogether session server.

pub mod actor;
pub mod app;
pub mod clock;
pub mod config;
pub mod limits;
pub mod media;
pub mod registry;
pub mod session;
pub mod validate;
pub mod ws;

pub use app::{AppState, router};

/// Serves the app on an already bound listener until the task is dropped.
pub async fn serve(listener: tokio::net::TcpListener, state: AppState) -> std::io::Result<()> {
    axum::serve(
        listener,
        router(state).into_make_service_with_connect_info::<std::net::SocketAddr>(),
    )
    .await
}
