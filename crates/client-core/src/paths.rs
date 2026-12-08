//! Where the client keeps its files.

use std::path::PathBuf;

use anyhow::Context;

/// `PLT_CONFIG_DIR` overrides everything (tests and manual experiments).
/// Otherwise `<user config dir>/plulistentogether` (`PluListenTogether` on
/// Windows, i.e. under `%APPDATA%`).
pub fn config_dir() -> anyhow::Result<PathBuf> {
    if let Some(dir) = std::env::var_os("PLT_CONFIG_DIR") {
        return Ok(PathBuf::from(dir));
    }
    let base = dirs::config_dir().context("cannot determine the user config directory")?;
    let name = if cfg!(windows) {
        "PluListenTogether"
    } else {
        "plulistentogether"
    };
    Ok(base.join(name))
}

pub fn settings_file() -> anyhow::Result<PathBuf> {
    Ok(config_dir()?.join("settings.toml"))
}

pub fn log_dir() -> anyhow::Result<PathBuf> {
    Ok(config_dir()?.join("logs"))
}
