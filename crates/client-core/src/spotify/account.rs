//! Logging in to Spotify and keeping a session alive.

use std::path::PathBuf;
use std::sync::{Arc, Mutex as StdMutex};

use anyhow::{Context, anyhow};
use librespot_core::authentication::Credentials;
use librespot_core::cache::Cache;
use librespot_core::config::SessionConfig;
use librespot_core::session::Session;
use librespot_oauth::OAuthClientBuilder;
use tokio::sync::Mutex;

use super::webauth::WebAuth;
use crate::connection::install_crypto_provider;

pub const REDIRECT_URI: &str = "http://127.0.0.1:8898/login";
pub const SCOPES: &[&str] = &[
    "streaming",
    "user-read-private",
    "user-read-email",
    "playlist-read-private",
    "playlist-read-collaborative",
    "user-library-read",
];

struct Inner {
    dir: PathBuf,
    config: SessionConfig,
    session: Mutex<Option<Session>>,
    username: StdMutex<Option<String>>,
    web: WebAuth,
}

/// A cloneable handle to the user's Spotify login. Credentials live in `dir`
/// (librespot's credentials cache); nothing here ever logs a token.
#[derive(Clone)]
pub struct SpotifyAccount {
    inner: Arc<Inner>,
}

impl SpotifyAccount {
    pub fn new(dir: PathBuf) -> SpotifyAccount {
        SpotifyAccount {
            inner: Arc::new(Inner {
                dir: dir.clone(),
                config: SessionConfig::default(),
                session: Mutex::new(None),
                username: StdMutex::new(None),
                web: WebAuth::new(&dir),
            }),
        }
    }

    /// Credentials cache only: no volume, no audio files.
    fn cache(&self) -> anyhow::Result<Cache> {
        Cache::new(Some(self.inner.dir.as_path()), None, None, None)
            .map_err(|e| anyhow!("cannot open the Spotify cache: {e}"))
    }

    pub fn has_saved_login(&self) -> bool {
        self.cache().ok().and_then(|c| c.credentials()).is_some()
    }

    /// The Web API login used for search (the owner's own Spotify app).
    pub fn web(&self) -> &WebAuth {
        &self.inner.web
    }

    /// Logs in twice, one browser page each: playback (librespot) and search
    /// (the Web API app). Returns the Spotify user name.
    pub async fn login_interactive(&self) -> anyhow::Result<String> {
        let name = self.login_playback().await?;
        self.inner.web.login_interactive().await?;
        Ok(name)
    }

    /// Opens the browser, waits for the redirect, connects and stores the
    /// reusable credentials. Returns the Spotify user name.
    async fn login_playback(&self) -> anyhow::Result<String> {
        install_crypto_provider();
        let client_id = self.inner.config.client_id.clone();
        // The sync flow blocks on a local TCP listener, so keep it off the
        // async workers.
        let token = tokio::task::spawn_blocking(move || {
            let client = OAuthClientBuilder::new(&client_id, REDIRECT_URI, SCOPES.to_vec())
                .open_in_browser()
                .build()?;
            client.get_access_token()
        })
        .await
        .context("login task failed")?
        .map_err(|e| anyhow!("Spotify login failed: {e}"))?;
        let mut guard = self.inner.session.lock().await;
        let session = self
            .connect(Credentials::with_access_token(token.access_token))
            .await?;
        let name = session.username();
        *guard = Some(session);
        Ok(name)
    }

    /// A fresh connected session; the caller stores it.
    async fn connect(&self, creds: Credentials) -> anyhow::Result<Session> {
        install_crypto_provider();
        let session = Session::new(self.inner.config.clone(), Some(self.cache()?));
        session
            .connect(creds, true)
            .await
            .map_err(|e| anyhow!("cannot connect to Spotify: {e}"))?;
        *self.inner.username.lock().unwrap() = Some(session.username());
        Ok(session)
    }

    /// The current session, reconnecting from the saved credentials when it is
    /// missing or has died. Reconnects are serialised by the session lock.
    pub async fn session(&self) -> anyhow::Result<Session> {
        let mut guard = self.inner.session.lock().await;
        if let Some(s) = guard.as_ref().filter(|s| !s.is_invalid()) {
            return Ok(s.clone());
        }
        let creds = self
            .cache()?
            .credentials()
            .ok_or_else(|| anyhow!("not logged in to Spotify"))?;
        let session = self.connect(creds).await?;
        *guard = Some(session.clone());
        Ok(session)
    }

    /// The account name: the live session's, else the saved credentials'.
    pub fn username(&self) -> Option<String> {
        self.inner
            .username
            .lock()
            .unwrap()
            .clone()
            .or_else(|| self.cache().ok()?.credentials()?.username)
    }

    pub async fn logout(&self) -> anyhow::Result<()> {
        if let Some(s) = self.inner.session.lock().await.take() {
            s.shutdown();
        }
        *self.inner.username.lock().unwrap() = None;
        self.inner.web.logout().await?;
        let file = self.inner.dir.join("credentials.json");
        match std::fs::remove_file(&file) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e).context("cannot remove the saved Spotify credentials"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn no_saved_login_initially() {
        let dir = tempfile::tempdir().unwrap();
        let acc = SpotifyAccount::new(dir.path().join("spotify"));
        assert!(!acc.has_saved_login());
        assert_eq!(acc.username(), None);
        let err = acc.session().await.err().unwrap();
        assert!(
            err.to_string().contains("not logged in to Spotify"),
            "{err}"
        );
    }

    #[tokio::test]
    async fn logout_removes_credentials() {
        let dir = tempfile::tempdir().unwrap();
        let sp = dir.path().join("spotify");
        let cache = Cache::new(Some(sp.as_path()), None, None, None).unwrap();
        cache.save_credentials(&Credentials::with_access_token("x"));
        let acc = SpotifyAccount::new(sp);
        assert!(acc.has_saved_login());
        acc.logout().await.unwrap();
        assert!(!acc.has_saved_login());
    }

    /// Owner only, after `plt-cli spotify login`; uses the real config dir.
    #[tokio::test]
    #[ignore = "needs a logged-in Spotify account"]
    async fn live_reconnects_from_saved_credentials() {
        let dir = crate::paths::config_dir().unwrap().join("spotify");
        let acc = SpotifyAccount::new(dir);
        let first = acc.session().await.unwrap();
        assert!(!first.is_invalid());
        first.shutdown();
        let second = acc.session().await.unwrap();
        assert!(!second.is_invalid());
    }
}
