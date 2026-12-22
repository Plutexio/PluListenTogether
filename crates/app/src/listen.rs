//! The `Listen` QML singleton: the bridge between the pages and the client
//! core.
//!
//! A tokio runtime lives in `Core`; everything that touches the network or
//! the sound card runs on it, and results come back to the Qt thread through
//! `qt_thread().queue(...)`. Invokables only update plain state and spawn
//! tasks, so QML never waits for anything slow. Structured data crosses as
//! JSON strings (see `view`).

#[cxx_qt::bridge]
pub mod qobject {
    unsafe extern "C++" {
        include!("cxx-qt-lib/qstring.h");
        type QString = cxx_qt_lib::QString;
    }

    #[auto_cxx_name]
    extern "RustQt" {
        #[qobject]
        #[qml_element]
        #[qml_singleton]
        /// "connect" | "joining" | "session"
        #[qproperty(QString, phase)]
        /// The connection's state in words.
        #[qproperty(QString, connection)]
        /// Why joining failed, or "".
        #[qproperty(QString, connect_error)]
        /// `view::session_json`, or "".
        #[qproperty(QString, session)]
        #[qproperty(i32, member_id)]
        /// The Spotify account's name, or "" when logged out.
        #[qproperty(QString, spotify_user)]
        /// Whether the Web API login (search) works.
        #[qproperty(bool, spotify_search)]
        #[qproperty(bool, spotify_busy)]
        /// `view::stats_json`, refreshed every 500 ms in a session.
        #[qproperty(QString, stats)]
        /// `view::settings_json`
        #[qproperty(QString, settings)]
        /// Whether this build can show a Discord status at all.
        #[qproperty(bool, discord_available)]
        /// `view::recent_json`: the recent sessions that are alive.
        #[qproperty(QString, recent)]
        type Listen = super::ListenRust;

        /// Call once when the window is up: handles `--demo` and
        /// `--connect-test`, and starts listening for SIGTERM.
        #[qinvokable]
        fn startup(self: Pin<&mut Self>);

        /// Empty `key` means the saved one. Saves server, key and nick; the
        /// session and its password only once it has been entered.
        #[qinvokable]
        fn connect_session(
            self: Pin<&mut Self>,
            server: &QString,
            key: &QString,
            nick: &QString,
            name: &QString,
            password: &QString,
            create: bool,
        );

        /// Asks the servers which recent sessions are alive; `recent` follows.
        /// Does nothing away from the connect page.
        #[qinvokable]
        fn refresh_recent(self: Pin<&mut Self>);

        /// Joins the recent session `id` with its saved password.
        #[qinvokable]
        fn join_recent(self: Pin<&mut Self>, id: &QString, nick: &QString);

        /// Removes the recent session `id` from the list.
        #[qinvokable]
        fn forget_recent(self: Pin<&mut Self>, id: &QString);

        #[qinvokable]
        fn leave(self: Pin<&mut Self>);

        /// A `Command` as JSON.
        #[qinvokable]
        fn command(self: Pin<&mut Self>, json: &QString);

        /// Returns the request id the answer will carry.
        #[qinvokable]
        fn search(self: Pin<&mut Self>, source: &QString, query: &QString) -> i32;

        #[qinvokable]
        fn add_link(self: Pin<&mut Self>, url: &QString, next: bool);

        /// Milliseconds into the current track, -1 when nothing plays.
        #[qinvokable]
        fn position_ms(&self) -> f64;

        #[qinvokable]
        fn set_volume(self: Pin<&mut Self>, volume: f64);

        /// Evens out YouTube and SoundCloud loudness to Spotify's.
        #[qinvokable]
        fn set_normalize(self: Pin<&mut Self>, on: bool);

        #[qinvokable]
        fn set_offset_ms(self: Pin<&mut Self>, ms: i32);

        /// "" is the system default.
        #[qinvokable]
        fn set_device(self: Pin<&mut Self>, name: &QString);

        /// A JSON array of device names as last listed (see `refresh_devices`).
        #[qinvokable]
        fn devices(&self) -> QString;

        /// Lists the devices in the background; `devicesUpdated` follows.
        #[qinvokable]
        fn refresh_devices(self: Pin<&mut Self>);

        /// Loads the Spotify playlists: `libraryPlaylists` or `libraryFailed`.
        #[qinvokable]
        fn library_load(self: Pin<&mut Self>);

        /// Loads one playlist's tracks (`"liked"` is the liked songs):
        /// `libraryTracks` or `libraryFailed`.
        #[qinvokable]
        fn library_open(self: Pin<&mut Self>, id: &QString);

        /// Adds tracks (a JSON array of `track_json` objects).
        #[qinvokable]
        fn add_tracks(self: Pin<&mut Self>, json: &QString, next: bool);

        #[qinvokable]
        fn spotify_login(self: Pin<&mut Self>);

        /// Gives up a login that waits for the browser and frees its ports.
        #[qinvokable]
        fn spotify_cancel_login(self: Pin<&mut Self>);

        #[qinvokable]
        fn spotify_logout(self: Pin<&mut Self>);

        #[qinvokable]
        fn export_logs(self: Pin<&mut Self>);

        /// Turns the system integrations on or off (media keys, Discord);
        /// the QML side calls it with the preferences at start and on change.
        #[qinvokable]
        fn set_integrations(self: Pin<&mut Self>, media_keys: bool, discord: bool);

        #[qsignal]
        fn search_results(self: Pin<&mut Self>, request_id: i32, json: &QString);

        #[qsignal]
        fn library_playlists(self: Pin<&mut Self>, json: &QString);

        #[qsignal]
        fn library_tracks(self: Pin<&mut Self>, list_id: &QString, json: &QString, truncated: bool);

        #[qsignal]
        fn library_failed(self: Pin<&mut Self>, message: &QString);

        #[qsignal]
        fn search_failed(self: Pin<&mut Self>, request_id: i32, message: &QString);

        /// Something to tell the user: a notice, a failed command, the result
        /// of adding a link or exporting the logs.
        #[qsignal]
        fn message(self: Pin<&mut Self>, text: &QString, is_error: bool);

        #[qsignal]
        fn devices_updated(self: Pin<&mut Self>);

        /// SIGINT or SIGTERM arrived: the window should quit.
        #[qsignal]
        fn quit_requested(self: Pin<&mut Self>);
    }

