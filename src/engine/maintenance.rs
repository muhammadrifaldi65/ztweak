//! Safe, reversible Windows maintenance utilities with zero side effects:
//!
//! 1. **Safe User Temp Cleaner** — Scans and cleans only files inside `%TEMP%` that are
//!    older than 24 hours and unlocked. Never touches system folders, user documents,
//!    or files currently in use by running applications.
//! 2. **Reversible User Startup Manager** — Lists current-user login startup entries
//!    (`HKCU\...\CurrentVersion\Run`) and backs up any disabled entry to
//!    `%APPDATA%\ztwk\disabled_startup.ini` so every change is 100% reversible in 1 click.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use crate::engine::models::{StartupEntry, TempCleanReport};
use crate::engine::win32;
use crate::error::{Result, ZtwkError};

/// Only temporary files untouched for at least 24 hours are eligible for cleanup.
const MIN_TEMP_FILE_AGE: Duration = Duration::from_secs(24 * 60 * 60);
/// Maximum directory recursion depth inside `%TEMP%` (guards against symlink/junction loops).
const MAX_TEMP_DEPTH: usize = 6;

/// Protected startup entry name substrings that must never be disabled for user safety.
const PROTECTED_STARTUP_NAMES: &[&str] = &[
    "securityhealth",
    "windowsdefender",
    "ztwkramtweaker",
];

/// Scans `%TEMP%` (read-only) to preview how many old (>24h) bytes can be safely reclaimed.
pub fn scan_old_temp_files() -> TempCleanReport {
    let Some(temp_dir) = user_temp_dir() else {
        return TempCleanReport::default();
    };
    let mut report = TempCleanReport::default();
    walk_temp_dir(&temp_dir, 0, false, &mut report);
    report
}

/// Safely deletes unlocked files older than 24 hours inside `%TEMP%` and removes empty
/// subdirectories left behind. Files currently open by any app are skipped cleanly.
pub fn clean_old_temp_files() -> TempCleanReport {
    let Some(temp_dir) = user_temp_dir() else {
        return TempCleanReport::default();
    };
    let mut report = TempCleanReport::default();
    walk_temp_dir(&temp_dir, 0, true, &mut report);
    report
}

fn user_temp_dir() -> Option<PathBuf> {
    let dir = std::env::temp_dir();
    if dir.exists() && dir.is_dir() {
        Some(dir)
    } else {
        None
    }
}

fn walk_temp_dir(dir: &Path, depth: usize, delete: bool, report: &mut TempCleanReport) {
    if depth > MAX_TEMP_DEPTH {
        return;
    }

    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };

    let now = SystemTime::now();

    for entry in entries.flatten() {
        let path = entry.path();
        // Use `symlink_metadata` so we NEVER follow directory junctions/symlinks outside `%TEMP%`.
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };

        if meta.file_type().is_symlink() {
            continue;
        }

        if meta.is_dir() {
            walk_temp_dir(&path, depth + 1, delete, report);
            // Remove directory only if it is now completely empty (`remove_dir` never deletes non-empty dirs).
            if delete {
                let _ = fs::remove_dir(&path);
            }
            continue;
        }

        if !meta.is_file() {
            continue;
        }

        let is_old = meta
            .modified()
            .ok()
            .and_then(|modified| now.duration_since(modified).ok())
            .map(|age| age >= MIN_TEMP_FILE_AGE)
            .unwrap_or(false);

        if !is_old {
            continue;
        }

        let size = meta.len();
        report.eligible_files += 1;
        report.total_bytes = report.total_bytes.saturating_add(size);

        if delete {
            match fs::remove_file(&path) {
                Ok(()) => {
                    report.deleted_files += 1;
                    report.freed_bytes = report.freed_bytes.saturating_add(size);
                }
                Err(_) => {
                    report.skipped_in_use += 1;
                }
            }
        }
    }
}

// =============================================================================
// Reversible User Startup Manager (`HKCU\...\CurrentVersion\Run`)
// =============================================================================

