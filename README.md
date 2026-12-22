# PluListenTogether

Listen to music together with a friend, in sync. Everyone plays the tracks
on their own machine; a small server keeps one shared queue and the shared
playback state (what plays, where, paused or not), and hands out the audio
of YouTube and SoundCloud tracks. Spotify tracks are played by each client
with its own account: the server never sees Spotify credentials or tokens.

The project is a Rust workspace:

- `crates/protocol`: the messages the server and the clients exchange
  (JSON over a WebSocket).
- `crates/server`: the session server.
- `crates/client-core`: the client library (connection, clock sync, audio
  engine).
- `crates/cli`: `plt-cli`, a console client for testing.

## Server

The server is a single binary (axum + tokio) that needs `yt-dlp` and `ffmpeg`
at run time. The easiest way to run it is Docker.

### Running

On the server, from a clone of this repository:

```sh
git clone https://github.com/Plutexio/PluListenTogether.git plulistentogether
cd plulistentogether
cp .env.example .env        # then set PLT_SERVER_KEY
chmod 600 .env
scripts/deploy-server.sh
```

The script builds and starts the container and waits until
`http://127.0.0.1:7880/health` answers `ok`. Run it again to update: it does
`git pull --ff-only` first (`--no-pull` deploys the checked-out commit as it
is, and `--prune` removes dangling Docker images afterwards). It refuses to
run with local changes to tracked files, and never writes `.env` or
`compose.override.yaml`. Use `compose.override.yaml` for settings that belong
to one host only, such as DNS servers for the container.

`PLT_SERVER_KEY` is required and must be at least 32 characters (generate one
with `openssl rand -hex 32`). Whoever knows it can create sessions; joining a
session needs only the session's name and password. State lives in memory
only; the disk holds just the cache of downloaded audio.

Without Docker: `PLT_SERVER_KEY=... cargo run --release -p plulistentogether-server`
(with `yt-dlp` and `ffmpeg` in `PATH`).

### Session status

`POST /sessions/status` with `{"room_ids": ["…"]}` (at most 20 ids, 4 KiB)
answers `{"sessions": [{"room_id": "…", "members": 2}]}` for those that are
alive. A room id is a secret 256-bit value that the server tells only to
members of the session, so the endpoint cannot be used to discover sessions.

### Behind a Cloudflare tunnel

The compose file publishes the port on `127.0.0.1` only, as 7880 by default
(set `PLT_HOST_PORT` in `.env` to change it). The audio cache lives in the
`cache` Docker volume. Point `cloudflared` at the port with an ingress entry
such as:

```yaml
ingress:
  - hostname: listen.<your-domain>
    service: http://localhost:7880
  - service: http_status:404
```

With a tunnel managed from the Cloudflare dashboard (`--token`), add the same
as a public hostname of the tunnel instead. WebSockets pass through the tunnel
without extra configuration. Clients then
use `wss://listen.<your-domain>/ws`.

### Updating yt-dlp

The container updates yt-dlp when it starts (`yt-dlp -U`), so restarting it
is enough: `docker compose restart`. Rebuild with
`docker compose up -d --build` to update the server itself.

### Settings

| Variable | Default | Meaning |
| --- | --- | --- |
| `PLT_SERVER_KEY` | (required) | Key needed to create a session; at least 32 characters |
| `PLT_LISTEN` | `0.0.0.0:7878` | Address to listen on |
| `PLT_CACHE_DIR` | `./cache` (`/cache` in the image) | Where downloaded audio is kept |
| `PLT_CACHE_LIMIT_MB` | `2048` | Cache size; least recently used files go first |
| `PLT_EMPTY_SESSION_TTL_SECS` | `3600` | How long an empty session lives |
| `PLT_DOWNLOAD_CONCURRENCY` | `2` | Downloads at the same time |
| `PLT_DOWNLOAD_TIMEOUT_SECS` | `600` | Give up on a download after this long |
| `PLT_YTDLP` | `yt-dlp` | Path to the yt-dlp binary |
| `PLT_LOG` | `info` | Log filter (`tracing` syntax, e.g. `debug`) |
| `PLT_CLIENT_IP_HEADER` | `cf-connecting-ip` | Header with the real client IP behind a proxy (login attempts and connections are limited per IP); empty trusts only the socket address |
| `PLT_AUTH_MAX_FAILURES` | `10` | Failed logins per IP within the window before it is blocked |
| `PLT_AUTH_WINDOW_SECS` | `600` | The window for failed logins |
| `PLT_HASH_CONCURRENCY` | `2` | Password hashes computed at the same time |
| `PLT_FETCH_CONCURRENCY` | `4` | Searches and link lookups (yt-dlp) at the same time |
| `PLT_MAX_CONNECTIONS` | `256` | Open connections overall (16 per IP) |
| `PLT_MEM_LIMIT` | `1g` | Memory limit of the container (compose only) |

## App

`plulistentogether` is the desktop app (Qt 6.6+, Linux and Windows) with the
look of PluScreenTime. Windows: unpack the `.zip` from
[Releases](../../releases) and run `plulistentogether.exe` (the `fonts/` folder
beside it holds the two typefaces). Linux: build it with
`cargo build --release -p plulistentogether`; this needs Qt 6.6+ with Quick,
QuickControls2, Widgets (for the tray icon) and ShaderTools (`qsb`), plus the
ALSA and D-Bus (`libdbus-1`) headers.