    impl cxx_qt::Threading for Listen {}
}

use std::path::PathBuf;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

use cxx_qt::{CxxQtType, Threading};
use cxx_qt_lib::QString;
use plulistentogether_client_core::LIBRARY_LIKED_MAX;
use plulistentogether_client_core::audio::output::Output;
use plulistentogether_client_core::client::{ClientEvent, ListenClient, position_ms};
use plulistentogether_client_core::clock::LocalClock;
use plulistentogether_client_core::connection::{ConnStatus, Connection, JoinRequest};
use plulistentogether_client_core::recent::{self, ActiveSession, RecentSession};
use plulistentogether_client_core::settings::Settings;
use plulistentogether_client_core::spotify::{SpotifyAccount, library, links, webapi};
use plulistentogether_client_core::text::{error_text, notice_text, status_text};
use plulistentogether_client_core::{logging, paths};
use plulistentogether_protocol::{
    Command, ErrorCode, ErrorInfo, MIN_PASSWORD_CHARS, Playback, Source, Track,
};
use tokio::runtime::{Builder, Handle, Runtime};
use tokio::sync::RwLock;
use tokio::task::JoinHandle;

use crate::discord::{self, DISCORD_APP_ID, DiscordHandle};
use crate::media_controls::{self, MediaControlsHandle};
use crate::{demo, view};

/// How long closing may take before the process stops waiting.
const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(1);

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn json_qstring(v: &serde_json::Value) -> QString {
    QString::from(&v.to_string())
}

/// Runs a command on the demo's session; returns the new `session_json`.
fn demo_apply(core: &Core, command: &Command) -> QString {
    let mut state = lock(&core.demo_state);
    demo::apply(&mut state, command, "ala");
    json_qstring(&view::session_json(&state, demo::ME))
}

fn flag(name: &str) -> bool {
    std::env::args().any(|a| a == name)
}

fn flag_value(name: &str) -> Option<String> {
    let args: Vec<String> = std::env::args().collect();
    let at = args.iter().position(|a| a == name)?;
    args.get(at + 1).cloned()
}

/// What outlives any one session: the runtime, settings and the Spotify
/// account.
struct Core {
    runtime: Mutex<Option<Runtime>>,
    handle: Handle,
    /// Held across awaits only for short operations; `leave` closes the
    /// connection first so pending requests fail fast and free the lock.
    client: Arc<RwLock<Option<ListenClient>>>,
    /// The connection and clock of the running session, readable without
    /// waiting for `client` (for `position_ms`).
    live: Mutex<Option<(Connection, LocalClock)>>,
    settings: Mutex<Settings>,
    settings_path: PathBuf,
    spotify: SpotifyAccount,
    tasks: Mutex<Vec<JoinHandle<()>>>,
    devices: Mutex<Vec<String>>,
    save_pending: AtomicBool,
    /// Which login attempt counts; cancelling moves it on, so the abandoned
    /// attempt's result is ignored.
    login_attempt: AtomicU64,
    demo: bool,
    demo_started: Instant,
    /// The demo's session, which the demo's commands change.
    demo_state: Mutex<plulistentogether_protocol::SessionState>,
    /// The recent sessions the servers last said were alive.
    active: Mutex<Vec<ActiveSession>>,
    /// Built on first use; `None` if that failed.
    status_http: OnceLock<Option<recent::HttpClient>>,
    /// One status request at a time.
    status_busy: AtomicBool,
}

/// Frees `status_busy` however the request ends.
struct StatusBusy(Arc<Core>);

impl Drop for StatusBusy {
    fn drop(&mut self) {
        self.0.status_busy.store(false, Ordering::SeqCst);
    }
}

static CORE: Mutex<Option<Arc<Core>>> = Mutex::new(None);

impl Core {
    fn new() -> Arc<Core> {
        let runtime = Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("plt-runtime")
            .enable_all()
            .build()
            .expect("cannot start the tokio runtime");
        let settings_path =
            paths::settings_file().unwrap_or_else(|_| PathBuf::from("settings.toml"));
        let settings = Settings::load(&settings_path).unwrap_or_else(|e| {
            tracing::warn!("cannot read the settings: {e:#}");
            Settings::default()
        });
        let spotify = SpotifyAccount::new(
            paths::config_dir()
                .unwrap_or_else(|_| PathBuf::from("."))
                .join("spotify"),
        );
        let core = Arc::new(Core {
            handle: runtime.handle().clone(),
            runtime: Mutex::new(Some(runtime)),
            client: Arc::new(RwLock::new(None)),
            live: Mutex::new(None),
            settings: Mutex::new(settings),
            settings_path,
            spotify,
            tasks: Mutex::new(Vec::new()),
            devices: Mutex::new(Vec::new()),
            save_pending: AtomicBool::new(false),
            login_attempt: AtomicU64::new(0),
            demo: flag("--demo"),
            demo_started: Instant::now(),
            demo_state: Mutex::new(demo::demo_state()),
            active: Mutex::new(Vec::new()),
            status_http: OnceLock::new(),
            status_busy: AtomicBool::new(false),
        });
        *lock(&CORE) = Some(core.clone());
        core
    }

