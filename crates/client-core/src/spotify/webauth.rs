//! The Web API login, separate from librespot's: the shared librespot client
//! id is rate limited on the Web API (every search answered 429), so search
//! uses the owner's own Spotify app. PKCE, no client secret; only the
//! refresh token is kept on disk, the access token stays in memory. Nothing
//! here ever logs a token.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{Context, anyhow};
use librespot_oauth::{OAuthClient, OAuthClientBuilder, OAuthToken};
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;

use crate::connection::install_crypto_provider;

/// The PluListenTogether app in the owner's Spotify developer dashboard.
/// Not a secret. In development mode only users added under its User
/// Management can log in.
pub const WEB_CLIENT_ID: &str = "c78960318b3549f6a476e0250d3eb0b4";
/// Registered as the app's redirect URI.
pub const WEB_REDIRECT_URI: &str = "http://127.0.0.1:8899/callback";
pub const WEB_SCOPES: &[&str] = &[
    "user-read-private",
    "playlist-read-private",
    "playlist-read-collaborative",
    "user-library-read",
];
const FILE: &str = "webapi.json";
/// An access token this close to expiring is refreshed first.
const MARGIN: Duration = Duration::from_secs(60);

#[derive(Serialize, Deserialize)]
struct Stored {
    refresh_token: String,
}

pub struct WebAuth {
    file: PathBuf,
    access: Mutex<Option<(String, Instant)>>,
}

fn client() -> anyhow::Result<OAuthClient> {
    install_crypto_provider();
    OAuthClientBuilder::new(WEB_CLIENT_ID, WEB_REDIRECT_URI, WEB_SCOPES.to_vec())
        .open_in_browser()
        .build()
        .map_err(|e| anyhow!("cannot set up the Spotify login: {e}"))
}

impl WebAuth {
    pub fn new(dir: &Path) -> WebAuth {
        WebAuth {
            file: dir.join(FILE),
            access: Mutex::new(None),
        }
    }

    pub fn has_login(&self) -> bool {
        self.load().is_some()
    }

    fn load(&self) -> Option<String> {
        let text = std::fs::read_to_string(&self.file).ok()?;
        let stored: Stored = serde_json::from_str(&text).ok()?;
        Some(stored.refresh_token).filter(|t| !t.is_empty())
    }

    fn store(&self, refresh_token: &str) -> anyhow::Result<()> {
        let dir = self.file.parent().context("no directory for the token")?;
        std::fs::create_dir_all(dir)?;
        let tmp = self.file.with_extension("json.tmp");
        let text = serde_json::to_string(&Stored {
            refresh_token: refresh_token.to_owned(),
        })?;
        std::fs::write(&tmp, text)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600))?;
        }
        std::fs::rename(&tmp, &self.file)?;
        Ok(())
    }

    /// Keeps the access token in memory and the (possibly rotated) refresh
    /// token on disk.
    async fn keep(&self, token: OAuthToken, old_refresh: Option<&str>) -> anyhow::Result<String> {
        let refresh = if token.refresh_token.is_empty() {
            old_refresh.unwrap_or_default().to_owned()
        } else {
            token.refresh_token.clone()
        };
        if !refresh.is_empty() {
            self.store(&refresh)?;
        }
        *self.access.lock().await = Some((token.access_token.clone(), token.expires_at));
        Ok(token.access_token)
    }

    /// Opens the browser for the app's consent page and keeps the tokens.
    pub async fn login_interactive(&self) -> anyhow::Result<()> {
        let token = tokio::task::spawn_blocking(|| {
            client()?.get_access_token().map_err(|e| anyhow!("{e}"))
        })
        .await
        .context("login task failed")?
        .map_err(|e| anyhow!("Spotify login (search) failed: {e}"))?;
        self.keep(token, None).await?;
        Ok(())
    }

    /// A valid access token, refreshed when it is about to expire or when
    /// `force_refresh` is set (after a 401).
    pub async fn access_token(&self, force_refresh: bool) -> anyhow::Result<String> {
        if !force_refresh
            && let Some((token, expires_at)) = self.access.lock().await.clone()
            && expires_at > Instant::now() + MARGIN
        {
            return Ok(token);
        }
        let refresh = self.load().ok_or_else(|| {
            anyhow!("wyszukiwanie Spotify wymaga ponownego logowania: plt-cli spotify login")
        })?;
        let r = refresh.clone();
        let token = tokio::task::spawn_blocking(move || {
            client()?.refresh_token(&r).map_err(|e| anyhow!("{e}"))
        })
        .await
        .context("token refresh task failed")?
        .map_err(|e| anyhow!("cannot refresh the Spotify search token: {e}"))?;
        self.keep(token, Some(&refresh)).await
    }

    pub async fn logout(&self) -> anyhow::Result<()> {
        *self.access.lock().await = None;
        match std::fs::remove_file(&self.file) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e).context("cannot remove the saved Spotify search login"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn token(access: &str, refresh: &str, valid_for: Duration) -> OAuthToken {
        OAuthToken {
            access_token: access.into(),
            refresh_token: refresh.into(),
            expires_at: Instant::now() + valid_for,
            token_type: "Bearer".into(),
            scopes: vec![],
        }
    }

    #[tokio::test]
    async fn without_login_asks_to_log_in() {
        let dir = tempfile::tempdir().unwrap();
        let web = WebAuth::new(dir.path());
        assert!(!web.has_login());
        let err = web.access_token(false).await.unwrap_err().to_string();
        assert!(err.contains("plt-cli spotify login"), "{err}");
    }

    #[tokio::test]
    async fn keeps_refresh_token_on_disk_and_access_token_in_memory() {
        let dir = tempfile::tempdir().unwrap();
        let web = WebAuth::new(dir.path());
        web.keep(token("acc1", "ref1", Duration::from_secs(3600)), None)
            .await
            .unwrap();
        assert!(web.has_login());
        let on_disk = std::fs::read_to_string(dir.path().join(FILE)).unwrap();
        assert!(
            on_disk.contains("ref1") && !on_disk.contains("acc1"),
            "{on_disk}"
        );
        // Still valid: served from memory, no refresh needed.
        assert_eq!(web.access_token(false).await.unwrap(), "acc1");
    }

    #[tokio::test]
    async fn empty_rotated_refresh_token_keeps_the_old_one() {
        let dir = tempfile::tempdir().unwrap();
        let web = WebAuth::new(dir.path());
        web.keep(token("a", "", Duration::from_secs(3600)), Some("old"))
            .await
            .unwrap();
        assert_eq!(web.load().as_deref(), Some("old"));
    }

    #[tokio::test]
    async fn logout_forgets_everything() {
        let dir = tempfile::tempdir().unwrap();
        let web = WebAuth::new(dir.path());
        web.keep(token("a", "r", Duration::from_secs(3600)), None)
            .await
            .unwrap();
        web.logout().await.unwrap();
        assert!(!web.has_login());
        assert!(web.access_token(false).await.is_err());
    }
}
