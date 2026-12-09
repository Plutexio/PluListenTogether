//! The [`Fetcher`] that runs yt-dlp, plus the pure parsers for its output.

use std::path::{Path, PathBuf};
use std::process::Stdio;

use anyhow::{Context, bail};
use async_trait::async_trait;
use plulistentogether_protocol::{Source, Track, TrackRef};
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};
use tokio::process::Command;

use super::fetcher::{Fetcher, Resolved};

const SOUNDCLOUD_PREFIX: &str = "https://soundcloud.com/";

pub struct YtDlp {
    bin: PathBuf,
}

impl YtDlp {
    pub fn new(bin: PathBuf) -> YtDlp {
        YtDlp { bin }
    }

    fn command(&self, args: Vec<String>) -> Command {
        let mut c = Command::new(&self.bin);
        c.args(args).kill_on_drop(true).stdin(Stdio::null());
        // Its own process group, so that the helpers yt-dlp starts (ffmpeg)
        // can be killed together with it.
        #[cfg(unix)]
        c.process_group(0);
        c
    }

    /// Runs yt-dlp to completion and returns its stdout.
    async fn run(&self, mut cmd: Command) -> anyhow::Result<String> {
        let child = cmd
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .with_context(|| format!("cannot run {}", self.bin.display()))?;
        let mut group = GroupKill::new(child.id());
        let out = child.wait_with_output().await?;
        group.disarm();
        if !out.status.success() {
            bail!(
                "yt-dlp failed: {}",
                last_line(&String::from_utf8_lossy(&out.stderr))
            );
        }
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    }
}

/// Kills the whole process group of a yt-dlp run when dropped, which happens
/// when the run is cancelled (timeout, closed connection) while its helper
/// processes are still going. Disarmed once yt-dlp has been waited for: after
/// that the pid may belong to somebody else.
struct GroupKill(Option<u32>);

impl GroupKill {
    fn new(pid: Option<u32>) -> GroupKill {
        GroupKill(pid)
    }

    fn disarm(&mut self) {
        self.0 = None;
    }
}

impl Drop for GroupKill {
    fn drop(&mut self) {
        #[cfg(unix)]
        if let Some(pid) = self.0.take() {
            // The child leads its own group (`process_group(0)`), so the
            // group id is its pid.
            // SAFETY: plain syscall without pointers.
            unsafe {
                libc::killpg(pid as libc::pid_t, libc::SIGKILL);
            }
        }
    }
}

/// Options every yt-dlp run gets: no user config, no generic extractor (which
/// would fetch arbitrary URLs).
fn base_args() -> Vec<String> {
    ["--ignore-config", "--use-extractors", "default,-generic"]
        .map(String::from)
        .to_vec()
}

pub fn search_args(prefix: &str, limit: usize, query: &str) -> Vec<String> {
    let mut a = base_args();
    // Flat entries of SoundCloud search carry title, duration and
    // webpage_url (checked against real output), so --flat-playlist is fine
    // for both sources.
    a.extend(["--flat-playlist", "--dump-json", "--no-warnings"].map(String::from));
    a.push(format!("{prefix}{limit}:{query}"));
    a
}

pub fn resolve_args(url: &str, max: usize) -> Vec<String> {
    let mut a = base_args();
    a.extend(["-J", "--flat-playlist", "--playlist-end"].map(String::from));
    a.push((max + 1).to_string());
    a.push("--no-warnings".into());
    // Everything after `--` is a URL, never an option.
    a.push("--".into());
    a.push(url.into());
    a
}

pub fn download_args(url: &str, out_template: &str) -> Vec<String> {
    let mut a = base_args();
    a.extend(
        [
            "-f",
            "bestaudio[ext=m4a]/bestaudio",
            "-x",
            "--audio-format",
            "m4a",
            "--no-playlist",
            "--playlist-items",
            "1",
            "--max-filesize",
            "200M",
            "--match-filter",
            "!is_live & duration <= 14400",
            "--newline",
            "--no-warnings",
            "--progress-template",
            "download:plt %(progress._percent_str)s",
            "-o",
        ]
        .map(String::from),
    );
    a.push(out_template.into());
    a.push("--".into());
    a.push(url.into());
    a
}