    fn save_settings(&self) {
        let settings = lock(&self.settings).clone();
        if let Err(e) = settings.save(&self.settings_path) {
            tracing::warn!("cannot save the settings: {e:#}");
        }
    }

    /// Saves shortly after the last change, so dragging a slider writes the
    /// file once.
    fn save_settings_soon(self: &Arc<Self>) {
        if self.save_pending.swap(true, Ordering::SeqCst) {
            return;
        }
        let core = self.clone();
        self.handle.spawn(async move {
            tokio::time::sleep(Duration::from_millis(500)).await;
            core.save_pending.store(false, Ordering::SeqCst);
            core.save_settings();
        });
    }

    fn spawn_session_task(&self, task: JoinHandle<()>) {
        lock(&self.tasks).push(task);
    }

    fn abort_session_tasks(&self) {
        for task in lock(&self.tasks).drain(..) {
            task.abort();
        }
    }

    /// Ends the running session: pending requests fail, the sound stops.
    async fn close_client(&self) {
        let live = lock(&self.live).take();
        if let Some((conn, _)) = live {
            conn.close();
        }
        if let Some(client) = self.client.write().await.take() {
            client.close();
        }
    }

    fn spotify_state(&self) -> (String, bool) {
        let user = if self.spotify.has_saved_login() {
            self.spotify.username().unwrap_or_else(|| "Spotify".into())
        } else {
            String::new()
        };
        (user, self.spotify.web().has_login())
    }
}

/// Stops the sound, closes the connection and the runtime. Called when the
/// window closes; idempotent. Takes about as long as the audio thread needs
/// to stop, and never longer than `SHUTDOWN_TIMEOUT` waiting for tasks.
pub fn shutdown() {
    let Some(core) = lock(&CORE).take() else {
        return;
    };
    core.abort_session_tasks();
    let runtime = lock(&core.runtime).take();
    if let Some(runtime) = runtime {
        let cleanup = core.close_client();
        runtime.block_on(async {
            let _ = tokio::time::timeout(SHUTDOWN_TIMEOUT, cleanup).await;
        });
        runtime.shutdown_timeout(SHUTDOWN_TIMEOUT);
    }
}

pub struct ListenRust {
    phase: QString,
    connection: QString,
    connect_error: QString,
    session: QString,
    member_id: i32,
    spotify_user: QString,
    spotify_search: bool,
    spotify_busy: bool,
    stats: QString,
    settings: QString,
    discord_available: bool,
    recent: QString,
    core: Arc<Core>,
    next_request: i32,
    integrations: Integrations,
}

/// The system integrations, owned by the Qt thread (the Windows media
/// controls are tied to it).
#[derive(Default)]
struct Integrations {
    media_keys: bool,
    discord: bool,
    media: Option<MediaControlsHandle>,
    /// The system has no media service (no D-Bus session): do not retry
    /// every second; toggling the switch tries again.
    media_failed: bool,
    discord_handle: Option<DiscordHandle>,
    /// The session JSON last parsed, and what it parsed to.
    parsed: (String, Option<serde_json::Value>),
}

impl Default for ListenRust {
    fn default() -> Self {
        let core = Core::new();
        let (user, search) = core.spotify_state();
        let settings = json_qstring(&view::settings_json(&lock(&core.settings)));
        ListenRust {
            phase: QString::from("connect"),
            connection: QString::default(),
            connect_error: QString::default(),
            session: QString::default(),
            member_id: -1,
            spotify_user: QString::from(&user),
            spotify_search: search,
            spotify_busy: false,
            stats: QString::default(),
            settings,
            discord_available: DISCORD_APP_ID.is_some(),
            recent: QString::from("[]"),
            core,
            next_request: 0,
            integrations: Integrations::default(),
        }
    }
}

impl Drop for ListenRust {
    fn drop(&mut self) {
        shutdown();
    }
}

type Qt = cxx_qt::CxxQtThread<qobject::Listen>;

impl qobject::Listen {
    fn core(&self) -> Arc<Core> {
        self.rust().core.clone()
    }

    fn refresh_settings(mut self: Pin<&mut Self>) {
        let json = view::settings_json(&lock(&self.rust().core.settings));
        self.as_mut().set_settings(json_qstring(&json));
    }

    /// Shows the last answer of the servers, less what has been forgotten
    /// since it was asked for.
    fn publish_recent(mut self: Pin<&mut Self>) {
        let core = self.core();
        let json = {
            let active = lock(&core.active);
            // The demo's sessions are made up: the settings know nothing of
            // them (and are not to be touched).
            let remembered = if core.demo {
                active.iter().map(|a| a.session.clone()).collect()
            } else {
                lock(&core.settings).recent_sessions.clone()
            };
            view::recent_json(&active, &remembered)
        };
        self.as_mut().set_recent(json_qstring(&json));
    }

    pub fn refresh_recent(self: Pin<&mut Self>) {
        let core = self.core();
        if core.demo || self.phase().to_string() != "connect" {
            return;
        }
        let list = lock(&core.settings).recent_sessions.clone();
        if list.is_empty() {
            lock(&core.active).clear();
            self.publish_recent();
            return;
        }
        if core.status_busy.swap(true, Ordering::SeqCst) {
            return;
        }
        let busy = StatusBusy(core.clone());
        let qt = self.qt_thread();
        core.handle.clone().spawn(async move {
            let core = &busy.0;
            let http = core.status_http.get_or_init(|| {
                recent::http_client()
                    .map_err(|e| tracing::warn!("cannot ask for session status: {e:#}"))
                    .ok()
            });
            let Some(http) = http else { return };
            let active = recent::active(http, &list).await;
            *lock(&core.active) = active;
            let _ = qt.queue(|l| l.publish_recent());
        });
    }

