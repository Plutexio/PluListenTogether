//! All live sessions by name: creating, joining, passwords, media tokens.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, Weak};

use argon2::{Argon2, PasswordHash, PasswordHasher, PasswordVerifier};
use plulistentogether_protocol::{ErrorCode, ErrorInfo};
use subtle::ConstantTimeEq;

use crate::actor::{ActorContext, SessionHandle, spawn_session};

const MAX_NAME_CHARS: usize = 64;

/// Trims the name, checks its length (1 to 64 characters) and returns the key
/// under which the session is registered: lower case, so that names are
/// case-insensitive.
pub fn normalize_name(name: &str) -> Result<String, ErrorInfo> {
    let n = name.trim();
    let len = n.chars().count();
    if len == 0 || len > MAX_NAME_CHARS {
        return Err(ErrorInfo::new(
            ErrorCode::InvalidName,
            "the session name must be 1 to 64 characters",
        ));
    }
    Ok(n.to_lowercase())
}

struct Entry {
    handle: SessionHandle,
    password_hash: String,
    media_token: String,
}

pub struct Joinable {
    pub handle: SessionHandle,
    pub media_token: String,
}

pub struct Registry {
    server_key: String,
    ctx: ActorContext,
    sessions: Mutex<HashMap<String, Entry>>,
}

fn bad_password() -> ErrorInfo {
    ErrorInfo::new(ErrorCode::BadPassword, "wrong password")
}