fn last_line(s: &str) -> String {
    s.lines()
        .rev()
        .find(|l| !l.trim().is_empty())
        .unwrap_or("no output")
        .trim()
        .to_string()
}

#[async_trait]
impl Fetcher for YtDlp {
    async fn search(
        &self,
        source: Source,
        query: &str,
        limit: usize,
    ) -> anyhow::Result<Vec<Track>> {
        let prefix = match source {
            Source::Youtube => "ytsearch",
            Source::Soundcloud => "scsearch",
            Source::Spotify => bail!("spotify is searched by the client"),
        };
        let out = self
            .run(self.command(search_args(prefix, limit, query)))
            .await?;
        Ok(out
            .lines()
            .filter_map(|l| serde_json::from_str::<Value>(l).ok())
            .filter_map(|v| parse_entry(&v, source))
            .take(limit)
            .collect())
    }

    async fn resolve(&self, url: &str, max: usize) -> anyhow::Result<Resolved> {
        let Some(source) = source_of_url(url) else {
            bail!("unsupported link");
        };
        let out = self.run(self.command(resolve_args(url, max))).await?;
        let v: Value = serde_json::from_str(&out).context("bad yt-dlp output")?;
        parse_resolved(&v, source, max)
    }

    async fn download(
        &self,
        track: &TrackRef,
        dest: &Path,
        progress: &(dyn Fn(f32) + Send + Sync),
    ) -> anyhow::Result<()> {
        let out_template = format!("{}.%(ext)s", dest.with_extension("").display());
        let mut child = self
            .command(download_args(&source_url(track), &out_template))
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .with_context(|| format!("cannot run {}", self.bin.display()))?;
        let mut group = GroupKill::new(child.id());
        let mut stderr = child.stderr.take().expect("piped");
        let err_task = tokio::spawn(async move {
            let mut s = String::new();
            let _ = stderr.read_to_string(&mut s).await;
            s
        });
        let mut lines = BufReader::new(child.stdout.take().expect("piped")).lines();
        while let Some(line) = lines.next_line().await? {
            if let Some(p) = parse_progress(&line) {
                progress(p);
            }
        }
        let status = child.wait().await?;
        group.disarm();
        let err = err_task.await.unwrap_or_default();
        if !status.success() {
            bail!("yt-dlp failed: {}", last_line(&err));
        }
        if !dest.exists() {
            bail!("yt-dlp produced no file");
        }
        Ok(())
    }
}

fn parse_resolved(v: &Value, source: Source, max: usize) -> anyhow::Result<Resolved> {
    if v.get("_type").and_then(Value::as_str) == Some("playlist") {
        let entries = v
            .get("entries")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let truncated = entries.len() > max;
        let tracks = entries
            .iter()
            .filter_map(|e| parse_entry(e, source))
            .take(max)
            .collect::<Vec<_>>();
        Ok(Resolved { tracks, truncated })
    } else {
        match parse_entry(v, source) {
            Some(t) => Ok(Resolved {
                tracks: vec![t],
                truncated: false,
            }),
            None => bail!("this link has no playable track (live stream?)"),
        }
    }
}

