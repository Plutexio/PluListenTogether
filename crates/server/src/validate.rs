//! Validation of everything a client sends that ends up in other people's
//! sessions (and in file names and yt-dlp command lines).

use plulistentogether_protocol::{ErrorCode, ErrorInfo, Source, Track, trusted_artwork};

pub const MIN_DURATION_MS: u64 = 1_000;
pub const MAX_DURATION_MS: u64 = 4 * 3600 * 1000;
pub const MAX_TITLE_CHARS: usize = 300;
pub const MAX_ARTISTS: usize = 10;
pub const MAX_ARTIST_CHARS: usize = 200;
pub const MAX_ARTWORK_CHARS: usize = 512;
pub const MAX_REASON_CHARS: usize = 200;

/// SoundCloud "pages" that are not a track: the second path segment must not
/// be one of these.
const SC_RESERVED: [&str; 11] = [
    "sets",
    "tracks",
    "likes",
    "reposts",
    "albums",
    "popular-tracks",
    "followers",
    "following",
    "comments",
    "spotlight",
    "toptracks",
];

// A leading `-` is allowed: real YouTube ids have one (`-UfI1X-MSig`), and an
// id never reaches yt-dlp on its own, only inside a fixed URL after `--`.
fn slug(s: &str) -> bool {
    (1..=100).contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// Whether `id` has the shape the source's ids really have.
pub fn check_id(source: Source, id: &str) -> bool {
    match source {
        Source::Youtube => {
            id.len() == 11
                && id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        }
        Source::Soundcloud => {
            let parts: Vec<&str> = id.split('/').collect();
            if !(2..=3).contains(&parts.len()) || !slug(parts[0]) || !slug(parts[1]) {
                return false;
            }
            if SC_RESERVED.contains(&parts[1]) {
                return false;
            }
            match parts.get(2) {
                None => true,
                Some(secret) => secret.strip_prefix("s-").is_some_and(|s| {
                    (1..=64).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_alphanumeric())
                }),
            }
        }
        Source::Spotify => id.len() == 22 && id.bytes().all(|b| b.is_ascii_alphanumeric()),
    }
}

fn invalid(what: &str) -> ErrorInfo {
    ErrorInfo::new(ErrorCode::BadMessage, format!("invalid track: {what}"))
}

fn trim_chars(s: &str, max: usize) -> String {
    s.trim().chars().take(max).collect()
}

/// Rejects tracks with a bad id, an empty title or an unreasonable length,
/// and trims over-long text and untrusted cover URLs in place.
pub fn check_track(t: &mut Track) -> Result<(), ErrorInfo> {
    if !check_id(t.source, &t.id) {
        return Err(invalid("id"));
    }
    if !(MIN_DURATION_MS..=MAX_DURATION_MS).contains(&t.duration_ms) {
        return Err(invalid("duration"));
    }
    t.title = trim_chars(&t.title, MAX_TITLE_CHARS);
    if t.title.is_empty() {
        return Err(invalid("title"));
    }
    t.artists.truncate(MAX_ARTISTS);
    for a in &mut t.artists {
        *a = trim_chars(a, MAX_ARTIST_CHARS);
    }
    // `trusted_artwork` also enforces `MAX_ARTWORK_CHARS`.
    if t.artwork_url
        .as_deref()
        .is_some_and(|u| !trusted_artwork(u))
    {
        t.artwork_url = None;
    }
    Ok(())
}