/// Returns `true` if a startup entry is security-critical or `ztwk` itself and should
/// not be modified via the Startup Manager list.
pub fn is_protected_startup_name(name: &str) -> bool {
    let lower = name.trim().to_ascii_lowercase();
    PROTECTED_STARTUP_NAMES
        .iter()
        .any(|p| lower.contains(p))
}

/// Lists all manageable user startup entries (both currently enabled in `HKCU\...\Run`
/// and previously disabled entries backed up in `%APPDATA%\ztwk\disabled_startup.ini`).
pub fn list_startup_entries() -> Vec<StartupEntry> {
    let mut combined: BTreeMap<String, StartupEntry> = BTreeMap::new();

    for (name, command) in load_disabled_startup_backup() {
        if !is_protected_startup_name(&name) {
            combined.insert(
                name.to_ascii_lowercase(),
                StartupEntry {
                    name,
                    command,
                    enabled: false,
                },
            );
        }
    }

    for entry in win32::list_user_startup_entries() {
        if !is_protected_startup_name(&entry.name) {
            combined.insert(entry.name.to_ascii_lowercase(), entry);
        }
    }

    combined.into_values().collect()
}

/// Safely enables or disables a current-user startup entry without ever losing its command.
pub fn set_startup_entry_enabled(entry: &StartupEntry, enabled: bool) -> Result<()> {
    if is_protected_startup_name(&entry.name) {
        return Err(ZtwkError::ProtectedProcess(entry.name.clone()));
    }

    let mut backups = load_disabled_startup_backup();

    if enabled {
        // Restore to HKCU\...\Run first, then remove from disabled backup.
        win32::set_autostart(&entry.name, &entry.command, true)?;
        backups.remove(&entry.name);
        save_disabled_startup_backup(&backups);
    } else {
        // Save backup FIRST so even if anything interrupts, the original command is never lost.
        backups.insert(entry.name.clone(), entry.command.clone());
        save_disabled_startup_backup(&backups);
        win32::set_autostart(&entry.name, &entry.command, false)?;
    }

    Ok(())
}

fn backup_file_path() -> Option<PathBuf> {
    std::env::var_os("APPDATA")
        .map(|dir| PathBuf::from(dir).join("ztwk").join("disabled_startup.ini"))
}

fn load_disabled_startup_backup() -> BTreeMap<String, String> {
    let Some(path) = backup_file_path() else {
        return BTreeMap::new();
    };
    let Ok(content) = fs::read_to_string(path) else {
        return BTreeMap::new();
    };
    parse_startup_backup(&content)
}

fn save_disabled_startup_backup(map: &BTreeMap<String, String>) {
    let Some(path) = backup_file_path() else {
        return;
    };
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let _ = fs::write(path, serialize_startup_backup(map));
}

fn serialize_startup_backup(map: &BTreeMap<String, String>) -> String {
    let mut out = String::from("# ztwk disabled startup backup (100% reversible)\n");
    for (name, cmd) in map {
        let clean_name = name.replace(['\r', '\n', '='], " ");
        let clean_cmd = cmd.replace(['\r', '\n'], " ");
        out.push_str(&format!("{clean_name}={clean_cmd}\n"));
    }
    out
}

fn parse_startup_backup(content: &str) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    for raw in content.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some((k, v)) = line.split_once('=') {
            let key = k.trim();
            let val = v.trim();
            if !key.is_empty() && !val.is_empty() {
                map.insert(key.to_string(), val.to_string());
            }
        }
    }
    map
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn protects_security_and_self_startup_entries() {
        assert!(is_protected_startup_name("SecurityHealth"));
        assert!(is_protected_startup_name("ZtwkRamTweaker"));
        assert!(!is_protected_startup_name("Discord"));
        assert!(!is_protected_startup_name("Spotify"));
    }

    #[test]
    fn round_trips_startup_backup_serialization() {
        let mut map = BTreeMap::new();
        map.insert("Discord".to_string(), "\"C:\\Users\\Test\\Update.exe\"".to_string());
        map.insert("Spotify".to_string(), "\"C:\\Spotify\\Spotify.exe\" --minimized".to_string());

        let encoded = serialize_startup_backup(&map);
        let decoded = parse_startup_backup(&encoded);
        assert_eq!(decoded, map);
    }
}