Windows build: install Visual Studio 2022 Build Tools ("Desktop development
with C++"), Rust from [rustup.rs](https://rustup.rs) and Qt 6.8 for MSVC with
Qt Shader Tools (`pip install aqtinstall`, then
`aqt install-qt windows desktop 6.8.3 win64_msvc2022_64 -m qtshadertools -O C:\Qt`).
Then, in the repository:

```powershell
powershell -ExecutionPolicy Bypass -File scripts\build-windows.ps1       # package in dist\PluListenTogether
powershell -ExecutionPolicy Bypass -File scripts\build-windows.ps1 -Run  # build and start
```

CI makes its Windows package with the same script.

Screens (all in Polish):

- **Connect**: server address, server key (only to create a session), nick,
  session name and password. Server, key and nick are remembered. Above the
  form, "Ostatnie sesje" lists up to five of the sessions entered lately that
  are still alive, with the number of people in each, to join with one click
  (asked every 5 s while the page is visible; the last 20 are kept, and those
  not running are only hidden). Their passwords are saved in `settings.toml`
  in clear text, like the server key.
- **Teraz gra**: cover, wavy progress bar (drag to seek), previous, play/pause,
  next, local volume, and the queue (the menu of an entry plays it now, plays
  it next, moves it up or down or removes it).
- **Szukaj**: Spotify, YouTube or SoundCloud search, and a field for a link to a
  track, album or playlist.
- **Ustawienia** (bottom of the drawer): the Spotify account, sound (device,
  volume, delay per device), appearance, the app itself (tray, notifications,
  media keys, Discord) and diagnostics (with log export).

Settings, themes and logs live where `plt-cli` keeps them (see below), in the
same `settings.toml`, plus `app.toml` and `themes/` for the app's own
preferences. For screenshots and testing: `--demo` (a made-up session, no
network), `--page now|search|connect` (`connect` shows the connect page with made-up
recent sessions), `--open appearance|spotify|audio|app|diagnostics`,
`--screenshot FILE [--screenshot-delay MS]`, `--size WxH`, `--search TEXT`,
`--source sp|yt|sc`, and `--connect-test create|join` (connects with the saved
fields; the session comes from `PLT_TEST_SESSION` and `PLT_TEST_PASSWORD`).
`PLT_FONT_DIR` points at a folder with the fonts.

System integration: media keys and the desktop's player widget (MPRIS on
Linux, the media overlay on Windows) control the session and show the current
track. The app has a tray icon; closing the window during a session hides it
there ("Wyjdź" in the tray menu really quits), and a track change shows a
notification while the window is away. All of it can be switched off under
Ustawienia, Aplikacja.

Discord "listening together" status: build with the environment variable
`PLT_DISCORD_APP_ID` set to a Discord application's ID (in CI, the repository
variable of the same name). The application needs an art asset named `logo`,
which shows when a track has no cover. Without the variable the feature is
absent from the build and the switch is hidden. When Discord is not running
the app retries quietly every 30 seconds.

## Test client `plt-cli`

`plt-cli` is a console client that plays YouTube, SoundCloud and Spotify
tracks in sync with other clients. Spotify needs your own Premium account. Download it from the
[Releases](../../releases) page (Windows `.zip`, Linux `.tar.gz`), or build it
with `cargo build --release -p plulistentogether-cli` (on Linux this needs the
ALSA development files, e.g. `libasound2-dev`).

```sh
plt-cli devices                     # list the audio outputs
plt-cli tone [--device NAME]        # 2 s of 440 Hz, to check the sound
plt-cli spotify login               # two browser pages (playback, then search); saved, needed once
plt-cli spotify whoami              # show the saved account (also: logout)
plt-cli --server wss://listen.<your-domain>/ws --nick ala --key KEY create room
plt-cli --nick bob join room        # server, key and nick are remembered
```

The session password is never a command-line argument (it would show up in the
process list and the shell history): `plt-cli` asks for it, or reads it from
the `PLT_PASSWORD` environment variable. A new session's password needs at
least 8 characters.

`--server`, `--key` and `--nick` are saved to `settings.toml` (readable by you
only), so giving `--key` once is enough; only whoever creates a session needs
the key. Inside a session type commands, one per line:

| Command | What it does |
|---|---|
| `search yt\|sc\|sp <text>` | search YouTube, SoundCloud or Spotify, numbered results |
| `add <n>...` | add results from the last search |
| `url <link>` | add a track, album or playlist (Spotify links are read with your own login, up to 100 tracks) |
| `play`, `pause`, `skip`, `prev` | control playback for everyone |
| `seek <s>` or `seek m:ss` | jump to a position |
| `queue` | show the queue and who is in the session |
| `spotify login\|logout\|whoami` | same as the command line form |
| `status` | Spotify account, connection, clock, audio device, drift and underruns |
| `offset <ms>` | delay for the current output device (Bluetooth), saved |
| `volume <0-100>` | local volume, saved |
| `logs` | write all logs to one file in the current directory |
| `quit` | leave |

Spotify credentials are stored in the `spotify/` folder next to them and never
leave your computer; the server only sees track ids.

Search goes through the PluListenTogether app in Spotify's developer
dashboard (the client id librespot uses is rate limited on the Web API). The
app is in development mode, so every account that wants to search must be
added under its **User Management**; playback and links work without that.

Settings and logs live in `%APPDATA%\PluListenTogether\` on Windows and in
`~/.config/plulistentogether/` on Linux (`settings.toml` and `logs/`). Set
`PLT_CONFIG_DIR` to use another directory and `PLT_LOG=debug` for more logs.

## License

MIT, see [LICENSE](LICENSE).