/// The tracks of a search or link that `Add` would accept, cleaned the same
/// way, so nobody is offered a result the server then refuses (live streams
/// and over-long videos come back from YouTube searches).
pub fn addable(mut tracks: Vec<Track>) -> Vec<Track> {
    tracks.retain_mut(|t| check_track(t).is_ok());
    tracks
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media::ytdlp::parse_entry;
    use serde_json::Value;

    fn t(source: Source, id: &str, dur: u64) -> Track {
        Track {
            source,
            id: id.into(),
            title: "title".into(),
            artists: vec!["a".into()],
            duration_ms: dur,
            artwork_url: None,
        }
    }

    #[test]
    fn ids_by_source() {
        use Source::*;
        for (s, id) in [
            (Youtube, "dQw4w9WgXcQ"),
            (Youtube, "-UfI1X-MSig"),
            (Soundcloud, "artist-name/track_name-2"),
            (Soundcloud, "artist/track/s-AbC123xyz"),
            (Spotify, "4uLU6hMCjMI75M1A2tKUQC"),
        ] {
            assert!(check_id(s, id), "{id}");
        }
        for (s, id) in [
            (Youtube, "dQw4w9WgXc"),
            (Youtube, "dQw4w9WgXc/"),
            (Soundcloud, "artist"),
            (Soundcloud, "artist/sets/x"),
            (Soundcloud, "artist/tracks"),
            (Soundcloud, "artist/likes"),
            (Soundcloud, "artist/reposts"),
            (Soundcloud, "artist/albums"),
            (Soundcloud, "artist/popular-tracks"),
            (Soundcloud, "../x"),
            (Soundcloud, "a/b/c"),
            (Soundcloud, "a/b/s-"),
            (Spotify, "4uLU6hMCjMI75M1A2tKUQ"),
            (Spotify, "4uLU6hMCjMI75M1A2tKUQ!"),
            (Youtube, ""),
            (Soundcloud, ""),
            (Spotify, ""),
        ] {
            assert!(!check_id(s, id), "{id:?}");
        }
    }

    #[test]
    fn durations() {
        for d in [0, 999, MAX_DURATION_MS + 1, u64::MAX] {
            let err = check_track(&mut t(Source::Youtube, "dQw4w9WgXcQ", d)).unwrap_err();
            assert_eq!(err.code, ErrorCode::BadMessage, "{d}");
        }
        for d in [1000, MAX_DURATION_MS] {
            check_track(&mut t(Source::Youtube, "dQw4w9WgXcQ", d)).unwrap();
        }
    }

    #[test]
    fn fields_are_trimmed_not_rejected() {
        let mut x = t(Source::Youtube, "dQw4w9WgXcQ", 5000);
        x.title = "ą".repeat(1000);
        x.artists = (0..15).map(|_| "b".repeat(500)).collect();
        check_track(&mut x).unwrap();
        assert_eq!(x.title.chars().count(), 300);
        assert_eq!(x.artists.len(), 10);
        assert!(x.artists.iter().all(|a| a.chars().count() == 200));

        let mut x = t(Source::Youtube, "dQw4w9WgXcQ", 5000);
        x.title = "   ".into();
        assert_eq!(check_track(&mut x).unwrap_err().code, ErrorCode::BadMessage);

        let mut x = t(Source::Youtube, "dQw4w9WgXcQ", 5000);
        x.artwork_url = Some("https://evil.com/x.png".into());
        check_track(&mut x).unwrap();
        assert_eq!(x.artwork_url, None);
        x.artwork_url = Some("https://i.ytimg.com/vi/x/a.jpg".into());
        check_track(&mut x).unwrap();
        assert!(x.artwork_url.is_some());
    }

    #[test]
    fn fixtures_pass() {
        let mut n = 0;
        for (file, src) in [
            (
                include_str!("../tests/fixtures/yt_search.jsonl"),
                Source::Youtube,
            ),
            (
                include_str!("../tests/fixtures/sc_search.jsonl"),
                Source::Soundcloud,
            ),
        ] {
            for line in file.lines() {
                let v: Value = serde_json::from_str(line).unwrap();
                if let Some(track) = parse_entry(&v, src) {
                    let mut after = track.clone();
                    check_track(&mut after).unwrap_or_else(|e| panic!("{track:?}: {e:?}"));
                    assert_eq!(after, track);
                    n += 1;
                }
            }
        }
        let v: Value =
            serde_json::from_str(include_str!("../tests/fixtures/yt_playlist.json")).unwrap();
        for e in v["entries"].as_array().unwrap() {
            if let Some(track) = parse_entry(e, Source::Youtube) {
                let mut after = track.clone();
                check_track(&mut after).unwrap_or_else(|e| panic!("{track:?}: {e:?}"));
                assert_eq!(after, track);
                n += 1;
            }
        }
        assert!(n >= 9, "{n}");
    }

    #[test]
    fn addable_drops_what_add_refuses() {
        let ok = t(Source::Youtube, "dQw4w9WgXcQ", 200_000);
        let long = t(Source::Youtube, "rFZHOHl-L8A", 28_800_000);
        let mut cover = t(Source::Youtube, "WWjDHX-s-vc", 200_000);
        cover.artwork_url = Some("https://evil.com/x.png".into());
        let got = addable(vec![ok.clone(), long, cover]);
        assert_eq!(got.len(), 2);
        assert_eq!(got[0], ok);
        assert_eq!(got[1].artwork_url, None);
    }
}