/// Turns one yt-dlp entry into a track. Live streams and entries without a
/// duration give `None`.
pub fn parse_entry(v: &Value, source: Source) -> Option<Track> {
    if v.get("is_live").and_then(Value::as_bool) == Some(true) {
        return None;
    }
    let duration = v.get("duration").and_then(Value::as_f64)?;
    if duration <= 0.0 {
        return None;
    }
    let duration_ms = (duration * 1000.0).round() as u64;
    let text = |k: &str| v.get(k).and_then(Value::as_str).filter(|s| !s.is_empty());
    let title = text("title")?.to_string();
    match source {
        Source::Youtube => {
            let id = text("id")?.to_string();
            let artist = text("channel").or_else(|| text("uploader"))?;
            let artist = artist
                .strip_suffix(" - Topic")
                .unwrap_or(artist)
                .to_string();
            Some(Track {
                artwork_url: Some(format!("https://i.ytimg.com/vi/{id}/hqdefault.jpg")),
                source,
                id,
                title,
                artists: vec![artist],
                duration_ms,
            })
        }
        Source::Soundcloud => {
            let url = text("webpage_url").or_else(|| text("url"))?;
            let id = url.strip_prefix(SOUNDCLOUD_PREFIX)?;
            let id = id.split(['?', '#']).next().unwrap_or(id).trim_matches('/');
            if id.is_empty() {
                return None;
            }
            // SoundCloud entries have a `thumbnail` only sometimes; fall back
            // to the biggest of `thumbnails` (listed smallest first).
            let artwork_url = text("thumbnail").map(str::to_string).or_else(|| {
                v.get("thumbnails")?
                    .as_array()?
                    .last()?
                    .get("url")?
                    .as_str()
                    .map(str::to_string)
            });
            Some(Track {
                source,
                id: id.to_string(),
                title,
                artists: text("uploader")
                    .map(|s| vec![s.to_string()])
                    .unwrap_or_default(),
                duration_ms,
                artwork_url,
            })
        }
        Source::Spotify => None,
    }
}

/// `plt  42.3%` gives `Some(0.423)`; any other line gives `None`.
pub fn parse_progress(line: &str) -> Option<f32> {
    let rest = line.strip_prefix("plt")?.trim().strip_suffix('%')?;
    // f64 first so that 42.3 gives exactly the f32 nearest to 0.423.
    let pct: f64 = rest.trim().parse().ok()?;
    Some((pct / 100.0).clamp(0.0, 1.0) as f32)
}

/// The page URL yt-dlp should be given for a track.
pub fn source_url(t: &TrackRef) -> String {
    match t.source {
        Source::Youtube => format!("https://www.youtube.com/watch?v={}", t.id),
        Source::Soundcloud => format!("{SOUNDCLOUD_PREFIX}{}", t.id),
        Source::Spotify => String::new(),
    }
}

