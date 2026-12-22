//! A made-up session for `--demo`: screenshots and manual poking without a
//! server. Includes the awkward cases (very long title, no cover, a
//! download in progress or failed, a member that cannot play).

use plulistentogether_client_core::recent::{ActiveSession, RecentSession};
use plulistentogether_client_core::spotify::library::PlaylistInfo;
use plulistentogether_protocol::{
    Command, Member, MemberId, MemberStatus, Playback, Prep, QueueEntry, RepeatMode, SessionState,
    Source, Track,
};

/// Who "I" am in the demo.
pub const ME: MemberId = 1;
/// Position of the current track at the start of the demo, in ms.
pub const START_POSITION_MS: u64 = 83_000;
const ENTRIES: u64 = 120;
/// The entry playing at the start of the demo; the ones before it are history.
pub const CURRENT: u64 = 3;

const LONG_TITLE: &str = "Bardzo długi tytuł utworu, który nie mieści się w żadnym wierszu: wersja rozszerzona z koncertu na żywo, 2019 remaster (feat. wielu gości)";

/// `#rrggbb` for a hue (0..360) at the given saturation and lightness.
fn hsl_hex(hue: u32, saturation: f64, lightness: f64) -> String {
    let c = (1.0 - (2.0 * lightness - 1.0).abs()) * saturation;
    let h = (hue % 360) as f64 / 60.0;
    let x = c * (1.0 - (h % 2.0 - 1.0).abs());
    let (r, g, b) = match h as u32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    let m = lightness - c / 2.0;
    let byte = |v: f64| ((v + m) * 255.0).round() as u8;
    format!("#{:02x}{:02x}{:02x}", byte(r), byte(g), byte(b))
}

/// A tiny gradient cover as an SVG data URL, so the demo needs no network.
fn cover(hue: u32) -> String {
    format!(
        "data:image/svg+xml;utf8,<svg xmlns='http://www.w3.org/2000/svg' width='64' height='64'><defs><linearGradient id='g' x1='0' y1='0' x2='1' y2='1'><stop offset='0' stop-color='{}'/><stop offset='1' stop-color='{}'/></linearGradient></defs><rect width='64' height='64' fill='url(#g)'/></svg>",
        hsl_hex(hue % 360, 0.7, 0.6),
        hsl_hex((hue + 60) % 360, 0.7, 0.35)
    )
    // `#` would start the URL's fragment and cut the SVG short.
    .replace('#', "%23")
}

/// Whether `url` is one of the demo's own covers (see [`cover`]). A real
/// session never gets these through: they are the only non-network covers
/// that pass the filter in `view`.
pub fn is_demo_cover(url: &str) -> bool {
    static COVERS: std::sync::OnceLock<std::collections::HashSet<String>> =
        std::sync::OnceLock::new();
    COVERS
        .get_or_init(|| (0..360).map(cover).collect())
        .contains(url)
}

fn source_for(i: u64) -> Source {
    match i % 3 {
        0 => Source::Spotify,
        1 => Source::Youtube,
        _ => Source::Soundcloud,
    }
}

fn track(i: u64) -> Track {
    let title = match i {
        3 => LONG_TITLE.to_string(),
        _ => format!("Utwór numer {i}"),
    };
    Track {
        source: source_for(i),
        id: format!("demo{i}"),
        title,
        artists: match i % 4 {
            0 => vec!["Wykonawca Jeden".into(), "Wykonawca Dwa".into()],
            1 => vec!["Zespół Testowy".into()],
            2 => vec![],
            _ => vec!["Ala".into()],
        },
        duration_ms: 150_000 + (i * 7_919) % 240_000,
        // Entry 4 has no cover; some others have one, the rest are left to the
        // placeholder tile.
        artwork_url: (i % 3 == 1 && i != 4).then(|| cover((i * 47 % 360) as u32)),
    }
}

