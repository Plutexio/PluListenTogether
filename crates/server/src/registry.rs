//! All live sessions by name: creating, joining, passwords, media tokens.

use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::Duration;

use argon2::{Argon2, PasswordHash, PasswordHasher, PasswordVerifier};
use plulistentogether_protocol::{ErrorCode, ErrorInfo, RoomStatus, TrackRef, valid_room_id};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use tokio::sync::OwnedSemaphorePermit;
use tokio::time::{Instant, timeout};

use crate::actor::{ActorContext, QueueTracks, SessionHandle, spawn_session};
use crate::limits::Limits;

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
    /// The secret id members ask the session's status by.
    room_id: String,
    queue_tracks: QueueTracks,
}

pub struct Joinable {
    pub handle: SessionHandle,
    pub media_token: String,
    pub room_id: String,
}

/// How long a login waits for its turn to hash before giving up.
pub const HASH_WAIT: Duration = Duration::from_secs(5);
pub const MIN_PASSWORD_CHARS: usize = plulistentogether_protocol::MIN_PASSWORD_CHARS;

pub struct Registry {
    /// SHA-256 of the server key; keys are compared by their digests, so the
    /// comparison takes the same time whatever the lengths.
    server_key_digest: [u8; 32],
    /// A hash nobody knows the password of. Joining a session that does not
    /// exist verifies against it, so that it takes as long as a wrong password.
    dummy_hash: String,
    ctx: ActorContext,
    sessions: Mutex<HashMap<String, Entry>>,
}

fn bad_password() -> ErrorInfo {
    // The same for a wrong password and an unknown session, so that session
    // names cannot be probed.
    ErrorInfo::new(ErrorCode::BadPassword, "wrong session name or password")
}

