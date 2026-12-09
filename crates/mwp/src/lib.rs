//! MusicalWallpapers daemon and command line.
//!
//! `mwp` is a native Linux utility. Media detection, asciiLarp rendering, and
//! the display backends are separate crates. This one ties them together and
//! speaks the Unix socket protocol.

pub mod browser_host;
pub mod client;
pub mod daemon;
pub mod doctor;
pub mod paths;
pub mod render;

use std::path::PathBuf;

use mwp_core::{load_config, Config, ConfigOrigin};

pub fn load(path: Option<&std::path::Path>) -> anyhow::Result<(Config, Option<PathBuf>)> {
    match path {
        Some(path) => {
            let (config, origin) = load_config(Some(path))?;
            let stored = match origin {
                ConfigOrigin::File(path) => Some(path),
                ConfigOrigin::Defaults => None,
            };
            Ok((config, stored))
        }
        None => {
            let default = paths::default_config_path();
            if default.exists() {
                let (config, _) = load_config(Some(&default))?;
                Ok((config, Some(default)))
            } else {
                Ok((Config::default(), None))
            }
        }
    }
}

pub fn which(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path) {
        let candidate = dir.join(name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}
