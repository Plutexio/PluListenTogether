use std::sync::Arc;

use anyhow::Context;
use plulistentogether_server::actor::ActorContext;
use plulistentogether_server::clock::ServerClock;
use plulistentogether_server::config::Config;
use plulistentogether_server::limits::Limits;
use plulistentogether_server::media::cache::Pins;
use plulistentogether_server::media::ytdlp::YtDlp;
use plulistentogether_server::media::{Downloads, Fetcher, MediaCache};
use plulistentogether_server::registry::Registry;
use plulistentogether_server::{AppState, serve};
use tracing_subscriber::EnvFilter;

/// Resolves on SIGTERM or Ctrl-C. As PID 1 in a container the process gets no
/// default SIGTERM handling, so `docker stop` would otherwise wait for SIGKILL.
async fn shutdown_signal() {
    use tokio::signal::unix::{SignalKind, signal};
    let mut term = signal(SignalKind::terminate()).expect("install SIGTERM handler");
    tokio::select! {
        _ = term.recv() => {}
        _ = tokio::signal::ctrl_c() => {}
    }
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let filter = EnvFilter::try_new(std::env::var("PLT_LOG").unwrap_or_else(|_| "info".into()))
        .unwrap_or_else(|_| EnvFilter::new("info"));
    tracing_subscriber::fmt().with_env_filter(filter).init();

    let config = Config::from_env()?;

    match tokio::process::Command::new(&config.ytdlp)
        .arg("--version")
        .output()
        .await
    {
        Ok(out) if out.status.success() => {
            tracing::info!("yt-dlp {}", String::from_utf8_lossy(&out.stdout).trim());
        }
        _ => tracing::warn!(
            "cannot run {}: searching and downloading from YouTube/SoundCloud will fail",
            config.ytdlp.display()
        ),
    }

    let pins = Pins::default();
    let cache = Arc::new(
        MediaCache::open(
            config.cache_dir.clone(),
            config.cache_limit_mb * 1024 * 1024,
            pins.clone(),
        )
        .with_context(|| format!("cannot open cache {}", config.cache_dir.display()))?,
    );
    let fetcher: Arc<dyn Fetcher> = Arc::new(YtDlp::new(config.ytdlp.clone()));
    let clock = ServerClock::new();
    let downloads = Downloads::new(
        fetcher.clone(),
        cache.clone(),
        config.download_concurrency,
        config.download_timeout,
    );
    let ctx = ActorContext {
        downloads,
        pins,
        clock,
        empty_ttl: config.empty_session_ttl,
    };
    let registry = Registry::new(config.server_key.clone(), ctx);
    let state = AppState {
        registry,
        fetcher,
        cache,
        clock,
        limits: Arc::new(
            Limits::new(
                config.auth_max_failures,
                config.auth_window,
                config.hash_concurrency,
            )
            .with_fetch_concurrency(config.fetch_concurrency)
            .with_max_connections(config.max_connections),
        ),
        client_ip_header: config.client_ip_header.clone(),
    };

    let listener = tokio::net::TcpListener::bind(config.listen)
        .await
        .with_context(|| format!("cannot listen on {}", config.listen))?;
    tracing::info!("listening on {}", config.listen);
    tokio::select! {
        result = serve(listener, state) => result?,
        () = shutdown_signal() => tracing::info!("shutting down"),
    }
    Ok(())
}