fn random_token() -> String {
    let bytes: [u8; 32] = rand::random();
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Compares secrets in constant time.
fn same(a: &str, b: &str) -> bool {
    a.as_bytes().ct_eq(b.as_bytes()).into()
}

fn hash_password(password: &str) -> Result<String, ()> {
    Argon2::default()
        .hash_password(password.as_bytes())
        .map(|h| h.to_string())
        .map_err(|_| ())
}

fn dummy_hash() -> String {
    static HASH: OnceLock<String> = OnceLock::new();
    HASH.get_or_init(|| {
        let secret: [u8; 16] = rand::random();
        hash_password(&format!("{secret:?}")).expect("hashing a short password works")
    })
    .clone()
}

impl Registry {
    pub fn new(server_key: String, ctx: ActorContext) -> Arc<Registry> {
        Arc::new(Registry {
            server_key_digest: Sha256::digest(server_key.as_bytes()).into(),
            dummy_hash: dummy_hash(),
            ctx,
            sessions: Mutex::default(),
        })
    }

    /// A place in the queue for the (memory hungry) password hashing.
    async fn hash_slot(limits: &Limits) -> Result<OwnedSemaphorePermit, ErrorInfo> {
        match timeout(HASH_WAIT, limits.hashing.clone().acquire_owned()).await {
            Ok(Ok(permit)) => Ok(permit),
            _ => Err(ErrorInfo::new(
                ErrorCode::TooManyAttempts,
                "the server is busy, try again",
            )),
        }
    }

    pub async fn create(
        self: &Arc<Self>,
        server_key: &str,
        name: &str,
        password: &str,
        room_id: Option<&str>,
        ip: IpAddr,
        limits: &Limits,
    ) -> Result<Joinable, ErrorInfo> {
        limits.attempts.check(ip, Instant::now())?;
        let given: [u8; 32] = Sha256::digest(server_key.as_bytes()).into();
        if !bool::from(given.ct_eq(&self.server_key_digest)) {
            limits.attempts.failed(ip, Instant::now());
            return Err(ErrorInfo::new(ErrorCode::BadServerKey, "wrong server key"));
        }
        let key = normalize_name(name)?;
        if password.chars().count() < MIN_PASSWORD_CHARS {
            return Err(ErrorInfo::new(
                ErrorCode::WeakPassword,
                format!("the password must have at least {MIN_PASSWORD_CHARS} characters"),
            ));
        }
        if self.sessions.lock().unwrap().contains_key(&key) {
            return Err(session_exists());
        }
        let permit = Self::hash_slot(limits).await?;
        let password = password.to_owned();
        let password_hash = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            hash_password(&password)
        })
        .await
        .map_err(|_| internal())?
        .map_err(|()| internal())?;

        let mut sessions = self.sessions.lock().unwrap();
        // Someone may have created it while we were hashing.
        if sessions.contains_key(&key) {
            return Err(session_exists());
        }
        // Keep the id the creator remembers, unless it is malformed or in use.
        let room_id = room_id
            .filter(|id| valid_room_id(id))
            .filter(|id| !sessions.values().any(|e| same(&e.room_id, id)))
            .map_or_else(random_token, str::to_owned);
        let weak: Weak<Registry> = Arc::downgrade(self);
        let expire_key = key.clone();
        let queue_tracks = QueueTracks::default();
        let handle = spawn_session(
            name.trim().to_owned(),
            self.ctx.clone(),
            queue_tracks.clone(),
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
                room_id: room_id.clone(),
                queue_tracks,
            },
        );
        Ok(Joinable {
            handle,
            media_token,
            room_id,
        })
    }

    pub async fn join(
        &self,
        name: &str,
        password: &str,
        ip: IpAddr,
        limits: &Limits,
    ) -> Result<Joinable, ErrorInfo> {
        limits.attempts.check(ip, Instant::now())?;
        let key = normalize_name(name)?;
        let found = {
            let sessions = self.sessions.lock().unwrap();
            sessions.get(&key).map(|e| {
                (
                    e.handle.clone(),
                    e.password_hash.clone(),
                    e.media_token.clone(),
                    e.room_id.clone(),
                )
            })
        };
        let (known, hash) = match &found {
            Some((_, hash, ..)) => (true, hash.clone()),
            None => (false, self.dummy_hash.clone()),
        };
        let permit = Self::hash_slot(limits).await?;
        let password = password.to_owned();
        let ok = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            PasswordHash::new(&hash).is_ok_and(|h| {
                Argon2::default()
                    .verify_password(password.as_bytes(), &h)
                    .is_ok()
            })
        })
        .await
        .map_err(|_| internal())?;
        let (Some((handle, _, media_token, room_id)), true) = (found, ok && known) else {
            limits.attempts.failed(ip, Instant::now());
            return Err(bad_password());
        };
        // The actor may have just expired.
        if handle.snapshot().await.is_none() {
            return Err(bad_password());
        }
        Ok(Joinable {
            handle,
            media_token,
            room_id,
        })
    }

    /// The live sessions among `ids`, each once, with their member counts.
    pub async fn room_status(&self, ids: &[String]) -> Vec<RoomStatus> {
        // The handles are cloned so that the lock is not held while asking.
        let found: Vec<(String, SessionHandle)> = {
            let sessions = self.sessions.lock().unwrap();
            sessions
                .values()
                .filter(|e| ids.iter().any(|id| same(&e.room_id, id)))
                .map(|e| (e.room_id.clone(), e.handle.clone()))
                .collect()
        };
        let mut status = Vec::with_capacity(found.len());
        for (room_id, handle) in found {
            // `None`: the session has just expired.
            if let Some(members) = handle.member_count().await {
                status.push(RoomStatus {
                    room_id,
                    members: members as u32,
                });
            }
        }
        status
    }

    /// Whether the token belongs to a live session and `track` is in that
    /// session's queue: one session's token never opens another's files.
    pub fn token_allows(&self, token: &str, track: &TrackRef) -> bool {
        self.sessions
            .lock()
            .unwrap()
            .values()
            .any(|e| same(&e.media_token, token) && e.queue_tracks.lock().unwrap().contains(track))
    }

    /// Whether the token belongs to a live session.
    pub fn token_valid(&self, token: &str) -> bool {
        self.sessions
            .lock()
            .unwrap()
            .values()
            .any(|e| same(&e.media_token, token))
    }
}

