//! Files of the app, under the client's config directory
//! (`client_core::paths`, so the console client and the app agree).

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use plulistentogether_client_core::paths::config_dir;
use plulistentogether_client_core::private_fs;

pub fn log_dir() -> Result<PathBuf> {
    plulistentogether_client_core::paths::log_dir()
}

pub fn themes_dir() -> Result<PathBuf> {
    Ok(config_dir()?.join("themes"))
}

pub fn prefs_file() -> Result<PathBuf> {
    Ok(config_dir()?.join("app.toml"))
}

/// Writes via a temporary file and rename, so a crash never leaves a half-written
/// file behind. The file is private to the user.
pub fn write_atomic(path: &Path, contents: &str) -> Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    }
    private_fs::write_private(path, contents.as_bytes())
        .with_context(|| format!("writing {}", path.display()))
}