fn random_token() -> String {
    let bytes: [u8; 32] = rand::random();
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

impl Registry {
    pub fn new(server_key: String, ctx: ActorContext) -> Arc<Registry> {
        Arc::new(Registry {
            server_key,
            ctx,
            sessions: Mutex::default(),
        })
    }

    pub async fn create(
        self: &Arc<Self>,
        server_key: &str,
        name: &str,
        password: &str,
    ) -> Result<Joinable, ErrorInfo> {
        let given: &[u8] = server_key.as_bytes();
        if !bool::from(given.ct_eq(self.server_key.as_bytes())) {
            return Err(ErrorInfo::new(ErrorCode::BadServerKey, "wrong server key"));
        }
        let key = normalize_name(name)?;
        if password.is_empty() {
            return Err(bad_password());
        }
        if self.sessions.lock().unwrap().contains_key(&key) {
            return Err(session_exists());
        }
        let password = password.to_owned();
        let password_hash = tokio::task::spawn_blocking(move || {
            Argon2::default()
                .hash_password(password.as_bytes())
                .map(|h| h.to_string())
        })
        .await
        .map_err(|_| internal())?
        .map_err(|_| internal())?;

        let mut sessions = self.sessions.lock().unwrap();
        // Someone may have created it while we were hashing.
        if sessions.contains_key(&key) {
            return Err(session_exists());
        }
        let weak: Weak<Registry> = Arc::downgrade(self);
        let expire_key = key.clone();
        let handle = spawn_session(
            name.trim().to_owned(),
            self.ctx.clone(),
            Box::new(move || {
                if let Some(registry) = weak.upgrade() {
                    registry.sessions.lock().unwrap().remove(&expire_key);
                }
            }),
        );
        let media_token = random_token();
        sessions.insert(
            key,
            Entry {
                handle: handle.clone(),
                password_hash,
                media_token: media_token.clone(),
            },
        );
        Ok(Joinable {
            handle,
            media_token,
        })
    }

    pub async fn join(&self, name: &str, password: &str) -> Result<Joinable, ErrorInfo> {
        let key = normalize_name(name)?;
        let (handle, hash, media_token) = {
            let sessions = self.sessions.lock().unwrap();
            let e = sessions.get(&key).ok_or_else(no_such_session)?;
            (
                e.handle.clone(),
                e.password_hash.clone(),
                e.media_token.clone(),
            )
        };
        let password = password.to_owned();
        let ok = tokio::task::spawn_blocking(move || {
            PasswordHash::new(&hash).is_ok_and(|h| {
                Argon2::default()
                    .verify_password(password.as_bytes(), &h)
                    .is_ok()
            })
        })
        .await
        .map_err(|_| internal())?;
        if !ok {
            return Err(bad_password());
        }
        // The actor may have just expired.
        if handle.snapshot().await.is_none() {
            return Err(no_such_session());
        }
        Ok(Joinable {
            handle,
            media_token,
        })
    }

    /// Whether the token belongs to a live session.
    pub fn token_valid(&self, token: &str) -> bool {
        self.sessions
            .lock()
            .unwrap()
            .values()
            .any(|e| bool::from(e.media_token.as_bytes().ct_eq(token.as_bytes())))
    }
}

fn session_exists() -> ErrorInfo {
    ErrorInfo::new(
        ErrorCode::SessionExists,
        "a session with this name already exists",
    )
}

fn no_such_session() -> ErrorInfo {
    ErrorInfo::new(ErrorCode::NoSuchSession, "no such session")
}

fn internal() -> ErrorInfo {
    // Hashing only fails on absurd inputs; BadPassword is the closest code.
    ErrorInfo::new(ErrorCode::BadPassword, "cannot process the password")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::ServerClock;
    use crate::media::cache::Pins;
    use crate::media::fake::FakeFetcher;
    use crate::media::{Downloads, MediaCache};
    use std::time::Duration;

    fn registry(ttl: Duration) -> (Arc<Registry>, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let pins = Pins::default();
        let cache =
            Arc::new(MediaCache::open(dir.path().to_owned(), 1 << 20, pins.clone()).unwrap());
        let downloads = Downloads::new(
            Arc::new(FakeFetcher::new()),
            cache,
            2,
            Duration::from_secs(60),
        );
        let ctx = ActorContext {
            downloads,
            pins,
            clock: ServerClock::new(),
            empty_ttl: ttl,
        };
        (Registry::new("key".into(), ctx), dir)
    }

    #[tokio::test]
    async fn names_are_case_and_space_insensitive() {
        let (r, _d) = registry(Duration::from_secs(60));
        r.create("key", "Wieczór ", "pw").await.unwrap();
        let j = r.join("wieczór", "pw").await.unwrap();
        assert_eq!(j.handle.snapshot().await.unwrap().name, "Wieczór");
        let e = r.create("key", "WIECZÓR", "pw").await.err().unwrap();
        assert_eq!(e.code, ErrorCode::SessionExists);
    }

    #[tokio::test]
    async fn bad_server_key_rejected() {
        let (r, _d) = registry(Duration::from_secs(60));
        let e = r.create("nope", "s", "pw").await.err().unwrap();
        assert_eq!(e.code, ErrorCode::BadServerKey);
        let e = r.create("key", "s", "").await.err().unwrap();
        assert_eq!(e.code, ErrorCode::BadPassword);
    }

    #[tokio::test]
    async fn wrong_password_rejected() {
        let (r, _d) = registry(Duration::from_secs(60));
        r.create("key", "s", "pw").await.unwrap();
        let e = r.join("s", "other").await.err().unwrap();
        assert_eq!(e.code, ErrorCode::BadPassword);
    }

    #[tokio::test]
    async fn unknown_session_rejected() {
        let (r, _d) = registry(Duration::from_secs(60));
        let e = r.join("ghost", "pw").await.err().unwrap();
        assert_eq!(e.code, ErrorCode::NoSuchSession);
    }

    #[tokio::test]
    async fn empty_and_too_long_names_rejected() {
        let (r, _d) = registry(Duration::from_secs(60));
        for n in ["", "   "] {
            let e = r.create("key", n, "pw").await.err().unwrap();
            assert_eq!(e.code, ErrorCode::InvalidName);
        }
        let e = r.create("key", &"a".repeat(65), "pw").await.err().unwrap();
        assert_eq!(e.code, ErrorCode::InvalidName);
        r.create("key", &"a".repeat(64), "pw").await.unwrap();
        assert!(normalize_name(&"ł".repeat(64)).is_ok());
    }

    #[tokio::test(start_paused = true)]
    async fn token_valid_only_for_live_sessions() {
        let (r, _d) = registry(Duration::from_secs(60));
        let j = r.create("key", "s", "pw").await.unwrap();
        assert!(r.token_valid(&j.media_token));
        assert!(!r.token_valid("other"));
        tokio::time::sleep(Duration::from_secs(61)).await;
        assert!(!r.token_valid(&j.media_token));
        let e = r.join("s", "pw").await.err().unwrap();
        assert_eq!(e.code, ErrorCode::NoSuchSession);
    }
}