pub fn demo_state() -> SessionState {
    let queue = (1..=ENTRIES)
        .map(|i| {
            let source = source_for(i);
            let prep = match (i, source) {
                (7, Source::Youtube | Source::Soundcloud) => Prep::Preparing {
                    progress: Some(0.42),
                },
                (8, Source::Youtube | Source::Soundcloud) => Prep::Failed {
                    reason: "film niedostępny w Twoim kraju".into(),
                },
                _ => Prep::Ready,
            };
            QueueEntry {
                id: i,
                track: track(i),
                added_by: ["ala", "bob", "cez"][(i % 3) as usize].into(),
                prep,
            }
        })
        .collect();
    SessionState {
        name: "Wieczór z muzyką".into(),
        version: 1,
        queue,
        // Entries 1 and 2 are already played: "Ostatnio grane" has content.
        playback: Playback::Playing {
            entry: CURRENT,
            anchor: 0,
        },
        repeat: RepeatMode::Queue,
        members: vec![
            Member {
                id: ME,
                nick: "ala".into(),
                status: MemberStatus::Ready,
            },
            Member {
                id: 2,
                nick: "bob".into(),
                status: MemberStatus::Buffering,
            },
            Member {
                id: 3,
                nick: "cez".into(),
                status: MemberStatus::CannotPlay {
                    entry: 4,
                    reason: "niedostępne w regionie".into(),
                },
            },
        ],
    }
}

fn index_of(state: &SessionState, entry: u64) -> Option<usize> {
    state.queue.iter().position(|e| e.id == entry)
}

fn current_entry(state: &SessionState) -> Option<u64> {
    match state.playback {
        Playback::Idle => None,
        Playback::Playing { entry, .. }
        | Playback::Paused { entry, .. }
        | Playback::Waiting { entry, .. } => Some(entry),
    }
}

fn play(state: &mut SessionState, idx: usize) {
    state.playback = match state.queue.get(idx) {
        Some(e) => Playback::Playing {
            entry: e.id,
            anchor: 0,
        },
        None => Playback::Idle,
    };
}

/// What the demo does with a command, so the pages can be tried without a
/// server (`Move` keeps the server's meaning: `to` is the final index in the
/// full queue). Anything not handled is ignored.
pub fn apply(state: &mut SessionState, command: &Command, nick: &str) {
    let current = current_entry(state).and_then(|id| index_of(state, id));
    match command {
        Command::Add { tracks, next } => {
            let mut id = state.queue.iter().map(|e| e.id).max().unwrap_or(0);
            let entries: Vec<QueueEntry> = tracks
                .iter()
                .map(|t| {
                    id += 1;
                    QueueEntry {
                        id,
                        track: t.clone(),
                        added_by: nick.into(),
                        prep: Prep::Ready,
                    }
                })
                .collect();
            let at = if *next {
                current.map_or(0, |c| c + 1)
            } else {
                state.queue.len()
            };
            state.queue.splice(at..at, entries);
        }
        Command::Remove { entry } => {
            if let Some(i) = index_of(state, *entry) {
                state.queue.remove(i);
                if current_entry(state) == Some(*entry) {
                    play(state, i);
                }
            }
        }
        Command::Move { entry, to } => {
            if let Some(i) = index_of(state, *entry)
                && *to < state.queue.len()
            {
                let e = state.queue.remove(i);
                state.queue.insert(*to, e);
            }
        }
        Command::PlayNow { entry } => {
            if let Some(i) = index_of(state, *entry) {
                play(state, i);
            }
        }
        Command::Skip { from } => {
            if current_entry(state) == Some(*from) {
                let next = current.map_or(0, |c| c + 1);
                match (state.repeat, next >= state.queue.len()) {
                    (RepeatMode::Queue, true) => play(state, 0),
                    (_, true) => state.playback = Playback::Idle,
                    _ => play(state, next),
                }
            }
        }
        Command::Previous { from } => {
            if current_entry(state) == Some(*from) {
                play(state, current.map_or(0, |c| c.saturating_sub(1)));
            }
        }
        Command::Pause => {
            if let Playback::Playing { entry, .. } = state.playback {
                state.playback = Playback::Paused {
                    entry,
                    position_ms: 0,
                };
            }
        }
        Command::Play => {
            if let Playback::Paused { entry, .. } = state.playback {
                state.playback = Playback::Playing { entry, anchor: 0 };
            }
        }
        Command::SetRepeat { mode } => state.repeat = *mode,
        Command::Shuffle => {
            let from = current.map_or(0, |c| c + 1);
            // A fixed-seed shuffle: the demo only has to look shuffled.
            let mut seed = 0x2545_F491_4F6C_DD1Du64 ^ state.version;
            let from = from.min(state.queue.len());
            let tail = &mut state.queue[from..];
            for i in (1..tail.len()).rev() {
                seed = seed
                    .wrapping_mul(6_364_136_223_846_793_005)
                    .wrapping_add(1_442_695_040_888_963_407);
                tail.swap(i, (seed >> 33) as usize % (i + 1));
            }
        }
        Command::Seek { .. } => {}
    }
    state.version += 1;
}

