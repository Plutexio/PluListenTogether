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
        let secs = |name: &str, default: u64| -> anyhow::Result<Duration> {
            Ok(Duration::from_secs(parse(&get, name, default)?))
        };
        let concurrency: usize = parse(&get, "PLT_DOWNLOAD_CONCURRENCY", 2)?;
        if concurrency == 0 {
            bail!("PLT_DOWNLOAD_CONCURRENCY must be at least 1");
        }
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
    fn defaults_apply() {
        let c = Config::from_vars(vars(&[("PLT_SERVER_KEY", "k")])).unwrap();
        assert_eq!(c.listen, "0.0.0.0:7878".parse().unwrap());
        assert_eq!(c.cache_dir, PathBuf::from("./cache"));
        assert_eq!(c.cache_limit_mb, 2048);
        assert_eq!(c.empty_session_ttl, Duration::from_secs(3600));
        assert_eq!(c.download_concurrency, 2);
        assert_eq!(c.download_timeout, Duration::from_secs(600));
        assert_eq!(c.ytdlp, PathBuf::from("yt-dlp"));
    }

    #[test]
    fn overrides_parse() {
        let c = Config::from_vars(vars(&[
            ("PLT_SERVER_KEY", "k"),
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
            ("PLT_SERVER_KEY", "k"),
            ("PLT_CACHE_LIMIT_MB", "x"),
        ]));
        assert!(r.is_err());
    }
}