    pub fn join_recent(self: Pin<&mut Self>, id: &QString, nick: &QString) {
        let core = self.core();
        if core.demo {
            return;
        }
        let id = id.to_string();
        let found = lock(&core.settings)
            .recent_sessions
            .iter()
            .find(|e| e.room_id == id)
            .cloned();
        let Some(session) = found else { return };
        self.connect_session(
            &QString::from(&session.server_url),
            &QString::default(),
            nick,
            &QString::from(&session.name),
            &QString::from(&session.password),
            false,
        );
    }

    pub fn forget_recent(self: Pin<&mut Self>, id: &QString) {
        let core = self.core();
        let id = id.to_string();
        if core.demo {
            lock(&core.active).retain(|a| a.session.room_id != id);
        } else {
            recent::forget(&mut lock(&core.settings).recent_sessions, &id);
            core.save_settings();
        }
        self.publish_recent();
    }

    fn refresh_spotify(mut self: Pin<&mut Self>) {
        let (user, search) = self.rust().core.spotify_state();
        self.as_mut().set_spotify_user(QString::from(&user));
        self.as_mut().set_spotify_search(search);
    }

    pub fn startup(mut self: Pin<&mut Self>) {
        let core = self.core();
        // SIGINT (and SIGTERM on unix) quit the window, which stops the
        // sound and the runtime in an orderly way.
        let qt = self.qt_thread();
        core.handle.clone().spawn(async move {
            wait_for_termination().await;
            let _ = qt.queue(|mut listen| listen.as_mut().quit_requested());
        });
        // Media controls and Discord follow the session about once a second
        // (and at once when it changes, see `refresh_integrations`).
        let qt = self.qt_thread();
        core.handle.clone().spawn(async move {
            let mut tick = tokio::time::interval(Duration::from_secs(1));
            loop {
                tick.tick().await;
                if qt
                    .queue(|mut listen| listen.as_mut().refresh_integrations())
                    .is_err()
                {
                    return;
                }
            }
        });
        self.as_mut().refresh_devices();

        if core.demo && flag_value("--page").as_deref() == Some("connect") {
            *lock(&core.active) = demo::demo_recent();
            self.publish_recent();
            return;
        }
        if core.demo {
            let me = demo::ME;
            let state = lock(&core.demo_state).clone();
            self.as_mut().set_member_id(me as i32);
            self.as_mut()
                .set_session(json_qstring(&view::session_json(&state, me)));
            self.as_mut()
                .set_connection(QString::from("Połączono (demo)"));
            self.as_mut().set_phase(QString::from("session"));
            let logged_in = !flag("--spotify-logged-out");
            self.as_mut()
                .set_spotify_user(QString::from(if logged_in { "demo" } else { "" }));
            self.as_mut().set_spotify_search(logged_in);
            self.as_mut().set_stats(json_qstring(&view::stats_json(
                &Default::default(),
                Some(23.0),
                "Domyślne urządzenie (demo)",
                48_000,
                false,
            )));
            return;
        }
        if let Some(mode) = flag_value("--connect-test") {
            // For tests and screenshots: connect from the saved fields. The
            // session's name and password come from the environment so the
            // password never shows in a process list.
            let settings = lock(&core.settings).clone();
            let name = std::env::var("PLT_TEST_SESSION").unwrap_or_else(|_| "test".into());
            let password = std::env::var("PLT_TEST_PASSWORD").unwrap_or_else(|_| "test".into());
            self.connect_session(
                &QString::from(&settings.server_url),
                &QString::default(),
                &QString::from(&settings.nick),
                &QString::from(&name),
                &QString::from(&password),
                mode == "create",
            );
        }
    }

    pub fn connect_session(
        mut self: Pin<&mut Self>,
        server: &QString,
        key: &QString,
        nick: &QString,
        name: &QString,
        password: &QString,
        create: bool,
    ) {
        if self.phase().to_string() == "joining" {
            return;
        }
        let core = self.core();
        let (server, key, nick, name, password) = (
            server.to_string().trim().to_owned(),
            key.to_string(),
            nick.to_string().trim().to_owned(),
            name.to_string().trim().to_owned(),
            password.to_string(),
        );
        let problem = if server.is_empty() {
            Some(String::from("Podaj adres serwera."))
        } else if nick.is_empty() {
            Some(String::from("Podaj swój nick."))
        } else if name.is_empty() {
            Some(String::from("Podaj nazwę sesji."))
        } else if create && key.is_empty() && lock(&core.settings).server_key.is_empty() {
            Some(String::from("Podaj klucz serwera, żeby utworzyć sesję."))
        } else if create && password.chars().count() < MIN_PASSWORD_CHARS {
            Some(error_text(&ErrorInfo::new(ErrorCode::WeakPassword, "")))
        } else {
            None
        };
        if let Some(problem) = problem {
            self.as_mut()
                .set_connect_error(QString::from(problem.as_str()));
            return;
        }
        let settings = {
            let mut settings = lock(&core.settings);
            settings.server_url = server;
            settings.nick = nick.clone();
            if !key.is_empty() {
                settings.server_key = key;
            }
            settings.clone()
        };
        core.save_settings();
        self.as_mut().refresh_settings();
        self.as_mut().set_connect_error(QString::default());
        self.as_mut().set_phase(QString::from("joining"));

        // What to remember once in; the server gives the id.
        let entered = RecentSession {
            server_url: settings.server_url.clone(),
            name: name.clone(),
            password: password.clone(),
            room_id: String::new(),
        };
        let join = if create {
            // Recreating a session keeps the id the friends know it by.
            let room_id =
                recent::room_id_for(&settings.recent_sessions, &settings.server_url, &name)
                    .map(str::to_owned);
            JoinRequest::Create {
                server_key: settings.server_key.clone(),
                name,
                password,
                nick,
                room_id,
            }
        } else {
            JoinRequest::Join {
                name,
                password,
                nick,
            }
        };
        let qt = self.qt_thread();
        let task_core = core.clone();
        core.handle.clone().spawn(async move {
            run_session(task_core, qt, settings, join, entered).await;
        });
    }

