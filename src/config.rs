//! Lightweight, human-readable persistent profile configuration (`%APPDATA%\ztwk\config.ini`).
//!
//! Written with zero external serialization dependencies to keep compile times fast
//! and the release executable tiny.

use std::collections::BTreeSet;
use std::fs;
use std::path::PathBuf;

use crate::engine::models::LimitMode;
use crate::format::normalize_app_name;

/// Persistent user profile loaded automatically at startup and saved on change.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserConfig {
    /// Target app names watched by Smart Watch (normalized, e.g. `discord`, `chrome`).
    pub watch_targets: BTreeSet<String>,
    pub watch_use_limit: bool,
    pub watch_max_mb: u64,
    pub watch_limit_mode: LimitMode,
    pub watch_idle_secs: u64,
    pub watch_ram_threshold: u32,
    pub watch_efficiency: bool,
    /// Automatically start Smart Watch as soon as the GUI opens.
    pub auto_start_watch: bool,
    /// Automatically trigger Game Boost when a fullscreen game/app is detected.
    pub auto_game_mode: bool,
    /// Hide to Windows System Tray instead of quitting when clicking the window `X` button.
    pub minimize_to_tray: bool,
}

impl Default for UserConfig {
    fn default() -> Self {
        Self {
            watch_targets: BTreeSet::new(),
            watch_use_limit: true,
            watch_max_mb: 180,
            watch_limit_mode: LimitMode::Soft,
            watch_idle_secs: 15,
            watch_ram_threshold: 0,
            watch_efficiency: true,
            auto_start_watch: false,
            auto_game_mode: false,
            minimize_to_tray: true,
        }
    }
}

impl UserConfig {
    /// Returns the default config file path (`%APPDATA%\ztwk\config.ini`).
    pub fn default_path() -> Option<PathBuf> {
        std::env::var_os("APPDATA").map(|dir| PathBuf::from(dir).join("ztwk").join("config.ini"))
    }

    /// Loads the profile from disk, falling back to [`UserConfig::default`] if missing or unreadable.
    pub fn load_default() -> Self {
        let Some(path) = Self::default_path() else {
            return Self::default();
        };
        match fs::read_to_string(path) {
            Ok(content) => Self::parse(&content),
            Err(_) => Self::default(),
        }
    }

    /// Saves the profile to `%APPDATA%\ztwk\config.ini`, creating the folder if needed.
    pub fn save_default(&self) -> std::io::Result<PathBuf> {
        let path = Self::default_path().ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "APPDATA environment variable is not set",
            )
        })?;

        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(&path, self.serialize())?;
        Ok(path)
    }

    /// Serializes the config into a clean, human-editable `key = value` format.
    pub fn serialize(&self) -> String {
        let targets: Vec<&str> = self.watch_targets.iter().map(String::as_str).collect();
        let mode = match self.watch_limit_mode {
            LimitMode::Soft => "soft",
            LimitMode::Hard => "hard",
        };

        format!(
            "# ztwk saved profile (auto-generated)\n\
             watch_targets = {}\n\
             watch_use_limit = {}\n\
             watch_max_mb = {}\n\
             watch_limit_mode = {}\n\
             watch_idle_secs = {}\n\
             watch_ram_threshold = {}\n\
             watch_efficiency = {}\n\
             auto_start_watch = {}\n\
             auto_game_mode = {}\n\
             minimize_to_tray = {}\n",
            targets.join(","),
            self.watch_use_limit,
            self.watch_max_mb,
            mode,
            self.watch_idle_secs,
            self.watch_ram_threshold,
            self.watch_efficiency,
            self.auto_start_watch,
            self.auto_game_mode,
            self.minimize_to_tray,
        )
    }

    /// Parses a `key = value` config string gracefully, ignoring comments and unknown keys.
    pub fn parse(content: &str) -> Self {
        let mut cfg = Self::default();

        for raw_line in content.lines() {
            let line = raw_line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            let key = key.trim();
            let val = value.trim();

            match key {
                "watch_targets" => {
                    cfg.watch_targets = val
                        .split(',')
                        .map(normalize_app_name)
                        .filter(|s| !s.is_empty())
                        .collect();
                }
                "watch_use_limit" => {
                    if let Ok(b) = val.parse::<bool>() {
                        cfg.watch_use_limit = b;
                    }
                }
                "watch_max_mb" => {
                    if let Ok(n) = val.parse::<u64>() {
                        cfg.watch_max_mb = n.clamp(16, 8192);
                    }
                }
                "watch_limit_mode" => {
                    cfg.watch_limit_mode = match val.to_ascii_lowercase().as_str() {
                        "hard" => LimitMode::Hard,
                        _ => LimitMode::Soft,
                    };
                }
                "watch_idle_secs" => {
                    if let Ok(n) = val.parse::<u64>() {
                        cfg.watch_idle_secs = n.clamp(3, 300);
                    }
                }
                "watch_ram_threshold" => {
                    if let Ok(n) = val.parse::<u32>() {
                        cfg.watch_ram_threshold = n.min(95);
                    }
                }
                "watch_efficiency" => {
                    if let Ok(b) = val.parse::<bool>() {
                        cfg.watch_efficiency = b;
                    }
                }
                "auto_start_watch" => {
                    if let Ok(b) = val.parse::<bool>() {
                        cfg.auto_start_watch = b;
                    }
                }
                "auto_game_mode" => {
                    if let Ok(b) = val.parse::<bool>() {
                        cfg.auto_game_mode = b;
                    }
                }
                "minimize_to_tray" => {
                    if let Ok(b) = val.parse::<bool>() {
                        cfg.minimize_to_tray = b;
                    }
                }
                _ => {}
            }
        }

        cfg
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_config_serialization() {
        let mut cfg = UserConfig::default();
        cfg.watch_targets.insert("discord".to_string());
        cfg.watch_targets.insert("chrome".to_string());
        cfg.watch_max_mb = 220;
        cfg.watch_limit_mode = LimitMode::Hard;
        cfg.auto_start_watch = true;
        cfg.auto_game_mode = true;
        cfg.minimize_to_tray = false;

        let text = cfg.serialize();
        let parsed = UserConfig::parse(&text);
        assert_eq!(parsed, cfg);
    }
}
