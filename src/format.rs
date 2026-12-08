//! Human-readable formatting helpers for memory sizes and application names.

/// Formats a byte count into a clean binary-unit string (B, KiB, MiB, GiB).
pub fn format_bytes(bytes: u64) -> String {
    const KIB: f64 = 1024.0;
    const MIB: f64 = KIB * 1024.0;
    const GIB: f64 = MIB * 1024.0;

    let value = bytes as f64;
    if value >= GIB {
        format!("{:.2} GiB", value / GIB)
    } else if value >= MIB {
        format!("{:.1} MiB", value / MIB)
    } else if value >= KIB {
        format!("{:.0} KiB", value / KIB)
    } else {
        format!("{bytes} B")
    }
}

/// Formats the signed change from `before` to `after` (e.g., `-142.5 MiB` or `+3.2 MiB`).
pub fn format_delta(before: u64, after: u64) -> String {
    if after == before {
        return "0 B".to_string();
    }

    if after < before {
        format!("-{}", format_bytes(before - after))
    } else {
        format!("+{}", format_bytes(after - before))
    }
}

/// Normalizes an executable or app name for case-insensitive matching.
///
/// Examples:
/// - `"Discord.exe"` -> `"discord"`
/// - `"  CHROME  "` -> `"chrome"`
pub fn normalize_app_name(name: &str) -> String {
    let trimmed = name.trim().to_ascii_lowercase();
    trimmed
        .strip_suffix(".exe")
        .unwrap_or(&trimmed)
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_bytes_across_units() {
        assert_eq!(format_bytes(512), "512 B");
        assert_eq!(format_bytes(2048), "2 KiB");
        assert_eq!(format_bytes(150 * 1024 * 1024), "150.0 MiB");
        assert_eq!(format_bytes(2 * 1024 * 1024 * 1024), "2.00 GiB");
    }

    #[test]
    fn formats_signed_deltas() {
        assert_eq!(format_delta(100 * 1024 * 1024, 40 * 1024 * 1024), "-60.0 MiB");
        assert_eq!(format_delta(40 * 1024 * 1024, 50 * 1024 * 1024), "+10.0 MiB");
        assert_eq!(format_delta(1024, 1024), "0 B");
    }

    #[test]
    fn normalizes_app_names() {
        assert_eq!(normalize_app_name("Discord.exe"), "discord");
        assert_eq!(normalize_app_name("  notepad.EXE "), "notepad");
        assert_eq!(normalize_app_name("chrome"), "chrome");
    }
}