    pub fn leave(mut self: Pin<&mut Self>) {
        let core = self.core();
        core.abort_session_tasks();
        self.as_mut().set_phase(QString::from("connect"));
        self.as_mut().set_session(QString::default());
        self.as_mut().set_member_id(-1);
        self.as_mut().set_connection(QString::default());
        self.as_mut().set_stats(QString::default());
        if !core.demo {
            let task_core = core.clone();
            core.handle
                .clone()
                .spawn(async move { task_core.close_client().await });
        }
    }

    pub fn command(self: Pin<&mut Self>, json: &QString) {
        let core = self.core();
        let qt = self.qt_thread();
        let command: Command = match serde_json::from_str(&json.to_string()) {
            Ok(c) => c,
            Err(e) => {
                tracing::warn!("bad command from the UI: {e}");
                return;
            }
        };
        if core.demo {
            // No server: the demo applies the command to its own session.
            let json = demo_apply(&core, &command);
            let _ = qt.queue(move |mut l| {
                l.as_mut().set_session(json);
                l.as_mut().refresh_integrations();
            });
            return;
        }
        let task_core = core.clone();
        core.handle.clone().spawn(async move {
            let result = match task_core.client.read().await.as_ref() {
                Some(client) => client.command(command).await,
                None => Err(error_text(&plulistentogether_protocol::ErrorInfo::new(
                    plulistentogether_protocol::ErrorCode::BadMessage,
                    "not connected",
                ))),
            };
            if let Err(text) = result {
                let _ = qt.queue(move |mut l| l.as_mut().message(&QString::from(&text), true));
            }
        });
    }

    pub fn search(mut self: Pin<&mut Self>, source: &QString, query: &QString) -> i32 {
        let id = self.rust().next_request + 1;
        self.as_mut().rust_mut().next_request = id;
        let source = match source.to_string().as_str() {
            "spotify" => Source::Spotify,
            "youtube" => Source::Youtube,
            _ => Source::Soundcloud,
        };
        let query = query.to_string().trim().to_owned();
        let core = self.core();
        let qt = self.qt_thread();
        core.handle.clone().spawn(async move {
            let result = if core.demo {
                tokio::time::sleep(Duration::from_millis(300)).await;
                Ok(demo::demo_results(source, &query))
            } else {
                match core.client.read().await.as_ref() {
                    Some(client) => client.search(source, &query).await,
                    None => Err("Brak połączenia z serwerem.".to_string()),
                }
            };
            let _ = qt.queue(move |mut l| match result {
                Ok(tracks) => {
                    let json: Vec<_> = tracks.iter().map(view::track_json).collect();
                    l.as_mut()
                        .search_results(id, &json_qstring(&serde_json::Value::Array(json)));
                }
                Err(text) => l.as_mut().search_failed(id, &QString::from(&text)),
            });
        });
        id
    }

    pub fn add_link(self: Pin<&mut Self>, url: &QString, next: bool) {
        let core = self.core();
        let qt = self.qt_thread();
        let url = url.to_string();
        core.handle.clone().spawn(async move {
            let (text, is_error) = if core.demo {
                (
                    "Tryb demo: polecenie nie zostało wysłane.".to_string(),
                    true,
                )
            } else {
                match core.client.read().await.as_ref() {
                    Some(client) => match client.add_link(&url, next).await {
                        Ok((n, truncated)) => (view::added_text(n, truncated), false),
                        Err(text) => (text, true),
                    },
                    None => ("Brak połączenia z serwerem.".to_string(), true),
                }
            };
            let _ = qt.queue(move |mut l| l.as_mut().message(&QString::from(&text), is_error));
        });
    }

    pub fn library_load(self: Pin<&mut Self>) {
        let core = self.core();
        let qt = self.qt_thread();
        core.handle.clone().spawn(async move {
            let result = if core.demo {
                tokio::time::sleep(Duration::from_millis(300)).await;
                if flag("--spotify-logged-out") {
                    Err("Zaloguj się do Spotify.".to_string())
                } else {
                    Ok(demo::demo_playlists())
                }
            } else {
                match webapi::http_client() {
                    Ok(http) => library::playlists(&core.spotify, &http)
                        .await
                        .map_err(|e| format!("{e:#}")),
                    Err(e) => Err(format!("{e:#}")),
                }
            };
            let _ = qt.queue(move |mut l| match result {
                Ok(list) => {
                    let json = serde_json::to_value(list).expect("playlists serialize");
                    l.as_mut().library_playlists(&json_qstring(&json));
                }
                Err(text) => l.as_mut().library_failed(&QString::from(&text)),
            });
        });
    }

    pub fn library_open(self: Pin<&mut Self>, id: &QString) {
        let core = self.core();
        let qt = self.qt_thread();
        let id = id.to_string();
        core.handle.clone().spawn(async move {
            let result: Result<(Vec<Track>, bool), String> = if core.demo {
                tokio::time::sleep(Duration::from_millis(200)).await;
                Ok((demo::demo_playlist_tracks(&id), false))
            } else if id == "liked" {
                match webapi::http_client() {
                    Ok(http) => library::liked(&core.spotify, &http, LIBRARY_LIKED_MAX)
                        .await
                        .map_err(|e| format!("{e:#}")),
                    Err(e) => Err(format!("{e:#}")),
                }
            } else {
                links::expand(
                    &core.spotify,
                    &links::SpotifyLink::Playlist(id.clone()),
                    LIBRARY_LIKED_MAX,
                )
                .await
                .map_err(|e| format!("{e:#}"))
            };
            let _ = qt.queue(move |mut l| match result {
                Ok((tracks, truncated)) => {
                    let json: Vec<_> = tracks.iter().map(view::track_json).collect();
                    l.as_mut().library_tracks(
                        &QString::from(&id),
                        &json_qstring(&serde_json::Value::Array(json)),
                        truncated,
                    );
                }
                Err(text) => l.as_mut().library_failed(&QString::from(&text)),
            });
        });
    }