/// Which service a link belongs to. Spotify and everything else give `None`
/// (Spotify links are expanded by the client).
pub fn source_of_url(url: &str) -> Option<Source> {
    let u = url::Url::parse(url).ok()?;
    // Plain https only, with no credentials and no custom port.
    if u.scheme() != "https"
        || u.port().is_some()
        || !u.username().is_empty()
        || u.password().is_some()
    {
        return None;
    }
    match u.host_str()? {
        "youtube.com" | "www.youtube.com" | "music.youtube.com" | "m.youtube.com" | "youtu.be" => {
            Some(Source::Youtube)
        }
        "soundcloud.com" | "m.soundcloud.com" | "on.soundcloud.com" => Some(Source::Soundcloud),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const YT_SEARCH: &str = include_str!("../../tests/fixtures/yt_search.jsonl");
    const SC_SEARCH: &str = include_str!("../../tests/fixtures/sc_search.jsonl");
    const YT_PLAYLIST: &str = include_str!("../../tests/fixtures/yt_playlist.json");
    const YT_LIVE: &str = include_str!("../../tests/fixtures/yt_live.json");

    fn lines(s: &str, src: Source) -> Vec<Track> {
        s.lines()
            .map(|l| serde_json::from_str::<Value>(l).unwrap())
            .filter_map(|v| parse_entry(&v, src))
            .collect()
    }

    #[test]
    fn parses_youtube_search() {
        let t = lines(YT_SEARCH, Source::Youtube);
        assert_eq!(t.len(), 3);
        for t in t {
            assert_eq!(t.source, Source::Youtube);
            assert!(t.duration_ms > 0);
            assert!(
                t.artwork_url
                    .unwrap()
                    .starts_with("https://i.ytimg.com/vi/")
            );
        }
    }

    #[test]
    fn parses_soundcloud_search() {
        let t = lines(SC_SEARCH, Source::Soundcloud);
        assert_eq!(t.len(), 3);
        for t in t {
            assert!(!t.id.starts_with("http"));
            let r = t.track_ref();
            assert!(source_url(&r).starts_with("https://soundcloud.com/"));
            assert!(t.artwork_url.is_some());
        }
    }

    #[test]
    fn parses_playlist_fixture() {
        let v: Value = serde_json::from_str(YT_PLAYLIST).unwrap();
        let r = parse_resolved(&v, Source::Youtube, 100).unwrap();
        assert_eq!(r.tracks.len(), 3);
        assert!(!r.truncated);
        let r = parse_resolved(&v, Source::Youtube, 2).unwrap();
        assert_eq!(r.tracks.len(), 2);
        assert!(r.truncated);
    }

    #[test]
    fn topic_suffix_is_stripped() {
        let v = json!({"id":"x","title":"t","channel":"Artist - Topic","duration":10});
        assert_eq!(
            parse_entry(&v, Source::Youtube).unwrap().artists,
            ["Artist"]
        );
    }

    #[test]
    fn live_and_durationless_are_skipped() {
        let live: Value = serde_json::from_str(YT_LIVE).unwrap();
        assert!(parse_entry(&live, Source::Youtube).is_none());
        let v = json!({"id":"x","title":"t","channel":"A"});
        assert!(parse_entry(&v, Source::Youtube).is_none());
        let single: Value = serde_json::from_str(YT_LIVE).unwrap();
        assert!(parse_resolved(&single, Source::Youtube, 10).is_err());
    }

    #[test]
    fn source_of_url_cases() {
        for u in [
            "https://youtube.com/watch?v=x",
            "https://www.youtube.com/watch?v=x",
            "https://music.youtube.com/watch?v=x",
            "https://m.youtube.com/watch?v=x",
            "https://youtu.be/x",
        ] {
            assert_eq!(source_of_url(u), Some(Source::Youtube), "{u}");
        }
        for u in [
            "https://soundcloud.com/a/b",
            "https://m.soundcloud.com/a/b",
            "https://on.soundcloud.com/abc",
        ] {
            assert_eq!(source_of_url(u), Some(Source::Soundcloud), "{u}");
        }
        assert_eq!(source_of_url("https://open.spotify.com/track/x"), None);
        assert_eq!(source_of_url("https://evil.com/youtube.com"), None);
        assert_eq!(source_of_url("--exec=rm"), None);
        assert_eq!(source_of_url("http://youtube.com/watch?v=x"), None);
        assert_eq!(source_of_url("file:///etc/passwd"), None);
    }

    #[test]
    fn source_of_url_requires_https_default_port() {
        assert_eq!(source_of_url("http://youtube.com/watch?v=x"), None);
        assert_eq!(source_of_url("https://youtube.com:8080/watch?v=x"), None);
        assert_eq!(source_of_url("https://user@youtube.com/watch?v=x"), None);
        assert_eq!(source_of_url("https://user:pw@soundcloud.com/a/b"), None);
        assert_eq!(
            source_of_url("https://youtube.com/watch?v=x"),
            Some(Source::Youtube)
        );
    }

    fn after<'a>(args: &'a [String], flag: &str) -> Option<&'a str> {
        let i = args.iter().position(|a| a == flag)?;
        args.get(i + 1).map(String::as_str)
    }

    #[test]
    fn args_are_hardened() {
        let search = search_args("ytsearch", 10, "q");
        let resolve = resolve_args("https://youtu.be/x", 100);
        let download = download_args("https://youtu.be/x", "/tmp/o.%(ext)s");
        for args in [&search, &resolve, &download] {
            assert!(args.iter().any(|a| a == "--ignore-config"), "{args:?}");
            assert_eq!(after(args, "--use-extractors"), Some("default,-generic"));
        }
        assert_eq!(after(&download, "--max-filesize"), Some("200M"));
        assert_eq!(
            after(&download, "--match-filter"),
            Some("!is_live & duration <= 14400")
        );
        assert!(download.iter().any(|a| a == "--no-playlist"));
        assert_eq!(after(&download, "--playlist-items"), Some("1"));
        for args in [&resolve, &download] {
            let n = args.len();
            assert_eq!(args[n - 2], "--");
            assert_eq!(args[n - 1], "https://youtu.be/x");
        }
        assert_eq!(search.last().unwrap(), "ytsearch10:q");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn timeout_kills_whole_process_group() {
        use std::os::unix::fs::PermissionsExt;
        use std::time::Duration;

        let dir = tempfile::tempdir().unwrap();
        let pid_file = dir.path().join("child.pid");
        let script = dir.path().join("fake-yt-dlp");
        std::fs::write(
            &script,
            format!(
                "#!/bin/sh\nsleep 1000 &\necho $! > '{}'\nsleep 1000\n",
                pid_file.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();

        let f = YtDlp::new(script);
        let track = TrackRef {
            source: Source::Youtube,
            id: "dQw4w9WgXcQ".into(),
        };
        let dest = dir.path().join("x.part.m4a");
        let r = tokio::time::timeout(
            Duration::from_millis(500),
            f.download(&track, &dest, &|_| {}),
        )
        .await;
        assert!(r.is_err(), "the fake yt-dlp should still be running");

        let pid: i32 = std::fs::read_to_string(&pid_file)
            .expect("the script ran")
            .trim()
            .parse()
            .unwrap();
        // A killed process may linger as a zombie until its parent reaps it.
        let gone = |pid: i32| {
            // SAFETY: signal 0 only checks that the process exists.
            let exists = unsafe { libc::kill(pid, 0) } == 0;
            !exists
                || std::fs::read_to_string(format!("/proc/{pid}/stat"))
                    .is_ok_and(|s| s.rsplit(") ").next().is_some_and(|r| r.starts_with('Z')))
        };
        let mut dead = false;
        for _ in 0..40 {
            if gone(pid) {
                dead = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(dead, "the helper process {pid} survived");
    }

    #[test]
    fn progress_line() {
        assert_eq!(parse_progress("plt  42.3%"), Some(0.423));
        assert_eq!(parse_progress("plt 100.0%"), Some(1.0));
        assert_eq!(parse_progress("[download] 42%"), None);
        assert_eq!(parse_progress("plt NA"), None);
    }

    fn ytdlp() -> YtDlp {
        YtDlp::new("yt-dlp".into())
    }

    #[tokio::test]
    #[ignore = "needs network and yt-dlp"]
    async fn live_search_youtube() {
        let t = ytdlp()
            .search(Source::Youtube, "daft punk", 3)
            .await
            .unwrap();
        assert!(!t.is_empty());
        assert!(
            t.iter()
                .all(|t| t.source == Source::Youtube && t.duration_ms > 0)
        );
    }

    #[tokio::test]
    #[ignore = "needs network and yt-dlp"]
    async fn live_download_soundcloud() {
        let f = ytdlp();
        let t = f.search(Source::Soundcloud, "lofi", 3).await.unwrap();
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("x.part.m4a");
        f.download(&t[0].track_ref(), &dest, &|_| {}).await.unwrap();
        assert!(std::fs::metadata(&dest).unwrap().len() > 10_000);
    }

    #[tokio::test]
    #[ignore = "needs network and yt-dlp"]
    async fn live_resolve_playlist_truncates() {
        let url = "https://www.youtube.com/playlist?list=PLFgquLnL59alCl_2TQvOiD5Vgm1hCaGSI";
        let r = ytdlp().resolve(url, 2).await.unwrap();
        assert_eq!(r.tracks.len(), 2);
        assert!(r.truncated);
    }
}