/// The demo's Spotify playlists: twelve, with covers on most.
pub fn demo_playlists() -> Vec<PlaylistInfo> {
    const NAMES: [&str; 12] = [
        "Wieczór z muzyką",
        "Na drogę",
        "Skupienie",
        "Bardzo długa nazwa playlisty, która nie zmieści się w jednym wierszu listy biblioteki",
        "Niedzielny obiad",
        "Siłownia",
        "Ulubione z lat 90.",
        "Spokojnie",
        "Imprezka",
        "Do pracy",
        "Klasyka",
        "Nowości",
    ];
    NAMES
        .iter()
        .enumerate()
        .map(|(i, name)| PlaylistInfo {
            id: format!("{:022}", i + 1),
            name: (*name).to_string(),
            owner: if i % 4 == 0 {
                "ala".into()
            } else {
                "Spotify".into()
            },
            image: (i % 5 != 2).then(|| cover((i as u32 * 31 + 10) % 360)),
            tracks: (7 + i * 13) as u32,
        })
        .collect()
}

/// The demo's liked songs: sixty Spotify tracks.
pub fn demo_liked() -> Vec<Track> {
    (1..=60)
        .map(|i| Track {
            source: Source::Spotify,
            id: format!("liked{i}"),
            title: format!("Polubiony utwór {i}"),
            artists: vec![format!("Wykonawca {}", i % 7 + 1)],
            duration_ms: 140_000 + (i * 6_173) % 200_000,
            artwork_url: (i % 3 != 0).then(|| cover((i * 23 % 360) as u32)),
        })
        .collect()
}

/// The tracks of a demo playlist (`"liked"` is the liked songs).
pub fn demo_playlist_tracks(id: &str) -> Vec<Track> {
    if id == "liked" {
        return demo_liked();
    }
    let seed: u64 = id.parse().unwrap_or(1);
    (1..=(8 + seed % 9))
        .map(|i| Track {
            source: Source::Spotify,
            id: format!("pl{seed}x{i}"),
            title: format!("Utwór {i} z playlisty {seed}"),
            artists: vec![format!("Wykonawca {}", (i + seed) % 5 + 1)],
            duration_ms: 150_000 + (i * 9_001 + seed * 1_000) % 180_000,
            artwork_url: (i % 2 == 0).then(|| cover(((i + seed) * 37 % 360) as u32)),
        })
        .collect()
}

/// The recent sessions of `--demo --page connect`: one with people in it and
/// one that is empty.
pub fn demo_recent() -> Vec<ActiveSession> {
    [("Piątkowe granie", 2), ("Nocna zmiana", 0)]
        .into_iter()
        .enumerate()
        .map(|(i, (name, members))| ActiveSession {
            session: RecentSession {
                server_url: "wss://serwer.example/ws".into(),
                name: name.into(),
                password: String::new(),
                room_id: format!("{i:064}"),
            },
            members,
        })
        .collect()
}