    pub fn add_tracks(self: Pin<&mut Self>, json: &QString, next: bool) {
        let core = self.core();
        let qt = self.qt_thread();
        let mut tracks: Vec<Track> = match serde_json::from_str(&json.to_string()) {
            Ok(t) => t,
            Err(e) => {
                tracing::warn!("bad tracks from the UI: {e}");
                return;
            }
        };
        let truncated = tracks.len() > links::MAX_COLLECTION;
        tracks.truncate(links::MAX_COLLECTION);
        if tracks.is_empty() {
            return;
        }
        let n = tracks.len();
        core.handle.clone().spawn(async move {
            let (text, is_error) = if core.demo {
                let json = demo_apply(&core, &Command::Add { tracks, next });
                let _ = qt.queue(move |mut l| l.as_mut().set_session(json));
                (view::added_text(n, truncated), false)
            } else {
                match core.client.read().await.as_ref() {
                    Some(client) => match client.command(Command::Add { tracks, next }).await {
                        Ok(()) => (view::added_text(n, truncated), false),
                        Err(text) => (text, true),
                    },
                    None => ("Brak połączenia z serwerem.".to_string(), true),
                }
            };
            let _ = qt.queue(move |mut l| l.as_mut().message(&QString::from(&text), is_error));
        });
    }

    pub fn position_ms(&self) -> f64 {
        let core = &self.rust().core;
        if core.demo {
            let state = lock(&core.demo_state);
            let duration = state
                .queue
                .iter()
                .find(|e| matches!(state.playback, Playback::Playing { entry, .. } | Playback::Paused { entry, .. } if entry == e.id))
                .map_or(180_000, |e| e.track.duration_ms);
            let elapsed = core.demo_started.elapsed().as_millis() as u64;
            return ((demo::START_POSITION_MS + elapsed) % duration) as f64;
        }
        let live = lock(&core.live).clone();
        live.and_then(|(conn, clock)| position_ms(&conn, clock))
            .map_or(-1.0, |ms| ms as f64)
    }

    pub fn set_volume(self: Pin<&mut Self>, volume: f64) {
        let core = self.core();
        let volume = volume.clamp(0.0, 1.0) as f32;
        lock(&core.settings).volume = volume;
        core.save_settings_soon();
        let task_core = core.clone();
        core.handle.clone().spawn(async move {
            if let Some(client) = task_core.client.read().await.as_ref() {
                client.set_volume(volume);
            }
        });
    }

    pub fn set_normalize(mut self: Pin<&mut Self>, on: bool) {
        let core = self.core();
        lock(&core.settings).normalize_volume = on;
        core.save_settings();
        self.as_mut().refresh_settings();
        core.handle.clone().spawn(async move {
            if let Some(client) = core.client.read().await.as_ref() {
                client.set_normalize(on);
            }
        });
    }

    pub fn set_offset_ms(self: Pin<&mut Self>, ms: i32) {
        let core = self.core();
        let qt = self.qt_thread();
        let ms = ms.clamp(-500, 500);
        let task_core = core.clone();
        core.handle.clone().spawn(async move {
            let device = match task_core.client.read().await.as_ref() {
                Some(client) => {
                    client.set_offset_ms(ms);
                    client.device_name()
                }
                None => demo_device().to_string(),
            };
            lock(&task_core.settings)
                .latency_offsets_ms
                .insert(device, ms);
            task_core.save_settings_soon();
            let _ = qt.queue(|l| l.refresh_settings());
        });
    }

    pub fn set_device(self: Pin<&mut Self>, name: &QString) {
        let core = self.core();
        let qt = self.qt_thread();
        let name = name.to_string();
        let device = Some(name.clone()).filter(|n| !n.is_empty());
        core.handle.clone().spawn(async move {
            let guard = core.client.write().await;
            let result = match guard.as_ref() {
                // Opening a device blocks for a moment; this is a runtime
                // worker, not the Qt thread.
                Some(client) => tokio::task::block_in_place(|| {
                    client.reopen_output(device.as_deref())?;
                    Ok::<_, anyhow::Error>(())
                }),
                None => Ok(()),
            };
            drop(guard);
            match result {
                Ok(()) => {
                    lock(&core.settings).output_device = device;
                    core.save_settings();
                    let _ = qt.queue(|l| l.refresh_settings());
                }
                Err(e) => {
                    let text = format!("{e:#}");
                    let _ = qt.queue(move |mut l| l.as_mut().message(&QString::from(&text), true));
                }
            }
        });
    }

    pub fn devices(&self) -> QString {
        let names = lock(&self.rust().core.devices).clone();
        json_qstring(&serde_json::json!(names))
    }

    pub fn refresh_devices(self: Pin<&mut Self>) {
        let core = self.core();
        let qt = self.qt_thread();
        core.handle.clone().spawn(async move {
            let names = tokio::task::spawn_blocking(Output::device_names)
                .await
                .unwrap_or_default();
            *lock(&core.devices) = names;
            let _ = qt.queue(|mut l| l.as_mut().devices_updated());
        });
    }