fn session_exists() -> ErrorInfo {
    ErrorInfo::new(
        ErrorCode::SessionExists,
        "a session with this name already exists",
    )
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

    const PW: &str = "password1";
    const IP: IpAddr = IpAddr::V4(std::net::Ipv4Addr::new(10, 0, 0, 1));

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

    async fn create(
        r: &Arc<Registry>,
        key: &str,
        name: &str,
        pw: &str,
    ) -> Result<Joinable, ErrorInfo> {
        r.create(key, name, pw, None, IP, &Limits::default()).await
    }

    async fn join(r: &Registry, name: &str, pw: &str) -> Result<Joinable, ErrorInfo> {
        r.join(name, pw, IP, &Limits::default()).await
    }

    #[tokio::test]
    async fn names_are_case_and_space_insensitive() {
        let (r, _d) = registry(Duration::from_secs(60));
        create(&r, "key", "Wieczór ", PW).await.unwrap();
        let j = join(&r, "wieczór", PW).await.unwrap();
        assert_eq!(j.handle.snapshot().await.unwrap().name, "Wieczór");
        let e = create(&r, "key", "WIECZÓR", PW).await.err().unwrap();
        assert_eq!(e.code, ErrorCode::SessionExists);
    }

    #[tokio::test]
    async fn bad_server_key_rejected() {
        let (r, _d) = registry(Duration::from_secs(60));
        let e = create(&r, "nope", "s", PW).await.err().unwrap();
        assert_eq!(e.code, ErrorCode::BadServerKey);
    }

    #[tokio::test]
    async fn server_key_compare() {
        let (r, _d) = registry(Duration::from_secs(60));
        // A different length, and the same length with other contents.
        for bad in ["k", "a-much-longer-wrong-key", "kez"] {
            let e = create(&r, bad, "s", PW).await.err().unwrap();
            assert_eq!(e.code, ErrorCode::BadServerKey, "{bad}");
        }
        create(&r, "key", "s", PW).await.unwrap();
    }

    #[tokio::test]
    async fn wrong_password_rejected() {
        let (r, _d) = registry(Duration::from_secs(60));
        create(&r, "key", "s", PW).await.unwrap();
        let e = join(&r, "s", "other").await.err().unwrap();
        assert_eq!(e.code, ErrorCode::BadPassword);
    }

    #[tokio::test]
    async fn unknown_session_and_wrong_password_look_the_same() {
        let (r, _d) = registry(Duration::from_secs(60));
        create(&r, "key", "s", PW).await.unwrap();
        let wrong = join(&r, "s", "other-password").await.err().unwrap();
        let ghost = join(&r, "ghost", PW).await.err().unwrap();
        assert_eq!(wrong.code, ErrorCode::BadPassword);
        assert_eq!(ghost, wrong);
        assert_eq!(ghost.message, "wrong session name or password");
    }

    #[tokio::test]
    async fn short_password_rejected_on_create() {
        let (r, _d) = registry(Duration::from_secs(60));
        let e = create(&r, "key", "s", "1234567").await.err().unwrap();
        assert_eq!(e.code, ErrorCode::WeakPassword);
        let e = create(&r, "key", "s", "").await.err().unwrap();
        assert_eq!(e.code, ErrorCode::WeakPassword);
        create(&r, "key", "s", "12345678").await.unwrap();
        // Characters, not bytes.
        create(&r, "key", "t", "żżżżżżżż").await.unwrap();
        // Joining only verifies the password; its length is not checked.
        let e = join(&r, "s", "1").await.err().unwrap();
        assert_eq!(e.code, ErrorCode::BadPassword);
    }

    #[tokio::test]
    async fn empty_and_too_long_names_rejected() {
        let (r, _d) = registry(Duration::from_secs(60));
        for n in ["", "   "] {
            let e = create(&r, "key", n, PW).await.err().unwrap();
            assert_eq!(e.code, ErrorCode::InvalidName);
        }
        let e = create(&r, "key", &"a".repeat(65), PW).await.err().unwrap();
        assert_eq!(e.code, ErrorCode::InvalidName);
        create(&r, "key", &"a".repeat(64), PW).await.unwrap();
        assert!(normalize_name(&"ł".repeat(64)).is_ok());
    }

    #[tokio::test(start_paused = true)]
    async fn token_valid_only_for_live_sessions() {
        let (r, _d) = registry(Duration::from_secs(60));
        let j = create(&r, "key", "s", PW).await.unwrap();
        assert!(r.token_valid(&j.media_token));
        assert!(!r.token_valid("other"));
        tokio::time::sleep(Duration::from_secs(61)).await;
        assert!(!r.token_valid(&j.media_token));
        // An expired session looks like any unknown one.
        let e = join(&r, "s", PW).await.err().unwrap();
        assert_eq!(e.code, ErrorCode::BadPassword);
    }

    #[tokio::test]
    async fn token_allows_only_own_queue() {
        use plulistentogether_protocol::{Command, Source, Track};
        let (r, _d) = registry(Duration::from_secs(60));
        let track = |id: &str| Track {
            source: Source::Youtube,
            id: id.into(),
            title: "t".into(),
            artists: vec![],
            duration_ms: 5000,
            artwork_url: None,
        };
        let r_ref = |id: &str| track(id).track_ref();
        let a = create(&r, "key", "a", PW).await.unwrap();
        let b = create(&r, "key", "b", PW).await.unwrap();
        let (ja, jb) = (
            a.handle.join("ala".into()).await.unwrap().unwrap(),
            b.handle.join("bob".into()).await.unwrap().unwrap(),
        );
        let add = |t: Track| Command::Add {
            tracks: vec![t],
            next: false,
        };
        a.handle
            .command(ja.member_id, add(track("yt1yt1yt1yt")))
            .await
            .unwrap()
            .unwrap();
        b.handle
            .command(jb.member_id, add(track("yt2yt2yt2yt")))
            .await
            .unwrap()
            .unwrap();
        assert!(r.token_allows(&a.media_token, &r_ref("yt1yt1yt1yt")));
        assert!(!r.token_allows(&a.media_token, &r_ref("yt2yt2yt2yt")));
        assert!(r.token_allows(&b.media_token, &r_ref("yt2yt2yt2yt")));
        assert!(!r.token_allows("nope", &r_ref("yt1yt1yt1yt")));
        let entry = a.handle.snapshot().await.unwrap().queue[0].id;
        a.handle
            .command(ja.member_id, Command::Remove { entry })
            .await
            .unwrap()
            .unwrap();
        assert!(!r.token_allows(&a.media_token, &r_ref("yt1yt1yt1yt")));
    }

    #[tokio::test(start_paused = true)]
    async fn hashing_is_bounded() {
        let (r, _d) = registry(Duration::from_secs(600));
        let limits = Limits::new(10, Duration::from_secs(600), 1);
        r.create("key", "s", PW, None, IP, &limits).await.unwrap();
        let held = limits.hashing.clone().acquire_owned().await.unwrap();
        let e = r.join("s", PW, IP, &limits).await.err().unwrap();
        assert_eq!(e.code, ErrorCode::TooManyAttempts);
        // Waiting for a hash slot is not a failed login.
        drop(held);
        r.join("s", PW, IP, &limits).await.unwrap();
    }

    #[tokio::test]
    async fn failures_are_counted_but_success_is_not() {
        let (r, _d) = registry(Duration::from_secs(60));
        let limits = Limits::new(2, Duration::from_secs(600), 2);
        r.create("key", "s", PW, None, IP, &limits).await.unwrap();
        for _ in 0..5 {
            r.join("s", PW, IP, &limits).await.unwrap();
        }
        for _ in 0..2 {
            let e = r
                .join("s", "bad-password", IP, &limits)
                .await
                .err()
                .unwrap();
            assert_eq!(e.code, ErrorCode::BadPassword);
        }
        let e = r.join("s", PW, IP, &limits).await.err().unwrap();
        assert_eq!(e.code, ErrorCode::TooManyAttempts);
    }

    async fn create_with_id(r: &Arc<Registry>, name: &str, id: &str) -> Joinable {
        r.create("key", name, PW, Some(id), IP, &Limits::default())
            .await
            .unwrap()
    }

    fn ids(of: &[&str]) -> Vec<String> {
        of.iter().map(|s| (*s).to_owned()).collect()
    }

    #[tokio::test]
    async fn create_reuses_given_room_id() {
        let (r, _d) = registry(Duration::from_secs(60));
        let id = "ab".repeat(32);
        let made = create_with_id(&r, "s", &id).await;
        assert_eq!(made.room_id, id);
        assert_eq!(join(&r, "s", PW).await.unwrap().room_id, id);
    }

    #[tokio::test(start_paused = true)]
    async fn room_id_survives_expiry() {
        let (r, _d) = registry(Duration::from_secs(60));
        let id = create(&r, "key", "s", PW).await.unwrap().room_id;
        assert!(valid_room_id(&id));
        tokio::time::sleep(Duration::from_secs(61)).await;
        assert!(r.room_status(&ids(&[&id])).await.is_empty());
        create_with_id(&r, "s", &id).await;
        let found = r.room_status(&ids(&[&id])).await;
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].room_id, id);
    }

    #[tokio::test]
    async fn bad_or_taken_room_id_is_replaced() {
        let (r, _d) = registry(Duration::from_secs(60));
        let bad = create_with_id(&r, "a", "x").await.room_id;
        assert!(valid_room_id(&bad));
        let taken = create_with_id(&r, "b", &bad).await.room_id;
        assert!(valid_room_id(&taken));
        assert_ne!(taken, bad);
    }

    #[tokio::test]
    async fn room_status_counts_members() {
        let (r, _d) = registry(Duration::from_secs(60));
        let j = create(&r, "key", "s", PW).await.unwrap();
        let asked = ids(&[&j.room_id, &"0".repeat(64), &j.room_id]);
        let count = |members| {
            vec![RoomStatus {
                room_id: j.room_id.clone(),
                members,
            }]
        };
        assert_eq!(r.room_status(&asked).await, count(0));
        j.handle.join("ala".into()).await.unwrap().unwrap();
        assert_eq!(r.room_status(&asked).await, count(1));
    }
}
