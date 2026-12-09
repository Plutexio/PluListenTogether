//! Configuration from `PLT_*` environment variables.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::str::FromStr;
use std::time::Duration;

use anyhow::{Context, bail};

#[derive(Debug, Clone, PartialEq)]
pub struct Config {
    pub listen: SocketAddr,
    pub server_key: String,
    pub cache_dir: PathBuf,
    pub cache_limit_mb: u64,
    pub empty_session_ttl: Duration,
    pub download_concurrency: usize,
    pub download_timeout: Duration,
    pub ytdlp: PathBuf,
    /// Header with the real client IP behind a proxy; `None` when empty.
    pub client_ip_header: Option<String>,
    pub hash_concurrency: usize,
    pub fetch_concurrency: usize,
    pub max_connections: usize,
    pub auth_max_failures: u32,
    pub auth_window: Duration,
}

fn parse<T: FromStr>(
    get: &impl Fn(&str) -> Option<String>,
    name: &str,
    default: T,
) -> anyhow::Result<T>
where
    T::Err: std::error::Error + Send + Sync + 'static,
{
    match get(name).filter(|v| !v.trim().is_empty()) {
        Some(v) => v.trim().parse().with_context(|| format!("invalid {name}")),
        None => Ok(default),
    }
}

impl Config {
    pub fn from_vars(get: impl Fn(&str) -> Option<String>) -> anyhow::Result<Config> {
        let server_key = get("PLT_SERVER_KEY").unwrap_or_default();
        if server_key.trim().is_empty() {
            bail!("PLT_SERVER_KEY must be set (and not empty)");
        }
        if server_key.trim().chars().count() < 32 {
            bail!("PLT_SERVER_KEY must be at least 32 characters (e.g. openssl rand -hex 32)");
        }
        let secs = |name: &str, default: u64| -> anyhow::Result<Duration> {
            Ok(Duration::from_secs(parse(&get, name, default)?))
        };
        let concurrency: usize = parse(&get, "PLT_DOWNLOAD_CONCURRENCY", 2)?;
        if concurrency == 0 {
            bail!("PLT_DOWNLOAD_CONCURRENCY must be at least 1");
        }
        let hash_concurrency: usize = parse(&get, "PLT_HASH_CONCURRENCY", 2)?;
        let client_ip_header = match get("PLT_CLIENT_IP_HEADER") {
            None => Some("cf-connecting-ip".to_owned()),
            Some(v) => Some(v.trim().to_owned()).filter(|v| !v.is_empty()),
        };
        Ok(Config {
            listen: parse(
                &get,
                "PLT_LISTEN",
                "0.0.0.0:7878".parse().expect("valid default"),
            )?,
            server_key,
            cache_dir: parse(&get, "PLT_CACHE_DIR", PathBuf::from("./cache"))?,
            cache_limit_mb: parse(&get, "PLT_CACHE_LIMIT_MB", 2048)?,
            empty_session_ttl: secs("PLT_EMPTY_SESSION_TTL_SECS", 3600)?,
            download_concurrency: concurrency,
            download_timeout: secs("PLT_DOWNLOAD_TIMEOUT_SECS", 600)?,
            ytdlp: parse(&get, "PLT_YTDLP", PathBuf::from("yt-dlp"))?,
            client_ip_header,
            hash_concurrency: hash_concurrency.max(1),
            max_connections: parse::<usize>(&get, "PLT_MAX_CONNECTIONS", 256)?.max(1),
            fetch_concurrency: parse::<usize>(&get, "PLT_FETCH_CONCURRENCY", 4)?.max(1),
            auth_max_failures: parse(&get, "PLT_AUTH_MAX_FAILURES", 10)?,
            auth_window: secs("PLT_AUTH_WINDOW_SECS", 600)?,
        })
    }