    pub fn spotify_login(mut self: Pin<&mut Self>) {
        if *self.spotify_busy() {
            return;
        }
        self.as_mut().set_spotify_busy(true);
        let core = self.core();
        let qt = self.qt_thread();
        let attempt = core.login_attempt.fetch_add(1, Ordering::SeqCst) + 1;
        core.handle.clone().spawn(async move {
            let result = core.spotify.login_interactive().await;
            if core.login_attempt.load(Ordering::SeqCst) != attempt {
                // Cancelled meanwhile: the dialog already moved on.
                tracing::info!("an abandoned Spotify login ended");
                return;
            }
            let _ = qt.queue(move |mut l| {
                l.as_mut().set_spotify_busy(false);
                l.as_mut().refresh_spotify();
                let (text, is_error) = match result {
                    Ok(name) => (format!("Zalogowano do Spotify jako {name}"), false),
                    Err(e) => (
                        format!("Logowanie do Spotify nie powiodło się: {e:#}"),
                        true,
                    ),
                };
                l.as_mut().message(&QString::from(&text), is_error);
            });
        });
    }

    pub fn spotify_cancel_login(mut self: Pin<&mut Self>) {
        let core = self.core();
        core.login_attempt.fetch_add(1, Ordering::SeqCst);
        self.as_mut().set_spotify_busy(false);
        let spotify = core.spotify.clone();
        core.handle
            .clone()
            .spawn_blocking(move || spotify.cancel_login());
    }

    pub fn spotify_logout(self: Pin<&mut Self>) {
        let core = self.core();
        let qt = self.qt_thread();
        core.handle.clone().spawn(async move {
            let result = core.spotify.logout().await;
            let _ = qt.queue(move |mut l| {
                l.as_mut().refresh_spotify();
                let (text, is_error) = match result {
                    Ok(()) => ("Wylogowano ze Spotify.".to_string(), false),
                    Err(e) => (format!("Nie udało się wylogować: {e:#}"), true),
                };
                l.as_mut().message(&QString::from(&text), is_error);
            });
        });
    }

    pub fn set_integrations(mut self: Pin<&mut Self>, media_keys: bool, discord: bool) {
        let integrations = &mut self.as_mut().rust_mut().get_mut().integrations;
        if integrations.media_keys != media_keys {
            integrations.media_keys = media_keys;
            integrations.media = None; // off, or a fresh start
            integrations.media_failed = false;
        }
        if integrations.discord != discord {
            integrations.discord = discord;
            integrations.discord_handle = None; // clears the status
        }
        self.refresh_integrations();
    }

    /// Brings media controls and Discord up to date with the session shown.
    /// Cheap and never waits for the system: they only get messages.
    fn refresh_integrations(mut self: Pin<&mut Self>) {
        let in_session = self.phase().to_string() == "session";
        let session = if in_session {
            self.session().to_string()
        } else {
            String::new()
        };
        let me = u64::try_from(*self.member_id()).unwrap_or(0);
        let position = self.as_ref().position_ms();
        let position = (position >= 0.0).then_some(position as u64);
        let qt = self.qt_thread();
        let rust = self.as_mut().rust_mut().get_mut();
        let integrations = &mut rust.integrations;
        if integrations.parsed.0 != session {
            let view = serde_json::from_str(&session).ok();
            integrations.parsed = (session, view);
        }
        let view = integrations.parsed.1.clone().unwrap_or_default();

        if integrations.media_keys {
            if integrations.media.is_none() && !integrations.media_failed {
                integrations.media = start_media(qt);
                integrations.media_failed = integrations.media.is_none() && cfg!(not(windows));
            }
            if let Some(media) = integrations.media.as_mut() {
                media.update(media_controls::now_playing(&view, position).as_ref());
            }
        }
        if let (true, Some(app_id)) = (integrations.discord, DISCORD_APP_ID) {
            let handle = integrations
                .discord_handle
                .get_or_insert_with(|| DiscordHandle::start(app_id));
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_millis() as i64);
            handle.update(discord::activity_for(&view, me, position, now));
        }
    }

    pub fn export_logs(self: Pin<&mut Self>) {
        let core = self.core();
        let qt = self.qt_thread();
        core.handle.clone().spawn(async move {
            let result = tokio::task::spawn_blocking(|| {
                let dest = dirs::download_dir()
                    .or_else(dirs::home_dir)
                    .or_else(|| std::env::current_dir().ok())
                    .ok_or_else(|| anyhow::anyhow!("nie ma gdzie zapisać"))?;
                logging::export(&paths::log_dir()?, &dest)
            })
            .await;
            let (text, is_error) = match result {
                Ok(Ok(path)) => (format!("Logi zapisano w {}", path.display()), false),
                Ok(Err(e)) => (format!("Nie udało się wyeksportować logów: {e:#}"), true),
                Err(e) => (format!("Nie udało się wyeksportować logów: {e}"), true),
            };
            let _ = qt.queue(move |mut l| l.as_mut().message(&QString::from(&text), is_error));
        });
    }
}

fn demo_device() -> &'static str {
    "Domyślne urządzenie (demo)"
}

#[cfg(unix)]
async fn wait_for_termination() {
    use tokio::signal::unix::{SignalKind, signal};
    match signal(SignalKind::terminate()) {
        Ok(mut term) => {
            tokio::select! {
                _ = term.recv() => {}
                _ = tokio::signal::ctrl_c() => {}
            }
        }
        Err(_) => {
            let _ = tokio::signal::ctrl_c().await;
        }
    }
}

#[cfg(not(unix))]
async fn wait_for_termination() {
    let _ = tokio::signal::ctrl_c().await;
}

