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
use crate::private_fs;

pub const REDIRECT_URI: &str = "http://127.0.0.1:8898/login";
pub const SCOPES: &[&str] = &[
    "streaming",
    "user-read-private",
    "user-read-email",
    "playlist-read-private",
    "playlist-read-collaborative",
    "user-library-read",
];

/// The ports the two login redirects come back to (`REDIRECT_URI` and the
/// Web API app's).
pub const REDIRECT_PORTS: [u16; 2] = [8898, 8899];

/// A login waits in a blocking listener for the browser to come back; when
/// the tab is closed it never does and the port stays taken. A request
/// without a code makes the listener give up and release the port.
pub fn unblock_redirect_listener(port: u16) {
    use std::io::Write;
    use std::net::{Ipv4Addr, SocketAddr, TcpStream};
    use std::time::Duration;

    let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    // Nothing listening is fine: the attempt may be elsewhere in its flow.
    if let Ok(mut stream) = TcpStream::connect_timeout(&addr, Duration::from_secs(1)) {
        let _ = stream.set_write_timeout(Some(Duration::from_secs(1)));
        let _ = stream.write_all(b"GET /login HTTP/1.0\r\n\r\n");
        let _ = stream.flush();
    }
}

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
        // The directory is private before librespot puts anything in it.
        private_fs::create_private_dir(&self.inner.dir)
            .context("cannot create the Spotify directory")?;
        Cache::new(Some(self.inner.dir.as_path()), None, None, None)
            .map_err(|e| anyhow!("cannot open the Spotify cache: {e}"))
    }

    /// librespot writes `credentials.json` with default permissions; make it
    /// owner only (the directory is already, this covers copies and moves).
    fn secure_credentials(&self) {
        let file = self.inner.dir.join("credentials.json");
        if file.exists()
            && let Err(e) = private_fs::ensure_private_file(&file)
        {
            tracing::warn!("cannot restrict the Spotify credentials file: {e}");
        }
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

    /// Gives up a login that waits for a browser which never comes back, and
    /// frees its ports. The abandoned attempt then fails; ignore its result.
    pub fn cancel_login(&self) {
        for port in REDIRECT_PORTS {
            unblock_redirect_listener(port);
        }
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
        self.secure_credentials();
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
    use std::net::{Ipv4Addr, TcpListener};
    use std::time::Duration;

    use super::*;

    /// A port nobody listens on right now.
    fn free_port() -> u16 {
        TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .unwrap()
            .local_addr()
            .unwrap()
            .port()
    }

    #[test]
    fn cancel_frees_the_port() {
        let port = free_port();
        // The same blocking listener `login_interactive` starts, minus the
        // browser: it waits for one redirect on `port`.
        let waiting = std::thread::spawn(move || {
            OAuthClientBuilder::new(
                "test-client",
                &format!("http://127.0.0.1:{port}/login"),
                SCOPES.to_vec(),
            )
            .build()
            .unwrap()
            .get_access_token()
        });
        // Wait until it holds the port.
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while TcpListener::bind((Ipv4Addr::LOCALHOST, port)).is_ok() {
            assert!(
                std::time::Instant::now() < deadline,
                "listener never came up"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        unblock_redirect_listener(port);
        let result = waiting.join().expect("the login thread must not panic");
        assert!(result.is_err(), "a redirect without a code is no login");
        // Free again, so the next attempt does not fail with "address in use".
        TcpListener::bind((Ipv4Addr::LOCALHOST, port)).expect("the port is still taken");
    }

    #[test]
    fn unblocking_a_port_nobody_holds_is_harmless() {
        unblock_redirect_listener(free_port());
    }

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
    async fn empty_credentials_file_is_no_login() {
        let dir = tempfile::tempdir().unwrap();
        let sp = dir.path().join("spotify");
        std::fs::create_dir_all(&sp).unwrap();
        crate::private_fs::ensure_private_file(&sp.join("credentials.json")).unwrap();
        let acc = SpotifyAccount::new(sp);
        assert!(!acc.has_saved_login());
        assert_eq!(acc.username(), None);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn spotify_directory_is_private() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let sp = dir.path().join("spotify");
        let acc = SpotifyAccount::new(sp.clone());
        let _ = acc.has_saved_login();
        let mode = std::fs::metadata(&sp).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o700);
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