    pub fn from_env() -> anyhow::Result<Config> {
        Config::from_vars(|k| std::env::var(k).ok())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    const KEY: &str = "0123456789abcdef0123456789abcdef";

    fn vars(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let m: HashMap<String, String> = pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        move |k| m.get(k).cloned()
    }

    #[test]
    fn missing_server_key_fails() {
        assert!(Config::from_vars(vars(&[])).is_err());
        assert!(Config::from_vars(vars(&[("PLT_SERVER_KEY", "  ")])).is_err());
    }

    #[test]
    fn short_server_key_fails() {
        let short = "k".repeat(31);
        let r = Config::from_vars(vars(&[("PLT_SERVER_KEY", &short)]));
        assert!(r.unwrap_err().to_string().contains("at least 32"));
        let ok = "k".repeat(32);
        assert!(Config::from_vars(vars(&[("PLT_SERVER_KEY", &ok)])).is_ok());
    }

    #[test]
    fn defaults_apply() {
        let c = Config::from_vars(vars(&[("PLT_SERVER_KEY", KEY)])).unwrap();
        assert_eq!(c.listen, "0.0.0.0:7878".parse().unwrap());
        assert_eq!(c.cache_dir, PathBuf::from("./cache"));
        assert_eq!(c.cache_limit_mb, 2048);
        assert_eq!(c.empty_session_ttl, Duration::from_secs(3600));
        assert_eq!(c.download_concurrency, 2);
        assert_eq!(c.download_timeout, Duration::from_secs(600));
        assert_eq!(c.ytdlp, PathBuf::from("yt-dlp"));
        assert_eq!(c.client_ip_header.as_deref(), Some("cf-connecting-ip"));
        assert_eq!(c.hash_concurrency, 2);
        assert_eq!(c.fetch_concurrency, 4);
        assert_eq!(c.max_connections, 256);
        assert_eq!(c.auth_max_failures, 10);
        assert_eq!(c.auth_window, Duration::from_secs(600));
    }

    #[test]
    fn auth_and_proxy_overrides() {
        let c = Config::from_vars(vars(&[
            ("PLT_SERVER_KEY", KEY),
            ("PLT_CLIENT_IP_HEADER", " "),
            ("PLT_HASH_CONCURRENCY", "0"),
            ("PLT_AUTH_MAX_FAILURES", "3"),
            ("PLT_AUTH_WINDOW_SECS", "60"),
            ("PLT_FETCH_CONCURRENCY", "0"),
            ("PLT_MAX_CONNECTIONS", "7"),
        ]))
        .unwrap();
        assert_eq!(c.client_ip_header, None);
        assert_eq!(c.hash_concurrency, 1);
        assert_eq!(c.fetch_concurrency, 1);
        assert_eq!(c.max_connections, 7);
        assert_eq!(c.auth_max_failures, 3);
        assert_eq!(c.auth_window, Duration::from_secs(60));
    }

    #[test]
    fn overrides_parse() {
        let c = Config::from_vars(vars(&[
            ("PLT_SERVER_KEY", KEY),
            ("PLT_LISTEN", "127.0.0.1:9000"),
            ("PLT_CACHE_DIR", "/c"),
            ("PLT_CACHE_LIMIT_MB", "10"),
            ("PLT_EMPTY_SESSION_TTL_SECS", "5"),
            ("PLT_DOWNLOAD_CONCURRENCY", "4"),
            ("PLT_DOWNLOAD_TIMEOUT_SECS", "7"),
            ("PLT_YTDLP", "/opt/yt-dlp"),
        ]))
        .unwrap();
        assert_eq!(c.listen.port(), 9000);
        assert_eq!(c.cache_dir, PathBuf::from("/c"));
        assert_eq!(c.cache_limit_mb, 10);
        assert_eq!(c.empty_session_ttl, Duration::from_secs(5));
        assert_eq!(c.download_concurrency, 4);
        assert_eq!(c.download_timeout, Duration::from_secs(7));
        assert_eq!(c.ytdlp, PathBuf::from("/opt/yt-dlp"));
    }

    #[test]
    fn bad_number_is_an_error() {
        let r = Config::from_vars(vars(&[
            ("PLT_SERVER_KEY", KEY),
            ("PLT_CACHE_LIMIT_MB", "x"),
        ]));
        assert!(r.is_err());
    }
}
