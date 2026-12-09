/// The longest cover URL anyone accepts.
pub const MAX_ARTWORK_CHARS: usize = 512;

/// Hosts (suffixes) cover art is allowed to come from.
const TRUSTED_SUFFIXES: [&str; 4] = [".ytimg.com", ".sndcdn.com", ".scdn.co", ".spotifycdn.com"];

/// Whether `url` is a cover image on a known CDN of one of the sources:
/// plain `https`, no credentials and no custom port. Anything else (other
/// hosts, `file:`, `data:`, tracking URLs) must not be fetched by a client.
pub fn trusted_artwork(url: &str) -> bool {
    if url.chars().count() > MAX_ARTWORK_CHARS {
        return false;
    }
    let Some(rest) = url.strip_prefix("https://") else {
        return false;
    };
    let host = rest.split('/').next().unwrap_or("");
    if host.is_empty() || host.contains('@') || host.contains(':') {
        return false;
    }
    let host = host.to_ascii_lowercase();
    host == "i.ytimg.com" || TRUSTED_SUFFIXES.iter().any(|s| host.ends_with(s))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trusted_hosts() {
        for u in [
            "https://i.ytimg.com/vi/x/hqdefault.jpg",
            "https://i1.sndcdn.com/artworks-x.jpg",
            "https://i.scdn.co/image/ab67",
            "https://mosaic.scdn.co/640/x",
            "https://image-cdn-ak.spotifycdn.com/image/x",
        ] {
            assert!(trusted_artwork(u), "{u}");
        }
    }

    #[test]
    fn untrusted_urls() {
        let long = format!("https://i.ytimg.com/{}", "a".repeat(600));
        for u in [
            "http://i.ytimg.com/x",
            "https://evil.com/i.ytimg.com",
            "https://i.ytimg.com.evil.com/x",
            "https://user@i.ytimg.com/x",
            "https://i.ytimg.com:8443/x",
            "file://host/share/x.png",
            "data:image/png;base64,AAAA",
            "",
            long.as_str(),
        ] {
            assert!(!trusted_artwork(u), "{u}");
        }
    }
}
