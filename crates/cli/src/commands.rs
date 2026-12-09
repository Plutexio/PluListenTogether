//! Parsing of the lines typed into the REPL.

use plulistentogether_protocol::{RepeatMode, Source};

#[derive(Debug, Clone, PartialEq)]
pub enum CliCmd {
    Search { source: Source, query: String },
    SpotifyLogin,
    SpotifyLogout,
    SpotifyWhoami,
    Add(Vec<usize>),
    Url(String),
    Play,
    Pause,
    Skip,
    Prev,
    Seek(u64),
    Repeat(RepeatMode),
    Shuffle,
    Queue,
    Status,
    Offset(i32),
    Volume(u8),
    Logs,
    Help,
    Quit,
}

pub const COMMANDS: &str = "search yt|sc|sp <text>, add <n>..., url <link>, play, pause, skip, prev, \
seek <seconds|m:ss>, repeat off|queue|one, shuffle, queue, status, offset <ms>, volume <0-100>, \
spotify login|logout|whoami, logs, help, quit";

fn parse_seconds(s: &str) -> Result<u64, String> {
    let bad = || format!("not a time: {s:?} (use seconds or m:ss)");
    let mut total = 0u64;
    for part in s.split(':') {
        let n: u64 = part.parse().map_err(|_| bad())?;
        total = total * 60 + n;
    }
    Ok(total)
}

