//! `config.toml` in the data folder.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use ic_net::util::write_atomic;
use ic_proto::{BEACON_PORT, DEFAULT_PORT};
use serde::{Deserialize, Serialize};

const FILE: &str = "config.toml";

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
#[serde(default)]
pub struct Config {
    /// Shown on other devices.
    pub name: String,
    /// QUIC port (UDP).
    pub port: u16,
    /// Discovery beacon port (UDP).
    pub beacon_port: u16,
    /// Announce and look for devices on the local network.
    pub discovery: bool,
    /// Share copied text with paired devices (each device can also be switched off).
    pub clipboard: bool,
    /// Where received files go. Default: `Downloads/Intercourse` in the user's home.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub downloads: Option<PathBuf>,
    /// Send this device's sound to whichever paired device has earbuds connected.
    pub sound_follow: bool,
    /// Device ids left to right, this one included: where this PC's mouse
    /// goes past its left and right edges. Empty: nowhere.
    pub layout: Vec<String>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            name: default_device_name(),
            port: DEFAULT_PORT,
            beacon_port: BEACON_PORT,
            discovery: true,
            clipboard: true,
            downloads: None,
            sound_follow: true,
            layout: Vec::new(),
        }
    }
}

impl Config {
    pub fn load_or_create(dir: &Path) -> Result<Self> {
        let path = dir.join(FILE);
        if path.exists() {
            let text = std::fs::read_to_string(&path)?;
            toml::from_str(&text).with_context(|| format!("reading {}", path.display()))
        } else {
            let c = Self::default();
            c.save(dir)?;
            Ok(c)
        }
    }

    pub fn save(&self, dir: &Path) -> Result<()> {
        write_atomic(&dir.join(FILE), toml::to_string_pretty(self)?.as_bytes())
    }
}

pub fn default_device_name() -> String {
    std::env::var("COMPUTERNAME")
        .ok()
        .or_else(|| std::env::var("HOSTNAME").ok())
        .or_else(|| std::fs::read_to_string("/etc/hostname").ok())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "My device".into())
}

/// `Downloads/Intercourse` in the user's home folder.
pub fn default_downloads_dir() -> PathBuf {
    let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).map(PathBuf::from);
    match home {
        Some(h) => h.join("Downloads").join("Intercourse"),
        None => std::env::temp_dir().join("Intercourse"),
    }
}

/// Per-user data folder: `%APPDATA%\Intercourse` on Windows,
/// `$XDG_CONFIG_HOME/intercourse` (or `~/.config/intercourse`) elsewhere.
pub fn default_data_dir() -> PathBuf {
    if cfg!(windows) {
        if let Ok(appdata) = std::env::var("APPDATA") {
            return PathBuf::from(appdata).join("Intercourse");
        }
    } else if let Ok(xdg) = std::env::var("XDG_CONFIG_HOME") {
        return PathBuf::from(xdg).join("intercourse");
    } else if let Ok(home) = std::env::var("HOME") {
        return PathBuf::from(home).join(".config").join("intercourse");
    }
    PathBuf::from("intercourse-data")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_written_then_read_back() {
        let dir = std::env::temp_dir().join(format!("ic-cfg-{}", ic_net::util::random_u64()));
        let a = Config::load_or_create(&dir).unwrap();
        let b = Config::load_or_create(&dir).unwrap();
        assert_eq!(a, b);
        assert_eq!(a.port, DEFAULT_PORT);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn missing_fields_use_defaults() {
        let c: Config = toml::from_str("name = \"Desk\"").unwrap();
        assert_eq!(c.name, "Desk");
        assert_eq!(c.beacon_port, BEACON_PORT);
        assert!(c.discovery);
    }
}
