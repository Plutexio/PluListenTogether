//! Persistent user settings (`settings.toml`).

use std::collections::BTreeMap;
use std::path::Path;

use anyhow::Context;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub server_url: String,
    pub server_key: String,
    pub nick: String,
    pub output_device: Option<String>,
    /// Extra playback delay per output device name, in milliseconds.
    pub latency_offsets_ms: BTreeMap<String, i32>,
    pub volume: f32,
    /// Even out YouTube and SoundCloud loudness to Spotify's level.
    pub normalize_volume: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            server_url: String::new(),
            server_key: String::new(),
            nick: String::new(),
            output_device: None,
            latency_offsets_ms: BTreeMap::new(),
            volume: 1.0,
            normalize_volume: true,
        }
    }
}

impl Settings {
    /// A missing file gives the defaults.
    pub fn load(path: &Path) -> anyhow::Result<Settings> {
        match std::fs::read_to_string(path) {
            Ok(text) => {
                toml::from_str(&text).with_context(|| format!("parsing {}", path.display()))
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Settings::default()),
            Err(e) => Err(e).with_context(|| format!("reading {}", path.display())),
        }
    }

    /// Atomic: writes a temporary file next to `path` and renames it.
    pub fn save(&self, path: &Path) -> anyhow::Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let tmp = path.with_extension("toml.tmp");
        std::fs::write(&tmp, toml::to_string_pretty(self)?)?;
        std::fs::rename(&tmp, path)?;
        Ok(())
    }

    pub fn latency_offset_for(&self, device: &str) -> i32 {
        self.latency_offsets_ms.get(device).copied().unwrap_or(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_file_gives_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let s = Settings::load(&dir.path().join("nope.toml")).unwrap();
        assert_eq!(s.volume, 1.0);
        assert_eq!(s, Settings::default());
    }

    #[test]
    fn save_then_load_round_trips() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sub").join("settings.toml");
        let mut s = Settings {
            server_url: "wss://h/ws".into(),
            server_key: "k".into(),
            nick: "ala".into(),
            output_device: Some("Speakers".into()),
            volume: 0.5,
            ..Settings::default()
        };
        s.latency_offsets_ms.insert("Speakers".into(), -40);
        s.save(&path).unwrap();
        assert_eq!(Settings::load(&path).unwrap(), s);
    }

    #[test]
    fn offset_defaults_to_zero() {
        let mut s = Settings::default();
        assert_eq!(s.latency_offset_for("x"), 0);
        s.latency_offsets_ms.insert("x".into(), 120);
        assert_eq!(s.latency_offset_for("x"), 120);
    }
}