pub fn parse_line(line: &str) -> Result<CliCmd, String> {
    let line = line.trim();
    let (cmd, rest) = match line.split_once(char::is_whitespace) {
        Some((c, r)) => (c, r.trim()),
        None => (line, ""),
    };
    let no_args = |c: CliCmd| {
        if rest.is_empty() {
            Ok(c)
        } else {
            Err(format!("{cmd} takes no arguments"))
        }
    };
    match cmd {
        "search" => {
            let (src, query) = rest
                .split_once(char::is_whitespace)
                .ok_or("usage: search yt|sc|sp <text>")?;
            let source = match src {
                "yt" => Source::Youtube,
                "sc" => Source::Soundcloud,
                "sp" => Source::Spotify,
                _ => return Err("usage: search yt|sc|sp <text>".into()),
            };
            let query = query.trim();
            if query.is_empty() {
                return Err("usage: search yt|sc|sp <text>".into());
            }
            Ok(CliCmd::Search {
                source,
                query: query.into(),
            })
        }
        "add" => {
            let nums: Result<Vec<usize>, _> = rest.split_whitespace().map(str::parse).collect();
            match nums {
                Ok(n) if !n.is_empty() && n.iter().all(|&i| i >= 1) => Ok(CliCmd::Add(n)),
                _ => Err("usage: add <n> [<n>...] (numbers from the last search, from 1)".into()),
            }
        }
        "url" if !rest.is_empty() => Ok(CliCmd::Url(rest.into())),
        "url" => Err("usage: url <link>".into()),
        "spotify" => match rest {
            "login" => Ok(CliCmd::SpotifyLogin),
            "logout" => Ok(CliCmd::SpotifyLogout),
            "whoami" => Ok(CliCmd::SpotifyWhoami),
            _ => Err("usage: spotify login|logout|whoami".into()),
        },
        "play" => no_args(CliCmd::Play),
        "pause" => no_args(CliCmd::Pause),
        "skip" => no_args(CliCmd::Skip),
        "prev" => no_args(CliCmd::Prev),
        "seek" => parse_seconds(rest).map(CliCmd::Seek),
        "repeat" => match rest {
            "off" => Ok(CliCmd::Repeat(RepeatMode::Off)),
            "queue" => Ok(CliCmd::Repeat(RepeatMode::Queue)),
            "one" => Ok(CliCmd::Repeat(RepeatMode::One)),
            _ => Err("usage: repeat off|queue|one".into()),
        },
        "shuffle" => no_args(CliCmd::Shuffle),
        "queue" => no_args(CliCmd::Queue),
        "status" => no_args(CliCmd::Status),
        "offset" => rest
            .parse()
            .map(CliCmd::Offset)
            .map_err(|_| "usage: offset <ms> (may be negative)".to_string()),
        "volume" => match rest.parse::<u8>() {
            Ok(v) if v <= 100 => Ok(CliCmd::Volume(v)),
            _ => Err("usage: volume <0-100>".into()),
        },
        "logs" => no_args(CliCmd::Logs),
        "help" => no_args(CliCmd::Help),
        "quit" | "exit" => no_args(CliCmd::Quit),
        _ => Err(format!("unknown command {cmd:?}; commands: {COMMANDS}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_every_command() {
        assert_eq!(
            parse_line("search yt lofi beats").unwrap(),
            CliCmd::Search {
                source: Source::Youtube,
                query: "lofi beats".into()
            }
        );
        assert_eq!(
            parse_line("search sc x").unwrap(),
            CliCmd::Search {
                source: Source::Soundcloud,
                query: "x".into()
            }
        );
        assert_eq!(
            parse_line("url https://x.y/z").unwrap(),
            CliCmd::Url("https://x.y/z".into())
        );
        assert_eq!(parse_line("play").unwrap(), CliCmd::Play);
        assert_eq!(parse_line("pause").unwrap(), CliCmd::Pause);
        assert_eq!(parse_line("skip").unwrap(), CliCmd::Skip);
        assert_eq!(parse_line("prev").unwrap(), CliCmd::Prev);
        assert_eq!(parse_line("seek 45").unwrap(), CliCmd::Seek(45));
        assert_eq!(parse_line("queue").unwrap(), CliCmd::Queue);
        assert_eq!(parse_line("status").unwrap(), CliCmd::Status);
        assert_eq!(parse_line("offset -120").unwrap(), CliCmd::Offset(-120));
        assert_eq!(parse_line("volume 20").unwrap(), CliCmd::Volume(20));
        assert_eq!(parse_line("logs").unwrap(), CliCmd::Logs);
        assert_eq!(parse_line("quit").unwrap(), CliCmd::Quit);
        assert_eq!(parse_line("  play  ").unwrap(), CliCmd::Play);
    }

    #[test]
    fn seek_accepts_minutes_and_seconds() {
        assert_eq!(parse_line("seek 1:30").unwrap(), CliCmd::Seek(90));
        assert_eq!(parse_line("seek 1:02:03").unwrap(), CliCmd::Seek(3723));
        assert!(parse_line("seek abc").is_err());
        assert!(parse_line("seek").is_err());
    }

    #[test]
    fn add_takes_several_numbers() {
        assert_eq!(parse_line("add 1 3 5").unwrap(), CliCmd::Add(vec![1, 3, 5]));
        assert!(parse_line("add").is_err());
        assert!(parse_line("add 0").is_err());
        assert!(parse_line("add x").is_err());
    }

    #[test]
    fn unknown_command_lists_commands() {
        let err = parse_line("dance").unwrap_err();
        assert!(err.contains("dance"));
        assert!(err.contains("search yt|sc|sp"));
        assert!(err.contains("volume"));
    }

    #[test]
    fn volume_is_bounded() {
        assert!(parse_line("volume 150").is_err());
        assert!(parse_line("volume -1").is_err());
        assert_eq!(parse_line("volume 0").unwrap(), CliCmd::Volume(0));
        assert_eq!(parse_line("volume 100").unwrap(), CliCmd::Volume(100));
    }

    #[test]
    fn bad_search_usage() {
        assert!(parse_line("search").is_err());
        assert!(parse_line("search spotify x").is_err());
        assert!(parse_line("search yt").is_err());
    }

    #[test]
    fn parses_spotify_search_and_account_commands() {
        assert_eq!(
            parse_line("search sp daft punk").unwrap(),
            CliCmd::Search {
                source: Source::Spotify,
                query: "daft punk".into()
            }
        );
        assert_eq!(parse_line("spotify login").unwrap(), CliCmd::SpotifyLogin);
        assert_eq!(parse_line("spotify logout").unwrap(), CliCmd::SpotifyLogout);
        assert_eq!(parse_line("spotify whoami").unwrap(), CliCmd::SpotifyWhoami);
        assert!(parse_line("spotify").is_err());
        assert!(parse_line("spotify dance").is_err());
    }

    #[test]
    fn parses_repeat_and_shuffle() {
        assert_eq!(
            parse_line("repeat queue").unwrap(),
            CliCmd::Repeat(RepeatMode::Queue)
        );
        assert_eq!(
            parse_line("repeat off").unwrap(),
            CliCmd::Repeat(RepeatMode::Off)
        );
        assert_eq!(
            parse_line("repeat one").unwrap(),
            CliCmd::Repeat(RepeatMode::One)
        );
        assert!(parse_line("repeat").is_err());
        assert!(parse_line("repeat all").is_err());
        assert_eq!(parse_line("shuffle").unwrap(), CliCmd::Shuffle);
        assert!(parse_line("shuffle now").is_err());
    }
}