/// Starts the client and follows it until the session ends.
async fn run_session(
    core: Arc<Core>,
    qt: Qt,
    settings: Settings,
    join: JoinRequest,
    entered: RecentSession,
) {
    let client = match ListenClient::start(&settings, join, core.spotify.clone()).await {
        Ok(client) => client,
        Err(e) => {
            let text = format!("{e:#}");
            let _ = qt.queue(move |mut l| {
                l.as_mut().set_connect_error(QString::from(&text));
                l.as_mut().set_phase(QString::from("connect"));
            });
            return;
        }
    };
    let conn = client.connection().clone();
    let clock = client.clock();
    *lock(&core.live) = Some((conn.clone(), clock));
    *core.client.write().await = Some(client);

    let task_core = core.clone();
    let task = tokio::spawn(follow(task_core, qt, conn, entered));
    core.spawn_session_task(task);
}

/// Adds the session just entered to the recent ones. A server that gives no
/// id cannot be asked about it later, so then there is nothing to keep.
fn remember_session(core: &Core, conn: &Connection, entered: &RecentSession) {
    let Some(room_id) = conn.room_id() else {
        return;
    };
    let entry = RecentSession {
        room_id,
        ..entered.clone()
    };
    recent::remember(&mut lock(&core.settings).recent_sessions, entry);
    core.save_settings();
}

/// Starts the system media controls; their events become `Listen.command`
/// calls on the Qt thread. `None` when the system has none to give (or, on
/// Windows, while Qt has not shown the window yet).
fn start_media(qt: Qt) -> Option<MediaControlsHandle> {
    #[cfg(windows)]
    let hwnd = Some(crate::win_hwnd::find()?);
    #[cfg(not(windows))]
    let hwnd = None;
    let on_command = move |command: Command| {
        let json = serde_json::to_string(&command).expect("a command serializes");
        let _ = qt.queue(move |mut l| l.as_mut().command(&QString::from(&json)));
    };
    match MediaControlsHandle::start(hwnd, on_command) {
        Ok(handle) => Some(handle),
        Err(e) => {
            tracing::debug!("system media controls are not available: {e}");
            None
        }
    }
}

/// Mirrors the connection into the properties until the session fails or the
/// task is aborted by `leave`.
async fn follow(core: Arc<Core>, qt: Qt, conn: Connection, entered: RecentSession) {
    let mut status = conn.status();
    let mut session = conn.session();
    let mut notices = conn.notices();
    let mut events = core.client.read().await.as_ref().map(|c| c.events());
    let mut tick = tokio::time::interval(Duration::from_millis(500));
    let mut joined = false;
    loop {
        // A failure to join: back to the form with the reason.
        let mut failure: Option<String> = None;
        tokio::select! {
            changed = status.changed() => {
                if changed.is_err() {
                    return;
                }
                let current = status.borrow_and_update().clone();
                let text = status_text(&current);
                let shown = text.clone();
                if qt.queue(move |mut l| l.as_mut().set_connection(QString::from(&shown))).is_err() {
                    return;
                }
                match current {
                    ConnStatus::Failed(e) => failure = Some(error_text(&e)),
                    ConnStatus::Reconnecting { last_error, .. } if !joined => {
                        tracing::warn!("cannot reach the server: {last_error}");
                        failure = Some(
                            "Nie można połączyć z serwerem. Sprawdź adres i połączenie z internetem.".into(),
                        );
                    }
                    _ => {}
                }
            }
            changed = session.changed() => {
                if changed.is_err() {
                    return;
                }
                let state = session.borrow_and_update().clone();
                if let Some(state) = state {
                    let me = conn.member_id().unwrap_or(0);
                    let json = json_qstring(&view::session_json(&state, me));
                    let first = !joined;
                    joined = true;
                    if first {
                        remember_session(&core, &conn, &entered);
                    }
                    let queued = qt.queue(move |mut l| {
                        l.as_mut().set_member_id(me as i32);
                        l.as_mut().set_session(json);
                        if first {
                            l.as_mut().set_phase(QString::from("session"));
                        }
                        l.as_mut().refresh_integrations();
                    });
                    if queued.is_err() {
                        return;
                    }
                }
            }
            notice = notices.recv() => {
                match notice {
                    Ok(n) => {
                        let text = notice_text(&n);
                        let _ = qt.queue(move |mut l| l.as_mut().message(&QString::from(&text), true));
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                    Err(_) => return,
                }
            }
            event = async {
                match events.as_mut() {
                    Some(rx) => rx.recv().await,
                    None => std::future::pending().await,
                }
            } => {
                match event {
                    Ok(ClientEvent::DeviceChanged { name, fallback }) => {
                        let mut text = format!("Dźwięk: {name}");
                        if fallback {
                            text.push_str(" (wybrane urządzenie niedostępne)");
                        }
                        let _ = qt.queue(move |mut l| l.as_mut().message(&QString::from(&text), false));
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                    Err(_) => events = None,
                }
            }
            _ = tick.tick() => {
                let stats = {
                    let guard = core.client.read().await;
                    guard.as_ref().map(|client| {
                        let rtt = conn.clock_sync().lock().ok().and_then(|s| s.rtt_ms());
                        view::stats_json(
                            &client.stats(),
                            rtt,
                            &client.device_name(),
                            client.sample_rate(),
                            client.device_lost(),
                        )
                    })
                };
                if let Some(stats) = stats
                    && qt.queue(move |mut l| l.as_mut().set_stats(json_qstring(&stats))).is_err()
                {
                    return;
                }
            }
        }
        if let Some(text) = failure {
            core.close_client().await;
            let _ = qt.queue(move |mut l| {
                l.as_mut().set_connect_error(QString::from(&text));
                l.as_mut().set_session(QString::default());
                l.as_mut().set_phase(QString::from("connect"));
            });
            return;
        }
    }
}