/// What a demo search returns after its 300 ms.
pub fn demo_results(source: Source, query: &str) -> Vec<Track> {
    (1..=8)
        .map(|i| Track {
            source,
            id: format!("result{i}"),
            title: if i == 3 {
                format!("{LONG_TITLE} ({query})")
            } else {
                format!("{query} — wynik {i}")
            },
            artists: vec![format!("Wykonawca {i}")],
            duration_ms: 120_000 + i * 11_000,
            artwork_url: (i % 2 == 0).then(|| cover((i * 40) as u32)),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn demo_state_has_edge_cases() {
        let s = demo_state();
        assert!(s.queue.len() > 100);
        assert!(s.queue.iter().any(|e| e.track.title.chars().count() > 100));
        assert!(s.queue.iter().any(|e| e.track.artwork_url.is_none()));
        assert!(
            s.queue
                .iter()
                .any(|e| matches!(e.prep, Prep::Preparing { .. }))
        );
        assert!(
            s.queue
                .iter()
                .any(|e| matches!(e.prep, Prep::Failed { .. }))
        );
        for status in [
            |m: &MemberStatus| matches!(m, MemberStatus::Ready),
            |m: &MemberStatus| matches!(m, MemberStatus::Buffering),
            |m: &MemberStatus| matches!(m, MemberStatus::CannotPlay { .. }),
        ] {
            assert!(s.members.iter().any(|m| status(&m.status)));
        }
        assert!(s.members.iter().any(|m| m.id == ME));
        // All three sources, and the current entry exists.
        for source in [Source::Spotify, Source::Youtube, Source::Soundcloud] {
            assert!(s.queue.iter().any(|e| e.track.source == source));
        }
        assert!(matches!(
            s.playback,
            Playback::Playing { entry: CURRENT, .. }
        ));
        assert_eq!(s.repeat, RepeatMode::Queue);
    }

    #[test]
    fn covers_use_colours_qt_svg_understands() {
        // Qt's SVG renderer has no hsl(): such a cover would draw black.
        let covers: Vec<_> = demo_state()
            .queue
            .iter()
            .filter_map(|e| e.track.artwork_url.clone())
            .collect();
        assert!(!covers.is_empty());
        assert!(
            covers
                .iter()
                .all(|c| !c.contains("hsl(") && c.contains("stop-color='%23") && !c.contains('#'))
        );
    }

    fn ids(s: &SessionState) -> Vec<u64> {
        s.queue.iter().map(|e| e.id).collect()
    }

    #[test]
    fn demo_has_history() {
        let s = demo_state();
        let idx = s.queue.iter().position(|e| e.id == CURRENT).unwrap();
        assert!(idx >= 2, "history needs entries before the current one");
    }

    #[test]
    fn demo_move_uses_full_queue_indices() {
        let mut s = demo_state();
        // Entry 5 sits at index 4; move it right after the current entry (3).
        apply(&mut s, &Command::Move { entry: 5, to: 3 }, "ala");
        assert_eq!(&ids(&s)[..6], [1, 2, 3, 5, 4, 6]);
        assert!(matches!(s.playback, Playback::Playing { entry: 3, .. }));
        // Out of range is ignored.
        let before = ids(&s);
        apply(
            &mut s,
            &Command::Move {
                entry: 5,
                to: 9_999,
            },
            "ala",
        );
        assert_eq!(ids(&s), before);
    }

    #[test]
    fn demo_repeat_shuffle_add() {
        let mut s = demo_state();
        apply(
            &mut s,
            &Command::SetRepeat {
                mode: RepeatMode::One,
            },
            "ala",
        );
        assert_eq!(s.repeat, RepeatMode::One);
        let (head, tail) = (ids(&s)[..3].to_vec(), ids(&s)[3..].to_vec());
        apply(&mut s, &Command::Shuffle, "ala");
        assert_eq!(&ids(&s)[..3], head, "history and current stay put");
        let mut shuffled = ids(&s)[3..].to_vec();
        assert_ne!(shuffled, tail);
        shuffled.sort();
        assert_eq!(shuffled, tail, "same entries");
        let n = s.queue.len();
        apply(
            &mut s,
            &Command::Add {
                tracks: vec![track(1)],
                next: true,
            },
            "ala",
        );
        assert_eq!(s.queue.len(), n + 1);
        assert_eq!(s.queue[3].added_by, "ala");
    }

    #[test]
    fn demo_library_sizes() {
        assert_eq!(demo_playlists().len(), 12);
        assert_eq!(demo_liked().len(), 60);
        assert!(!demo_playlist_tracks("0000000000000000000003").is_empty());
        assert_eq!(demo_playlist_tracks("liked").len(), 60);
    }

    #[test]
    fn demo_results_are_eight() {
        assert_eq!(demo_results(Source::Youtube, "test").len(), 8);
    }
}
